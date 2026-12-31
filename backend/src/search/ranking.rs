//! Centralized ranking, Weighted Reciprocal Rank Fusion (WRRF), and deduplication.
//!
//! All ranking weights and cross-provider fusion policies live in the core search engine,
//! keeping individual Providers focused purely on returning native-ranked results.

use crate::gallery_index::identity::has_page_count_conflict;
use crate::models::GallerySummary;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WrrfConfig {
    /// Smoothing constant `k` in `score = sum(weight_i / (k + rank_i + 1))`.
    pub k: f64,
    /// Deduplicate items sharing the same normalized title across providers.
    pub deduplicate_titles: bool,
}

impl Default for WrrfConfig {
    fn default() -> Self {
        Self {
            k: 60.0,
            deduplicate_titles: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedItem {
    pub gallery: GallerySummary,
    pub score: f64,
    pub sources: Vec<String>,
}

fn normalize_title_key(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut in_bracket = false;
    for ch in title.chars() {
        match ch {
            '[' | '(' | '【' | '（' => in_bracket = true,
            ']' | ')' | '】' | '）' => in_bracket = false,
            _ if !in_bracket && ch.is_alphanumeric() => {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            _ => {}
        }
    }
    out
}

/// Fuses results from multiple providers using Weighted Reciprocal Rank Fusion (WRRF):
///
/// `WRRF(item) = sum_p ( weight_p / (k + native_rank_p + 1) )`
///
/// When `deduplicate_titles` is enabled, galleries across different providers with matching
/// normalized core titles are merged (keeping the highest-weight entry while recording all
/// contributing sources and summing their WRRF scores).
pub fn fuse_weighted_rrf(
    provider_batches: &[(String, f64, Vec<GallerySummary>)],
    config: WrrfConfig,
) -> Vec<RankedItem> {
    let k = config.k.max(1.0);
    let mut fused: Vec<RankedItem> = Vec::new();
    let mut exact_index: HashMap<(String, String), usize> = HashMap::new();
    let mut title_index: HashMap<String, Vec<usize>> = HashMap::new();

    for (provider_id, raw_weight, items) in provider_batches {
        let weight = raw_weight.clamp(0.0, 10.0);
        if weight <= 0.0 {
            continue;
        }
        for (fallback_rank, item) in items.iter().enumerate() {
            let rank = item.native_rank.min(fallback_rank);
            let contribution = weight / (k + (rank as f64) + 1.0);
            let exact_key = (item.provider_id.clone(), item.gid.clone());
            if let Some(&idx) = exact_index.get(&exact_key) {
                fused[idx].score += contribution;
                continue;
            }
            let title_key = if config.deduplicate_titles {
                let normalized = normalize_title_key(&item.title);
                if normalized.chars().count() >= 6 {
                    Some(normalized)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(ref tk) = title_key
                && let Some(cands) = title_index.get(tk)
            {
                let item_pages = item.pages.map(|p| p as u32);
                if let Some(&idx) = cands.iter().find(|&&i| {
                    let cand_pages = fused[i].gallery.pages.map(|p| p as u32);
                    !has_page_count_conflict(item_pages, cand_pages)
                }) {
                    fused[idx].score += contribution;
                    if !fused[idx].sources.contains(provider_id) {
                        fused[idx].sources.push(provider_id.clone());
                    }
                    continue;
                }
            }
            let idx = fused.len();
            exact_index.insert(exact_key, idx);
            if let Some(tk) = title_key {
                title_index.entry(tk).or_default().push(idx);
            }
            fused.push(RankedItem {
                gallery: item.clone(),
                score: contribution,
                sources: vec![provider_id.clone()],
            });
        }
    }

    fused.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.gallery.native_rank.cmp(&b.gallery.native_rank))
            .then_with(|| a.gallery.provider_id.cmp(&b.gallery.provider_id))
    });
    fused
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn summary(site: &str, gid: &str, title: &str, rank: usize) -> GallerySummary {
        GallerySummary::from_legacy_value(
            site,
            rank,
            json!({
                "gid": gid,
                "token": gid,
                "title": title,
            }),
        )
    }

    #[test]
    fn wrrf_respects_weights_and_deduplicates_matching_titles() {
        let eh = vec![
            summary("eh", "101", "[Circle A] Shared Adventure Story", 0),
            summary("eh", "102", "Only On EH Gallery", 1),
        ];
        let sample = vec![
            summary("sample", "201", "(C105) Shared Adventure Story [Chinese]", 0),
            summary("sample", "202", "Only On Sample Gallery", 1),
        ];
        let ranked = fuse_weighted_rrf(
            &[("eh".into(), 1.0, eh), ("sample".into(), 2.0, sample)],
            WrrfConfig::default(),
        );
        // Shared item appears in both providers -> highest combined WRRF score and 2 sources.
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].gallery.gid, "101");
        assert_eq!(ranked[0].sources, vec!["eh", "sample"]);
        // Sample's weight (2.0) outranks EH's (1.0) at equal rank 1.
        assert_eq!(ranked[1].gallery.gid, "202");
        assert_eq!(ranked[2].gallery.gid, "102");
    }
}
