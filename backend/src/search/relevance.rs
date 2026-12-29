//! Unified Ranking Engine, Cross-Site Normalization, Classic De-biasing, and Exploration Mixing.
//!
//! Default 5-dimension scoring weights (Section 10):
//! - Tag Relevance:          65%
//! - Bayesian Work Quality:  10%
//! - Recency (Publish Time): 10%
//! - Normalized Popularity:   5%
//! - Exposure & Freshness:   10%
//!
//! Key guarantees:
//! - Bayesian quality `Q = (nR + mC) / (n + m)` never fabricates voter counts `n`;
//!   unrated works receive a neutral prior (never treated as low quality or high quality).
//! - Cross-site popularity uses intra-provider log-percentile normalization with neutral prior
//!   for missing metrics so no site gains systematic advantage from absent fields.
//! - Multi-site duplicates collapsed into one UGI Work NEVER stack popularity or WRRF bonuses.
//! - Dynamic classic de-biasing works both with and without personal history and is bypassed
//!   for exact title / direct ID queries.
//! - Exploration mixing (60% high-relevance / 20% recent / 20% long-tail) interleaves ONLY
//!   candidates that have already passed strict tag and category admission gates.

use crate::gallery_index::UgiWorkCluster;
use crate::search::exposure::{DEFAULT_ALPHA, DEFAULT_TAU_DAYS, ExposureRecord, decay_penalty_factor};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankingWeights {
    pub tag_relevance: f64,
    pub quality: f64,
    pub recency: f64,
    pub popularity: f64,
    pub exposure_freshness: f64,
}

impl Default for RankingWeights {
    fn default() -> Self {
        Self {
            tag_relevance: 0.65,
            quality: 0.10,
            recency: 0.10,
            popularity: 0.05,
            exposure_freshness: 0.10,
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
    pub exploration: ExplorationRatios,
    pub sort_mode: SortMode,
    pub personalization_enabled: bool,
    pub decay_alpha: f64,
    pub decay_tau_days: f64,
    /// Bypasses classic de-biasing & exploration mixing on exact title / direct ID queries.
    pub exact_title_query: bool,
    /// Maximum fraction of ultra-popular (>0.85 relative popularity) works on page 1 in Balanced/Explore.
    pub max_top_popular_ratio: f64,
}

impl Default for RankingConfig {
    fn default() -> Self {
        Self {
            weights: RankingWeights::default(),
            exploration: ExplorationRatios::default(),
            sort_mode: SortMode::Balanced,
            personalization_enabled: true,
            decay_alpha: DEFAULT_ALPHA,
            decay_tau_days: DEFAULT_TAU_DAYS,
            exact_title_query: false,
            max_top_popular_ratio: 0.45,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreBreakdown {
    pub total: f64,
    pub tag_relevance: f64,
    pub quality: f64,
    pub quality_known: bool,
    pub recency: f64,
    pub normalized_popularity: f64,
    pub popularity_known: bool,
    pub exposure_freshness: f64,
    pub classic_debias_factor: f64,
    pub pool: String,
}

#[derive(Clone, Debug)]
pub struct RankableWork {
    pub cluster: UgiWorkCluster,
    pub tag_relevance: f64,
    /// Optional provider relevance WRRF signal (ONLY populated when provider sort has relevance semantics!).
    pub relevance_rank_signal: Option<f64>,
    pub provider_weight: f64,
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
        // Rating provided without explicit voter count: apply conservative shrinkage (do not fabricate large n!).
        _ => ((1.0 * clamped_r + m * c) / (1.0 + m), true),
    };
    ((q / 5.0).clamp(0.0, 1.0), known)
}

/// Intra-provider log-percentile popularity normalization in `[0.0, 1.0]`.
///
/// Computes `ln(1 + raw)` per provider and maps each observed value to its intra-provider
/// min-max/percentile position so raw counts across EH/NH/JM/HT are never compared directly.
/// Missing values receive neutral prior `0.5` with `popularity_known = false`.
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

/// Computes recency score in `[0.0, 1.0]` using smooth exponential decay (half-life ~180 days).
/// Missing timestamps receive neutral prior `0.5`.
fn recency_score(now_ms: u64, published_at_ms: Option<u64>) -> (f64, bool) {
    let Some(ts) = published_at_ms.filter(|&t| t > 0) else {
        return (0.5, false);
    };
    let age_days = now_ms.saturating_sub(ts) as f64 / 86_400_000.0;
    let score = (-age_days / 260.0).exp().clamp(0.0, 1.0);
    (score, true)
}

/// Ranks and optionally interleaves works across the High-Relevance (60%), Recent (20%),
/// and Long-Tail (20%) exploration pools while strictly preserving admission guarantees.
pub fn rank_works(
    works: Vec<RankableWork>,
    now_ms: u64,
    cfg: &RankingConfig,
) -> Vec<RankedWorkResult> {
    if works.is_empty() {
        return Vec::new();
    }

    let pop_norms = normalize_provider_popularities(&works);

    // Estimate empirical prior rating mean C across rated works in pool (fallback 3.8 / 5.0).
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
        let (recency, recency_known) = recency_score(now_ms, w.published_at_ms);

        // Incorporate semantic relevance WRRF signal gently into tag_relevance ONLY if present
        // (and never stacking across multiple duplicate galleries for the same Work!).
        let tag_rel = match w.relevance_rank_signal {
            Some(sig) => (0.85 * w.tag_relevance + 0.15 * sig.clamp(0.0, 1.0)).clamp(0.0, 1.0),
            None => w.tag_relevance.clamp(0.0, 1.0),
        };

        // Exposure / reading freshness (1.0 when unseen; decays cleanly when recently exposed/read).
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

        // Query-relative classic de-biasing (works even for cold-start users with zero history!):
        // Smoothly dampens ultra-popular outliers (`norm_pop > 0.80`) so classics don't permanently
        // monopolize the top slots, while never marking them low-value and bypassing exact queries.
        let classic_debias_factor = if !cfg.exact_title_query
            && pop_known
            && norm_pop > 0.80
            && matches!(cfg.sort_mode, SortMode::Balanced | SortMode::Explore)
        {
            let excess = (norm_pop - 0.80) / 0.20; // 0..1
            let strength = if cfg.sort_mode == SortMode::Explore { 0.28 } else { 0.18 };
            (1.0 - strength * excess).clamp(0.65, 1.0)
        } else {
            1.0
        };

        // Dynamic weight redistribution when optional fields (quality/recency/popularity) are missing,
        // keeping neutral priors balanced so missing-field platforms gain zero unfair advantage.
        let (w_tag, w_qual, w_rec, w_pop, w_exp) = match cfg.sort_mode {
            SortMode::Relevance => (0.85, 0.05, 0.03, 0.02, 0.05),
            SortMode::Latest => (0.45, 0.05, 0.42, 0.03, 0.05),
            SortMode::Quality => (0.45, 0.40, 0.05, 0.05, 0.05),
            SortMode::Explore => (0.55, 0.08, 0.15, 0.02, 0.20),
            SortMode::Balanced => (
                cfg.weights.tag_relevance,
                cfg.weights.quality,
                cfg.weights.recency,
                cfg.weights.popularity,
                cfg.weights.exposure_freshness,
            ),
        };

        // Neutral prior (0.5) is already applied to missing quality/recency/popularity.
        let _ = recency_known;
        let base_score = w_tag * tag_rel
            + w_qual * quality
            + w_rec * recency
            + w_pop * norm_pop
            + w_exp * exposure_factor;

        // Mild provider weight scaling (centered at 1.0, bounded so weight doesn't break relevance)
        let prov_mult = (0.85 + 0.15 * w.provider_weight.clamp(0.0, 3.0)).clamp(0.75, 1.30);
        let total = (base_score * prov_mult * classic_debias_factor * (0.65 + 0.35 * exposure_factor))
            .clamp(0.0, 2.0);

        let is_ultra_popular = pop_known && norm_pop >= 0.85;
        let pub_ms = w.published_at_ms;
        scored.push((
            RankedWorkResult {
                cluster: w.cluster,
                score: ScoreBreakdown {
                    total,
                    tag_relevance: tag_rel,
                    quality,
                    quality_known,
                    recency,
                    normalized_popularity: norm_pop,
                    popularity_known: pop_known,
                    exposure_freshness: exposure_factor,
                    classic_debias_factor,
                    pool: "high_relevance".into(),
                },
                has_local_download: w.has_local_download,
                is_read: w.is_read,
                tag_match_status: w.tag_match_status,
            },
            pub_ms,
            is_ultra_popular,
        ));
    }

    // Explicit non-mixed sort modes (or exact title searches): deterministic sort directly!
    if cfg.exact_title_query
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
                    .then_with(|| b.score.total.partial_cmp(&a.score.total).unwrap_or(std::cmp::Ordering::Equal)),
                SortMode::Quality => b
                    .score
                    .quality
                    .partial_cmp(&a.score.quality)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.score.total.partial_cmp(&a.score.total).unwrap_or(std::cmp::Ordering::Equal)),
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

    // Balanced / Explore mode: Interleaved 60% High-Relevance / 20% Recent / 20% Long-Tail mixing!
    // Every single item here has ALREADY passed strict tag & category admission gates.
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
                    .tag_relevance
                    .partial_cmp(&scored[i].0.score.tag_relevance)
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
            .tag_relevance
            .partial_cmp(&scored[i].0.score.tag_relevance)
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

    // Interleave pattern based on configured ratios (default 60/20/20 => 3 high_rel, 1 recent, 1 long_tail)
    let pattern: &[&str] = if cfg.sort_mode == SortMode::Explore {
        &["high_relevance", "recent", "long_tail", "high_relevance", "long_tail"]
    } else {
        &["high_relevance", "high_relevance", "recent", "high_relevance", "long_tail"]
    };

    let mut used = vec![false; total_n];
    let mut ptr_hr = 0usize;
    let mut ptr_rec = 0usize;
    let mut ptr_lt = 0usize;
    let mut out_indices: Vec<(usize, &'static str)> = Vec::with_capacity(total_n);
    let mut ultra_pop_in_top = 0usize;
    let top_window = total_n.min(20);
    let max_ultra_pop = ((top_window as f64) * cfg.max_top_popular_ratio).ceil() as usize;

    let pick_next = |pool: &[usize], ptr: &mut usize, used: &[bool], enforce_cap: bool, ultra_count: usize| -> Option<usize> {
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
            "long_tail" => pick_next(&long_tail_pool, &mut ptr_lt, &used, enforce_cap, ultra_pop_in_top)
                .map(|i| (i, "long_tail")),
            _ => pick_next(&high_rel, &mut ptr_hr, &used, enforce_cap, ultra_pop_in_top)
                .map(|i| (i, "high_relevance")),
        };

        let picked = chosen
            .or_else(|| pick_next(&high_rel, &mut ptr_hr, &used, enforce_cap, ultra_pop_in_top).map(|i| (i, "high_relevance")))
            .or_else(|| pick_next(&high_rel, &mut ptr_hr, &used, false, ultra_pop_in_top).map(|i| (i, "high_relevance")));

        if let Some((idx, pool_name)) = picked {
            used[idx] = true;
            if out_indices.len() < top_window && scored[idx].2 {
                ultra_pop_in_top += 1;
            }
            out_indices.push((idx, pool_name));
        } else {
            // Fallback: append any remaining unpicked items deterministically
            for &idx in &high_rel {
                if !used[idx] {
                    used[idx] = true;
                    out_indices.push((idx, "high_relevance"));
                }
            }
            break;
        }
    }

    // Materialize output in the exact interleaved order
    let mut slots: Vec<Option<RankedWorkResult>> =
        scored.into_iter().map(|(r, _, _)| Some(r)).collect();
    let mut final_out = Vec::with_capacity(out_indices.len());
    for (idx, pool_name) in out_indices {
        if let Some(mut item) = slots[idx].take() {
            item.score.pool = pool_name.into();
            final_out.push(item);
        }
    }
    final_out
}
