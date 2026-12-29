//! Unified Ranking Engine, Cross-Site Normalization, Classic De-biasing, Preference Scoring,
//! and MMR Diversity Re-ranking (Sections 10, 11, 12, 30, 32.4).
//!
//! Updated default scoring weights (Section 30):
//!
//! **Search Mode (Section 30.1 — publish time is NOT a direct positive term!):**
//! - Target Tag Fit:             30%
//! - Cover Visual Style Pref:    20%
//! - Other Tag Combo Pref:       15%
//! - Author Preference:          15%
//! - Bayesian Work Quality:      10%
//! - Language & Reading Cost:    10%
//!
//! **Recommendation Mode (Section 30.2):**
//! - Cover Visual Style Pref:    25%
//! - Tag & Combo Preference:     25%
//! - Author Preference:          20%
//! - Bayesian Work Quality:      15%
//! - Language & Reading Cost:    10%
//! - Exploration Value:           5%
//!
//! Key guarantees:
//! - Publish time (`recency`) is NEVER added directly to default balanced scores;
//!   it is reserved for explicit `SortMode::Latest` and new-work exploration pools.
//! - Popularity is used strictly for recall & query-relative de-biasing, NOT raw score boosting.
//! - Missing metrics (including disabled visual models) use neutral prior + confidence-weighted
//!   redistribution so missing fields or disabled models NEVER incur an unfair penalty.
//! - Fast stage (`RankingStage::Fast`) and Full stage (`RankingStage::Full`) share the exact
//!   same scoring model & fields so Stage-1 first-paint items don't gain permanent load-order bias.
//! - Bayesian quality `Q = (nR + mC) / (n + m)` never fabricates voter counts `n`.

use crate::gallery_index::UgiWorkCluster;
use crate::search::exposure::{DEFAULT_ALPHA, DEFAULT_TAU_DAYS, ExposureRecord, decay_penalty_factor};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortMode {
    Balanced,
    Relevance,
    Latest,
    Quality,
    Explore,
}

impl Default for SortMode {
    fn default() -> Self {
        Self::Balanced
    }
}

impl SortMode {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "relevance" => Self::Relevance,
            "latest" | "newest" | "date" => Self::Latest,
            "quality" | "rating" => Self::Quality,
            "explore" | "discovery" => Self::Explore,
            _ => Self::Balanced,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RankingMode {
    Search,
    Recommendation,
}

impl Default for RankingMode {
    fn default() -> Self {
        Self::Search
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RankingStage {
    /// Stage 1: Fast first-paint ranking (skips heavy MMR & uses available metadata + neutral priors).
    Fast,
    /// Stage 2+: Full ranking with exposure decay, classic de-biasing, and MMR diversity re-ranking.
    Full,
}

impl Default for RankingStage {
    fn default() -> Self {
        Self::Full
    }
}

/// Section 30.1 default Search Mode weights (sum = 1.00; zero publish-time direct boost).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankingWeights {
    #[serde(default = "default_w_target_tag")]
    pub target_tag_fit: f64,
    #[serde(default = "default_w_visual")]
    pub cover_visual_style: f64,
    #[serde(default = "default_w_other_tag")]
    pub other_tag_combo: f64,
    #[serde(default = "default_w_author")]
    pub author_preference: f64,
    #[serde(default = "default_w_quality")]
    pub bayesian_quality: f64,
    #[serde(default = "default_w_lang_cost")]
    pub language_reading_cost: f64,
}

fn default_w_target_tag() -> f64 {
    0.30
}
fn default_w_visual() -> f64 {
    0.20
}
fn default_w_other_tag() -> f64 {
    0.15
}
fn default_w_author() -> f64 {
    0.15
}
fn default_w_quality() -> f64 {
    0.10
}
fn default_w_lang_cost() -> f64 {
    0.10
}

impl Default for RankingWeights {
    fn default() -> Self {
        Self {
            target_tag_fit: 0.30,
            cover_visual_style: 0.20,
            other_tag_combo: 0.15,
            author_preference: 0.15,
            bayesian_quality: 0.10,
            language_reading_cost: 0.10,
        }
    }
}

/// Section 9.2 default Recommendation Mode weights (sum = 1.00; zero publish-time direct boost):
/// Tag & Combo 35%, Visual Embedding 20%, Author 15%, Bayesian Quality 15%, Lang & Cost 10%, Explore 5%.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendationWeights {
    #[serde(default = "default_rw_visual")]
    pub cover_visual_style: f64,
    #[serde(default = "default_rw_tag_combo")]
    pub tag_combo_preference: f64,
    #[serde(default = "default_rw_author")]
    pub author_preference: f64,
    #[serde(default = "default_rw_quality")]
    pub bayesian_quality: f64,
    #[serde(default = "default_rw_lang_cost")]
    pub language_reading_cost: f64,
    #[serde(default = "default_rw_explore")]
    pub exploration_value: f64,
}

fn default_rw_visual() -> f64 {
    0.20
}
fn default_rw_tag_combo() -> f64 {
    0.35
}
fn default_rw_author() -> f64 {
    0.15
}
fn default_rw_quality() -> f64 {
    0.15
}
fn default_rw_lang_cost() -> f64 {
    0.10
}
fn default_rw_explore() -> f64 {
    0.05
}

impl Default for RecommendationWeights {
    fn default() -> Self {
        Self {
            cover_visual_style: 0.20,
            tag_combo_preference: 0.35,
            author_preference: 0.15,
            bayesian_quality: 0.15,
            language_reading_cost: 0.10,
            exploration_value: 0.05,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorationRatios {
    pub high_relevance: f64,
    pub recent: f64,
    pub long_tail: f64,
}

impl Default for ExplorationRatios {
    fn default() -> Self {
        Self {
            high_relevance: 0.60,
            recent: 0.20,
            long_tail: 0.20,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankingConfig {
    pub weights: RankingWeights,
    #[serde(default)]
    pub recommendation_weights: RecommendationWeights,
    pub exploration: ExplorationRatios,
    pub sort_mode: SortMode,
    #[serde(default)]
    pub ranking_mode: RankingMode,
    #[serde(default)]
    pub stage: RankingStage,
    pub personalization_enabled: bool,
    pub decay_alpha: f64,
    pub decay_tau_days: f64,
    /// Bypasses classic de-biasing & exploration mixing on exact title / direct ID queries.
    pub exact_title_query: bool,
    /// Maximum fraction of ultra-popular (>0.85 relative popularity) works on page 1 in Balanced/Explore.
    pub max_top_popular_ratio: f64,
    /// MMR relevance vs diversity lambda (default 0.78).
    #[serde(default = "default_mmr_lambda")]
    pub mmr_lambda: f64,
}

fn default_mmr_lambda() -> f64 {
    0.78
}

impl Default for RankingConfig {
    fn default() -> Self {
        Self {
            weights: RankingWeights::default(),
            recommendation_weights: RecommendationWeights::default(),
            exploration: ExplorationRatios::default(),
            sort_mode: SortMode::Balanced,
            ranking_mode: RankingMode::Search,
            stage: RankingStage::Full,
            personalization_enabled: true,
            decay_alpha: DEFAULT_ALPHA,
            decay_tau_days: DEFAULT_TAU_DAYS,
            exact_title_query: false,
            max_top_popular_ratio: 0.45,
            mmr_lambda: default_mmr_lambda(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreBreakdown {
    pub total: f64,
    pub tag_relevance: f64,
    pub visual_style: f64,
    pub visual_style_known: bool,
    pub other_tag_combo: f64,
    pub other_tag_combo_known: bool,
    pub author_preference: f64,
    pub author_preference_known: bool,
    pub quality: f64,
    pub quality_known: bool,
    pub language_reading_cost: f64,
    pub language_reading_cost_known: bool,
    pub exploration_value: f64,
    pub recency: f64,
    pub normalized_popularity: f64,
    pub popularity_known: bool,
    pub exposure_freshness: f64,
    pub classic_debias_factor: f64,
    pub pool: String,
    pub stage: RankingStage,
}

#[derive(Clone, Debug)]
pub struct RankableWork {
    pub cluster: UgiWorkCluster,
    pub tag_relevance: f64,
    /// Optional provider relevance WRRF signal (ONLY populated when provider sort has relevance semantics!).
    pub relevance_rank_signal: Option<f64>,
    pub provider_weight: f64,
    /// Optional visual style preference (neutral 0.5 / known=false when disabled).
    pub visual_style_score: Option<f64>,
    /// Optional auxiliary & combo tag preference (neutral 0.5 / known=false when absent).
    pub other_tag_combo_score: Option<f64>,
    /// Optional unified UTD author preference (neutral 0.5 / known=false when absent).
    pub author_pref_score: Option<f64>,
    /// Optional language & reading cost preference (neutral 0.5 / known=false when absent).
    pub language_cost_score: Option<f64>,
    /// Optional exploration value signal in `[0.0, 1.0]`.
    pub exploration_value: Option<f64>,
    /// Raw rating normalized to `[0.0, 5.0]`, plus actual voter count `n` ONLY when genuinely reported.
    pub raw_rating: Option<f64>,
    pub rating_count: Option<u64>,
    /// Raw popularity signal (favorites / views) from the representative provider.
    pub raw_popularity: Option<f64>,
    /// Published timestamp in Unix ms (if known).
    pub published_at_ms: Option<u64>,
    pub exposure: Option<ExposureRecord>,
    pub has_local_download: bool,
    pub is_read: bool,
    pub tag_match_status: String,
}

impl RankableWork {
    /// Convenience constructor with neutral defaults for optional preference signals.
    pub fn basic(cluster: UgiWorkCluster, tag_relevance: f64) -> Self {
        let raw_rating = cluster.representative.rating;
        let rating_count = cluster
            .representative
            .extra
            .get("ratingCount")
            .and_then(|v| v.as_u64());
        let raw_popularity = cluster
            .representative
            .extra
            .get("favorites")
            .and_then(|v| v.as_f64())
            .or_else(|| {
                cluster
                    .representative
                    .extra
                    .get("views")
                    .and_then(|v| v.as_f64())
            });
        let published_at_ms = cluster
            .representative
            .extra
            .get("postedAt")
            .and_then(|v| v.as_u64());
        Self {
            cluster,
            tag_relevance,
            relevance_rank_signal: None,
            provider_weight: 1.0,
            visual_style_score: None,
            other_tag_combo_score: None,
            author_pref_score: None,
            language_cost_score: None,
            exploration_value: None,
            raw_rating,
            rating_count,
            raw_popularity,
            published_at_ms,
            exposure: None,
            has_local_download: false,
            is_read: false,
            tag_match_status: "confirmed".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedWorkResult {
    pub cluster: UgiWorkCluster,
    pub score: ScoreBreakdown,
    pub has_local_download: bool,
    pub is_read: bool,
    pub tag_match_status: String,
}

/// Bayesian weighted average quality normalized to `[0.0, 1.0]`:
/// `Q = (n * R + m * C) / (n + m)` on a 5-star scale.
///
/// - Never fabricates `n` when a platform does not report rating count!
/// - When rating is absent, returns `(neutral_prior, false)`.
/// - When rating exists without voter count, shrinks conservatively toward prior `C` with `n_eff = 1.0`.
pub fn bayesian_quality_score(
    raw_rating: Option<f64>,
    rating_count: Option<u64>,
    prior_mean: f64,
    prior_weight_m: f64,
) -> (f64, bool) {
    let c = prior_mean.clamp(1.0, 5.0);
    let m = prior_weight_m.max(1.0);
    let neutral = (c / 5.0).clamp(0.0, 1.0);

    let Some(r) = raw_rating.filter(|v| v.is_finite() && *v > 0.0) else {
        return (neutral, false);
    };
    let clamped_r = r.clamp(0.0, 5.0);
    let (q, known) = match rating_count {
        Some(n) if n > 0 => {
            let nf = n as f64;
            ((nf * clamped_r + m * c) / (nf + m), true)
        }
        // Rating provided without explicit voter count: conservative shrinkage (never fabricate n!).
        _ => ((1.0 * clamped_r + m * c) / (1.0 + m), true),
    };
    ((q / 5.0).clamp(0.0, 1.0), known)
}

/// Intra-provider log-percentile popularity normalization in `[0.0, 1.0]`.
pub fn normalize_provider_popularities(works: &[RankableWork]) -> Vec<(f64, bool)> {
    let mut per_provider_logs: HashMap<&str, Vec<f64>> = HashMap::new();
    for w in works {
        if let Some(pop) = w.raw_popularity.filter(|v| v.is_finite() && *v >= 0.0) {
            per_provider_logs
                .entry(w.cluster.representative.provider_id.as_str())
                .or_default()
                .push((1.0 + pop).ln());
        }
    }
    for vals in per_provider_logs.values_mut() {
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    }

    works
        .iter()
        .map(|w| {
            let Some(pop) = w.raw_popularity.filter(|v| v.is_finite() && *v >= 0.0) else {
                return (0.5, false);
            };
            let log_v = (1.0 + pop).ln();
            let Some(sorted) = per_provider_logs.get(w.cluster.representative.provider_id.as_str())
            else {
                return (0.5, false);
            };
            if sorted.len() <= 1 {
                return (0.5, true);
            }
            let pos = sorted.partition_point(|x| *x < log_v);
            let pct = pos as f64 / (sorted.len() - 1) as f64;
            (pct.clamp(0.0, 1.0), true)
        })
        .collect()
}

/// Computes recency score in `[0.0, 1.0]` using smooth exponential decay (used ONLY for
/// `SortMode::Latest` and new-work exploration pools — NEVER added to default Balanced score!).
fn recency_score(now_ms: u64, published_at_ms: Option<u64>) -> (f64, bool) {
    let Some(ts) = published_at_ms.filter(|&t| t > 0) else {
        return (0.5, false);
    };
    let age_days = now_ms.saturating_sub(ts) as f64 / 86_400_000.0;
    let score = (-age_days / 260.0).exp().clamp(0.0, 1.0);
    (score, true)
}

/// Combines weighted dimensions with confidence-aware neutral prior handling:
/// - Known dimensions get full configured weight `w`.
/// - Missing dimensions (e.g. disabled visual model, unrated work) contribute at gentle
///   confidence `0.25 * w` with neutral prior `0.5`, and the sum is normalized by total
///   effective weight so missing fields NEVER pull down a work's score or grant an unfair edge.
fn combine_weighted_neutral(dims: &[(f64, f64, bool)]) -> f64 {
    let mut num = 0.0f64;
    let mut den = 0.0f64;
    for &(weight, value, known) in dims {
        if weight <= 0.0 {
            continue;
        }
        let eff_w = if known { weight } else { weight * 0.25 };
        let eff_v = if known { value.clamp(0.0, 1.0) } else { 0.5 };
        num += eff_w * eff_v;
        den += eff_w;
    }
    if den <= 1e-12 {
        0.5
    } else {
        (num / den).clamp(0.0, 1.0)
    }
}

/// Pairwise similarity between two ranked works for MMR diversity re-ranking:
/// checks shared author, shared series, shared provider, and Jaccard overlap of tags.
fn work_similarity(a: &RankedWorkResult, b: &RankedWorkResult) -> f64 {
    let mut sim = 0.0f64;
    if let (Some(sa), Some(sb)) = (&a.cluster.series_id, &b.cluster.series_id)
        && sa == sb
    {
        sim += 0.45;
    }
    if !a.cluster.authors.is_empty()
        && !b.cluster.authors.is_empty()
        && a.cluster
            .authors
            .iter()
            .any(|x| b.cluster.authors.iter().any(|y| x.eq_ignore_ascii_case(y)))
    {
        sim += 0.35;
    }
    if a.cluster.representative.provider_id == b.cluster.representative.provider_id {
        sim += 0.08;
    }
    let tags_a = crate::search::preferences::extract_summary_tags(&a.cluster.representative);
    let tags_b = crate::search::preferences::extract_summary_tags(&b.cluster.representative);
    if !tags_a.is_empty() && !tags_b.is_empty() {
        let ta: HashSet<&str> = tags_a.iter().map(String::as_str).collect();
        let tb: HashSet<&str> = tags_b.iter().map(String::as_str).collect();
        let inter = ta.intersection(&tb).count();
        let uni = ta.union(&tb).count();
        if uni > 0 {
            sim += 0.25 * (inter as f64 / uni as f64);
        }
    }
    sim.clamp(0.0, 1.0)
}

/// Maximal Marginal Relevance (MMR) diversity re-ranking over an already-admitted list.
///
/// Diversifies authors, series, and tag clusters while keeping relevance primary (`lambda ~ 0.78`).
pub fn mmr_rerank(items: Vec<RankedWorkResult>, lambda: f64) -> Vec<RankedWorkResult> {
    if items.len() <= 2 {
        return items;
    }
    let lam = lambda.clamp(0.5, 0.98);
    let n = items.len();
    // Apply MMR over top window (up to 48 items) so runtime stays <1ms.
    let window = n.min(48);
    let mut remaining: Vec<usize> = (0..window).collect();
    let mut selected: Vec<usize> = Vec::with_capacity(window);

    // Always keep the top-1 highest-scoring item first.
    selected.push(remaining.remove(0));

    while !remaining.is_empty() {
        let mut best_pos = 0usize;
        let mut best_val = f64::NEG_INFINITY;
        for (pos, &cand_idx) in remaining.iter().enumerate() {
            let rel = items[cand_idx].score.total;
            // Compare against recent 8 selected items for local diversity
            let recent_start = selected.len().saturating_sub(8);
            let max_sim = selected[recent_start..]
                .iter()
                .map(|&sel_idx| work_similarity(&items[cand_idx], &items[sel_idx]))
                .fold(0.0f64, f64::max);
            let mmr = lam * rel - (1.0 - lam) * max_sim;
            if mmr > best_val {
                best_val = mmr;
                best_pos = pos;
            }
        }
        selected.push(remaining.remove(best_pos));
    }

    let mut slots: Vec<Option<RankedWorkResult>> = items.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(n);
    for idx in selected {
        if let Some(it) = slots[idx].take() {
            out.push(it);
        }
    }
    for it in slots.into_iter().flatten() {
        out.push(it);
    }
    out
}

/// Ranks works using Section 30.1 (Search) or 30.2 (Recommendation) preference weights,
/// confidence-weighted neutral handling for missing fields, dynamic classic de-biasing,
/// exploration mixing, and optional MMR diversity re-ranking (`RankingStage::Full`).
pub fn rank_works(
    works: Vec<RankableWork>,
    now_ms: u64,
    cfg: &RankingConfig,
) -> Vec<RankedWorkResult> {
    if works.is_empty() {
        return Vec::new();
    }

    let pop_norms = normalize_provider_popularities(&works);

    let rated_vals: Vec<f64> = works
        .iter()
        .filter_map(|w| w.raw_rating.filter(|r| r.is_finite() && *r > 0.0))
        .collect();
    let prior_mean = if rated_vals.len() >= 3 {
        rated_vals.iter().sum::<f64>() / rated_vals.len() as f64
    } else {
        3.8
    };

    let mut scored: Vec<(RankedWorkResult, Option<u64>, bool)> = Vec::with_capacity(works.len());

    for (idx, w) in works.into_iter().enumerate() {
        let (norm_pop, pop_known) = pop_norms[idx];
        let (quality, quality_known) =
            bayesian_quality_score(w.raw_rating, w.rating_count, prior_mean, 10.0);
        let (recency, _) = recency_score(now_ms, w.published_at_ms);

        let tag_rel = match w.relevance_rank_signal {
            Some(sig) => (0.85 * w.tag_relevance + 0.15 * sig.clamp(0.0, 1.0)).clamp(0.0, 1.0),
            None => w.tag_relevance.clamp(0.0, 1.0),
        };

        let (visual_style, visual_known) = match w.visual_style_score {
            Some(v) if v.is_finite() => (v.clamp(0.0, 1.0), true),
            _ => (0.5, false),
        };
        let (other_tag, other_tag_known) = match w.other_tag_combo_score {
            Some(v) if v.is_finite() => (v.clamp(0.0, 1.0), true),
            _ => (0.5, false),
        };
        let (author_pref, author_known) = match w.author_pref_score {
            Some(v) if v.is_finite() => (v.clamp(0.0, 1.0), true),
            _ => (0.5, false),
        };
        let (lang_cost, lang_cost_known) = match w.language_cost_score {
            Some(v) if v.is_finite() => (v.clamp(0.0, 1.0), true),
            _ => (0.5, false),
        };

        // Exposure / reading freshness (Stage::Full applies full decay; Stage::Fast keeps neutral
        // unless cached exposure is already provided so both stages stay aligned).
        let exposure_factor = if cfg.personalization_enabled && !cfg.exact_title_query {
            match &w.exposure {
                Some(exp) => decay_penalty_factor(
                    now_ms,
                    Some(exp.last_exposed_at),
                    exp.last_read_at,
                    exp.impression_count,
                    cfg.decay_alpha,
                    cfg.decay_tau_days,
                ),
                None => 1.0,
            }
        } else {
            1.0
        };

        // Exploration value: rewards unseen long-tail works gently without penalizing rated works
        let explore_val = w.exploration_value.unwrap_or_else(|| {
            let pop_inv = if pop_known { 1.0 - norm_pop } else { 0.6 };
            (0.55 * exposure_factor + 0.45 * pop_inv).clamp(0.0, 1.0)
        });

        // Query-relative classic de-biasing (popularity is NEVER a direct positive score booster!)
        let classic_debias_factor = if !cfg.exact_title_query
            && cfg.stage == RankingStage::Full
            && pop_known
            && norm_pop > 0.80
            && matches!(cfg.sort_mode, SortMode::Balanced | SortMode::Explore)
        {
            let excess = (norm_pop - 0.80) / 0.20;
            let strength = if cfg.sort_mode == SortMode::Explore {
                0.28
            } else {
                0.18
            };
            (1.0 - strength * excess).clamp(0.65, 1.0)
        } else {
            1.0
        };

        // Compute base score according to RankingMode (Search vs Recommendation) & SortMode.
        // Notice: `recency` (publish time) is STRICTLY excluded from Balanced default scoring!
        let base_score = match cfg.sort_mode {
            SortMode::Relevance => combine_weighted_neutral(&[
                (0.70, tag_rel, true),
                (0.10, other_tag, other_tag_known),
                (0.08, author_pref, author_known),
                (0.06, quality, quality_known),
                (0.06, lang_cost, lang_cost_known),
            ]),
            SortMode::Latest => combine_weighted_neutral(&[
                (0.50, recency, w.published_at_ms.is_some()),
                (0.30, tag_rel, true),
                (0.10, quality, quality_known),
                (0.10, lang_cost, lang_cost_known),
            ]),
            SortMode::Quality => combine_weighted_neutral(&[
                (0.48, quality, quality_known),
                (0.30, tag_rel, true),
                (0.12, author_pref, author_known),
                (0.10, lang_cost, lang_cost_known),
            ]),
            SortMode::Explore => combine_weighted_neutral(&[
                (0.30, tag_rel, true),
                (0.25, explore_val, true),
                (0.15, other_tag, other_tag_known),
                (0.12, author_pref, author_known),
                (0.10, quality, quality_known),
                (0.08, lang_cost, lang_cost_known),
            ]),
            SortMode::Balanced => match cfg.ranking_mode {
                RankingMode::Search => {
                    let wt = &cfg.weights;
                    combine_weighted_neutral(&[
                        (wt.target_tag_fit, tag_rel, true),
                        (wt.cover_visual_style, visual_style, visual_known),
                        (wt.other_tag_combo, other_tag, other_tag_known),
                        (wt.author_preference, author_pref, author_known),
                        (wt.bayesian_quality, quality, quality_known),
                        (wt.language_reading_cost, lang_cost, lang_cost_known),
                    ])
                }
                RankingMode::Recommendation => {
                    let rw = &cfg.recommendation_weights;
                    let combined_tag = if other_tag_known {
                        (0.55 * other_tag + 0.45 * tag_rel).clamp(0.0, 1.0)
                    } else {
                        tag_rel
                    };
                    combine_weighted_neutral(&[
                        (rw.cover_visual_style, visual_style, visual_known),
                        (rw.tag_combo_preference, combined_tag, true),
                        (rw.author_preference, author_pref, author_known),
                        (rw.bayesian_quality, quality, quality_known),
                        (rw.language_reading_cost, lang_cost, lang_cost_known),
                        (rw.exploration_value, explore_val, true),
                    ])
                }
            },
        };

        let prov_mult = (0.85 + 0.15 * w.provider_weight.clamp(0.0, 3.0)).clamp(0.75, 1.30);
        let exposure_mult = if cfg.stage == RankingStage::Full {
            0.70 + 0.30 * exposure_factor
        } else {
            0.85 + 0.15 * exposure_factor
        };
        let total = (base_score * prov_mult * classic_debias_factor * exposure_mult).clamp(0.0, 2.0);

        let is_ultra_popular = pop_known && norm_pop >= 0.85;
        let pub_ms = w.published_at_ms;
        scored.push((
            RankedWorkResult {
                cluster: w.cluster,
                score: ScoreBreakdown {
                    total,
                    tag_relevance: tag_rel,
                    visual_style,
                    visual_style_known: visual_known,
                    other_tag_combo: other_tag,
                    other_tag_combo_known: other_tag_known,
                    author_preference: author_pref,
                    author_preference_known: author_known,
                    quality,
                    quality_known,
                    language_reading_cost: lang_cost,
                    language_reading_cost_known: lang_cost_known,
                    exploration_value: explore_val,
                    recency,
                    normalized_popularity: norm_pop,
                    popularity_known: pop_known,
                    exposure_freshness: exposure_factor,
                    classic_debias_factor,
                    pool: "high_relevance".into(),
                    stage: cfg.stage,
                },
                has_local_download: w.has_local_download,
                is_read: w.is_read,
                tag_match_status: w.tag_match_status,
            },
            pub_ms,
            is_ultra_popular,
        ));
    }

    // Fast stage OR explicit non-mixed sort modes (Latest / Quality / Relevance / exact title)
    if cfg.stage == RankingStage::Fast
        || cfg.exact_title_query
        || matches!(
            cfg.sort_mode,
            SortMode::Relevance | SortMode::Latest | SortMode::Quality
        )
    {
        scored.sort_by(|(a, ta, _), (b, tb, _)| {
            match cfg.sort_mode {
                SortMode::Latest => tb
                    .unwrap_or(0)
                    .cmp(&ta.unwrap_or(0))
                    .then_with(|| {
                        b.score
                            .total
                            .partial_cmp(&a.score.total)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    }),
                SortMode::Quality => b
                    .score
                    .quality
                    .partial_cmp(&a.score.quality)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| {
                        b.score
                            .total
                            .partial_cmp(&a.score.total)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    }),
                _ => b
                    .score
                    .total
                    .partial_cmp(&a.score.total)
                    .unwrap_or(std::cmp::Ordering::Equal),
            }
            .then_with(|| a.cluster.work_id.cmp(&b.cluster.work_id))
        });
        return scored.into_iter().map(|(r, _, _)| r).collect();
    }

    // Full Balanced / Explore mode:
    // 1. Interleave High-Relevance (60%) / Recent (20%) / Long-Tail (20%) pools
    // 2. Apply MMR diversity re-ranking so one author/series doesn't dominate consecutive slots
    let total_n = scored.len();
    let mut high_rel: Vec<usize> = (0..total_n).collect();
    high_rel.sort_by(|&i, &j| {
        scored[j]
            .0
            .score
            .total
            .partial_cmp(&scored[i].0.score.total)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| scored[i].0.cluster.work_id.cmp(&scored[j].0.cluster.work_id))
    });

    let mut recent_pool: Vec<usize> = (0..total_n)
        .filter(|&i| scored[i].1.is_some())
        .collect();
    recent_pool.sort_by(|&i, &j| {
        scored[j]
            .1
            .unwrap_or(0)
            .cmp(&scored[i].1.unwrap_or(0))
            .then_with(|| {
                scored[j]
                    .0
                    .score
                    .total
                    .partial_cmp(&scored[i].0.score.total)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let mut long_tail_pool: Vec<usize> = (0..total_n)
        .filter(|&i| {
            let s = &scored[i].0.score;
            (!s.popularity_known || s.normalized_popularity <= 0.45) && s.exposure_freshness >= 0.85
        })
        .collect();
    long_tail_pool.sort_by(|&i, &j| {
        scored[j]
            .0
            .score
            .total
            .partial_cmp(&scored[i].0.score.total)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                scored[j]
                    .0
                    .score
                    .quality
                    .partial_cmp(&scored[i].0.score.quality)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let pattern: &[&str] = if cfg.sort_mode == SortMode::Explore {
        &[
            "high_relevance",
            "recent",
            "long_tail",
            "high_relevance",
            "long_tail",
        ]
    } else {
        &[
            "high_relevance",
            "high_relevance",
            "recent",
            "high_relevance",
            "long_tail",
        ]
    };

    let mut used = vec![false; total_n];
    let mut ptr_hr = 0usize;
    let mut ptr_rec = 0usize;
    let mut ptr_lt = 0usize;
    let mut out_indices: Vec<(usize, &'static str)> = Vec::with_capacity(total_n);
    let mut ultra_pop_in_top = 0usize;
    let top_window = total_n.min(20);
    let max_ultra_pop = ((top_window as f64) * cfg.max_top_popular_ratio).ceil() as usize;

    let pick_next = |pool: &[usize],
                     ptr: &mut usize,
                     used: &[bool],
                     enforce_cap: bool,
                     ultra_count: usize|
     -> Option<usize> {
        let mut scan = *ptr;
        while scan < pool.len() {
            let idx = pool[scan];
            scan += 1;
            if used[idx] {
                continue;
            }
            if enforce_cap && scored[idx].2 && ultra_count >= max_ultra_pop {
                continue;
            }
            return Some(idx);
        }
        *ptr = pool.len();
        None
    };

    let mut slot = 0usize;
    while out_indices.len() < total_n {
        let enforce_cap = out_indices.len() < top_window;
        let target = pattern[slot % pattern.len()];
        slot += 1;

        let chosen = match target {
            "recent" => pick_next(&recent_pool, &mut ptr_rec, &used, enforce_cap, ultra_pop_in_top)
                .map(|i| (i, "recent")),
            "long_tail" => {
                pick_next(&long_tail_pool, &mut ptr_lt, &used, enforce_cap, ultra_pop_in_top)
                    .map(|i| (i, "long_tail"))
            }
            _ => pick_next(&high_rel, &mut ptr_hr, &used, enforce_cap, ultra_pop_in_top)
                .map(|i| (i, "high_relevance")),
        };

        let picked = chosen
            .or_else(|| {
                pick_next(&high_rel, &mut ptr_hr, &used, enforce_cap, ultra_pop_in_top)
                    .map(|i| (i, "high_relevance"))
            })
            .or_else(|| {
                pick_next(&high_rel, &mut ptr_hr, &used, false, ultra_pop_in_top)
                    .map(|i| (i, "high_relevance"))
            });

        if let Some((idx, pool_name)) = picked {
            used[idx] = true;
            if out_indices.len() < top_window && scored[idx].2 {
                ultra_pop_in_top += 1;
            }
            out_indices.push((idx, pool_name));
        } else {
            for &idx in &high_rel {
                if !used[idx] {
                    used[idx] = true;
                    out_indices.push((idx, "high_relevance"));
                }
            }
            break;
        }
    }

    let mut slots: Vec<Option<RankedWorkResult>> =
        scored.into_iter().map(|(r, _, _)| Some(r)).collect();
    let mut final_out = Vec::with_capacity(out_indices.len());
    for (idx, pool_name) in out_indices {
        if let Some(mut item) = slots[idx].take() {
            item.score.pool = pool_name.into();
            final_out.push(item);
        }
    }

    // Apply gentle MMR diversity re-ranking in Recommendation mode or Balanced/Explore full stage
    if cfg.ranking_mode == RankingMode::Recommendation || cfg.sort_mode == SortMode::Explore {
        mmr_rerank(final_out, cfg.mmr_lambda)
    } else {
        final_out
    }
}
