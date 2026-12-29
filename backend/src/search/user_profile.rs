//! Per-User Dynamic Preference Profile, Spherical K-Means Multi-Center Learning,
//! Reading Behavior Interest Scoring, and CTR Auto-Calibration & Drift Rollback
//! (Sections 4, 5, 6, 9, 10, 11, 12).
//!
//! Key guarantees:
//! - Strictly isolated per user (`user_profiles/profile_<scope>.json`), exportable as a standalone
//!   JSON file, and persisted as durable user data (NEVER affected by image/embedding/rec POP).
//! - Idempotent feedback ingestion via `processed_event_ids` so cache POP never causes duplicate
//!   re-learning and never loses previously learned contributions.
//! - Reading interest scoring tracks cumulative unique actually-viewed pages per UGI Work ID
//!   (excluding preloads, background tabs, failed loads, instant skips, and crashes).
//! - Spherical K-Means maintains separate Positive (1..=8 dynamic), Short-Term (30d), and Negative
//!   visual preference centers with cosine similarity, merge/split, and half-life decay.
//! - CTR calibration uses valid foreground home interactions only (`>= 50%` visible `>= 1s` or
//!   direct click after scroll/click), settles each calibration window once, updates the 6-dim
//!   Drift Counter Vector, and smoothly manages `GENERAL` / `PERSONALIZED` / `RECOVERY` modes.

use crate::gallery_index::UgiService;
use crate::search::profile_viz::{
    HALF_LIFE_CURRENT_DAYS, InterestHistorySnapshot, MAX_HISTORY_SNAPSHOTS, MAX_IMPACT_RECORDS,
    PcaProjectionBasis, ProfileVisualizationResponse, SampleImpactRecord, align_pca_procrustes,
    build_history_snapshot, build_profile_visualization, compute_centroid_384d, fit_pca_basis,
    vec_distance_384d,
};
use crate::search::tag_normalize::{
    is_invalid_tag_token, sanitize_tag_list, tags_need_repair_or_backfill,
};
use crate::tags::Dictionary;
use crate::utd::{MatchKind, UtdService};
use crate::visual::{
    DINOV2_EMBEDDING_DIM, DINOV2_MODEL_VERSION, DINOV2_PREPROCESS_VERSION, l2_normalize,
};
use crate::{Result, error, now};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

pub const PROFILE_SCHEMA_VERSION: u32 = 1;
const MAX_POSITIVE_CENTERS: usize = 8;
const MAX_NEGATIVE_CENTERS: usize = 4;
const MAX_REPRESENTATIVE_SAMPLES: usize = 400;
const MAX_PROCESSED_EVENT_IDS: usize = 5_000;
const SHORT_TERM_WINDOW_MS: u64 = 30 * 86_400_000;
const CENTER_MERGE_COS_THRESHOLD: f64 = 0.90;
const CENTER_SPLIT_VARIANCE_THRESHOLD: f64 = 0.32;

// Time-decay half-lives (Section 6.3)
pub const HALF_LIFE_LIKE_DAYS: f64 = 365.0;
pub const HALF_LIFE_FAVORITE_DAYS: f64 = 180.0;
pub const HALF_LIFE_VALID_READ_DAYS: f64 = 90.0;
pub const HALF_LIFE_CLICK_DAYS: f64 = 14.0;

// Feedback base weights (Section 6.1)
pub const WEIGHT_EXPLICIT_LIKE: f64 = 5.0;
pub const WEIGHT_FAVORITE: f64 = 3.0;
pub const WEIGHT_REPEAT_VALID_READ: f64 = 2.0;
pub const WEIGHT_NORMAL_CLICK: f64 = 0.1;
pub const WEIGHT_EXPLICIT_DISLIKE: f64 = -5.0;

const PER_WORK_WEIGHT_MIN: f64 = -6.0;
const PER_WORK_WEIGHT_MAX: f64 = 8.0;

/// Tunable parameters exposed in Management > 偏好推荐 (Section 13 defaults).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileTuningConfig {
    #[serde(default = "def_batch_size")]
    pub batch_size: usize,
    #[serde(default = "def_queue_limit")]
    pub queue_limit: usize,
    #[serde(default = "def_embed_target")]
    pub embedding_hit_target: usize,
    #[serde(default = "def_maturity")]
    pub maturity_sample_count: u64,
    #[serde(default = "def_valid_read_pages")]
    pub valid_read_pages: u32,
    #[serde(default = "def_saturation_pages")]
    pub saturation_pages: u32,
    #[serde(default = "def_ctr_pos")]
    pub ctr_positive_threshold: f64,
    #[serde(default = "def_ctr_neg")]
    pub ctr_negative_threshold: f64,
    #[serde(default = "def_ctr_window")]
    pub ctr_min_impressions: u64,
    #[serde(default = "def_drift_rollback")]
    pub drift_rollback_threshold: u32,
    #[serde(default = "def_light_cal")]
    pub light_calibration_interval: u64,
    #[serde(default = "def_deep_cal")]
    pub deep_calibration_interval: u64,
    #[serde(default = "def_history_conf")]
    pub history_estimated_confidence: f64,
}

fn def_batch_size() -> usize { 20 }
fn def_queue_limit() -> usize { 200 }
fn def_embed_target() -> usize { 20 }
fn def_maturity() -> u64 { 20 }
fn def_valid_read_pages() -> u32 { 18 }
fn def_saturation_pages() -> u32 { 40 }
fn def_ctr_pos() -> f64 { 0.05 }
fn def_ctr_neg() -> f64 { 0.02 }
fn def_ctr_window() -> u64 { 100 }
fn def_drift_rollback() -> u32 { 3 }
fn def_light_cal() -> u64 { 20 }
fn def_deep_cal() -> u64 { 200 }
fn def_history_conf() -> f64 { 0.6 }

impl Default for ProfileTuningConfig {
    fn default() -> Self {
        Self {
            batch_size: def_batch_size(),
            queue_limit: def_queue_limit(),
            embedding_hit_target: def_embed_target(),
            maturity_sample_count: def_maturity(),
            valid_read_pages: def_valid_read_pages(),
            saturation_pages: def_saturation_pages(),
            ctr_positive_threshold: def_ctr_pos(),
            ctr_negative_threshold: def_ctr_neg(),
            ctr_min_impressions: def_ctr_window(),
            drift_rollback_threshold: def_drift_rollback(),
            light_calibration_interval: def_light_cal(),
            deep_calibration_interval: def_deep_cal(),
            history_estimated_confidence: def_history_conf(),
        }
    }
}

impl ProfileTuningConfig {
    pub fn clamp(&mut self) {
        self.batch_size = self.batch_size.clamp(5, 60);
        self.queue_limit = self.queue_limit.clamp(self.batch_size, 1000);
        self.embedding_hit_target = self.embedding_hit_target.clamp(5, 60);
        self.maturity_sample_count = self.maturity_sample_count.clamp(1, 500);
        self.valid_read_pages = self.valid_read_pages.clamp(5, 100);
        self.saturation_pages = self.saturation_pages.clamp(self.valid_read_pages, 300);
        self.ctr_negative_threshold = self.ctr_negative_threshold.clamp(0.005, 0.25);
        self.ctr_positive_threshold = self
            .ctr_positive_threshold
            .clamp(self.ctr_negative_threshold + 0.005, 0.50);
        self.ctr_min_impressions = self.ctr_min_impressions.clamp(10, 2000);
        self.drift_rollback_threshold = self.drift_rollback_threshold.clamp(1, 20);
        self.light_calibration_interval = self.light_calibration_interval.clamp(5, 200);
        self.deep_calibration_interval = self
            .deep_calibration_interval
            .clamp(self.light_calibration_interval, 2000);
        self.history_estimated_confidence = self.history_estimated_confidence.clamp(0.1, 1.0);
    }
}

/// Data source reliability tier distinguishing live reader tracking from legacy history estimates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FeedbackSourceReliability {
    /// Measured in real time by the 2.0 reader (unique viewed pages, dwell time, active exit) or explicit feedback.
    Realtime,
    /// Inferred from legacy reading history (`page` / `total`); weighted by `history_estimated_confidence` (default 0.6).
    HistoryEstimated,
    /// Missing valid progress data; stored for visual/metadata completeness without strong pos/neg learning weight.
    Unknown,
}

impl Default for FeedbackSourceReliability {
    fn default() -> Self {
        Self::Realtime
    }
}

/// Validates that an embedding vector matches the current DINOv2 model, preprocessing version,
/// dimension (384), finite values, and non-zero L2 norm.
pub fn is_valid_compatible_embedding(
    vec: &[f32],
    model_version: Option<&str>,
    preprocess_version: Option<&str>,
) -> bool {
    if vec.len() != DINOV2_EMBEDDING_DIM {
        return false;
    }
    if let Some(mv) = model_version
        && !mv.is_empty()
        && mv != DINOV2_MODEL_VERSION
    {
        return false;
    }
    if let Some(pv) = preprocess_version
        && !pv.is_empty()
        && pv != DINOV2_PREPROCESS_VERSION
    {
        return false;
    }
    let mut norm_sq = 0.0f64;
    for &x in vec {
        if !x.is_finite() {
            return false;
        }
        norm_sq += f64::from(x) * f64::from(x);
    }
    norm_sq.is_finite() && norm_sq > 1e-8
}

/// Standardized tag bundle preserving native tags, deduplicated UTD Concept IDs,
/// and per-work concept-deduplicated tags for preference weighting.
#[derive(Clone, Debug, Default)]
pub struct StandardizedTagBundle {
    pub native_tags: Vec<String>,
    pub utd_concept_ids: Vec<String>,
    pub weighting_tags: Vec<String>,
}

/// Resolves native site tags via UTD without discarding unknown tags or forcing ambiguous tags
/// onto a single concept. Supports 1-to-many / many-to-many concept mappings and deduplicates
/// Concept IDs so each concept is weighted at most once per work.
/// Strictly strips malformed/invalid tags (`[object Object]`, `null`, `undefined`, etc.).
pub fn standardize_tags_with_utd(
    utd: &UtdService,
    site: &str,
    raw_tags: &[String],
) -> StandardizedTagBundle {
    let (cleaned_input, _) = sanitize_tag_list(raw_tags);
    let mut native_clean: Vec<String> = Vec::new();
    let mut seen_native: HashSet<String> = HashSet::new();
    let mut concept_ids: Vec<String> = Vec::new();
    let mut seen_concepts: HashSet<String> = HashSet::new();
    let mut weighting_tags: Vec<String> = Vec::new();
    let mut seen_weight_keys: HashSet<String> = HashSet::new();
    let src = {
        let s = site.trim().to_ascii_lowercase();
        match s.as_str() {
            "" | "ugi" => "auto".to_owned(),
            "ex" => "eh".to_owned(),
            _ => s,
        }
    };

    for norm_raw in cleaned_input {
        if !seen_native.insert(norm_raw.clone()) {
            continue;
        }
        native_clean.push(norm_raw.clone());

        if utd.is_loaded() {
            let mut res = utd.resolve(&src, "eh", &norm_raw);
            if matches!(res.status, MatchKind::Unknown | MatchKind::JmOnly) && src != "auto" {
                let auto_res = utd.resolve("auto", "eh", &norm_raw);
                if !matches!(auto_res.status, MatchKind::Unknown) {
                    res = auto_res;
                }
            }
            // Do NOT force ambiguous tags onto a single concept; preserve native tag only.
            if matches!(res.status, MatchKind::Exact | MatchKind::Variant)
                && res.concepts.len() == 1
                && let Some(c) = res.concepts.first()
                && !c.id.is_empty()
            {
                if seen_concepts.insert(c.id.clone()) {
                    concept_ids.push(c.id.clone());
                    let canon = c
                        .targets
                        .first()
                        .map(|t| {
                            if !t.namespace.trim().is_empty() {
                                format!(
                                    "{}:{}",
                                    t.namespace.trim().to_ascii_lowercase(),
                                    t.name.trim().to_ascii_lowercase()
                                )
                            } else {
                                t.name.trim().to_ascii_lowercase()
                            }
                        })
                        .filter(|s| !s.is_empty() && !is_invalid_tag_token(s))
                        .unwrap_or_else(|| c.id.clone());
                    if seen_weight_keys.insert(canon.clone()) {
                        weighting_tags.push(canon);
                    }
                }
                continue;
            }
        }
        // Unmapped or ambiguous native tag: retain independently (never treated as negative).
        if seen_weight_keys.insert(norm_raw.clone()) {
            weighting_tags.push(norm_raw);
        }
    }
    StandardizedTagBundle {
        native_tags: native_clean,
        utd_concept_ids: concept_ids,
        weighting_tags,
    }
}

/// Metadata identifying a sample whose tags need repair/refetch.
#[derive(Clone, Debug)]
pub struct TagRepairTarget {
    pub work_id: String,
    pub provider_id: String,
    pub gallery_id: String,
    pub title: String,
    pub has_invalid_tags: bool,
    pub missing_valid_tags: bool,
}

/// Refetched tag metadata patch applied onto an existing sample during tag repair
/// (never touches DINOv2 embeddings, reading progress, CTR, or explicit feedback).
#[derive(Clone, Debug, Default)]
pub struct EnrichedTagPatch {
    pub tags: Vec<String>,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub category: Option<String>,
}

/// Summary report returned by `POST /api/profile/repair-tags`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagRepairReport {
    pub samples_checked: usize,
    pub samples_with_invalid_tags: usize,
    pub invalid_tags_removed: usize,
    pub invalid_weight_keys_removed: usize,
    pub cached_meta_cleaned: usize,
    pub works_refetched: usize,
    pub works_refetch_failed: usize,
    pub samples_repaired: usize,
    pub embeddings_preserved: usize,
    pub valid_tag_weights_after: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RecommendationMode {
    General,
    Personalized,
    Recovery,
}

impl Default for RecommendationMode {
    fn default() -> Self {
        Self::General
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DriftCounterVector {
    pub overall: u32,
    pub visual: u32,
    pub tags: u32,
    pub authors: u32,
    pub language: u32,
    pub reading_cost: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualCenter {
    pub vector: Vec<f32>,
    pub weight: f64,
    pub sample_count: u64,
    pub confidence: f64,
    pub dispersion: f64,
    pub last_hit_at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeightedTerm {
    pub weight: f64,
    pub count: u64,
    pub last_updated_at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterestCounters {
    pub valid_read_works: u64,
    pub short_read_completions: u64,
    pub likes: u64,
    pub favorites: u64,
    pub dislikes: u64,
    pub clicks: u64,
    pub total_learning_samples: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkReadState {
    pub work_id: String,
    pub total_pages: u32,
    pub unique_pages_viewed: Vec<u32>,
    pub valid_read_sessions: u32,
    pub completed: bool,
    pub counted_as_valid_sample: bool,
    pub counted_in_recovery: bool,
    pub last_interest_score: f64,
    pub cumulative_contribution: f64,
    pub last_updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackSample {
    pub event_id: String,
    pub work_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gallery_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    pub kind: String, // "read" | "like" | "favorite" | "dislike" | "click" | "short_complete" | "history_unknown"
    #[serde(default)]
    pub source_reliability: FeedbackSourceReliability,
    pub weight: f64,
    pub half_life_days: f64,
    pub timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub utd_concept_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages_viewed: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_model_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_preprocess_version: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CtrWindowSummary {
    pub settled_at: u64,
    pub impressions: u64,
    pub clicks: u64,
    pub ctr: f64,
    pub outcome: String, // "positive" | "neutral" | "negative"
    pub profile_version: u64,
    pub mode_after: RecommendationMode,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CtrStats {
    pub total_valid_impressions: u64,
    pub total_valid_clicks: u64,
    pub pending_window_impressions: u64,
    pub pending_window_clicks: u64,
    pub pending_window_visual_clicks: u64,
    pub pending_window_visual_impressions: u64,
    pub pending_window_tag_clicks: u64,
    pub pending_window_tag_impressions: u64,
    pub last_settled_ctr: Option<f64>,
    pub recent_windows: Vec<CtrWindowSummary>,
    /// Tracks settled `(session_id, work_id)` keys so scrolling never double-counts!
    #[serde(default)]
    pub seen_impression_keys: Vec<String>,
    #[serde(default)]
    pub seen_click_keys: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StableProfileSnapshot {
    pub saved_at: u64,
    pub profile_revision: u64,
    pub positive_long_centers: Vec<VisualCenter>,
    pub positive_short_centers: Vec<VisualCenter>,
    pub negative_centers: Vec<VisualCenter>,
    pub tag_weights: HashMap<String, WeightedTerm>,
    pub author_weights: HashMap<String, WeightedTerm>,
}

/// Complete independent per-user Dynamic Profile (Section 4).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicUserProfile {
    pub user_id: String,
    pub schema_version: u32,
    pub profile_revision: u64,
    pub model_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_sha256: Option<String>,
    pub embedding_dim: usize,
    #[serde(default = "default_true_bool")]
    pub personalization_enabled: bool,

    pub positive_long_centers: Vec<VisualCenter>,
    pub positive_short_centers: Vec<VisualCenter>,
    pub negative_centers: Vec<VisualCenter>,

    pub tag_weights: HashMap<String, WeightedTerm>,
    #[serde(default)]
    pub utd_concept_weights: HashMap<String, WeightedTerm>,
    pub tag_combo_weights: HashMap<String, WeightedTerm>,
    pub author_weights: HashMap<String, WeightedTerm>,
    pub language_weights: HashMap<String, f64>,
    pub page_pref_mean: f64,
    pub page_pref_samples: u32,

    pub interest_counts: InterestCounters,
    pub valid_sample_count: u64,
    pub last_calibrated_at: Option<u64>,
    pub samples_since_light_cal: u64,
    pub samples_since_deep_cal: u64,

    pub ctr_stats: CtrStats,
    pub drift_counters: DriftCounterVector,
    pub mode: RecommendationMode,
    pub personalized_batches_done: u32,
    pub recovery_started_at: Option<u64>,
    pub recovery_valid_samples: u64,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_stable_snapshot: Option<Box<StableProfileSnapshot>>,
    #[serde(default)]
    pub processed_event_ids: Vec<String>,
    #[serde(default)]
    pub work_read_states: HashMap<String, WorkReadState>,
    #[serde(default)]
    pub representative_samples: Vec<FeedbackSample>,
    /// Stable persisted 384-d -> 2D PCA projection basis (reused across updates; Procrustes-aligned on refit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pca_basis: Option<PcaProjectionBasis>,
    /// Bounded compact FP16 historical interest snapshots & calibration/drift milestones.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history_snapshots: Vec<InterestHistorySnapshot>,
    /// Measured pre/post impact records for individual feedback events.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub impact_events: Vec<SampleImpactRecord>,
    pub updated_at: u64,
}

fn default_true_bool() -> bool {
    true
}

impl DynamicUserProfile {
    pub fn new(user_id: &str) -> Self {
        Self {
            user_id: user_id.to_owned(),
            schema_version: PROFILE_SCHEMA_VERSION,
            profile_revision: 1,
            model_version: DINOV2_MODEL_VERSION.into(),
            model_sha256: None,
            embedding_dim: DINOV2_EMBEDDING_DIM,
            personalization_enabled: true,
            positive_long_centers: Vec::new(),
            positive_short_centers: Vec::new(),
            negative_centers: Vec::new(),
            tag_weights: HashMap::new(),
            utd_concept_weights: HashMap::new(),
            tag_combo_weights: HashMap::new(),
            author_weights: HashMap::new(),
            language_weights: HashMap::new(),
            page_pref_mean: 32.0,
            page_pref_samples: 0,
            interest_counts: InterestCounters::default(),
            valid_sample_count: 0,
            last_calibrated_at: None,
            samples_since_light_cal: 0,
            samples_since_deep_cal: 0,
            ctr_stats: CtrStats::default(),
            drift_counters: DriftCounterVector::default(),
            mode: RecommendationMode::General,
            personalized_batches_done: 0,
            recovery_started_at: None,
            recovery_valid_samples: 0,
            last_stable_snapshot: None,
            processed_event_ids: Vec::new(),
            work_read_states: HashMap::new(),
            representative_samples: Vec::new(),
            pca_basis: None,
            history_snapshots: Vec::new(),
            impact_events: Vec::new(),
            updated_at: now(),
        }
    }

    pub fn has_processed_event(&self, event_id: &str) -> bool {
        self.processed_event_ids.iter().any(|e| e == event_id)
    }

    fn record_event_id(&mut self, event_id: String) {
        if self.processed_event_ids.len() >= MAX_PROCESSED_EVENT_IDS {
            let drain_n = MAX_PROCESSED_EVENT_IDS / 5;
            self.processed_event_ids.drain(0..drain_n);
        }
        self.processed_event_ids.push(event_id);
    }

    /// Returns smooth personalization blend factor in `[0.0, 1.0]` (Section 9.2):
    /// `0.0` in GENERAL / RECOVERY, smoothly ramps `0.35 -> 1.0` over initial personalized batches!
    pub fn personalization_blend(&self) -> f64 {
        if !self.personalization_enabled || self.mode != RecommendationMode::Personalized {
            return 0.0;
        }
        match self.personalized_batches_done {
            0 => 0.35,
            1 => 0.55,
            2 => 0.75,
            3 => 0.90,
            _ => 1.0,
        }
    }
}

// ============================================================================
// Reading Behavior Interest Scoring (Section 5.1 & 5.2)
// ============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingScoreOutcome {
    pub interest_score: f64,
    pub is_valid_sample: bool,
    pub is_short_completion: bool,
    pub completed: bool,
    pub unique_pages: u32,
}

/// Exact Section 5.1 & 5.2 interest curve:
/// - `0` pages -> `0.0` (no effective behavior)
/// - Short works (`0 < total_pages < valid_read_pages`):
///     * Early exit is NOT penalized (`0.0`).
///     * Full completion (`unique_pages >= total_pages`) yields positive short-work feedback (`+0.35`),
///       and does NOT count toward the 18-page maturity sample threshold.
/// - Normal works (`total_pages == 0 || total_pages >= valid_read_pages`):
///     * `1..=5` pages active exit: `-1.0` at 1 page ramping linearly to `-0.2` at 5 pages.
///     * `6..=12` pages: `0.0` (medium interest).
///     * `13..=17` pages: `+0.1` at 13 ramping linearly to `+0.4` at 17.
///     * `18..=cap` (`cap = min(total_pages, saturation_pages)` if `total_pages >= 18`, else `saturation_pages=40`):
///       `+0.5` at 18 ramping linearly to `+1.0` at `cap` (capped at `+1.0` above 40 pages!).
///     * Counts as a valid positive reading sample once `unique_pages >= valid_read_pages` (18).
pub fn compute_reading_interest_score(
    unique_pages: u32,
    total_pages: u32,
    active_exit: bool,
    cfg: &ProfileTuningConfig,
) -> ReadingScoreOutcome {
    let valid_min = cfg.valid_read_pages.max(6);
    let sat_max = cfg.saturation_pages.max(valid_min);
    let completed = total_pages > 0 && unique_pages >= total_pages;

    if unique_pages == 0 {
        return ReadingScoreOutcome {
            interest_score: 0.0,
            is_valid_sample: false,
            is_short_completion: false,
            completed: false,
            unique_pages: 0,
        };
    }

    // Section 5.2: Short works (< 18 pages)
    if total_pages > 0 && total_pages < valid_min {
        if completed {
            return ReadingScoreOutcome {
                interest_score: 0.35,
                is_valid_sample: false,
                is_short_completion: true,
                completed: true,
                unique_pages,
            };
        }
        return ReadingScoreOutcome {
            interest_score: 0.0,
            is_valid_sample: false,
            is_short_completion: false,
            completed: false,
            unique_pages,
        };
    }

    // Section 5.1: Normal / long works
    if unique_pages <= 5 {
        let score = if active_exit {
            // 1 -> -1.0, 2 -> -0.8, 3 -> -0.6, 4 -> -0.4, 5 -> -0.2
            (-1.0 + 0.2 * f64::from(unique_pages - 1)).clamp(-1.0, -0.2)
        } else {
            0.0
        };
        return ReadingScoreOutcome {
            interest_score: score,
            is_valid_sample: false,
            is_short_completion: false,
            completed: false,
            unique_pages,
        };
    }

    if unique_pages <= 12 {
        return ReadingScoreOutcome {
            interest_score: 0.0,
            is_valid_sample: false,
            is_short_completion: false,
            completed: false,
            unique_pages,
        };
    }

    if unique_pages < valid_min {
        // 13..=17 (or up to valid_min - 1): +0.1 .. +0.4
        let span = (valid_min - 13).max(1) as f64;
        let frac = ((unique_pages - 13) as f64 / span).clamp(0.0, 1.0);
        let score = 0.1 + 0.3 * frac;
        return ReadingScoreOutcome {
            interest_score: (score * 1000.0).round() / 1000.0,
            is_valid_sample: false,
            is_short_completion: false,
            completed: false,
            unique_pages,
        };
    }

    // >= valid_read_pages (18): valid positive reading sample!
    let cap = if total_pages >= valid_min && total_pages < sat_max {
        total_pages
    } else {
        sat_max
    };
    let score = if cap <= valid_min || unique_pages >= cap {
        1.0
    } else {
        let frac = ((unique_pages - valid_min) as f64 / (cap - valid_min) as f64).clamp(0.0, 1.0);
        0.5 + 0.5 * frac
    };

    ReadingScoreOutcome {
        interest_score: (score * 1000.0).round() / 1000.0,
        is_valid_sample: true,
        is_short_completion: false,
        completed,
        unique_pages,
    }
}

#[derive(Clone, Debug)]
pub struct HistoricalProfileSeedItem {
    pub event_id: String,
    pub work_id: String,
    pub title: String,
    pub provider_id: String,
    pub gallery_id: String,
    pub category: Option<String>,
    pub cover_url: Option<String>,
    pub pages_viewed: Option<u32>,
    pub total_pages: Option<u32>,
    pub timestamp_ms: u64,
    pub tags: Vec<String>,
    pub utd_concept_ids: Vec<String>,
    pub weighting_tags: Vec<String>,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub embedding: Option<Vec<f32>>,
    /// Set to `true` during `retry-failed` to enrich a previously partial sample in place
    /// without ever duplicating learning weights or incrementing `valid_sample_count`.
    pub allow_enrich_if_processed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackfillApplyOutcome {
    pub added_new_sample: bool,
    pub enriched_existing_sample: bool,
    pub skipped_duplicate: bool,
    pub updated_visual_centers: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingProgressEvent {
    #[serde(default)]
    pub event_id: Option<String>,
    pub work_id: String,
    #[serde(default)]
    pub total_pages: u32,
    /// Distinct genuinely viewed page numbers (already excluding preloads/background/failed/skips).
    #[serde(default)]
    pub viewed_pages: Vec<u32>,
    #[serde(default)]
    pub active_exit: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub embedding: Option<Vec<f32>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplicitFeedbackEvent {
    #[serde(default)]
    pub event_id: Option<String>,
    pub work_id: String,
    /// `"like" | "favorite" | "dislike" | "click"`
    pub action: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub pages: Option<u32>,
    #[serde(default)]
    pub embedding: Option<Vec<f32>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeTelemetryBatch {
    pub session_id: String,
    /// Must be `true` only after the user actually scrolled the recommendation list or clicked a card!
    #[serde(default)]
    pub valid_interaction: bool,
    #[serde(default)]
    pub impressions: Vec<TelemetryWorkRef>,
    #[serde(default)]
    pub clicks: Vec<TelemetryWorkRef>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryWorkRef {
    pub work_id: String,
    #[serde(default)]
    pub visual_matched: bool,
    #[serde(default)]
    pub tag_matched: bool,
    #[serde(default)]
    pub embedding: Option<Vec<f32>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileStatusSummary {
    pub user_id: String,
    pub mode: RecommendationMode,
    pub personalization_enabled: bool,
    pub personalization_blend: f64,
    pub valid_sample_count: u64,
    pub maturity_target: u64,
    pub maturity_progress: f64,
    pub recovery_valid_samples: u64,
    pub positive_center_count: usize,
    pub short_center_count: usize,
    pub negative_center_count: usize,
    pub total_learning_samples: u64,
    pub last_calibrated_at: Option<u64>,
    pub recent_ctr: Option<f64>,
    pub pending_window_impressions: u64,
    pub pending_window_clicks: u64,
    pub ctr_min_impressions: u64,
    pub drift_counters: DriftCounterVector,
    pub drift_rollback_threshold: u32,
    pub has_stable_snapshot: bool,
    pub top_tags: Vec<(String, f64)>,
    pub top_authors: Vec<(String, f64)>,
}

// ============================================================================
// Spherical K-Means Multi-Center Update & Calibration Engine (Section 6.2 & 12)
// ============================================================================

#[inline]
pub fn cosine_sim(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let fx = f64::from(x);
        let fy = f64::from(y);
        dot += fx * fy;
        na += fx * fx;
        nb += fy * fy;
    }
    if na <= 1e-12 || nb <= 1e-12 {
        0.0
    } else {
        (dot / (na.sqrt() * nb.sqrt())).clamp(-1.0, 1.0)
    }
}

fn decay_factor(age_ms: u64, half_life_days: f64) -> f64 {
    let half_ms = (half_life_days.max(1.0)) * 86_400_000.0;
    (-(age_ms as f64) * std::f64::consts::LN_2 / half_ms).exp()
}

/// Desired max positive centers scales dynamically with valid samples (1 -> up to 8).
fn target_positive_centers(sample_count: usize) -> usize {
    match sample_count {
        0..=2 => 1,
        3..=6 => 2,
        7..=12 => 3,
        13..=24 => 4,
        25..=40 => 5,
        41..=65 => 6,
        66..=100 => 7,
        _ => MAX_POSITIVE_CENTERS,
    }
}

/// Online Spherical K-Means update with forgetting factor so profiles remain adaptive even after
/// hundreds of historical samples.
fn update_spherical_centers(
    centers: &mut Vec<VisualCenter>,
    vec: &[f32],
    abs_weight: f64,
    max_centers: usize,
    ts: u64,
) {
    if vec.is_empty() || abs_weight <= 1e-6 {
        return;
    }
    let mut unit = vec.to_vec();
    if !l2_normalize(&mut unit) {
        return;
    }

    if centers.is_empty() {
        centers.push(VisualCenter {
            vector: unit,
            weight: abs_weight,
            sample_count: 1,
            confidence: 0.90,
            dispersion: 0.0,
            last_hit_at: ts,
        });
        return;
    }

    // Find closest existing center by cosine similarity
    let mut best_idx = 0usize;
    let mut best_sim = f64::NEG_INFINITY;
    for (i, c) in centers.iter().enumerate() {
        let s = cosine_sim(&unit, &c.vector);
        if s > best_sim {
            best_sim = s;
            best_idx = i;
        }
    }

    // Spawn a new center if sample is sufficiently distinct & we haven't reached dynamic cap
    if best_sim < 0.72 && centers.len() < max_centers {
        centers.push(VisualCenter {
            vector: unit,
            weight: abs_weight,
            sample_count: 1,
            confidence: 0.90,
            dispersion: 0.0,
            last_hit_at: ts,
        });
        return;
    }

    // Online spherical moving average with forgetting floor (min learning rate 0.08 so profile
    // NEVER freezes as sample count grows!)
    let c = &mut centers[best_idx];
    let age = ts.saturating_sub(c.last_hit_at);
    let decayed_w = c.weight * decay_factor(age, 120.0);
    let lr = (abs_weight / (decayed_w + abs_weight)).clamp(0.08, 0.50);
    for (dst, &src) in c.vector.iter_mut().zip(unit.iter()) {
        *dst = ((1.0 - lr) * f64::from(*dst) + lr * f64::from(src)) as f32;
    }
    let _ = l2_normalize(&mut c.vector);
    c.weight = (decayed_w + abs_weight).min(200.0);
    c.sample_count += 1;
    let dist = (1.0 - best_sim).clamp(0.0, 2.0);
    c.dispersion = 0.85 * c.dispersion + 0.15 * dist;
    c.last_hit_at = ts;
}

/// Merges overly similar centers (`cos >= 0.90`), decays stale centers, and prunes dead ones.
fn maintain_centers(centers: &mut Vec<VisualCenter>, ts: u64, max_centers: usize) {
    // Time decay on inactive centers
    for c in centers.iter_mut() {
        let age = ts.saturating_sub(c.last_hit_at);
        let d = decay_factor(age, 120.0);
        c.weight *= d.max(0.25);
        c.confidence = (c.confidence * (0.5 + 0.5 * d)).clamp(0.15, 1.5);
    }

    // Merge pairs whose cosine similarity >= 0.90
    let mut i = 0;
    while i < centers.len() {
        let mut j = i + 1;
        while j < centers.len() {
            if cosine_sim(&centers[i].vector, &centers[j].vector) >= CENTER_MERGE_COS_THRESHOLD {
                let w_i = centers[i].weight.max(0.01);
                let w_j = centers[j].weight.max(0.01);
                let sum = w_i + w_j;
                let other = centers.remove(j);
                for (a, &b) in centers[i].vector.iter_mut().zip(other.vector.iter()) {
                    *a = ((f64::from(*a) * w_i + f64::from(b) * w_j) / sum) as f32;
                }
                let _ = l2_normalize(&mut centers[i].vector);
                centers[i].weight = (sum).min(200.0);
                centers[i].sample_count += other.sample_count;
                centers[i].last_hit_at = centers[i].last_hit_at.max(other.last_hit_at);
                centers[i].confidence = centers[i].confidence.max(other.confidence);
            } else {
                j += 1;
            }
        }
        i += 1;
    }

    centers.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    centers.truncate(max_centers);
}

/// Re-clusters representative samples via Spherical K-Means (used during Light & Deep calibration
/// to handle center splitting, merging, and long-term drift cleanly).
fn recalibrate_centers_from_samples(
    samples: &[FeedbackSample],
    positive: bool,
    short_only: bool,
    ts: u64,
    max_centers: usize,
) -> Vec<VisualCenter> {
    let filtered: Vec<(&[f32], f64, u64)> = samples
        .iter()
        .filter_map(|s| {
            let emb = s.embedding.as_deref()?;
            if emb.is_empty() {
                return None;
            }
            if positive && s.weight <= 0.0 {
                return None;
            }
            if !positive && s.weight >= 0.0 {
                return None;
            }
            let age = ts.saturating_sub(s.timestamp_ms);
            if short_only && age > SHORT_TERM_WINDOW_MS {
                return None;
            }
            let w = s.weight.abs() * decay_factor(age, s.half_life_days);
            if w <= 1e-4 {
                return None;
            }
            Some((emb, w, s.timestamp_ms))
        })
        .collect();

    if filtered.is_empty() {
        return Vec::new();
    }

    let k_target = if positive {
        target_positive_centers(filtered.len()).min(max_centers)
    } else {
        filtered.len().min(max_centers).max(1)
    };

    // Deterministic farthest-first Spherical K-Means++ initialization
    let mut seeds: Vec<Vec<f32>> = Vec::with_capacity(k_target);
    let best_first = filtered
        .iter()
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .unwrap();
    let mut s0 = best_first.0.to_vec();
    let _ = l2_normalize(&mut s0);
    seeds.push(s0);

    while seeds.len() < k_target {
        let mut farthest: Option<(&[f32], f64)> = None;
        for &(emb, w, _) in &filtered {
            let max_sim = seeds
                .iter()
                .map(|c| cosine_sim(emb, c))
                .fold(f64::NEG_INFINITY, f64::max);
            let dist = (1.0 - max_sim) * w.sqrt();
            if max_sim < 0.88 && farthest.is_none_or(|(_, d)| dist > d) {
                farthest = Some((emb, dist));
            }
        }
        let Some((next_emb, _)) = farthest else {
            break;
        };
        let mut next_u = next_emb.to_vec();
        if l2_normalize(&mut next_u) {
            seeds.push(next_u);
        } else {
            break;
        }
    }

    let k = seeds.len();
    let dim = seeds[0].len();
    let mut assignments = vec![0usize; filtered.len()];

    // 6 iterations of Spherical K-Means
    for _ in 0..6 {
        let mut sums = vec![vec![0.0f64; dim]; k];
        let mut w_sums = vec![0.0f64; k];
        for (idx, &(emb, w, _)) in filtered.iter().enumerate() {
            let mut bi = 0;
            let mut bs = f64::NEG_INFINITY;
            for (ci, c) in seeds.iter().enumerate() {
                let s = cosine_sim(emb, c);
                if s > bs {
                    bs = s;
                    bi = ci;
                }
            }
            assignments[idx] = bi;
            w_sums[bi] += w;
            for (d, &val) in emb.iter().enumerate() {
                sums[bi][d] += f64::from(val) * w;
            }
        }
        for ci in 0..k {
            if w_sums[ci] > 1e-6 {
                let mut next_c: Vec<f32> = sums[ci].iter().map(|&v| v as f32).collect();
                if l2_normalize(&mut next_c) {
                    seeds[ci] = next_c;
                }
            }
        }
    }

    let mut out = Vec::with_capacity(k);
    for ci in 0..k {
        let mut w_sum = 0.0;
        let mut cnt = 0u64;
        let mut last_hit = 0u64;
        let mut disp_sum = 0.0;
        for (idx, &(emb, w, t)) in filtered.iter().enumerate() {
            if assignments[idx] == ci {
                w_sum += w;
                cnt += 1;
                last_hit = last_hit.max(t);
                disp_sum += (1.0 - cosine_sim(emb, &seeds[ci])).max(0.0);
            }
        }
        if cnt > 0 {
            out.push(VisualCenter {
                vector: seeds[ci].clone(),
                weight: w_sum.min(200.0),
                sample_count: cnt,
                confidence: (0.85 + (cnt as f64 / 40.0).min(0.25)).clamp(0.6, 1.2),
                dispersion: disp_sum / (cnt as f64),
                last_hit_at: last_hit,
            });
        }
    }

    // Split any high-dispersion center if room remains
    if out.len() < max_centers
        && let Some(hi_idx) = out
            .iter()
            .enumerate()
            .filter(|(_, c)| c.sample_count >= 4 && c.dispersion >= CENTER_SPLIT_VARIANCE_THRESHOLD)
            .max_by(|a, b| {
                a.1.dispersion
                    .partial_cmp(&b.1.dispersion)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
    {
        let mut worst_sample: Option<(&[f32], f64)> = None;
        for (idx, &(emb, _, _)) in filtered.iter().enumerate() {
            if assignments[idx] == hi_idx {
                let dist = 1.0 - cosine_sim(emb, &out[hi_idx].vector);
                if worst_sample.is_none_or(|(_, d)| dist > d) {
                    worst_sample = Some((emb, dist));
                }
            }
        }
        if let Some((emb, dist)) = worst_sample
            && dist >= 0.25
        {
            let mut v = emb.to_vec();
            if l2_normalize(&mut v) {
                let half_w = out[hi_idx].weight * 0.4;
                out[hi_idx].weight *= 0.6;
                out.push(VisualCenter {
                    vector: v,
                    weight: half_w,
                    sample_count: 1,
                    confidence: 0.90,
                    dispersion: 0.0,
                    last_hit_at: ts,
                });
            }
        }
    }

    maintain_centers(&mut out, ts, max_centers);
    out
}

// ============================================================================
// DynamicUserProfileService (Per-User Isolated Persistent Store)
// ============================================================================

pub struct DynamicUserProfileService {
    dir: PathBuf,
    profiles: Mutex<HashMap<String, DynamicUserProfile>>,
    viz_cache: Mutex<HashMap<(String, String), ((u64, u64, usize, u64), ProfileVisualizationResponse)>>,
}

use crate::search::sanitize_scope;

impl DynamicUserProfileService {
    pub fn open_dir(data_dir: PathBuf) -> Self {
        Self {
            dir: data_dir.join("user_profiles"),
            profiles: Mutex::new(HashMap::new()),
            viz_cache: Mutex::new(HashMap::new()),
        }
    }

    fn profile_path(&self, user_scope: &str) -> PathBuf {
        self.dir
            .join(format!("profile_{}.json", sanitize_scope(user_scope)))
    }

    fn load_or_create_locked(
        &self,
        guard: &mut HashMap<String, DynamicUserProfile>,
        user_scope: &str,
    ) -> DynamicUserProfile {
        let scope = sanitize_scope(user_scope);
        if let Some(p) = guard.get(&scope) {
            return p.clone();
        }
        let path = self.profile_path(&scope);
        let loaded = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<DynamicUserProfile>(&b).ok())
            .unwrap_or_else(|| DynamicUserProfile::new(&scope));
        guard.insert(scope, loaded.clone());
        loaded
    }

    fn persist_locked(
        &self,
        guard: &mut HashMap<String, DynamicUserProfile>,
        mut prof: DynamicUserProfile,
    ) -> Result<DynamicUserProfile> {
        let scope = sanitize_scope(&prof.user_id);
        prof.updated_at = now();
        fs::create_dir_all(&self.dir)?;
        crate::save(&self.profile_path(&scope), &prof)?;
        guard.insert(scope, prof.clone());
        Ok(prof)
    }

    pub fn get(&self, user_scope: &str) -> DynamicUserProfile {
        let mut guard = self.profiles.lock().unwrap();
        self.load_or_create_locked(&mut guard, user_scope)
    }

    /// Exports the user's complete standalone profile JSON for backup/portability.
    pub fn export_json(&self, user_scope: &str) -> Result<String> {
        let prof = self.get(user_scope);
        serde_json::to_string_pretty(&prof).map_err(|e| error(500, e.to_string()))
    }

    /// Toggles personalized learning on/off without erasing history or favorites.
    pub fn set_personalization_enabled(
        &self,
        user_scope: &str,
        enabled: bool,
    ) -> Result<DynamicUserProfile> {
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, user_scope);
        prof.personalization_enabled = enabled;
        self.persist_locked(&mut guard, prof)
    }

    /// Resets learned profile & feedback statistics for this user ONLY — strictly does NOT
    /// delete reading history, favorites, or downloads (Section 12).
    pub fn reset_profile(&self, user_scope: &str) -> Result<DynamicUserProfile> {
        let mut guard = self.profiles.lock().unwrap();
        let scope = sanitize_scope(user_scope);
        let fresh = DynamicUserProfile::new(&scope);
        self.persist_locked(&mut guard, fresh)
    }

    /// Records a verified reading behavior event (Section 5).
    /// - Accumulates unique viewed pages across sessions for the SAME `work_id`.
    /// - Updates prior interest contribution cleanly (e.g. 8 -> 22 pages, or early negative -> later complete).
    /// - Idempotent when `event_id` is supplied.
    pub fn record_reading_progress(
        &self,
        user_scope: &str,
        ev: ReadingProgressEvent,
        cfg: &ProfileTuningConfig,
    ) -> Result<(ReadingScoreOutcome, DynamicUserProfile)> {
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, user_scope);
        let ts = now();

        if let Some(ref eid) = ev.event_id
            && !eid.is_empty()
            && prof.has_processed_event(eid)
        {
            let cur_pages = prof
                .work_read_states
                .get(&ev.work_id)
                .map(|w| w.unique_pages_viewed.len() as u32)
                .unwrap_or(0);
            let out = compute_reading_interest_score(cur_pages, ev.total_pages, ev.active_exit, cfg);
            return Ok((out, prof));
        }

        let state = prof
            .work_read_states
            .entry(ev.work_id.clone())
            .or_insert_with(|| WorkReadState {
                work_id: ev.work_id.clone(),
                total_pages: ev.total_pages,
                ..Default::default()
            });
        if ev.total_pages > state.total_pages {
            state.total_pages = ev.total_pages;
        }
        let mut page_set: HashSet<u32> = state.unique_pages_viewed.iter().copied().collect();
        for &p in &ev.viewed_pages {
            if p > 0 && (state.total_pages == 0 || p <= state.total_pages) {
                page_set.insert(p);
            }
        }
        let mut sorted_pages: Vec<u32> = page_set.into_iter().collect();
        sorted_pages.sort_unstable();
        state.unique_pages_viewed = sorted_pages;

        let unique_count = state.unique_pages_viewed.len() as u32;
        let total_pages = state.total_pages;
        let outcome = compute_reading_interest_score(unique_count, total_pages, ev.active_exit, cfg);

        let prev_score = state.last_interest_score;
        let prev_valid = state.counted_as_valid_sample;
        let prev_completed = state.completed;
        let prev_contrib = state.cumulative_contribution;

        // Calculate delta contribution cleanly (reverses prior negative if user later reads >= 18 pages!)
        let mut target_read_score = outcome.interest_score;
        if outcome.completed && outcome.is_valid_sample {
            target_read_score = (target_read_score + 0.15).min(1.15);
        }
        let mut delta = target_read_score - prev_score;

        // Repeat valid reading session bonus (+2.0, subject to per-work cap!)
        let is_repeat_valid = prev_valid && outcome.is_valid_sample && !ev.viewed_pages.is_empty() && delta.abs() < 1e-6;
        if is_repeat_valid {
            state.valid_read_sessions += 1;
            delta = WEIGHT_REPEAT_VALID_READ;
        } else if outcome.is_valid_sample && !prev_valid {
            state.valid_read_sessions = state.valid_read_sessions.max(1);
        }

        // Enforce per-work contribution cap [-6.0, +8.0]
        let clamped_next = (prev_contrib + delta).clamp(PER_WORK_WEIGHT_MIN, PER_WORK_WEIGHT_MAX);
        let applied_delta = clamped_next - prev_contrib;

        state.last_interest_score = target_read_score;
        state.cumulative_contribution = clamped_next;
        state.completed = prev_completed || outcome.completed;
        state.last_updated_at = ts;

        let newly_valid = outcome.is_valid_sample && !prev_valid;
        if newly_valid {
            state.counted_as_valid_sample = true;
        }
        let newly_recovery_valid =
            prof.mode == RecommendationMode::Recovery && outcome.is_valid_sample && !state.counted_in_recovery;
        if newly_recovery_valid {
            state.counted_in_recovery = true;
        }
        let newly_short_complete = outcome.is_short_completion && !prev_completed;
        let _ = state;

        if newly_valid {
            prof.valid_sample_count += 1;
            prof.interest_counts.valid_read_works += 1;
        }
        if newly_recovery_valid {
            prof.recovery_valid_samples += 1;
        }
        if newly_short_complete {
            prof.interest_counts.short_read_completions += 1;
        }

        if let Some(eid) = ev.event_id.filter(|s| !s.is_empty()) {
            prof.record_event_id(eid.clone());
            if applied_delta.abs() > 1e-6 && prof.personalization_enabled {
                let has_valid_emb = ev
                    .embedding
                    .as_deref()
                    .is_some_and(|e| is_valid_compatible_embedding(e, None, None));
                Self::apply_learning_sample(
                    &mut prof,
                    FeedbackSample {
                        event_id: eid,
                        work_id: ev.work_id,
                        title: None,
                        provider_id: None,
                        gallery_id: None,
                        category: None,
                        cover_url: None,
                        kind: if outcome.is_short_completion {
                            "short_complete".into()
                        } else {
                            "read".into()
                        },
                        source_reliability: FeedbackSourceReliability::Realtime,
                        weight: applied_delta,
                        half_life_days: HALF_LIFE_VALID_READ_DAYS,
                        timestamp_ms: ts,
                        tags: ev.tags,
                        utd_concept_ids: Vec::new(),
                        authors: ev.authors,
                        language: ev.language,
                        pages: (total_pages > 0).then_some(total_pages),
                        pages_viewed: (unique_count > 0).then_some(unique_count),
                        embedding: if has_valid_emb { ev.embedding } else { None },
                        embedding_model_version: has_valid_emb.then(|| DINOV2_MODEL_VERSION.into()),
                        embedding_preprocess_version: has_valid_emb
                            .then(|| DINOV2_PREPROCESS_VERSION.into()),
                    },
                    cfg,
                    None,
                );
            }
        } else if applied_delta.abs() > 1e-6 && prof.personalization_enabled {
            let has_valid_emb = ev
                .embedding
                .as_deref()
                .is_some_and(|e| is_valid_compatible_embedding(e, None, None));
            Self::apply_learning_sample(
                &mut prof,
                FeedbackSample {
                    event_id: format!("rd_{}_{}", ev.work_id, ts),
                    work_id: ev.work_id,
                    title: None,
                    provider_id: None,
                    gallery_id: None,
                    category: None,
                    cover_url: None,
                    kind: if outcome.is_short_completion {
                        "short_complete".into()
                    } else {
                        "read".into()
                    },
                    source_reliability: FeedbackSourceReliability::Realtime,
                    weight: applied_delta,
                    half_life_days: HALF_LIFE_VALID_READ_DAYS,
                    timestamp_ms: ts,
                    tags: ev.tags,
                    utd_concept_ids: Vec::new(),
                    authors: ev.authors,
                    language: ev.language,
                    pages: (total_pages > 0).then_some(total_pages),
                    pages_viewed: (unique_count > 0).then_some(unique_count),
                    embedding: if has_valid_emb { ev.embedding } else { None },
                    embedding_model_version: has_valid_emb.then(|| DINOV2_MODEL_VERSION.into()),
                    embedding_preprocess_version: has_valid_emb
                        .then(|| DINOV2_PREPROCESS_VERSION.into()),
                },
                cfg,
                None,
            );
        }

        Self::check_mode_transition(&mut prof, cfg, ts);
        let saved = self.persist_locked(&mut guard, prof)?;
        Ok((outcome, saved))
    }

    /// Records an explicit user action (`like` +5, `favorite` +3, `dislike` -5, `click` +0.1).
    /// Strictly idempotent by `event_id` and enforces per-work contribution limits.
    pub fn record_explicit_feedback(
        &self,
        user_scope: &str,
        ev: ExplicitFeedbackEvent,
        cfg: &ProfileTuningConfig,
    ) -> Result<DynamicUserProfile> {
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, user_scope);
        let ts = now();

        if let Some(ref eid) = ev.event_id
            && !eid.is_empty()
            && prof.has_processed_event(eid)
        {
            return Ok(prof);
        }

        let (raw_w, half_life) = match ev.action.trim().to_ascii_lowercase().as_str() {
            "like" => {
                prof.interest_counts.likes += 1;
                (WEIGHT_EXPLICIT_LIKE, HALF_LIFE_LIKE_DAYS)
            }
            "favorite" => {
                prof.interest_counts.favorites += 1;
                (WEIGHT_FAVORITE, HALF_LIFE_FAVORITE_DAYS)
            }
            "dislike" => {
                prof.interest_counts.dislikes += 1;
                (WEIGHT_EXPLICIT_DISLIKE, HALF_LIFE_LIKE_DAYS)
            }
            "click" => {
                prof.interest_counts.clicks += 1;
                (WEIGHT_NORMAL_CLICK, HALF_LIFE_CLICK_DAYS)
            }
            _ => return Err(error(400, "不支持的反馈类型")),
        };

        let work_state = prof
            .work_read_states
            .entry(ev.work_id.clone())
            .or_insert_with(|| WorkReadState {
                work_id: ev.work_id.clone(),
                ..Default::default()
            });
        let next_c =
            (work_state.cumulative_contribution + raw_w).clamp(PER_WORK_WEIGHT_MIN, PER_WORK_WEIGHT_MAX);
        let applied = next_c - work_state.cumulative_contribution;
        work_state.cumulative_contribution = next_c;
        work_state.last_updated_at = ts;

        let eid = ev
            .event_id
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("fb_{}_{}_{}", ev.action, ev.work_id, ts));
        prof.record_event_id(eid.clone());

        if applied.abs() > 1e-6 && prof.personalization_enabled {
            let has_valid_emb = ev
                .embedding
                .as_deref()
                .is_some_and(|e| is_valid_compatible_embedding(e, None, None));
            Self::apply_learning_sample(
                &mut prof,
                FeedbackSample {
                    event_id: eid,
                    work_id: ev.work_id,
                    title: None,
                    provider_id: None,
                    gallery_id: None,
                    category: None,
                    cover_url: None,
                    kind: ev.action,
                    source_reliability: FeedbackSourceReliability::Realtime,
                    weight: applied,
                    half_life_days: half_life,
                    timestamp_ms: ts,
                    tags: ev.tags,
                    utd_concept_ids: Vec::new(),
                    authors: ev.authors,
                    language: ev.language,
                    pages: ev.pages,
                    pages_viewed: None,
                    embedding: if has_valid_emb { ev.embedding } else { None },
                    embedding_model_version: has_valid_emb.then(|| DINOV2_MODEL_VERSION.into()),
                    embedding_preprocess_version: has_valid_emb
                        .then(|| DINOV2_PREPROCESS_VERSION.into()),
                },
                cfg,
                None,
            );
        }

        Self::check_mode_transition(&mut prof, cfg, ts);
        self.persist_locked(&mut guard, prof)
    }

    fn push_history_snapshot(
        prof: &mut DynamicUserProfile,
        ts: u64,
        marker: Option<&str>,
        marker_label: Option<&str>,
        source_reliability: FeedbackSourceReliability,
        force: bool,
    ) {
        let should_push = force
            || marker.is_some()
            || prof.history_snapshots.is_empty()
            || prof.history_snapshots.last().is_some_and(|last| {
                ts.saturating_sub(last.timestamp_ms) >= 60_000
                    || prof.representative_samples.len().abs_diff(last.sample_count) >= 2
            });
        if !should_push {
            return;
        }
        let snap = build_history_snapshot(prof, ts, marker, marker_label, source_reliability);
        if snap.current_fp16_b64.is_none() && marker.is_none() {
            return;
        }
        if prof.history_snapshots.len() >= MAX_HISTORY_SNAPSHOTS {
            // Preserve milestone snapshots if possible when trimming oldest ordinary snapshots
            if let Some(pos) = prof.history_snapshots.iter().position(|s| s.marker.is_none()) {
                prof.history_snapshots.remove(pos);
            } else {
                prof.history_snapshots.remove(0);
            }
        }
        prof.history_snapshots.push(snap);
    }

    fn apply_learning_sample(
        prof: &mut DynamicUserProfile,
        mut sample: FeedbackSample,
        cfg: &ProfileTuningConfig,
        weighting_tags_override: Option<&[String]>,
    ) {
        // Strictly reject malformed tags (`[object Object]`, `null`, `undefined`, etc.) at write time!
        let (clean_sample_tags, _) = sanitize_tag_list(&sample.tags);
        sample.tags = clean_sample_tags;

        let ts = sample.timestamp_ms;
        let w = sample.weight;
        let reliability = sample.source_reliability;
        let dim = prof.embedding_dim.max(DINOV2_EMBEDDING_DIM);
        let pre_centroid =
            compute_centroid_384d(&prof.representative_samples, ts, HALF_LIFE_CURRENT_DAYS, dim);
        let pre_pos_centers = prof.positive_long_centers.len();
        let pre_neg_centers = prof.negative_centers.len();
        let sample_event_id = sample.event_id.clone();
        let sample_work_id = sample.work_id.clone();
        let sample_has_emb = sample.embedding.as_deref().is_some_and(|e| {
            is_valid_compatible_embedding(
                e,
                sample.embedding_model_version.as_deref(),
                sample.embedding_preprocess_version.as_deref(),
            )
        });
        let sample_emb_clone = sample.embedding.clone();

        // Update UTD tags & tag-combo weights (deduplicated per work so same concept is never double-counted)
        let mut seen_tag_keys = HashSet::new();
        let clean_tags: Vec<String> = weighting_tags_override
            .unwrap_or(&sample.tags)
            .iter()
            .filter(|t| !is_invalid_tag_token(t))
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty() && seen_tag_keys.insert(t.clone()))
            .collect();
        for t in &clean_tags {
            let entry = prof.tag_weights.entry(t.clone()).or_default();
            let decayed = entry.weight * decay_factor(ts.saturating_sub(entry.last_updated_at), sample.half_life_days);
            entry.weight = (decayed + w).clamp(-30.0, 50.0);
            entry.count += 1;
            entry.last_updated_at = ts;
        }
        // Weight each unique UTD Concept ID at most once per work!
        let mut seen_concepts = HashSet::new();
        for cid in &sample.utd_concept_ids {
            if cid.is_empty() || !seen_concepts.insert(cid.clone()) {
                continue;
            }
            let entry = prof.utd_concept_weights.entry(cid.clone()).or_default();
            let decayed = entry.weight * decay_factor(ts.saturating_sub(entry.last_updated_at), sample.half_life_days);
            entry.weight = (decayed + w).clamp(-30.0, 50.0);
            entry.count += 1;
            entry.last_updated_at = ts;
        }
        // Track top tag pairs (combos) for active FSS multi-tag recall
        if w > 0.0 && clean_tags.len() >= 2 {
            let limit = clean_tags.len().min(4);
            for i in 0..limit {
                for j in (i + 1)..limit {
                    let pair = if clean_tags[i] <= clean_tags[j] {
                        format!("{}|{}", clean_tags[i], clean_tags[j])
                    } else {
                        format!("{}|{}", clean_tags[j], clean_tags[i])
                    };
                    let entry = prof.tag_combo_weights.entry(pair).or_default();
                    entry.weight = (entry.weight + w * 0.5).clamp(0.0, 40.0);
                    entry.count += 1;
                    entry.last_updated_at = ts;
                }
            }
        }

        // Update UTD-unified author weights
        let mut seen_authors = HashSet::new();
        for a in &sample.authors {
            let clean = a.trim().to_ascii_lowercase();
            if clean.is_empty() || !seen_authors.insert(clean.clone()) {
                continue;
            }
            let entry = prof.author_weights.entry(clean).or_default();
            let decayed = entry.weight * decay_factor(ts.saturating_sub(entry.last_updated_at), sample.half_life_days);
            entry.weight = (decayed + w).clamp(-30.0, 50.0);
            entry.count += 1;
            entry.last_updated_at = ts;
        }

        // Update language & page preferences on positive feedback
        if w > 0.0 {
            if let Some(ref lang) = sample.language {
                let l = lang.trim().to_ascii_lowercase();
                if !l.is_empty() {
                    let cur = prof.language_weights.entry(l).or_insert(0.0);
                    *cur = (*cur + w).min(100.0);
                }
            }
            if let Some(p) = sample.pages
                && p > 0
            {
                let n = f64::from(prof.page_pref_samples.min(100));
                prof.page_pref_mean = (prof.page_pref_mean * n + f64::from(p)) / (n + 1.0);
                prof.page_pref_samples = prof.page_pref_samples.saturating_add(1);
            }
        }

        // Update Spherical K-Means visual centers if cover embedding is present & valid!
        if sample_has_emb && let Some(ref emb) = sample.embedding {
            if w > 0.0 {
                let pos_count = prof
                    .representative_samples
                    .iter()
                    .filter(|s| s.weight > 0.0 && s.embedding.is_some())
                    .count()
                    + 1;
                let max_c = target_positive_centers(pos_count);
                update_spherical_centers(&mut prof.positive_long_centers, emb, w, max_c, ts);
                update_spherical_centers(&mut prof.positive_short_centers, emb, w, max_c.min(4), ts);
            } else if w < 0.0 {
                update_spherical_centers(
                    &mut prof.negative_centers,
                    emb,
                    w.abs(),
                    MAX_NEGATIVE_CENTERS,
                    ts,
                );
            }
        }

        // Retain bounded representative sample ring for recalibration / drift recovery
        if prof.representative_samples.len() >= MAX_REPRESENTATIVE_SAMPLES {
            prof.representative_samples.remove(0);
        }
        prof.representative_samples.push(sample);

        prof.interest_counts.total_learning_samples += 1;
        prof.samples_since_light_cal += 1;
        prof.samples_since_deep_cal += 1;
        prof.profile_revision += 1;

        let created_new_center = prof.positive_long_centers.len() > pre_pos_centers
            || prof.negative_centers.len() > pre_neg_centers;
        let mut triggered_cal = false;

        // Automatic Light (every 20) & Deep (every 200) Calibration (Section 12)
        if prof.samples_since_deep_cal >= cfg.deep_calibration_interval {
            Self::run_calibration_locked(prof, true, ts);
            triggered_cal = true;
        } else if prof.samples_since_light_cal >= cfg.light_calibration_interval {
            Self::run_calibration_locked(prof, false, ts);
            triggered_cal = true;
        }

        // Measure actual pre/post 384-d interest centroid shift for key impact analysis (Section 4)
        let post_centroid =
            compute_centroid_384d(&prof.representative_samples, ts, HALF_LIFE_CURRENT_DAYS, dim);
        let measured_shift = match (&pre_centroid, &post_centroid) {
            (Some(a), Some(b)) => vec_distance_384d(a, b),
            (None, Some(_)) => 0.12,
            _ => 0.0,
        };
        if sample_has_emb {
            let related_center_idx = sample_emb_clone.as_deref().and_then(|emb| {
                prof.positive_long_centers
                    .iter()
                    .enumerate()
                    .max_by(|a, b| {
                        cosine_sim(emb, &a.1.vector)
                            .partial_cmp(&cosine_sim(emb, &b.1.vector))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(i, _)| i)
            });
            let mut reasons = Vec::new();
            if w >= 3.0 {
                reasons.push("高权重正向反馈".into());
            } else if w <= -3.0 {
                reasons.push("高权重负向反馈".into());
            }
            if created_new_center {
                reasons.push("促使新视觉偏好中心形成".into());
            }
            if measured_shift >= 0.04 {
                reasons.push("显著推动兴趣重心移动".into());
            }
            if triggered_cal {
                reasons.push("触发画像自动校准".into());
            }
            if prof.impact_events.len() >= MAX_IMPACT_RECORDS {
                prof.impact_events.remove(0);
            }
            prof.impact_events.push(SampleImpactRecord {
                event_id: sample_event_id,
                work_id: sample_work_id,
                timestamp_ms: ts,
                measured_shift_384d: (measured_shift * 10000.0).round() / 10000.0,
                is_measured: true,
                created_new_center,
                triggered_calibration: triggered_cal,
                triggered_rollback: false,
                related_center_idx,
                reasons,
            });
            Self::push_history_snapshot(prof, ts, None, None, reliability, created_new_center);
        }
    }

    fn run_calibration_locked(prof: &mut DynamicUserProfile, deep: bool, ts: u64) {
        if deep {
            prof.positive_long_centers = recalibrate_centers_from_samples(
                &prof.representative_samples,
                true,
                false,
                ts,
                MAX_POSITIVE_CENTERS,
            );
            prof.positive_short_centers = recalibrate_centers_from_samples(
                &prof.representative_samples,
                true,
                true,
                ts,
                4,
            );
            prof.negative_centers = recalibrate_centers_from_samples(
                &prof.representative_samples,
                false,
                false,
                ts,
                MAX_NEGATIVE_CENTERS,
            );
            prof.samples_since_deep_cal = 0;
            prof.samples_since_light_cal = 0;
            // On deep calibration, if a PCA basis already exists, refit with Procrustes alignment!
            if let Some(ref old_basis) = prof.pca_basis.clone() {
                let dim = prof.embedding_dim.max(DINOV2_EMBEDDING_DIM);
                let embs: Vec<&[f32]> = prof
                    .representative_samples
                    .iter()
                    .filter_map(|s| s.embedding.as_deref().filter(|e| e.len() == dim))
                    .collect();
                if let Some(mut fresh) = fit_pca_basis(&embs, old_basis.version + 1, ts) {
                    align_pca_procrustes(old_basis, &mut fresh, &embs);
                    prof.pca_basis = Some(fresh);
                }
            }
            Self::push_history_snapshot(
                prof,
                ts,
                Some("deep_calibration"),
                Some("深度画像校准"),
                FeedbackSourceReliability::Realtime,
                true,
            );
        } else {
            maintain_centers(&mut prof.positive_long_centers, ts, MAX_POSITIVE_CENTERS);
            maintain_centers(&mut prof.positive_short_centers, ts, 4);
            maintain_centers(&mut prof.negative_centers, ts, MAX_NEGATIVE_CENTERS);
            prof.samples_since_light_cal = 0;
            Self::push_history_snapshot(
                prof,
                ts,
                Some("calibration"),
                Some("轻量画像校准"),
                FeedbackSourceReliability::Realtime,
                true,
            );
        }
        prof.last_calibrated_at = Some(ts);
        prof.profile_revision += 1;
    }

    fn check_mode_transition(prof: &mut DynamicUserProfile, cfg: &ProfileTuningConfig, ts: u64) {
        match prof.mode {
            RecommendationMode::General => {
                if prof.valid_sample_count >= cfg.maturity_sample_count {
                    prof.mode = RecommendationMode::Personalized;
                    prof.personalized_batches_done = 0;
                    Self::push_history_snapshot(
                        prof,
                        ts,
                        Some("mode_switch"),
                        Some("切换至个性化画像推荐"),
                        FeedbackSourceReliability::Realtime,
                        true,
                    );
                }
            }
            RecommendationMode::Recovery => {
                // Section 9.3: MUST accumulate NEW mature samples AFTER rollback, NEVER reuse
                // pre-rollback `valid_sample_count`!
                if prof.recovery_valid_samples >= cfg.maturity_sample_count {
                    Self::run_calibration_locked(prof, true, ts);
                    prof.mode = RecommendationMode::Personalized;
                    prof.personalized_batches_done = 0;
                    prof.drift_counters = DriftCounterVector::default();
                    prof.recovery_started_at = None;
                    Self::push_history_snapshot(
                        prof,
                        ts,
                        Some("mode_switch"),
                        Some("恢复个性化画像推荐"),
                        FeedbackSourceReliability::Realtime,
                        true,
                    );
                }
            }
            RecommendationMode::Personalized => {}
        }
    }

    /// Manual profile recalibration triggered from Management UI.
    pub fn recalibrate_now(&self, user_scope: &str, deep: bool) -> Result<DynamicUserProfile> {
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, user_scope);
        let ts = now();
        Self::run_calibration_locked(&mut prof, deep, ts);
        self.persist_locked(&mut guard, prof)
    }

    /// Marks completion of a Personalized recommendation batch (advances smooth blend ramp).
    pub fn note_personalized_batch_published(&self, user_scope: &str) {
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, user_scope);
        if prof.mode == RecommendationMode::Personalized {
            prof.personalized_batches_done = prof.personalized_batches_done.saturating_add(1);
            let _ = self.persist_locked(&mut guard, prof);
        }
    }

    // =========================================================================
    // Home Interaction Telemetry, CTR Windows & Drift Rollback (Sections 10 & 11)
    // =========================================================================

    /// Ingests valid homepage impressions & clicks and settles a calibration window once
    /// `pending_window_impressions >= ctr_min_impressions` (default 100).
    ///
    /// - Strictly ignores visits where `batch.valid_interaction == false` (Section 10.1).
    /// - Deduplicates `(session_id, work_id)` so repeated scrolling never double-counts.
    /// - Backfills 1 impression for directly clicked cards not yet observed for 1s.
    pub fn record_home_telemetry(
        &self,
        user_scope: &str,
        batch: HomeTelemetryBatch,
        cfg: &ProfileTuningConfig,
    ) -> Result<(Option<CtrWindowSummary>, DynamicUserProfile)> {
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, user_scope);

        // Section 10.1: Invalid visit (no scroll, no click) -> NEVER count or penalize!
        if !batch.valid_interaction || batch.session_id.trim().is_empty() {
            return Ok((None, prof));
        }

        let sid = batch.session_id.trim();
        let mut seen_imp: HashSet<String> = prof.ctr_stats.seen_impression_keys.iter().cloned().collect();
        let mut seen_clk: HashSet<String> = prof.ctr_stats.seen_click_keys.iter().cloned().collect();

        let mut added_imp = 0u64;
        let mut added_clk = 0u64;
        let mut clicked_embeddings: Vec<Vec<f32>> = Vec::new();

        for imp in &batch.impressions {
            if imp.work_id.trim().is_empty() {
                continue;
            }
            let k = format!("{sid}:{}", imp.work_id);
            if seen_imp.insert(k.clone()) {
                prof.ctr_stats.seen_impression_keys.push(k);
                prof.ctr_stats.total_valid_impressions += 1;
                prof.ctr_stats.pending_window_impressions += 1;
                if imp.visual_matched {
                    prof.ctr_stats.pending_window_visual_impressions += 1;
                }
                if imp.tag_matched {
                    prof.ctr_stats.pending_window_tag_impressions += 1;
                }
                added_imp += 1;
            }
        }

        for clk in &batch.clicks {
            if clk.work_id.trim().is_empty() {
                continue;
            }
            let k = format!("{sid}:{}", clk.work_id);
            // Section 10.2: Direct click backfills 1 valid impression if not already recorded!
            if seen_imp.insert(k.clone()) {
                prof.ctr_stats.seen_impression_keys.push(k.clone());
                prof.ctr_stats.total_valid_impressions += 1;
                prof.ctr_stats.pending_window_impressions += 1;
                if clk.visual_matched {
                    prof.ctr_stats.pending_window_visual_impressions += 1;
                }
                if clk.tag_matched {
                    prof.ctr_stats.pending_window_tag_impressions += 1;
                }
                added_imp += 1;
            }
            if seen_clk.insert(k.clone()) {
                prof.ctr_stats.seen_click_keys.push(k);
                prof.ctr_stats.total_valid_clicks += 1;
                prof.ctr_stats.pending_window_clicks += 1;
                if clk.visual_matched {
                    prof.ctr_stats.pending_window_visual_clicks += 1;
                }
                if clk.tag_matched {
                    prof.ctr_stats.pending_window_tag_clicks += 1;
                }
                if let Some(ref e) = clk.embedding {
                    clicked_embeddings.push(e.clone());
                }
                added_clk += 1;
            }
        }

        // Bound dedup key lists cleanly
        if prof.ctr_stats.seen_impression_keys.len() > 2000 {
            let drain_n = prof.ctr_stats.seen_impression_keys.len() - 1500;
            prof.ctr_stats.seen_impression_keys.drain(0..drain_n);
        }
        if prof.ctr_stats.seen_click_keys.len() > 1000 {
            let drain_n = prof.ctr_stats.seen_click_keys.len() - 750;
            prof.ctr_stats.seen_click_keys.drain(0..drain_n);
        }

        if added_imp == 0 && added_clk == 0 {
            return Ok((None, prof));
        }

        // Settle calibration window ONLY when minimum valid impressions reached (default 100),
        // and settle each batch of events AT MOST ONCE!
        let mut settled = None;
        if prof.ctr_stats.pending_window_impressions >= cfg.ctr_min_impressions {
            let ts = now();
            let imps = prof.ctr_stats.pending_window_impressions;
            let clks = prof.ctr_stats.pending_window_clicks;
            let ctr = (clks as f64) / (imps.max(1) as f64);

            let vis_imps = prof.ctr_stats.pending_window_visual_impressions;
            let vis_clks = prof.ctr_stats.pending_window_visual_clicks;
            let tag_imps = prof.ctr_stats.pending_window_tag_impressions;
            let tag_clks = prof.ctr_stats.pending_window_tag_clicks;

            // Reset window counters immediately so events can NEVER be double-settled
            prof.ctr_stats.pending_window_impressions = 0;
            prof.ctr_stats.pending_window_clicks = 0;
            prof.ctr_stats.pending_window_visual_impressions = 0;
            prof.ctr_stats.pending_window_visual_clicks = 0;
            prof.ctr_stats.pending_window_tag_impressions = 0;
            prof.ctr_stats.pending_window_tag_clicks = 0;
            prof.ctr_stats.last_settled_ctr = Some(ctr);

            let eps = 1e-9;
            let outcome = if ctr + eps >= cfg.ctr_positive_threshold {
                // Section 11.2: Positive Feedback (CTR >= 5%)
                prof.drift_counters.overall = prof.drift_counters.overall.saturating_sub(1);
                if vis_imps >= 10 && (vis_clks as f64 / vis_imps as f64) + eps >= cfg.ctr_positive_threshold {
                    prof.drift_counters.visual = prof.drift_counters.visual.saturating_sub(1);
                }
                if tag_imps >= 10 && (tag_clks as f64 / tag_imps as f64) + eps >= cfg.ctr_positive_threshold {
                    prof.drift_counters.tags = prof.drift_counters.tags.saturating_sub(1);
                }
                // Modestly boost confidence ONLY for centers matched by clicked works (bounded <= 1.4)
                for emb in &clicked_embeddings {
                    if let Some(best) = prof
                        .positive_long_centers
                        .iter_mut()
                        .max_by(|a, b| {
                            cosine_sim(emb, &a.vector)
                                .partial_cmp(&cosine_sim(emb, &b.vector))
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                    {
                        best.confidence = (best.confidence + 0.05).min(1.4);
                    }
                }
                // Save verified stable snapshot for future rollback interpolation!
                prof.last_stable_snapshot = Some(Box::new(StableProfileSnapshot {
                    saved_at: ts,
                    profile_revision: prof.profile_revision,
                    positive_long_centers: prof.positive_long_centers.clone(),
                    positive_short_centers: prof.positive_short_centers.clone(),
                    negative_centers: prof.negative_centers.clone(),
                    tag_weights: prof.tag_weights.clone(),
                    author_weights: prof.author_weights.clone(),
                }));
                "positive"
            } else if ctr + eps >= cfg.ctr_negative_threshold {
                // Section 11.3: Neutral Feedback (2% <= CTR < 5%) -> preserve profile, zero drift change!
                "neutral"
            } else {
                // Section 11.4 & 11.5: Negative Feedback (CTR < 2%)
                prof.drift_counters.overall = prof.drift_counters.overall.saturating_add(1);
                // Dimension-specific drift ONLY when attribution evidence exists!
                if vis_imps >= 10 && (vis_clks as f64 / vis_imps as f64) < cfg.ctr_negative_threshold {
                    prof.drift_counters.visual = prof.drift_counters.visual.saturating_add(1);
                }
                if tag_imps >= 10 && (tag_clks as f64 / tag_imps as f64) < cfg.ctr_negative_threshold {
                    prof.drift_counters.tags = prof.drift_counters.tags.saturating_add(1);
                }

                // Interpolate 80% current + 20% last_stable_snapshot when available
                if let Some(ref stable) = prof.last_stable_snapshot {
                    for (cur, st) in prof
                        .positive_long_centers
                        .iter_mut()
                        .zip(stable.positive_long_centers.iter())
                    {
                        if cur.vector.len() == st.vector.len() {
                            for (a, &b) in cur.vector.iter_mut().zip(st.vector.iter()) {
                                *a = 0.8 * (*a) + 0.2 * b;
                            }
                            let _ = l2_normalize(&mut cur.vector);
                            cur.confidence = (cur.confidence * 0.90).max(0.25);
                        }
                    }
                } else {
                    for c in &mut prof.positive_long_centers {
                        c.confidence = (c.confidence * 0.85).max(0.25);
                    }
                }

                // Trigger RECOVERY mode once overall drift counter reaches threshold (default 3)!
                if prof.drift_counters.overall >= cfg.drift_rollback_threshold
                    && prof.mode == RecommendationMode::Personalized
                {
                    prof.mode = RecommendationMode::Recovery;
                    prof.recovery_started_at = Some(ts);
                    prof.recovery_valid_samples = 0;
                    prof.personalized_batches_done = 0;
                    // Reset `counted_in_recovery` flags so ONLY fresh reads after rollback count!
                    for ws in prof.work_read_states.values_mut() {
                        ws.counted_in_recovery = false;
                    }
                    Self::push_history_snapshot(
                        &mut prof,
                        ts,
                        Some("rollback_recovery"),
                        Some("CTR 偏低触发画像回退至恢复模式"),
                        FeedbackSourceReliability::Realtime,
                        true,
                    );
                } else {
                    Self::push_history_snapshot(
                        &mut prof,
                        ts,
                        Some("drift_warning"),
                        Some("检测到推荐 CTR 偏低并平滑校准"),
                        FeedbackSourceReliability::Realtime,
                        true,
                    );
                }
                "negative"
            };

            let summary = CtrWindowSummary {
                settled_at: ts,
                impressions: imps,
                clicks: clks,
                ctr,
                outcome: outcome.into(),
                profile_version: prof.profile_revision,
                mode_after: prof.mode,
            };
            prof.ctr_stats.recent_windows.push(summary.clone());
            if prof.ctr_stats.recent_windows.len() > 20 {
                prof.ctr_stats.recent_windows.remove(0);
            }
            prof.last_calibrated_at = Some(ts);
            settled = Some(summary);
        }

        let saved = self.persist_locked(&mut guard, prof)?;
        Ok((settled, saved))
    }

    /// Evaluates a candidate work's cover embedding against this user's positive (long + short)
    /// and negative visual centers -> returns `(score in [0, 1], known)`.
    pub fn score_visual_embedding(&self, user_scope: &str, work_vec: &[f32]) -> (f64, bool) {
        let prof = self.get(user_scope);
        Self::score_visual_for_profile(&prof, work_vec)
    }

    pub fn score_visual_for_profile(prof: &DynamicUserProfile, work_vec: &[f32]) -> (f64, bool) {
        if !prof.personalization_enabled
            || work_vec.len() != prof.embedding_dim
            || (prof.positive_long_centers.is_empty() && prof.positive_short_centers.is_empty())
        {
            return (0.5, false);
        }

        let best_weighted = |centers: &[VisualCenter]| -> Option<f64> {
            centers
                .iter()
                .map(|c| cosine_sim(work_vec, &c.vector) * c.confidence.clamp(0.4, 1.3))
                .fold(None, |acc: Option<f64>, v| {
                    Some(acc.map_or(v, |prev| prev.max(v)))
                })
        };

        let long_s = best_weighted(&prof.positive_long_centers);
        let short_s = best_weighted(&prof.positive_short_centers);
        let pos_cos = match (long_s, short_s) {
            (Some(l), Some(s)) => 0.60 * l + 0.40 * s,
            (Some(l), None) => l,
            (None, Some(s)) => s,
            (None, None) => return (0.5, false),
        };
        let neg_penalty = best_weighted(&prof.negative_centers)
            .filter(|&v| v > 0.35)
            .map(|v| (v - 0.35) * 0.65)
            .unwrap_or(0.0);

        // Map cosine similarity `[-1, 1]` -> `[0, 1]` and subtract negative center penalty
        let score = (((pos_cos + 1.0) * 0.5) - neg_penalty).clamp(0.0, 1.0);
        (score, true)
    }

    /// Returns a compact status summary for the Management UI (`GET /api/profile/status`).
    pub fn status_summary(&self, user_scope: &str, cfg: &ProfileTuningConfig) -> ProfileStatusSummary {
        let prof = self.get(user_scope);
        let maturity_target = cfg.maturity_sample_count.max(1);
        let progress_count = if prof.mode == RecommendationMode::Recovery {
            prof.recovery_valid_samples
        } else {
            prof.valid_sample_count
        };
        let mut top_tags: Vec<(String, f64)> = prof
            .tag_weights
            .iter()
            .filter(|(_, w)| w.weight > 0.1)
            .map(|(k, w)| (k.clone(), (w.weight * 100.0).round() / 100.0))
            .collect();
        top_tags.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        top_tags.truncate(8);

        let mut top_authors: Vec<(String, f64)> = prof
            .author_weights
            .iter()
            .filter(|(_, w)| w.weight > 0.1)
            .map(|(k, w)| (k.clone(), (w.weight * 100.0).round() / 100.0))
            .collect();
        top_authors.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        top_authors.truncate(6);

        ProfileStatusSummary {
            user_id: prof.user_id.clone(),
            mode: prof.mode,
            personalization_enabled: prof.personalization_enabled,
            personalization_blend: prof.personalization_blend(),
            valid_sample_count: prof.valid_sample_count,
            maturity_target,
            maturity_progress: ((progress_count as f64) / (maturity_target as f64)).clamp(0.0, 1.0),
            recovery_valid_samples: prof.recovery_valid_samples,
            positive_center_count: prof.positive_long_centers.len(),
            short_center_count: prof.positive_short_centers.len(),
            negative_center_count: prof.negative_centers.len(),
            total_learning_samples: prof.interest_counts.total_learning_samples,
            last_calibrated_at: prof.last_calibrated_at,
            recent_ctr: prof.ctr_stats.last_settled_ctr,
            pending_window_impressions: prof.ctr_stats.pending_window_impressions,
            pending_window_clicks: prof.ctr_stats.pending_window_clicks,
            ctr_min_impressions: cfg.ctr_min_impressions,
            drift_counters: prof.drift_counters.clone(),
            drift_rollback_threshold: cfg.drift_rollback_threshold,
            has_stable_snapshot: prof.last_stable_snapshot.is_some(),
            top_tags,
            top_authors,
        }
    }

    /// Annotates the most recent sample matching `work_id` with human-readable title/provider
    /// (called optionally after `/api/reading/progress` or `/api/profile/feedback`).
    pub fn annotate_work_metadata(&self, user_scope: &str, work_id: &str, title: Option<&str>, provider_id: Option<&str>) {
        if title.is_none_or(|t| t.trim().is_empty()) && provider_id.is_none_or(|p| p.trim().is_empty()) {
            return;
        }
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, user_scope);
        let mut changed = false;
        for s in prof.representative_samples.iter_mut().rev() {
            if s.work_id == work_id {
                if s.title.is_none()
                    && let Some(t) = title.map(str::trim).filter(|t| !t.is_empty())
                {
                    s.title = Some(t.to_owned());
                    changed = true;
                }
                if s.provider_id.is_none()
                    && let Some(p) = provider_id.map(str::trim).filter(|p| !p.is_empty())
                {
                    s.provider_id = Some(p.to_owned());
                    changed = true;
                }
                break;
            }
        }
        if changed {
            let _ = self.persist_locked(&mut guard, prof);
        }
    }

    /// Looks up a valid compatible embedding already stored in this user's learning samples
    /// for `work_id` (Stage 1 of the 4-stage embedding reuse priority).
    pub fn lookup_existing_sample_embedding(&self, user_scope: &str, work_id: &str) -> Option<Vec<f32>> {
        let prof = self.get(user_scope);
        prof.representative_samples
            .iter()
            .rev()
            .find(|s| s.work_id == work_id)
            .and_then(|s| {
                let emb = s.embedding.as_deref()?;
                is_valid_compatible_embedding(
                    emb,
                    s.embedding_model_version.as_deref(),
                    s.embedding_preprocess_version.as_deref(),
                )
                .then(|| emb.to_vec())
            })
    }

    /// Incrementally ingests or enriches a single historical reading record WITHOUT resetting
    /// existing explicit feedback, favorites, CTR calibration windows, drift counters,
    /// history snapshots, or recommendation mode (Sections 4, 5, 6, 7).
    ///
    /// Guarantees:
    /// - Idempotent by `item.event_id`: repeated invocations never inflate counts or weights.
    /// - Enriches existing samples matching `item.work_id` in place (adding missing embedding
    ///   or tags/authors/language/category/cover) rather than duplicating learning events.
    /// - Scales `HISTORY_ESTIMATED` weights by `cfg.history_estimated_confidence` (default 0.6).
    /// - Stores `UNKNOWN` progress items (missing valid `page` or `total`) with weight `0.0`
    ///   without generating strong positive/negative feedback or inflating `valid_sample_count`.
    pub fn ingest_history_backfill_item(
        &self,
        user_scope: &str,
        item: HistoricalProfileSeedItem,
        cfg: &ProfileTuningConfig,
    ) -> Result<BackfillApplyOutcome> {
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, user_scope);

        let legacy_key = (!item.provider_id.trim().is_empty() && !item.gallery_id.trim().is_empty())
            .then(|| format!("{}:{}", item.provider_id.trim().to_ascii_lowercase(), item.gallery_id.trim()));
        let existing_idx_opt = prof.representative_samples.iter().rposition(|s| {
            s.work_id == item.work_id
                || legacy_key.as_deref().is_some_and(|lk| s.work_id.eq_ignore_ascii_case(lk))
                || (!item.provider_id.trim().is_empty()
                    && !item.gallery_id.trim().is_empty()
                    && s.provider_id
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(item.provider_id.trim()))
                    && s.gallery_id.as_deref() == Some(item.gallery_id.trim()))
        });
        let existing_needs_tag_repair = existing_idx_opt.is_some_and(|idx| {
            tags_need_repair_or_backfill(&prof.representative_samples[idx].tags)
        });

        if !item.event_id.is_empty()
            && prof.has_processed_event(&item.event_id)
            && !item.allow_enrich_if_processed
            && !existing_needs_tag_repair
        {
            return Ok(BackfillApplyOutcome {
                skipped_duplicate: true,
                ..Default::default()
            });
        }

        let ts = if item.timestamp_ms > 0 {
            item.timestamp_ms
        } else {
            now()
        };
        let valid_emb = item
            .embedding
            .filter(|e| is_valid_compatible_embedding(e, None, None));
        let (clean_item_tags, _) = sanitize_tag_list(&item.tags);
        let (clean_item_weighting, _) = sanitize_tag_list(&item.weighting_tags);
        let mut outcome = BackfillApplyOutcome::default();

        // Priority 1: If a sample for this UGI work_id already exists, enrich missing/corrupt metadata
        // & missing embedding IN PLACE without adding a duplicate learning event!
        if let Some(existing_idx) = existing_idx_opt {
            let mut changed = false;
            let mut had_corrupt_tags = false;
            let mut newly_added_emb: Option<(Vec<f32>, f64)> = None;
            let mut newly_added_tags: Vec<String> = Vec::new();
            let mut newly_added_concepts: Vec<String> = Vec::new();
            let mut newly_added_authors: Vec<String> = Vec::new();
            let existing_weight;
            let existing_half_life;
            let existing_ts;

            {
                let s = &mut prof.representative_samples[existing_idx];
                existing_weight = s.weight;
                existing_half_life = s.half_life_days;
                existing_ts = s.timestamp_ms;

                // Upgrade legacy `site:gid` work_id to unified UGI work_id cleanly
                if legacy_key.as_deref().is_some_and(|lk| s.work_id.eq_ignore_ascii_case(lk))
                    && !item.work_id.is_empty()
                    && s.work_id != item.work_id
                {
                    s.work_id = item.work_id.clone();
                    changed = true;
                }
                // Clean any invalid tags (`[object Object]`, `null`, etc.) already stored on this sample!
                let (sanitized_existing, removed_bad) = sanitize_tag_list(&s.tags);
                if removed_bad > 0 {
                    s.tags = sanitized_existing;
                    had_corrupt_tags = true;
                    changed = true;
                }

                if s.title.as_deref().is_none_or(|t| t.trim().is_empty()) && !item.title.trim().is_empty() {
                    s.title = Some(item.title.clone());
                    changed = true;
                }
                if s.provider_id.as_deref().is_none_or(|p| p.trim().is_empty()) && !item.provider_id.trim().is_empty() {
                    s.provider_id = Some(item.provider_id.clone());
                    changed = true;
                }
                if s.gallery_id.is_none() && !item.gallery_id.trim().is_empty() {
                    s.gallery_id = Some(item.gallery_id.clone());
                    changed = true;
                }
                if s.category.is_none() && item.category.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                    s.category = item.category.clone();
                    changed = true;
                }
                if s.cover_url.is_none() && item.cover_url.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                    s.cover_url = item.cover_url.clone();
                    changed = true;
                }
                if s.language.is_none() && item.language.as_deref().is_some_and(|l| !l.trim().is_empty()) {
                    s.language = item.language.clone();
                    changed = true;
                }
                if s.pages.is_none() && item.total_pages.is_some_and(|p| p > 0) {
                    s.pages = item.total_pages;
                    changed = true;
                }
                if s.pages_viewed.is_none() && item.pages_viewed.is_some_and(|p| p > 0) {
                    s.pages_viewed = item.pages_viewed;
                    changed = true;
                }
                if s.tags.is_empty() && !clean_item_tags.is_empty() {
                    s.tags = clean_item_tags.clone();
                    newly_added_tags = if clean_item_weighting.is_empty() {
                        clean_item_tags.clone()
                    } else {
                        clean_item_weighting.clone()
                    };
                    changed = true;
                }
                if s.utd_concept_ids.is_empty() && !item.utd_concept_ids.is_empty() {
                    s.utd_concept_ids = item.utd_concept_ids.clone();
                    newly_added_concepts = item.utd_concept_ids.clone();
                    changed = true;
                }
                if s.authors.is_empty() && !item.authors.is_empty() {
                    s.authors = item.authors.clone();
                    newly_added_authors = item.authors.clone();
                    changed = true;
                }
                let needs_emb = s.embedding.as_deref().is_none_or(|e| {
                    !is_valid_compatible_embedding(
                        e,
                        s.embedding_model_version.as_deref(),
                        s.embedding_preprocess_version.as_deref(),
                    )
                });
                if needs_emb && let Some(emb) = valid_emb {
                    s.embedding = Some(emb.clone());
                    s.embedding_model_version = Some(DINOV2_MODEL_VERSION.into());
                    s.embedding_preprocess_version = Some(DINOV2_PREPROCESS_VERSION.into());
                    newly_added_emb = Some((emb, s.weight));
                    changed = true;
                }
            }

            if had_corrupt_tags {
                // Purge corrupt keys like `[object object]` from profile weight maps immediately!
                prof.tag_weights.retain(|k, _| !is_invalid_tag_token(k));
                prof.tag_combo_weights.retain(|k, _| {
                    k.split('|').all(|part| !is_invalid_tag_token(part))
                });
                prof.utd_concept_weights.retain(|k, _| !is_invalid_tag_token(k));
            }

            if !item.event_id.is_empty() && !prof.has_processed_event(&item.event_id) {
                prof.record_event_id(item.event_id);
            }

            if changed {
                // Backfill tag/author weights ONLY for fields that were previously empty on this sample
                if existing_weight.abs() > 1e-6 && prof.personalization_enabled {
                    for t in &newly_added_tags {
                        let k = t.trim().to_ascii_lowercase();
                        if !k.is_empty() {
                            let entry = prof.tag_weights.entry(k).or_default();
                            let decayed = entry.weight
                                * decay_factor(existing_ts.saturating_sub(entry.last_updated_at), existing_half_life);
                            entry.weight = (decayed + existing_weight).clamp(-30.0, 50.0);
                            entry.count += 1;
                            entry.last_updated_at = entry.last_updated_at.max(existing_ts);
                        }
                    }
                    for cid in &newly_added_concepts {
                        if !cid.is_empty() {
                            let entry = prof.utd_concept_weights.entry(cid.clone()).or_default();
                            let decayed = entry.weight
                                * decay_factor(existing_ts.saturating_sub(entry.last_updated_at), existing_half_life);
                            entry.weight = (decayed + existing_weight).clamp(-30.0, 50.0);
                            entry.count += 1;
                            entry.last_updated_at = entry.last_updated_at.max(existing_ts);
                        }
                    }
                    for a in &newly_added_authors {
                        let k = a.trim().to_ascii_lowercase();
                        if !k.is_empty() {
                            let entry = prof.author_weights.entry(k).or_default();
                            let decayed = entry.weight
                                * decay_factor(existing_ts.saturating_sub(entry.last_updated_at), existing_half_life);
                            entry.weight = (decayed + existing_weight).clamp(-30.0, 50.0);
                            entry.count += 1;
                            entry.last_updated_at = entry.last_updated_at.max(existing_ts);
                        }
                    }
                    if let Some((emb, w)) = newly_added_emb {
                        if w > 0.0 {
                            let pos_count = prof
                                .representative_samples
                                .iter()
                                .filter(|s| s.weight > 0.0 && s.embedding.is_some())
                                .count();
                            let max_c = target_positive_centers(pos_count);
                            update_spherical_centers(
                                &mut prof.positive_long_centers,
                                &emb,
                                w,
                                max_c,
                                existing_ts,
                            );
                            update_spherical_centers(
                                &mut prof.positive_short_centers,
                                &emb,
                                w,
                                max_c.min(4),
                                existing_ts,
                            );
                            outcome.updated_visual_centers = true;
                        } else if w < 0.0 {
                            update_spherical_centers(
                                &mut prof.negative_centers,
                                &emb,
                                w.abs(),
                                MAX_NEGATIVE_CENTERS,
                                existing_ts,
                            );
                            outcome.updated_visual_centers = true;
                        }
                    }
                }
                prof.profile_revision += 1;
                outcome.enriched_existing_sample = true;
                let _ = self.persist_locked(&mut guard, prof)?;
            } else {
                outcome.skipped_duplicate = true;
                let _ = self.persist_locked(&mut guard, prof)?;
            }
            return Ok(outcome);
        }

        // Priority 2: New work_id not yet present in representative_samples
        if !item.event_id.is_empty() {
            prof.record_event_id(item.event_id.clone());
        }

        // Determine reliability tier (Section 4):
        // Missing valid page OR missing valid total -> UNKNOWN (no strong pos/neg feedback!)
        let (reliability, read_outcome, applied_w, kind) = match (item.pages_viewed, item.total_pages) {
            (Some(p), Some(tot)) if p > 0 && tot > 0 => {
                let ro = compute_reading_interest_score(p, tot, true, cfg);
                let conf = cfg.history_estimated_confidence.clamp(0.1, 1.0);
                let raw_scaled = (ro.interest_score * conf).clamp(PER_WORK_WEIGHT_MIN, PER_WORK_WEIGHT_MAX);
                let k = if ro.is_short_completion {
                    "short_complete"
                } else {
                    "read"
                };
                (FeedbackSourceReliability::HistoryEstimated, Some(ro), raw_scaled, k)
            }
            _ => (FeedbackSourceReliability::Unknown, None, 0.0, "history_unknown"),
        };

        // Respect existing work_read_states (e.g., if realtime reader already counted this work,
        // do NOT double-count valid_sample_count or exceed per-work contribution cap!)
        let already_in_read_state = prof.work_read_states.contains_key(&item.work_id);
        let mut effective_applied_w = applied_w;

        if let Some(ref ro) = read_outcome {
            let ws = prof
                .work_read_states
                .entry(item.work_id.clone())
                .or_insert_with(|| WorkReadState {
                    work_id: item.work_id.clone(),
                    total_pages: item.total_pages.unwrap_or(0),
                    ..Default::default()
                });
            if already_in_read_state {
                // Already learned (e.g. via live reading); cap incremental delta safely
                let next_c = (ws.cumulative_contribution + applied_w * 0.25)
                    .clamp(PER_WORK_WEIGHT_MIN, PER_WORK_WEIGHT_MAX);
                effective_applied_w = next_c - ws.cumulative_contribution;
                ws.cumulative_contribution = next_c;
            } else {
                let p = item.pages_viewed.unwrap_or(0);
                ws.total_pages = item.total_pages.unwrap_or(0);
                ws.unique_pages_viewed = (1..=p.min(1000)).collect();
                ws.valid_read_sessions = u32::from(ro.is_valid_sample);
                ws.completed = ro.completed;
                ws.counted_as_valid_sample = ro.is_valid_sample;
                ws.last_interest_score = ro.interest_score;
                ws.cumulative_contribution = applied_w;
                ws.last_updated_at = ts;
            }
            let newly_valid = ro.is_valid_sample && !already_in_read_state;
            let newly_short = ro.is_short_completion && !already_in_read_state;
            let _ = ws;

            if newly_valid {
                prof.valid_sample_count += 1;
                prof.interest_counts.valid_read_works += 1;
            }
            if newly_short {
                prof.interest_counts.short_read_completions += 1;
            }
        }

        let has_emb = valid_emb.is_some();
        let eid = if item.event_id.is_empty() {
            format!("hist_bf_{}_{}", item.work_id, ts)
        } else {
            item.event_id
        };
        let weighting_tags = if item.weighting_tags.is_empty() {
            None
        } else {
            Some(item.weighting_tags)
        };
        let sample = FeedbackSample {
            event_id: eid,
            work_id: item.work_id,
            title: (!item.title.trim().is_empty()).then_some(item.title),
            provider_id: (!item.provider_id.trim().is_empty()).then_some(item.provider_id),
            gallery_id: (!item.gallery_id.trim().is_empty()).then_some(item.gallery_id),
            category: item.category.filter(|c| !c.trim().is_empty()),
            cover_url: item.cover_url.filter(|c| !c.trim().is_empty()),
            kind: kind.into(),
            source_reliability: reliability,
            weight: (effective_applied_w * 1000.0).round() / 1000.0,
            half_life_days: HALF_LIFE_VALID_READ_DAYS,
            timestamp_ms: ts,
            tags: clean_item_tags,
            utd_concept_ids: item.utd_concept_ids,
            authors: item.authors,
            language: item.language,
            pages: item.total_pages.filter(|&p| p > 0),
            pages_viewed: item.pages_viewed.filter(|&p| p > 0),
            embedding: valid_emb,
            embedding_model_version: has_emb.then(|| DINOV2_MODEL_VERSION.into()),
            embedding_preprocess_version: has_emb.then(|| DINOV2_PREPROCESS_VERSION.into()),
        };

        if effective_applied_w.abs() > 1e-6 && prof.personalization_enabled {
            Self::apply_learning_sample(&mut prof, sample, cfg, weighting_tags.as_deref());
            outcome.added_new_sample = true;
            outcome.updated_visual_centers = has_emb;
        } else if has_emb || !sample.tags.is_empty() || sample.title.is_some() {
            // Neutral (6..12p) or UNKNOWN progress: retain visual & metadata sample without
            // distorting preference weights or positive/negative visual centers.
            if prof.representative_samples.len() >= MAX_REPRESENTATIVE_SAMPLES {
                prof.representative_samples.remove(0);
            }
            prof.representative_samples.push(sample);
            prof.profile_revision += 1;
            outcome.added_new_sample = true;
            if has_emb {
                Self::push_history_snapshot(&mut prof, ts, None, None, reliability, false);
            }
        }

        Self::check_mode_transition(&mut prof, cfg, ts);
        let _ = self.persist_locked(&mut guard, prof)?;
        Ok(outcome)
    }

    /// Rebuilds the user's interest weights, visual centers, clusters, trajectory, and PCA basis
    /// from ALL existing complete learning samples (both `REALTIME` and `HISTORY_ESTIMATED`),
    /// preserving CTR stats, drift counters, last stable snapshot, and processed event IDs.
    ///
    /// Atomic protection (Section 7): if no valid compatible visual embeddings exist, returns an
    /// error and leaves the currently persisted user profile completely untouched!
    pub fn rebuild_profile_from_existing_samples(
        &self,
        user_scope: &str,
        cfg: &ProfileTuningConfig,
    ) -> Result<DynamicUserProfile> {
        let mut guard = self.profiles.lock().unwrap();
        let prev = self.load_or_create_locked(&mut guard, user_scope);

        let valid_emb_count = prev
            .representative_samples
            .iter()
            .filter(|s| {
                s.embedding.as_deref().is_some_and(|e| {
                    is_valid_compatible_embedding(
                        e,
                        s.embedding_model_version.as_deref(),
                        s.embedding_preprocess_version.as_deref(),
                    )
                })
            })
            .count();
        if prev.representative_samples.is_empty() || valid_emb_count == 0 {
            return Err(error(
                400,
                "当前缺少可用于重建画像的有效视觉向量样本，已保留原画像",
            ));
        }

        let scope = sanitize_scope(user_scope);
        let mut fresh = DynamicUserProfile::new(&scope);
        fresh.personalization_enabled = prev.personalization_enabled;
        // Preserve CTR calibration records, drift state, stable snapshot, and idempotency log!
        fresh.ctr_stats = prev.ctr_stats.clone();
        fresh.drift_counters = prev.drift_counters.clone();
        fresh.last_stable_snapshot = prev.last_stable_snapshot.clone();
        fresh.processed_event_ids = prev.processed_event_ids.clone();
        fresh.work_read_states = prev.work_read_states.clone();
        fresh.valid_sample_count = prev.valid_sample_count;
        fresh.interest_counts = InterestCounters {
            valid_read_works: prev.interest_counts.valid_read_works,
            short_read_completions: prev.interest_counts.short_read_completions,
            likes: prev.interest_counts.likes,
            favorites: prev.interest_counts.favorites,
            dislikes: prev.interest_counts.dislikes,
            clicks: prev.interest_counts.clicks,
            total_learning_samples: 0,
        };
        fresh.mode = prev.mode;
        fresh.personalized_batches_done = prev.personalized_batches_done;
        fresh.recovery_started_at = prev.recovery_started_at;
        fresh.recovery_valid_samples = prev.recovery_valid_samples;
        fresh.profile_revision = prev.profile_revision.saturating_add(1);

        // Replay ALL existing representative samples strictly oldest -> newest!
        let mut ordered = prev.representative_samples.clone();
        ordered.sort_by_key(|s| s.timestamp_ms);
        let mut latest_ts = now();
        for s in ordered {
            latest_ts = latest_ts.max(s.timestamp_ms);
            if s.weight.abs() > 1e-6 {
                Self::apply_learning_sample(&mut fresh, s, cfg, None);
            } else {
                let rel = s.source_reliability;
                let ts = s.timestamp_ms;
                let has_emb = s.embedding.is_some();
                if fresh.representative_samples.len() >= MAX_REPRESENTATIVE_SAMPLES {
                    fresh.representative_samples.remove(0);
                }
                fresh.representative_samples.push(s);
                if has_emb {
                    Self::push_history_snapshot(&mut fresh, ts, None, None, rel, false);
                }
            }
        }

        // Deep Spherical K-Means recalibration + Procrustes-aligned PCA refit against previous basis
        fresh.pca_basis = prev.pca_basis.clone();
        Self::run_calibration_locked(&mut fresh, true, latest_ts);
        if fresh.pca_basis.is_none() {
            let embs: Vec<&[f32]> = fresh
                .representative_samples
                .iter()
                .filter_map(|s| {
                    s.embedding
                        .as_deref()
                        .filter(|e| is_valid_compatible_embedding(e, None, None))
                })
                .collect();
            if let Some(basis) = fit_pca_basis(&embs, 1, latest_ts) {
                fresh.pca_basis = Some(basis);
            }
        }
        Self::check_mode_transition(&mut fresh, cfg, latest_ts);
        self.persist_locked(&mut guard, fresh)
    }

    /// Completely REPLACES this user's existing dynamic profile by replaying reading history
    /// strictly in chronological order from OLDEST to NEWEST (`timestamp_ms ASC`).
    /// Retained for compatibility and unit tests; new UI flows use incremental backfill + explicit rebuild.
    pub fn replace_from_chronological_history(
        &self,
        user_scope: &str,
        mut items: Vec<HistoricalProfileSeedItem>,
        cfg: &ProfileTuningConfig,
    ) -> Result<DynamicUserProfile> {
        let mut guard = self.profiles.lock().unwrap();
        let prev = self.load_or_create_locked(&mut guard, user_scope);
        let scope = sanitize_scope(user_scope);
        let mut prof = DynamicUserProfile::new(&scope);
        prof.personalization_enabled = prev.personalization_enabled;

        // Strictly oldest -> newest!
        items.sort_by_key(|it| it.timestamp_ms);
        let mut latest_ts = now();

        for (idx, item) in items.into_iter().enumerate() {
            let ts = if item.timestamp_ms > 0 {
                item.timestamp_ms
            } else {
                now().saturating_sub(((idx + 1) as u64) * 1000)
            };
            latest_ts = latest_ts.max(ts);

            let (reliability, outcome_opt, applied_w, kind) =
                match (item.pages_viewed, item.total_pages) {
                    (Some(p), Some(tot)) if p > 0 && tot > 0 => {
                        let o = compute_reading_interest_score(p, tot, true, cfg);
                        let conf = cfg.history_estimated_confidence.clamp(0.1, 1.0);
                        let w = (o.interest_score * conf)
                            .clamp(PER_WORK_WEIGHT_MIN, PER_WORK_WEIGHT_MAX);
                        let k = if o.is_short_completion {
                            "short_complete"
                        } else {
                            "read"
                        };
                        (FeedbackSourceReliability::HistoryEstimated, Some(o), w, k)
                    }
                    _ => (FeedbackSourceReliability::Unknown, None, 0.0, "history_unknown"),
                };

            let eid = if item.event_id.is_empty() {
                format!("hist_rebuild_{}_{}_{}", item.work_id, ts, idx)
            } else {
                item.event_id
            };
            prof.record_event_id(eid.clone());

            if let Some(ref outcome) = outcome_opt {
                let effective_viewed = item.pages_viewed.unwrap_or(1).max(1);
                let unique_pages: Vec<u32> = (1..=effective_viewed.min(1000)).collect();
                prof.work_read_states.insert(
                    item.work_id.clone(),
                    WorkReadState {
                        work_id: item.work_id.clone(),
                        total_pages: item.total_pages.unwrap_or(0),
                        unique_pages_viewed: unique_pages,
                        valid_read_sessions: u32::from(outcome.is_valid_sample),
                        completed: outcome.completed,
                        counted_as_valid_sample: outcome.is_valid_sample,
                        counted_in_recovery: false,
                        last_interest_score: outcome.interest_score,
                        cumulative_contribution: applied_w,
                        last_updated_at: ts,
                    },
                );

                if outcome.is_valid_sample {
                    prof.valid_sample_count += 1;
                    prof.interest_counts.valid_read_works += 1;
                }
                if outcome.is_short_completion {
                    prof.interest_counts.short_read_completions += 1;
                }
            }

            let valid_emb = item
                .embedding
                .filter(|e| is_valid_compatible_embedding(e, None, None));
            let has_emb = valid_emb.is_some();
            let weighting_tags = if item.weighting_tags.is_empty() {
                None
            } else {
                Some(item.weighting_tags)
            };

            let sample = FeedbackSample {
                event_id: eid,
                work_id: item.work_id,
                title: (!item.title.trim().is_empty()).then_some(item.title),
                provider_id: (!item.provider_id.trim().is_empty()).then_some(item.provider_id),
                gallery_id: (!item.gallery_id.trim().is_empty()).then_some(item.gallery_id),
                category: item.category.filter(|c| !c.trim().is_empty()),
                cover_url: item.cover_url.filter(|c| !c.trim().is_empty()),
                kind: kind.into(),
                source_reliability: reliability,
                weight: (applied_w * 1000.0).round() / 1000.0,
                half_life_days: HALF_LIFE_VALID_READ_DAYS,
                timestamp_ms: ts,
                tags: item.tags,
                utd_concept_ids: item.utd_concept_ids,
                authors: item.authors,
                language: item.language,
                pages: item.total_pages.filter(|&p| p > 0),
                pages_viewed: item.pages_viewed.filter(|&p| p > 0),
                embedding: valid_emb,
                embedding_model_version: has_emb.then(|| DINOV2_MODEL_VERSION.into()),
                embedding_preprocess_version: has_emb.then(|| DINOV2_PREPROCESS_VERSION.into()),
            };

            if applied_w.abs() > 1e-6 {
                Self::apply_learning_sample(&mut prof, sample, cfg, weighting_tags.as_deref());
            } else if has_emb {
                if prof.representative_samples.len() >= MAX_REPRESENTATIVE_SAMPLES {
                    prof.representative_samples.remove(0);
                }
                prof.representative_samples.push(sample);
            }

            Self::check_mode_transition(&mut prof, cfg, ts);
        }

        // Final deep Spherical K-Means clustering across all chronologically replayed embeddings
        if !prof.representative_samples.is_empty() {
            Self::run_calibration_locked(&mut prof, true, latest_ts);
        }
        self.persist_locked(&mut guard, prof)
    }

    /// Scans this user's existing learning samples to locate works with missing or malformed tags
    /// (e.g. `[object Object]`, `null`, `undefined`, empty) that need Provider tag refetch.
    pub fn detect_tag_repair_targets(&self, user_scope: &str) -> Vec<TagRepairTarget> {
        let prof = self.get(user_scope);
        let mut seen_works = HashSet::new();
        let mut targets = Vec::new();
        for s in &prof.representative_samples {
            if !seen_works.insert(s.work_id.clone()) {
                continue;
            }
            let (clean, removed) = sanitize_tag_list(&s.tags);
            let has_invalid = removed > 0;
            let missing_valid = clean.is_empty();
            if has_invalid || missing_valid {
                let (prov_fallback, gid_fallback) = s
                    .work_id
                    .split_once(':')
                    .map(|(p, g)| (p.to_owned(), g.to_owned()))
                    .unwrap_or_default();
                let provider_id = s
                    .provider_id
                    .clone()
                    .filter(|p| !p.trim().is_empty())
                    .unwrap_or(prov_fallback);
                let gallery_id = s
                    .gallery_id
                    .clone()
                    .filter(|g| !g.trim().is_empty())
                    .unwrap_or(gid_fallback);
                targets.push(TagRepairTarget {
                    work_id: s.work_id.clone(),
                    provider_id,
                    gallery_id,
                    title: s.title.clone().unwrap_or_default(),
                    has_invalid_tags: has_invalid,
                    missing_valid_tags: missing_valid,
                });
            }
        }
        targets
    }

    /// Cleans all invalid tags & weight keys from the user's profile, applies refetched Provider
    /// tag patches onto affected samples, re-standardizes tags via UTD, and cleanly recomputes
    /// `tag_weights`, `utd_concept_weights`, and `tag_combo_weights` from all existing samples
    /// WITHOUT modifying or deleting any DINOv2 embeddings, reading progress, CTR windows,
    /// calibration history, drift counters, or explicit feedback!
    pub fn apply_tag_repair(
        &self,
        user_scope: &str,
        utd: &UtdService,
        patches: &HashMap<String, EnrichedTagPatch>,
    ) -> Result<TagRepairReport> {
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, user_scope);

        let mut report = TagRepairReport {
            samples_checked: prof.representative_samples.len(),
            embeddings_preserved: prof
                .representative_samples
                .iter()
                .filter(|s| s.embedding.is_some())
                .count(),
            ..Default::default()
        };

        // 1. Count & purge invalid weight keys from existing maps + stable snapshot
        let old_tw = prof.tag_weights.len();
        prof.tag_weights.retain(|k, _| !is_invalid_tag_token(k));
        report.invalid_weight_keys_removed += old_tw.saturating_sub(prof.tag_weights.len());

        let old_cw = prof.tag_combo_weights.len();
        prof.tag_combo_weights
            .retain(|k, _| k.split('|').all(|p| !is_invalid_tag_token(p)));
        report.invalid_weight_keys_removed += old_cw.saturating_sub(prof.tag_combo_weights.len());

        let old_uc = prof.utd_concept_weights.len();
        prof.utd_concept_weights.retain(|k, _| !is_invalid_tag_token(k));
        report.invalid_weight_keys_removed += old_uc.saturating_sub(prof.utd_concept_weights.len());

        if let Some(ref mut stable) = prof.last_stable_snapshot {
            stable.tag_weights.retain(|k, _| !is_invalid_tag_token(k));
        }

        // 2. Sanitize every sample's tags, apply refetched patches, and re-run UTD standardization
        let mut weighting_tags_per_sample: Vec<Vec<String>> =
            Vec::with_capacity(prof.representative_samples.len());
        for s in &mut prof.representative_samples {
            let (mut clean, removed) = sanitize_tag_list(&s.tags);
            let mut repaired_this = false;
            if removed > 0 {
                report.samples_with_invalid_tags += 1;
                report.invalid_tags_removed += removed;
                repaired_this = true;
            }
            if clean.is_empty()
                && let Some(patch) = patches.get(&s.work_id)
            {
                let (patch_clean, _) = sanitize_tag_list(&patch.tags);
                if !patch_clean.is_empty() {
                    clean = patch_clean;
                    repaired_this = true;
                }
                if s.authors.is_empty() && !patch.authors.is_empty() {
                    s.authors = patch.authors.clone();
                    repaired_this = true;
                }
                if s.language.is_none() && patch.language.is_some() {
                    s.language = patch.language.clone();
                    repaired_this = true;
                }
                if s.category.is_none() && patch.category.is_some() {
                    s.category = patch.category.clone();
                    repaired_this = true;
                }
            }
            let src_site = s.provider_id.as_deref().unwrap_or("auto");
            let std_bundle = standardize_tags_with_utd(utd, src_site, &clean);
            if s.utd_concept_ids != std_bundle.utd_concept_ids && !std_bundle.utd_concept_ids.is_empty() {
                repaired_this = true;
            }
            s.tags = std_bundle.native_tags;
            s.utd_concept_ids = std_bundle.utd_concept_ids;
            weighting_tags_per_sample.push(std_bundle.weighting_tags);
            if repaired_this {
                report.samples_repaired += 1;
            }
        }

        // 3. Cleanly recompute tag_weights, utd_concept_weights & tag_combo_weights chronologically
        //    from ALL representative_samples (without altering visual centers, CTR, or valid_sample_count!)
        let mut order: Vec<usize> = (0..prof.representative_samples.len()).collect();
        order.sort_by_key(|&i| prof.representative_samples[i].timestamp_ms);

        let mut new_tag_weights: HashMap<String, WeightedTerm> = HashMap::new();
        let mut new_concept_weights: HashMap<String, WeightedTerm> = HashMap::new();
        let mut new_combo_weights: HashMap<String, WeightedTerm> = HashMap::new();

        for idx in order {
            let s = &prof.representative_samples[idx];
            let w = s.weight;
            if w.abs() <= 1e-6 {
                continue;
            }
            let ts = s.timestamp_ms;
            let hl = s.half_life_days;
            let w_tags = &weighting_tags_per_sample[idx];

            let mut seen_t = HashSet::new();
            let mut dedup_t = Vec::new();
            for t in w_tags {
                let k = t.trim().to_ascii_lowercase();
                if !k.is_empty() && !is_invalid_tag_token(&k) && seen_t.insert(k.clone()) {
                    let entry = new_tag_weights.entry(k.clone()).or_default();
                    let decayed = entry.weight * decay_factor(ts.saturating_sub(entry.last_updated_at), hl);
                    entry.weight = (decayed + w).clamp(-30.0, 50.0);
                    entry.count += 1;
                    entry.last_updated_at = ts;
                    dedup_t.push(k);
                }
            }

            let mut seen_c = HashSet::new();
            for cid in &s.utd_concept_ids {
                if !cid.is_empty() && !is_invalid_tag_token(cid) && seen_c.insert(cid.clone()) {
                    let entry = new_concept_weights.entry(cid.clone()).or_default();
                    let decayed = entry.weight * decay_factor(ts.saturating_sub(entry.last_updated_at), hl);
                    entry.weight = (decayed + w).clamp(-30.0, 50.0);
                    entry.count += 1;
                    entry.last_updated_at = ts;
                }
            }

            if w > 0.0 && dedup_t.len() >= 2 {
                let limit = dedup_t.len().min(4);
                for i in 0..limit {
                    for j in (i + 1)..limit {
                        let pair = if dedup_t[i] <= dedup_t[j] {
                            format!("{}|{}", dedup_t[i], dedup_t[j])
                        } else {
                            format!("{}|{}", dedup_t[j], dedup_t[i])
                        };
                        let entry = new_combo_weights.entry(pair).or_default();
                        entry.weight = (entry.weight + w * 0.5).clamp(0.0, 40.0);
                        entry.count += 1;
                        entry.last_updated_at = ts;
                    }
                }
            }
        }

        prof.tag_weights = new_tag_weights;
        prof.utd_concept_weights = new_concept_weights;
        prof.tag_combo_weights = new_combo_weights;
        prof.profile_revision += 1;
        report.valid_tag_weights_after = prof.tag_weights.len();

        let _ = self.persist_locked(&mut guard, prof)?;
        Ok(report)
    }

    /// Builds the interactive 2D Visual Preference Profile map lazily on demand (Section 11).
    /// Persists the user's profile ONLY if the PCA projection basis was newly fitted or refitted.
    pub fn visualization(
        &self,
        user_scope: &str,
        utd: &UtdService,
        ugi: &UgiService,
        ui_lang: &str,
        force_refit: bool,
    ) -> Result<ProfileVisualizationResponse> {
        self.visualization_with_dict(user_scope, utd, None, ugi, ui_lang, force_refit)
    }

    /// Attaches newly computed DINOv2 embeddings (from the daily scheduled visual job)
    /// to existing profile samples missing an embedding, then rebuilds visual centers cleanly.
    pub fn attach_embeddings_and_rebuild(
        &self,
        user_scope: &str,
        embeddings_by_work: &HashMap<String, Vec<f32>>,
        cfg: &ProfileTuningConfig,
    ) -> Result<usize> {
        if embeddings_by_work.is_empty() {
            return Ok(0);
        }
        let attached = {
            let mut guard = self.profiles.lock().unwrap();
            let mut prof = self.load_or_create_locked(&mut guard, user_scope);
            let mut count = 0usize;
            for sample in &mut prof.representative_samples {
                if sample.embedding.is_none()
                    && let Some(vec) = embeddings_by_work.get(&sample.work_id)
                    && is_valid_compatible_embedding(vec, None, None)
                {
                    sample.embedding = Some(vec.clone());
                    sample.embedding_model_version = Some(DINOV2_MODEL_VERSION.into());
                    sample.embedding_preprocess_version = Some(DINOV2_PREPROCESS_VERSION.into());
                    count += 1;
                }
            }
            if count > 0 {
                prof.profile_revision += 1;
                let _ = self.persist_locked(&mut guard, prof)?;
            }
            count
        };
        if attached > 0 {
            let _ = self.rebuild_profile_from_existing_samples(user_scope, cfg);
        }
        Ok(attached)
    }

    /// Builds the interactive 2D Visual Preference Profile map with optional EH fallback dictionary.
    /// Serves from in-memory snapshot cache whenever the profile has not changed and `force_refit`
    /// is false so UI page loads never trigger real-time PCA/TF-IDF/UTD recomputation.
    pub fn visualization_with_dict(
        &self,
        user_scope: &str,
        utd: &UtdService,
        eh_dict: Option<&Dictionary>,
        ugi: &UgiService,
        ui_lang: &str,
        force_refit: bool,
    ) -> Result<ProfileVisualizationResponse> {
        let scope = sanitize_scope(user_scope);
        let cache_key = (scope.clone(), ui_lang.to_owned());
        let mut guard = self.profiles.lock().unwrap();
        let mut prof = self.load_or_create_locked(&mut guard, &scope);
        let stamp = (
            prof.updated_at,
            prof.profile_revision,
            prof.representative_samples.len(),
            prof.pca_basis.as_ref().map_or(0, |b| b.version),
        );
        if !force_refit {
            let vcache = self.viz_cache.lock().unwrap();
            if let Some((cached_stamp, cached_viz)) = vcache.get(&cache_key)
                && *cached_stamp == stamp
            {
                return Ok(cached_viz.clone());
            }
        }
        let ts = now();
        let (viz, mutated) =
            build_profile_visualization(&mut prof, utd, eh_dict, ugi, ui_lang, ts, force_refit);
        let final_stamp = if mutated {
            let saved = self.persist_locked(&mut guard, prof)?;
            (
                saved.updated_at,
                saved.profile_revision,
                saved.representative_samples.len(),
                saved.pca_basis.as_ref().map_or(0, |b| b.version),
            )
        } else {
            stamp
        };
        drop(guard);
        let mut vcache = self.viz_cache.lock().unwrap();
        if vcache.len() >= 32 && !vcache.contains_key(&cache_key) {
            vcache.clear();
        }
        vcache.insert(cache_key, (final_stamp, viz.clone()));
        Ok(viz)
    }
}
