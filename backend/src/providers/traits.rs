//! Core Provider SDK trait, async boxing alias, and execution context.
//!
//! Static Rust trait registration keeps single-EXE deployment zero-overhead with no
//! dynamic DLL/WASM loader complexity.

use crate::models::{
    Gallery, GallerySummary, ImageFetchSpec, Page, ParsedLink, ProviderCapabilities,
    ProviderConfig, ProviderError, ProviderHealth, ProviderMetadata, SearchQuery, SearchResult,
};
use crate::{App, Query, Result};
use serde_json::Value;
use std::{future::Future, pin::Pin};
use url::Url;

/// Object-safe boxed future used by all async Provider methods (no external `async-trait` needed).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Runtime execution context passed to every Provider method.
///
/// Gives Providers controlled access to the shared HTTP client / proxy configuration,
/// persistent config snapshots, and app state without exposing unrelated subsystems.
#[derive(Clone)]
pub struct ProviderContext {
    pub app: App,
}

impl ProviderContext {
    pub fn new(app: App) -> Self {
        Self { app }
    }
}

/// Unified Provider interface that every built-in or dynamically loaded source implements.
pub trait Provider: Send + Sync {
    // --- Metadata & Capabilities ---

    fn id(&self) -> &str;

    /// Returns true for built-in core providers (EH/EX), false for dynamic runtime plugins.
    fn is_builtin(&self) -> bool {
        true
    }

    fn metadata(&self) -> ProviderMetadata;

    fn capabilities(&self) -> ProviderCapabilities;

    fn default_config(&self) -> ProviderConfig {
        ProviderConfig::default()
    }

    // --- Lifecycle ---

    fn init<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn on_config_update<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _config: &'a Value,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn shutdown<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn spawn_background_tasks(&self, _ctx: &ProviderContext) -> Vec<tokio::task::JoinHandle<()>> {
        Vec::new()
    }

    // --- Health & Authentication ---

    fn health<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, ProviderHealth>;

    fn auth_status<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, Value> {
        Box::pin(async { serde_json::json!({ "supported": false, "loggedIn": false }) })
    }

    // --- Validation & Link Parser ---

    fn valid_gallery(&self, gid: &str, token: &str) -> bool;

    /// True when the gallery token is equal to `gid` or represents a chapter ID
    /// rather than an immutable gallery-level token (e.g. JMComic, Hitomi).
    fn token_bound_to_gid(&self) -> bool {
        false
    }

    /// Recognizes a single URL or standalone ID belonging to this provider.
    fn parse_link(&self, _input: &str) -> Option<ParsedLink> {
        None
    }

    // --- Network / Image Proxy Integration ---

    fn matches_image_host(&self, _ctx: &ProviderContext, _host: &str) -> bool {
        false
    }

    fn image_fetch_spec(&self, _ctx: &ProviderContext, _url: &Url) -> ImageFetchSpec {
        ImageFetchSpec::default()
    }

    // --- Catalog & Search ---

    fn search<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        query: &'a SearchQuery,
    ) -> BoxFuture<'a, Result<SearchResult>>;

    fn preview<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        query: &'a Query,
    ) -> BoxFuture<'a, Result<GallerySummary>>;

    fn random<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, Result<Value>> {
        let id = self.id().to_owned();
        Box::pin(async move { Err(ProviderError::unsupported(id, "随机画廊").into()) })
    }

    // --- Gallery & Reader ---

    fn gallery<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        page: u64,
    ) -> BoxFuture<'a, Result<Gallery>>;

    fn page<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        page: &'a str,
        query: &'a Query,
    ) -> BoxFuture<'a, Result<Page>>;

    fn chapter_page_count<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _chapter_id: &'a str,
    ) -> BoxFuture<'a, Result<u64>> {
        let id = self.id().to_owned();
        Box::pin(async move { Err(ProviderError::unsupported(id, "多章节页数查询").into()) })
    }

    // --- Favorites, Community, Subscription & Cloud History ---

    fn comments<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _gid: &'a str,
        _token: &'a str,
        _page: u64,
    ) -> BoxFuture<'a, Result<Value>> {
        let id = self.id().to_owned();
        Box::pin(async move { Err(ProviderError::unsupported(id, "评论").into()) })
    }

    fn favorite<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _gid: &'a str,
        _token: &'a str,
        _body: Option<&'a Value>,
    ) -> BoxFuture<'a, Result<Value>> {
        let id = self.id().to_owned();
        Box::pin(async move { Err(ProviderError::unsupported(id, "收藏").into()) })
    }

    fn rate<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _gid: &'a str,
        _token: &'a str,
        _body: &'a Value,
    ) -> BoxFuture<'a, Result<Value>> {
        let id = self.id().to_owned();
        Box::pin(async move { Err(ProviderError::unsupported(id, "评分").into()) })
    }

    fn my_tags<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _set: &'a str,
        _body: Option<&'a Value>,
    ) -> BoxFuture<'a, Result<Value>> {
        let id = self.id().to_owned();
        Box::pin(async move { Err(ProviderError::unsupported(id, "站点标签管理").into()) })
    }

    fn cloud_history<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, Vec<Value>> {
        Box::pin(async { Vec::new() })
    }

    // --- Plugin-Extensible Admin, Settings, Image Descramble & Background Tick ---

    /// Handles provider-specific admin operations (e.g. `/api/admin/{id}/{action}`).
    fn admin_action<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _action: &'a str,
        _query: &'a Query,
        _body: &'a Value,
    ) -> BoxFuture<'a, Result<Value>> {
        let id = self.id().to_owned();
        Box::pin(async move { Err(ProviderError::unsupported(id, "管理操作").into()) })
    }

    /// Returns a masked settings summary object injected into `GET /api/admin/settings` under `settings[id]`.
    fn settings_summary<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, Option<Value>> {
        Box::pin(async { None })
    }

    /// Computes image descramble segments for `/api/img` query parameters if applicable.
    fn descramble_segments(&self, _ctx: &ProviderContext, _query: &Query) -> u32 {
        0
    }

    /// Optional periodic background maintenance tick (e.g. node keep-alive / session refresh).
    fn tick<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}
