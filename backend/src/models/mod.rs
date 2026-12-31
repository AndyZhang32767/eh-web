//! Unified domain models shared by the core application, Provider SDK, and Search layer.
//!
//! Each model supports serialization to the existing frontend JSON wire format while
//! preserving provider-specific extension metadata (`extra`) so nothing is lost during
//! standardization.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub use crate::providers::capabilities::ProviderCapabilities;

// ---------- Metadata & Theme ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTheme {
    /// Theme ID applied when appearance preference is set to `"site"` (e.g. `"eh-classic"`, `"modern-dark"`).
    pub default_theme: String,
    /// Primary brand accent color in hex format.
    pub accent_color: String,
    /// Optional secondary/container tint in hex format.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_tint: Option<String>,
    /// Optional dedicated classic theme ID registered in `themes.css`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classic_theme: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderNavLabels {
    pub home: String,
    pub popular: String,
    pub watched: String,
    pub favorites: String,
    /// Target route for the `watched` nav slot (e.g. `#/list?type=watched` or `#/random`).
    pub watched_href: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderMetadata {
    pub id: String,
    pub short_name: String,
    pub name: String,
    pub icon: String,
    pub favicon: String,
    pub version: String,
    pub homepage: String,
    pub theme: ProviderTheme,
    pub nav: ProviderNavLabels,
    /// Search history bucket (`"eh"`, `"nh"`, `"jm"`, `"ht"`, or provider id).
    pub search_bucket: String,
    /// Placeholder text displayed in the search bar when this provider is active.
    pub search_placeholder: String,
}

// ---------- Configuration & Health ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderNetworkConfig {
    pub timeout_secs: u64,
    pub max_retries: u32,
    pub rate_limit_per_sec: Option<f32>,
    pub supports_proxy: bool,
    pub supports_nodes: bool,
}

impl Default for ProviderNetworkConfig {
    fn default() -> Self {
        Self {
            timeout_secs: 30,
            max_retries: 2,
            rate_limit_per_sec: None,
            supports_proxy: true,
            supports_nodes: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    pub enabled: bool,
    /// Default ranking weight for unified/federated search (`1.0` = neutral).
    pub search_weight: f64,
    pub network: ProviderNetworkConfig,
    /// Provider-specific default settings object (merged into `config.json` when needed).
    #[serde(default)]
    pub defaults: Value,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            search_weight: 1.0,
            network: ProviderNetworkConfig::default(),
            defaults: json!({}),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Healthy,
    Degraded,
    Unauthenticated,
    Offline,
    Disabled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHealth {
    pub provider_id: String,
    pub status: HealthStatus,
    pub ok: bool,
    pub authenticated: Option<bool>,
    pub latency_ms: Option<u64>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ProviderError>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub details: Map<String, Value>,
}

// ---------- Standardized Provider Error ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderErrorKind {
    InvalidRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    RateLimited,
    Timeout,
    Network,
    Upstream,
    Unsupported,
    Disabled,
    Internal,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderError {
    pub provider_id: String,
    pub kind: ProviderErrorKind,
    pub status: u16,
    pub message: String,
    pub retryable: bool,
}

impl ProviderError {
    pub fn new(
        provider_id: impl Into<String>,
        kind: ProviderErrorKind,
        status: u16,
        message: impl Into<String>,
    ) -> Self {
        let retryable = matches!(
            kind,
            ProviderErrorKind::RateLimited
                | ProviderErrorKind::Timeout
                | ProviderErrorKind::Network
                | ProviderErrorKind::Upstream
        );
        Self {
            provider_id: provider_id.into(),
            kind,
            status,
            message: message.into(),
            retryable,
        }
    }

    pub fn from_http_error(provider_id: impl Into<String>, err: &crate::Error) -> Self {
        let kind = match err.0 {
            400 => ProviderErrorKind::InvalidRequest,
            401 => ProviderErrorKind::Unauthorized,
            403 => ProviderErrorKind::Forbidden,
            404 => ProviderErrorKind::NotFound,
            429 => ProviderErrorKind::RateLimited,
            504 => ProviderErrorKind::Timeout,
            502 | 503 => ProviderErrorKind::Upstream,
            _ if err.0 >= 500 => ProviderErrorKind::Internal,
            _ => ProviderErrorKind::InvalidRequest,
        };
        Self::new(provider_id, kind, err.0, err.1.clone())
    }

    pub fn unsupported(provider_id: impl Into<String>, feature: &str) -> Self {
        Self::new(
            provider_id,
            ProviderErrorKind::Unsupported,
            400,
            format!("当前站点不支持{feature}"),
        )
    }

    pub fn into_app_error(self) -> crate::Error {
        crate::error(self.status, self.message)
    }
}

impl From<ProviderError> for crate::Error {
    fn from(err: ProviderError) -> Self {
        err.into_app_error()
    }
}

// ---------- Search Models ----------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchCursor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery {
    /// Catalog section (`"home"`, `"popular"`, `"watched"`, `"favorites"`, `"tag"`).
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub sort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_rating: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_pages: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_pages: Option<usize>,
    #[serde(default)]
    pub cursor: SearchCursor,
    /// Original raw HTTP query parameters preserved for 100% provider-specific fidelity.
    #[serde(default)]
    pub raw: HashMap<String, String>,
}

impl SearchQuery {
    pub(crate) fn for_discovery(mut raw: HashMap<String, String>) -> Self {
        raw.insert("includePopularity".into(), "1".into());
        Self::from_raw(raw)
    }

    pub fn from_raw(raw: HashMap<String, String>) -> Self {
        let get = |k: &str| raw.get(k).cloned().unwrap_or_default();
        let split_csv = |s: &str| -> Vec<String> {
            s.split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        };
        let mut categories = split_csv(&get("cats"));
        if categories.is_empty() {
            categories = split_csv(&get("types"));
        }
        let mut languages = split_csv(&get("countries"));
        let lang = get("lang");
        if !lang.is_empty() && !languages.contains(&lang) {
            languages.push(lang);
        }
        let next = raw.get("next").filter(|s| !s.is_empty()).cloned();
        let prev = raw.get("prev").filter(|s| !s.is_empty()).cloned();
        let page = next
            .as_deref()
            .or(prev.as_deref())
            .and_then(|s| s.parse::<usize>().ok());
        Self {
            kind: {
                let t = get("type");
                if t.is_empty() { "home".into() } else { t }
            },
            text: get("search"),
            tag: get("tag"),
            categories,
            languages,
            sort: get("sort"),
            min_rating: get("minRating").parse().ok(),
            min_pages: get("minPages").parse().ok(),
            max_pages: get("maxPages").parse().ok(),
            cursor: SearchCursor { next, prev, page },
            raw,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub provider_id: String,
    pub galleries: Vec<GallerySummary>,
    pub cursor: SearchCursor,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// Provider-specific extras (e.g. `favCats`, `weekFilters`, `promoteSections`, `selectedPromoteId`).
    #[serde(default, flatten)]
    pub extra: Map<String, Value>,
}

impl SearchResult {
    /// Converts a provider's legacy JSON list payload into a standardized `SearchResult`
    /// while preserving all provider-specific fields and assigning 0-based `native_rank`.
    pub fn from_legacy_value(provider_id: &str, mut value: Value) -> Self {
        let mut obj = value.as_object_mut().cloned().unwrap_or_default();
        let raw_galleries = obj
            .remove("galleries")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let galleries = raw_galleries
            .into_iter()
            .enumerate()
            .map(|(rank, item)| GallerySummary::from_legacy_value(provider_id, rank, item))
            .collect();
        let next = obj
            .remove("next")
            .and_then(|v| v.as_str().map(ToOwned::to_owned));
        let prev = obj
            .remove("prev")
            .and_then(|v| v.as_str().map(ToOwned::to_owned));
        let total = obj.remove("total").and_then(|v| v.as_u64());
        let notice = obj
            .remove("notice")
            .and_then(|v| v.as_str().map(ToOwned::to_owned));
        Self {
            provider_id: provider_id.to_owned(),
            galleries,
            cursor: SearchCursor {
                next,
                prev,
                page: None,
            },
            total,
            notice,
            extra: obj,
        }
    }

    /// Serializes back to the exact frontend wire JSON format expected by `/api/list`.
    pub fn to_wire_value(&self) -> Value {
        let mut map = self.extra.clone();
        map.insert(
            "galleries".into(),
            Value::Array(self.galleries.iter().map(GallerySummary::to_wire_value).collect()),
        );
        map.insert(
            "next".into(),
            self.cursor
                .next
                .as_deref()
                .map(|s| json!(s))
                .unwrap_or(Value::Null),
        );
        map.insert(
            "prev".into(),
            self.cursor
                .prev
                .as_deref()
                .map(|s| json!(s))
                .unwrap_or(Value::Null),
        );
        if let Some(total) = self.total {
            map.insert("total".into(), json!(total));
        }
        if let Some(notice) = &self.notice {
            map.insert("notice".into(), json!(notice));
        } else if !map.contains_key("notice") {
            map.insert("notice".into(), Value::Null);
        }
        map.insert("provider".into(), json!(self.provider_id));
        Value::Object(map)
    }
}

// ---------- Gallery, Chapter, Page, Tag, Category, Favorite ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub css_class: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    pub namespace: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    #[serde(default)]
    pub weak: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagGroup {
    pub namespace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    pub tags: Vec<Tag>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u64>,
    #[serde(default)]
    pub sort: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GallerySummary {
    pub provider_id: String,
    pub gid: String,
    pub token: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_jpn: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uploader: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorites: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub posted: Option<String>,
    /// 0-based position in the provider's original search response (preserved for WRRF ranking).
    pub native_rank: usize,
    /// Preserved raw/extra provider fields.
    #[serde(default, flatten)]
    pub extra: Map<String, Value>,
}

impl GallerySummary {
    pub fn from_legacy_value(provider_id: &str, native_rank: usize, mut value: Value) -> Self {
        let mut obj = value.as_object_mut().cloned().unwrap_or_default();
        let take_str = |map: &mut Map<String, Value>, key: &str| -> Option<String> {
            map.remove(key).and_then(|v| match v {
                Value::String(s) => Some(s),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
        };
        let gid = take_str(&mut obj, "gid").unwrap_or_default();
        let token = take_str(&mut obj, "token").unwrap_or_else(|| gid.clone());
        let title = take_str(&mut obj, "title").unwrap_or_default();
        let title_jpn = take_str(&mut obj, "titleJpn");
        let thumb = take_str(&mut obj, "thumb");
        let category = take_str(&mut obj, "category");
        let language = take_str(&mut obj, "language");
        let uploader = take_str(&mut obj, "uploader");
        let parse_u64 = |v: Value| -> Option<u64> {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().replace(',', "").parse::<u64>().ok()))
        };
        let pages = obj.remove("pages").and_then(parse_u64);
        let rating = obj.remove("rating").and_then(|v| v.as_f64());
        let favorites = obj.remove("favorites").and_then(parse_u64);
        let posted = take_str(&mut obj, "posted");
        Self {
            provider_id: provider_id.to_owned(),
            gid,
            token,
            title,
            title_jpn,
            thumb,
            category,
            language,
            uploader,
            pages,
            rating,
            favorites,
            posted,
            native_rank,
            extra: obj,
        }
    }

    pub fn to_wire_value(&self) -> Value {
        let mut map = self.extra.clone();
        map.insert("gid".into(), json!(self.gid));
        map.insert("token".into(), json!(self.token));
        map.insert("title".into(), json!(self.title));
        if let Some(v) = &self.title_jpn {
            map.insert("titleJpn".into(), json!(v));
        }
        map.insert(
            "thumb".into(),
            self.thumb.as_deref().map(|s| json!(s)).unwrap_or(Value::Null),
        );
        if let Some(v) = &self.category {
            map.insert("category".into(), json!(v));
        }
        if let Some(v) = &self.language {
            map.insert("language".into(), json!(v));
        }
        if let Some(v) = &self.uploader {
            map.insert("uploader".into(), json!(v));
        }
        if let Some(v) = self.pages {
            map.insert("pages".into(), json!(v));
        }
        if let Some(v) = self.rating {
            map.insert("rating".into(), json!(v));
        }
        if let Some(v) = self.favorites {
            map.insert("favorites".into(), json!(v));
        }
        if let Some(v) = &self.posted {
            map.insert("posted".into(), json!(v));
        }
        map.insert("site".into(), json!(self.provider_id));
        Value::Object(map)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gallery {
    pub provider_id: String,
    pub gid: String,
    pub token: String,
    /// Complete wire payload preserving all provider-specific fields (`thumbs`, `info`, `chapters`, etc.).
    pub data: Value,
}

impl Gallery {
    pub fn from_legacy_value(provider_id: &str, gid: &str, token: &str, mut data: Value) -> Self {
        if let Some(obj) = data.as_object_mut() {
            obj.entry("site".to_owned()).or_insert_with(|| json!(provider_id));
        }
        Self {
            provider_id: provider_id.to_owned(),
            gid: gid.to_owned(),
            token: token.to_owned(),
            data,
        }
    }

    pub fn title(&self) -> &str {
        self.data["title"].as_str().unwrap_or_default()
    }

    pub fn pages(&self) -> u64 {
        self.data["pages"].as_u64().unwrap_or(0)
    }

    pub fn active_chapter(&self) -> &str {
        self.data["activeChapter"].as_str().unwrap_or_default()
    }

    pub fn chapters(&self) -> Vec<Chapter> {
        self.data["chapters"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(idx, ch)| {
                let id = ch["id"]
                    .as_str()
                    .map(ToOwned::to_owned)
                    .or_else(|| ch["id"].as_u64().map(|n| n.to_string()))?;
                let name = ch["name"].as_str().unwrap_or_default().to_owned();
                Some(Chapter {
                    id,
                    name,
                    pages: ch["pages"].as_u64(),
                    sort: idx,
                })
            })
            .collect()
    }

    pub fn into_wire_value(self) -> Value {
        self.data
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub provider_id: String,
    pub src: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub referer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reload_token: Option<String>,
    #[serde(default)]
    pub descramble_segments: u32,
    /// Full wire payload preserving provider-specific keys (`original`, `info`, `jm`, etc.).
    pub data: Value,
}

impl Page {
    pub fn from_legacy_value(provider_id: &str, descramble_segments: u32, data: Value) -> Self {
        let src = data["src"].as_str().unwrap_or_default().to_owned();
        let raw_url = data["rawUrl"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let referer = data["referer"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let reload_token = data["nl"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        Self {
            provider_id: provider_id.to_owned(),
            src,
            raw_url,
            referer,
            reload_token,
            descramble_segments,
            data,
        }
    }

    /// URL used by the downloader (prefers `raw_url` when the reader `src` is a local proxy path).
    pub fn download_url(&self) -> &str {
        self.raw_url.as_deref().unwrap_or(&self.src)
    }

    pub fn into_wire_value(self) -> Value {
        self.data
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Favorite {
    pub provider_id: String,
    pub gid: String,
    pub token: String,
    pub favorited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

// ---------- Link Parser & Image Fetch Spec ----------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedLink {
    pub provider_id: String,
    pub gid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default)]
    pub is_chapter: bool,
}

impl ParsedLink {
    /// Canonical paste key compatible with frontend `#/paste/...` hashes.
    pub fn paste_key(&self) -> String {
        if self.is_chapter {
            format!("{}-{}-photo", self.provider_id, self.gid)
        } else if let Some(token) = &self.token
            && !token.is_empty()
            && token != &self.gid
        {
            format!("{}-{}-{}", self.provider_id, self.gid, token)
        } else {
            format!("{}-{}", self.provider_id, self.gid)
        }
    }
}

/// Headers and referer instructions provided by a Provider when proxying/downloading images.
#[derive(Clone, Debug, Default)]
pub struct ImageFetchSpec {
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub extra_headers: Vec<(String, String)>,
}
