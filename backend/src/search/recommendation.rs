//! Independent Recommendation Engine, Lightweight Snapshots & Scheduled Background Refresh
//! (Sections 28, 29, 35).
//!
//! Responsibilities:
//! - Runs independently of user search queries to maintain a per-user personalized candidate pool.
//! - 6-channel recall budget (30% tag/combo, 20% author, 20% similar/style, 15% high-quality
//!   long-tail, 10% new exploration, 5% popular) with automatic budget reallocation and dedicated
//!   cold-start mixing for new users (never asks to import third-party client history).
//! - Strictly enforces user block rules (tags & authors) and UCM category exclusions — blocked
//!   content can NEVER leak through exploration channels.
//! - Persists lightweight per-user snapshots (`rec_cache/rec_snapshot_<scope>.json`) storing ONLY
//!   Work IDs, Gallery refs, scores, and 6-field card summaries (zero duplicate cover images;
//!   disk usage accounted inside the unified 768 MB global cache budget).
//! - Startup loads existing snapshot immediately without blocking server/window/login, then runs
//!   an async background refresh if stale.
//! - Daily multi-slot scheduler (`08:00`, `12:00`, `18:00`, `22:00` in server local timezone)
//!   coalesces multiple missed ticks after sleep/offline into a single catch-up refresh, enforces
//!   per-user single-flight locking, and yields cooperatively to active user searches & reading.

use crate::models::{GallerySummary, SearchQuery};
use crate::search::categories::{
    CanonicalCategory, CategoryDecision, CategoryFilter, UnknownCategoryPolicy,
    evaluate_category_filter_for_provider, plan_native_category_pushdown, resolve_gallery_category,
};
use crate::search::preferences::{
    cluster_matches_locked_language_with_caps, derive_user_signals, evaluate_author_preference,
    evaluate_language_and_reading_cost, evaluate_tag_fit,
};
use crate::search::priority::TaskPriority;
use crate::search::relevance::{
    RankableWork, RankedWorkResult, RankingConfig, RankingMode, RankingStage, SortMode, rank_works,
};
use crate::search::session::saved_fss_settings;
use crate::search::user_profile::{
    DynamicUserProfile, DynamicUserProfileService, ProfileTuningConfig, RecommendationMode,
};
use crate::visual::{DINOV2_MODEL_VERSION, DINOV2_PREPROCESS_VERSION};
use crate::{App, Result, error, now};
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const DEFAULT_POOL_SIZE: usize = 200;
const DEFAULT_STARTUP_MIN_INTERVAL_SECS: u64 = 900; // 15 minutes
const MAX_RECALL_REQUESTS_PER_ROUND: usize = 12;

/// Section 28.2 initial candidate recall proportions (budget only — reallocated when unavailable).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallChannelBudgets {
    pub tag_combo: f64,
    pub favorite_authors: f64,
    pub similar_and_style: f64,
    pub high_quality_long_tail: f64,
    pub new_exploration: f64,
    pub popular: f64,
}

impl Default for RecallChannelBudgets {
    fn default() -> Self {
        Self {
            tag_combo: 0.54,
            favorite_authors: 0.20,
            similar_and_style: 0.20,
            high_quality_long_tail: 0.005,
            new_exploration: 0.005,
            popular: 0.05,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendationSettings {
    #[serde(default = "default_true")]
    pub refresh_on_startup: bool,
    #[serde(default = "default_true")]
    pub schedule_enabled: bool,
    #[serde(default = "default_schedule_times")]
    pub schedule_times: Vec<String>,
    #[serde(default = "default_min_startup_interval")]
    pub min_startup_interval_secs: u64,
    #[serde(default = "default_pool_size")]
    pub pool_size: usize,
    #[serde(default)]
    pub visual_enabled: bool,
    #[serde(default = "default_true")]
    pub visual_schedule_enabled: bool,
    #[serde(default = "default_visual_schedule_time")]
    pub visual_schedule_time: String,
    #[serde(default)]
    pub visual_schedule_times: Vec<String>,
    #[serde(default)]
    pub tuning: ProfileTuningConfig,
}

fn default_true() -> bool {
    true
}
fn default_visual_schedule_time() -> String {
    "03:00".into()
}
fn default_schedule_times() -> Vec<String> {
    vec!["08:00".into(), "12:00".into(), "18:00".into(), "22:00".into()]
}
fn default_min_startup_interval() -> u64 {
    DEFAULT_STARTUP_MIN_INTERVAL_SECS
}
fn default_pool_size() -> usize {
    DEFAULT_POOL_SIZE
}

impl Default for RecommendationSettings {
    fn default() -> Self {
        Self {
            refresh_on_startup: true,
            schedule_enabled: true,
            schedule_times: default_schedule_times(),
            min_startup_interval_secs: DEFAULT_STARTUP_MIN_INTERVAL_SECS,
            pool_size: DEFAULT_POOL_SIZE,
            visual_enabled: false,
            visual_schedule_enabled: true,
            visual_schedule_time: default_visual_schedule_time(),
            visual_schedule_times: vec![default_visual_schedule_time()],
            tuning: ProfileTuningConfig::default(),
        }
    }
}

/// Validates and normalizes `HH:MM` daily refresh times (sorted, deduplicated, up to 12 slots).
pub fn normalize_schedule_times(raw: &[String]) -> Vec<String> {
    let mut mins: Vec<u16> = raw
        .iter()
        .filter_map(|s| parse_hhmm(s))
        .collect();
    mins.sort_unstable();
    mins.dedup();
    mins.truncate(12);
    mins.into_iter()
        .map(|m| format!("{:02}:{:02}", m / 60, m % 60))
        .collect()
}

pub fn parse_hhmm(s: &str) -> Option<u16> {
    let trimmed = s.trim();
    let (h_str, m_str) = trimmed.split_once(':')?;
    let h: u16 = h_str.parse().ok()?;
    let m: u16 = m_str.parse().ok()?;
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

pub fn saved_recommendation_settings(cfg: &Value) -> RecommendationSettings {
    let mut s: RecommendationSettings =
        serde_json::from_value(cfg["recommendation"].clone()).unwrap_or_default();
    let normalized = normalize_schedule_times(&s.schedule_times);
    s.schedule_times = if normalized.is_empty() {
        default_schedule_times()
    } else {
        normalized
    };
    s.tuning.clamp();
    s.pool_size = s.tuning.queue_limit;
    s.min_startup_interval_secs = s.min_startup_interval_secs.clamp(60, 86_400);
    s.visual_schedule_times = normalize_schedule_times(&s.visual_schedule_times);
    if s.visual_schedule_times.is_empty() {
        s.visual_schedule_times = normalize_schedule_times(std::slice::from_ref(&s.visual_schedule_time));
        if s.visual_schedule_times.is_empty() {
            s.visual_schedule_times.push(default_visual_schedule_time());
        }
    }
    s.visual_schedule_time = s.visual_schedule_times[0].clone();
    s
}

/// Per-query branch execution history persisted to prevent repeating identical queries and to
/// prioritize high-yield, low-duplication, low-latency branches (Section 7.2).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecQueryHistoryEntry {
    pub query_fingerprint: String,
    pub query: String,
    pub provider_id: String,
    pub channel: String,
    pub last_searched_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub recalled: u64,
    pub valid_hits: u64,
    pub dup_rate: f64,
    pub avg_latency_ms: f64,
    pub run_count: u64,
}

impl RecQueryHistoryEntry {
    pub fn yield_score(&self, now_ms: u64) -> f64 {
        let hit_rate = if self.recalled > 0 {
            (self.valid_hits as f64) / (self.recalled as f64)
        } else {
            0.5
        };
        let freshness = ((now_ms.saturating_sub(self.last_searched_at) as f64) / 3_600_000.0)
            .clamp(0.0, 24.0)
            / 24.0;
        let latency_penalty = (self.avg_latency_ms / 5_000.0).clamp(0.0, 1.0) * 0.2;
        let cursor_bonus = if self.cursor.is_some() { 0.15 } else { 0.0 };
        (hit_rate * 0.55 + (1.0 - self.dup_rate) * 0.25 + freshness * 0.20 + cursor_bonus
            - latency_penalty)
            .clamp(0.0, 1.5)
    }
}

/// Per-user cumulative recommendation queue state & checkpoint buffer (Section 8).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecUserQueueState {
    pub pending_hit_buffer: Vec<RankedWorkResult>,
    pub query_history: HashMap<String, RecQueryHistoryEntry>,
    pub total_batches_published: u64,
    pub total_popped: u64,
    pub last_round_requests: u64,
    pub last_round_hit_rate: f64,
    pub last_round_dup_rate: f64,
}

#[derive(Clone, Debug)]
pub struct PublishBatchOutcome {
    pub queue: Vec<RankedWorkResult>,
    pub remaining_buffer: Vec<RankedWorkResult>,
    pub published_count: usize,
    pub popped_count: usize,
    pub merged_existing_count: usize,
}

/// Prepends `new_batch` to the front of `existing` recommendation queue, deduplicating by Work ID
/// (merging editions/sources in-place without consuming extra quota) and popping oldest excess
/// items from the tail once `queue_limit` is exceeded (Section 8.1).
pub fn append_batch_to_queue(
    mut existing: Vec<RankedWorkResult>,
    new_batch: Vec<RankedWorkResult>,
    queue_limit: usize,
) -> (Vec<RankedWorkResult>, usize, usize) {
    let limit = queue_limit.max(1);
    let mut existing_pos: HashMap<String, usize> = existing
        .iter()
        .enumerate()
        .map(|(i, w)| (w.cluster.work_id.clone(), i))
        .collect();

    let mut fresh_front: Vec<RankedWorkResult> = Vec::new();
    let mut seen_new: HashSet<String> = HashSet::new();
    let mut merged_existing = 0usize;

    for incoming in new_batch {
        let wid = incoming.cluster.work_id.clone();
        if !seen_new.insert(wid.clone()) {
            continue;
        }
        if let Some(&pos) = existing_pos.get(&wid) {
            // Merge new sources/editions in-place WITHOUT taking another queue slot!
            let ex = &mut existing[pos];
            let mut changed = false;
            for s in &incoming.cluster.sources {
                if !ex.cluster.sources.contains(s) {
                    ex.cluster.sources.push(s.clone());
                    changed = true;
                }
            }
            for ed in &incoming.cluster.editions {
                if !ex
                    .cluster
                    .editions
                    .iter()
                    .any(|e| e.edition_id == ed.edition_id)
                {
                    ex.cluster.editions.push(ed.clone());
                    changed = true;
                }
            }
            if changed {
                merged_existing += 1;
            }
            continue;
        }
        fresh_front.push(incoming);
    }

    // Newest batch at the front; older items shift toward the tail
    let mut combined = Vec::with_capacity(fresh_front.len() + existing.len());
    combined.extend(fresh_front);
    combined.extend(existing);
    existing_pos.clear();

    let popped = if combined.len() > limit {
        let drop_n = combined.len() - limit;
        combined.truncate(limit);
        drop_n
    } else {
        0
    };
    (combined, popped, merged_existing)
}

/// Cumulative Embedding/Recommendation hit accumulator (Section 8.2):
/// - Combines carried-over `pending_buffer` with `new_valid_hits` (deduplicating by Work ID &
///   skipping items already present in `existing_queue`).
/// - Once cumulative hits >= `target_hits` (default 20), publishes top `batch_size` (20) items to
///   the front of `existing_queue` (popping tail past `queue_limit`) and preserves any surplus
///   (e.g. 22 - 20 = 2) in `remaining_buffer` for the next round!
/// - If hits < `target_hits` and `!force_publish_partial`, checkpoints all accumulated hits in
///   `remaining_buffer` without modifying `existing_queue` so the next run resumes cleanly!
pub fn accumulate_and_publish_hits(
    existing_queue: Vec<RankedWorkResult>,
    pending_buffer: Vec<RankedWorkResult>,
    new_valid_hits: Vec<RankedWorkResult>,
    target_hits: usize,
    batch_size: usize,
    queue_limit: usize,
    force_publish_partial: bool,
) -> PublishBatchOutcome {
    let existing_ids: HashSet<String> = existing_queue
        .iter()
        .map(|w| w.cluster.work_id.clone())
        .collect();
    let mut seen = HashSet::new();
    let mut pool = Vec::new();
    let mut updates_for_existing = Vec::new();

    for item in pending_buffer.into_iter().chain(new_valid_hits) {
        let wid = item.cluster.work_id.clone();
        if existing_ids.contains(&wid) {
            updates_for_existing.push(item);
            continue;
        }
        if seen.insert(wid) {
            pool.push(item);
        }
    }

    // Apply any multi-source edition updates for items already in the queue
    let (queue_updated, _, merged_existing) =
        append_batch_to_queue(existing_queue, updates_for_existing, queue_limit);

    let need = target_hits.max(1);
    let publish_n = batch_size.max(1);

    if pool.len() < need && !force_publish_partial {
        return PublishBatchOutcome {
            queue: queue_updated,
            remaining_buffer: pool,
            published_count: 0,
            popped_count: 0,
            merged_existing_count: merged_existing,
        };
    }

    // Order accumulated candidates by score descending before publishing top `publish_n`
    pool.sort_by(|a, b| {
        b.score
            .total
            .partial_cmp(&a.score.total)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.cluster.work_id.cmp(&b.cluster.work_id))
    });

    // Cross-round merging orders by score first. Restore diversity before slicing.
    let mut pool = super::relevance::mmr_rerank(pool, 0.74);
    let take_n = pool.len().min(publish_n);
    let remaining_buffer = pool.split_off(take_n);
    let to_publish = pool;
    let published_count = to_publish.len();

    let (final_queue, popped_count, merged2) =
        append_batch_to_queue(queue_updated, to_publish, queue_limit);

    PublishBatchOutcome {
        queue: final_queue,
        remaining_buffer,
        published_count,
        popped_count,
        merged_existing_count: merged_existing + merged2,
    }
}

fn query_fingerprint(provider_id: &str, channel: &str, query: &str) -> String {
    let mut h = Sha256::new();
    h.update(provider_id.as_bytes());
    h.update(b"|");
    h.update(channel.as_bytes());
    h.update(b"|");
    h.update(query.trim().to_ascii_lowercase().as_bytes());
    hex::encode(&h.finalize()[..12])
}

/// Lightweight persisted per-user recommendation snapshot (Section 35).
/// Stores ONLY Work IDs, Gallery refs, ranking & display summaries — NEVER cover images.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendationSnapshot {
    pub version: u32,
    pub user_scope: String,
    pub generated_at: u64,
    pub is_cold_start: bool,
    pub items: Vec<RankedWorkResult>,
    pub channel_counts: HashMap<String, usize>,
    pub provider_counts: HashMap<String, usize>,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendationTaskStatus {
    pub state: String, // "idle" | "running" | "failed"
    pub last_success_at: Option<u64>,
    pub last_attempt_at: Option<u64>,
    pub last_error: Option<String>,
    pub next_scheduled_at: Option<u64>,
    pub missed_coalesced_count: u64,
    pub last_duration_ms: Option<u64>,
}

impl Default for RecommendationTaskStatus {
    fn default() -> Self {
        Self {
            state: "idle".into(),
            last_success_at: None,
            last_attempt_at: None,
            last_error: None,
            next_scheduled_at: None,
            missed_coalesced_count: 0,
            last_duration_ms: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualScheduleStatus {
    pub state: String, // "idle" | "running" | "failed"
    pub last_computed_at: Option<u64>,
    pub next_scheduled_at: Option<u64>,
    pub last_duration_ms: Option<u64>,
    pub last_processed_users: usize,
    pub last_embeddings_computed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl Default for VisualScheduleStatus {
    fn default() -> Self {
        Self {
            state: "idle".into(),
            last_computed_at: None,
            next_scheduled_at: None,
            last_duration_ms: None,
            last_processed_users: 0,
            last_embeddings_computed: 0,
            last_error: None,
        }
    }
}

pub struct RecommendationService {
    cache_dir: PathBuf,
    snapshots: Mutex<HashMap<String, RecommendationSnapshot>>,
    queue_states: Mutex<HashMap<String, RecUserQueueState>>,
    statuses: Mutex<HashMap<String, RecommendationTaskStatus>>,
    running: Mutex<HashSet<String>>,
    visual_status: Mutex<VisualScheduleStatus>,
    visual_running: std::sync::atomic::AtomicBool,
}

use crate::dir_size;
use crate::search::sanitize_scope;

impl RecommendationService {
    pub fn open_dir(data_dir: PathBuf) -> Self {
        let cache_dir = data_dir.join("rec_cache");
        let saved_visual = fs::read(cache_dir.join("visual_schedule_state.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<VisualScheduleStatus>(&b).ok())
            .map(|mut st| {
                if st.state == "running" {
                    st.state = "idle".into();
                }
                st
            })
            .unwrap_or_default();
        let svc = Self {
            cache_dir,
            snapshots: Mutex::new(HashMap::new()),
            queue_states: Mutex::new(HashMap::new()),
            statuses: Mutex::new(HashMap::new()),
            running: Mutex::new(HashSet::new()),
            visual_status: Mutex::new(saved_visual),
            visual_running: std::sync::atomic::AtomicBool::new(false),
        };
        // Immediately hydrate existing snapshots on startup so frontend reads are instant!
        svc.preload_snapshots();
        svc
    }

    pub fn visual_status(&self, settings: &RecommendationSettings) -> VisualScheduleStatus {
        let mut st = self.visual_status.lock().unwrap().clone();
        if settings.visual_enabled && settings.visual_schedule_enabled {
            st.next_scheduled_at = compute_next_scheduled_unix_ms(
                now(),
                &settings.visual_schedule_times,
            );
        } else {
            st.next_scheduled_at = None;
        }
        st
    }

    fn save_visual_status_locked(&self, st: &VisualScheduleStatus) {
        let _ = fs::create_dir_all(&self.cache_dir);
        let _ = crate::save(&self.cache_dir.join("visual_schedule_state.json"), st);
    }

    fn snapshot_path(&self, user_scope: &str) -> PathBuf {
        self.cache_dir
            .join(format!("rec_snapshot_{}.json", sanitize_scope(user_scope)))
    }

    fn queue_state_path(&self, user_scope: &str) -> PathBuf {
        self.cache_dir
            .join(format!("rec_state_{}.json", sanitize_scope(user_scope)))
    }

    pub fn get_queue_state(&self, user_scope: &str) -> RecUserQueueState {
        let scope = sanitize_scope(user_scope);
        {
            let guard = self.queue_states.lock().unwrap();
            if let Some(st) = guard.get(&scope) {
                return st.clone();
            }
        }
        let loaded: RecUserQueueState = fs::read(self.queue_state_path(&scope))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        self.queue_states
            .lock()
            .unwrap()
            .insert(scope, loaded.clone());
        loaded
    }

    pub fn save_queue_state(&self, user_scope: &str, state: RecUserQueueState) -> Result<()> {
        let scope = sanitize_scope(user_scope);
        fs::create_dir_all(&self.cache_dir)?;
        crate::save(&self.queue_state_path(&scope), &state)?;
        self.queue_states.lock().unwrap().insert(scope, state);
        Ok(())
    }

    fn preload_snapshots(&self) {
        let Ok(entries) = fs::read_dir(&self.cache_dir) else {
            return;
        };
        let mut snaps = self.snapshots.lock().unwrap();
        let mut statuses = self.statuses.lock().unwrap();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = fs::read(&path)
                && let Ok(snap) = serde_json::from_slice::<RecommendationSnapshot>(&bytes)
            {
                let scope = sanitize_scope(&snap.user_scope);
                statuses.entry(scope.clone()).or_default().last_success_at = Some(snap.generated_at);
                snaps.insert(scope, snap);
            }
        }
    }

    pub fn get_snapshot(&self, user_scope: &str) -> Option<RecommendationSnapshot> {
        let scope = sanitize_scope(user_scope);
        {
            let guard = self.snapshots.lock().unwrap();
            if let Some(s) = guard.get(&scope) {
                return Some(s.clone());
            }
        }
        let path = self.snapshot_path(&scope);
        let snap: RecommendationSnapshot = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())?;
        self.snapshots
            .lock()
            .unwrap()
            .insert(scope.clone(), snap.clone());
        self.statuses
            .lock()
            .unwrap()
            .entry(scope)
            .or_default()
            .last_success_at = Some(snap.generated_at);
        Some(snap)
    }

    pub fn save_snapshot(&self, snap: RecommendationSnapshot) -> Result<()> {
        let scope = sanitize_scope(&snap.user_scope);
        fs::create_dir_all(&self.cache_dir)?;
        crate::save(&self.snapshot_path(&scope), &snap)?;
        {
            let mut st = self.statuses.lock().unwrap();
            let entry = st.entry(scope.clone()).or_default();
            entry.last_success_at = Some(snap.generated_at);
            entry.last_duration_ms = Some(snap.duration_ms);
            entry.last_error = None;
        }
        self.snapshots.lock().unwrap().insert(scope, snap);
        Ok(())
    }

    pub fn status(&self, user_scope: &str, settings: &RecommendationSettings) -> RecommendationTaskStatus {
        let scope = sanitize_scope(user_scope);
        let mut st = self
            .statuses
            .lock()
            .unwrap()
            .get(&scope)
            .cloned()
            .unwrap_or_default();
        if st.last_success_at.is_none()
            && let Some(snap) = self.snapshots.lock().unwrap().get(&scope)
        {
            st.last_success_at = Some(snap.generated_at);
        }
        if settings.schedule_enabled {
            st.next_scheduled_at = compute_next_scheduled_unix_ms(now(), &settings.schedule_times);
        } else {
            st.next_scheduled_at = None;
        }
        st
    }

    pub fn is_running(&self, user_scope: &str) -> bool {
        self.running
            .lock()
            .unwrap()
            .contains(&sanitize_scope(user_scope))
    }

    /// Attempts to acquire the per-user single-flight lock. Returns `false` if already running.
    fn try_begin(&self, user_scope: &str) -> bool {
        let scope = sanitize_scope(user_scope);
        let mut running = self.running.lock().unwrap();
        if running.contains(&scope) {
            return false;
        }
        running.insert(scope.clone());
        drop(running);
        let mut statuses = self.statuses.lock().unwrap();
        let st = statuses.entry(scope).or_default();
        st.state = "running".into();
        st.last_attempt_at = Some(now());
        true
    }

    fn finish(&self, user_scope: &str, err: Option<String>, duration_ms: u64) {
        let scope = sanitize_scope(user_scope);
        self.running.lock().unwrap().remove(&scope);
        let mut statuses = self.statuses.lock().unwrap();
        let st = statuses.entry(scope).or_default();
        st.last_duration_ms = Some(duration_ms);
        if let Some(e) = err {
            st.state = "failed".into();
            st.last_error = Some(e);
        } else {
            st.state = "idle".into();
            st.last_error = None;
        }
    }

    pub fn record_missed_coalesced(&self, user_scope: &str, missed: u64) {
        if missed == 0 {
            return;
        }
        let scope = sanitize_scope(user_scope);
        let mut statuses = self.statuses.lock().unwrap();
        statuses.entry(scope).or_default().missed_coalesced_count += missed;
    }

    /// Disk bytes consumed by recommendation snapshots (counted in 768 MB global cache budget).
    pub fn disk_bytes(&self) -> u64 {
        dir_size(&self.cache_dir)
    }

    /// Clears cached recommendation snapshots while keeping durable user preferences & profiles untouched.
    pub fn clear_cache(&self) {
        self.snapshots.lock().unwrap().clear();
        self.queue_states.lock().unwrap().clear();
        if self.cache_dir.is_dir() {
            let _ = fs::remove_dir_all(&self.cache_dir);
        }
    }
}

// ============================================================================
// Server Local Timezone Schedule Calculation & Sleep/Offline Recovery Coalescing
// ============================================================================

/// Returns `(local_epoch_day, minute_of_day_0_1439, local_offset_secs)` for a Unix timestamp (ms)
/// using the OS local timezone.
#[cfg(windows)]
fn local_time_parts(unix_ms: u64) -> (i64, u16, i64) {
    #[repr(C)]
    #[derive(Default)]
    struct Tm {
        tm_sec: i32,
        tm_min: i32,
        tm_hour: i32,
        tm_mday: i32,
        tm_mon: i32,
        tm_year: i32,
        tm_wday: i32,
        tm_yday: i32,
        tm_isdst: i32,
    }
    unsafe extern "C" {
        fn _localtime64_s(tm: *mut Tm, time: *const i64) -> i32;
        fn _gmtime64_s(tm: *mut Tm, time: *const i64) -> i32;
    }
    let secs = (unix_ms / 1000) as i64;
    let mut loc = Tm::default();
    let mut utc = Tm::default();
    let ok_loc = unsafe { _localtime64_s(&mut loc, &secs) == 0 };
    let ok_utc = unsafe { _gmtime64_s(&mut utc, &secs) == 0 };
    if !ok_loc || !ok_utc {
        let day = secs.div_euclid(86_400);
        let min = ((secs.rem_euclid(86_400)) / 60) as u16;
        return (day, min, 0);
    }
    let loc_day = civil_to_epoch_day(loc.tm_year + 1900, loc.tm_mon + 1, loc.tm_mday);
    let utc_day = civil_to_epoch_day(utc.tm_year + 1900, utc.tm_mon + 1, utc.tm_mday);
    let loc_sec_of_day = (loc.tm_hour * 3600 + loc.tm_min * 60 + loc.tm_sec) as i64;
    let utc_sec_of_day = (utc.tm_hour * 3600 + utc.tm_min * 60 + utc.tm_sec) as i64;
    let offset = (loc_day - utc_day) * 86_400 + (loc_sec_of_day - utc_sec_of_day);
    let minute_of_day = (loc.tm_hour * 60 + loc.tm_min).clamp(0, 1439) as u16;
    (loc_day, minute_of_day, offset)
}

#[cfg(not(windows))]
fn local_time_parts(unix_ms: u64) -> (i64, u16, i64) {
    let secs = (unix_ms / 1000) as i64;
    let day = secs.div_euclid(86_400);
    let min = ((secs.rem_euclid(86_400)) / 60) as u16;
    (day, min, 0)
}

/// Howard Hinnant's civil-date-to-days-since-1970-01-01 algorithm.
fn civil_to_epoch_day(year: i32, month: i32, day: i32) -> i64 {
    let y = (year as i64) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Pure, deterministic scheduler evaluation for testing & live daemon:
/// Counts how many scheduled daily slots occurred strictly between `last_success_ms` and `now_ms`.
/// Callers MUST coalesce `missed_count >= 1` into **at most ONE** catch-up refresh (Section 29.2)!
pub fn count_due_schedule_slots(
    now_ms: u64,
    last_success_ms: Option<u64>,
    schedule_times: &[String],
) -> u64 {
    let slots: Vec<u16> = schedule_times.iter().filter_map(|s| parse_hhmm(s)).collect();
    if slots.is_empty() {
        return 0;
    }
    let Some(last_ms) = last_success_ms else {
        // Never refreshed yet -> 1 due run immediately
        return 1;
    };
    if now_ms <= last_ms {
        return 0;
    }

    let (now_day, now_min, _) = local_time_parts(now_ms);
    let (last_day, last_min, _) = local_time_parts(last_ms);

    if now_day == last_day {
        slots
            .iter()
            .filter(|&&m| m > last_min && m <= now_min)
            .count() as u64
    } else if now_day > last_day {
        let mut count = slots.iter().filter(|&&m| m > last_min).count() as u64;
        let full_days = (now_day - last_day - 1).max(0) as u64;
        count = count.saturating_add(full_days.saturating_mul(slots.len() as u64));
        count = count.saturating_add(slots.iter().filter(|&&m| m <= now_min).count() as u64);
        count
    } else {
        0
    }
}

/// Computes the next upcoming scheduled refresh time as Unix milliseconds in server local timezone.
pub fn compute_next_scheduled_unix_ms(now_ms: u64, schedule_times: &[String]) -> Option<u64> {
    let mut slots: Vec<u16> = schedule_times.iter().filter_map(|s| parse_hhmm(s)).collect();
    if slots.is_empty() {
        return None;
    }
    slots.sort_unstable();
    slots.dedup();
    let (now_day, now_min, offset_secs) = local_time_parts(now_ms);
    let (target_day, target_min) = if let Some(&m) = slots.iter().find(|&&m| m > now_min) {
        (now_day, m)
    } else {
        (now_day + 1, slots[0])
    };
    let local_unix_secs = target_day * 86_400 + (target_min as i64) * 60;
    let utc_secs = (local_unix_secs - offset_secs).max(0) as u64;
    Some(utc_secs * 1000)
}

// ============================================================================
// 6-Channel Recommendation Recall & Refresh Pipeline
// ============================================================================

/// Executes a single-flight recommendation refresh for `user_scope` at the given `priority`.
///
/// - Enforces per-user single-flight locking (duplicate concurrent calls return `Ok(None)`).
/// - Yields cooperatively to active searches/reading when `priority == BackgroundRecommendation`.
/// - Retains the previous successful snapshot untouched if refresh fails or returns zero works.
pub async fn refresh_recommendations(
    app: &App,
    user: Option<&str>,
    allowed_sites: &[String],
    priority: TaskPriority,
) -> Result<Option<RecommendationSnapshot>> {
    let user_scope = user.unwrap_or("admin").to_owned();
    if !app.recommendations.try_begin(&user_scope) {
        return Ok(None);
    }

    let t0 = Instant::now();
    // Bounded concurrency & cooperative preemption for background refreshes!
    let _bg_permit = if priority >= TaskPriority::BackgroundRecommendation {
        if !app.priority.wait_if_preempted(priority, None).await {
            app.recommendations
                .finish(&user_scope, Some("被高优先级任务取消".into()), 0);
            return Ok(None);
        }
        app.priority.acquire_background_slot().await
    } else {
        None
    };

    let result = run_recommendation_pipeline(app, user, &user_scope, allowed_sites, priority, t0).await;
    let elapsed = t0.elapsed().as_millis() as u64;
    match result {
        Ok(snap) => {
            if !snap.items.is_empty() {
                app.recommendations.save_snapshot(snap.clone())?;
                app.recommendations.finish(&user_scope, None, elapsed);
                app.stream_sessions.broadcast_recommendation_updated(
                    &user_scope,
                    snap.items.len(),
                    snap.generated_at,
                );
                Ok(Some(snap))
            } else {
                // Keep last good snapshot untouched when providers return nothing/offline!
                app.recommendations.finish(
                    &user_scope,
                    Some("本次未获取到有效推荐候选，已保留上一次成功快照".into()),
                    elapsed,
                );
                let mut last = app.recommendations.get_snapshot(&user_scope);
                if let Some(snap) = &mut last {
                    super::admission::screen_queue(app, &mut snap.items).await;
                }
                Ok(last)
            }
        }
        Err(e) => {
            app.recommendations
                .finish(&user_scope, Some(e.1.clone()), elapsed);
            // Retain last good snapshot on failure
            Err(e)
        }
    }
}

async fn candidate_embedding(app: &App, url: String, limit: u64) -> Option<Vec<f32>> {
    let key = crate::gallery_index::cover_url_key(&url);
    let app_c = app.clone();
    let local_url = url.clone();
    let cached = tokio::task::spawn_blocking(move || {
        crate::cache::read_cover_with_mode(&app_c, &local_url, true)
    }).await.ok().flatten();
    let bytes = match cached {
        Some((bytes, _)) => bytes,
        None => crate::providers::eh::client::fetch_cover_bytes(app, &url).await.ok()?.0,
    };
    let vector = app.visual.embed_bytes(bytes).await.ok()?;
    if !super::user_profile::is_valid_compatible_embedding(&vector, None, None) {
        return None;
    }
    let _ = app.cache_mgr.put_visual_embedding(
        &key, DINOV2_MODEL_VERSION, DINOV2_PREPROCESS_VERSION, vector.clone(),
        crate::cache::external_used_bytes(app), limit,
    );
    Some(vector)
}

fn visual_hit(item: &RankedWorkResult) -> bool {
    item.score.visual_style_known && item.score.visual_style > 0.5 && item.score.visual_style <= 1.0
}

fn visual_weight(base: f64, known: usize, total: usize, blend: f64) -> f64 {
    let coverage = known as f64 / total.max(1) as f64;
    base * coverage * blend.clamp(0.0, 1.0)
}

async fn run_recommendation_pipeline(
    app: &App,
    user: Option<&str>,
    user_scope: &str,
    allowed_sites: &[String],
    priority: TaskPriority,
    t0: Instant,
) -> Result<RecommendationSnapshot> {
    let cfg = app.config();
    let rec_settings = saved_recommendation_settings(&cfg);
    let fss_cfg = saved_fss_settings(&cfg);
    let profile = app.preferences.get_profile(user_scope);
    let dyn_profile = app.user_profiles.get(user_scope);
    let signals = derive_user_signals(app, user);
    let is_cold_start = !profile.has_explicit_preferences()
        && !signals.has_history_or_favorites
        && dyn_profile.valid_sample_count == 0;

    let enabled_providers: Vec<String> = allowed_sites
        .iter()
        .filter(|pid| app.providers.is_enabled(&cfg, pid))
        .cloned()
        .collect();
    if enabled_providers.is_empty() {
        return Err(error(503, "暂无可用的来源站点"));
    }

    // Build UCM category filter from user's durable preference profile (`included_categories` + `excluded_categories`)
    let included_cats: Vec<CanonicalCategory> = profile
        .included_categories
        .iter()
        .filter_map(|s| CanonicalCategory::from_str_loose(s))
        .collect();
    let mut excluded_cats: Vec<CanonicalCategory> = profile
        .excluded_categories
        .iter()
        .filter_map(|s| CanonicalCategory::from_str_loose(s))
        .collect();
    if included_cats.is_empty()
        && excluded_cats.is_empty()
        && let Some(arr) = fss_cfg["defaultExcludedCategories"].as_array()
    {
        excluded_cats = arr
            .iter()
            .filter_map(|v| v.as_str().and_then(CanonicalCategory::from_str_loose))
            .collect();
    }
    let cat_filter = CategoryFilter {
        include: included_cats,
        exclude: excluded_cats,
        unknown_policy: UnknownCategoryPolicy::Exclude,
    };

    let mut q_state = app.recommendations.get_queue_state(user_scope);
    let prev_snap = app.recommendations.get_snapshot(user_scope);
    let mut existing_queue = prev_snap
        .as_ref()
        .map(|s| s.items.clone())
        .unwrap_or_default();
    let cat_passes_work = |w: &RankedWorkResult| -> bool {
        let caps = app.providers.capabilities(&w.cluster.representative.provider_id);
        let res = resolve_gallery_category(&w.cluster.representative, caps.as_ref().map(|c| &c.catalog));
        evaluate_category_filter_for_provider(caps.as_ref().map(|c| &c.catalog), &res, &cat_filter)
            == CategoryDecision::Pass
    };
    existing_queue.retain(|i: &RankedWorkResult| {
        super::admission::eligible(&i.cluster, &cfg) && cat_passes_work(i)
    });
    q_state
        .pending_hit_buffer
        .retain(|i| super::admission::eligible(&i.cluster, &cfg) && cat_passes_work(i));
    let existing_work_ids: HashSet<String> = existing_queue
        .iter()
        .map(|w| w.cluster.work_id.clone())
        .collect();

    // Section 7.1 & 7.2: Build diverse multi-branch active FSS recall queries from user profile
    // (long-term tags, rising recent tags, tag combos, authors, metadata tags from visual-liked
    // works — NEVER fabricating nonexistent tags from raw visual vectors!).
    let mut planned_branches: Vec<(String, String, String, HashMap<String, String>)> = Vec::new();
    let mut seen_branch_fps: HashSet<String> = HashSet::new();
    let mut push_branch = |channel: &str, pid: &str, query_str: &str, mut raw: HashMap<String, String>| {
        let fp = query_fingerprint(pid, channel, query_str);
        if !seen_branch_fps.insert(fp.clone()) {
            return;
        }
        // Resume saved pagination cursor if this query branch already has unused pages!
        if let Some(hist) = q_state.query_history.get(&fp)
            && let Some(ref cur) = hist.cursor
            && !cur.is_empty()
        {
            raw.insert("next".into(), cur.clone());
        }
        planned_branches.push((fp, channel.to_owned(), pid.to_owned(), raw));
    };

    let use_personalized_recall = dyn_profile.personalization_enabled
        && dyn_profile.mode == RecommendationMode::Personalized;

    // 1. Dynamic profile high-weight UTD tags + rising recent tags
    let mut active_tags: Vec<(String, f64)> = dyn_profile
        .tag_weights
        .iter()
        .filter(|(t, w)| w.weight > 0.3 && !profile.blocked_tags.contains(t))
        .map(|(t, w)| (t.clone(), w.weight))
        .collect();
    for t in &profile.preferred_tags {
        if !profile.blocked_tags.contains(t) && !active_tags.iter().any(|(x, _)| x == t) {
            active_tags.push((t.clone(), 4.0));
        }
    }
    // Also collect verified metadata tags from positive visual samples (never raw vectors!)
    for sample in dyn_profile.representative_samples.iter().rev().take(30) {
        if sample.weight > 0.5 && sample.embedding.is_some() {
            for t in sample.tags.iter().take(2) {
                let clean = t.trim().to_ascii_lowercase();
                if !clean.is_empty()
                    && !profile.blocked_tags.contains(&clean)
                    && !active_tags.iter().any(|(x, _)| x == &clean)
                {
                    active_tags.push((clean, sample.weight * 0.6));
                }
            }
        }
    }
    // Discount recently repeated queries across providers. Unused tags recover over 24 h.
    let now_ms = now();
    let recall_priority = |query: &str, weight: f64| {
        let pressure = q_state.query_history.values()
            .filter(|h| h.channel == "tag_combo" && h.query == query)
            .map(|h| {
                let age = now_ms.saturating_sub(h.last_searched_at) as f64 / 86_400_000.0;
                let recent = (1.0 - age).max(0.0);
                recent * (h.run_count.min(12) as f64).sqrt() / (0.5 + h.yield_score(now_ms))
            }).sum::<f64>();
        weight / (1.0 + pressure)
    };
    for (tag, weight) in &mut active_tags {
        *tag = crate::tags::explicit_tag(tag);
        *weight = recall_priority(tag, *weight);
    }
    active_tags.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    if !is_cold_start || use_personalized_recall {
        for (tag, _) in active_tags.iter().take(3) {
            for pid in &enabled_providers {
                let mut raw = HashMap::new();
                raw.insert("search".into(), tag.clone());
                push_branch("tag_combo", pid, tag, raw);
            }
        }

        // 2. High-affinity tag combinations (`tag_a tag_b`)
        let mut combos: Vec<(String, f64)> = dyn_profile
            .tag_combo_weights
            .iter()
            .filter(|(_, w)| w.weight > 0.4)
            .map(|(k, w)| {
                let query = k.split('|').map(crate::tags::explicit_tag).collect::<Vec<_>>().join(" ");
                let priority = recall_priority(&query, w.weight);
                (query, priority)
            })
            .collect();
        combos.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        for (query_pair, _) in combos.into_iter().take(2) {
            for pid in &enabled_providers {
                let mut raw = HashMap::new();
                raw.insert("search".into(), query_pair.clone());
                push_branch("tag_combo", pid, &query_pair, raw);
            }
        }

        // 3. Favorite / frequently-read authors
        let mut top_authors: Vec<(String, f64)> = dyn_profile
            .author_weights
            .iter()
            .filter(|(a, w)| w.weight > 0.3 && !profile.disliked_authors.contains(a))
            .map(|(a, w)| (a.clone(), w.weight))
            .collect();
        for a in profile
            .subscribed_authors
            .iter()
            .chain(profile.liked_authors.iter())
        {
            if !profile.disliked_authors.contains(a) && !top_authors.iter().any(|(x, _)| x == a) {
                top_authors.push((a.clone(), 4.5));
            }
        }
        if top_authors.is_empty() {
            for (k, &c) in &signals.author_work_counts {
                if !profile.disliked_authors.contains(k) {
                    top_authors.push((k.clone(), f64::from(c)));
                }
            }
        }
        top_authors.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        for (author, _) in top_authors.iter().take(2) {
            let q_author = if author.contains(':') {
                crate::tags::explicit_tag(author)
            } else {
                format!("artist:\"{author}\"")
            };
            for pid in &enabled_providers {
                let mut raw = HashMap::new();
                raw.insert("search".into(), q_author.clone());
                push_branch("favorite_authors", pid, &q_author, raw);
            }
        }
    }

    // 4. Exploration, new arrivals & popular fallback (always keeps exploration budget!)
    for pid in &enabled_providers {
        let caps = app.providers.capabilities(pid);
        let mut raw_home = HashMap::new();
        raw_home.insert("type".into(), "home".into());
        push_branch("new_exploration", pid, "__home__", raw_home);

        if caps.as_ref().is_some_and(|c| c.catalog.popular) {
            let mut raw_pop = HashMap::new();
            raw_pop.insert("type".into(), "popular".into());
            push_branch("popular", pid, "__popular__", raw_pop);
        }
    }

    // Rank query branches by historical yield, freshness, low duplication & cursor availability!
    let now_ms = now();
    planned_branches.sort_by(|a, b| {
        let sa = q_state
            .query_history
            .get(&a.0)
            .map(|h| h.yield_score(now_ms))
            .unwrap_or(1.1); // Unexplored branch gets slight novelty bonus!
        let sb = q_state
            .query_history
            .get(&b.0)
            .map(|h| h.yield_score(now_ms))
            .unwrap_or(1.1);
        sb.partial_cmp(&sa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    // Reserve at most one home branch when preference-based recall is available.
    if planned_branches
        .iter()
        .any(|b| !matches!(b.1.as_str(), "new_exploration" | "popular"))
    {
        let mut home = false;
        planned_branches.retain(|b| {
            if b.1 != "new_exploration" {
                return true;
            }
            if home {
                return false;
            }
            home = true;
            true
        });
        planned_branches.sort_by_key(|b| b.1 == "new_exploration");
    }
    // Interleave by site, preserving yield order within each provider.
    let mut slots = HashMap::<String, usize>::new();
    let mut schedule: Vec<_> = planned_branches.into_iter().map(|branch| {
        let slot = slots.entry(branch.2.clone()).or_default();
        *slot += 1;
        (*slot, branch)
    }).collect();
    schedule.sort_by_key(|(slot, _)| *slot);
    let planned_branches = schedule.into_iter().take(MAX_RECALL_REQUESTS_PER_ROUND)
        .map(|(_, branch)| branch);

    let mut raw_candidates: Vec<(String, GallerySummary, Vec<String>)> = Vec::new();
    let mut seen_gallery = HashSet::new();
    let mut total_recalled = 0u64;
    let mut total_dups = 0u64;
    let mut requests_made = 0u64;

    let locked_lang = profile.active_locked_language().map(str::to_owned);
    let mut futs = FuturesUnordered::new();
    for (fp, channel, pid, mut raw_map) in planned_branches {
        if priority >= TaskPriority::BackgroundRecommendation {
            app.priority.wait_if_preempted(priority, None).await;
        }
        let original_query = raw_map.get("search").cloned();
        // When locked to another language, skip providers declared as single-language-only for a different language.
        if let Some(ref locked) = locked_lang {
            if let Some(caps) = app.providers.capabilities(&pid) {
                if caps.catalog.single_language_only
                    && caps
                        .catalog
                        .default_language
                        .as_deref()
                        .is_some_and(|dl| !dl.eq_ignore_ascii_case(locked))
                {
                    continue;
                }
                let lang_mode = caps.search.effective_language_filter_mode();
                let inject_token = match (lang_mode, locked.as_str()) {
                    (crate::providers::capabilities::LanguageFilterMode::Advanced, l) => {
                        Some(format!("language:{l}"))
                    }
                    (crate::providers::capabilities::LanguageFilterMode::Tag, "chinese") => {
                        Some("language:chinese".into())
                    }
                    (crate::providers::capabilities::LanguageFilterMode::Tag, "english") => {
                        Some("language:english".into())
                    }
                    (crate::providers::capabilities::LanguageFilterMode::Tag, "japanese") => {
                        Some("-language:translated".into())
                    }
                    _ => None,
                };
                if let Some(tok) = inject_token {
                    if raw_map.get("type").map(String::as_str) == Some("home") {
                        raw_map.remove("type");
                    }
                    if raw_map.get("type").map(String::as_str) != Some("popular") {
                        let cur = raw_map.get("search").cloned().unwrap_or_default();
                        if !cur.to_ascii_lowercase().contains(&tok) {
                            let merged = if cur.trim().is_empty() {
                                tok
                            } else {
                                format!("{cur} {tok}")
                            };
                            raw_map.insert("search".into(), merged);
                        }
                    }
                }
            }
        }
        // Push down user's recommendation category filter natively (e.g. EH/EX `cats` bitmask)
        if raw_map.get("type").map(String::as_str) != Some("popular")
            && let Some(caps) = app.providers.capabilities(&pid)
        {
            let pushdown = plan_native_category_pushdown(&caps.catalog, &cat_filter);
            if let (Some(param), Some(val)) = (pushdown.param_name, pushdown.branch_values.first()) {
                raw_map.entry(param).or_insert_with(|| val.clone());
            }
        }
        requests_made += 1;
        let query_label = original_query
            .as_ref()
            .or_else(|| raw_map.get("type"))
            .cloned()
            .unwrap_or_default();
        let app_c = app.clone();
        futs.push(async move {
            let q_t0 = Instant::now();
            let sq = SearchQuery::for_discovery(raw_map);
            let res = tokio::time::timeout(
                Duration::from_secs(12),
                crate::search::execute_planned_search(&app_c, &pid, &sq, "auto"),
            )
            .await;
            (fp, channel, pid, query_label, q_t0.elapsed().as_millis() as u64, res)
        });
    }

    while let Some((fp, channel, pid, query_label, latency_ms, res)) = futs.next().await {
        if priority >= TaskPriority::BackgroundRecommendation {
            app.priority.wait_if_preempted(priority, None).await;
        }
        if let Ok(Ok(sr)) = res {
            let caps = app.providers.capabilities(&pid);
            let mut branch_recalled = 0u64;
            let mut branch_valid = 0u64;
            let mut branch_dups = 0u64;
            for g in sr.galleries {
                branch_recalled += 1;
                total_recalled += 1;
                if !seen_gallery.insert((g.provider_id.clone(), g.gid.clone())) {
                    branch_dups += 1;
                    total_dups += 1;
                    continue;
                }
                let cat_res = resolve_gallery_category(&g, caps.as_ref().map(|c| &c.catalog));
                let cat_dec = evaluate_category_filter_for_provider(
                    caps.as_ref().map(|c| &c.catalog),
                    &cat_res,
                    &cat_filter,
                );
                if cat_dec != CategoryDecision::Pass {
                    continue;
                }
                let canon_cats: Vec<String> = cat_res
                    .canonical_ids
                    .iter()
                    .map(|c| c.as_str().to_owned())
                    .collect();
                branch_valid += 1;
                raw_candidates.push((channel.clone(), g, canon_cats));
            }
            let hist = q_state
                .query_history
                .entry(fp.clone())
                .or_insert_with(|| RecQueryHistoryEntry {
                    query_fingerprint: fp,
                    query: query_label,
                    provider_id: pid,
                    channel,
                    ..Default::default()
                });
            hist.last_searched_at = now();
            hist.cursor = sr.cursor.next;
            hist.recalled += branch_recalled;
            hist.valid_hits += branch_valid;
            hist.run_count += 1;
            let cur_dup = if branch_recalled > 0 {
                (branch_dups as f64) / (branch_recalled as f64)
            } else {
                0.0
            };
            hist.dup_rate = 0.6 * hist.dup_rate + 0.4 * cur_dup;
            hist.avg_latency_ms = if hist.run_count == 1 {
                latency_ms as f64
            } else {
                0.7 * hist.avg_latency_ms + 0.3 * (latency_ms as f64)
            };
        }
    }

    // Keep query history bounded
    if q_state.query_history.len() > 200 {
        let mut entries: Vec<(String, u64)> = q_state
            .query_history
            .iter()
            .map(|(k, v)| (k.clone(), v.last_searched_at))
            .collect();
        entries.sort_by_key(|(_, ts)| *ts);
        for (old_k, _) in entries.into_iter().take(50) {
            q_state.query_history.remove(&old_k);
        }
    }

    // Fetch a bounded sample of missing provider metrics
    // across the recall channels before clustering and applying the quality gate.
    let missing: Vec<_> = raw_candidates.iter().enumerate()
        .filter_map(|(i, (_, g, _))| super::filtering::needs_metric(g).then_some(i))
        .collect();
    if !missing.is_empty() {
        if priority >= TaskPriority::BackgroundRecommendation {
            app.priority.wait_if_preempted(priority, None).await;
        }
        let n = missing.len().min(super::filtering::METRIC_BATCH);
        let indices: Vec<_> = (0..n).map(|i| missing[i * missing.len() / n]).collect();
        let mut cards: Vec<_> = indices.iter().map(|&i| raw_candidates[i].1.clone()).collect();
        super::filtering::enrich_candidates_budgeted(
            app, &mut cards, &vec![true; n], n, Duration::from_millis(5500),
        ).await;
        for (i, card) in indices.into_iter().zip(cards) {
            raw_candidates[i].1 = card;
        }
    }

    let channel_map: HashMap<(String, String), String> = raw_candidates
        .iter()
        .map(|(ch, g, _)| ((g.provider_id.clone(), g.gid.clone()), ch.clone()))
        .collect();
    let ugi_input: Vec<(GallerySummary, Vec<String>, Option<String>)> = raw_candidates
        .into_iter()
        .map(|(_, g, cats)| (g, cats, None))
        .collect();
    let clusters = app.ugi.aggregate_candidates(&app.utd, &ugi_input);

    let read_keys = collect_read_keys(app, user);
    let download_titles = collect_download_keys(app);
    let visual_active = rec_settings.visual_enabled
        && app.visual.is_ready()
        && dyn_profile.personalization_blend() > 0.0
        && (!dyn_profile.positive_long_centers.is_empty() || !dyn_profile.positive_short_centers.is_empty());
    let p_blend = dyn_profile.personalization_blend();

    let mut rankables: Vec<RankableWork> = Vec::new();
    let mut channel_by_work: HashMap<String, String> = HashMap::new();

    for cl in clusters {
        if !super::admission::eligible(&cl, &cfg) {
            continue;
        }
        let rep = &cl.representative;
        let key = (rep.provider_id.clone(), rep.gid.clone());
        let channel = channel_map
            .get(&key)
            .cloned()
            .unwrap_or_else(|| "high_quality_long_tail".into());

        // Strict block & language-lock rules enforcement BEFORE visual scoring — NEVER bypassed!
        let tag_eval = evaluate_tag_fit(&app.utd, &profile, &signals, &cl, 0.72, &[]);
        let auth_eval = evaluate_author_preference(&app.utd, &profile, &signals, &cl);
        if tag_eval.blocked || auth_eval.blocked {
            continue;
        }
        if let Some(ref locked) = locked_lang {
            let caps = app.providers.capabilities(&cl.representative.provider_id);
            if !cluster_matches_locked_language_with_caps(&cl, locked, caps.as_ref()) {
                continue;
            }
        }

        let lang_eval = evaluate_language_and_reading_cost(&profile, &cl);

        // Reuse cached FP16 visual embedding if available (zero duplicate inference!)
        let visual_score_opt: Option<f64> = if visual_active {
            let content_id = rep
                .thumb
                .as_deref()
                .map(crate::gallery_index::cover_url_key)
                .unwrap_or_else(|| format!("{}:{}", rep.provider_id, rep.gid));
            if let Some(entry) = app.cache_mgr.get_visual_embedding(
                &content_id,
                DINOV2_MODEL_VERSION,
                DINOV2_PREPROCESS_VERSION,
                true,
            ).filter(|e| super::user_profile::is_valid_compatible_embedding(&e.vector, None, None)) {
                let (vs, known) = DynamicUserProfileService::score_visual_for_profile(
                    &dyn_profile,
                    &entry.vector,
                );
                // Apply maturity once, in the per-round visual weight.
                known.then_some(vs)
            } else {
                None
            }
        } else {
            None
        };

        // Blend dynamic learned tag/author affinities smoothly according to mode (`p_blend`)
        let dyn_tag_boost = compute_dynamic_tag_affinity(&dyn_profile, &cl);
        let dyn_auth_boost = compute_dynamic_author_affinity(&dyn_profile, &cl);
        let combined_tag_combo = match (tag_eval.other_tag_combo_known, dyn_tag_boost) {
            (true, Some(dt)) => Some((1.0 - p_blend * 0.5) * tag_eval.other_tag_combo_fit + (p_blend * 0.5) * dt),
            (true, None) => Some(tag_eval.other_tag_combo_fit),
            (false, Some(dt)) if p_blend > 0.0 => Some(0.5 * (1.0 - p_blend) + dt * p_blend),
            _ => None,
        };
        let combined_author = match (auth_eval.known, dyn_auth_boost) {
            (true, Some(da)) => Some((1.0 - p_blend * 0.5) * auth_eval.score + (p_blend * 0.5) * da),
            (true, None) => Some(auth_eval.score),
            (false, Some(da)) if p_blend > 0.0 => Some(0.5 * (1.0 - p_blend) + da * p_blend),
            _ => None,
        };

        let pw = app.providers.search_weight(&cfg, &rep.provider_id);
        let exp = app.exposure.get(user_scope, &cl.work_id);
        let is_read = exp.as_ref().is_some_and(|e| e.last_read_at.is_some())
            || cl.editions.iter().any(|ed| {
                ed.galleries
                    .iter()
                    .any(|g| read_keys.contains(&(g.provider_id.clone(), g.native_id.clone())))
            });
        let has_dl = download_titles.contains(&crate::downloads::match_key(&rep.title));
        let pop = super::admission::popularity(rep);
        let rating_count = rep.extra.get("ratingCount").and_then(|v| v.as_u64());
        let published_ms = rep.extra.get("postedAt").and_then(|v| v.as_u64());
        let raw_rating = super::admission::score(&cl, &cfg);

        let channel_rel = match channel.as_str() {
            "tag_combo" => 0.85,
            "favorite_authors" => 0.82,
            "high_quality_long_tail" => 0.72,
            "new_exploration" => 0.68,
            _ => 0.65,
        };

        channel_by_work.insert(cl.work_id.clone(), channel);
        rankables.push(RankableWork {
            cluster: cl,
            tag_relevance: (0.6 * tag_eval.target_tag_fit + 0.4 * channel_rel).clamp(0.0, 1.0),
            relevance_rank_signal: None,
            provider_weight: pw,
            visual_style_score: visual_score_opt,
            other_tag_combo_score: combined_tag_combo,
            author_pref_score: combined_author,
            language_cost_score: lang_eval.known.then_some(lang_eval.score),
            exploration_value: None,
            raw_rating,
            rating_count,
            raw_popularity: pop,
            published_at_ms: published_ms,
            exposure: exp,
            has_local_download: has_dl,
            is_read,
            tag_match_status: "recommended".into(),
        });
    }

    // Only infer after admission, language and block checks. Keep the number of
    // outstanding covers bounded, even on a cold cache.
    if visual_active {
        let limit = crate::cache::saved_max_mb(&cfg).saturating_mul(1024 * 1024);
        let missing: Vec<_> = rankables.iter().enumerate()
            .filter(|(_, w)| w.visual_style_score.is_none()
                && !existing_work_ids.contains(&w.cluster.work_id))
            .filter_map(|(i, w)| Some((i, w.cluster.representative.thumb.clone()?)))
            .take(rec_settings.tuning.embedding_hit_target.saturating_mul(3).min(60))
            .collect();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut jobs = futures_util::stream::iter(missing)
            .map(|(i, url)| async move {
                let vector = tokio::time::timeout(Duration::from_secs(6),
                    candidate_embedding(app, url, limit)).await.ok().flatten();
                (i, vector)
            }).buffer_unordered(2);
        while let Ok(Some((i, vector))) = tokio::time::timeout_at(deadline, jobs.next()).await {
            if let Some(vector) = vector {
                let (score, known) = DynamicUserProfileService::score_visual_for_profile(
                    &dyn_profile, &vector,
                );
                rankables[i].visual_style_score = known.then_some(score);
            }
            if priority >= TaskPriority::BackgroundRecommendation {
                app.priority.wait_if_preempted(priority, None).await;
            }
        }
    }
    let known = rankables.iter().filter(|w| w.visual_style_score.is_some()).count();
    let mut ranking_cfg = RankingConfig {
        weights: serde_json::from_value(fss_cfg["rankingWeights"].clone()).unwrap_or_default(),
        recommendation_weights: serde_json::from_value(fss_cfg["recommendationWeights"].clone())
            .unwrap_or_default(),
        exploration: serde_json::from_value(fss_cfg["exploration"].clone()).unwrap_or_default(),
        sort_mode: SortMode::Balanced,
        ranking_mode: RankingMode::Recommendation,
        stage: RankingStage::Full,
        personalization_enabled: fss_cfg["personalizationEnabled"].as_bool().unwrap_or(true),
        decay_alpha: fss_cfg["decayAlpha"].as_f64().unwrap_or(0.35),
        decay_tau_days: fss_cfg["decayTauDays"].as_f64().unwrap_or(30.0),
        exact_title_query: false,
        max_top_popular_ratio: 0.30,
        mmr_lambda: 0.74,
    };

    let weights = &mut ranking_cfg.recommendation_weights;
    weights.cover_visual_style = visual_weight(
        weights.cover_visual_style, known, rankables.len(), p_blend,
    );
    let mut ranked_new = rank_works(rankables, now(), &ranking_cfg);
    for item in &mut ranked_new {
        if let Some(ch) = channel_by_work.get(&item.cluster.work_id) {
            if !matches!(item.score.pool.as_str(), "recent" | "long_tail") {
                item.score.pool = ch.clone();
            }
        }
    }

    // Inspect ranked candidates in bounded chunks until the publication target is met.
    if visual_active {
        q_state.pending_hit_buffer.retain(visual_hit);
        ranked_new.retain(visual_hit);
    }
    q_state.pending_hit_buffer.retain(|item| {
        let cl = &item.cluster;
        !existing_work_ids.contains(&cl.work_id)
            && enabled_providers.contains(&cl.representative.provider_id)
            && !evaluate_tag_fit(&app.utd, &profile, &signals, cl, 0.72, &[]).blocked
            && !evaluate_author_preference(&app.utd, &profile, &signals, cl).blocked
            && locked_lang.as_ref().is_none_or(|lang| {
                let caps = app.providers.capabilities(&cl.representative.provider_id);
                cluster_matches_locked_language_with_caps(cl, lang, caps.as_ref())
            })
    });
    let mut seen_ids = existing_work_ids.clone();
    let mut pending = ranked_new.into_iter();
    let mut ranked_new = Vec::new();
    let target = if visual_active {
        rec_settings.tuning.embedding_hit_target
    } else {
        rec_settings.tuning.batch_size
    };
    let mut preview = super::admission::Budget::default();
    q_state.pending_hit_buffer.retain(|item| {
        seen_ids.insert(item.cluster.work_id.clone()) && preview.preview(item, &fss_cfg["admission"])
    });
    let mut hits = q_state.pending_hit_buffer.len();
    while hits < target {
        let mut batch: Vec<_> = pending
            .by_ref()
            .take((target - hits).clamp(3, 24))
            .collect();
        if batch.is_empty() {
            break;
        }
        super::admission::inspect(app, &mut batch, &fss_cfg["admission"]).await;
        for item in batch {
            if existing_work_ids.contains(&item.cluster.work_id) {
                ranked_new.push(item);
            } else if seen_ids.insert(item.cluster.work_id.clone())
                && preview.preview(&item, &fss_cfg["admission"])
            {
                hits += 1;
                ranked_new.push(item);
            }
        }
    }
    let new_unique_hits = ranked_new
        .iter()
        .filter(|w| !existing_work_ids.contains(&w.cluster.work_id))
        .count();

    // If language lock is active, purge any previously queued/buffered works in other languages.
    let mut existing_queue = existing_queue;
    if let Some(ref locked) = locked_lang {
        existing_queue.retain(|w| {
            let caps = app.providers.capabilities(&w.cluster.representative.provider_id);
            cluster_matches_locked_language_with_caps(&w.cluster, locked, caps.as_ref())
        });
        q_state.pending_hit_buffer.retain(|w| {
            let caps = app.providers.capabilities(&w.cluster.representative.provider_id);
            cluster_matches_locked_language_with_caps(&w.cluster, locked, caps.as_ref())
        });
    }

    // Section 8.1 & 8.2: Cumulative Hit Buffer + 20-Item Prepend Pop Queue (never overwrites!)
    // Only general recommendations can publish a partial first batch.
    let force_partial = !visual_active && existing_queue.is_empty();
    let mut outcome = accumulate_and_publish_hits(
        existing_queue,
        std::mem::take(&mut q_state.pending_hit_buffer),
        ranked_new,
        target,
        rec_settings.tuning.batch_size,
        rec_settings.tuning.queue_limit,
        force_partial,
    );

    // MMR may move a monochrome cover ahead of its permitted position.
    // Select the first admissible item without disturbing the remaining order.
    let mut budget = super::admission::Budget::default();
    let count = outcome.published_count.min(outcome.queue.len());
    for i in 0..count {
        let Some(offset) = outcome.queue[i..count].iter()
            .position(|w| budget.allows(w, &fss_cfg["admission"])) else { break };
        outcome.queue[i..=i + offset].rotate_right(1);
        budget.preview(&outcome.queue[i], &fss_cfg["admission"]);
    }
    super::admission::screen_queue(app, &mut outcome.queue).await;
    q_state.pending_hit_buffer = outcome.remaining_buffer;
    q_state.last_round_requests = requests_made;
    q_state.last_round_hit_rate = if total_recalled > 0 {
        (new_unique_hits as f64) / (total_recalled as f64)
    } else {
        0.0
    };
    q_state.last_round_dup_rate = if total_recalled > 0 {
        (total_dups as f64) / (total_recalled as f64)
    } else {
        0.0
    };
    if outcome.published_count > 0 {
        q_state.total_batches_published += 1;
        q_state.total_popped += outcome.popped_count as u64;
        if dyn_profile.mode == RecommendationMode::Personalized {
            app.user_profiles.note_personalized_batch_published(user_scope);
        }
    }
    let _ = app.recommendations.save_queue_state(user_scope, q_state);

    let mut channel_counts: HashMap<String, usize> = HashMap::new();
    let mut provider_counts: HashMap<String, usize> = HashMap::new();
    for item in &outcome.queue {
        *channel_counts.entry(item.score.pool.clone()).or_insert(0) += 1;
        *provider_counts
            .entry(item.cluster.representative.provider_id.clone())
            .or_insert(0) += 1;
    }

    Ok(RecommendationSnapshot {
        version: 2,
        user_scope: user_scope.to_owned(),
        generated_at: now(),
        is_cold_start,
        items: outcome.queue,
        channel_counts,
        provider_counts,
        duration_ms: t0.elapsed().as_millis() as u64,
    })
}

fn compute_dynamic_tag_affinity(
    prof: &DynamicUserProfile,
    cl: &crate::gallery_index::UgiWorkCluster,
) -> Option<f64> {
    if prof.tag_weights.is_empty() {
        return None;
    }
    let tags: Vec<String> = cl
        .representative
        .extra
        .get("tags")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(|s| s.trim().to_ascii_lowercase()))
        .collect();
    if tags.is_empty() {
        return None;
    }
    let mut sum = 0.0;
    let mut hits = 0usize;
    for t in &tags {
        if let Some(wt) = prof.tag_weights.get(t) {
            sum += wt.weight;
            hits += 1;
        }
    }
    if hits == 0 {
        return None;
    }
    let avg = sum / (hits as f64);
    Some((0.5 + (avg / 8.0).tanh() * 0.5).clamp(0.0, 1.0))
}

fn compute_dynamic_author_affinity(
    prof: &DynamicUserProfile,
    cl: &crate::gallery_index::UgiWorkCluster,
) -> Option<f64> {
    if prof.author_weights.is_empty() || cl.authors.is_empty() {
        return None;
    }
    let mut best: Option<f64> = None;
    for a in &cl.authors {
        let low = a.trim().to_ascii_lowercase();
        if let Some(wt) = prof.author_weights.get(&low) {
            let s = (0.5 + (wt.weight / 8.0).tanh() * 0.5).clamp(0.0, 1.0);
            best = Some(best.map_or(s, |p| p.max(s)));
        }
    }
    best
}

/// First-startup initial profile bootstrap from EH Web's own reading history (NEVER third-party
/// imports!). If the user has no dynamic profile yet AND has existing local reading history,
/// extracts tags/authors/language/pages + cached cover embeddings (when visual model is ready)
/// to seed the initial profile. If no history exists, skips cleanly.
pub async fn bootstrap_initial_profile_from_history(
    app: &App,
    user: Option<&str>,
    user_scope: &str,
) -> usize {
    let existing = app.user_profiles.get(user_scope);
    if existing.valid_sample_count > 0 || !existing.representative_samples.is_empty() {
        return 0;
    }

    let hist_val = match user {
        Some(id) => crate::users::read_record(app, id, "history", json!({"entries":[]}))
            .unwrap_or_else(|_| json!({"entries":[]})),
        None => app.history.lock().unwrap().clone(),
    };
    let entries = hist_val["entries"].as_array().cloned().unwrap_or_default();
    if entries.is_empty() {
        return 0;
    }

    let cfg = app.config();
    let rec_settings = saved_recommendation_settings(&cfg);
    let tuning = rec_settings.tuning;
    let visual_ready = rec_settings.visual_enabled && app.visual.is_ready();
    let mut seen_works = HashSet::new();
    let mut bootstrapped = 0usize;

    for e in entries.into_iter().take(120) {
        let site = e["site"].as_str().unwrap_or("eh").trim();
        let gid = e["gid"].as_str().unwrap_or("").trim();
        let title = e["title"].as_str().unwrap_or("").trim();
        if gid.is_empty() || title.is_empty() {
            continue;
        }
        let page = e["page"].as_u64().unwrap_or(0) as u32;
        let total = e["total"].as_u64().unwrap_or(0) as u32;
        if page == 0 {
            continue;
        }
        let work_id = app
            .ugi
            .lookup_work_id(site, gid)
            .unwrap_or_else(|| format!("{site}:{gid}"));
        if !seen_works.insert(work_id.clone()) {
            continue;
        }

        let mut parsed = crate::gallery_index::title_parser::parse_title(title);
        crate::gallery_index::title_parser::enrich_with_utd(&mut parsed, &app.utd);
        let authors = parsed.artists.clone();
        let language = parsed.language.clone();
        let tags: Vec<String> = e["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
            .collect();

        // Reuse ALREADY-cached FP16 visual embedding during startup bootstrap (NEVER run real-time inference!)
        let thumb_url = e["thumb"].as_str().unwrap_or("").trim();
        let mut embedding: Option<Vec<f32>> = None;
        if visual_ready && !thumb_url.is_empty() {
            let cid = crate::gallery_index::cover_url_key(thumb_url);
            if let Some(cached) = app.cache_mgr.get_visual_embedding(
                &cid,
                DINOV2_MODEL_VERSION,
                DINOV2_PREPROCESS_VERSION,
                true,
            ) {
                embedding = Some(cached.vector);
            }
        }

        let capped_pages = if total > 0 { page.min(total) } else { page };
        let viewed_pages: Vec<u32> = (1..=capped_pages).collect();
        let ev = crate::search::ReadingProgressEvent {
            event_id: Some(format!("boot_hist:{work_id}")),
            work_id,
            total_pages: total,
            viewed_pages,
            active_exit: false,
            tags,
            authors,
            language,
            embedding,
        };
        if app
            .user_profiles
            .record_reading_progress(user_scope, ev, &tuning)
            .is_ok()
        {
            bootstrapped += 1;
        }
    }

    bootstrapped
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryProfileRebuildReport {
    pub history_scanned: usize,
    pub covers_resolved: usize,
    pub embeddings_reused: usize,
    pub embeddings_computed: usize,
    pub covers_failed: usize,
    pub samples_built: usize,
}

/// Immediately traces THIS user's reading history from OLDEST to NEWEST (`time ASC`), resolves
/// every cover (from history -> UGI -> provider preview/gallery -> cover cache -> upstream fetch),
/// extracts real 384-d DINOv2 embeddings, and atomically REPLACES this user's old historical profile!
pub async fn rebuild_profile_from_history(
    app: &App,
    user: Option<&str>,
    user_scope: &str,
    allowed_sites: &[String],
) -> Result<HistoryProfileRebuildReport> {
    if !app.visual.is_ready() {
        return Err(error(
            400,
            "请先在「视觉模型与向量」中下载 DINOv2 视觉模型后再生成历史画像",
        ));
    }

    let hist_val = match user {
        Some(id) => crate::users::read_record(app, id, "history", json!({"entries":[]}))?,
        None => app.history.lock().unwrap().clone(),
    };
    let mut raw_entries = hist_val["entries"].as_array().cloned().unwrap_or_default();
    if user.is_some() {
        raw_entries.retain(|e| {
            let s = e["site"].as_str().unwrap_or("");
            allowed_sites.iter().any(|a| a == s)
        });
    }
    if raw_entries.is_empty() {
        return Err(error(400, "当前账号暂无阅读历史记录，无法生成历史画像"));
    }

    // Replay newest-first history from the tail, preserving reverse order for ties.
    raw_entries.reverse();
    raw_entries.sort_by_key(|e| e["time"].as_u64().unwrap_or(0));
    let mut records = Vec::new();
    for e in raw_entries {
        let site = e["site"].as_str().unwrap_or("eh").trim();
        let gid = e["gid"].as_str().unwrap_or("").trim();
        if gid.is_empty() {
            continue;
        }
        let wid = e["workId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| app.ugi.lookup_work_id(site, gid))
            .unwrap_or_else(|| format!("{site}:{gid}"));
        records.push((wid, e));
    }
    if records.is_empty() {
        return Err(error(400, "未找到有效的历史阅读记录，无法生成历史画像"));
    }

    let cfg = app.config();
    let rec_settings = saved_recommendation_settings(&cfg);
    let tuning = rec_settings.tuning;
    let max_bytes = crate::cache::saved_max_mb(&cfg).saturating_mul(1024 * 1024);

    let mut report = HistoryProfileRebuildReport {
        history_scanned: records.len(),
        covers_resolved: 0,
        embeddings_reused: 0,
        embeddings_computed: 0,
        covers_failed: 0,
        samples_built: 0,
    };

    let mut seeds: Vec<crate::search::user_profile::HistoricalProfileSeedItem> =
        Vec::with_capacity(records.len());

    for (work_id, e) in records {
        let site = e["site"].as_str().unwrap_or("eh").trim().to_owned();
        let gid = e["gid"].as_str().unwrap_or("").trim().to_owned();
        let token = e["token"].as_str().unwrap_or("").trim().to_owned();
        let mut title = e["title"].as_str().unwrap_or("").trim().to_owned();
        let page_opt = e["page"].as_u64().and_then(|v| (v > 0).then_some(v as u32));
        let mut total_opt = e["total"]
            .as_u64()
            .or_else(|| e["pages"].as_u64())
            .and_then(|v| (v > 0).then_some(v as u32));
        let ts = e["time"].as_u64().unwrap_or(0);

        let mut tags = crate::search::tag_normalize::parse_provider_tags_value(&e["tags"]);
        let mut authors: Vec<String> = e["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
            .collect();
        let mut language = e["language"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let mut category = e["category"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        // Step 1: Independently resolve missing cover, tags, authors, language, category & total pages
        // (FIXED: never skips Provider preview/detail just because thumb_url already exists!)
        let mut thumb_url = e["thumb"].as_str().unwrap_or("").trim().to_owned();
        if let Some(work_val) = app.ugi.get_work(&work_id) {
            if title.is_empty()
                && let Some(t) = work_val["canonicalTitle"].as_str().map(str::trim).filter(|s| !s.is_empty())
            {
                title = t.to_owned();
            }
            if total_opt.is_none()
                && let Some(p) = work_val["galleries"]
                    .as_array()
                    .and_then(|arr| arr.iter().find_map(|g| g["pages"].as_u64().filter(|&n| n > 0)))
            {
                total_opt = Some(p as u32);
            }
        }
        let needs_meta = |tu: &str, tg: &[String], cat: &Option<String>, tot: &Option<u32>| {
            tu.is_empty() || tg.is_empty() || cat.is_none() || tot.is_none()
        };
        if needs_meta(&thumb_url, &tags, &category, &total_opt) && app.providers.contains(&site) {
            let empty_q = crate::Query::new();
            if let Ok(card) = app.providers.preview(app, &site, &gid, &empty_q).await {
                if thumb_url.is_empty()
                    && let Some(t) = card.thumb.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    thumb_url = t.to_owned();
                }
                if title.is_empty() && !card.title.trim().is_empty() {
                    title = card.title.clone();
                }
                if category.is_none() && card.category.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                    category = card.category.clone();
                }
                if language.is_none() && card.language.as_deref().is_some_and(|l| !l.trim().is_empty()) {
                    language = card.language.clone();
                }
                if total_opt.is_none() && let Some(p) = card.pages.filter(|&n| n > 0) {
                    total_opt = Some(p as u32);
                }
                if tags.is_empty() {
                    tags = crate::search::preferences::extract_summary_tags(&card);
                }
            }
            if needs_meta(&thumb_url, &tags, &category, &total_opt)
                && (!token.is_empty() || !app.providers.token_bound_to_gid(&site))
                && let Ok(gdata) = crate::gallery_data(app, &site, &gid, &token, 0).await
            {
                if thumb_url.is_empty()
                    && let Some(t) = gdata["cover"]
                        .as_str()
                        .or_else(|| gdata["thumb"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    thumb_url = t.to_owned();
                }
                if category.is_none()
                    && let Some(c) = gdata["category"].as_str().map(str::trim).filter(|s| !s.is_empty())
                {
                    category = Some(c.to_owned());
                }
                if total_opt.is_none()
                    && let Some(p) = gdata["pages"].as_u64().filter(|&n| n > 0)
                {
                    total_opt = Some(p as u32);
                }
                if tags.is_empty() {
                    tags = crate::search::tag_normalize::parse_provider_tags_value(&gdata["tags"]);
                }
            }
        }

        // Step 2: Resolve or compute real 384-d DINOv2 cover embedding (FP16 cached!)
        let mut embedding: Option<Vec<f32>> = None;
        if !thumb_url.is_empty() {
            report.covers_resolved += 1;
            let cid = crate::gallery_index::cover_url_key(&thumb_url);
            if let Some(cached) = app.cache_mgr.get_visual_embedding(
                &cid,
                DINOV2_MODEL_VERSION,
                DINOV2_PREPROCESS_VERSION,
                false,
            ) {
                embedding = Some(cached.vector);
                report.embeddings_reused += 1;
            } else {
                match crate::providers::eh::client::fetch_cover_bytes(app, &thumb_url).await {
                    Ok((bytes, _)) => match app.visual.embed_bytes(bytes).await {
                        Ok(vec) => {
                            let ext = crate::cache::external_used_bytes(app);
                            let _ = app.cache_mgr.put_visual_embedding(
                                &cid,
                                DINOV2_MODEL_VERSION,
                                DINOV2_PREPROCESS_VERSION,
                                vec.clone(),
                                ext,
                                max_bytes,
                            );
                            embedding = Some(vec);
                            report.embeddings_computed += 1;
                        }
                        Err(_) => {
                            report.covers_failed += 1;
                        }
                    },
                    Err(_) => {
                        report.covers_failed += 1;
                    }
                }
            }
        } else {
            report.covers_failed += 1;
        }

        let mut parsed = crate::gallery_index::title_parser::parse_title(&title);
        crate::gallery_index::title_parser::enrich_with_utd(&mut parsed, &app.utd);
        if authors.is_empty() {
            authors = parsed.artists;
        }
        if language.is_none() {
            language = parsed.language;
        }
        let std_tags = crate::search::user_profile::standardize_tags_with_utd(&app.utd, &site, &tags);

        seeds.push(crate::search::user_profile::HistoricalProfileSeedItem {
            event_id: crate::search::history_import::stable_history_event_id(&site, &gid, ts),
            work_id,
            title,
            provider_id: site,
            gallery_id: gid,
            category,
            cover_url: (!thumb_url.is_empty()).then_some(thumb_url),
            pages_viewed: page_opt,
            total_pages: total_opt,
            timestamp_ms: ts,
            tags: std_tags.native_tags,
            utd_concept_ids: std_tags.utd_concept_ids,
            weighting_tags: std_tags.weighting_tags,
            authors,
            language,
            embedding,
            allow_enrich_if_processed: false,
        });
    }

    if report.embeddings_reused + report.embeddings_computed == 0 {
        return Err(error(400, "未能获取任何历史封面向量，已保留原画像"));
    }
    report.samples_built = seeds.len();
    let _ = app
        .user_profiles
        .replace_from_chronological_history(user_scope, seeds, &tuning)?;
    Ok(report)
}

/// Runs the scheduled (or manually triggered) batch visual preference computation across all
/// eligible user profiles: extracts missing DINOv2 embeddings from cached/recent covers,
/// recalibrates visual centers & PCA projection basis, and unloads ONNX memory afterward.
pub async fn run_daily_visual_preference_computation(
    app: &App,
    priority: TaskPriority,
) -> Result<VisualScheduleStatus> {
    use std::sync::atomic::Ordering;
    let cfg = app.config();
    let settings = saved_recommendation_settings(&cfg);
    if !settings.visual_enabled || !app.visual.is_ready() {
        return Ok(app.recommendations.visual_status(&settings));
    }
    if app
        .recommendations
        .visual_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Ok(app.recommendations.visual_status(&settings));
    }
    let t0 = Instant::now();
    {
        let mut st = app.recommendations.visual_status.lock().unwrap();
        st.state = "running".into();
        st.last_error = None;
    }

    let _bg_permit = if priority >= TaskPriority::BackgroundRecommendation {
        if !app.priority.wait_if_preempted(priority, None).await {
            app.recommendations
                .visual_running
                .store(false, Ordering::Release);
            let mut st = app.recommendations.visual_status.lock().unwrap();
            st.state = "idle".into();
            drop(st);
            return Ok(app.recommendations.visual_status(&settings));
        }
        app.priority.acquire_background_slot().await
    } else {
        None
    };

    let max_bytes = crate::cache::saved_max_mb(&cfg).saturating_mul(1024 * 1024);
    let mut scopes: Vec<(Option<String>, String)> = vec![(None, "admin".into())];
    if let Some(users_obj) = cfg["users"].as_object() {
        for (uid, _) in users_obj {
            if crate::users::can_use_dynamic_profile(&cfg, uid) {
                scopes.push((Some(uid.clone()), uid.clone()));
            }
        }
    }

    let _ = fs::create_dir_all(&app.recommendations.cache_dir);
    let progress_path = app.recommendations.cache_dir.join("visual_history_progress.json");
    let mut progress: HashMap<String, HashMap<String, u64>> = fs::read(&progress_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mut processed_users = 0usize;
    let mut total_computed = 0usize;
    let mut last_err: Option<String> = None;

    for (user_opt, scope) in scopes {
        if priority >= TaskPriority::BackgroundRecommendation {
            let _ = app.priority.wait_if_preempted(priority, None).await;
        }
        let hist_val = match user_opt.as_deref() {
            Some(id) => match crate::users::read_record(app, id, "history", json!({"entries":[]})) {
                Ok(history) => history,
                Err(err) => {
                    last_err = Some(err.1);
                    continue;
                }
            },
            None => app.history.lock().unwrap().clone(),
        };
        let completed = progress.entry(scope.clone()).or_default();
        let mut history = HashMap::new();
        let mut seen = HashSet::new();
        for e in hist_val["entries"].as_array().into_iter().flatten() {
            let time = e["time"].as_u64().unwrap_or(0);
            let site = e["site"].as_str().unwrap_or("eh").trim();
            let Some(gid) = e["gid"].as_str().map(str::trim).filter(|id| !id.is_empty())
                .map(str::to_owned).or_else(|| e["gid"].as_u64().map(|id| id.to_string())) else {
                continue;
            };
            let key = format!("{site}:{gid}");
            seen.insert(key.clone());
            if completed.get(&key).is_some_and(|previous| *previous >= time) {
                continue;
            }
            let thumb = e["thumb"].as_str().unwrap_or("").trim();
            let wid = e["workId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| app.ugi.lookup_work_id(site, &gid))
                .unwrap_or_else(|| key.clone());
            history.entry(wid).or_insert((time, thumb, key));
        }
        completed.retain(|key, _| seen.contains(key));
        if history.is_empty() {
            continue;
        }
        let prof = app.user_profiles.get(&scope);
        let mut patches: HashMap<String, Vec<f32>> = HashMap::new();
        let mut per_user_computed = 0usize;
        for sample in prof.representative_samples.iter().rev() {
            let Some((time, thumb, key)) = history.get(&sample.work_id) else {
                continue;
            };
            if sample.embedding.is_some() {
                completed.insert(key.clone(), *time);
                continue;
            }
            let Some(thumb_url) = sample
                .cover_url
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| (!thumb.is_empty()).then_some(*thumb))
            else {
                continue;
            };
            if priority >= TaskPriority::BackgroundRecommendation {
                let _ = app.priority.wait_if_preempted(priority, None).await;
            }
            let cid = crate::gallery_index::cover_url_key(thumb_url);
            if let Some(cached) = app.cache_mgr.get_visual_embedding(
                &cid,
                DINOV2_MODEL_VERSION,
                DINOV2_PREPROCESS_VERSION,
                true,
            ) {
                patches.insert(sample.work_id.clone(), cached.vector);
                continue;
            }
            // Limit new CPU inferences per user per daily run to keep batch bounded
            if per_user_computed >= 60 {
                continue;
            }
            let app_c = app.clone();
            let t_owned = thumb_url.to_owned();
            let bytes_opt = tokio::task::spawn_blocking(move || {
                crate::cache::read_cover_with_mode(&app_c, &t_owned, true)
            })
            .await
            .ok()
            .flatten()
            .map(|(b, _)| b);
            let bytes = match bytes_opt {
                Some(b) => Some(b),
                None => crate::providers::eh::client::fetch_cover_bytes(app, thumb_url)
                    .await
                    .ok()
                    .map(|(b, _)| b),
            };
            if let Some(cover_bytes) = bytes {
                match app.visual.embed_bytes(cover_bytes).await {
                    Ok(vec) => {
                        let ext = crate::cache::external_used_bytes(app);
                        let _ = app.cache_mgr.put_visual_embedding(
                            &cid,
                            DINOV2_MODEL_VERSION,
                            DINOV2_PREPROCESS_VERSION,
                            vec.clone(),
                            ext,
                            max_bytes,
                        );
                        patches.insert(sample.work_id.clone(), vec);
                        per_user_computed += 1;
                        total_computed += 1;
                    }
                    Err(e) => {
                        last_err = Some(e.1);
                    }
                }
            }
        }

        if patches.is_empty() {
            continue;
        }
        if let Err(err) = app.user_profiles.attach_embeddings_and_rebuild(
            &scope,
            &patches,
            &settings.tuning,
        ) {
            last_err = Some(err.1);
            continue;
        }
        for work in patches.keys() {
            let (time, _, key) = &history[work];
            completed.insert(key.clone(), *time);
        }
        // Pre-warm visualization cache for default UI language so UI opens instantaneously
        let ui_lang = crate::saved_language(&cfg);
        let eh_dict = crate::tags::current(app);
        let _ = app.user_profiles.visualization_with_dict(
            &scope,
            &app.utd,
            eh_dict.as_deref(),
            &app.ugi,
            ui_lang,
            false,
        );
        processed_users += 1;
    }

    if let Err(err) = crate::save(&progress_path, &progress) {
        last_err = Some(err.1);
    }
    // Release ONNX Runtime session RAM once the daily batch finishes!
    let _ = app.visual.unload();

    let elapsed = t0.elapsed().as_millis() as u64;
    let done_ts = now();
    app.recommendations
        .visual_running
        .store(false, Ordering::Release);
    {
        let mut st = app.recommendations.visual_status.lock().unwrap();
        st.state = if last_err.is_some() && total_computed == 0 && processed_users == 0 {
            "failed".into()
        } else {
            "idle".into()
        };
        st.last_computed_at = Some(done_ts);
        st.last_duration_ms = Some(elapsed);
        st.last_processed_users = processed_users;
        st.last_embeddings_computed = total_computed;
        st.last_error = last_err;
        app.recommendations.save_visual_status_locked(&st);
    }
    Ok(app.recommendations.visual_status(&settings))
}

/// Spawns the non-blocking startup & daily scheduled background recommendation daemon (Section 29).
///
/// - Never blocks server startup, desktop window init, or login.
/// - Skips startup refresh if the existing snapshot is fresh (`< min_startup_interval_secs`).
/// - Checks every 30s for daily schedule times; coalesces multiple missed slots after sleep/offline
///   into exactly ONE catch-up refresh.
/// - Also runs the daily fixed-time visual preference calculation (never real-time during browsing!).
pub fn spawn_recommendation_daemon(app: App) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Brief yield so HTTP server & desktop window finish initializing first
        tokio::time::sleep(Duration::from_secs(2)).await;

        // 0. First-startup initial profile bootstrap from existing EH Web history (skips if none)
        let _ = bootstrap_initial_profile_from_history(&app, None, "admin").await;

        // 1. Startup async refresh check for admin scope (does not block anything)
        {
            let cfg = app.config();
            let settings = saved_recommendation_settings(&cfg);
            if settings.refresh_on_startup {
                let last_ok = app
                    .recommendations
                    .get_snapshot("admin")
                    .map(|s| s.generated_at);
                let min_gap_ms = settings.min_startup_interval_secs.saturating_mul(1000);
                let is_stale = last_ok
                    .map(|ts| now().saturating_sub(ts) >= min_gap_ms)
                    .unwrap_or(true);
                if is_stale {
                    let allowed = app.providers.ids();
                    let _ = refresh_recommendations(
                        &app,
                        None,
                        &allowed,
                        TaskPriority::BackgroundRecommendation,
                    )
                    .await;
                }
            }
        }

        // 2. Daily scheduled refresh + daily fixed-time visual preference loop
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let cfg = app.config();
            let settings = saved_recommendation_settings(&cfg);
            let now_ms = now();

            // 2a. Daily fixed-time visual preference calculation (non-realtime!)
            if settings.visual_enabled && settings.visual_schedule_enabled && app.visual.is_ready() {
                let last_vis = app
                    .recommendations
                    .visual_status(&settings)
                    .last_computed_at
                    .or(Some(app.started_at));
                let due_vis = count_due_schedule_slots(
                    now_ms,
                    last_vis,
                    &settings.visual_schedule_times,
                );
                if due_vis > 0 {
                    let _ = run_daily_visual_preference_computation(
                        &app,
                        TaskPriority::BackgroundRecommendation,
                    )
                    .await;
                }
            }

            // 2b. Daily recommendation queue refresh
            if !settings.schedule_enabled || settings.schedule_times.is_empty() {
                continue;
            }
            let last_ok = app
                .recommendations
                .get_snapshot("admin")
                .map(|s| s.generated_at);
            let due_slots = count_due_schedule_slots(now_ms, last_ok, &settings.schedule_times);
            if due_slots > 0 {
                if due_slots > 1 {
                    // Coalesce multiple missed slots (e.g. after PC sleep/hibernate) into ONE run!
                    app.recommendations
                        .record_missed_coalesced("admin", due_slots - 1);
                }
                let allowed = app.providers.ids();
                let _ = refresh_recommendations(
                    &app,
                    None,
                    &allowed,
                    TaskPriority::BackgroundRecommendation,
                )
                .await;
            }
        }
    })
}

pub fn settings_response(app: &App, user_scope: &str) -> Value {
    let cfg = app.config();
    let settings = saved_recommendation_settings(&cfg);
    let status = app.recommendations.status(user_scope, &settings);
    let visual_status = app.recommendations.visual_status(&settings);
    json!({
        "settings": settings,
        "status": status,
        "visualStatus": visual_status,
        "snapshotBytes": app.recommendations.disk_bytes(),
    })
}

fn collect_read_keys(app: &App, user: Option<&str>) -> HashSet<(String, String)> {
    let mut set = HashSet::new();
    let val = match user {
        Some(id) => crate::users::read_record(app, id, "history", json!({"entries":[]}))
            .unwrap_or_else(|_| json!({"entries":[]})),
        None => app.history.lock().unwrap().clone(),
    };
    for e in val["entries"].as_array().into_iter().flatten() {
        if let (Some(site), Some(gid)) = (e["site"].as_str(), e["gid"].as_str()) {
            set.insert((site.to_owned(), gid.to_owned()));
        }
    }
    set
}

fn collect_download_keys(app: &App) -> HashSet<String> {
    let mut set = HashSet::new();
    let jobs = app.jobs.lock().unwrap();
    for j in jobs.iter() {
        if let Some(t) = j["title"].as_str() {
            let k = crate::downloads::match_key(t);
            if !k.is_empty() {
                set.insert(k);
            }
        }
    }
    set
}

#[cfg(test)]
mod visual_schedule_tests {
    use super::*;

    #[test]
    fn visual_schedule_settings_default_and_normalize() {
        let def = saved_recommendation_settings(&json!({}));
        assert!(def.visual_schedule_enabled);
        assert_eq!(def.visual_schedule_time, "03:00");

        let custom = saved_recommendation_settings(&json!({
            "recommendation": {
                "visualEnabled": true,
                "visualScheduleEnabled": true,
                "visualScheduleTime": "4:5"
            }
        }));
        assert!(custom.visual_enabled);
        assert!(custom.visual_schedule_enabled);
        assert_eq!(custom.visual_schedule_time, "04:05");
        assert_eq!(custom.visual_schedule_times, ["04:05"]);
        let multi = saved_recommendation_settings(&json!({
            "recommendation": {"visualScheduleTimes": ["19:00", "4:5", "04:05"]}
        }));
        assert_eq!(multi.visual_schedule_times, ["04:05", "19:00"]);

        let invalid = saved_recommendation_settings(&json!({
            "recommendation": {
                "visualScheduleEnabled": false,
                "visualScheduleTime": "29:99"
            }
        }));
        assert!(!invalid.visual_schedule_enabled);
        assert_eq!(invalid.visual_schedule_time, "03:00");
    }
}


#[cfg(test)]
mod recommendation_weight_tests {
    use super::*;

    #[test]
    fn coverage_and_profile_ramp_scale_visual_weight_once() {
        assert_eq!(visual_weight(0.15, 0, 0, 1.0), 0.0);
        assert_eq!(visual_weight(0.15, 10, 20, 0.5), 0.0375);
        assert_eq!(visual_weight(0.15, 20, 20, 1.0), 0.15);
    }
}
