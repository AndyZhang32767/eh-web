//! Stateful Federated Search System (FSS) sessions, stable pagination, and 10-step pipeline.
//!
//! Executes the complete FSS workflow:
//! 1. Parse search expression & category filter
//! 2. Resolve concepts via UTD
//! 3. Plan per-provider queries (including Stage-1 UCM native category pushdown)
//! 4. Recall candidates concurrently across selected providers via `SearchScheduler`
//! 5. Enrich metadata for uncertain candidates within strict request & time budgets
//! 6. Evaluate strict Stage-2 UCM category filters & tri-state tag admission gates
//! 7. Aggregate duplicates into Works & Editions via UGI (preserving per-gallery categories!)
//! 8. Compute unified 5-dimension scores & dynamic classic de-biasing
//! 9. Limit exploration cumulatively across all pages of a session
//! 10. Persist stable session state (`emittedWorkIds`, cursors, pages) for zero-re-fetch restore!

use crate::gallery_index::UgiWorkCluster;
use crate::models::{GallerySummary, ProviderError, ProviderErrorKind, SearchQuery};
use crate::search::categories::{
    CategoryDecision, CategoryFilter, UnknownCategoryPolicy, evaluate_category_filter_for_provider,
    plan_native_category_pushdown, resolve_gallery_category,
};
use crate::search::filtering::{
    AdmissionBucket, enrich_candidates_budgeted, evaluate_candidate_tags,
};
use crate::search::optimizer::{
    QueryOptimizationReport, SearchBudget, optimize_query_plan,
};
use crate::search::pagination::FederatedCursor;
use crate::search::planner::ProviderQueryPlan;
use crate::search::preferences::{
    derive_user_signals, evaluate_author_preference, evaluate_language_and_reading_cost,
    evaluate_tag_fit,
};
use crate::search::relevance::{
    ExplorationRatios, RankableWork, RankedWorkResult, RankingConfig, RankingMode, RankingStage,
    RankingWeights, RecommendationWeights, SortMode, rank_works,
};
use crate::providers::capabilities::TagSearchType;
use crate::{App, Result, error, now};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_SESSIONS: usize = 32;
const SESSION_TTL_MS: u64 = 30 * 60 * 1000;
const DEFAULT_PAGE_SIZE: usize = 24;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FssSearchRequest {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub providers: Vec<String>,
    #[serde(default)]
    pub categories: CategoryFilter,
    #[serde(default)]
    pub sort_mode: SortMode,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default = "default_page_one")]
    pub page: usize,
    #[serde(default = "default_page_size")]
    pub page_size: usize,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub force_refresh: bool,
}

fn default_page_one() -> usize {
    1
}
fn default_page_size() -> usize {
    DEFAULT_PAGE_SIZE
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FssProviderStatus {
    pub provider_id: String,
    pub ok: bool,
    pub recalled: usize,
    pub admitted: usize,
    pub possible: usize,
    pub rejected: usize,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optimization: Option<QueryOptimizationReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ProviderError>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FssSearchResponse {
    pub session_id: String,
    pub status: String, // "running" | "completed"
    pub mode: String,   // "federated"
    pub query: String,
    pub sort_mode: SortMode,
    pub page: usize,
    pub admission_tier: usize,
    pub has_more: bool,
    pub utd_version: Option<String>,
    pub confirmed: Vec<RankedWorkResult>,
    pub possible_matches: Vec<RankedWorkResult>,
    pub providers: Vec<FssProviderStatus>,
    pub enriched_count: usize,
    pub latency_ms: u64,
    pub from_cache: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct CachedSession {
    session_id: String,
    user_scope: String,
    created_at: u64,
    last_accessed: u64,
    utd_version: Option<String>,
    query: String,
    providers: Vec<String>,
    categories: CategoryFilter,
    sort_mode: SortMode,
    tiers: super::admission::SearchTiers,
    overflow: [std::collections::VecDeque<RankedWorkResult>; 2],
    cursor: FederatedCursor,
    pending_recall: HashMap<String, super::filtering::PendingPage>,
    budget: super::admission::Budget,
    emitted_work_ids: HashSet<String>,
    pages: HashMap<usize, FssSearchResponse>,
    approx_bytes: usize,
}

#[derive(Default)]
pub struct SearchSessionStore {
    sessions: Mutex<HashMap<String, CachedSession>>,
}

impl SearchSessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Estimated in-memory bytes held by cached FSS search sessions (included in global cache stats).
    pub fn approx_bytes(&self) -> u64 {
        let guard = self.sessions.lock().unwrap();
        guard.values().map(|s| s.approx_bytes as u64).sum()
    }

    pub fn clear(&self) {
        self.sessions.lock().unwrap().clear();
    }

    pub fn get_cached_page(
        &self,
        user_scope: &str,
        session_id: &str,
        page: usize,
    ) -> Option<FssSearchResponse> {
        let mut guard = self.sessions.lock().unwrap();
        let now_ms = now();
        let sess = guard.get_mut(session_id)?;
        if sess.user_scope != user_scope || now_ms.saturating_sub(sess.last_accessed) > SESSION_TTL_MS {
            return None;
        }
        sess.last_accessed = now_ms;
        let mut resp = sess.pages.get(&page)?.clone();
        resp.from_cache = true;
        Some(resp)
    }

    pub fn get_latest_session(&self, user_scope: &str, session_id: &str) -> Option<FssSearchResponse> {
        let mut guard = self.sessions.lock().unwrap();
        let now_ms = now();
        let sess = guard.get_mut(session_id)?;
        if sess.user_scope != user_scope || now_ms.saturating_sub(sess.last_accessed) > SESSION_TTL_MS {
            return None;
        }
        sess.last_accessed = now_ms;
        let max_page = sess.pages.keys().copied().max().unwrap_or(1);
        let mut resp = sess.pages.get(&max_page)?.clone();
        resp.from_cache = true;
        Some(resp)
    }

    fn prune_locked(map: &mut HashMap<String, CachedSession>, now_ms: u64) {
        map.retain(|_, s| now_ms.saturating_sub(s.last_accessed) <= SESSION_TTL_MS);
        while map.len() >= MAX_SESSIONS {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, s)| s.last_accessed)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

/// Reads user's FSS search settings from `config.json["search"]` with clean defaults.
pub fn saved_fss_settings(cfg: &serde_json::Value) -> serde_json::Value {
    let s = &cfg["search"];
    let mode = match s["mode"].as_str() {
        Some("legacy") => "legacy",
        _ => "federated",
    };
    let default_excluded: Vec<String> = s["defaultExcludedCategories"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_else(|| vec!["cosplay".into(), "misc".into(), "image_set".into()]);
    let unknown_policy = match s["unknownCategoryPolicy"].as_str() {
        Some("include") => "include",
        Some("separate") => "separate",
        _ => "exclude",
    };
    let mut weights: RankingWeights =
        serde_json::from_value(s["rankingWeights"].clone()).unwrap_or_default();
    if (
        weights.cover_visual_style,
        weights.other_tag_combo,
        weights.author_preference,
        weights.bayesian_quality,
    ) == (0.20, 0.15, 0.15, 0.10)
        && weights.target_tag_fit == 0.30
        && weights.language_reading_cost == 0.10
    {
        weights = RankingWeights::default();
    }
    let mut rec_weights: RecommendationWeights =
        serde_json::from_value(s["recommendationWeights"].clone()).unwrap_or_default();
    if rec_weights.bayesian_quality == 0.15
        && rec_weights.exploration_value == 0.05
        && rec_weights.tag_combo_preference == 0.35
    {
        rec_weights = RecommendationWeights::default();
    }
    let admission = super::admission::settings(&s["admission"]);
    let rate = admission["rate"].as_f64().unwrap_or(0.01);
    let exploration = ExplorationRatios {
        high_relevance: 1. - rate,
        recent: rate / 2.,
        long_tail: rate / 2.,
    };
    let personalization = s["personalizationEnabled"].as_bool().unwrap_or(true);
    let decay_alpha = s["decayAlpha"]
        .as_f64()
        .filter(|v| v.is_finite() && (0.0..=0.75).contains(v))
        .unwrap_or(0.35);
    let decay_tau_days = s["decayTauDays"]
        .as_f64()
        .filter(|v| v.is_finite() && (1.0..=365.0).contains(v))
        .unwrap_or(30.0);
    let max_concurrency = s["maxConcurrency"]
        .as_u64()
        .filter(|v| (1..=8).contains(v))
        .unwrap_or(3);
    let cover_match_threshold = s["coverMatchThreshold"]
        .as_f64()
        .filter(|v| v.is_finite() && (0.50..=0.99).contains(v))
        .unwrap_or(crate::gallery_index::fingerprint::DEFAULT_COVER_MATCH_THRESHOLD);

    serde_json::json!({
        "mode": mode,
        "defaultExcludedCategories": default_excluded,
        "unknownCategoryPolicy": unknown_policy,
        "rankingWeights": weights,
        "recommendationWeights": rec_weights,
        "admission": admission,
        "exploration": exploration,
        "personalizationEnabled": personalization,
        "decayAlpha": decay_alpha,
        "decayTauDays": decay_tau_days,
        "maxConcurrency": max_concurrency,
        "coverMatchThreshold": cover_match_threshold,
    })
}

fn is_exact_title_or_id_query(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with('"') && t.ends_with('"') && t.len() >= 4 {
        return true;
    }
    if t.chars().all(|c| c.is_ascii_digit()) && t.len() >= 4 {
        return true;
    }
    false
}

/// Runs the complete 10-step Federated Search System pipeline.
pub async fn run_fss_search(
    app: &App,
    user: Option<&str>,
    allowed_sites: &[String],
    req: FssSearchRequest,
) -> Result<FssSearchResponse> {
    let start = Instant::now();
    let user_scope = user.unwrap_or("admin").to_owned();
    let page = req.page.max(1);
    let page_size = req.page_size.clamp(6, 60);

    // Return cached session page immediately unless force_refresh is requested!
    if !req.force_refresh
        && let Some(ref sid) = req.session_id
        && let Some(cached) = app.search_sessions.get_cached_page(&user_scope, sid, page)
    {
        return Ok(cached);
    }

    let cfg = app.config();
    let fss_cfg = saved_fss_settings(&cfg);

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

    // Retrieve existing cursor & emitted Work IDs when paginating an existing session
    let (session_id, incoming_cursor, mut emitted_work_ids, mut budget, mut pending_recall, mut tiers, mut overflow) = {
        let guard = app.search_sessions.sessions.lock().unwrap();
        if let Some(ref sid) = req.session_id
            && !req.force_refresh
            && let Some(existing) = guard.get(sid)
            && existing.user_scope == user_scope
        {
            (
                sid.clone(),
                existing.cursor.clone(),
                existing.emitted_work_ids.clone(),
                existing.budget,
                existing.pending_recall.clone(),
                existing.tiers.clone(),
                existing.overflow.clone(),
            )
        } else {
            (
                format!("fss_{}_{}", now(), uuid::Uuid::new_v4().simple()),
                FederatedCursor::new(),
                HashSet::new(),
                super::admission::Budget::default(),
                HashMap::new(),
                super::admission::SearchTiers::default(),
                Default::default(),
            )
        }
    };

    let explicit_timeout = req.timeout_ms.is_some();
    let timeout = Duration::from_millis(req.timeout_ms.unwrap_or(15_000).clamp(1_500, 30_000));

    // Step 1-4: Plan per-provider queries (UTD + Stage-1 UCM pushdown) & recall concurrently
    let active = target_providers.iter().filter(|pid| {
        !matches!(incoming_cursor.cursors.get(*pid), Some(None))
    });
    let recall_tasks = active.map(|pid| {
        let app = app.clone();
        let pid = pid.clone();
        let query_str = req.query.clone();
        let cat_filter = req.categories.clone();
        let cursor_opt = incoming_cursor.get(&pid).map(ToOwned::to_owned);
        let pending = pending_recall.remove(&pid);
        let sort_mode = req.sort_mode;
        async move {
            let p_start = Instant::now();
            let Some(caps) = app.providers.capabilities(&pid) else {
                return (
                    pid.clone(),
                    None,
                    None,
                    Vec::new(),
                    None,
                    p_start.elapsed().as_millis() as u64,
                    Vec::new(),
                    Some(ProviderError::new(&pid, ProviderErrorKind::NotFound, 404, "站点未安装")),
                );
            };

            let budget = SearchBudget::default();
            let opt_plan = if !query_str.trim().is_empty() {
                optimize_query_plan(&app.utd, &app.provider_stats, &pid, &caps.search, &query_str, "auto", &budget).ok()
            } else {
                None
            };
            let opt_report = opt_plan.as_ref().map(|o| o.report.clone());
            let plan: Option<ProviderQueryPlan> = opt_plan.map(|o| o.plan);
            let limitations = plan
                .as_ref()
                .map(|p| p.limitations.clone())
                .unwrap_or_default();

            if let Some((cards, cursor)) = pending {
                return (pid, plan, opt_report, cards, cursor, 0, limitations, None);
            }
            let pushdown = plan_native_category_pushdown(&caps.catalog, &cat_filter);

            // Build 1..N recall queries (multiple if single-category provider needs multiple include branches!)
            let branch_cat_vals: Vec<Option<String>> = if pushdown.branch_values.is_empty() {
                vec![None]
            } else {
                pushdown.branch_values.into_iter().map(Some).collect()
            };

            let mut recalled: Vec<GallerySummary> = Vec::new();
            let mut seen_gids = HashSet::new();
            let mut next_cur: Option<String> = None;
            let mut first_err: Option<ProviderError> = None;

            let branch_count = plan.as_ref().map(|p| p.branches.len()).unwrap_or(1);
            let effective_timeout = if !explicit_timeout && branch_count > 1 {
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
                    if let Some(v) = sort_c {
                        raw.insert("sort".into(), v);
                    }
                    let sq = SearchQuery::for_discovery(raw);
                    tokio::time::timeout(
                        effective_timeout + Duration::from_secs(2),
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

            for res in join_all(branch_futs).await {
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

            let latency = p_start.elapsed().as_millis() as u64;
            app.provider_stats
                .record_request(&pid, latency, first_err.is_none(), false);
            if let Some(ref p) = plan
                && p.resolved_tags.len() == 1
            {
                app.provider_stats.record_tag_result_count(
                    &pid,
                    &p.resolved_tags[0].raw,
                    recalled.len() as u64,
                );
            }
            (pid, plan, opt_report, recalled, next_cur, latency, limitations, first_err)
        }
    });

    let recalled_batches = join_all(recall_tasks).await;

    // Step 5 & 6: Stage-2 UCM category check + Tri-state tag filtering + budgeted enrichment
    // Run per-provider enrichment concurrently across all recalled providers!
    let mut next_cursor = incoming_cursor;
    let exact_query = is_exact_title_or_id_query(&req.query);
    let enrich_futs = recalled_batches.into_iter().map(
        |(pid, plan, opt_report, mut galleries, mut next_cur, latency, limitations, err)| {
            let app_c = app.clone();
            let categories_c = req.categories.clone();
            let pending_tail = if !exact_query {
                super::filtering::split_metric_batch(&mut galleries, &mut next_cur)
            } else {
                None
            };
            async move {
                let recalled_count = galleries.len();
                if let Some(ref e) = err
                    && galleries.is_empty()
                {
                    return (
                        pid.clone(),
                        pending_tail,
                        next_cur,
                        true,
                        0usize,
                        FssProviderStatus {
                            provider_id: pid,
                            ok: false,
                            recalled: 0,
                            admitted: 0,
                            possible: 0,
                            rejected: 0,
                            latency_ms: latency,
                            limitations,
                            next_cursor: None,
                            optimization: opt_report,
                            error: Some(e.clone()),
                        },
                        Vec::new(),
                        Vec::new(),
                    );
                }

                let caps = app_c.providers.capabilities(&pid);
                let strict_native = caps
                    .as_ref()
                    .and_then(|c| c.search.tag_search.as_ref())
                    .is_some_and(|ts| {
                        ts.search_type == TagSearchType::Specified && ts.operators.include_namespace
                    });
                let resolved_tags = plan
                    .as_ref()
                    .map(|p| p.resolved_tags.as_slice())
                    .unwrap_or(&[]);

                let mut needs_enrich = vec![false; galleries.len()];
                for (i, g) in galleries.iter().enumerate() {
                    let cat_res = resolve_gallery_category(g, caps.as_ref().map(|c| &c.catalog));
                    let cat_dec = evaluate_category_filter_for_provider(
                        caps.as_ref().map(|c| &c.catalog),
                        &cat_res,
                        &categories_c,
                    );
                    let tag_ev =
                        evaluate_candidate_tags(&app_c.utd, g, resolved_tags, strict_native);
                    if tag_ev.needs_enrichment
                        || (!exact_query && super::filtering::needs_metric(g))
                        || (cat_res.is_unknown()
                            && !categories_c.is_empty()
                            && cat_dec != CategoryDecision::Pass)
                    {
                        needs_enrich[i] = true;
                    }
                }

                let mut enriched = 0usize;
                if needs_enrich.iter().any(|&b| b) {
                    let (enrich_max, enrich_ms) = if strict_native {
                        (4, 2500)
                    } else {
                        (super::filtering::METRIC_BATCH, 5500)
                    };
                    enriched = enrich_candidates_budgeted(
                        &app_c,
                        &mut galleries,
                        &needs_enrich,
                        enrich_max,
                        Duration::from_millis(enrich_ms),
                    )
                    .await;
                }

                let mut admitted = 0usize;
                let mut possible = 0usize;
                let mut rejected = 0usize;
                let mut conf_out = Vec::new();
                let mut poss_out = Vec::new();

                for g in galleries {
                    let cat_res = resolve_gallery_category(&g, caps.as_ref().map(|c| &c.catalog));
                    let cat_dec = evaluate_category_filter_for_provider(
                        caps.as_ref().map(|c| &c.catalog),
                        &cat_res,
                        &categories_c,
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

                    let tag_ev =
                        evaluate_candidate_tags(&app_c.utd, &g, resolved_tags, strict_native);
                    match (cat_dec, tag_ev.bucket) {
                        (_, AdmissionBucket::Rejected) => {
                            rejected += 1;
                        }
                        (CategoryDecision::Pass, AdmissionBucket::Confirmed) => {
                            admitted += 1;
                            conf_out.push((g, canon_strs, tag_ev.tag_relevance_score));
                        }
                        (CategoryDecision::NeedsVerification, _) | (_, AdmissionBucket::Possible) => {
                            if categories_c.unknown_policy == UnknownCategoryPolicy::Exclude
                                && cat_res.is_unknown()
                                && !categories_c.is_empty()
                            {
                                rejected += 1;
                            } else {
                                possible += 1;
                                poss_out.push((g, canon_strs, tag_ev.tag_relevance_score));
                            }
                        }
                        _ => {
                            rejected += 1;
                        }
                    }
                }

                let had_err = err.is_some();
                let status = FssProviderStatus {
                    provider_id: pid.clone(),
                    ok: err.is_none() || admitted > 0 || possible > 0,
                    recalled: recalled_count,
                    admitted,
                    possible,
                    rejected,
                    latency_ms: latency,
                    limitations,
                    next_cursor: next_cur.clone(),
                    optimization: opt_report,
                    error: err,
                };
                (
                    pid,
                    pending_tail,
                    next_cur,
                    had_err,
                    enriched,
                    status,
                    conf_out,
                    poss_out,
                )
            }
        },
    );

    let enriched_results = join_all(enrich_futs).await;
    let mut provider_statuses = Vec::with_capacity(enriched_results.len());
    let mut confirmed_raw: Vec<(GallerySummary, Vec<String>, f64)> = Vec::new();
    let mut possible_raw: Vec<(GallerySummary, Vec<String>, f64)> = Vec::new();
    let mut total_enriched = 0usize;

    for (pid, pending_tail, next_cur, had_err, enriched, status, conf_out, poss_out) in
        enriched_results
    {
        if let Some(tail) = pending_tail {
            pending_recall.insert(pid.clone(), tail);
        }
        tiers.failed |= had_err;
        next_cursor.set(&pid, next_cur);
        total_enriched += enriched;
        provider_statuses.push(status);
        confirmed_raw.extend(conf_out);
        possible_raw.extend(poss_out);
    }

    // Build history & local download lookup sets for work badge annotations
    let read_keys = collect_read_gallery_keys(app, user);
    let download_titles = collect_download_title_keys(app);

    // Step 7: Aggregate confirmed & possible candidates separately via UGI
    // (preserving per-gallery categories and never mixing unconfirmed into confirmed!)
    let confirmed_score_map: HashMap<(String, String), f64> = confirmed_raw
        .iter()
        .map(|(g, _, s)| ((g.provider_id.clone(), g.gid.clone()), *s))
        .collect();
    let confirmed_input: Vec<(GallerySummary, Vec<String>, Option<String>)> = confirmed_raw
        .into_iter()
        .map(|(g, cats, _)| (g, cats, None))
        .collect();
    let confirmed_clusters = app.ugi.aggregate_candidates(&app.utd, &confirmed_input);

    let possible_score_map: HashMap<(String, String), f64> = possible_raw
        .iter()
        .map(|(g, _, s)| ((g.provider_id.clone(), g.gid.clone()), *s))
        .collect();
    let possible_input: Vec<(GallerySummary, Vec<String>, Option<String>)> = possible_raw
        .into_iter()
        .map(|(g, cats, _)| (g, cats, None))
        .collect();
    let possible_clusters = app.ugi.aggregate_candidates(&app.utd, &possible_input);

    let ranking_cfg = RankingConfig {
        weights: serde_json::from_value(fss_cfg["rankingWeights"].clone()).unwrap_or_default(),
        recommendation_weights: serde_json::from_value(fss_cfg["recommendationWeights"].clone())
            .unwrap_or_default(),
        exploration: serde_json::from_value(fss_cfg["exploration"].clone()).unwrap_or_default(),
        sort_mode: req.sort_mode,
        ranking_mode: RankingMode::Search,
        stage: RankingStage::Full,
        personalization_enabled: fss_cfg["personalizationEnabled"].as_bool().unwrap_or(true),
        decay_alpha: fss_cfg["decayAlpha"].as_f64().unwrap_or(0.35),
        decay_tau_days: fss_cfg["decayTauDays"].as_f64().unwrap_or(30.0),
        exact_title_query: is_exact_title_or_id_query(&req.query),
        max_top_popular_ratio: 0.45,
        mmr_lambda: 0.78,
    };

    let user_profile = app.preferences.get_profile(&user_scope);
    let user_signals = derive_user_signals(app, user);

    let build_rankables = |clusters: Vec<UgiWorkCluster>,
                           score_map: &HashMap<(String, String), f64>,
                           match_label: &str|
     -> Vec<RankableWork> {
        clusters
            .into_iter()
            .filter(|cl| !emitted_work_ids.contains(&cl.work_id))
            .filter_map(|cl| {
                let rep = &cl.representative;
                let key = (rep.provider_id.clone(), rep.gid.clone());
                let base_tag_rel = score_map.get(&key).copied().unwrap_or(0.8);
                let tag_eval =
                    evaluate_tag_fit(&app.utd, &user_profile, &user_signals, &cl, base_tag_rel, &[]);
                let auth_eval =
                    evaluate_author_preference(&app.utd, &user_profile, &user_signals, &cl);
                if tag_eval.blocked || auth_eval.blocked {
                    return None;
                }
                let lang_eval = evaluate_language_and_reading_cost(&user_profile, &cl);
                let vis_eval = app
                    .preferences
                    .evaluate_visual_style(&user_scope, &user_profile, None);

                let pw = app.providers.search_weight(&cfg, &rep.provider_id);
                let exp = app.exposure.get(&user_scope, &cl.work_id);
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
                    tag_match_status: match_label.to_owned(),
                })
            })
            .collect()
    };

    let now_ms = now();
    let exact = ranking_cfg.exact_title_query;
    let confirmed = tiers.collect(
        build_rankables(confirmed_clusters, &confirmed_score_map, "confirmed"), &cfg, exact,
    );
    let possible = tiers.collect(
        build_rankables(possible_clusters, &possible_score_map, "possible"), &cfg, exact,
    );
    let mut confirmed_ranked = rank_works(confirmed, now_ms, &ranking_cfg);
    let mut possible_ranked = rank_works(possible, now_ms, &ranking_cfg);
    if !ranking_cfg.exact_title_query {
        let mut policy = fss_cfg["admission"].clone();
        policy["timeoutMs"] = serde_json::json!(req.timeout_ms.unwrap_or(15000).clamp(1500, 30000));
        let p = &policy;
        loop {
            for (queue, batch) in overflow.iter_mut().zip([&mut confirmed_ranked, &mut possible_ranked]) {
                queue.extend(batch.drain(..));
                let mut seen = HashSet::new();
                queue.retain(|w| !emitted_work_ids.contains(&w.cluster.work_id) && seen.insert(w.cluster.work_id.clone()));
                while batch.len() < page_size {
                    let n = (page_size - batch.len()).min(queue.len());
                    let mut chunk: Vec<_> = queue.drain(..n).collect();
                    if chunk.is_empty() {
                        break;
                    }
                    super::admission::inspect(app, &mut chunk, p).await;
                    for item in chunk {
                        if batch.len() < page_size && budget.accept(&item, p) {
                            batch.push(item);
                        }
                    }
                }
            }
            // A populated tier may still have zero hits after deduplication or cover checks.
            let buffered = !confirmed_ranked.is_empty() || !possible_ranked.is_empty()
                || overflow.iter().any(|q| !q.is_empty());
            let next = tiers.take(next_cursor.has_more(), buffered, page_size, &ranking_cfg);
            if next.is_empty() {
                break;
            }
            (confirmed_ranked, possible_ranked) = next.into_iter()
                .partition(|w| w.tag_match_status == "confirmed");
        }
    }
    confirmed_ranked.truncate(page_size);
    possible_ranked.truncate(page_size);

    for item in confirmed_ranked.iter().chain(&possible_ranked) {
        emitted_work_ids.insert(item.cluster.work_id.clone());
    }

    super::admission::first(start.elapsed().as_millis() as u64);
    let response = FssSearchResponse {
        session_id: session_id.clone(),
        status: "completed".into(),
        mode: "federated".into(),
        query: req.query.clone(),
        sort_mode: req.sort_mode,
        page,
        admission_tier: tiers.level,
        has_more: next_cursor.has_more() || tiers.has_more() || overflow.iter().any(|q| !q.is_empty()),
        utd_version: app.utd.meta().map(|m| m.version),
        confirmed: confirmed_ranked,
        possible_matches: possible_ranked,
        providers: provider_statuses,
        enriched_count: total_enriched,
        latency_ms: start.elapsed().as_millis() as u64,
        from_cache: false,
    };

    // Persist session snapshot for instant back-navigation restore & stable pagination
    let approx = serde_json::to_vec(&response).map(|v| v.len()).unwrap_or(2048);
    {
        let mut guard = app.search_sessions.sessions.lock().unwrap();
        SearchSessionStore::prune_locked(&mut guard, now_ms);
        let entry = guard.entry(session_id).or_insert_with(|| CachedSession {
            session_id: response.session_id.clone(),
            user_scope: user_scope.clone(),
            created_at: now_ms,
            last_accessed: now_ms,
            utd_version: response.utd_version.clone(),
            query: req.query,
            providers: target_providers,
            categories: req.categories,
            sort_mode: req.sort_mode,
            tiers: Default::default(),
            overflow: Default::default(),
            cursor: next_cursor.clone(),
            pending_recall: HashMap::new(),
            budget: Default::default(),
            emitted_work_ids: HashSet::new(),
            pages: HashMap::new(),
            approx_bytes: 0,
        });
        entry.last_accessed = now_ms;
        entry.tiers = tiers;
        entry.overflow = overflow;
        entry.cursor = next_cursor;
        entry.pending_recall = pending_recall;
        entry.budget = budget;
        entry.emitted_work_ids = emitted_work_ids;
        entry.pages.insert(page, response.clone());
        entry.approx_bytes = entry.approx_bytes.saturating_add(approx);
    }

    Ok(response)
}

fn collect_read_gallery_keys(app: &App, user: Option<&str>) -> HashSet<(String, String)> {
    let mut set = HashSet::new();
    let val = match user {
        Some(id) => crate::users::read_record(app, id, "history", serde_json::json!({"entries":[]}))
            .unwrap_or_else(|_| serde_json::json!({"entries":[]})),
        None => app.history.lock().unwrap().clone(),
    };
    for e in val["entries"].as_array().into_iter().flatten() {
        if let (Some(site), Some(gid)) = (e["site"].as_str(), e["gid"].as_str()) {
            set.insert((site.to_owned(), gid.to_owned()));
        }
    }
    set
}

fn collect_download_title_keys(app: &App) -> HashSet<String> {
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
