//! Cost-aware Query Optimizer layered on top of `planner.rs` (Section 28).
//!
//! Avoids full Cartesian expansion across tag synonyms/languages/aliases by:
//! 1. Leveraging provider-native exact syntax & logical operators first.
//! 2. Selecting highest-selectivity anchor tag(s) (artist/group/character > parody >
//!    content tags > language) for remote recall, shifting remaining low-selectivity
//!    conditions to local metadata verification + budgeted enrichment.
//! 3. Saving lower-priority / overflow combinations as `deferred_branches` so FSS can
//!    expand recall only when admitted candidates fall short, stopping cleanly at budget.
//! 4. Tracking lightweight per-provider latency, tag result counts, and cache hit rates.

use crate::providers::capabilities::SearchCapabilities;
use crate::search::planner::{
    ProviderQueryPlan, QueryOperator, ResolvedTag, SearchBranch, SearchBranchCursor,
    effective_tag_search, plan_query,
};
use crate::utd::UtdService;
use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

const MAX_TAG_STAT_ENTRIES: usize = 512;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRuntimeStat {
    pub requests: u64,
    pub errors: u64,
    pub cache_hits: u64,
    pub avg_latency_ms: f64,
}

/// Lightweight in-memory provider & tag-selectivity statistics tracker.
#[derive(Default)]
pub struct ProviderStatsTracker {
    providers: Mutex<HashMap<String, ProviderRuntimeStat>>,
    /// Observed candidate count for `(provider_id, normalized_tag)` (bounded LRU-ish map).
    tag_counts: Mutex<HashMap<(String, String), u64>>,
}

impl ProviderStatsTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_request(&self, provider_id: &str, latency_ms: u64, ok: bool, cache_hit: bool) {
        let mut map = self.providers.lock().unwrap();
        let st = map.entry(provider_id.to_owned()).or_default();
        st.requests += 1;
        if !ok {
            st.errors += 1;
        }
        if cache_hit {
            st.cache_hits += 1;
        }
        let alpha = if st.requests == 1 { 1.0 } else { 0.25 };
        st.avg_latency_ms = (1.0 - alpha) * st.avg_latency_ms + alpha * (latency_ms as f64);
    }

    pub fn record_tag_result_count(&self, provider_id: &str, tag_key: &str, result_count: u64) {
        if tag_key.trim().is_empty() {
            return;
        }
        let mut map = self.tag_counts.lock().unwrap();
        if map.len() >= MAX_TAG_STAT_ENTRIES {
            if let Some(first_key) = map.keys().next().cloned() {
                map.remove(&first_key);
            }
        }
        map.insert(
            (provider_id.to_owned(), tag_key.trim().to_ascii_lowercase()),
            result_count,
        );
    }

    pub fn provider_avg_latency_ms(&self, provider_id: &str) -> f64 {
        self.providers
            .lock()
            .unwrap()
            .get(provider_id)
            .map(|s| s.avg_latency_ms)
            .filter(|v| *v > 0.0)
            .unwrap_or(650.0)
    }

    pub fn observed_tag_count(&self, provider_id: &str, tag_key: &str) -> Option<u64> {
        self.tag_counts
            .lock()
            .unwrap()
            .get(&(provider_id.to_owned(), tag_key.trim().to_ascii_lowercase()))
            .copied()
    }

    pub fn snapshot(&self) -> HashMap<String, ProviderRuntimeStat> {
        self.providers.lock().unwrap().clone()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchBudget {
    pub max_branches_per_provider: usize,
    pub max_latency_ms: u64,
    pub max_enrichment_requests: usize,
    pub min_candidates_target: usize,
}

impl Default for SearchBudget {
    fn default() -> Self {
        Self {
            max_branches_per_provider: 12,
            max_latency_ms: 20_000,
            max_enrichment_requests: 8,
            min_candidates_target: 12,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryOptimizationReport {
    pub strategy: String,
    pub anchor_tags: Vec<String>,
    pub local_verify_tags: Vec<String>,
    pub primary_branch_count: usize,
    pub deferred_branch_count: usize,
    pub estimated_requests: usize,
    pub estimated_latency_ms: u64,
    pub enrichment_budget: usize,
    pub budget_capped: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimizedQueryPlan {
    pub plan: ProviderQueryPlan,
    pub primary_branches: Vec<SearchBranch>,
    pub deferred_branches: Vec<SearchBranch>,
    pub report: QueryOptimizationReport,
}

/// Estimates tag selectivity in `(0.0, 1.0]` where higher means *more selective*
/// (narrower candidate set -> better anchor for remote recall).
pub fn estimate_tag_selectivity(
    stats: &ProviderStatsTracker,
    provider_id: &str,
    tag: &ResolvedTag,
) -> f64 {
    if let Some(obs) = stats.observed_tag_count(provider_id, &tag.raw) {
        // Fewer historical results => higher selectivity (e.g. 20 results -> ~0.92, 50_000 -> ~0.25)
        let s = 1.0 / (1.0 + ((obs.max(1) as f64).ln() / 4.0));
        return s.clamp(0.10, 0.99);
    }

    let ns = tag.namespace.as_deref().unwrap_or("");
    let base = match ns {
        "artist" | "group" | "character" => 0.94,
        "parody" | "series" => 0.86,
        "cosplayer" | "location" => 0.80,
        "female" | "male" | "mixed" => 0.65,
        "other" | "reclass" => 0.48,
        "language" => 0.15,
        _ => {
            if tag.concept_ids.iter().any(|id| {
                id.starts_with("artist:")
                    || id.starts_with("character:")
                    || id.starts_with("group:")
            }) {
                0.92
            } else if tag.concept_ids.iter().any(|id| id.starts_with("parody:")) {
                0.84
            } else if tag.concept_ids.iter().any(|id| id.starts_with("language:")) {
                0.15
            } else {
                0.55
            }
        }
    };
    // Slight penalty when a tag expands into many synonyms (higher query fanout cost)
    let fanout_pen = 1.0 / (1.0 + 0.08 * (tag.expanded_terms.len().saturating_sub(1) as f64));
    (base * fanout_pen).clamp(0.10, 0.99)
}

/// Optimizes a provider query plan against selectivity, native syntax, and budget constraints.
pub fn optimize_query_plan(
    utd: &UtdService,
    stats: &ProviderStatsTracker,
    provider_id: &str,
    search_caps: &SearchCapabilities,
    raw_query: &str,
    source_site: &str,
    budget: &SearchBudget,
) -> Result<OptimizedQueryPlan> {
    let base_plan = plan_query(utd, provider_id, search_caps, raw_query, source_site)?;
    let (ts, _) = effective_tag_search(provider_id, search_caps);
    let avg_lat = stats.provider_avg_latency_ms(provider_id);

    // Strategy 1: Native exact single-branch search (e.g. EH/EX/HT with native AND/OR/Exclude)
    if base_plan.branches.len() <= 1 {
        let anchor_tags: Vec<String> = base_plan
            .resolved_tags
            .iter()
            .map(|t| t.raw.clone())
            .collect();
        let report = QueryOptimizationReport {
            strategy: "native_single_query".into(),
            anchor_tags,
            local_verify_tags: Vec::new(),
            primary_branch_count: base_plan.branches.len(),
            deferred_branch_count: 0,
            estimated_requests: base_plan.branches.len(),
            estimated_latency_ms: avg_lat as u64,
            enrichment_budget: budget.max_enrichment_requests,
            budget_capped: false,
        };
        return Ok(OptimizedQueryPlan {
            primary_branches: base_plan.branches.clone(),
            deferred_branches: Vec::new(),
            plan: base_plan,
            report,
        });
    }

    // Strategy 2: Multi-tag Cartesian avoidance for fuzzy / non-OR providers!
    // Evaluate selectivity of positive AND concepts; if full Cartesian product exceeds budget,
    // pick the most selective anchor tag(s) for remote recall and verify remaining conditions locally!
    let mut positive_tags: Vec<(usize, f64)> = base_plan
        .resolved_tags
        .iter()
        .enumerate()
        .filter(|(_, t)| t.operator == QueryOperator::And && !t.expanded_terms.is_empty())
        .map(|(i, t)| (i, estimate_tag_selectivity(stats, provider_id, t)))
        .collect();
    positive_tags.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let raw_cartesian: usize = positive_tags
        .iter()
        .map(|(i, _)| base_plan.resolved_tags[*i].expanded_terms.len().max(1))
        .fold(1usize, |acc, n| acc.saturating_mul(n));

    // Multi-branch searches run concurrently with staggered starts (`min_interval_ms`, default 1s),
    // so N branches take roughly `single_branch_lat + (N - 1) * stagger_ms` rather than `N * avg_lat`.
    let stagger_ms = ts
        .concurrency
        .as_ref()
        .map(|c| c.min_interval_ms.max(250) as f64)
        .unwrap_or(1_000.0);
    let single_est = avg_lat.clamp(400.0, 3_500.0);
    let max_by_latency = (((budget.max_latency_ms as f64) - single_est).max(0.0) / stagger_ms)
        .floor() as usize
        + 1;
    let provider_branch_cap = ts.operators.max_branches.clamp(1, 24);
    let branch_cap = budget
        .max_branches_per_provider
        .min(provider_branch_cap)
        .min(max_by_latency.max(4))
        .clamp(1, 24);

    // Only drop to anchor+local-verify when Cartesian product genuinely exceeds the branch cap!
    // Never discard multi-tag Cartesian combinations when they fit within `branch_cap`.
    if positive_tags.len() >= 2 && raw_cartesian > branch_cap {
        let anchor_idx = positive_tags[0].0;
        let anchor_tag = &base_plan.resolved_tags[anchor_idx];
        let local_verify_tags: Vec<String> = positive_tags[1..]
            .iter()
            .map(|(i, _)| base_plan.resolved_tags[*i].raw.clone())
            .collect();

        let exclude_parts: Vec<String> = if ts.operators.exclude {
            base_plan
                .resolved_tags
                .iter()
                .filter(|t| t.operator == QueryOperator::Exclude)
                .flat_map(|t| t.expanded_terms.iter().take(2))
                .map(|term| {
                    let q = if term.contains(char::is_whitespace) && !term.contains('"') {
                        format!("\"{term}\"")
                    } else {
                        term.clone()
                    };
                    format!("{}{q}", ts.operators.exclude_prefix)
                })
                .collect()
        } else {
            Vec::new()
        };

        let text = crate::tags::split_search(raw_query).text;
        let mut optimized_branches: Vec<SearchBranch> = Vec::new();
        let mut seen_q = HashSet::new();
        for (idx, term) in anchor_tag.expanded_terms.iter().enumerate() {
            let formatted_anchor = if term.contains(char::is_whitespace) && !term.contains('"') {
                format!("\"{term}\"")
            } else {
                term.clone()
            };
            let mut parts = vec![formatted_anchor];
            parts.extend(exclude_parts.iter().cloned());
            let mut q = parts.join(" ");
            crate::tags::append_text(&mut q, &text);
            if !seen_q.insert(q.clone()) {
                continue;
            }
            optimized_branches.push(SearchBranch {
                branch_id: format!("opt{idx}"),
                native_query: q,
                cursor: SearchBranchCursor {
                    branch_id: format!("opt{idx}"),
                    next: None,
                    exhausted: false,
                },
                matched_terms: vec![term.clone()],
                evidence: anchor_tag.evidence.clone(),
            });
        }

        let anchor_raw = anchor_tag.raw.clone();
        let split_at = optimized_branches.len().min(branch_cap);
        let deferred: Vec<SearchBranch> = optimized_branches.split_off(split_at);
        let primary = optimized_branches;
        let est_lat = (avg_lat as u64)
            .saturating_add(1000u64.saturating_mul(primary.len().saturating_sub(1) as u64));

        let mut final_plan = base_plan;
        final_plan.branches = primary.clone();
        final_plan.limitations.push(format!(
            "查询优化器已采用高选择性锚点「{}」召回并在本地严格校验剩余条件（{}），避免 {} 组笛卡尔积请求",
            anchor_raw,
            local_verify_tags.join("、"),
            raw_cartesian
        ));

        let report = QueryOptimizationReport {
            strategy: "selective_anchor_with_local_verify".into(),
            anchor_tags: vec![anchor_raw],
            local_verify_tags,
            primary_branch_count: primary.len(),
            deferred_branch_count: deferred.len(),
            estimated_requests: primary.len(),
            estimated_latency_ms: est_lat,
            enrichment_budget: budget.max_enrichment_requests,
            budget_capped: !deferred.is_empty() || raw_cartesian > branch_cap,
        };
        return Ok(OptimizedQueryPlan {
            plan: final_plan,
            primary_branches: primary,
            deferred_branches: deferred,
            report,
        });
    }

    // Strategy 3: Bounded multi-branch recall, saving overflow branches as deferred for on-demand expansion
    let mut all_branches = base_plan.branches.clone();
    let split_at = all_branches.len().min(branch_cap);
    let deferred = all_branches.split_off(split_at);
    let primary = all_branches;
    let est_lat = (avg_lat as u64)
        .saturating_add(1000u64.saturating_mul(primary.len().saturating_sub(1) as u64));
    let anchor_tags: Vec<String> = base_plan
        .resolved_tags
        .iter()
        .map(|t| t.raw.clone())
        .collect();

    let mut final_plan = base_plan;
    final_plan.branches = primary.clone();

    let report = QueryOptimizationReport {
        strategy: if deferred.is_empty() {
            "bounded_multi_branch".into()
        } else {
            "budget_capped_with_deferred".into()
        },
        anchor_tags,
        local_verify_tags: Vec::new(),
        primary_branch_count: primary.len(),
        deferred_branch_count: deferred.len(),
        estimated_requests: primary.len(),
        estimated_latency_ms: est_lat,
        enrichment_budget: budget.max_enrichment_requests,
        budget_capped: !deferred.is_empty(),
    };

    Ok(OptimizedQueryPlan {
        plan: final_plan,
        primary_branches: primary,
        deferred_branches: deferred,
        report,
    })
}
