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

/// Executes a provider search using canonical EH query format.
///
/// The host normalizes user input into standard EH syntax once, and dispatches that
/// EH-format query directly to each module (for dynamic plugins, `DynamicPluginProvider`
/// also attaches UTD `native` rows looked up by the plugin's declared `shortName`).
/// Each module converts the EH format into its own native query syntax and executes
/// any multi-branch concurrency internally.
pub async fn execute_planned_search(
    app: &App,
    provider_id: &str,
    query: &SearchQuery,
    source_site: &str,
) -> Result<SearchResult> {
    execute_planned_search_with_deadline(app, provider_id, query, source_site, None).await
}

/// Same as `execute_planned_search`, keeping the deadline parameter for callers.
pub async fn execute_planned_search_with_deadline(
    app: &App,
    provider_id: &str,
    query: &SearchQuery,
    _source_site: &str,
    _deadline: Option<Duration>,
) -> Result<SearchResult> {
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

    let eh_query = crate::tags::resolve(app, effective_input)
        .await
        .trim()
        .to_owned();
    let mut adjusted = query.clone();
    if !eh_query.is_empty() {
        adjusted.raw.insert("search".into(), eh_query.clone());
        adjusted.text = eh_query;
    }
    app.providers.search(app, provider_id, &adjusted).await
}
