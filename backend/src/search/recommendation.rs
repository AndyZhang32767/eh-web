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
    evaluate_category_filter_for_provider, resolve_gallery_category,
};
use crate::search::preferences::{
    derive_user_signals, evaluate_author_preference, evaluate_language_and_reading_cost,
    evaluate_tag_fit,
};
use crate::search::priority::TaskPriority;
use crate::search::relevance::{
    RankableWork, RankedWorkResult, RankingConfig, RankingMode, RankingStage, SortMode, rank_works,
};
use crate::search::session::saved_fss_settings;
use crate::{App, Result, error, now};
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const DEFAULT_POOL_SIZE: usize = 48;
const DEFAULT_STARTUP_MIN_INTERVAL_SECS: u64 = 900; // 15 minutes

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
            tag_combo: 0.30,
            favorite_authors: 0.20,
            similar_and_style: 0.20,
            high_quality_long_tail: 0.15,
            new_exploration: 0.10,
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
}

fn default_true() -> bool {
    true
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
    s.pool_size = s.pool_size.clamp(12, 120);
    s.min_startup_interval_secs = s.min_startup_interval_secs.clamp(60, 86_400);
    s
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

pub struct RecommendationService {
    cache_dir: PathBuf,
    snapshots: Mutex<HashMap<String, RecommendationSnapshot>>,
    statuses: Mutex<HashMap<String, RecommendationTaskStatus>>,
    running: Mutex<HashSet<String>>,
}

fn sanitize_scope(scope: &str) -> String {
    let clean: String = scope
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "admin".into()
    } else {
        clean
    }
}

impl RecommendationService {
    pub fn open_dir(data_dir: PathBuf) -> Self {
        let cache_dir = data_dir.join("rec_cache");
        let svc = Self {
            cache_dir,
            snapshots: Mutex::new(HashMap::new()),
            statuses: Mutex::new(HashMap::new()),
            running: Mutex::new(HashSet::new()),
        };
        // Immediately hydrate existing snapshots on startup so frontend reads are instant!
        svc.preload_snapshots();
        svc
    }

    fn snapshot_path(&self, user_scope: &str) -> PathBuf {
        self.cache_dir
            .join(format!("rec_snapshot_{}.json", sanitize_scope(user_scope)))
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

    /// Clears cached recommendation snapshots while keeping durable user preferences untouched.
    pub fn clear_cache(&self) {
        self.snapshots.lock().unwrap().clear();
        if self.cache_dir.is_dir() {
            let _ = fs::remove_dir_all(&self.cache_dir);
        }
    }
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            total = total.saturating_add(dir_size(&entry.path()));
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    total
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
                Ok(app.recommendations.get_snapshot(&user_scope))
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
    let signals = derive_user_signals(app, user);
    let is_cold_start = !profile.has_explicit_preferences() && !signals.has_history_or_favorites;

    let enabled_providers: Vec<String> = allowed_sites
        .iter()
        .filter(|pid| app.providers.is_enabled(&cfg, pid))
        .cloned()
        .collect();
    if enabled_providers.is_empty() {
        return Err(error(503, "暂无可用的来源站点"));
    }

    // Build UCM category exclusion filter from user's durable preference profile
    let mut excluded_cats: Vec<CanonicalCategory> = profile
        .excluded_categories
        .iter()
        .filter_map(|s| CanonicalCategory::from_str_loose(s))
        .collect();
    if excluded_cats.is_empty()
        && let Some(arr) = fss_cfg["defaultExcludedCategories"].as_array()
    {
        excluded_cats = arr
            .iter()
            .filter_map(|v| v.as_str().and_then(CanonicalCategory::from_str_loose))
            .collect();
    }
    let cat_filter = CategoryFilter {
        include: Vec::new(),
        exclude: excluded_cats,
        unknown_policy: UnknownCategoryPolicy::Exclude,
    };

    // Build recall queries across the 6 Section 28.2 channels (reallocated automatically for cold start)
    let mut recall_jobs: Vec<(String, String, HashMap<String, String>)> = Vec::new();

    if !is_cold_start {
        // Channel 1 (30%): Preferred tags & tag combos
        for tag in profile.preferred_tags.iter().take(2) {
            for pid in enabled_providers.iter().take(3) {
                let mut raw = HashMap::new();
                raw.insert("search".into(), tag.clone());
                recall_jobs.push(("tag_combo".into(), pid.clone(), raw));
            }
        }
        // Channel 2 (20%): Liked / subscribed / frequently-read authors
        let mut top_authors: Vec<String> = profile
            .subscribed_authors
            .iter()
            .chain(profile.liked_authors.iter())
            .cloned()
            .collect();
        if top_authors.is_empty() {
            let mut derived: Vec<(&String, &u32)> = signals.author_work_counts.iter().collect();
            derived.sort_by(|a, b| b.1.cmp(a.1));
            for (k, _) in derived.into_iter().take(2) {
                top_authors.push(k.clone());
            }
        }
        for author in top_authors.iter().take(2) {
            let q_author = if author.contains(':') {
                author.clone()
            } else {
                format!("artist:\"{author}\"")
            };
            for pid in enabled_providers.iter().take(2) {
                let mut raw = HashMap::new();
                raw.insert("search".into(), q_author.clone());
                recall_jobs.push(("favorite_authors".into(), pid.clone(), raw));
            }
        }
    }

    // Channel 4 & 5 & 6 (Cold-start & active exploration):
    // Home (recent / new works), Popular (5% cap), and diverse cross-site candidates
    for pid in &enabled_providers {
        let caps = app.providers.capabilities(pid);
        let mut raw_home = HashMap::new();
        raw_home.insert("type".into(), "home".into());
        recall_jobs.push(("new_exploration".into(), pid.clone(), raw_home));

        if caps.as_ref().is_some_and(|c| c.catalog.popular) {
            let mut raw_pop = HashMap::new();
            raw_pop.insert("type".into(), "popular".into());
            recall_jobs.push(("popular".into(), pid.clone(), raw_pop));
        }
    }

    // Cap total recall jobs so background refresh never floods providers
    recall_jobs.truncate(12);

    let mut raw_candidates: Vec<(String, GallerySummary, Vec<String>)> = Vec::new();
    let mut seen_gallery = HashSet::new();

    // Execute recall in small chunks, yielding cooperatively if an active search starts!
    let mut futs = FuturesUnordered::new();
    for (channel, pid, raw_map) in recall_jobs {
        if priority >= TaskPriority::BackgroundRecommendation {
            app.priority.wait_if_preempted(priority, None).await;
        }
        let app_c = app.clone();
        futs.push(async move {
            let sq = SearchQuery::from_raw(raw_map);
            let res = tokio::time::timeout(
                Duration::from_secs(12),
                crate::search::execute_planned_search(&app_c, &pid, &sq, "auto"),
            )
            .await;
            (channel, pid, res)
        });
    }

    while let Some((channel, pid, res)) = futs.next().await {
        if priority >= TaskPriority::BackgroundRecommendation {
            app.priority.wait_if_preempted(priority, None).await;
        }
        if let Ok(Ok(sr)) = res {
            let caps = app.providers.capabilities(&pid);
            for g in sr.galleries {
                if !seen_gallery.insert((g.provider_id.clone(), g.gid.clone())) {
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
                raw_candidates.push((channel.clone(), g, canon_cats));
            }
        }
    }

    // Map each `(provider_id, gid)` to its recall channel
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

    let mut rankables: Vec<RankableWork> = Vec::new();
    let mut channel_by_work: HashMap<String, String> = HashMap::new();

    for cl in clusters {
        let rep = &cl.representative;
        let key = (rep.provider_id.clone(), rep.gid.clone());
        let channel = channel_map
            .get(&key)
            .cloned()
            .unwrap_or_else(|| "high_quality_long_tail".into());

        // Strict block rules enforcement — NEVER bypassed by exploration or cold start!
        let tag_eval = evaluate_tag_fit(&app.utd, &profile, &signals, &cl, 0.72, &[]);
        let auth_eval = evaluate_author_preference(&app.utd, &profile, &signals, &cl);
        if tag_eval.blocked || auth_eval.blocked {
            continue;
        }

        let lang_eval = evaluate_language_and_reading_cost(&profile, &cl);
        let vis_eval = app
            .preferences
            .evaluate_visual_style(user_scope, &profile, None);
        let pw = app.providers.search_weight(&cfg, &rep.provider_id);
        let exp = app.exposure.get(user_scope, &cl.work_id);
        let is_read = exp.as_ref().is_some_and(|e| e.last_read_at.is_some())
            || cl.editions.iter().any(|ed| {
                ed.galleries
                    .iter()
                    .any(|g| read_keys.contains(&(g.provider_id.clone(), g.native_id.clone())))
            });
        let has_dl = download_titles.contains(&crate::downloads::match_key(&rep.title));
        let pop = rep
            .extra
            .get("favorites")
            .and_then(|v| v.as_f64())
            .or_else(|| rep.extra.get("views").and_then(|v| v.as_f64()));
        let rating_count = rep.extra.get("ratingCount").and_then(|v| v.as_u64());
        let published_ms = rep.extra.get("postedAt").and_then(|v| v.as_u64());
        let raw_rating = rep.rating;

        // Tag/author channel candidates get a gentle recall confidence hint without overriding score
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
            visual_style_score: vis_eval.known.then_some(vis_eval.score),
            other_tag_combo_score: tag_eval
                .other_tag_combo_known
                .then_some(tag_eval.other_tag_combo_fit),
            author_pref_score: auth_eval.known.then_some(auth_eval.score),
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

    let ranking_cfg = RankingConfig {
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
        max_top_popular_ratio: 0.30, // Cold-start & For-You keep top popular share diversified!
        mmr_lambda: 0.74,
    };

    let mut ranked = rank_works(rankables, now(), &ranking_cfg);
    ranked.truncate(rec_settings.pool_size);

    let mut channel_counts: HashMap<String, usize> = HashMap::new();
    let mut provider_counts: HashMap<String, usize> = HashMap::new();
    for item in &mut ranked {
        if let Some(ch) = channel_by_work.get(&item.cluster.work_id) {
            item.score.pool = ch.clone();
            *channel_counts.entry(ch.clone()).or_insert(0) += 1;
        }
        *provider_counts
            .entry(item.cluster.representative.provider_id.clone())
            .or_insert(0) += 1;
    }

    Ok(RecommendationSnapshot {
        version: 1,
        user_scope: user_scope.to_owned(),
        generated_at: now(),
        is_cold_start,
        items: ranked,
        channel_counts,
        provider_counts,
        duration_ms: t0.elapsed().as_millis() as u64,
    })
}

/// Spawns the non-blocking startup & daily scheduled background recommendation daemon (Section 29).
///
/// - Never blocks server startup, desktop window init, or login.
/// - Skips startup refresh if the existing snapshot is fresh (`< min_startup_interval_secs`).
/// - Checks every 30s for daily schedule times; coalesces multiple missed slots after sleep/offline
///   into exactly ONE catch-up refresh.
pub fn spawn_recommendation_daemon(app: App) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // Brief yield so HTTP server & desktop window finish initializing first
        tokio::time::sleep(Duration::from_secs(2)).await;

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

        // 2. Daily scheduled refresh loop (runs even when browser is closed!)
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let cfg = app.config();
            let settings = saved_recommendation_settings(&cfg);
            if !settings.schedule_enabled || settings.schedule_times.is_empty() {
                continue;
            }
            let now_ms = now();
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
    json!({
        "settings": settings,
        "status": status,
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
