//! User Preference Engine & Optional Cover Visual Style Interface (Section 30).
//!
//! Responsibilities:
//! - Per-user isolated durable preference storage (`preferences_<scope>.json`).
//!   Stored as durable user data — NEVER deleted when clearing temporary caches!
//! - Evaluates:
//!   1. Tag & tag-combo fit (core vs auxiliary prominence, combo affinity, hard block rules).
//!   2. Author preference unified via UTD Concept ID and deduplicated via UGI Work ID.
//!   3. Language & reading-cost fit (peaked inside user's ideal page range, decays outside —
//!      never assumes "fewer pages is better").
//!   4. Optional local Cover Visual Style interface (`VisualStyleAnalyzer` trait + neutral
//!      degraded fallback when disabled; never fabricates similarity scores, never calls
//!      cloud APIs, and counts local feature cache inside the 768 MB global cache budget).

use crate::gallery_index::UgiWorkCluster;
use crate::search::planner::ResolvedTag;
use crate::utd::UtdService;
use crate::{App, Result, error, now};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPreferenceProfile {
    #[serde(default)]
    pub preferred_tags: Vec<String>,
    #[serde(default)]
    pub blocked_tags: Vec<String>,
    #[serde(default)]
    pub tag_combos: Vec<Vec<String>>,
    #[serde(default)]
    pub liked_authors: Vec<String>,
    #[serde(default)]
    pub subscribed_authors: Vec<String>,
    #[serde(default)]
    pub disliked_authors: Vec<String>,
    #[serde(default = "default_preferred_languages")]
    pub preferred_languages: Vec<String>,
    #[serde(default = "default_acceptable_languages")]
    pub acceptable_languages: Vec<String>,
    /// Hard language lock for recommendations: when true, ONLY works matching `locked_language`
    /// (`"chinese" | "english" | "japanese"`) are recommended.
    #[serde(default)]
    pub language_lock_enabled: bool,
    #[serde(default = "default_locked_language")]
    pub locked_language: String,
    #[serde(default = "default_ideal_page_min")]
    pub ideal_page_min: u32,
    #[serde(default = "default_ideal_page_max")]
    pub ideal_page_max: u32,
    /// `"any" | "translated" | "original"`
    #[serde(default = "default_any")]
    pub translation_preference: String,
    /// `"any" | "single" | "collection" | "serial"`
    #[serde(default = "default_any")]
    pub format_preference: String,
    #[serde(default)]
    pub included_categories: Vec<String>,
    #[serde(default = "default_excluded_categories")]
    pub excluded_categories: Vec<String>,
    #[serde(default)]
    pub onboarding_completed: bool,
    /// Visual style embedding model is opt-in and disabled by default.
    #[serde(default)]
    pub visual_style_enabled: bool,
    #[serde(default)]
    pub updated_at: u64,
}

fn default_preferred_languages() -> Vec<String> {
    vec!["chinese".into()]
}
fn default_acceptable_languages() -> Vec<String> {
    vec!["japanese".into(), "english".into()]
}
fn default_locked_language() -> String {
    "chinese".into()
}
fn default_ideal_page_min() -> u32 {
    16
}
fn default_ideal_page_max() -> u32 {
    80
}
fn default_any() -> String {
    "any".into()
}
fn default_excluded_categories() -> Vec<String> {
    vec!["cosplay".into(), "misc".into(), "image_set".into()]
}

impl Default for UserPreferenceProfile {
    fn default() -> Self {
        Self {
            preferred_tags: Vec::new(),
            blocked_tags: Vec::new(),
            tag_combos: Vec::new(),
            liked_authors: Vec::new(),
            subscribed_authors: Vec::new(),
            disliked_authors: Vec::new(),
            preferred_languages: default_preferred_languages(),
            acceptable_languages: default_acceptable_languages(),
            language_lock_enabled: false,
            locked_language: default_locked_language(),
            ideal_page_min: default_ideal_page_min(),
            ideal_page_max: default_ideal_page_max(),
            translation_preference: default_any(),
            format_preference: default_any(),
            included_categories: Vec::new(),
            excluded_categories: default_excluded_categories(),
            onboarding_completed: false,
            visual_style_enabled: false,
            updated_at: 0,
        }
    }
}

impl UserPreferenceProfile {
    pub fn has_explicit_preferences(&self) -> bool {
        !self.preferred_tags.is_empty()
            || !self.liked_authors.is_empty()
            || !self.subscribed_authors.is_empty()
            || !self.tag_combos.is_empty()
    }

    pub fn active_locked_language(&self) -> Option<&str> {
        self.language_lock_enabled
            .then_some(self.locked_language.as_str())
    }

    pub fn normalize(&mut self) {
        let clean_vec = |v: &mut Vec<String>| {
            let mut seen = HashSet::new();
            v.retain_mut(|s| {
                *s = s.trim().to_ascii_lowercase();
                !s.is_empty() && seen.insert(s.clone())
            });
        };
        clean_vec(&mut self.preferred_tags);
        clean_vec(&mut self.blocked_tags);
        clean_vec(&mut self.liked_authors);
        clean_vec(&mut self.subscribed_authors);
        clean_vec(&mut self.disliked_authors);
        clean_vec(&mut self.preferred_languages);
        clean_vec(&mut self.acceptable_languages);
        self.locked_language = match self.locked_language.trim().to_ascii_lowercase().as_str() {
            "chinese" | "zh" | "zh-cn" | "zh-tw" | "cn" => "chinese".into(),
            "english" | "en" | "us" | "gb" => "english".into(),
            "japanese" | "ja" | "jp" => "japanese".into(),
            _ => default_locked_language(),
        };
        clean_vec(&mut self.included_categories);
        clean_vec(&mut self.excluded_categories);
        for combo in &mut self.tag_combos {
            clean_vec(combo);
        }
        self.tag_combos.retain(|c| c.len() >= 2);
        self.ideal_page_min = self.ideal_page_min.clamp(1, 2000);
        self.ideal_page_max = self.ideal_page_max.clamp(self.ideal_page_min, 5000);
        if !matches!(
            self.translation_preference.as_str(),
            "any" | "translated" | "original"
        ) {
            self.translation_preference = "any".into();
        }
        if !matches!(
            self.format_preference.as_str(),
            "any" | "single" | "collection" | "serial"
        ) {
            self.format_preference = "any".into();
        }
    }
}

/// Derived behavioral affinity computed from user's own EH Web history & favorites,
/// deduplicated by UGI Work ID so multi-site copies never double-count.
#[derive(Clone, Debug, Default)]
pub struct DerivedUserSignals {
    /// Canonical author key (UTD concept ID or lowercase name) -> distinct Work count.
    pub author_work_counts: HashMap<String, u32>,
    /// Canonical tag key -> distinct Work count.
    pub tag_work_counts: HashMap<String, u32>,
    /// Distinct Work IDs already read or favorited by this user.
    pub known_work_ids: HashSet<String>,
    pub has_history_or_favorites: bool,
}

#[derive(Clone, Debug)]
pub struct TagFitEvaluation {
    /// `[0.0, 1.0]` target tag fit (incorporating core vs auxiliary prominence).
    pub target_tag_fit: f64,
    /// `[0.0, 1.0]` auxiliary / combo tag preference fit.
    pub other_tag_combo_fit: f64,
    pub other_tag_combo_known: bool,
    /// True if any user-blocked tag matched this work.
    pub blocked: bool,
}

#[derive(Clone, Debug)]
pub struct AuthorPreferenceEvaluation {
    pub score: f64,
    pub known: bool,
    pub blocked: bool,
}

#[derive(Clone, Debug)]
pub struct LanguageReadingCostEvaluation {
    pub score: f64,
    pub known: bool,
}

#[derive(Clone, Debug)]
pub struct VisualStyleEvaluation {
    /// Neutral `0.5` when visual model is disabled or unavailable — never fabricated.
    pub score: f64,
    pub known: bool,
}

/// Pluggable local visual embedding analyzer interface (Section 30.6).
///
/// Default implementation is disabled (`NoopVisualStyleAnalyzer`), returning `None`
/// so works receive neutral prior without penalty and without fabricating similarity.
pub trait VisualStyleAnalyzer: Send + Sync {
    fn model_name(&self) -> &str;
    fn is_available(&self) -> bool;
    /// Extracts a normalized L2 embedding vector from an existing local thumbnail file.
    fn embed_local_thumbnail(&self, thumb_path: &Path) -> Option<Vec<f32>>;
}

pub struct NoopVisualStyleAnalyzer;

impl VisualStyleAnalyzer for NoopVisualStyleAnalyzer {
    fn model_name(&self) -> &str {
        "disabled"
    }
    fn is_available(&self) -> bool {
        false
    }
    fn embed_local_thumbnail(&self, _thumb_path: &Path) -> Option<Vec<f32>> {
        None
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VisualCentersFile {
    /// Multiple visual preference centroids per user (Section 30.6).
    centers: Vec<Vec<f32>>,
    updated_at: u64,
}

/// Manages per-user durable preference profiles (including durable user visual preference
/// centers) and reports separate model weights directory usage (`models/`, NOT counted in
/// temporary cache budget!).
pub struct PreferenceService {
    dir: PathBuf,
    models_dir: PathBuf,
    profiles: Mutex<HashMap<String, UserPreferenceProfile>>,
    analyzer: Box<dyn VisualStyleAnalyzer>,
}

use crate::dir_size;
use crate::search::sanitize_scope;
use crate::search::user_profile::cosine_sim;

impl PreferenceService {
    pub fn open_dir(dir: PathBuf) -> Self {
        let models_dir = dir.join("models");
        Self {
            dir,
            models_dir,
            profiles: Mutex::new(HashMap::new()),
            analyzer: Box::new(NoopVisualStyleAnalyzer),
        }
    }

    pub fn with_analyzer(mut self, analyzer: Box<dyn VisualStyleAnalyzer>) -> Self {
        self.analyzer = analyzer;
        self
    }

    fn profile_path(&self, user_scope: &str) -> PathBuf {
        self.dir
            .join(format!("preferences_{}.json", sanitize_scope(user_scope)))
    }

    /// Durable user visual preference centers (permanent business data — NEVER evicted by cache!).
    fn visual_centers_path(&self, user_scope: &str) -> PathBuf {
        self.dir
            .join(format!("preferences_visual_{}.json", sanitize_scope(user_scope)))
    }

    pub fn get_profile(&self, user_scope: &str) -> UserPreferenceProfile {
        let scope = sanitize_scope(user_scope);
        {
            let guard = self.profiles.lock().unwrap();
            if let Some(p) = guard.get(&scope) {
                return p.clone();
            }
        }
        let path = self.profile_path(&scope);
        let mut loaded: UserPreferenceProfile = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        loaded.normalize();
        self.profiles
            .lock()
            .unwrap()
            .insert(scope, loaded.clone());
        loaded
    }

    pub fn save_profile(
        &self,
        user_scope: &str,
        mut profile: UserPreferenceProfile,
    ) -> Result<UserPreferenceProfile> {
        let scope = sanitize_scope(user_scope);
        profile.normalize();
        profile.updated_at = now();
        fs::create_dir_all(&self.dir)?;
        crate::save(&self.profile_path(&scope), &profile)?;
        self.profiles
            .lock()
            .unwrap()
            .insert(scope, profile.clone());
        Ok(profile)
    }

    /// Applies an incremental user feedback action (like/dislike/block tag or author).
    pub fn apply_feedback(
        &self,
        user_scope: &str,
        kind: &str,
        value: &str,
        action: &str,
    ) -> Result<UserPreferenceProfile> {
        let val = value.trim().to_ascii_lowercase();
        if val.is_empty() {
            return Err(error(400, "缺少偏好目标值"));
        }
        let mut profile = self.get_profile(user_scope);
        match (kind, action) {
            ("tag", "like") => {
                profile.blocked_tags.retain(|t| t != &val);
                profile.preferred_tags.push(val);
            }
            ("tag", "block") => {
                profile.preferred_tags.retain(|t| t != &val);
                profile.blocked_tags.push(val);
            }
            ("tag", "remove") => {
                profile.preferred_tags.retain(|t| t != &val);
                profile.blocked_tags.retain(|t| t != &val);
            }
            ("author", "like") => {
                profile.disliked_authors.retain(|a| a != &val);
                profile.liked_authors.push(val);
            }
            ("author", "subscribe") => {
                profile.disliked_authors.retain(|a| a != &val);
                profile.subscribed_authors.push(val);
            }
            ("author", "dislike" | "block") => {
                profile.liked_authors.retain(|a| a != &val);
                profile.subscribed_authors.retain(|a| a != &val);
                profile.disliked_authors.push(val);
            }
            ("author", "remove") => {
                profile.liked_authors.retain(|a| a != &val);
                profile.subscribed_authors.retain(|a| a != &val);
                profile.disliked_authors.retain(|a| a != &val);
            }
            _ => return Err(error(400, "不支持的偏好反馈操作")),
        }
        self.save_profile(user_scope, profile)
    }

    pub fn visual_model_available(&self) -> bool {
        self.analyzer.is_available()
    }

    pub fn visual_model_name(&self) -> &str {
        self.analyzer.model_name()
    }

    /// Disk bytes consumed by optional local model weights (`models/`).
    /// Managed independently from temporary cache budget and shown separately in Storage UI.
    pub fn model_weights_bytes(&self) -> u64 {
        dir_size(&self.models_dir)
    }

    /// Explicitly resets durable user visual preference centers when the user clicks
    /// "Clear Visual Preferences" (NEVER called by automatic cache eviction or clear!).
    pub fn clear_user_visual_preferences(&self, user_scope: Option<&str>) -> Result<()> {
        if let Some(scope) = user_scope {
            let _ = fs::remove_file(self.visual_centers_path(scope));
        } else if let Ok(entries) = fs::read_dir(&self.dir) {
            for e in entries.flatten() {
                if let Some(name) = e.file_name().to_str()
                    && name.starts_with("preferences_visual_")
                    && name.ends_with(".json")
                {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        Ok(())
    }

    /// Evaluates optional cover visual similarity against the user's multi-center embeddings.
    ///
    /// When visual style is disabled OR no local model/centers exist, strictly returns
    /// neutral `(0.5, known = false)` — zero penalty and zero fabricated similarity.
    pub fn evaluate_visual_style(
        &self,
        user_scope: &str,
        profile: &UserPreferenceProfile,
        local_thumb_path: Option<&Path>,
    ) -> VisualStyleEvaluation {
        if !profile.visual_style_enabled || !self.analyzer.is_available() {
            return VisualStyleEvaluation {
                score: 0.5,
                known: false,
            };
        }
        let Some(thumb) = local_thumb_path.filter(|p| p.is_file()) else {
            return VisualStyleEvaluation {
                score: 0.5,
                known: false,
            };
        };
        let centers: VisualCentersFile = fs::read(self.visual_centers_path(user_scope))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if centers.centers.is_empty() {
            return VisualStyleEvaluation {
                score: 0.5,
                known: false,
            };
        }
        let Some(vec) = self.analyzer.embed_local_thumbnail(thumb) else {
            return VisualStyleEvaluation {
                score: 0.5,
                known: false,
            };
        };
        let best_sim = centers
            .centers
            .iter()
            .filter_map(|c| cosine_similarity(&vec, c))
            .fold(f64::NEG_INFINITY, f64::max);
        if !best_sim.is_finite() {
            return VisualStyleEvaluation {
                score: 0.5,
                known: false,
            };
        }
        // Map cosine similarity [-1, 1] -> [0, 1]
        VisualStyleEvaluation {
            score: ((best_sim + 1.0) * 0.5).clamp(0.0, 1.0),
            known: true,
        }
    }
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> Option<f64> {
    if a.is_empty() || a.len() != b.len() {
        return None;
    }
    let na: f64 = a.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    let nb: f64 = b.iter().map(|&y| f64::from(y) * f64::from(y)).sum();
    if na <= 1e-12 || nb <= 1e-12 {
        return None;
    }
    Some(cosine_sim(a, b))
}

/// Extracts normalized tag strings from a `GallerySummary`'s `extra["tags"]` field using
/// the unified Provider Tag parser (compatible with all 5 tag JSON shapes).
pub fn extract_summary_tags(g: &crate::models::GallerySummary) -> Vec<String> {
    g.extra
        .get("tags")
        .map(crate::search::tag_normalize::parse_provider_tags_value)
        .unwrap_or_default()
}

/// Canonicalizes an author or tag string via UTD Concept ID when available, falling back
/// to normalized lowercase text.
pub fn canonicalize_concept_key(utd: &UtdService, namespace_hint: Option<&str>, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if utd.is_loaded() {
        let query = if trimmed.contains(':') {
            trimmed.to_owned()
        } else if let Some(ns) = namespace_hint {
            format!("{ns}:{trimmed}")
        } else {
            trimmed.to_owned()
        };
        let resolved = utd.resolve("eh", "eh", &query);
        if let Some(c) = resolved.concepts.first() {
            return c.id.clone();
        }
    }
    trimmed.to_ascii_lowercase()
}

/// Derives per-user historical author/tag affinities strictly from EH Web's own history
/// and favorites, deduplicated by UGI Work ID.
pub fn derive_user_signals(app: &App, user: Option<&str>) -> DerivedUserSignals {
    let mut signals = DerivedUserSignals::default();
    let hist_val = match user {
        Some(id) => crate::users::read_record(app, id, "history", serde_json::json!({"entries":[]}))
            .unwrap_or_else(|_| serde_json::json!({"entries":[]})),
        None => app.history.lock().unwrap().clone(),
    };
    let entries = hist_val["entries"].as_array().cloned().unwrap_or_default();
    if !entries.is_empty() {
        signals.has_history_or_favorites = true;
    }

    for entry in entries {
        let site = entry["site"].as_str().unwrap_or("");
        let gid = entry["gid"].as_str().unwrap_or("");
        let title = entry["title"].as_str().unwrap_or("");
        if site.is_empty() || gid.is_empty() {
            continue;
        }
        // Deduplicate by UGI Work ID (fallback to `(site, gid)` if not yet linked).
        let work_key = entry["workId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| app.ugi.lookup_work_id(site, gid))
            .unwrap_or_else(|| format!("{site}:{gid}"));
        if !signals.known_work_ids.insert(work_key) {
            continue;
        }
        let parsed = crate::gallery_index::title_parser::parse_title(title);
        for artist in &parsed.artists {
            let key = canonicalize_concept_key(&app.utd, Some("artist"), artist);
            if !key.is_empty() {
                *signals.author_work_counts.entry(key).or_insert(0) += 1;
            }
        }
    }

    // Also include user-local favorites (when non-admin user has local favorites records)
    if let Some(uid) = user {
        let favs = crate::users::read_record(app, uid, "favorites", serde_json::json!({}))
            .unwrap_or_else(|_| serde_json::json!({}));
        if let Some(obj) = favs.as_object() {
            for (site_key, list) in obj {
                for item in list.as_array().into_iter().flatten() {
                    let gid = item["gid"].as_str().unwrap_or("");
                    let title = item["title"].as_str().unwrap_or("");
                    if gid.is_empty() {
                        continue;
                    }
                    signals.has_history_or_favorites = true;
                    let work_key = app
                        .ugi
                        .lookup_work_id(site_key, gid)
                        .unwrap_or_else(|| format!("{site_key}:{gid}"));
                    if !signals.known_work_ids.insert(work_key) {
                        continue;
                    }
                    let parsed = crate::gallery_index::title_parser::parse_title(title);
                    for artist in &parsed.artists {
                        let key = canonicalize_concept_key(&app.utd, Some("artist"), artist);
                        if !key.is_empty() {
                            // Favorites count stronger than single read (weight +2)
                            *signals.author_work_counts.entry(key).or_insert(0) += 2;
                        }
                    }
                }
            }
        }
    }

    signals
}

/// Collects all normalized tag keys & UTD concept IDs present on a Work cluster.
fn collect_cluster_tag_keys(utd: &UtdService, cluster: &UgiWorkCluster) -> HashSet<String> {
    let mut keys = HashSet::new();
    for t in extract_summary_tags(&cluster.representative) {
        let lower = t.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        keys.insert(lower.clone());
        if let Some((_, val)) = lower.split_once(':') {
            keys.insert(val.trim().to_owned());
        }
        let canon = canonicalize_concept_key(utd, None, &lower);
        if !canon.is_empty() {
            keys.insert(canon);
        }
    }
    keys
}

/// Evaluates target tag fit (core vs auxiliary), auxiliary/combo tag preference, and hard
/// user-blocked tags (Section 30.3).
pub fn evaluate_tag_fit(
    utd: &UtdService,
    profile: &UserPreferenceProfile,
    signals: &DerivedUserSignals,
    cluster: &UgiWorkCluster,
    base_target_relevance: f64,
    required_tags: &[ResolvedTag],
) -> TagFitEvaluation {
    let work_tags = collect_cluster_tag_keys(utd, cluster);
    let title_lower = cluster.canonical_title.to_ascii_lowercase();

    // 1. Hard check user blocked tags — never overridden by preference or exploration!
    for blocked in &profile.blocked_tags {
        let canon = canonicalize_concept_key(utd, None, blocked);
        let bare = blocked.split_once(':').map(|(_, v)| v).unwrap_or(blocked);
        if work_tags.contains(blocked)
            || (!canon.is_empty() && work_tags.contains(&canon))
            || (!bare.is_empty() && work_tags.contains(bare))
        {
            return TagFitEvaluation {
                target_tag_fit: 0.0,
                other_tag_combo_fit: 0.0,
                other_tag_combo_known: true,
                blocked: true,
            };
        }
    }

    // 2. Target tag core-vs-auxiliary assessment (title/parody/character/artist prominence,
    //    NOT raw tag count!).
    let mut core_bonus = 0.0f64;
    if !required_tags.is_empty() {
        let mut core_hits = 0usize;
        let mut total_req = 0usize;
        for rt in required_tags {
            if rt.operator == crate::search::planner::QueryOperator::Exclude {
                continue;
            }
            total_req += 1;
            let val_lower = rt.value.to_ascii_lowercase();
            let in_title = !val_lower.is_empty() && title_lower.contains(&val_lower);
            let is_core_ns = matches!(
                rt.namespace.as_deref(),
                Some("artist" | "parody" | "character" | "group")
            );
            let focused_tag_set = extract_summary_tags(&cluster.representative).len() <= 12;
            if in_title || is_core_ns || focused_tag_set {
                core_hits += 1;
            }
        }
        if total_req > 0 {
            core_bonus = 0.08 * (core_hits as f64 / total_req as f64);
        }
    }
    let target_tag_fit = (base_target_relevance.clamp(0.0, 1.0) * 0.92 + core_bonus).clamp(0.0, 1.0);

    // 3. Other tag & combo affinity (preferred tags + tag combos + derived history tag affinity).
    let has_pref_tags = !profile.preferred_tags.is_empty()
        || !profile.tag_combos.is_empty()
        || !signals.tag_work_counts.is_empty();
    if !has_pref_tags || work_tags.is_empty() {
        return TagFitEvaluation {
            target_tag_fit,
            other_tag_combo_fit: 0.5,
            other_tag_combo_known: false,
            blocked: false,
        };
    }

    let mut pref_hits = 0usize;
    for pt in &profile.preferred_tags {
        let canon = canonicalize_concept_key(utd, None, pt);
        let bare = pt.split_once(':').map(|(_, v)| v).unwrap_or(pt);
        if work_tags.contains(pt)
            || (!canon.is_empty() && work_tags.contains(&canon))
            || (!bare.is_empty() && work_tags.contains(bare))
        {
            pref_hits += 1;
        }
    }
    let mut combo_hits = 0usize;
    for combo in &profile.tag_combos {
        let all_match = combo.iter().all(|t| {
            let canon = canonicalize_concept_key(utd, None, t);
            let bare = t.split_once(':').map(|(_, v)| v).unwrap_or(t);
            work_tags.contains(t)
                || (!canon.is_empty() && work_tags.contains(&canon))
                || (!bare.is_empty() && work_tags.contains(bare))
        });
        if all_match {
            combo_hits += 1;
        }
    }

    let single_ratio = if !profile.preferred_tags.is_empty() {
        (pref_hits as f64 / (profile.preferred_tags.len().min(4) as f64)).min(1.0)
    } else {
        0.0
    };
    let combo_ratio = if !profile.tag_combos.is_empty() {
        (combo_hits as f64 / (profile.tag_combos.len().min(2) as f64)).min(1.0)
    } else {
        0.0
    };
    let combined = (0.45 + 0.35 * single_ratio + 0.20 * combo_ratio).clamp(0.0, 1.0);

    TagFitEvaluation {
        target_tag_fit,
        other_tag_combo_fit: combined,
        other_tag_combo_known: true,
        blocked: false,
    }
}

/// Evaluates unified author preference across platforms using UTD Concept IDs & UGI Work IDs (Section 30.4).
pub fn evaluate_author_preference(
    utd: &UtdService,
    profile: &UserPreferenceProfile,
    signals: &DerivedUserSignals,
    cluster: &UgiWorkCluster,
) -> AuthorPreferenceEvaluation {
    let mut work_authors: Vec<String> = Vec::new();
    for a in &cluster.authors {
        let lower = a.trim().to_ascii_lowercase();
        if !lower.is_empty() {
            work_authors.push(lower.clone());
            let canon = canonicalize_concept_key(utd, Some("artist"), &lower);
            if !canon.is_empty() && canon != lower {
                work_authors.push(canon);
            }
        }
    }
    for t in extract_summary_tags(&cluster.representative) {
        if let Some(rest) = t.strip_prefix("artist:") {
            let lower = rest.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                work_authors.push(lower.clone());
                let canon = canonicalize_concept_key(utd, Some("artist"), &lower);
                if !canon.is_empty() && canon != lower {
                    work_authors.push(canon);
                }
            }
        }
    }
    if work_authors.is_empty() {
        return AuthorPreferenceEvaluation {
            score: 0.5,
            known: false,
            blocked: false,
        };
    }

    let matches_list = |list: &[String]| {
        list.iter().any(|entry| {
            let canon = canonicalize_concept_key(utd, Some("artist"), entry);
            let bare = entry.strip_prefix("artist:").unwrap_or(entry);
            work_authors
                .iter()
                .any(|wa| wa == entry || wa == bare || (!canon.is_empty() && wa == &canon))
        })
    };

    if matches_list(&profile.disliked_authors) {
        return AuthorPreferenceEvaluation {
            score: 0.0,
            known: true,
            blocked: true,
        };
    }

    let is_subscribed = matches_list(&profile.subscribed_authors);
    let is_liked = matches_list(&profile.liked_authors);
    let hist_works = work_authors
        .iter()
        .filter_map(|wa| signals.author_work_counts.get(wa).copied())
        .max()
        .unwrap_or(0);

    if !is_subscribed && !is_liked && hist_works == 0 {
        return AuthorPreferenceEvaluation {
            score: 0.5,
            known: false,
            blocked: false,
        };
    }

    let mut score = 0.55;
    if is_liked {
        score += 0.25;
    }
    if is_subscribed {
        score += 0.30;
    }
    if hist_works > 0 {
        // Diminishing returns on distinct read/favorited works: log1p curve
        score += (0.20 * ((1.0 + hist_works as f64).ln() / (1.0 + 5.0f64).ln())).min(0.22);
    }
    AuthorPreferenceEvaluation {
        score: score.clamp(0.0, 1.0),
        known: true,
        blocked: false,
    }
}

/// Normalizes a raw language label/tag value to canonical lowercase code.
pub fn normalize_language_code(raw: &str) -> Option<String> {
    let low = raw.trim().to_ascii_lowercase();
    if low.is_empty() {
        return None;
    }
    let clean = low.strip_prefix("language:").unwrap_or(&low).trim();
    if clean.is_empty()
        || matches!(
            clean,
            "translated" | "rewrite" | "speechless" | "text cleaned"
        )
    {
        return None;
    }
    match clean {
        "chinese" | "zh" | "zh-cn" | "zh-tw" | "zh-hans" | "zh-hant" | "cn" | "中文" | "汉化"
        | "漢化" | "汉语" | "漢語" | "中国翻译" | "中國翻譯" => Some("chinese".into()),
        "english" | "en" | "en-us" | "en-gb" | "us" | "gb" | "英语" | "英語" | "英文" => {
            Some("english".into())
        }
        "japanese" | "ja" | "jp" | "日语" | "日語" | "日文" => Some("japanese".into()),
        other => Some(other.to_owned()),
    }
}

/// Strictly checks whether a clustered work matches the user's locked recommendation language
/// (`"chinese" | "english" | "japanese"`).
pub fn cluster_matches_locked_language(cluster: &UgiWorkCluster, locked: &str) -> bool {
    cluster_matches_locked_language_with_caps(cluster, locked, None)
}

pub fn cluster_matches_locked_language_with_caps(
    cluster: &UgiWorkCluster,
    locked: &str,
    provider_caps: Option<&crate::providers::capabilities::ProviderCapabilities>,
) -> bool {
    let mut langs: Vec<String> = Vec::new();
    let mut push_lang = |raw: &str| {
        if let Some(norm) = normalize_language_code(raw)
            && !langs.contains(&norm)
        {
            langs.push(norm);
        }
    };

    for l in &cluster.languages {
        push_lang(l);
    }
    if let Some(ref rl) = cluster.representative.language {
        push_lang(rl);
    }
    for ed in &cluster.editions {
        if let Some(ref el) = ed.language {
            push_lang(el);
        }
    }
    let mut has_translated_tag = false;
    for tag in extract_summary_tags(&cluster.representative) {
        let low = tag.trim().to_ascii_lowercase();
        if let Some(val) = low.strip_prefix("language:") {
            if val.trim() == "translated" {
                has_translated_tag = true;
            } else {
                push_lang(val);
            }
        }
    }
    let parsed = crate::gallery_index::title_parser::parse_title(&cluster.representative.title);
    if let Some(ref pl) = parsed.language {
        push_lang(pl);
    }

    if langs.iter().any(|l| l == locked) {
        return true;
    }
    // Provider-declared implicit language defaults when explicit language metadata is absent:
    // - Single-language platforms (`single_language_only = true`, e.g. Chinese-only comic sites)
    // - Multi-language platforms with a native default language (e.g. EH/EX Japanese when untranslated)
    if langs.is_empty() {
        if let Some(caps) = provider_caps {
            if let Some(default_lang) = caps.catalog.default_language.as_deref() {
                if default_lang.eq_ignore_ascii_case(locked) {
                    return caps.catalog.single_language_only || !has_translated_tag;
                }
                return false;
            }
        } else {
            let pid = cluster.representative.provider_id.as_str();
            if locked == "chinese" && matches!(pid, "jm" | "jmcomic") {
                return true;
            }
            if locked == "japanese" && matches!(pid, "eh" | "ex") && !has_translated_tag {
                return true;
            }
        }
    }
    false
}

/// Evaluates language match and reading-cost preference (Section 30.5).
///
/// Ideal page count peaks inside `[ideal_page_min, ideal_page_max]` and smoothly decays
/// outside — NEVER treats "fewer pages" as automatically better!
pub fn evaluate_language_and_reading_cost(
    profile: &UserPreferenceProfile,
    cluster: &UgiWorkCluster,
) -> LanguageReadingCostEvaluation {
    let mut parts: Vec<(f64, f64)> = Vec::new();

    // 1. Language fit
    let mut langs: Vec<String> = cluster
        .languages
        .iter()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty())
        .collect();
    if let Some(ref rl) = cluster.representative.language {
        let low = rl.trim().to_ascii_lowercase();
        if !low.is_empty() && !langs.contains(&low) {
            langs.push(low);
        }
    }
    if !langs.is_empty() {
        let lang_score = if langs
            .iter()
            .any(|l| profile.preferred_languages.iter().any(|p| p == l))
        {
            1.0
        } else if langs
            .iter()
            .any(|l| profile.acceptable_languages.iter().any(|a| a == l))
        {
            0.72
        } else {
            0.35
        };
        parts.push((lang_score, 0.55));
    }

    // 2. Ideal page range score (peaked inside [min, max], decays smoothly both below & above!)
    if let Some(pages) = cluster.representative.pages.filter(|&p| p > 0) {
        let min_p = profile.ideal_page_min.max(1) as f64;
        let max_p = profile.ideal_page_max.max(profile.ideal_page_min) as f64;
        let pf = pages as f64;
        let page_score = if pf >= min_p && pf <= max_p {
            1.0
        } else if pf < min_p {
            // Smooth decay below ideal minimum (short pamphlets get lower score than ideal range)
            (0.35 + 0.65 * (pf / min_p)).clamp(0.25, 1.0)
        } else {
            // Smooth logarithmic decay above ideal maximum
            let ratio = pf / max_p;
            (1.0 / (1.0 + 0.55 * (ratio - 1.0).ln_1p())).clamp(0.25, 1.0)
        };
        parts.push((page_score, 0.30));
    }

    // 3. Format preference (single / collection / serial)
    if profile.format_preference != "any" {
        let fmt_score = match profile.format_preference.as_str() {
            "collection" => {
                if cluster.is_collection {
                    1.0
                } else {
                    0.45
                }
            }
            "serial" => {
                if cluster.volume_or_chapter.is_some() {
                    1.0
                } else {
                    0.50
                }
            }
            "single" => {
                if !cluster.is_collection && cluster.volume_or_chapter.is_none() {
                    1.0
                } else {
                    0.50
                }
            }
            _ => 0.5,
        };
        parts.push((fmt_score, 0.15));
    }

    if parts.is_empty() {
        return LanguageReadingCostEvaluation {
            score: 0.5,
            known: false,
        };
    }

    let w_sum: f64 = parts.iter().map(|(_, w)| *w).sum();
    let val = parts.iter().map(|(s, w)| s * w).sum::<f64>() / w_sum;
    LanguageReadingCostEvaluation {
        score: val.clamp(0.0, 1.0),
        known: true,
    }
}
