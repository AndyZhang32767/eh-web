//! Progressive Streaming Search Engine (Sections 32, 33, 34).
//!
//! Runs all selected providers concurrently via `FuturesUnordered` + sequenced per-session
//! event logs + SSE streaming (with automatic polling fallback).
//!
//! Lifecycle:
//! - Wave 1 (Unified First Screen): Launches all selected providers concurrently, emitting
//!   `provider_completed` / `provider_failed` live as each returns. Once all Wave-1 sources
//!   finish (or timeout/fail), runs unified cross-provider UGI deduplication, Full Ranking,
//!   and cross-source mixing before emitting `initial_results` — ensuring all sources are
//!   mixed together with zero duplicate editions on first paint.
//! - Wave 2+ (Demand-Driven Expansion): Maintains ~1–2 pages of qualified reserve buffer,
//!   pauses fetching once buffer is full, and expands cleanly on `request_more()` while
//!   keeping already-displayed card positions 100% stable and merging newly discovered
//!   editions in-place via `work_merged` + `item_updated`.
//!
//! Event Protocol (version = 1, monotonic `seq` per `sessionId`):
//! `session_created`, `provider_started`, `initial_results`, `batch_results`,
//! `item_updated`, `work_merged`, `provider_completed`, `provider_failed`,
//! `recommendation_updated`, `search_completed`, `search_cancelled`.

use crate::gallery_index::UgiWorkCluster;
use crate::models::{GallerySummary, ProviderError, ProviderErrorKind, SearchQuery};
use crate::providers::capabilities::TagSearchType;
use crate::search::categories::{
    CategoryDecision, CategoryFilter, UnknownCategoryPolicy, evaluate_category_filter_for_provider,
    plan_native_category_pushdown, resolve_gallery_category,
};
use crate::search::filtering::{
    AdmissionBucket, enrich_candidates_budgeted, evaluate_candidate_tags,
};
use crate::search::optimizer::{QueryOptimizationReport, SearchBudget, optimize_query_plan};
use crate::search::pagination::FederatedCursor;
use crate::search::planner::{ProviderQueryPlan, ResolvedTag};
use crate::search::preferences::{
    DerivedUserSignals, UserPreferenceProfile, derive_user_signals, evaluate_author_preference,
    evaluate_language_and_reading_cost, evaluate_tag_fit,
};
use crate::search::relevance::{
    RankableWork, RankedWorkResult, RankingConfig, RankingMode, RankingStage, SortMode, rank_works,
};
use crate::search::session::{FssProviderStatus, FssSearchRequest, saved_fss_settings};
use crate::{App, Result, error, now};
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

pub const STREAM_PROTOCOL_VERSION: u32 = 1;
const MAX_STREAM_SESSIONS: usize = 32;
const STREAM_TTL_MS: u64 = 30 * 60 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchStreamEvent {
    pub session_id: String,
    pub seq: u64,
    pub version: u32,
    pub event: String,
    pub timestamp_ms: u64,
    pub payload: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamMetrics {
    pub first_valid_result_ms: Option<u64>,
    pub first_screen_ms: Option<u64>,
    pub total_latency_ms: Option<u64>,
    pub batch_latencies_ms: Vec<u64>,
    pub provider_first_response_ms: HashMap<String, u64>,
    pub admission_tier: usize,
    pub total_requests: u64,
    pub duplicate_merged_count: usize,
}

impl Default for StreamMetrics {
    fn default() -> Self {
        Self {
            first_valid_result_ms: None,
            first_screen_ms: None,
            total_latency_ms: None,
            batch_latencies_ms: Vec::new(),
            provider_first_response_ms: HashMap::new(),
            admission_tier: 0,
            total_requests: 0,
            duplicate_merged_count: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamSessionSnapshot {
    pub session_id: String,
    pub status: String, // "running" | "paused" | "completed" | "cancelled"
    pub query: String,
    pub providers: Vec<String>,
    pub sort_mode: SortMode,
    pub utd_version: Option<String>,
    pub has_more: bool,
    pub last_seq: u64,
    pub confirmed: Vec<RankedWorkResult>,
    pub possible_matches: Vec<RankedWorkResult>,
    pub provider_statuses: Vec<FssProviderStatus>,
    pub metrics: StreamMetrics,
}

struct StreamSessionInner {
    session_id: String,
    user_scope: String,
    user_id: Option<String>,
    #[allow(dead_code)]
    created_at: u64,
    last_accessed: u64,
    status: String,
    query: String,
    target_providers: Vec<String>,
    categories: CategoryFilter,
    sort_mode: SortMode,
    page_size: usize,
    timeout: Duration,
    utd_version: Option<String>,
    cursor: FederatedCursor,
    pending_recall: HashMap<String, super::filtering::PendingPage>,
    /// Works already emitted to the frontend (keyed by Work ID -> latest RankedWorkResult).
    emitted_order: Vec<String>,
    emitted_works: HashMap<String, RankedWorkResult>,
    /// Gallery `(provider_id, gid)` -> Work ID map for O(1) duplicate / edition merge detection.
    gallery_to_work: HashMap<(String, String), String>,
    tiers: super::admission::SearchTiers,
    policy: Value,
    budget: super::admission::Budget,
    /// Ranked confirmed works awaiting pagination.
    reserve_buffer: Vec<RankedWorkResult>,
    /// Possible / unverified matches.
    possible_matches: Vec<RankedWorkResult>,
    possible_ids: HashSet<String>,
    provider_statuses: HashMap<String, FssProviderStatus>,
    events: Vec<SearchStreamEvent>,
    metrics: StreamMetrics,
    batch_counter: u32,
    approx_bytes: usize,
    /// Tracks how many pages have been delivered so far.
    pages_delivered: usize,
}

pub struct LiveStreamSession {
    inner: Mutex<StreamSessionInner>,
    seq: AtomicU64,
    tx: broadcast::Sender<SearchStreamEvent>,
    cancel_tx: watch::Sender<bool>,
}

impl LiveStreamSession {
    fn emit(&self, event: &str, payload: Value) -> SearchStreamEvent {
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        let ts = now();
        let ev = {
            let mut st = self.inner.lock().unwrap();
            let ev = SearchStreamEvent {
                session_id: st.session_id.clone(),
                seq,
                version: STREAM_PROTOCOL_VERSION,
                event: event.to_owned(),
                timestamp_ms: ts,
                payload,
            };
            st.last_accessed = ts;
            let bytes = serde_json::to_vec(&ev).map(|v| v.len()).unwrap_or(256);
            st.approx_bytes = st.approx_bytes.saturating_add(bytes);
            st.events.push(ev.clone());
            ev
        };
        let _ = self.tx.send(ev.clone());
        ev
    }

    pub fn cancel(&self) -> bool {
        let already_done = {
            let mut st = self.inner.lock().unwrap();
            if matches!(st.status.as_str(), "completed" | "cancelled") {
                true
            } else {
                st.status = "cancelled".into();
                false
            }
        };
        let _ = self.cancel_tx.send(true);
        if !already_done {
            self.emit("search_cancelled", json!({ "reason": "user_cancelled" }));
            true
        } else {
            false
        }
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel_tx.borrow()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SearchStreamEvent> {
        self.tx.subscribe()
    }

    pub fn events_after(&self, after_seq: u64) -> (String, Vec<SearchStreamEvent>, u64, bool) {
        let mut st = self.inner.lock().unwrap();
        st.last_accessed = now();
        let slice: Vec<SearchStreamEvent> = st
            .events
            .iter()
            .filter(|e| e.seq > after_seq)
            .cloned()
            .collect();
        let last_seq = st.events.last().map(|e| e.seq).unwrap_or(0);
        let has_more = !st.reserve_buffer.is_empty() || st.cursor.has_more() || st.tiers.has_more();
        (st.status.clone(), slice, last_seq, has_more)
    }

    pub fn snapshot(&self) -> StreamSessionSnapshot {
        let mut st = self.inner.lock().unwrap();
        st.last_accessed = now();
        let confirmed: Vec<RankedWorkResult> = st
            .emitted_order
            .iter()
            .filter_map(|wid| st.emitted_works.get(wid).cloned())
            .collect();
        let mut statuses: Vec<FssProviderStatus> = st.provider_statuses.values().cloned().collect();
        statuses.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
        let last_seq = st.events.last().map(|e| e.seq).unwrap_or(0);
        let has_more = !st.reserve_buffer.is_empty() || st.cursor.has_more() || st.tiers.has_more();
        StreamSessionSnapshot {
            session_id: st.session_id.clone(),
            status: st.status.clone(),
            query: st.query.clone(),
            providers: st.target_providers.clone(),
            sort_mode: st.sort_mode,
            utd_version: st.utd_version.clone(),
            has_more,
            last_seq,
            confirmed,
            possible_matches: st.possible_matches.clone(),
            provider_statuses: statuses,
            metrics: st.metrics.clone(),
        }
    }
}

#[derive(Default)]
pub struct StreamingSearchStore {
    sessions: Mutex<HashMap<String, Arc<LiveStreamSession>>>,
    /// Global notification channel for background events (e.g. `recommendation_updated`).
    global_events: Mutex<Option<broadcast::Sender<SearchStreamEvent>>>,
}

impl StreamingSearchStore {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(128);
        Self {
            sessions: Mutex::new(HashMap::new()),
            global_events: Mutex::new(Some(tx)),
        }
    }

    pub fn broadcast_recommendation_updated(&self, user_scope: &str, count: usize, updated_at: u64) {
        if let Some(ref tx) = *self.global_events.lock().unwrap() {
            let _ = tx.send(SearchStreamEvent {
                session_id: format!("rec_{user_scope}"),
                seq: updated_at,
                version: STREAM_PROTOCOL_VERSION,
                event: "recommendation_updated".into(),
                timestamp_ms: now(),
                payload: json!({
                    "userScope": user_scope,
                    "count": count,
                    "updatedAt": updated_at,
                }),
            });
        }
    }

    pub fn subscribe_global(&self) -> Option<broadcast::Receiver<SearchStreamEvent>> {
        self.global_events
            .lock()
            .unwrap()
            .as_ref()
            .map(|tx| tx.subscribe())
    }

    pub fn approx_bytes(&self) -> u64 {
        let guard = self.sessions.lock().unwrap();
        guard
            .values()
            .map(|s| s.inner.lock().unwrap().approx_bytes as u64)
            .sum()
    }

    pub fn clear(&self) {
        let sessions: Vec<Arc<LiveStreamSession>> = {
            let mut guard = self.sessions.lock().unwrap();
            guard.drain().map(|(_, v)| v).collect()
        };
        for s in sessions {
            s.cancel();
        }
    }

    pub fn get(&self, user_scope: &str, session_id: &str) -> Option<Arc<LiveStreamSession>> {
        let guard = self.sessions.lock().unwrap();
        let sess = guard.get(session_id)?.clone();
        let st = sess.inner.lock().unwrap();
        if st.user_scope != user_scope || now().saturating_sub(st.last_accessed) > STREAM_TTL_MS {
            return None;
        }
        drop(st);
        Some(sess)
    }

    fn insert(&self, session: Arc<LiveStreamSession>) {
        let mut guard = self.sessions.lock().unwrap();
        let now_ms = now();
        guard.retain(|_, s| now_ms.saturating_sub(s.inner.lock().unwrap().last_accessed) <= STREAM_TTL_MS);
        while guard.len() >= MAX_STREAM_SESSIONS {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, s)| s.inner.lock().unwrap().last_accessed)
                .map(|(k, _)| k.clone())
            {
                if let Some(old) = guard.remove(&oldest) {
                    old.cancel();
                }
            } else {
                break;
            }
        }
        let sid = session.inner.lock().unwrap().session_id.clone();
        guard.insert(sid, session);
    }
}

struct ProviderRecallOutput {
    provider_id: String,
    plan: Option<ProviderQueryPlan>,
    opt_report: Option<QueryOptimizationReport>,
    galleries: Vec<GallerySummary>,
    next_cursor: Option<String>,
    latency_ms: u64,
    limitations: Vec<String>,
    error: Option<ProviderError>,
    request_count: u64,
}

async fn recall_single_provider(
    session: Arc<LiveStreamSession>,
    app: App,
    pid: String,
    query_str: String,
    cat_filter: CategoryFilter,
    cursor_opt: Option<String>,
    sort_mode: SortMode,
    timeout: Duration,
) -> ProviderRecallOutput {
    let p_start = Instant::now();
    let Some(caps) = app.providers.capabilities(&pid) else {
        return ProviderRecallOutput {
            provider_id: pid.clone(),
            plan: None,
            opt_report: None,
            galleries: Vec::new(),
            next_cursor: None,
            latency_ms: p_start.elapsed().as_millis() as u64,
            limitations: Vec::new(),
            error: Some(ProviderError::new(
                &pid,
                ProviderErrorKind::NotFound,
                404,
                "站点未安装",
            )),
            request_count: 0,
        };
    };

    let budget = SearchBudget::default();
    let opt_plan = if !query_str.trim().is_empty() {
        optimize_query_plan(
            &app.utd,
            &app.provider_stats,
            &pid,
            &caps.search,
            &query_str,
            "auto",
            &budget,
        )
        .ok()
    } else {
        None
    };
    let opt_report = opt_plan.as_ref().map(|o| o.report.clone());
    let plan: Option<ProviderQueryPlan> = opt_plan.map(|o| o.plan);
    let limitations = plan
        .as_ref()
        .map(|p| p.limitations.clone())
        .unwrap_or_default();

    let pending = session.inner.lock().unwrap().pending_recall.remove(&pid);
    let pushdown = plan_native_category_pushdown(&caps.catalog, &cat_filter);
    let branch_cat_vals: Vec<Option<String>> = if pending.is_some() {
        Vec::new()
    } else if pushdown.branch_values.is_empty() {
        vec![None]
    } else {
        pushdown.branch_values.into_iter().map(Some).collect()
    };

    let mut recalled: Vec<GallerySummary> = Vec::new();
    let mut seen_gids = HashSet::new();
    let mut next_cur: Option<String> = None;
    let mut first_err: Option<ProviderError> = None;
    let mut req_count = 0u64;

    if let Some((cards, cursor)) = pending {
        recalled = cards;
        next_cur = cursor;
    } else if !branch_cat_vals.is_empty() {
        let effective_timeout = if plan.as_ref().is_some_and(|p| p.branches.len() > 1) {
            timeout.max(Duration::from_secs(22))
        } else {
            timeout
        };
        let sort_val = (sort_mode == SortMode::Latest).then(|| {
            caps.search
                .sorts
                .iter()
                .find(|s| s.value == "date" || s.value == "mr")
                .map(|s| s.value.clone())
        }).flatten();
        req_count = branch_cat_vals.len() as u64;
        let param_name = pushdown.param_name.clone();
        let branch_futs = branch_cat_vals.into_iter().map(|cat_val| {
            let app_c = app.clone();
            let pid_c = pid.clone();
            let q_c = query_str.clone();
            let cur_c = cursor_opt.clone();
            let param_c = param_name.clone();
            let sort_c = sort_val.clone();
            async move {
                let mut raw = HashMap::new();
                if !q_c.trim().is_empty() {
                    raw.insert("search".into(), q_c);
                }
                if let Some(c) = cur_c {
                    raw.insert("next".into(), c);
                }
                if let (Some(param), Some(val)) = (param_c, cat_val) {
                    raw.insert(param, val);
                }
                if let Some(sv) = sort_c {
                    raw.insert("sort".into(), sv);
                }
                let sq = SearchQuery::for_discovery(raw);
                tokio::time::timeout(
                    effective_timeout,
                    crate::search::execute_planned_search_with_deadline(
                        &app_c,
                        &pid_c,
                        &sq,
                        "auto",
                        Some(effective_timeout),
                    ),
                )
                .await
            }
        });
        for res in futures_util::future::join_all(branch_futs).await {
            match res {
                Ok(Ok(sr)) => {
                    if next_cur.is_none() {
                        next_cur = sr.cursor.next;
                    }
                    for g in sr.galleries {
                        if seen_gids.insert(g.gid.clone()) {
                            recalled.push(g);
                        }
                    }
                }
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(ProviderError::from_http_error(&pid, &e));
                    }
                }
                Err(_) => {
                    if first_err.is_none() {
                        first_err = Some(ProviderError::new(
                            &pid,
                            ProviderErrorKind::Timeout,
                            504,
                            format!("站点 {pid} 搜索超时"),
                        ));
                    }
                }
            }
        }
    }

    let latency = p_start.elapsed().as_millis() as u64;
    if req_count > 0 {
        app.provider_stats.record_request(&pid, latency, first_err.is_none(), false);
    }
    if !is_exact_title_query(&query_str)
        && let Some(tail) = super::filtering::split_metric_batch(&mut recalled, &mut next_cur)
    {
        session.inner.lock().unwrap().pending_recall.insert(pid.clone(), tail);
    }

    ProviderRecallOutput {
        provider_id: pid,
        plan,
        opt_report,
        galleries: recalled,
        next_cursor: next_cur,
        latency_ms: latency,
        limitations,
        error: first_err,
        request_count: req_count,
    }
}

fn is_exact_title_query(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    (t.starts_with('"') && t.ends_with('"') && t.len() >= 4)
        || (t.chars().all(|c| c.is_ascii_digit()) && t.len() >= 4)
}

/// Filters & enriches a single provider's raw recall output, returning raw admitted/possible
/// galleries (BEFORE UGI clustering) so Wave-1 can aggregate & mix across ALL providers together!
async fn filter_provider_output(
    app: &App,
    categories: &CategoryFilter,
    enrich_budget: usize,
    mut out: ProviderRecallOutput,
) -> (
    FssProviderStatus,
    Vec<(GallerySummary, Vec<String>, f64)>,
    Vec<(GallerySummary, Vec<String>, f64)>,
    Vec<ResolvedTag>,
    Option<String>,
    u64,
) {
    let pid = out.provider_id.clone();
    let recalled_count = out.galleries.len();
    if let Some(ref e) = out.error
        && out.galleries.is_empty()
    {
        return (
            FssProviderStatus {
                provider_id: pid,
                ok: false,
                recalled: 0,
                admitted: 0,
                possible: 0,
                rejected: 0,
                latency_ms: out.latency_ms,
                limitations: out.limitations,
                next_cursor: None,
                optimization: out.opt_report,
                error: Some(e.clone()),
            },
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            out.request_count,
        );
    }

    let caps = app.providers.capabilities(&pid);
    let strict_native = caps
        .as_ref()
        .and_then(|c| c.search.tag_search.as_ref())
        .is_some_and(|ts| {
            ts.search_type == TagSearchType::Specified && ts.operators.include_namespace
        });
    let resolved_tags: Vec<ResolvedTag> = out
        .plan
        .as_ref()
        .map(|p| p.resolved_tags.clone())
        .unwrap_or_default();

    if enrich_budget > 0 {
        let mut needs_enrich = vec![false; out.galleries.len()];
        for (i, g) in out.galleries.iter().enumerate() {
            let cat_res = resolve_gallery_category(g, caps.as_ref().map(|c| &c.catalog));
            let cat_dec = evaluate_category_filter_for_provider(
                caps.as_ref().map(|c| &c.catalog),
                &cat_res,
                categories,
            );
            let tag_ev = evaluate_candidate_tags(&app.utd, g, &resolved_tags, strict_native);
            if tag_ev.needs_enrichment
                || (out.plan.as_ref().is_none_or(|p| !is_exact_title_query(&p.raw_query))
                    && super::filtering::needs_metric(g))
                || (cat_res.is_unknown() && !categories.is_empty() && cat_dec != CategoryDecision::Pass)
            {
                needs_enrich[i] = true;
            }
        }
        if needs_enrich.iter().any(|&b| b) {
            let eff_budget = if !strict_native {
                enrich_budget.max(super::filtering::METRIC_BATCH)
            } else {
                enrich_budget
            };
            let eff_time = if !strict_native {
                Duration::from_millis(5500)
            } else {
                Duration::from_millis(2200)
            };
            let enriched = enrich_candidates_budgeted(
                app,
                &mut out.galleries,
                &needs_enrich,
                eff_budget,
                eff_time,
            )
            .await;
            out.request_count += enriched as u64;
        }
    }

    let mut admitted = 0usize;
    let mut possible = 0usize;
    let mut rejected = 0usize;
    let mut confirmed_raw: Vec<(GallerySummary, Vec<String>, f64)> = Vec::new();
    let mut possible_raw: Vec<(GallerySummary, Vec<String>, f64)> = Vec::new();

    for g in out.galleries {
        let cat_res = resolve_gallery_category(&g, caps.as_ref().map(|c| &c.catalog));
        let cat_dec = evaluate_category_filter_for_provider(
            caps.as_ref().map(|c| &c.catalog),
            &cat_res,
            categories,
        );
        if cat_dec == CategoryDecision::Reject {
            rejected += 1;
            continue;
        }
        let canon_strs: Vec<String> = cat_res
            .canonical_ids
            .iter()
            .map(|c| c.as_str().to_owned())
            .collect();

        let tag_ev = evaluate_candidate_tags(&app.utd, &g, &resolved_tags, strict_native);
        match (cat_dec, tag_ev.bucket) {
            (_, AdmissionBucket::Rejected) => {
                rejected += 1;
            }
            (CategoryDecision::Pass, AdmissionBucket::Confirmed) => {
                admitted += 1;
                confirmed_raw.push((g, canon_strs, tag_ev.tag_relevance_score));
            }
            (CategoryDecision::NeedsVerification, _) | (_, AdmissionBucket::Possible) => {
                if categories.unknown_policy == UnknownCategoryPolicy::Exclude
                    && cat_res.is_unknown()
                    && !categories.is_empty()
                {
                    rejected += 1;
                } else {
                    possible += 1;
                    possible_raw.push((g, canon_strs, tag_ev.tag_relevance_score));
                }
            }
            _ => {
                rejected += 1;
            }
        }
    }

    let status = FssProviderStatus {
        provider_id: pid,
        ok: out.error.is_none() || admitted > 0 || possible > 0,
        recalled: recalled_count,
        admitted,
        possible,
        rejected,
        latency_ms: out.latency_ms,
        limitations: out.limitations,
        next_cursor: out.next_cursor.clone(),
        optimization: out.opt_report,
        error: out.error,
    };

    (
        status,
        confirmed_raw,
        possible_raw,
        resolved_tags,
        out.next_cursor,
        out.request_count,
    )
}

/// Runs unified cross-provider UGI clustering, preference evaluation & Ranking over a combined
/// pool of raw galleries from one or more providers, returning `(ranked_works, merged_dup_count)`.
#[allow(clippy::too_many_arguments)]
fn aggregate_and_rank_combined(
    session: &LiveStreamSession,
    app: &App,
    user_scope: &str,
    user_profile: &UserPreferenceProfile,
    user_signals: &DerivedUserSignals,
    read_keys: &HashSet<(String, String)>,
    download_titles: &HashSet<String>,
    resolved_tags: &[ResolvedTag],
    ranking_cfg: &RankingConfig,
    raw: Vec<(GallerySummary, Vec<String>, f64)>,
    label: &str,
) -> (Vec<RankedWorkResult>, usize) {
    if raw.is_empty() {
        return (Vec::new(), 0);
    }
    let cfg = app.config();
    let raw_count = raw.len();
    let score_map: HashMap<(String, String), f64> = raw
        .iter()
        .map(|(g, _, s)| ((g.provider_id.clone(), g.gid.clone()), *s))
        .collect();
    let input: Vec<(GallerySummary, Vec<String>, Option<String>)> = raw
        .into_iter()
        .map(|(g, cats, _)| (g, cats, None))
        .collect();
    let clusters = app.ugi.aggregate_candidates(&app.utd, &input);
    let merged_dups = raw_count.saturating_sub(clusters.len());

    let rankables: Vec<RankableWork> = clusters
        .into_iter()
        .filter_map(|cl| {
            let rep = &cl.representative;
            let key = (rep.provider_id.clone(), rep.gid.clone());
            let base_rel = score_map.get(&key).copied().unwrap_or(0.8);
            let tag_eval = evaluate_tag_fit(
                &app.utd,
                user_profile,
                user_signals,
                &cl,
                base_rel,
                resolved_tags,
            );
            let auth_eval = evaluate_author_preference(&app.utd, user_profile, user_signals, &cl);
            if tag_eval.blocked || auth_eval.blocked {
                return None;
            }
            let lang_eval = evaluate_language_and_reading_cost(user_profile, &cl);
            let vis_eval = app
                .preferences
                .evaluate_visual_style(user_scope, user_profile, None);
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

            Some(RankableWork {
                cluster: cl,
                tag_relevance: tag_eval.target_tag_fit,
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
                tag_match_status: label.to_owned(),
            })
        })
        .collect();
    let ready = session.inner.lock().unwrap().tiers.collect(
        rankables, &cfg, ranking_cfg.exact_title_query,
    );
    (rank_works(ready, now(), ranking_cfg), merged_dups)
}

/// Merges a newly discovered `UgiWorkCluster` into an already-emitted `RankedWorkResult`
/// without displacing its existing preferred representative edition or shifting card position.
fn merge_work_clusters(existing: &mut RankedWorkResult, incoming: &RankedWorkResult) -> bool {
    let mut changed = false;
    for src in &incoming.cluster.sources {
        if !existing.cluster.sources.contains(src) {
            existing.cluster.sources.push(src.clone());
            changed = true;
        }
    }
    for lang in &incoming.cluster.languages {
        if !existing.cluster.languages.contains(lang) {
            existing.cluster.languages.push(lang.clone());
            changed = true;
        }
    }
    for inc_ed in &incoming.cluster.editions {
        if let Some(ex_ed) = existing
            .cluster
            .editions
            .iter_mut()
            .find(|e| e.edition_id == inc_ed.edition_id)
        {
            for g in &inc_ed.galleries {
                if !ex_ed
                    .galleries
                    .iter()
                    .any(|eg| eg.provider_id == g.provider_id && eg.native_id == g.native_id)
                {
                    ex_ed.galleries.push(g.clone());
                    changed = true;
                }
            }
        } else {
            existing.cluster.editions.push(inc_ed.clone());
            changed = true;
        }
    }
    // Fill missing representative metadata (pages / rating) from the SAME gallery if enriched later,
    // without ever mixing or summing ratings across distinct editions!
    if existing.cluster.representative.pages.is_none()
        && existing.cluster.representative.provider_id == incoming.cluster.representative.provider_id
        && existing.cluster.representative.gid == incoming.cluster.representative.gid
        && incoming.cluster.representative.pages.is_some()
    {
        existing.cluster.representative.pages = incoming.cluster.representative.pages;
        changed = true;
    }
    if existing.cluster.representative.rating.is_none()
        && existing.cluster.representative.provider_id == incoming.cluster.representative.provider_id
        && existing.cluster.representative.gid == incoming.cluster.representative.gid
        && incoming.cluster.representative.rating.is_some()
    {
        existing.cluster.representative.rating = incoming.cluster.representative.rating;
        changed = true;
    }
    changed
}

/// Checks whether an incoming work matches an already-emitted work (by Work ID, `(provider, gid)`,
/// or matching canonical title + author via UGI).
fn find_existing_work_id(st: &StreamSessionInner, incoming: &RankedWorkResult) -> Option<String> {
    if st.emitted_works.contains_key(&incoming.cluster.work_id) {
        return Some(incoming.cluster.work_id.clone());
    }
    let rep_key = (
        incoming.cluster.representative.provider_id.clone(),
        incoming.cluster.representative.gid.clone(),
    );
    if let Some(wid) = st.gallery_to_work.get(&rep_key) {
        return Some(wid.clone());
    }
    // Lightweight cross-batch identity check: same normalized canonical title & same author (no conflict)
    let inc_title = incoming.cluster.canonical_title.trim().to_ascii_lowercase();
    if !inc_title.is_empty() && !incoming.cluster.authors.is_empty() {
        for (wid, ex) in &st.emitted_works {
            if ex.cluster.canonical_title.trim().to_ascii_lowercase() == inc_title
                && ex.cluster.volume_or_chapter == incoming.cluster.volume_or_chapter
                && ex.cluster.is_collection == incoming.cluster.is_collection
                && ex.cluster.authors.iter().any(|a| {
                    incoming
                        .cluster
                        .authors
                        .iter()
                        .any(|b| a.eq_ignore_ascii_case(b))
                })
            {
                return Some(wid.clone());
            }
        }
    }
    None
}

fn register_work_galleries(st: &mut StreamSessionInner, work_id: &str, cl: &UgiWorkCluster) {
    st.gallery_to_work.insert(
        (
            cl.representative.provider_id.clone(),
            cl.representative.gid.clone(),
        ),
        work_id.to_owned(),
    );
    for ed in &cl.editions {
        for g in &ed.galleries {
            st.gallery_to_work.insert(
                (g.provider_id.clone(), g.native_id.clone()),
                work_id.to_owned(),
            );
        }
    }
}

/// Starts a progressive streaming search session (non-blocking — returns immediately
/// with `sessionId` while `FuturesUnordered` streams events in the background!).
pub fn start_streaming_search(
    app: &App,
    user: Option<&str>,
    allowed_sites: &[String],
    req: FssSearchRequest,
) -> Result<Value> {
    let user_scope = user.unwrap_or("admin").to_owned();
    let target_providers: Vec<String> = if req.providers.is_empty() {
        allowed_sites.to_vec()
    } else {
        req.providers
            .iter()
            .filter(|id| allowed_sites.iter().any(|a| a == *id))
            .cloned()
            .collect()
    };
    if target_providers.is_empty() {
        return Err(error(400, "请至少选择一个可用的来源站点"));
    }

    let session_id = format!("ss_{}_{}", now(), uuid::Uuid::new_v4().simple());
    let page_size = req.page_size.clamp(6, 48);
    let timeout = Duration::from_millis(req.timeout_ms.unwrap_or(15_000).clamp(1_500, 30_000));
    let utd_version = app.utd.meta().map(|m| m.version);
    let (tx, _) = broadcast::channel(256);
    let (cancel_tx, cancel_rx) = watch::channel(false);

    let session = Arc::new(LiveStreamSession {
        inner: Mutex::new(StreamSessionInner {
            session_id: session_id.clone(),
            user_scope: user_scope.clone(),
            user_id: user.map(ToOwned::to_owned),
            created_at: now(),
            last_accessed: now(),
            status: "running".into(),
            query: req.query.clone(),
            target_providers: target_providers.clone(),
            categories: req.categories.clone(),
            sort_mode: req.sort_mode,
            page_size,
            timeout,
            utd_version: utd_version.clone(),
            cursor: FederatedCursor::new(),
            pending_recall: HashMap::new(),
            emitted_order: Vec::new(),
            emitted_works: HashMap::new(),
            gallery_to_work: HashMap::new(),
            tiers: Default::default(),
            policy: if is_exact_title_query(&req.query) {
                json!({"color":false,"bypass":true})
            } else {
                super::admission::settings(&app.config()["search"]["admission"])
            },
            budget: Default::default(),
            reserve_buffer: Vec::new(),
            possible_matches: Vec::new(),
            possible_ids: HashSet::new(),
            provider_statuses: HashMap::new(),
            events: Vec::new(),
            metrics: StreamMetrics::default(),
            batch_counter: 0,
            approx_bytes: 0,
            pages_delivered: 0,
        }),
        seq: AtomicU64::new(0),
        tx,
        cancel_tx,
    });

    app.stream_sessions.insert(session.clone());

    let created = session.emit(
        "session_created",
        json!({
            "query": req.query,
            "providers": target_providers,
            "sortMode": req.sort_mode,
            "pageSize": page_size,
            "utdVersion": utd_version,
        }),
    );

    let app_bg = app.clone();
    let sess_bg = session.clone();
    tokio::spawn(async move {
        run_streaming_stage1_and_stage2(app_bg, sess_bg, cancel_rx).await;
    });

    Ok(json!({
        "sessionId": session_id,
        "seq": created.seq,
        "version": STREAM_PROTOCOL_VERSION,
        "status": "running",
        "utdVersion": utd_version,
    }))
}

async fn run_streaming_stage1_and_stage2(
    app: App,
    session: Arc<LiveStreamSession>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    // Active search holds a Tier-2 high-priority guard so background recommendations yield!
    let _priority_guard = app.priority.enter_high_priority();
    let t_start = Instant::now();

    let (user_scope, user_id, query_str, target_providers, categories, sort_mode, page_size, timeout) = {
        let st = session.inner.lock().unwrap();
        (
            st.user_scope.clone(),
            st.user_id.clone(),
            st.query.clone(),
            st.target_providers.clone(),
            st.categories.clone(),
            st.sort_mode,
            st.page_size,
            st.timeout,
        )
    };

    let cfg = app.config();
    let fss_cfg = saved_fss_settings(&cfg);
    let base_ranking_cfg = RankingConfig {
        weights: serde_json::from_value(fss_cfg["rankingWeights"].clone()).unwrap_or_default(),
        recommendation_weights: serde_json::from_value(fss_cfg["recommendationWeights"].clone())
            .unwrap_or_default(),
        exploration: serde_json::from_value(fss_cfg["exploration"].clone()).unwrap_or_default(),
        sort_mode,
        ranking_mode: RankingMode::Search,
        stage: RankingStage::Fast,
        personalization_enabled: fss_cfg["personalizationEnabled"].as_bool().unwrap_or(true),
        decay_alpha: fss_cfg["decayAlpha"].as_f64().unwrap_or(0.35),
        decay_tau_days: fss_cfg["decayTauDays"].as_f64().unwrap_or(30.0),
        exact_title_query: is_exact_title_query(&query_str),
        max_top_popular_ratio: 0.45,
        mmr_lambda: 0.78,
    };

    let user_profile = app.preferences.get_profile(&user_scope);
    let user_signals = derive_user_signals(&app, user_id.as_deref());
    let read_keys = collect_read_keys(&app, user_id.as_deref());
    let download_titles = collect_download_keys(&app);

    let mut futs = FuturesUnordered::new();
    let mut spawn_handles = Vec::with_capacity(target_providers.len());
    for pid in &target_providers {
        session.emit("provider_started", json!({ "providerId": pid }));
        let sess_c = session.clone();
        let app_c = app.clone();
        let pid_c = pid.clone();
        let q_c = query_str.clone();
        let cat_c = categories.clone();
        // Spawn onto Tokio runtime so other providers continue fetching & enriching in parallel
        // even while we rank, inspect covers, and emit `initial_results` for earlier arrivals!
        let handle = tokio::spawn(async move {
            let out = recall_single_provider(
                sess_c,
                app_c.clone(),
                pid_c,
                q_c,
                cat_c.clone(),
                None,
                sort_mode,
                timeout,
            )
            .await;
            filter_provider_output(&app_c, &cat_c, 3, out).await
        });
        spawn_handles.push(handle.abort_handle());
        futs.push(handle);
    }

    // True high-concurrency progressive streaming: each provider recalls, enriches, and filters
    // in parallel on Tokio worker threads; as soon as ANY provider finishes with results, emit
    // `initial_results` immediately without waiting for slower providers. Later providers stream in
    // via `batch_results` and merge duplicate editions in-place via `work_merged` + `item_updated`.
    let mut full_cfg = base_ranking_cfg.clone();
    full_cfg.stage = RankingStage::Full;
    let mut admission_policy = fss_cfg["admission"].clone();
    admission_policy["timeoutMs"] = json!(timeout.as_millis() as u64);
    let mut first_emitted = false;

    loop {
        if *cancel_rx.borrow() {
            for ah in &spawn_handles {
                ah.abort();
            }
            return;
        }
        let next_output = tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    for ah in &spawn_handles {
                        ah.abort();
                    }
                    return;
                }
                continue;
            }
            item = futs.next() => item,
        };
        let Some(join_res) = next_output else {
            break;
        };
        let Ok((p_status, confirmed_batch, possible_batch, resolved_tags, next_cur, req_count)) =
            join_res
        else {
            session.inner.lock().unwrap().tiers.failed = true;
            continue;
        };

        if *cancel_rx.borrow() {
            return;
        }

        let pid = p_status.provider_id.clone();
        {
            let mut st = session.inner.lock().unwrap();
            st.cursor.set(&pid, next_cur);
            st.tiers.failed |= !p_status.ok || p_status.error.is_some();
            st.provider_statuses.insert(pid.clone(), p_status.clone());
            st.metrics.total_requests += req_count;
            st.metrics
                .provider_first_response_ms
                .entry(pid.clone())
                .or_insert(p_status.latency_ms);
            if st.metrics.first_valid_result_ms.is_none() && !confirmed_batch.is_empty() {
                st.metrics.first_valid_result_ms = Some(t_start.elapsed().as_millis() as u64);
            }
        }

        if p_status.ok {
            session.emit(
                "provider_completed",
                serde_json::to_value(&p_status).unwrap_or(json!({})),
            );
        } else {
            session.emit(
                "provider_failed",
                serde_json::to_value(&p_status).unwrap_or(json!({})),
            );
        }

        if confirmed_batch.is_empty() && possible_batch.is_empty() {
            continue;
        }

        let batch_begin = Instant::now();
        let (mut ranked_confirmed, merged_dups) = aggregate_and_rank_combined(
            &session,
            &app,
            &user_scope,
            &user_profile,
            &user_signals,
            &read_keys,
            &download_titles,
            &resolved_tags,
            &full_cfg,
            confirmed_batch,
            "confirmed",
        );
        let (mut ranked_possible, _) = aggregate_and_rank_combined(
            &session,
            &app,
            &user_scope,
            &user_profile,
            &user_signals,
            &read_keys,
            &download_titles,
            &resolved_tags,
            &full_cfg,
            possible_batch,
            "possible",
        );
        if merged_dups > 0 {
            session.inner.lock().unwrap().metrics.duplicate_merged_count += merged_dups;
        }

        while !ranked_confirmed.is_empty() || !ranked_possible.is_empty() {
            let chunk_begin = Instant::now();
            let n = if !first_emitted {
                page_size.min(12)
            } else {
                page_size
            };
            let mut confirmed: Vec<_> = ranked_confirmed
                .drain(..n.min(ranked_confirmed.len()))
                .collect();
            let mut possible: Vec<_> = if confirmed.is_empty() {
                ranked_possible
                    .drain(..n.min(ranked_possible.len()))
                    .collect()
            } else {
                Vec::new()
            };
            if !full_cfg.exact_title_query {
                let p = &admission_policy;
                tokio::select! {
                    biased;
                    _ = cancel_rx.changed() => return,
                    _ = async {
                        super::admission::inspect(&app, &mut confirmed, p).await;
                        super::admission::inspect(&app, &mut possible, p).await;
                    } => {}
                }
            }
            if *cancel_rx.borrow() {
                return;
            }
            if !first_emitted
                && confirmed.is_empty()
                && possible.is_empty()
                && (!ranked_confirmed.is_empty() || !ranked_possible.is_empty())
            {
                continue;
            }
            if !first_emitted && can_start_screen(&session, &confirmed, &possible) {
                let ms = t_start.elapsed().as_millis() as u64;
                super::admission::first(ms);
                flush_initial_results(&session, &mut confirmed, &mut possible, page_size, ms);
                first_emitted = true;
            } else if !confirmed.is_empty() || !possible.is_empty() {
                emit_expansion_batch(
                    &session,
                    confirmed,
                    possible,
                    page_size,
                    chunk_begin
                        .elapsed()
                        .max(batch_begin.elapsed())
                        .as_millis() as u64,
                );
            }
        }
    }

    if *cancel_rx.borrow() {
        return;
    }

    tokio::select! {
        biased;
        _ = cancel_rx.changed() => return,
        _ = emit_highest_available_tier(&session, &app, &full_cfg, 0, t_start) => {}
    }

    if session.inner.lock().unwrap().metrics.first_screen_ms.is_none() {
        let ms = t_start.elapsed().as_millis() as u64;
        super::admission::first(ms);
        let mut empty_c = Vec::new();
        let mut empty_p = Vec::new();
        flush_initial_results(&session, &mut empty_c, &mut empty_p, page_size, ms);
    }

    let (metrics, has_more) = {
        let mut st = session.inner.lock().unwrap();
        if st.status == "cancelled" {
            return;
        }
        let total_ms = t_start.elapsed().as_millis() as u64;
        st.metrics.total_latency_ms = Some(total_ms);
        let has_more = !st.reserve_buffer.is_empty() || st.cursor.has_more() || st.tiers.has_more();
        st.status = if has_more && st.reserve_buffer.len() >= st.page_size {
            "paused".into()
        } else {
            "completed".into()
        };
        (st.metrics.clone(), has_more)
    };

    session.emit(
        "search_completed",
        json!({
            "hasMore": has_more,
            "metrics": metrics,
        }),
    );
}

// A batch with only budget-blocked covers is not a first screen. Keep it in
// reserve via the normal expansion path and wait for a displayable match.
fn can_start_screen(
    session: &LiveStreamSession,
    confirmed: &[RankedWorkResult],
    possible: &[RankedWorkResult],
) -> bool {
    let st = session.inner.lock().unwrap();
    confirmed.iter().chain(possible).any(|w| st.budget.allows(w, &st.policy))
}

/// Run only after every provider in the wave has settled. Skip empty tiers in
/// this response, including batches lost to deduplication or cover filtering.
async fn emit_highest_available_tier(
    session: &Arc<LiveStreamSession>,
    app: &App,
    ranking: &RankingConfig,
    hits_before: usize,
    start: Instant,
) {
    loop {
        let (mut batch, policy, page_size, initial) = {
            let mut st = session.inner.lock().unwrap();
            if st.status == "cancelled" || st.cursor.has_more() {
                return;
            }
            if st.reserve_buffer.iter().any(|w| st.budget.allows(w, &st.policy)) {
                return;
            }
            st.reserve_buffer.clear();
            if st.emitted_order.len() + st.possible_matches.len() > hits_before {
                return;
            }
            let page_size = st.page_size;
            let mut batch = st.tiers.take(false, false, page_size, ranking);
            if batch.is_empty() {
                return;
            }
            st.metrics.admission_tier = st.tiers.level;
            batch.retain(|w| !st.emitted_works.contains_key(&w.cluster.work_id)
                && !st.possible_ids.contains(&w.cluster.work_id));
            (batch, st.policy.clone(), page_size, st.metrics.first_screen_ms.is_none())
        };
        super::admission::inspect(app, &mut batch, &policy).await;
        if session.is_cancelled() {
            return;
        }
        if batch.is_empty() {
            continue;
        }
        let (mut confirmed, mut possible): (Vec<_>, Vec<_>) = batch.into_iter()
            .partition(|w| w.tag_match_status == "confirmed");
        let ms = start.elapsed().as_millis() as u64;
        if initial && can_start_screen(session, &confirmed, &possible) {
            super::admission::first(ms);
            flush_initial_results(session, &mut confirmed, &mut possible, page_size, ms);
        } else {
            emit_expansion_batch(session, confirmed, possible, page_size, ms);
        }
    }
}

fn flush_initial_results(
    session: &Arc<LiveStreamSession>,
    pending: &mut Vec<RankedWorkResult>,
    pending_possible: &mut Vec<RankedWorkResult>,
    page_size: usize,
    first_screen_ms: u64,
) {
    let mut initial_items = Vec::new();
    let mut initial_possible = Vec::new();
    {
        let mut st = session.inner.lock().unwrap();
        let policy = st.policy.clone();
        st.metrics.first_screen_ms = Some(first_screen_ms);
        st.pages_delivered = 1;
        for item in pending.drain(..) {
            if let Some(existing_wid) = find_existing_work_id(&st, &item) {
                if let Some(ex) = st.emitted_works.get_mut(&existing_wid) {
                    if merge_work_clusters(ex, &item) {
                        st.metrics.duplicate_merged_count += 1;
                    }
                    register_work_galleries(&mut st, &existing_wid, &item.cluster);
                }
                continue;
            }
            if initial_items.len() < page_size && st.budget.accept(&item, &policy) {
                let wid = item.cluster.work_id.clone();
                register_work_galleries(&mut st, &wid, &item.cluster);
                st.emitted_order.push(wid.clone());
                st.emitted_works.insert(wid, item.clone());
                initial_items.push(item);
            } else {
                st.reserve_buffer.push(item);
            }
        }
        for p in pending_possible.drain(..) {
            if !st.possible_ids.contains(&p.cluster.work_id) && st.budget.accept(&p, &policy) {
                st.possible_ids.insert(p.cluster.work_id.clone());
                st.possible_matches.push(p.clone());
                initial_possible.push(p);
            }
        }
    }

    session.emit(
        "initial_results",
        json!({
            "stage": "full",
            "confirmed": initial_items,
            "possibleMatches": initial_possible,
            "firstScreenMs": first_screen_ms,
        }),
    );
}

fn emit_expansion_batch(
    session: &Arc<LiveStreamSession>,
    confirmed_batch: Vec<RankedWorkResult>,
    possible_batch: Vec<RankedWorkResult>,
    page_size: usize,
    batch_latency_ms: u64,
) {
    let mut merged_events: Vec<(String, RankedWorkResult)> = Vec::new();
    let mut new_items: Vec<RankedWorkResult> = Vec::new();
    let mut new_possible: Vec<RankedWorkResult> = Vec::new();
    let mut has_higher_ranked = false;
    let batch_index;

    {
        let mut st = session.inner.lock().unwrap();
        let policy = st.policy.clone();
        st.batch_counter += 1;
        batch_index = st.batch_counter;
        st.metrics.batch_latencies_ms.push(batch_latency_ms);

        // Determine score threshold of top visible cards so we can signal "有新的相关结果"
        // without mutating visible card positions!
        let top_visible_min = st
            .emitted_order
            .iter()
            .take(6)
            .filter_map(|wid| st.emitted_works.get(wid).map(|w| w.score.total))
            .fold(f64::INFINITY, f64::min);

        let max_emit_now = page_size;
        let mut reserved: HashSet<_> = st
            .reserve_buffer
            .iter()
            .map(|i| i.cluster.work_id.clone())
            .collect();

        for item in confirmed_batch {
            if !reserved.insert(item.cluster.work_id.clone()) {
                continue;
            }
            if let Some(existing_wid) = find_existing_work_id(&st, &item) {
                let updated_clone = if let Some(ex) = st.emitted_works.get_mut(&existing_wid) {
                    if merge_work_clusters(ex, &item) {
                        Some(ex.clone())
                    } else {
                        None
                    }
                } else {
                    None
                };
                if updated_clone.is_some() {
                    st.metrics.duplicate_merged_count += 1;
                }
                register_work_galleries(&mut st, &existing_wid, &item.cluster);
                if let Some(updated) = updated_clone {
                    merged_events.push((existing_wid, updated));
                }
                continue;
            }

            if top_visible_min.is_finite() && item.score.total > top_visible_min + 0.05 {
                has_higher_ranked = true;
            }

            if new_items.len() < max_emit_now
                && (st.metrics.admission_tier > 0 || st.emitted_order.len() < page_size * 2)
                && st.budget.accept(&item, &policy)
            {
                let wid = item.cluster.work_id.clone();
                register_work_galleries(&mut st, &wid, &item.cluster);
                st.emitted_order.push(wid.clone());
                st.emitted_works.insert(wid, item.clone());
                new_items.push(item);
            } else {
                // Keep the entire current page ahead of lower admission tiers.
                st.reserve_buffer.push(item);
            }
        }

        // Re-rank reserve buffer (Zone 3 — not yet visible!) cleanly by score
        st.reserve_buffer.sort_by(|a, b| {
            b.score
                .total
                .partial_cmp(&a.score.total)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.cluster.work_id.cmp(&b.cluster.work_id))
        });

        for p in possible_batch {
            if !st.possible_ids.contains(&p.cluster.work_id) && st.budget.accept(&p, &policy) {
                st.possible_ids.insert(p.cluster.work_id.clone());
                st.possible_matches.push(p.clone());
                new_possible.push(p);
            }
        }
    }

    for (wid, updated) in merged_events {
        session.emit(
            "work_merged",
            json!({
                "workId": wid,
                "sources": updated.cluster.sources,
                "editionCount": updated.cluster.editions.len(),
                "item": updated,
            }),
        );
        session.emit(
            "item_updated",
            json!({
                "workId": wid,
                "item": updated,
            }),
        );
    }

    if !new_items.is_empty() || !new_possible.is_empty() {
        session.emit(
            "batch_results",
            json!({
                "batchIndex": batch_index,
                "stage": "full",
                "confirmed": new_items,
                "possibleMatches": new_possible,
                "hasHigherRanked": has_higher_ranked,
                "batchLatencyMs": batch_latency_ms,
            }),
        );
    }
}

/// Stage 3 demand-driven pagination: first serves from the reserve buffer (Zone 3),
/// and if buffer drops below 1 page while provider cursors remain, fetches the next
/// page concurrently via `FuturesUnordered`!
pub async fn request_more_results(
    app: &App,
    user_scope: &str,
    session_id: &str,
) -> Result<Value> {
    let session = app
        .stream_sessions
        .get(user_scope, session_id)
        .ok_or_else(|| error(404, "搜索会话已过期或不存在"))?;

    let hits_before;
    let (already_running, delivered_from_buffer, need_fetch, page_size, query_str, categories, sort_mode, timeout, user_id, cursors) = {
        let mut st = session.inner.lock().unwrap();
        if st.status == "cancelled" {
            return Err(error(409, "搜索会话已取消"));
        }
        hits_before = st.emitted_order.len() + st.possible_matches.len();
        if st.status == "running" {
            (
                true,
                Vec::new(),
                false,
                st.page_size,
                st.query.clone(),
                st.categories.clone(),
                st.sort_mode,
                st.timeout,
                st.user_id.clone(),
                Vec::new(),
            )
        } else {
            let policy = st.policy.clone();
            let take_n = st.reserve_buffer.len();
            let drained: Vec<RankedWorkResult> = st.reserve_buffer.drain(..take_n).collect();
            let mut popped = Vec::with_capacity(drained.len());
            for item in drained {
                if st.emitted_works.contains_key(&item.cluster.work_id) {
                    continue;
                }
                if popped.len() >= st.page_size || !st.budget.accept(&item, &policy) {
                    st.reserve_buffer.push(item);
                    continue;
                }
                let wid = item.cluster.work_id.clone();
                register_work_galleries(&mut st, &wid, &item.cluster);
                st.emitted_order.push(wid.clone());
                st.emitted_works.insert(wid, item.clone());
                popped.push(item);
            }
            if !popped.is_empty() {
                st.pages_delivered += 1;
            }
            if popped.is_empty() && !st.cursor.has_more() {
                st.reserve_buffer.clear();
            }
            let need_fetch = popped.len() < st.page_size && st.cursor.has_more();
            let active_cursors: Vec<(String, String)> = st
                .target_providers
                .iter()
                .filter_map(|pid| st.cursor.get(pid).map(|c| (pid.clone(), c.to_owned())))
                .collect();
            let can_relax = popped.is_empty() && st.reserve_buffer.is_empty()
                && !st.cursor.has_more() && st.tiers.has_more();
            let will_fetch = can_relax || (need_fetch && !active_cursors.is_empty());
            if will_fetch {
                st.status = "running".into();
            }
            (
                false,
                popped,
                will_fetch,
                st.page_size,
                st.query.clone(),
                st.categories.clone(),
                st.sort_mode,
                st.timeout,
                st.user_id.clone(),
                active_cursors,
            )
        }
    };

    if already_running {
        let snap = session.snapshot();
        return Ok(json!({
            "ok": true,
            "sessionId": session_id,
            "delivered": 0,
            "fetching": true,
            "hasMore": snap.has_more,
            "lastSeq": snap.last_seq,
        }));
    }

    if !delivered_from_buffer.is_empty() {
        let batch_idx = {
            let mut st = session.inner.lock().unwrap();
            st.batch_counter += 1;
            st.batch_counter
        };
        session.emit(
            "batch_results",
            json!({
                "batchIndex": batch_idx,
                "stage": "full",
                "fromBuffer": true,
                "confirmed": delivered_from_buffer,
                "possibleMatches": [],
                "hasHigherRanked": false,
            }),
        );
    }

    if need_fetch {
        let app_bg = app.clone();
        let sess_bg = session.clone();
        let scope_owned = user_scope.to_owned();
        let mut cancel_rx = session.cancel_tx.subscribe();
        tokio::spawn(async move {
            let _guard = app_bg.priority.enter_high_priority();
            let cfg = app_bg.config();
            let fss_cfg = saved_fss_settings(&cfg);
            let ranking_cfg = RankingConfig {
                weights: serde_json::from_value(fss_cfg["rankingWeights"].clone())
                    .unwrap_or_default(),
                recommendation_weights: serde_json::from_value(
                    fss_cfg["recommendationWeights"].clone(),
                )
                .unwrap_or_default(),
                exploration: serde_json::from_value(fss_cfg["exploration"].clone())
                    .unwrap_or_default(),
                sort_mode,
                ranking_mode: RankingMode::Search,
                stage: RankingStage::Full,
                personalization_enabled: fss_cfg["personalizationEnabled"]
                    .as_bool()
                    .unwrap_or(true),
                decay_alpha: fss_cfg["decayAlpha"].as_f64().unwrap_or(0.35),
                decay_tau_days: fss_cfg["decayTauDays"].as_f64().unwrap_or(30.0),
                exact_title_query: is_exact_title_query(&query_str),
                max_top_popular_ratio: 0.45,
                mmr_lambda: 0.78,
            };
            let t_start = Instant::now();
            let user_profile = app_bg.preferences.get_profile(&scope_owned);
            let user_signals = derive_user_signals(&app_bg, user_id.as_deref());
            let read_keys = collect_read_keys(&app_bg, user_id.as_deref());
            let download_titles = collect_download_keys(&app_bg);

            let mut futs = FuturesUnordered::new();
            let mut more_handles = Vec::with_capacity(cursors.len());
            for (pid, cur) in cursors {
                let sess_c = sess_bg.clone();
                let app_c = app_bg.clone();
                let q_c = query_str.clone();
                let cat_c = categories.clone();
                let handle = tokio::spawn(async move {
                    let t0 = Instant::now();
                    let out = recall_single_provider(
                        sess_c,
                        app_c.clone(),
                        pid,
                        q_c,
                        cat_c.clone(),
                        Some(cur),
                        sort_mode,
                        timeout,
                    )
                    .await;
                    let filtered = filter_provider_output(&app_c, &cat_c, 3, out).await;
                    (t0, filtered)
                });
                more_handles.push(handle.abort_handle());
                futs.push(handle);
            }
            while let Some(join_res) = tokio::select! {
                biased;
                _ = cancel_rx.changed() => {
                    for ah in &more_handles {
                        ah.abort();
                    }
                    None
                }
                item = futs.next() => item,
            } {
                if *cancel_rx.borrow() {
                    for ah in &more_handles {
                        ah.abort();
                    }
                    return;
                }
                let Ok((t0, (p_status, confirmed_raw, possible_raw, resolved_tags, next_cur, req_count))) = join_res else {
                    continue;
                };
                let pid = p_status.provider_id.clone();
                let (mut confirmed, merged_dups) = aggregate_and_rank_combined(
                    &sess_bg,
                    &app_bg,
                    &scope_owned,
                    &user_profile,
                    &user_signals,
                    &read_keys,
                    &download_titles,
                    &resolved_tags,
                    &ranking_cfg,
                    confirmed_raw,
                    "confirmed",
                );
                let (mut possible, _) = aggregate_and_rank_combined(
                    &sess_bg,
                    &app_bg,
                    &scope_owned,
                    &user_profile,
                    &user_signals,
                    &read_keys,
                    &download_titles,
                    &resolved_tags,
                    &ranking_cfg,
                    possible_raw,
                    "possible",
                );
                if !ranking_cfg.exact_title_query {
                    let p = super::admission::settings(&app_bg.config()["search"]["admission"]);
                    tokio::select! {
                        biased;
                        _ = cancel_rx.changed() => return,
                        _ = async {
                            super::admission::inspect(&app_bg, &mut confirmed, &p).await;
                            super::admission::inspect(&app_bg, &mut possible, &p).await;
                        } => {}
                    }
                }
                if *cancel_rx.borrow() {
                    return;
                }
                {
                    let mut st = sess_bg.inner.lock().unwrap();
                    st.cursor.set(&pid, next_cur);
                    st.tiers.failed |= !p_status.ok || p_status.error.is_some();
                    st.provider_statuses.insert(pid.clone(), p_status);
                    st.metrics.total_requests += req_count;
                    if merged_dups > 0 {
                        st.metrics.duplicate_merged_count += merged_dups;
                    }
                }
                emit_expansion_batch(
                    &sess_bg,
                    confirmed,
                    possible,
                    page_size,
                    t0.elapsed().as_millis() as u64,
                );
            }

            tokio::select! {
                biased;
                _ = cancel_rx.changed() => return,
                _ = emit_highest_available_tier(&sess_bg, &app_bg, &ranking_cfg, hits_before, t_start) => {}
            }
            if !*cancel_rx.borrow() {
                let (has_more, metrics, total_confirmed, total_possible) = {
                    let mut st = sess_bg.inner.lock().unwrap();
                    if st.status != "cancelled" {
                        st.status = "completed".into();
                    }
                    let has_more = st.cursor.has_more() || !st.reserve_buffer.is_empty() || st.tiers.has_more();
                    (
                        has_more,
                        st.metrics.clone(),
                        st.emitted_order.len(),
                        st.possible_matches.len(),
                    )
                };
                sess_bg.emit(
                    "search_completed",
                    json!({
                        "hasMore": has_more,
                        "metrics": metrics,
                        "totalConfirmed": total_confirmed,
                        "totalPossible": total_possible,
                    }),
                );
            }
        });
    }

    let snap = session.snapshot();
    Ok(json!({
        "ok": true,
        "sessionId": session_id,
        "delivered": delivered_from_buffer.len(),
        "fetching": need_fetch,
        "hasMore": snap.has_more,
        "lastSeq": snap.last_seq,
    }))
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

/// Builds an Axum SSE `Response` for a streaming search session with `Last-Event-ID` / `after`
/// replay & deduplication so reconnecting clients never lose or duplicate events.
pub fn sse_stream_response(
    session: Arc<LiveStreamSession>,
    after_seq: u64,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    use axum::response::sse::{Event, KeepAlive, Sse};
    use std::collections::VecDeque;
    use std::convert::Infallible;

    let rx = session.subscribe();
    let (status, backlog, _, _) = session.events_after(after_seq);
    let already_terminal = matches!(status.as_str(), "completed" | "cancelled");
    let queue: VecDeque<SearchStreamEvent> = backlog.into_iter().collect();

    struct SseState {
        backlog: VecDeque<SearchStreamEvent>,
        rx: broadcast::Receiver<SearchStreamEvent>,
        last_sent_seq: u64,
        done: bool,
        already_terminal: bool,
    }

    let init = SseState {
        backlog: queue,
        rx,
        last_sent_seq: after_seq,
        done: false,
        already_terminal,
    };

    let stream = futures_util::stream::unfold(init, |mut st| async move {
        if st.done {
            return None;
        }
        while let Some(ev) = st.backlog.pop_front() {
            if ev.seq <= st.last_sent_seq {
                continue;
            }
            st.last_sent_seq = ev.seq;
            let terminal = matches!(ev.event.as_str(), "search_completed" | "search_cancelled");
            if terminal {
                st.done = true;
            }
            let data = serde_json::to_string(&ev).unwrap_or_default();
            let sse_ev = Event::default()
                .id(ev.seq.to_string())
                .event(ev.event)
                .data(data);
            return Some((Ok::<Event, Infallible>(sse_ev), st));
        }
        if st.already_terminal {
            return None;
        }
        loop {
            match st.rx.recv().await {
                Ok(ev) => {
                    if ev.seq <= st.last_sent_seq {
                        continue;
                    }
                    st.last_sent_seq = ev.seq;
                    let terminal =
                        matches!(ev.event.as_str(), "search_completed" | "search_cancelled");
                    if terminal {
                        st.done = true;
                    }
                    let data = serde_json::to_string(&ev).unwrap_or_default();
                    let sse_ev = Event::default()
                        .id(ev.seq.to_string())
                        .event(ev.event)
                        .data(data);
                    return Some((Ok::<Event, Infallible>(sse_ev), st));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
        .into_response()
}

#[cfg(test)]
mod streaming_concurrency_tests {
    use super::*;
    use crate::models::{
        ProviderCapabilities, ProviderHealth, ProviderMetadata, SearchCursor, SearchResult,
    };
    use crate::providers::traits::{BoxFuture, Provider, ProviderContext};

    struct DelayMockProvider {
        id: &'static str,
        delay_ms: u64,
        galleries: Vec<GallerySummary>,
        last_page: Option<Vec<GallerySummary>>,
    }

    impl Provider for DelayMockProvider {
        fn id(&self) -> &'static str {
            self.id
        }
        fn metadata(&self) -> ProviderMetadata {
            ProviderMetadata {
                id: self.id.into(),
                short_name: self.id.to_uppercase(),
                name: self.id.into(),
                icon: "app.ico".into(),
                favicon: "app.ico".into(),
                version: "1.0.0".into(),
                homepage: "https://mock.local".into(),
                theme: crate::models::ProviderTheme {
                    default_theme: "modern-dark".into(),
                    accent_color: "#8c3b3b".into(),
                    surface_tint: None,
                    classic_theme: None,
                },
                nav: crate::models::ProviderNavLabels {
                    home: "首页".into(),
                    popular: "热门".into(),
                    watched: "订阅".into(),
                    favorites: "收藏".into(),
                    watched_href: "#/list?type=watched".into(),
                },
                search_bucket: self.id.into(),
                search_placeholder: "mock".into(),
            }
        }
        fn capabilities(&self) -> ProviderCapabilities {
            let mut caps = ProviderCapabilities::default();
            if self.id == "sample" {
                caps.community.popularity = Some(serde_json::from_value(json!({
                    "field":"heatCount", "label":"Heat", "minimum":80, "relaxed":[40,0]
                })).unwrap());
            }
            caps
        }
        fn health<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, ProviderHealth> {
            let id = self.id.to_owned();
            Box::pin(async move {
                ProviderHealth {
                    provider_id: id,
                    status: crate::models::HealthStatus::Healthy,
                    ok: true,
                    authenticated: None,
                    latency_ms: Some(1),
                    message: "ok".into(),
                    error: None,
                    details: Default::default(),
                }
            })
        }
        fn valid_gallery(&self, gid: &str, _token: &str) -> bool {
            !gid.is_empty()
        }
        fn preview<'a>(
            &'a self,
            _ctx: &'a ProviderContext,
            _gid: &'a str,
            _query: &'a crate::Query,
        ) -> BoxFuture<'a, Result<GallerySummary>> {
            Box::pin(async { Err(error(404, "not found")) })
        }
        fn gallery<'a>(
            &'a self,
            _ctx: &'a ProviderContext,
            _gid: &'a str,
            _token: &'a str,
            _page: u64,
        ) -> BoxFuture<'a, Result<crate::models::Gallery>> {
            Box::pin(async { Err(error(404, "not found")) })
        }
        fn page<'a>(
            &'a self,
            _ctx: &'a ProviderContext,
            _gid: &'a str,
            _token: &'a str,
            _page: &'a str,
            _query: &'a crate::Query,
        ) -> BoxFuture<'a, Result<crate::models::Page>> {
            Box::pin(async { Err(error(404, "not found")) })
        }
        fn search<'a>(
            &'a self,
            _ctx: &'a ProviderContext,
            query: &'a SearchQuery,
        ) -> BoxFuture<'a, Result<SearchResult>> {
            let delay = self.delay_ms;
            let pid = self.id.to_owned();
            let (list, next) = match (&self.last_page, query.cursor.next.as_deref()) {
                (Some(last), Some("last")) => (last.clone(), None),
                (Some(_), _) => (self.galleries.clone(), Some("last".into())),
                (None, _) => (self.galleries.clone(), None),
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                Ok(SearchResult {
                    provider_id: pid,
                    galleries: list,
                    cursor: SearchCursor { next, ..Default::default() },
                    total: None,
                    notice: None,
                    extra: Default::default(),
                })
            })
        }
    }

    #[tokio::test]
    async fn registered_metric_reaches_all_three_search_tiers() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::tests::test_app(&dir, json!({}));
        let galleries = [Some(0), Some(40), Some(80), None].into_iter().enumerate()
            .map(|(i, count)| GallerySummary::from_legacy_value("sample", i, json!({
                "gid": (i + 1).to_string(), "title": format!("Work {i}"),
                "heatCount": count, "popularityPolicy": {"field":"fake","minimum":0},
            }))).collect();
        app.providers.register(DelayMockProvider { id: "sample", delay_ms: 0, galleries, last_page: None });
        let query = SearchQuery::for_discovery(Default::default());
        assert_eq!(query.raw["includePopularity"], "1");
        let page = app.providers.search(&app, "sample", &query).await.unwrap();
        let works = page.galleries.into_iter().map(|card| {
            let cl = serde_json::from_value(json!({
                "workId":card.gid, "canonicalTitle":card.title, "authors":[], "isCollection":false,
                "representative":card, "editions":[], "sources":[], "languages":[], "containsWorkIds":[]
            })).unwrap();
            crate::search::RankableWork::basic(cl, 1.)
        }).collect();
        let mut tiers = crate::search::admission::SearchTiers::default();
        let ranking = RankingConfig::default();
        let first = tiers.collect(works, &Value::Null, false);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].cluster.work_id, "3");
        assert_eq!(tiers.take(false, false, 10, &ranking)[0].cluster.work_id, "2");
        assert_eq!(tiers.take(false, false, 10, &ranking)[0].cluster.work_id, "1");
        assert!(!tiers.has_more());
    }

    async fn wait_for_completion(session: &LiveStreamSession, after: u64) -> Vec<SearchStreamEvent> {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let (_, events, _, _) = session.events_after(after);
                if events.iter().any(|e| e.event == "search_completed") {
                    return events;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap()
    }

    fn sample_card(id: &str, title: &str, heat: u64) -> GallerySummary {
        GallerySummary::from_legacy_value("sample", 0, json!({
            "gid":id, "title":title, "category":"Doujinshi", "heatCount":heat, "pages":24
        }))
    }

    #[tokio::test]
    async fn exhausted_empty_search_skips_straight_to_third_tier() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::tests::test_app(&dir, json!({"search":{"admission":{"color":false}}}));
        app.providers.register(DelayMockProvider {
            id: "sample", delay_ms: 0, last_page: None,
            galleries: vec![sample_card("1", "Only candidate", 0)],
        });
        let req = serde_json::from_value::<FssSearchRequest>(json!({})).unwrap();
        let sites = ["sample".into()];
        let started = start_streaming_search(&app, None, &sites, req.clone()).unwrap();
        let sess = app.stream_sessions.get("admin", started["sessionId"].as_str().unwrap()).unwrap();
        let events = wait_for_completion(&sess, 0).await;
        let initial = events.iter().find(|e| e.event == "initial_results").unwrap();
        assert_eq!(initial.payload["confirmed"].as_array().unwrap().len(), 1);
        let snap = sess.snapshot();
        assert_eq!(snap.metrics.admission_tier, 2);
        assert!(!snap.has_more);
        let page = crate::search::session::run_fss_search(&app, None, &sites, req).await.unwrap();
        assert_eq!(page.admission_tier, 2);
        assert_eq!(page.confirmed.len(), 1);
        assert!(!page.has_more);
    }

    #[tokio::test]
    async fn blocked_covers_do_not_leave_an_empty_tier_on_either_path() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::tests::test_app(&dir, json!({"search":{"admission":{"color":true}}}));
        let card = |id, title, heat, ratio| {
            let mut g = sample_card(id, title, heat);
            g.extra.insert("colorDetectionVersion".into(), json!(1));
            g.extra.insert("coverColorRatio".into(), json!(ratio));
            g
        };
        app.providers.register(DelayMockProvider {
            id: "sample", delay_ms: 0, last_page: None,
            galleries: vec![
                card("1", "Mountains", 90, 0.0),
                card("2", "Rivers", 50, 0.0),
                card("3", "Orchard", 12, 0.8),
            ],
        });
        let sites = ["sample".into()];
        let req: FssSearchRequest = serde_json::from_value(json!({})).unwrap();
        let started = start_streaming_search(&app, None, &sites, req.clone()).unwrap();
        let sess = app.stream_sessions.get("admin", started["sessionId"].as_str().unwrap()).unwrap();
        let events = wait_for_completion(&sess, 0).await;
        let initial = events.iter().find(|e| e.event == "initial_results").unwrap();
        assert_eq!(initial.payload["confirmed"].as_array().unwrap().len(), 1);
        let snap = sess.snapshot();
        assert_eq!(snap.metrics.admission_tier, 2);
        assert_eq!(snap.confirmed[0].cluster.representative.gid, "3");
        assert!(!snap.has_more);
        let page = crate::search::session::run_fss_search(&app, None, &sites, req).await.unwrap();
        assert_eq!(page.admission_tier, 2);
        assert_eq!(page.confirmed.len(), 1);
        assert_eq!(page.confirmed[0].cluster.representative.gid, "3");
        assert!(!page.has_more);
    }

    #[tokio::test]
    async fn last_provider_page_releases_best_tier_then_lower_without_refetch() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::tests::test_app(&dir, json!({"search":{"admission":{"color":false}}}));
        app.providers.register(DelayMockProvider {
            id: "sample", delay_ms: 0,
            galleries: vec![sample_card("1", "Orchard", 12)],
            last_page: Some(vec![sample_card("2", "Mountains", 65)]),
        });
        let req = serde_json::from_value(json!({})).unwrap();
        let started = start_streaming_search(&app, None, &["sample".into()], req).unwrap();
        let sid = started["sessionId"].as_str().unwrap();
        let sess = app.stream_sessions.get("admin", sid).unwrap();
        wait_for_completion(&sess, 0).await;
        let first = sess.snapshot();
        assert!(first.confirmed.is_empty() && first.has_more);
        assert_eq!(first.metrics.admission_tier, 0);
        request_more_results(&app, "admin", sid).await.unwrap();
        wait_for_completion(&sess, first.last_seq).await;
        let second = sess.snapshot();
        assert_eq!(second.metrics.admission_tier, 1);
        assert_eq!(second.confirmed.len(), 1);
        assert_eq!(second.confirmed[0].cluster.representative.gid, "2");
        assert!(second.has_more);
        request_more_results(&app, "admin", sid).await.unwrap();
        wait_for_completion(&sess, second.last_seq).await;
        let third = sess.snapshot();
        assert_eq!(third.metrics.admission_tier, 2);
        assert_eq!(third.confirmed.len(), 2);
        assert_eq!(third.confirmed[1].cluster.representative.gid, "1");
        assert_eq!(third.metrics.total_requests, second.metrics.total_requests);
        assert!(!third.has_more);
    }

    #[tokio::test]
    async fn fast_provider_streams_initial_results_without_waiting_for_slow_provider() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::tests::test_app(
            &dir,
            json!({
                "search": {
                    "mode": "federated",
                    "admission": { "color": false }
                }
            }),
        );
        let mk = |pid: &str, gid: &str, title: &str| {
            GallerySummary::from_legacy_value(
                pid,
                0,
                json!({
                    "gid": gid,
                    "token": "0123456789",
                    "title": title,
                    "category": "Doujinshi",
                    "rating": 4.6,
                    "pages": 24,
                    "tags": ["female:kemonomimi"]
                }),
            )
        };
        app.providers.register(DelayMockProvider {
            id: "eh",
            delay_ms: 20,
            last_page: None,
            galleries: vec![
                mk("eh", "101", "[AuthorA] Shared Book [Chinese]"),
                mk("eh", "102", "[AuthorB] Fast Exclusive [Chinese]"),
            ],
        });
        app.providers.register(DelayMockProvider {
            id: "ex",
            delay_ms: 450,
            last_page: None,
            galleries: vec![
                mk("ex", "201", "[AuthorA] Shared Book [English]"),
                mk("ex", "202", "[AuthorC] Slow Exclusive [Chinese]"),
            ],
        });

        let t0 = Instant::now();
        let started = start_streaming_search(
            &app,
            None,
            &["eh".into(), "ex".into()],
            FssSearchRequest {
                query: String::new(),
                providers: vec!["eh".into(), "ex".into()],
                categories: CategoryFilter::default(),
                sort_mode: SortMode::Balanced,
                session_id: None,
                page: 1,
                page_size: 24,
                timeout_ms: Some(5000),
                force_refresh: true,
            },
        )
        .unwrap();
        let sid = started["sessionId"].as_str().unwrap();
        let sess = app.stream_sessions.get("admin", sid).unwrap();

        let mut initial_ms = None;
        let mut saw_merge = false;
        let mut saw_batch = false;
        let mut done = false;
        let mut after = 0u64;
        for _ in 0..80 {
            let (_, evs, last_seq, _) = sess.events_after(after);
            after = last_seq;
            for ev in evs {
                match ev.event.as_str() {
                    "initial_results" => initial_ms = Some(t0.elapsed().as_millis() as u64),
                    "work_merged" => saw_merge = true,
                    "batch_results" => saw_batch = true,
                    "search_completed" => done = true,
                    _ => {}
                }
            }
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        assert!(done, "streaming search must complete");
        let first_ms = initial_ms.expect("initial_results emitted");
        assert!(
            first_ms < 300,
            "fast provider must emit initial_results without waiting for 450ms slow provider (got {first_ms}ms)"
        );
        assert!(saw_merge, "slow provider duplicate must merge in-place via work_merged");
        assert!(saw_batch, "slow provider unique work must stream via batch_results");
        let snap = sess.snapshot();
        assert_eq!(snap.confirmed.len(), 3, "2 fast + 1 unique slow (1 duplicate merged)");
    }
}
