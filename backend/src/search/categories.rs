//! Universal Category Mapping (UCM) — independent from UTD tag namespaces.
//!
//! UTD handles semantic tag resolution and language translation; UCM maps
//! provider-specific gallery categories to stable canonical category IDs and
//! evaluates two-stage (native pushdown + local FSS verification) category
//! include/exclude/unknown filters.

use crate::models::GallerySummary;
use crate::providers::capabilities::{
    CatalogCapabilities, CategoryMappingCapabilities, CategoryMappingRule, CategoryMappingType,
    CategoryStandard,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Stable canonical category IDs (independent of UI language).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalCategory {
    Doujinshi,
    Manga,
    ArtistCg,
    GameCg,
    Western,
    NonH,
    ImageSet,
    Cosplay,
    AsianPorn,
    Misc,
    Unknown,
}

impl CanonicalCategory {
    pub const ALL: [CanonicalCategory; 11] = [
        Self::Doujinshi,
        Self::Manga,
        Self::ArtistCg,
        Self::GameCg,
        Self::Western,
        Self::NonH,
        Self::ImageSet,
        Self::Cosplay,
        Self::AsianPorn,
        Self::Misc,
        Self::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Doujinshi => "doujinshi",
            Self::Manga => "manga",
            Self::ArtistCg => "artist_cg",
            Self::GameCg => "game_cg",
            Self::Western => "western",
            Self::NonH => "non_h",
            Self::ImageSet => "image_set",
            Self::Cosplay => "cosplay",
            Self::AsianPorn => "asian_porn",
            Self::Misc => "misc",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_str_loose(raw: &str) -> Option<Self> {
        let norm: String = raw
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        match norm.as_str() {
            "doujinshi" | "doujin" => Some(Self::Doujinshi),
            "manga" => Some(Self::Manga),
            "artist_cg" | "artistcg" => Some(Self::ArtistCg),
            "game_cg" | "gamecg" => Some(Self::GameCg),
            "western" => Some(Self::Western),
            "non_h" | "nonh" => Some(Self::NonH),
            "image_set" | "imageset" => Some(Self::ImageSet),
            "cosplay" => Some(Self::Cosplay),
            "asian_porn" | "asianporn" => Some(Self::AsianPorn),
            "misc" | "other" => Some(Self::Misc),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    /// Migrates legacy EH `f_cats` bitmask (where set bits mean *excluded* on EH)
    /// into canonical excluded categories without coercing unknown bits.
    pub fn from_legacy_eh_excluded_mask(mask: u32) -> Vec<CanonicalCategory> {
        const BITS: [(u32, CanonicalCategory); 10] = [
            (2, CanonicalCategory::Doujinshi),
            (4, CanonicalCategory::Manga),
            (8, CanonicalCategory::ArtistCg),
            (16, CanonicalCategory::GameCg),
            (512, CanonicalCategory::Western),
            (256, CanonicalCategory::NonH),
            (32, CanonicalCategory::ImageSet),
            (64, CanonicalCategory::Cosplay),
            (128, CanonicalCategory::AsianPorn),
            (1, CanonicalCategory::Misc),
        ];
        BITS.iter()
            .filter_map(|(bit, cat)| ((mask & bit) != 0).then_some(*cat))
            .collect()
    }
}

/// Policy for galleries whose category cannot be reliably verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownCategoryPolicy {
    /// Allow into confirmed results while marking category unverified.
    Include,
    /// Exclude whenever category cannot be verified to satisfy include/exclude rules.
    Exclude,
    /// Route to the separate unverified / possible-match bucket.
    Separate,
}

impl Default for UnknownCategoryPolicy {
    fn default() -> Self {
        Self::Exclude
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryFilter {
    /// Empty means unrestricted (all categories eligible unless excluded).
    #[serde(default)]
    pub include: Vec<CanonicalCategory>,
    /// Exclusion always takes precedence over inclusion.
    #[serde(default)]
    pub exclude: Vec<CanonicalCategory>,
    #[serde(default)]
    pub unknown_policy: UnknownCategoryPolicy,
}

impl CategoryFilter {
    pub fn is_empty(&self) -> bool {
        self.include.is_empty() && self.exclude.is_empty()
    }

    pub fn default_strict_exclusions() -> Self {
        Self {
            include: Vec::new(),
            exclude: vec![
                CanonicalCategory::Cosplay,
                CanonicalCategory::Misc,
                CanonicalCategory::ImageSet,
            ],
            unknown_policy: UnknownCategoryPolicy::Exclude,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedCategory {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_id: Option<String>,
    pub canonical_ids: Vec<CanonicalCategory>,
    pub mapping_type: CategoryMappingType,
}

impl ResolvedCategory {
    pub fn unknown(native_id: Option<String>) -> Self {
        Self {
            native_id,
            canonical_ids: vec![CanonicalCategory::Unknown],
            mapping_type: CategoryMappingType::Unknown,
        }
    }

    pub fn is_unknown(&self) -> bool {
        self.mapping_type == CategoryMappingType::Unknown
            || self.canonical_ids.is_empty()
            || self
                .canonical_ids
                .iter()
                .all(|c| *c == CanonicalCategory::Unknown)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CategoryDecision {
    Pass,
    Reject,
    NeedsVerification,
}

/// Maps a gallery's native category string to canonical UCM categories using
/// the provider's declared `CategoryMappingCapabilities`. Never infers
/// category from arbitrary title keywords.
pub fn resolve_gallery_category(
    gallery: &GallerySummary,
    catalog_caps: Option<&CatalogCapabilities>,
) -> ResolvedCategory {
    let raw_native = gallery
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(native) = raw_native else {
        return ResolvedCategory::unknown(None);
    };

    let norm_native = normalize_native_cat(native);

    if let Some(mapping) = catalog_caps.and_then(|c| c.category_mapping.as_ref()) {
        for rule in &mapping.rules {
            if normalize_native_cat(&rule.native_id) == norm_native {
                let ids: Vec<CanonicalCategory> = rule
                    .canonical_ids
                    .iter()
                    .filter_map(|s| CanonicalCategory::from_str_loose(s))
                    .collect();
                if !ids.is_empty() {
                    return ResolvedCategory {
                        native_id: Some(native.to_owned()),
                        canonical_ids: ids,
                        mapping_type: rule.mapping_type,
                    };
                }
            }
        }
    }

    // Fallback: only match exact standard canonical category strings (e.g. EH "Doujinshi", "Artist CG")
    // when a legacy provider omitted `categoryMapping`. Never coerce unknown strings to Misc!
    if let Some(canon) = CanonicalCategory::from_str_loose(native)
        && canon != CanonicalCategory::Unknown
    {
        return ResolvedCategory {
            native_id: Some(native.to_owned()),
            canonical_ids: vec![canon],
            mapping_type: CategoryMappingType::Inferred,
        };
    }

    ResolvedCategory::unknown(Some(native.to_owned()))
}

fn normalize_native_cat(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
        .collect()
}

/// Evaluates Stage-2 FSS local category filtering against a resolved gallery category.
///
/// Rules:
/// - Empty include + empty exclude => `Pass`.
/// - Unknown category => governed by `filter.unknown_policy` (never falsely claimed safe!).
/// - Exclusion always overrides inclusion: any overlap with `exclude` => `Reject`.
/// - Non-empty `include` => at least one canonical ID must be in `include` (OR).
pub fn evaluate_category_filter(
    resolved: &ResolvedCategory,
    filter: &CategoryFilter,
) -> CategoryDecision {
    if filter.is_empty() {
        return CategoryDecision::Pass;
    }

    if resolved.is_unknown() {
        return match filter.unknown_policy {
            UnknownCategoryPolicy::Include => CategoryDecision::Pass,
            UnknownCategoryPolicy::Exclude => CategoryDecision::Reject,
            UnknownCategoryPolicy::Separate => CategoryDecision::NeedsVerification,
        };
    }

    // Exclusion takes precedence over inclusion.
    if resolved
        .canonical_ids
        .iter()
        .any(|c| filter.exclude.contains(c))
    {
        return CategoryDecision::Reject;
    }

    if !filter.include.is_empty() {
        let matched = resolved
            .canonical_ids
            .iter()
            .any(|c| filter.include.contains(c));
        if !matched {
            return CategoryDecision::Reject;
        }
    }

    CategoryDecision::Pass
}

/// Provider-aware Stage-2 category evaluation:
/// - Providers declaring `categoryStandard: "norm"` maintain their own category system and are
///   NOT affected by unified EH advanced category filters (always `Pass`).
/// - Providers declaring `categoryStandard: "eh"` obey unified UCM include/exclude/unknown rules.
pub fn evaluate_category_filter_for_provider(
    catalog_caps: Option<&CatalogCapabilities>,
    resolved: &ResolvedCategory,
    filter: &CategoryFilter,
) -> CategoryDecision {
    if catalog_caps.is_some_and(|c| c.category_standard == CategoryStandard::Norm) {
        return CategoryDecision::Pass;
    }
    evaluate_category_filter(resolved, filter)
}

/// Stage-1 native filter pushdown plan for a single provider.
///
/// - Multi-category providers (e.g. EH, HT): pushes down a single comma-separated native param.
/// - Single-category providers (e.g. JM): generates multiple native branch values when multiple
///   canonical includes map to multiple distinct native IDs.
/// - Providers without accurate native category mapping: returns `None` so FSS handles Stage-2 locally.
#[derive(Clone, Debug, Default)]
pub struct NativeCategoryPushdown {
    pub param_name: Option<String>,
    /// Each entry is a native param value for one query branch (`cats=doujinshi,manga` or `category=doujin`).
    pub branch_values: Vec<String>,
    /// True when the provider itself couldn't express part of the filter (always verified in Stage 2).
    pub requires_local_verification: bool,
}

pub fn plan_native_category_pushdown(
    catalog_caps: &CatalogCapabilities,
    filter: &CategoryFilter,
) -> NativeCategoryPushdown {
    if filter.is_empty() || catalog_caps.category_standard == CategoryStandard::Norm {
        return NativeCategoryPushdown::default();
    }
    let Some(ref mapping) = catalog_caps.category_mapping else {
        return NativeCategoryPushdown {
            param_name: None,
            branch_values: Vec::new(),
            requires_local_verification: true,
        };
    };
    let Some(ref param) = catalog_caps.category_param else {
        return NativeCategoryPushdown {
            param_name: None,
            branch_values: Vec::new(),
            requires_local_verification: true,
        };
    };
    if !mapping.supports_native_filter || mapping.rules.is_empty() {
        return NativeCategoryPushdown {
            param_name: None,
            branch_values: Vec::new(),
            requires_local_verification: true,
        };
    }

    // Collect candidate native IDs eligible under include & exclude rules.
    let mut eligible_native: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let mut has_overlap_or_lossy = false;

    for rule in &mapping.rules {
        let canons: Vec<CanonicalCategory> = rule
            .canonical_ids
            .iter()
            .filter_map(|s| CanonicalCategory::from_str_loose(s))
            .collect();
        if canons.is_empty() {
            continue;
        }
        if rule.mapping_type != CategoryMappingType::Exact {
            has_overlap_or_lossy = true;
        }
        // Only drop a native category if ALL of its canonical meanings are excluded.
        let all_excluded = canons.iter().all(|c| filter.exclude.contains(c));
        if all_excluded {
            continue;
        }
        let matches_include = filter.include.is_empty()
            || canons.iter().any(|c| filter.include.contains(c));
        if matches_include && seen.insert(rule.native_id.clone()) {
            eligible_native.push(rule.native_id.clone());
        }
    }

    // If all native categories are still eligible (e.g. provider has none of the excluded categories),
    // avoid sending a redundant native filter param.
    if eligible_native.is_empty() || eligible_native.len() == mapping.rules.len() {
        return NativeCategoryPushdown {
            param_name: None,
            branch_values: Vec::new(),
            requires_local_verification: true,
        };
    }

    if mapping.supports_multiple_categories && !catalog_caps.single_category {
        NativeCategoryPushdown {
            param_name: Some(param.clone()),
            branch_values: vec![eligible_native.join(",")],
            requires_local_verification: true,
        }
    } else if !filter.include.is_empty() {
        // Single-category provider with explicit include(s): branch per native category (capped at 4).
        eligible_native.truncate(4);
        NativeCategoryPushdown {
            param_name: Some(param.clone()),
            branch_values: eligible_native,
            requires_local_verification: true,
        }
    } else {
        // Single-category provider with only exclusions: do NOT falsely narrow to 1 native category!
        // Let FSS Stage-2 filter locally.
        NativeCategoryPushdown {
            param_name: None,
            branch_values: Vec::new(),
            requires_local_verification: has_overlap_or_lossy || true,
        }
    }
}

/// Helper to construct EH/EX exact UCM mapping rules.
pub fn eh_category_mapping() -> CategoryMappingCapabilities {
    let pairs = [
        ("doujinshi", "doujinshi"),
        ("manga", "manga"),
        ("artistcg", "artist_cg"),
        ("gamecg", "game_cg"),
        ("western", "western"),
        ("nonh", "non_h"),
        ("imageset", "image_set"),
        ("cosplay", "cosplay"),
        ("asianporn", "asian_porn"),
        ("misc", "misc"),
    ];
    CategoryMappingCapabilities {
        supports_native_filter: true,
        supports_multiple_categories: true,
        supports_category_exclusion: true,
        rules: pairs
            .into_iter()
            .map(|(native, canon)| CategoryMappingRule {
                native_id: native.into(),
                canonical_ids: vec![canon.into()],
                mapping_type: CategoryMappingType::Exact,
            })
            .collect(),
    }
}
