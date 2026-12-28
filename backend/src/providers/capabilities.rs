//! Structured capability descriptors declared by every Provider.
//!
//! The frontend reads these descriptors from `GET /api/providers` to dynamically build
//! site switches, navigation entries, search filters, gallery actions, and admin settings.

use crate::models::Category;
use crate::{Result, error};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagSearchType {
    Specified,
    Detailed,
    Fuzzy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FallbackPolicy {
    #[default]
    KeepOriginal,
    SkipTerm,
    UseEhCanonical,
    ErrorOnMissing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagConversionRule {
    /// Source namespace matched by this rule (e.g. `"artist"`, `"female"`, or `"*"` for wildcard).
    pub namespace: String,
    /// Regex pattern applied strictly to the single resolved tag string (e.g. `"^artist:(.+)$"`).
    pub pattern: String,
    /// Replacement template (e.g. `"author:$1"`).
    #[serde(default)]
    pub replacement: String,
    /// If true, tags in this namespace are explicitly excluded from the target query.
    #[serde(default)]
    pub exclude: bool,
    /// Optional language override from UTD concept (`"en"`, `"zh-CN"`, `"zh-TW"`, `"ja"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Wrap tag value in quotes if it contains whitespace.
    #[serde(default = "default_true")]
    pub quote_spaces: bool,
    /// Optional characters to backslash-escape inside the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escape_chars: Option<String>,
    /// Optional prefix prepended to the formatted tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Optional suffix appended to the formatted tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    /// Optional exact-match marker (e.g. `"$"` for EH).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exact_suffix: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagOperatorSupport {
    #[serde(default = "default_true")]
    pub and: bool,
    #[serde(default = "default_true")]
    pub or: bool,
    #[serde(default = "default_true")]
    pub exclude: bool,
    #[serde(default)]
    pub exact: bool,
    /// Optional native AND prefix (e.g. `"+"` for JM).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub and_prefix: Option<String>,
    /// Optional native OR prefix (e.g. `"~"` for EH/HT).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub or_prefix: Option<String>,
    /// Optional native exclude prefix (e.g. `"-"`).
    #[serde(default = "default_minus")]
    pub exclude_prefix: String,
    /// Maximum number of concurrent search branches generated for multi-synonym expansion.
    #[serde(default = "default_max_branches")]
    pub max_branches: usize,
    /// Maximum synonym terms extracted per concept in fuzzy mode.
    #[serde(default = "default_max_terms")]
    pub max_terms_per_concept: usize,
}

fn default_true() -> bool {
    true
}
fn default_minus() -> String {
    "-".into()
}
fn default_max_branches() -> usize {
    6
}
fn default_max_terms() -> usize {
    4
}

impl Default for TagOperatorSupport {
    fn default() -> Self {
        Self {
            and: true,
            or: true,
            exclude: true,
            exact: false,
            and_prefix: None,
            or_prefix: None,
            exclude_prefix: "-".into(),
            max_branches: default_max_branches(),
            max_terms_per_concept: default_max_terms(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagConcurrencyConfig {
    #[serde(default = "default_max_concurrency")]
    pub max_concurrency: usize,
    #[serde(default = "default_min_interval_ms")]
    pub min_interval_ms: u64,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_max_concurrency() -> usize {
    3
}
fn default_min_interval_ms() -> u64 {
    1000
}
fn default_timeout_ms() -> u64 {
    20_000
}

impl Default for TagConcurrencyConfig {
    fn default() -> Self {
        Self {
            max_concurrency: default_max_concurrency(),
            min_interval_ms: default_min_interval_ms(),
            timeout_ms: default_timeout_ms(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagSearchCapabilities {
    #[serde(rename = "type")]
    pub search_type: TagSearchType,
    /// UTD source identifier (`"eh"`, `"nh"`, `"ht"`, `"jm"`). Required for `specified` & `detailed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Tag regex conversion rules used by `detailed` mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<TagConversionRule>,
    #[serde(default)]
    pub fallback_policy: FallbackPolicy,
    #[serde(default)]
    pub operators: TagOperatorSupport,
    /// Optional per-namespace language priority overrides for `fuzzy` mode.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub language_preferences: HashMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<TagConcurrencyConfig>,
}

/// Pre-compiled regex rule ready for fast, validated execution.
#[derive(Clone, Debug)]
pub struct CompiledConversionRule {
    pub rule: TagConversionRule,
    pub regex: Regex,
}

impl TagSearchCapabilities {
    pub fn specified(source: impl Into<String>) -> Self {
        Self {
            search_type: TagSearchType::Specified,
            source: Some(source.into()),
            rules: Vec::new(),
            fallback_policy: FallbackPolicy::KeepOriginal,
            operators: TagOperatorSupport::default(),
            language_preferences: HashMap::new(),
            concurrency: None,
        }
    }

    pub fn fuzzy() -> Self {
        Self {
            search_type: TagSearchType::Fuzzy,
            source: None,
            rules: Vec::new(),
            fallback_policy: FallbackPolicy::KeepOriginal,
            operators: TagOperatorSupport {
                and: true,
                or: true,
                exclude: true,
                exact: false,
                and_prefix: Some("+".into()),
                or_prefix: None,
                exclude_prefix: "-".into(),
                max_branches: 6,
                max_terms_per_concept: 4,
            },
            language_preferences: HashMap::new(),
            concurrency: Some(TagConcurrencyConfig::default()),
        }
    }

    /// Validates declaration semantics and pre-compiles all `detailed` regex rules at load time.
    pub fn validate_and_compile(&self) -> Result<Vec<CompiledConversionRule>> {
        match self.search_type {
            TagSearchType::Specified => {
                if self.source.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(error(
                        400,
                        "tagSearch.type = specified 时必须声明 UTD source 来源标识",
                    ));
                }
                Ok(Vec::new())
            }
            TagSearchType::Detailed => {
                if self.source.as_deref().unwrap_or("").trim().is_empty() {
                    return Err(error(
                        400,
                        "tagSearch.type = detailed 时必须声明基准 source（通常为 eh）",
                    ));
                }
                if self.rules.is_empty() {
                    return Err(error(
                        400,
                        "tagSearch.type = detailed 时至少需要声明一条转换规则 rules",
                    ));
                }
                let mut compiled = Vec::with_capacity(self.rules.len());
                for (idx, rule) in self.rules.iter().enumerate() {
                    if rule.namespace.trim().is_empty() {
                        return Err(error(
                            400,
                            format!("tagSearch.rules[{idx}] 缺少 namespace"),
                        ));
                    }
                    let regex = Regex::new(&rule.pattern).map_err(|e| {
                        error(
                            400,
                            format!(
                                "tagSearch.rules[{idx}] 正则表达式无效 ({}): {e}",
                                rule.pattern
                            ),
                        )
                    })?;
                    compiled.push(CompiledConversionRule {
                        rule: rule.clone(),
                        regex,
                    });
                }
                Ok(compiled)
            }
            TagSearchType::Fuzzy => Ok(Vec::new()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectOption {
    pub value: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub css_class: Option<String>,
}

impl SelectOption {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            css_class: None,
        }
    }

    pub fn with_class(
        value: impl Into<String>,
        label: impl Into<String>,
        css_class: impl Into<String>,
    ) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            css_class: Some(css_class.into()),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogCapabilities {
    pub home: bool,
    pub popular: bool,
    pub watched: bool,
    pub random: bool,
    pub related: bool,
    #[serde(default)]
    pub categories: Vec<Category>,
    /// Query parameter name used when submitting category chips (`"cats"` or `"types"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_param: Option<String>,
    /// If true, only a single category chip can be active at once (e.g. JM).
    #[serde(default)]
    pub single_category: bool,
    /// Optional label for the category fieldset in the filter panel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_label: Option<String>,
    /// Whether `popular` / `watched` views support sub-toolbars (e.g. JM weekly / promote tabs).
    #[serde(default)]
    pub sub_toolbars: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchCapabilities {
    pub keyword: bool,
    pub tags: bool,
    pub multi_tag: bool,
    pub exclude_tags: bool,
    pub or_tags: bool,
    pub tag_suggest: bool,
    pub tag_mapping: bool,
    /// `"eh"` (namespace:tag$ + quotes) or `"jm"` (+term / -term / bare OR).
    pub syntax_mode: String,
    /// Available language / country filter options.
    #[serde(default)]
    pub languages: Vec<SelectOption>,
    /// Query param name for language filter (`"lang"` for select, `"countries"` for multi-chip).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language_param: Option<String>,
    /// `"select"` or `"chips"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language_ui: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language_label: Option<String>,
    /// Available sort options.
    #[serde(default)]
    pub sorts: Vec<SelectOption>,
    /// Whether sort UI uses a two-dropdown mode+range layout (NH).
    #[serde(default)]
    pub split_popular_sort: bool,
    #[serde(default)]
    pub popular_ranges: Vec<SelectOption>,
    /// Rating filter support (e.g. EH 2-5 stars).
    pub min_rating: bool,
    /// Page count min/max filter support.
    pub page_range: bool,
    /// Provider-specific boolean flags (e.g. EH `torrents`, `expunged`, `ignoreLanguage`, ...).
    #[serde(default)]
    pub extra_flags: Vec<SelectOption>,
    /// Whether filters panel is also shown on the `popular` tab.
    #[serde(default)]
    pub filters_on_popular: bool,
    /// Whether total result count can be reported.
    pub total_count: bool,
    /// Whether provider returns meaningful native ranking order.
    pub native_ranking: bool,
    /// Whether cursor pagination is supported.
    pub cursor_pagination: bool,
    /// Optional search hint shown in the filter panel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Whether to link to `#/search-guide` in the filter panel.
    #[serde(default)]
    pub search_guide: bool,
    /// Heading title of the filter panel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_title: Option<String>,
    /// Standardized UTD tag search mode declaration (`specified` | `detailed` | `fuzzy`).
    /// Optional for backward compatibility with older plugins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_search: Option<TagSearchCapabilities>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthCapabilities {
    pub supported: bool,
    pub required: bool,
    /// `"none"` | `"cookies_or_password"` | `"api_key"` | `"username_password"`.
    pub kind: String,
    /// Admin account panel identifier so shared auth (EH & EX) renders once cleanly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_group: Option<String>,
    pub supports_web_login: bool,
    pub supports_cookie_import: bool,
    pub supports_refresh: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkCapabilities {
    pub supports_proxy: bool,
    pub supports_nodes: bool,
    pub default_timeout_secs: u64,
    pub max_retries: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_per_sec: Option<f32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReaderCapabilities {
    pub chapters: bool,
    pub resolutions: bool,
    pub reload_token: bool,
    pub descrambled_images: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FavoritesCapabilities {
    pub supported: bool,
    pub cloud_sync: bool,
    pub categories: bool,
    pub local_only: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionCapabilities {
    pub supported: bool,
    pub authors: bool,
    pub tags: bool,
    pub admin_only: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommunityCapabilities {
    pub comments: bool,
    /// True if comments are fetched lazily via `/api/comments/:gid/:token` (NH/JM).
    pub comments_endpoint: bool,
    pub rating: bool,
    pub likes: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCapabilities {
    pub supported: bool,
    pub multi_chapter: bool,
    /// True if `token` is either equal to `gid` or represents a chapter ID (not a fixed 10-hex EH token).
    pub token_is_chapter_or_gid: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkParserCapabilities {
    pub supported: bool,
    #[serde(default)]
    pub hosts: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCapabilities {
    pub catalog: CatalogCapabilities,
    pub search: SearchCapabilities,
    pub auth: AuthCapabilities,
    pub network: NetworkCapabilities,
    pub reader: ReaderCapabilities,
    pub favorites: FavoritesCapabilities,
    pub subscription: SubscriptionCapabilities,
    pub community: CommunityCapabilities,
    pub download: DownloadCapabilities,
    pub link_parser: LinkParserCapabilities,
}
