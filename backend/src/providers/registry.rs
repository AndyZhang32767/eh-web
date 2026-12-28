//! Centralized Provider Manager (`ProviderManager`).
//!
//! Responsibilities:
//! - Static provider registration, lookup, discovery, and enable/disable state
//! - Lifecycle hooks (`init_all`, `on_config_update`, `shutdown_all`, background tasks)
//! - Permission filtering & default site resolution
//! - Capability & metadata descriptors for frontend consumption (`GET /api/providers`)
//! - Concurrent health checks (`GET /api/providers/health`)
//! - Unified request dispatch, link parsing, image host matching, and error standardization

use crate::models::{
    Gallery, GallerySummary, HealthStatus, ImageFetchSpec, Page, ParsedLink, ProviderCapabilities,
    ProviderError, ProviderErrorKind, ProviderHealth, ProviderMetadata, SearchQuery, SearchResult,
};
use crate::providers::traits::{Provider, ProviderContext};
use crate::{App, Query, Result, error};
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use url::Url;

pub struct ProviderManager {
    order: Vec<&'static str>,
    providers: HashMap<&'static str, Arc<dyn Provider>>,
}

impl Default for ProviderManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderManager {
    pub fn new() -> Self {
        Self {
            order: Vec::new(),
            providers: HashMap::new(),
        }
    }

    pub fn register<P: Provider + 'static>(&mut self, provider: P) {
        let id = provider.id();
        if !self.providers.contains_key(id) {
            self.order.push(id);
        }
        self.providers.insert(id, Arc::new(provider));
    }

    pub fn ids(&self) -> &[&'static str] {
        &self.order
    }

    pub fn contains(&self, id: &str) -> bool {
        self.providers.contains_key(id)
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.providers.get(id).cloned()
    }

    pub fn all(&self) -> Vec<Arc<dyn Provider>> {
        self.order
            .iter()
            .filter_map(|id| self.providers.get(id).cloned())
            .collect()
    }

    // --- Enable / Disable & Weights ---

    pub fn is_enabled(&self, cfg: &Value, id: &str) -> bool {
        if !self.contains(id) {
            return false;
        }
        cfg["providers"]["enabled"][id]
            .as_bool()
            .unwrap_or_else(|| {
                self.providers
                    .get(id)
                    .map(|p| p.default_config().enabled)
                    .unwrap_or(true)
            })
    }

    pub fn enabled_ids(&self, cfg: &Value) -> Vec<&'static str> {
        let list: Vec<&'static str> = self
            .order
            .iter()
            .copied()
            .filter(|id| self.is_enabled(cfg, id))
            .collect();
        if list.is_empty() {
            self.order.clone()
        } else {
            list
        }
    }

    pub fn search_weight(&self, cfg: &Value, id: &str) -> f64 {
        cfg["providers"]["weights"][id]
            .as_f64()
            .filter(|w| w.is_finite() && *w >= 0.0 && *w <= 10.0)
            .unwrap_or_else(|| {
                self.providers
                    .get(id)
                    .map(|p| p.default_config().search_weight)
                    .unwrap_or(1.0)
            })
    }

    pub fn set_enabled(&self, app: &App, id: &str, enabled: bool) -> Result<Value> {
        let canonical = self
            .order
            .iter()
            .copied()
            .find(|&p| p == id)
            .ok_or_else(|| error(404, "未找到该站点 Provider"))?;
        app.update(|cfg| {
            if !enabled {
                let remaining = self
                    .order
                    .iter()
                    .filter(|&&p| p != canonical && self.is_enabled(cfg, p))
                    .count();
                if remaining == 0 {
                    return Err(error(400, "至少需要保留一个启用的站点"));
                }
            }
            if !cfg["providers"].is_object() {
                cfg["providers"] = json!({});
            }
            if !cfg["providers"]["enabled"].is_object() {
                cfg["providers"]["enabled"] = json!({});
            }
            cfg["providers"]["enabled"][canonical] = json!(enabled);
            Ok(())
        })?;
        Ok(json!({ "ok": true, "id": canonical, "enabled": enabled }))
    }

    pub fn set_weights(&self, app: &App, weights: &Value) -> Result<Value> {
        let map = weights
            .as_object()
            .ok_or_else(|| error(400, "权重配置格式无效"))?;
        let mut validated = Vec::new();
        for (id, val) in map {
            let Some(&canonical) = self.order.iter().find(|&&p| p == id.as_str()) else {
                return Err(error(400, format!("未知的站点 Provider: {id}")));
            };
            let w = val
                .as_f64()
                .filter(|w| w.is_finite() && *w >= 0.0 && *w <= 10.0)
                .ok_or_else(|| error(400, "搜索权重需在 0.0 至 10.0 之间"))?;
            validated.push((canonical, w));
        }
        app.update(|cfg| {
            if !cfg["providers"].is_object() {
                cfg["providers"] = json!({});
            }
            if !cfg["providers"]["weights"].is_object() {
                cfg["providers"]["weights"] = json!({});
            }
            for (id, w) in &validated {
                cfg["providers"]["weights"][*id] = json!(w);
            }
            Ok(())
        })?;
        let cfg = app.config();
        let out: HashMap<&str, f64> = self
            .order
            .iter()
            .map(|&id| (id, self.search_weight(&cfg, id)))
            .collect();
        Ok(json!({ "ok": true, "weights": out }))
    }

    /// Resolves a site string to a registered `&'static str` ID if known.
    pub fn resolve_id(&self, raw: &str) -> Option<&'static str> {
        self.order.iter().copied().find(|&id| id == raw)
    }

    /// Resolves allowed sites intersected with enabled providers.
    pub fn allowed_enabled_sites(&self, cfg: &Value, user_allowed: &[&'static str]) -> Vec<&'static str> {
        let enabled = self.enabled_ids(cfg);
        let filtered: Vec<&'static str> = user_allowed
            .iter()
            .copied()
            .filter(|id| enabled.contains(id))
            .collect();
        if filtered.is_empty() {
            enabled
        } else {
            filtered
        }
    }

    pub fn require_enabled(&self, cfg: &Value, id: &str) -> Result<Arc<dyn Provider>> {
        let provider = self
            .get(id)
            .ok_or_else(|| error(404, format!("未知的站点 Provider: {id}")))?;
        if !self.is_enabled(cfg, id) {
            return Err(ProviderError::new(
                id,
                ProviderErrorKind::Disabled,
                403,
                "该站点当前已停用",
            )
            .into());
        }
        Ok(provider)
    }

    // --- Metadata & Capabilities ---

    pub fn metadata(&self, id: &str) -> Option<ProviderMetadata> {
        self.providers.get(id).map(|p| p.metadata())
    }

    pub fn capabilities(&self, id: &str) -> Option<ProviderCapabilities> {
        self.providers.get(id).map(|p| p.capabilities())
    }

    pub fn search_bucket(&self, id: &str) -> String {
        self.providers
            .get(id)
            .map(|p| p.metadata().search_bucket)
            .unwrap_or_else(|| "eh".to_owned())
    }

    pub fn search_buckets(&self) -> Vec<String> {
        let mut buckets = Vec::new();
        for p in self.all() {
            let b = p.metadata().search_bucket;
            if !buckets.contains(&b) {
                buckets.push(b);
            }
        }
        buckets
    }

    pub fn token_bound_to_gid(&self, id: &str) -> bool {
        self.providers
            .get(id)
            .map(|p| p.token_bound_to_gid())
            .unwrap_or(false)
    }

    pub fn valid_gallery(&self, id: &str, gid: &str, token: &str) -> bool {
        self.providers
            .get(id)
            .is_some_and(|p| p.valid_gallery(gid, token))
    }

    /// Returns the provider manifest consumed by the frontend (`GET /api/providers`).
    pub fn describe(&self, cfg: &Value, allowed: &[&'static str], include_disabled: bool) -> Value {
        let mut items = Vec::new();
        for p in self.all() {
            let id = p.id();
            let enabled = self.is_enabled(cfg, id);
            if !include_disabled && (!enabled || !allowed.contains(&id)) {
                continue;
            }
            let meta = p.metadata();
            let caps = p.capabilities();
            items.push(json!({
                "id": id,
                "enabled": enabled,
                "allowed": allowed.contains(&id),
                "searchWeight": self.search_weight(cfg, id),
                "metadata": meta,
                "capabilities": caps,
            }));
        }
        json!({ "providers": items })
    }

    // --- Lifecycle ---

    pub async fn init_all(&self, app: &App) {
        let ctx = ProviderContext::new(app.clone());
        for p in self.all() {
            if let Err(e) = p.init(&ctx).await {
                app.record_warning(format!("Provider {} init: {}", p.id(), e));
            }
        }
    }

    pub async fn notify_config_update(&self, app: &App, config: &Value) {
        let ctx = ProviderContext::new(app.clone());
        for p in self.all() {
            if let Err(e) = p.on_config_update(&ctx, config).await {
                app.record_warning(format!("Provider {} config update: {}", p.id(), e));
            }
        }
    }

    pub fn spawn_background_tasks(&self, app: &App) -> Vec<tokio::task::JoinHandle<()>> {
        let ctx = ProviderContext::new(app.clone());
        let mut handles = Vec::new();
        for p in self.all() {
            handles.extend(p.spawn_background_tasks(&ctx));
        }
        handles
    }

    pub async fn shutdown_all(&self, app: &App) {
        let ctx = ProviderContext::new(app.clone());
        for p in self.all() {
            let _ = p.shutdown(&ctx).await;
        }
    }

    // --- Health Checks ---

    pub async fn health(&self, app: &App, id: &str) -> ProviderHealth {
        let cfg = app.config();
        let Some(p) = self.get(id) else {
            return ProviderHealth {
                provider_id: id.to_owned(),
                status: HealthStatus::Offline,
                ok: false,
                authenticated: None,
                latency_ms: None,
                message: "未知的站点 Provider".into(),
                error: Some(ProviderError::new(
                    id,
                    ProviderErrorKind::NotFound,
                    404,
                    "未知的站点 Provider",
                )),
                details: Default::default(),
            };
        };
        if !self.is_enabled(&cfg, id) {
            return ProviderHealth {
                provider_id: id.to_owned(),
                status: HealthStatus::Disabled,
                ok: false,
                authenticated: None,
                latency_ms: None,
                message: "已停用".into(),
                error: None,
                details: Default::default(),
            };
        }
        let ctx = ProviderContext::new(app.clone());
        p.health(&ctx).await
    }

    pub async fn health_all(&self, app: &App) -> Vec<ProviderHealth> {
        let futs = self.order.iter().map(|&id| self.health(app, id));
        join_all(futs).await
    }

    // --- Link Parsing ---

    pub fn parse_link(&self, input: &str) -> Option<ParsedLink> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        for p in self.all() {
            if let Some(parsed) = p.parse_link(trimmed) {
                return Some(parsed);
            }
        }
        None
    }

    // --- Image Host Matching & Request Headers ---

    pub fn is_allowed_image_host(&self, app: &App, host: &str) -> bool {
        let ctx = ProviderContext::new(app.clone());
        self.all().iter().any(|p| p.matches_image_host(&ctx, host))
    }

    pub fn image_fetch_spec(&self, app: &App, url: &Url) -> ImageFetchSpec {
        let Some(host) = url.host_str() else {
            return ImageFetchSpec::default();
        };
        let ctx = ProviderContext::new(app.clone());
        for p in self.all() {
            if p.matches_image_host(&ctx, host) {
                return p.image_fetch_spec(&ctx, url);
            }
        }
        ImageFetchSpec::default()
    }

    // --- Unified Dispatched Operations ---

    pub async fn search(&self, app: &App, site: &str, query: &SearchQuery) -> Result<SearchResult> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.search(&ctx, query).await
    }

    pub async fn preview(
        &self,
        app: &App,
        site: &str,
        gid: &str,
        query: &Query,
    ) -> Result<GallerySummary> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.preview(&ctx, gid, query).await
    }

    pub async fn gallery(
        &self,
        app: &App,
        site: &str,
        gid: &str,
        token: &str,
        page: u64,
    ) -> Result<Gallery> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.gallery(&ctx, gid, token, page).await
    }

    pub async fn page(
        &self,
        app: &App,
        site: &str,
        gid: &str,
        token: &str,
        page: &str,
        query: &Query,
    ) -> Result<Page> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.page(&ctx, gid, token, page, query).await
    }

    pub async fn chapter_page_count(
        &self,
        app: &App,
        site: &str,
        chapter_id: &str,
    ) -> Result<u64> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.chapter_page_count(&ctx, chapter_id).await
    }

    pub async fn comments(
        &self,
        app: &App,
        site: &str,
        gid: &str,
        token: &str,
        page: u64,
    ) -> Result<Value> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.comments(&ctx, gid, token, page).await
    }

    pub async fn favorite(
        &self,
        app: &App,
        site: &str,
        gid: &str,
        token: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.favorite(&ctx, gid, token, body).await
    }

    pub async fn rate(
        &self,
        app: &App,
        site: &str,
        gid: &str,
        token: &str,
        body: &Value,
    ) -> Result<Value> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.rate(&ctx, gid, token, body).await
    }

    pub async fn random(&self, app: &App, site: &str) -> Result<Value> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.random(&ctx).await
    }

    pub async fn my_tags(
        &self,
        app: &App,
        site: &str,
        set: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        p.my_tags(&ctx, set, body).await
    }

    pub async fn cloud_history(&self, app: &App, site: &str) -> Vec<Value> {
        let cfg = app.config();
        let Ok(p) = self.require_enabled(&cfg, site) else {
            return Vec::new();
        };
        let ctx = ProviderContext::new(app.clone());
        p.cloud_history(&ctx).await
    }
}
