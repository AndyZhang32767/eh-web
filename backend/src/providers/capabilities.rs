//! Structured capability descriptors declared by every Provider.
//!
//! The frontend reads these descriptors from `GET /api/providers` to dynamically build
//! site switches, navigation entries, search filters, gallery actions, and admin settings.

use crate::models::Category;
use serde::{Deserialize, Serialize};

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
