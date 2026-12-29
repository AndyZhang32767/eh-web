//! Multi-stage cross-platform Work / Edition / Series identity matching.
//!
//! Never merges solely on title string similarity. Enforces hard conflict rules
//! (different chapter numbers, collection vs single chapter, conflicting authors,
//! and manual split overrides) and separates Editions by language/translator/release.

use crate::gallery_index::title_parser::{ParsedTitle, title_similarity};
use crate::utd::fold;
use serde::{Deserialize, Serialize};

pub const WEIGHT_TITLE: f64 = 0.40;
pub const WEIGHT_AUTHOR: f64 = 0.25;
pub const WEIGHT_FINGERPRINT: f64 = 0.15;
pub const WEIGHT_SERIES: f64 = 0.10;
pub const WEIGHT_PAGES: f64 = 0.05;
pub const WEIGHT_CIRCLE: f64 = 0.05;
/// Hard merge guard: if both works have known positive page counts differing by >= 12 pages,
/// forcibly refuse merging so matching continues to subsequent candidates.
pub const MAX_MERGE_PAGE_DIFF: u32 = 12;

/// Returns `true` when both items have known positive page counts and differ by >= 12 pages.
#[inline]
pub fn has_page_count_conflict(pages_a: Option<u32>, pages_b: Option<u32>) -> bool {
    matches!(
        (pages_a, pages_b),
        (Some(pa), Some(pb)) if pa > 0 && pb > 0 && pa.abs_diff(pb) >= MAX_MERGE_PAGE_DIFF
    )
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchCandidateInfo {
    pub provider_id: String,
    pub native_id: String,
    pub parsed: ParsedTitle,
    pub pages: Option<u32>,
    pub language: Option<String>,
    pub media_fingerprint: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchDecision {
    /// Reliably confirmed as the same Work (may still be a distinct Edition).
    ConfirmedSameWork,
    /// Same Series, distinct Work (e.g. Vol. 1 vs Vol. 2).
    SameSeriesDifferentWork,
    /// Collection contains single chapter (never deduplicated).
    ContainsRelation,
    /// Plausible match but lacks corroborating evidence (title-only); kept pending.
    PendingConfirmation,
    /// Hard conflict or insufficient evidence.
    Rejected,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchEvaluation {
    pub decision: MatchDecision,
    pub score: f64,
    pub same_edition: bool,
    pub title_score: f64,
    pub author_matched: bool,
    pub circle_matched: bool,
    pub fingerprint_matched: bool,
    pub series_aligned: bool,
    pub pages_aligned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_reason: Option<String>,
}

fn norm_actor(s: &str) -> String {
    fold(s)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn sets_overlap_str(a: &[String], b: &[String]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let na: Vec<String> = a.iter().map(|x| norm_actor(x)).filter(|x| !x.is_empty()).collect();
    let nb: Vec<String> = b.iter().map(|x| norm_actor(x)).filter(|x| !x.is_empty()).collect();
    na.iter().any(|x| nb.iter().any(|y| x == y))
}

fn best_title_similarity(a: &ParsedTitle, b: &ParsedTitle) -> f64 {
    let mut cands_a = vec![a.core_title.as_str()];
    if let Some(ref r) = a.romanized_title {
        cands_a.push(r.as_str());
    }
    if let Some(ref c) = a.chinese_title {
        cands_a.push(c.as_str());
    }
    if let Some(ref j) = a.japanese_title {
        cands_a.push(j.as_str());
    }

    let mut cands_b = vec![b.core_title.as_str()];
    if let Some(ref r) = b.romanized_title {
        cands_b.push(r.as_str());
    }
    if let Some(ref c) = b.chinese_title {
        cands_b.push(c.as_str());
    }
    if let Some(ref j) = b.japanese_title {
        cands_b.push(j.as_str());
    }

    let mut best = 0.0f64;
    for ta in &cands_a {
        for tb in &cands_b {
            let s = title_similarity(ta, tb);
            if s > best {
                best = s;
            }
        }
    }
    best
}

fn series_similarity(a: &ParsedTitle, b: &ParsedTitle) -> f64 {
    match (&a.series_name, &b.series_name) {
        (Some(sa), Some(sb)) => title_similarity(sa, sb),
        _ => best_title_similarity(a, b),
    }
}

fn edition_compatible(a: &MatchCandidateInfo, b: &MatchCandidateInfo) -> bool {
    let la = a
        .language
        .as_deref()
        .or(a.parsed.language.as_deref())
        .map(str::to_ascii_lowercase);
    let lb = b
        .language
        .as_deref()
        .or(b.parsed.language.as_deref())
        .map(str::to_ascii_lowercase);
    if let (Some(x), Some(y)) = (&la, &lb)
        && x != y
    {
        return false;
    }

    let ta = a.parsed.translators.first().map(|s| norm_actor(s));
    let tb = b.parsed.translators.first().map(|s| norm_actor(s));
    if let (Some(x), Some(y)) = (&ta, &tb)
        && !x.is_empty()
        && !y.is_empty()
        && x != y
    {
        return false;
    }

    let ra: Vec<String> = a.parsed.release_types.iter().map(|s| s.to_ascii_lowercase()).collect();
    let rb: Vec<String> = b.parsed.release_types.iter().map(|s| s.to_ascii_lowercase()).collect();
    if !ra.is_empty() && !rb.is_empty() && ra != rb {
        return false;
    }

    true
}

/// Evaluates whether two gallery records represent the same Work, the same Series,
/// a collection-contains relation, a pending candidate, or a hard conflict.
pub fn evaluate_pair(a: &MatchCandidateInfo, b: &MatchCandidateInfo) -> MatchEvaluation {
    // Same exact platform + native ID is trivially the same record.
    if a.provider_id == b.provider_id && a.native_id == b.native_id {
        return MatchEvaluation {
            decision: MatchDecision::ConfirmedSameWork,
            score: 1.0,
            same_edition: true,
            title_score: 1.0,
            author_matched: true,
            circle_matched: true,
            fingerprint_matched: true,
            series_aligned: true,
            pages_aligned: true,
            conflict_reason: None,
        };
    }

    let title_sim = best_title_similarity(&a.parsed, &b.parsed);
    let series_sim = series_similarity(&a.parsed, &b.parsed);

    // Author evidence: UTD Concept ID first, then normalized artist strings.
    let author_concept_match = !a.parsed.author_concept_ids.is_empty()
        && !b.parsed.author_concept_ids.is_empty()
        && a.parsed
            .author_concept_ids
            .iter()
            .any(|id| b.parsed.author_concept_ids.contains(id));
    let author_name_match = sets_overlap_str(&a.parsed.artists, &b.parsed.artists);
    let author_matched = author_concept_match || author_name_match;

    let both_have_author = (!a.parsed.author_concept_ids.is_empty() || !a.parsed.artists.is_empty())
        && (!b.parsed.author_concept_ids.is_empty() || !b.parsed.artists.is_empty());

    // Circle evidence (handles `[Kedama Gyuunyuu]` vs `[KedamaMilk]` when artist matches too)
    let circle_concept_match = !a.parsed.circle_concept_ids.is_empty()
        && !b.parsed.circle_concept_ids.is_empty()
        && a.parsed
            .circle_concept_ids
            .iter()
            .any(|id| b.parsed.circle_concept_ids.contains(id));
    let circle_name_match = match (&a.parsed.circle, &b.parsed.circle) {
        (Some(ca), Some(cb)) => norm_actor(ca) == norm_actor(cb),
        _ => false,
    };
    // Sometimes circle is placed as solo `[Circle]` in artists on one site and in circle on another
    let cross_circle_artist = a.parsed.circle.as_deref().is_some_and(|ca| {
        b.parsed.artists.iter().any(|ab| norm_actor(ca) == norm_actor(ab))
    }) || b.parsed.circle.as_deref().is_some_and(|cb| {
        a.parsed.artists.iter().any(|aa| norm_actor(cb) == norm_actor(aa))
    });
    let circle_matched = circle_concept_match || circle_name_match || cross_circle_artist;

    let parody_matched = (!a.parsed.parody_concept_ids.is_empty()
        && a.parsed
            .parody_concept_ids
            .iter()
            .any(|id| b.parsed.parody_concept_ids.contains(id)))
        || match (&a.parsed.parody, &b.parsed.parody) {
            (Some(pa), Some(pb)) => title_similarity(pa, pb) >= 0.85,
            _ => false,
        };

    let fingerprint_matched = match (&a.media_fingerprint, &b.media_fingerprint) {
        (Some(fa), Some(fb)) if !fa.is_empty() && fa == fb => true,
        _ => false,
    };

    // HARD CONFLICT 1: Conflicting explicit authors -> NEVER auto-merge!
    if both_have_author && !author_matched && !cross_circle_artist && !fingerprint_matched {
        return MatchEvaluation {
            decision: MatchDecision::Rejected,
            score: 0.0,
            same_edition: false,
            title_score: title_sim,
            author_matched: false,
            circle_matched,
            fingerprint_matched: false,
            series_aligned: false,
            pages_aligned: false,
            conflict_reason: Some("作者明确不同，拒绝自动合并".into()),
        };
    }

    // HARD CONFLICT 2: Collection vs Single Chapter -> establish `contains` relation, NEVER merge!
    if a.parsed.is_collection != b.parsed.is_collection {
        let same_family = series_sim >= 0.72 && (author_matched || circle_matched || parody_matched);
        if same_family {
            return MatchEvaluation {
                decision: MatchDecision::ContainsRelation,
                score: series_sim * WEIGHT_TITLE + if author_matched { WEIGHT_AUTHOR } else { 0.0 },
                same_edition: false,
                title_score: title_sim,
                author_matched,
                circle_matched,
                fingerprint_matched,
                series_aligned: true,
                pages_aligned: false,
                conflict_reason: Some("合集与单章建立包含关系，不直接去重".into()),
            };
        }
        return MatchEvaluation {
            decision: MatchDecision::Rejected,
            score: 0.0,
            same_edition: false,
            title_score: title_sim,
            author_matched,
            circle_matched,
            fingerprint_matched,
            series_aligned: false,
            pages_aligned: false,
            conflict_reason: Some("合集与单章不满足包含关系".into()),
        };
    }

    // HARD CONFLICT 3: Distinct explicit chapter/volume numbers -> different Work (same Series)!
    let (ch_a, ch_b) = (
        a.parsed.volume_or_chapter.as_deref(),
        b.parsed.volume_or_chapter.as_deref(),
    );
    if ch_a != ch_b && (ch_a.is_some() || ch_b.is_some()) {
        // Explicit different volumes (e.g. Vol. 1 vs Vol. 8, or `3` vs `4`, or `III` vs none/IV)
        let same_series = series_sim >= 0.75 && (author_matched || circle_matched);
        return MatchEvaluation {
            decision: if same_series {
                MatchDecision::SameSeriesDifferentWork
            } else {
                MatchDecision::Rejected
            },
            score: if same_series { series_sim * 0.6 } else { 0.0 },
            same_edition: false,
            title_score: title_sim,
            author_matched,
            circle_matched,
            fingerprint_matched,
            series_aligned: same_series,
            pages_aligned: false,
            conflict_reason: Some(format!(
                "章节/卷号不同 ({:?} vs {:?})，属于不同 Work",
                ch_a, ch_b
            )),
        };
    }

    // Chapter ranges must also align if both present
    if let (Some(ra), Some(rb)) = (a.parsed.chapter_range, b.parsed.chapter_range)
        && ra != rb
    {
        return MatchEvaluation {
            decision: if series_sim >= 0.75 && (author_matched || circle_matched) {
                MatchDecision::SameSeriesDifferentWork
            } else {
                MatchDecision::Rejected
            },
            score: 0.0,
            same_edition: false,
            title_score: title_sim,
            author_matched,
            circle_matched,
            fingerprint_matched,
            series_aligned: false,
            pages_aligned: false,
            conflict_reason: Some(format!("章节范围不同 ({ra:?} vs {rb:?})")),
        };
    }

    // HARD CONFLICT 4: Page count difference >= 12 pages -> forcibly do NOT merge,
    // allowing the caller to continue searching subsequent candidates!
    let pages_a = a.pages.or(a.parsed.pages);
    let pages_b = b.pages.or(b.parsed.pages);
    if has_page_count_conflict(pages_a, pages_b) {
        let diff = pages_a.unwrap().abs_diff(pages_b.unwrap());
        return MatchEvaluation {
            decision: MatchDecision::Rejected,
            score: 0.0,
            same_edition: false,
            title_score: title_sim,
            author_matched,
            circle_matched,
            fingerprint_matched,
            series_aligned: false,
            pages_aligned: false,
            conflict_reason: Some(format!(
                "页数相差 {diff} 页（>= {MAX_MERGE_PAGE_DIFF} 页），强制不合并"
            )),
        };
    }

    // Pages alignment (allow small tolerance for cover/credit pages added by scanlators)
    let pages_aligned = match (pages_a, pages_b) {
        (Some(pa), Some(pb)) if pa > 0 && pb > 0 => {
            let diff = pa.abs_diff(pb);
            let max_p = pa.max(pb);
            diff <= 4 || (diff as f64 / max_p as f64) <= 0.12
        }
        _ => false,
    };

    let series_aligned = ch_a.is_some() && ch_a == ch_b && series_sim >= 0.80;

    // Weighted multi-evidence score (exact default weights: 40/25/15/10/5/5)
    let mut score = 0.0;
    score += title_sim * WEIGHT_TITLE;
    if author_matched {
        score += WEIGHT_AUTHOR;
    }
    if fingerprint_matched {
        score += WEIGHT_FINGERPRINT;
    }
    if series_aligned || (ch_a.is_none() && ch_b.is_none() && title_sim >= 0.88) {
        score += WEIGHT_SERIES;
    }
    if pages_aligned {
        score += WEIGHT_PAGES;
    }
    if circle_matched || parody_matched {
        score += WEIGHT_CIRCLE;
    }

    let corroborating = author_matched || circle_matched || fingerprint_matched || parody_matched;

    // Guard against title-only blind merging (Section 9):
    // Title similarity alone NEVER auto-confirms identity!
    let decision = if fingerprint_matched && (title_sim >= 0.55 || author_matched) {
        MatchDecision::ConfirmedSameWork
    } else if title_sim >= 0.82 && corroborating && score >= 0.65 {
        MatchDecision::ConfirmedSameWork
    } else if title_sim >= 0.85 && !corroborating {
        MatchDecision::PendingConfirmation
    } else if title_sim >= 0.72 && corroborating && score >= 0.50 {
        MatchDecision::PendingConfirmation
    } else {
        MatchDecision::Rejected
    };

    MatchEvaluation {
        decision,
        score,
        same_edition: decision == MatchDecision::ConfirmedSameWork && edition_compatible(a, b),
        title_score: title_sim,
        author_matched,
        circle_matched,
        fingerprint_matched,
        series_aligned,
        pages_aligned,
        conflict_reason: None,
    }
}
