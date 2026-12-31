//! Tri-state strict tag matching & budgeted metadata enrichment.
//!
//! Separates recall from admission:
//! - Every required concept (`AND` / positive) is evaluated as `Matched` | `Unknown` | `Contradicted`.
//! - Evidence priority:
//!   1. Native exact tag (1.00)
//!   2. UTD equivalent tag (0.95)
//!   3. Structured language / author / character / parody field (0.88)
//!   4. Verified title / description metadata (0.72)
//!   5. Fuzzy keyword hit (0.50 — never promotes unverified tag satisfaction!)
//! - Candidates that fail required tags NEVER enter confirmed results.
//! - Candidates with `Unknown` status may be enriched within a strict request/time budget;
//!   if still unconfirmed, they go to the separate `possibleMatches` bucket.

use crate::gallery_index::title_parser::parse_title;
use crate::models::GallerySummary;
use crate::search::planner::{QueryOperator, ResolvedTag};
use crate::utd::{UtdService, fold};
use crate::App;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchState {
    Matched,
    Unknown,
    Contradicted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchEvidenceTier {
    NativeExactTag = 1,
    UtdEquivalentTag = 2,
    StructuredField = 3,
    VerifiedTitleDesc = 4,
    FuzzyKeyword = 5,
}

impl MatchEvidenceTier {
    pub fn confidence(self) -> f64 {
        match self {
            Self::NativeExactTag => 1.00,
            Self::UtdEquivalentTag => 0.95,
            Self::StructuredField => 0.88,
            Self::VerifiedTitleDesc => 0.72,
            Self::FuzzyKeyword => 0.50,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConceptMatchResult {
    pub raw: String,
    pub operator: QueryOperator,
    pub state: MatchState,
    pub confidence: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<MatchEvidenceTier>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionBucket {
    Confirmed,
    Possible,
    Rejected,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateEvaluation {
    pub bucket: AdmissionBucket,
    /// Combines minimum concept confidence and average concept confidence so one
    /// strong match can never mask a missing required concept.
    pub tag_relevance_score: f64,
    pub has_uncertain_exclusion: bool,
    pub needs_enrichment: bool,
    pub concepts: Vec<ConceptMatchResult>,
}

fn norm_text(s: &str) -> String {
    fold(s).trim().to_ascii_lowercase()
}

/// Extracts normalized `(namespace_opt, name)` pairs from a gallery's `extra["tags"]`
/// using the unified Provider Tag parser (compatible with EH/EX/NH/HT/JM grouped tag JSON
/// as well as flat string arrays and namespace-keyed objects!).
fn gallery_tag_pairs(g: &GallerySummary) -> Vec<(Option<String>, String)> {
    let Some(val) = g.extra.get("tags") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // Preserve legacy `[ns, [tag, ...]]` tuple-array support if any test constructs it,
    // while delegating all standard 5 provider formats to `parse_provider_tags_value`.
    for raw in crate::search::tag_normalize::parse_provider_tags_value(val) {
        if let Some((ns, name)) = raw.split_once(':') {
            out.push((Some(ns.trim().to_ascii_lowercase()), norm_text(name)));
        } else {
            out.push((None, norm_text(&raw)));
        }
    }
    if out.is_empty()
        && let Some(arr) = val.as_array()
    {
        for item in arr {
            if let Some(group) = item.as_array()
                && let Some(ns) = group.first().and_then(|v| v.as_str())
                && let Some(tags) = group.get(1).and_then(|v| v.as_array())
            {
                let ns_low = ns.trim().to_ascii_lowercase();
                for t in tags {
                    let name = t
                        .as_str()
                        .or_else(|| t.get("name").and_then(|v| v.as_str()));
                    if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
                        out.push((Some(ns_low.clone()), norm_text(n)));
                    }
                }
            }
        }
    }
    out
}

fn evaluate_single_concept(
    utd: &UtdService,
    g: &GallerySummary,
    tag: &ResolvedTag,
    parsed_title_authors: &[String],
    parsed_title_parody: Option<&str>,
    parsed_title_lang: Option<&str>,
    g_tags: &[(Option<String>, String)],
) -> ConceptMatchResult {
    let val_norm = norm_text(&tag.value);
    let has_tag_metadata = !g_tags.is_empty();

    // Collect canonical UTD equivalents (English, Simplified, Traditional, native targets)
    let mut exact_names: HashSet<String> = HashSet::new();
    exact_names.insert(val_norm.clone());
    let mut concept_ids: HashSet<String> = tag.concept_ids.iter().cloned().collect();
    for term in &tag.expanded_terms {
        let clean = term
            .trim_start_matches(['+', '-', '~'])
            .trim_matches('"')
            .trim_end_matches('$');
        if let Some((_, v)) = clean.split_once(':') {
            exact_names.insert(norm_text(v));
        } else {
            exact_names.insert(norm_text(clean));
        }
    }
    if utd.is_loaded() {
        let res = utd.resolve("auto", "eh", &tag.raw);
        for c in res.concepts {
            concept_ids.insert(c.id);
            exact_names.insert(norm_text(&c.en));
            if let Some(cn) = c.cn {
                exact_names.insert(norm_text(&cn));
            }
            if let Some(tw) = c.tw {
                exact_names.insert(norm_text(&tw));
            }
            if let Some(ja) = c.ja {
                exact_names.insert(norm_text(&ja));
            }
        }
    }

    // 1. Native exact tag check
    if has_tag_metadata {
        for (gns, gval) in g_tags {
            let ns_ok = match (&tag.namespace, gns) {
                (Some(req_ns), Some(have_ns)) => {
                    req_ns == have_ns
                        || (req_ns == "parody" && have_ns == "series")
                        || (have_ns == "tag" && matches!(req_ns.as_str(), "female" | "male" | "other" | "mixed"))
                }
                _ => true,
            };
            if ns_ok && *gval == val_norm {
                return ConceptMatchResult {
                    raw: tag.raw.clone(),
                    operator: tag.operator,
                    state: MatchState::Matched,
                    confidence: MatchEvidenceTier::NativeExactTag.confidence(),
                    tier: Some(MatchEvidenceTier::NativeExactTag),
                };
            }
        }

        // 2. UTD equivalent tag check
        for (gns, gval) in g_tags {
            let ns_ok = match (&tag.namespace, gns) {
                (Some(req_ns), Some(have_ns)) => {
                    req_ns == have_ns
                        || (req_ns == "parody" && have_ns == "series")
                        || (have_ns == "tag" && matches!(req_ns.as_str(), "female" | "male" | "other" | "mixed"))
                }
                _ => true,
            };
            if ns_ok && exact_names.contains(gval) {
                return ConceptMatchResult {
                    raw: tag.raw.clone(),
                    operator: tag.operator,
                    state: MatchState::Matched,
                    confidence: MatchEvidenceTier::UtdEquivalentTag.confidence(),
                    tier: Some(MatchEvidenceTier::UtdEquivalentTag),
                };
            }
            if utd.is_loaded() && !concept_ids.is_empty() {
                let g_lookup = match gns {
                    Some(ns) => format!("{ns}:{gval}"),
                    None => gval.clone(),
                };
                let g_res = utd.resolve("auto", "eh", &g_lookup);
                if g_res.concepts.iter().any(|c| concept_ids.contains(&c.id)) {
                    return ConceptMatchResult {
                        raw: tag.raw.clone(),
                        operator: tag.operator,
                        state: MatchState::Matched,
                        confidence: MatchEvidenceTier::UtdEquivalentTag.confidence(),
                        tier: Some(MatchEvidenceTier::UtdEquivalentTag),
                    };
                }
            }
        }
    }

    // 3. Structured fields (language, uploader/artist, parody)
    let req_ns = tag.namespace.as_deref().unwrap_or("");
    if req_ns == "language" || exact_names.contains("chinese") || exact_names.contains("japanese") || exact_names.contains("english") {
        let g_lang = g
            .language
            .as_deref()
            .or(parsed_title_lang)
            .map(norm_text);
        if let Some(gl) = g_lang {
            let lang_matches = exact_names.contains(&gl)
                || (gl == "cn" && exact_names.contains("chinese"))
                || (gl == "jp" && exact_names.contains("japanese"))
                || (gl == "us" && exact_names.contains("english"))
                || (gl == "kr" && exact_names.contains("korean"));
            if lang_matches {
                return ConceptMatchResult {
                    raw: tag.raw.clone(),
                    operator: tag.operator,
                    state: MatchState::Matched,
                    confidence: MatchEvidenceTier::StructuredField.confidence(),
                    tier: Some(MatchEvidenceTier::StructuredField),
                };
            } else if req_ns == "language" {
                return ConceptMatchResult {
                    raw: tag.raw.clone(),
                    operator: tag.operator,
                    state: MatchState::Contradicted,
                    confidence: 0.0,
                    tier: Some(MatchEvidenceTier::StructuredField),
                };
            }
        }
    }

    if req_ns == "artist" || req_ns == "group" {
        if parsed_title_authors
            .iter()
            .any(|a| exact_names.contains(&norm_text(a)))
        {
            return ConceptMatchResult {
                raw: tag.raw.clone(),
                operator: tag.operator,
                state: MatchState::Matched,
                confidence: MatchEvidenceTier::StructuredField.confidence(),
                tier: Some(MatchEvidenceTier::StructuredField),
            };
        }
    }

    if req_ns == "parody"
        && let Some(p) = parsed_title_parody
        && exact_names.contains(&norm_text(p))
    {
        return ConceptMatchResult {
            raw: tag.raw.clone(),
            operator: tag.operator,
            state: MatchState::Matched,
            confidence: MatchEvidenceTier::StructuredField.confidence(),
            tier: Some(MatchEvidenceTier::StructuredField),
        };
    }

    // 4. Verified title / subtitle match (ONLY for bare keywords, parody, character, artist —
    // NEVER infer arbitrary content tags like `female:big breasts` solely from title unless explicit!)
    let title_norm = norm_text(&g.title);
    let title_jpn_norm = g.title_jpn.as_deref().map(norm_text).unwrap_or_default();
    let allow_title_confirm = tag.namespace.is_none()
        || matches!(req_ns, "parody" | "character" | "artist" | "group");
    if allow_title_confirm
        && exact_names
            .iter()
            .any(|n| n.chars().count() >= 2 && (title_norm.contains(n) || title_jpn_norm.contains(n)))
    {
        return ConceptMatchResult {
            raw: tag.raw.clone(),
            operator: tag.operator,
            state: MatchState::Matched,
            confidence: MatchEvidenceTier::VerifiedTitleDesc.confidence(),
            tier: Some(MatchEvidenceTier::VerifiedTitleDesc),
        };
    }

    // 5. No positive evidence found:
    // - If gallery ALREADY carries full tag metadata and lacks a required tag -> Contradicted!
    // - If gallery has NO tag metadata (e.g. thin list cards from fuzzy recall) -> Unknown!
    if has_tag_metadata {
        ConceptMatchResult {
            raw: tag.raw.clone(),
            operator: tag.operator,
            state: MatchState::Contradicted,
            confidence: 0.0,
            tier: None,
        }
    } else {
        ConceptMatchResult {
            raw: tag.raw.clone(),
            operator: tag.operator,
            state: MatchState::Unknown,
            confidence: 0.0,
            tier: None,
        }
    }
}

/// Evaluates all resolved query concepts against a candidate gallery using strict
/// tri-state admission rules (Section 6).
pub fn evaluate_candidate_tags(
    utd: &UtdService,
    gallery: &GallerySummary,
    resolved_tags: &[ResolvedTag],
    provider_supports_strict_native_filter: bool,
) -> CandidateEvaluation {
    if resolved_tags.is_empty() {
        return CandidateEvaluation {
            bucket: AdmissionBucket::Confirmed,
            tag_relevance_score: 1.0,
            has_uncertain_exclusion: false,
            needs_enrichment: false,
            concepts: Vec::new(),
        };
    }

    let parsed = parse_title(&gallery.title);
    let mut actors = parsed.artists.clone();
    if let Some(ref c) = parsed.circle {
        actors.push(c.clone());
    }
    let g_tags = gallery_tag_pairs(gallery);
    let has_tags = !g_tags.is_empty();

    let mut concepts = Vec::with_capacity(resolved_tags.len());
    for t in resolved_tags {
        let mut res = evaluate_single_concept(
            utd,
            gallery,
            t,
            &actors,
            parsed.parody.as_deref(),
            parsed.language.as_deref(),
            &g_tags,
        );
        // For providers with exact native tag search (`specified`), when list cards omit full
        // tag arrays (e.g. HT / NH compact cards), trust native exact recall ONLY for positive
        // terms that were mapped cleanly (never for fuzzy recall, never for missing mappings!).
        if res.state == MatchState::Unknown
            && !has_tags
            && provider_supports_strict_native_filter
            && !t.mapping_missing
            && t.operator != QueryOperator::Exclude
        {
            res.state = MatchState::Matched;
            res.confidence = MatchEvidenceTier::UtdEquivalentTag.confidence();
            res.tier = Some(MatchEvidenceTier::UtdEquivalentTag);
        }
        concepts.push(res);
    }

    let mut required_confidences = Vec::new();
    let mut or_matched = Vec::new();
    let mut has_or = false;
    let mut any_required_contradicted = false;
    let mut any_required_unknown = false;
    let mut any_exclude_hit = false;
    let mut has_uncertain_exclusion = false;

    for c in &concepts {
        match c.operator {
            QueryOperator::Exclude => match c.state {
                MatchState::Matched => any_exclude_hit = true,
                MatchState::Unknown => has_uncertain_exclusion = true,
                MatchState::Contradicted => {}
            },
            QueryOperator::Or => {
                has_or = true;
                if c.state == MatchState::Matched {
                    or_matched.push(c.confidence);
                }
            }
            QueryOperator::And => match c.state {
                MatchState::Matched => required_confidences.push(c.confidence),
                MatchState::Unknown => any_required_unknown = true,
                MatchState::Contradicted => any_required_contradicted = true,
            },
        }
    }

    if any_exclude_hit || any_required_contradicted {
        return CandidateEvaluation {
            bucket: AdmissionBucket::Rejected,
            tag_relevance_score: 0.0,
            has_uncertain_exclusion,
            needs_enrichment: false,
            concepts,
        };
    }

    if has_or && or_matched.is_empty() {
        let or_unknown = concepts
            .iter()
            .any(|c| c.operator == QueryOperator::Or && c.state == MatchState::Unknown);
        if !or_unknown {
            return CandidateEvaluation {
                bucket: AdmissionBucket::Rejected,
                tag_relevance_score: 0.0,
                has_uncertain_exclusion,
                needs_enrichment: false,
                concepts,
            };
        }
        any_required_unknown = true;
    }

    // Tag relevance combines minimum concept confidence (60%) + mean confidence (40%)
    // so a single high-confidence match never hides a weak or missing concept (Section 10.1).
    let mut all_matched = required_confidences;
    if let Some(best_or) = or_matched.into_iter().reduce(f64::max) {
        all_matched.push(best_or);
    }

    let tag_relevance_score = if all_matched.is_empty() {
        if any_required_unknown { 0.45 } else { 1.0 }
    } else {
        let min_c = all_matched.iter().copied().fold(f64::INFINITY, f64::min);
        let avg_c = all_matched.iter().sum::<f64>() / (all_matched.len() as f64);
        (0.6 * min_c + 0.4 * avg_c).clamp(0.0, 1.0)
    };

    if any_required_unknown || has_uncertain_exclusion {
        CandidateEvaluation {
            bucket: AdmissionBucket::Possible,
            tag_relevance_score,
            has_uncertain_exclusion,
            needs_enrichment: !has_tags,
            concepts,
        }
    } else {
        CandidateEvaluation {
            bucket: AdmissionBucket::Confirmed,
            tag_relevance_score,
            has_uncertain_exclusion: false,
            needs_enrichment: false,
            concepts,
        }
    }
}

pub(super) fn needs_metric(g: &GallerySummary) -> bool {
    g.extra.get("popularityPolicy").is_some_and(|p| p["preview"] == true)
        && super::admission::popularity(g).is_none()
}

fn merge_metric(g: &mut GallerySummary, value: Option<&serde_json::Value>) {
    if needs_metric(g) && let Some(n) = value.and_then(serde_json::Value::as_u64) {
        if let Some(field) = g.extra.get("popularityPolicy").and_then(|p| p["field"].as_str()) {
            if field == "favorites" {
                g.favorites = Some(n);
            } else {
                g.extra.insert(field.to_owned(), n.into());
            }
        }
    }
}

pub(super) const METRIC_BATCH: usize = 12;
pub(super) type PendingPage = (Vec<GallerySummary>, Option<String>);

// Keep the real upstream cursor with the tail, including on the last native page.
pub(super) fn split_metric_batch(
    cards: &mut Vec<GallerySummary>,
    next: &mut Option<String>,
) -> Option<PendingPage> {
    if cards.len() <= METRIC_BATCH || !cards.iter().any(needs_metric) {
        return None;
    }
    Some((cards.split_off(METRIC_BATCH), next.replace("pending".into())))
}

#[cfg(test)]
mod metric_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keep_provider_tail_and_preserve_real_cursor() {
        for cursor in [None, Some("mb:next".to_owned())] {
            let mut next = cursor.clone();
            let mut page: Vec<_> = (0..25).map(|i| GallerySummary::from_legacy_value(
                "sample", i, json!({"popularityPolicy":{"preview":true,"field":"likes"},"gid": i.to_string(), "likes": null, "favorites": 999}),
            )).collect();
            let mut ids = Vec::new();
            loop {
                let tail = split_metric_batch(&mut page, &mut next);
                ids.extend(page.iter().map(|g| g.native_rank));
                let Some(pending) = tail else { break };
                assert_eq!(next.as_deref(), Some("pending"));
                (page, next) = pending;
            }
            assert_eq!(next, cursor);
            assert_eq!(ids, (0..25).collect::<Vec<_>>());
            assert!(needs_metric(&page[0]));
            merge_metric(&mut page[0], Some(&json!(0)));
            assert!(!needs_metric(&page[0]));
            assert_eq!(page[0].extra["likes"], 0);
        }
    }
}

/// Enrich candidates within the request budget using preview or full gallery metadata.
/// Runs with high concurrency (`buffer_unordered(8)`) under a single global deadline so a single
/// slow upstream item never stalls the remaining candidates.
pub async fn enrich_candidates_budgeted(
    app: &App,
    candidates: &mut [GallerySummary],
    needs_enrichment: &[bool],
    max_requests: usize,
    time_budget: Duration,
) -> usize {
    use futures_util::stream::{self, StreamExt};

    let target_indices: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(idx, _)| needs_enrichment.get(*idx).copied().unwrap_or(false))
        .take(max_requests)
        .map(|(idx, _)| idx)
        .collect();
    if target_indices.is_empty() {
        return 0;
    }

    let deadline = tokio::time::Instant::now() + time_budget;
    let jobs: Vec<(usize, String, String, String, Option<String>)> = target_indices
        .into_iter()
        .map(|idx| {
            (
                idx,
                candidates[idx].provider_id.clone(),
                candidates[idx].gid.clone(),
                candidates[idx].token.clone(),
                candidates[idx].extra.get("popularityPolicy")
                    .filter(|_| needs_metric(&candidates[idx]))
                    .and_then(|p| p["field"].as_str()).map(str::to_owned),
            )
        })
        .collect();

    let mut done = 0usize;
    let concurrency = jobs.len().clamp(1, 8);
    let mut stream = stream::iter(jobs)
        .map(|(idx, pid, gid, tok, field)| {
            let app_c = app.clone();
            async move {
                let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remain < Duration::from_millis(120) {
                    return None;
                }
                let per_call_timeout = remain.min(Duration::from_secs(4));
                let empty_q = crate::Query::new();
                // 1. Fast `preview` first
                if let Ok(Ok(card)) = tokio::time::timeout(
                    per_call_timeout,
                    app_c.providers.preview(&app_c, &pid, &gid, &empty_q),
                )
                .await
                {
                    let has_tags = card.extra.get("tags").is_some_and(|v| {
                        !crate::search::tag_normalize::parse_provider_tags_value(v).is_empty()
                    });
                    let present = field.as_deref().is_some_and(|f| match f {
                        "favorites" => card.favorites.is_some(),
                        _ => card.extra.get(f).and_then(serde_json::Value::as_u64).is_some(),
                    });
                    if present || (has_tags && field.is_none()) {
                        return Some((idx, Some(card), None));
                    }
                }
                let remain2 = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remain2 < Duration::from_millis(120) {
                    return Some((idx, None, None));
                }
                // 2. Fallback to full `gallery` detail
                let detail = tokio::time::timeout(
                    remain2.min(Duration::from_secs(4)),
                    app_c.providers.gallery(&app_c, &pid, &gid, &tok, 0),
                )
                .await
                .ok()
                .and_then(|r| r.ok());
                Some((idx, None, detail))
            }
        })
        .buffer_unordered(concurrency);

    while let Ok(Some(item)) = tokio::time::timeout_at(deadline, stream.next()).await {
        let Some((idx, card_opt, detail_opt)) = item else {
            continue;
        };
        done += 1;
        let g = &mut candidates[idx];
        if let Some(card) = card_opt {
            let field = g.extra.get("popularityPolicy").and_then(|p| p["field"].as_str());
            let value = match field {
                Some("favorites") => card.favorites.map(serde_json::Value::from),
                Some(key) => card.extra.get(key).cloned(),
                None => None,
            };
            merge_metric(g, value.as_ref());
            if g.category.is_none() && card.category.is_some() {
                g.category = card.category;
            }
            if g.language.is_none() && card.language.is_some() {
                g.language = card.language;
            }
            if g.pages.is_none() && card.pages.is_some() {
                g.pages = card.pages;
            }
            if g.rating.is_none() && card.rating.is_some() {
                g.rating = card.rating;
            }
            if let Some(tags_val) = card.extra.get("tags") {
                g.extra.insert("tags".into(), tags_val.clone());
            }
        } else if let Some(detail) = detail_opt {
            let d = &detail.data;
            let value = g.extra.get("popularityPolicy").and_then(|p| p["field"].as_str()).and_then(|f| d.get(f));
            merge_metric(g, value);
            if g.category.is_none()
                && let Some(cat) = d["category"].as_str().filter(|s| !s.trim().is_empty())
            {
                g.category = Some(cat.to_owned());
            }
            if g.language.is_none()
                && let Some(lang) = d["language"].as_str().filter(|s| !s.trim().is_empty())
            {
                g.language = Some(lang.to_owned());
            }
            if g.pages.is_none()
                && let Some(p) = d["pages"].as_u64()
            {
                g.pages = Some(p);
            }
            if g.rating.is_none()
                && let Some(r) = d["rating"].as_f64()
            {
                g.rating = Some(r);
            }
            if let Some(tags_val) = d.get("tags") {
                g.extra.insert("tags".into(), tags_val.clone());
            }
        }
    }
    done
}
