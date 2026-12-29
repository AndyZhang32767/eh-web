//! Unified search layer owned by the core application.
//!
//! Search query normalization, UTD-backed query planning (`specified` / `detailed` / `fuzzy`),
//! generic concurrent branch scheduling, intra-provider fusion, per-provider cursors,
//! ranking weights, Weighted Reciprocal Rank Fusion (WRRF), and federated search
//! orchestration all live here—never inside individual Providers.

pub mod categories;
pub mod exposure;
pub mod federated;
pub mod filtering;
pub mod history_import;
pub mod optimizer;
pub mod pagination;
pub mod planner;
pub mod preferences;
pub mod priority;
pub mod profile_viz;
pub mod query;
pub mod ranking;
pub mod recommendation;
pub mod admission;
pub mod relevance;
pub mod scheduler;
pub mod session;
pub mod streaming;
pub mod tag_normalize;
pub mod user_profile;

pub use categories::{
    CanonicalCategory, CategoryDecision, CategoryFilter, ResolvedCategory, UnknownCategoryPolicy,
    evaluate_category_filter, evaluate_category_filter_for_provider,
    plan_native_category_pushdown, resolve_gallery_category,
};
pub use exposure::{ExposureRecord, ExposureService, decay_penalty_factor};
pub use federated::{FederatedRequest, FederatedResponse, ProviderSearchOutcome, search_federated};
pub use filtering::{
    AdmissionBucket, CandidateEvaluation, ConceptMatchResult, MatchEvidenceTier, MatchState,
    evaluate_candidate_tags,
};
pub use optimizer::{
    OptimizedQueryPlan, ProviderStatsTracker, QueryOptimizationReport, SearchBudget,
    estimate_tag_selectivity, optimize_query_plan,
};
pub use pagination::FederatedCursor;
pub use planner::{
    ProviderQueryPlan, QueryOperator, ResolvedTag, SearchBranch, SearchBranchCursor,
    effective_tag_search, plan_query,
};
pub use preferences::{
    AuthorPreferenceEvaluation, DerivedUserSignals, LanguageReadingCostEvaluation,
    NoopVisualStyleAnalyzer, PreferenceService, TagFitEvaluation, UserPreferenceProfile,
    VisualStyleAnalyzer, VisualStyleEvaluation, derive_user_signals, evaluate_author_preference,
    evaluate_language_and_reading_cost, evaluate_tag_fit,
};
pub use priority::{HighPriorityGuard, TaskPriority, TaskPriorityCoordinator};
pub use query::NormalizedQuery;
pub use ranking::{RankedItem, WrrfConfig, fuse_weighted_rrf};
pub use recommendation::{
    PublishBatchOutcome, RecQueryHistoryEntry, RecUserQueueState, RecallChannelBudgets,
    RecommendationService, RecommendationSettings, RecommendationSnapshot,
    RecommendationTaskStatus, accumulate_and_publish_hits, append_batch_to_queue,
    compute_next_scheduled_unix_ms, count_due_schedule_slots, normalize_schedule_times,
    refresh_recommendations, saved_recommendation_settings, spawn_recommendation_daemon,
};
pub use profile_viz::{
    InterestHistorySnapshot, PcaProjectionBasis, ProfileVisualizationResponse, SampleImpactRecord,
    align_pca_procrustes, build_history_snapshot, build_profile_visualization, compute_centroid_384d,
    fit_pca_basis,
};
pub use history_import::{
    CachedGalleryMeta, FailedHistoryItem, HistoryImportManager, HistoryImportStatus,
    QueuedHistoryItem, normalize_history_entries, repair_user_profile_tags,
    stable_history_event_id,
};
pub use tag_normalize::{
    ResolvedEhTag, is_invalid_tag_token, parse_provider_tags_value, resolve_tag_to_eh,
    sanitize_tag_list, tags_need_repair_or_backfill,
};
pub use user_profile::{
    BackfillApplyOutcome, CtrStats, CtrWindowSummary, DriftCounterVector, DynamicUserProfile,
    DynamicUserProfileService, EnrichedTagPatch, ExplicitFeedbackEvent, FeedbackSample,
    FeedbackSourceReliability, HistoricalProfileSeedItem, HomeTelemetryBatch, InterestCounters,
    ProfileStatusSummary, ProfileTuningConfig, ReadingProgressEvent, ReadingScoreOutcome,
    RecommendationMode, StandardizedTagBundle, TagRepairReport, TagRepairTarget, TelemetryWorkRef,
    VisualCenter, compute_reading_interest_score, is_valid_compatible_embedding,
    standardize_tags_with_utd,
};
pub use relevance::{
    ExplorationRatios, RankableWork, RankedWorkResult, RankingConfig, RankingMode, RankingStage,
    RankingWeights, RecommendationWeights, ScoreBreakdown, SortMode, bayesian_quality_score,
    mmr_rerank, normalize_provider_popularities, rank_works,
};
pub use scheduler::{
    BranchExecutionState, BranchFetchError, FusedBranchResult, MultiBranchCursor, SchedulerConfig,
    SearchScheduler, fuse_branch_outcomes,
};
pub use session::{
    FssProviderStatus, FssSearchRequest, FssSearchResponse, SearchSessionStore, run_fss_search,
    saved_fss_settings,
};
pub use streaming::{
    LiveStreamSession, STREAM_PROTOCOL_VERSION, SearchStreamEvent, StreamMetrics,
    StreamSessionSnapshot, StreamingSearchStore, request_more_results, sse_stream_response,
    start_streaming_search,
};

use crate::models::{SearchQuery, SearchResult};
use crate::{App, Result};
use serde_json::json;
use std::time::Duration;

pub(crate) fn sanitize_scope(scope: &str) -> String {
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

/// Executes a provider search through the unified UTD query planner and concurrent
/// multi-branch scheduler whenever a search query is present.
///
/// - Single-branch plans run directly on the target provider with the planned native query.
/// - Multi-branch plans (e.g. `fuzzy` multi-synonym expansion, `specified` 1->N without native OR,
///   or multi-branch pagination cursors `mb:...`) run through `app.scheduler` and fuse/deduplicate
///   intra-provider results BEFORE returning a single `SearchResult` (so WRRF never inflates weight).
pub async fn execute_planned_search(
    app: &App,
    provider_id: &str,
    query: &SearchQuery,
    source_site: &str,
) -> Result<SearchResult> {
    execute_planned_search_with_deadline(app, provider_id, query, source_site, None).await
}

/// Same as `execute_planned_search`, with an optional soft deadline so multi-branch providers
/// (like JM Cartesian fuzzy expansion) cancel straggling branches gracefully and STILL fuse
/// and return all branches that already completed before the deadline!
pub async fn execute_planned_search_with_deadline(
    app: &App,
    provider_id: &str,
    query: &SearchQuery,
    source_site: &str,
    deadline: Option<Duration>,
) -> Result<SearchResult> {
    let explicit_mode = query.raw.get("mode").map(String::as_str);
    let global_legacy = app.config()["search"]["mode"].as_str() == Some("legacy");
    if explicit_mode == Some("legacy") || (explicit_mode.is_none() && global_legacy) {
        return app.providers.search(app, provider_id, query).await;
    }

    let kind = query.raw.get("type").map(String::as_str).unwrap_or("");
    let raw_search = query
        .raw
        .get("search")
        .map(String::as_str)
        .unwrap_or("")
        .trim();
    let raw_tag = query
        .raw
        .get("tag")
        .map(String::as_str)
        .unwrap_or("")
        .trim();

    let effective_input = if !raw_search.is_empty() {
        raw_search
    } else if kind == "tag" && !raw_tag.is_empty() {
        raw_tag
    } else {
        ""
    };

    if effective_input.is_empty() || matches!(kind, "popular" | "watched" | "favorites") {
        return app.providers.search(app, provider_id, query).await;
    }

    let Some(caps) = app.providers.capabilities(provider_id) else {
        return app.providers.search(app, provider_id, query).await;
    };

    // Only plan with UTD when UTD is loaded OR the provider explicitly uses `detailed`/`fuzzy`.
    let has_explicit_mode = caps.search.tag_search.is_some();
    if !app.utd.is_loaded() && !has_explicit_mode {
        return app.providers.search(app, provider_id, query).await;
    }

    let plan = plan_query(&app.utd, provider_id, &caps.search, effective_input, source_site)?;
    let incoming_multi = query
        .raw
        .get("next")
        .and_then(|s| MultiBranchCursor::decode(s));

    if plan.branches.len() <= 1 && incoming_multi.is_none() {
        let mut adjusted = query.clone();
        // Auto-apply extracted advanced search parameters (e.g. NH `countries` / HT `lang`)
        for (k, v) in &plan.advanced_params {
            adjusted.raw.entry(k.clone()).or_insert_with(|| v.clone());
        }
        if let Some(branch) = plan.branches.first() {
            let rewritten = !branch.native_query.is_empty()
                && (app.utd.is_loaded()
                    || plan.mode != crate::providers::capabilities::TagSearchType::Specified);
            let stripped_to_empty = branch.native_query.is_empty()
                && (!plan.advanced_params.is_empty() || !plan.limitations.is_empty());
            if rewritten || stripped_to_empty {
                adjusted.raw.insert("search".into(), branch.native_query.clone());
                adjusted.raw.insert("_utd_planned".into(), "1".into());
                adjusted.text = branch.native_query.clone();
            }
        }
        let mut res = app.providers.search(app, provider_id, &adjusted).await?;
        if !plan.limitations.is_empty() {
            res.extra
                .insert("limitations".into(), json!(plan.limitations));
        }
        return Ok(res);
    }

    // Multi-branch concurrent execution via centralized `SearchScheduler`.
    let (ts, _) = effective_tag_search(provider_id, &caps.search);
    let user_max_conc = app.config()["search"]["maxConcurrency"]
        .as_u64()
        .unwrap_or(4)
        .clamp(1, 8) as usize;
    let mut cfg = SchedulerConfig::default();
    cfg.max_concurrency = user_max_conc;
    cfg.min_interval = Duration::from_millis(200);
    if let Some(ref c) = ts.concurrency {
        cfg.max_concurrency = c.max_concurrency.max(user_max_conc).clamp(1, 8);
        cfg.min_interval = Duration::from_millis(c.min_interval_ms.min(250));
        cfg.timeout = Duration::from_millis(c.timeout_ms.clamp(2000, 60_000));
    }
    // Respect stricter upstream rate limit declared on NetworkCapabilities.
    if let Some(rps) = caps.network.rate_limit_per_sec
        && rps > 0.0
    {
        let upstream_interval = Duration::from_secs_f32(1.0 / rps);
        if upstream_interval > cfg.min_interval {
            cfg.min_interval = upstream_interval;
        }
    }

    // Soft deadline cancellation: fires slightly before outer timeout so completed branches are fused!
    let cancel_rx = deadline.map(|d| {
        let (tx, rx) = tokio::sync::watch::channel(false);
        let soft = d.saturating_sub(Duration::from_millis(700)).max(Duration::from_secs(2));
        tokio::spawn(async move {
            tokio::time::sleep(soft).await;
            let _ = tx.send(true);
        });
        rx
    });

    let mut base_query = query.clone();
    for (k, v) in &plan.advanced_params {
        base_query.raw.entry(k.clone()).or_insert_with(|| v.clone());
    }
    let app_clone = app.clone();
    let pid_owned = provider_id.to_owned();
    let fused = app
        .scheduler
        .execute_branches(
            provider_id,
            plan.branches,
            incoming_multi.as_ref(),
            cfg,
            cancel_rx,
            move |native_query, cursor| {
                let app = app_clone.clone();
                let pid = pid_owned.clone();
                let mut q = base_query.clone();
                q.raw.insert("search".into(), native_query.clone());
                q.raw.insert("_utd_planned".into(), "1".into());
                q.text = native_query;
                q.raw.remove("prev");
                if let Some(c) = cursor {
                    q.raw.insert("next".into(), c);
                } else {
                    q.raw.remove("next");
                }
                async move {
                    app.providers
                        .search(&app, &pid, &q)
                        .await
                        .map_err(|e| BranchFetchError::from_http_error(&e))
                }
            },
        )
        .await?;

    let mut result = fused.result;
    if !plan.limitations.is_empty() {
        result
            .extra
            .insert("limitations".into(), json!(plan.limitations));
    }
    Ok(result)
}
