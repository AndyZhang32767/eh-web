//! Centralized thread-safe Provider Manager (`ProviderManager`).
//!
//! Supports both statically registered built-in providers (EH / EX) and dynamically
//! loaded runtime plugin providers (NH / JM / Hitomi / third-party DLL plugins).

use crate::models::{
    Gallery, GallerySummary, HealthStatus, ImageFetchSpec, Page, ParsedLink, ProviderCapabilities,
    ProviderError, ProviderErrorKind, ProviderHealth, ProviderMetadata, SearchQuery, SearchResult,
};
use crate::providers::traits::{Provider, ProviderContext};
use crate::{App, Query, Result, error};
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use url::Url;

struct RegistryInner {
    order: Vec<String>,
    providers: HashMap<String, Arc<dyn Provider>>,
    version: u64,
}

#[derive(Default)]
struct ImageHostCache {
    key: (u64, u64), // (registry_version, config_version)
    allowed: HashMap<String, Option<String>>,
    specs: HashMap<String, ImageFetchSpec>,
}

pub struct ProviderManager {
    inner: RwLock<RegistryInner>,
    image_cache: RwLock<ImageHostCache>,
}

impl Default for ProviderManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderManager {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(RegistryInner {
                order: Vec::new(),
                providers: HashMap::new(),
                version: 1,
            }),
            image_cache: RwLock::new(ImageHostCache::default()),
        }
    }

    pub fn register<P: Provider + 'static>(&self, provider: P) {
        self.register_arc(Arc::new(provider));
    }

    pub fn register_arc(&self, provider: Arc<dyn Provider>) {
        let id = provider.id().to_owned();
        let mut guard = self.inner.write().unwrap();
        if !guard.providers.contains_key(&id) {
            guard.order.push(id.clone());
        }
        guard.providers.insert(id, provider);
        guard.version = guard.version.wrapping_add(1);
    }

    /// Unregisters a dynamically loaded plugin provider (built-in providers are protected).
    pub fn unregister(&self, id: &str) -> Option<Arc<dyn Provider>> {
        let mut guard = self.inner.write().unwrap();
        if guard.providers.get(id).is_some_and(|p| p.is_builtin()) {
            return None;
        }
        guard.order.retain(|k| k != id);
        guard.version = guard.version.wrapping_add(1);
        guard.providers.remove(id)
    }

    pub fn ids(&self) -> Vec<String> {
        self.inner.read().unwrap().order.clone()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.inner.read().unwrap().providers.contains_key(id)
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.inner.read().unwrap().providers.get(id).cloned()
    }

    pub fn all(&self) -> Vec<Arc<dyn Provider>> {
        let guard = self.inner.read().unwrap();
        guard
            .order
            .iter()
            .filter_map(|id| guard.providers.get(id).cloned())
            .collect()
    }

    // --- Enable / Disable & Weights ---

    pub fn is_enabled(&self, cfg: &Value, id: &str) -> bool {
        let Some(p) = self.get(id) else {
            return false;
        };
        cfg["providers"]["enabled"][id]
            .as_bool()
            .unwrap_or_else(|| p.default_config().enabled)
    }

    pub fn ordered_ids(&self, cfg: &Value) -> Vec<String> {
        let all_ids = self.ids();
        let mut out = Vec::with_capacity(all_ids.len());
        if let Some(arr) = cfg["providers"]["order"].as_array() {
            for item in arr {
                if let Some(raw) = item.as_str()
                    && all_ids.iter().any(|id| id == raw)
                    && !out.iter().any(|id| id == raw)
                {
                    out.push(raw.to_owned());
                }
            }
        }
        for id in all_ids {
            if !out.iter().any(|x| x == &id) {
                out.push(id);
            }
        }
        out
    }

    pub fn set_order(&self, app: &App, order: &Value) -> Result<Value> {
        let arr = order
            .as_array()
            .ok_or_else(|| error(400, "排序参数必须为站点 ID 数组"))?;
        let all_ids = self.ids();
        let mut clean = Vec::with_capacity(all_ids.len());
        for item in arr {
            let Some(raw) = item.as_str() else {
                return Err(error(400, "排序数组包含无效站点 ID"));
            };
            let Some(canonical) = self.resolve_id(raw) else {
                continue;
            };
            if !clean.iter().any(|x| x == &canonical) {
                clean.push(canonical);
            }
        }
        for id in all_ids {
            if !clean.iter().any(|x| x == &id) {
                clean.push(id);
            }
        }
        app.update(|cfg| {
            if !cfg["providers"].is_object() {
                cfg["providers"] = json!({});
            }
            cfg["providers"]["order"] = json!(clean);
            Ok(())
        })?;
        Ok(json!({ "ok": true, "order": clean }))
    }

    pub fn enabled_ids(&self, cfg: &Value) -> Vec<String> {
        let all_ids = self.ordered_ids(cfg);
        let list: Vec<String> = all_ids
            .iter()
            .filter(|id| self.is_enabled(cfg, id))
            .cloned()
            .collect();
        if list.is_empty() { all_ids } else { list }
    }

    pub fn search_weight(&self, cfg: &Value, id: &str) -> f64 {
        cfg["providers"]["weights"][id]
            .as_f64()
            .filter(|w| w.is_finite() && *w >= 0.0 && *w <= 10.0)
            .unwrap_or_else(|| {
                self.get(id)
                    .map(|p| p.default_config().search_weight)
                    .unwrap_or(1.0)
            })
    }

    pub fn set_enabled(&self, app: &App, id: &str, enabled: bool) -> Result<Value> {
        let canonical = self
            .resolve_id(id)
            .ok_or_else(|| error(404, "未找到该站点 Provider"))?;
        let all_ids = self.ids();
        app.update(|cfg| {
            if !enabled {
                let remaining = all_ids
                    .iter()
                    .filter(|p| p.as_str() != canonical.as_str() && self.is_enabled(cfg, p))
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
            cfg["providers"]["enabled"][&canonical] = json!(enabled);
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
            let Some(canonical) = self.resolve_id(id) else {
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
                cfg["providers"]["weights"][id] = json!(w);
            }
            Ok(())
        })?;
        let cfg = app.config();
        let out: HashMap<String, f64> = self
            .ids()
            .into_iter()
            .map(|id| {
                let w = self.search_weight(&cfg, &id);
                (id, w)
            })
            .collect();
        Ok(json!({ "ok": true, "weights": out }))
    }

    pub fn resolve_id(&self, raw: &str) -> Option<String> {
        let guard = self.inner.read().unwrap();
        guard.order.iter().find(|id| id.as_str() == raw).cloned()
    }

    pub fn allowed_enabled_sites(&self, cfg: &Value, user_allowed: &[String]) -> Vec<String> {
        self.enabled_ids(cfg).into_iter()
            .filter(|id| user_allowed.contains(id))
            .collect()
    }

    pub fn require_enabled(&self, cfg: &Value, id: &str) -> Result<Arc<dyn Provider>> {
        let provider = self
            .get(id)
            .ok_or_else(|| error(404, format!("未安装或未知的站点 Provider: {id}")))?;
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
        self.get(id).map(|p| p.metadata())
    }

    pub fn capabilities(&self, id: &str) -> Option<ProviderCapabilities> {
        self.get(id).map(|p| p.capabilities())
    }

    pub fn search_bucket(&self, id: &str) -> String {
        self.get(id)
            .map(|p| p.metadata().search_bucket)
            .unwrap_or_else(|| id.to_owned())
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
        self.get(id)
            .map(|p| p.token_bound_to_gid())
            .unwrap_or(false)
    }

    pub fn valid_gallery(&self, id: &str, gid: &str, token: &str) -> bool {
        self.get(id)
            .is_some_and(|p| p.valid_gallery(gid, token))
    }

    /// Returns the provider manifest consumed by the frontend (`GET /api/providers`).
    pub fn describe(&self, cfg: &Value, allowed: &[String], include_disabled: bool) -> Value {
        let order = self.ordered_ids(cfg);
        let mut items = Vec::new();
        for id in &order {
            let Some(p) = self.get(id) else {
                continue;
            };
            let enabled = self.is_enabled(cfg, id);
            let is_allowed = allowed.iter().any(|s| s == id);
            if !include_disabled && (!enabled || !is_allowed) {
                continue;
            }
            let meta = p.metadata();
            let caps = p.capabilities();
            items.push(json!({
                "id": id,
                "builtin": p.is_builtin(),
                "enabled": enabled,
                "allowed": is_allowed,
                "searchWeight": self.search_weight(cfg, id),
                "metadata": meta,
                "capabilities": caps,
            }));
        }
        json!({ "providers": items, "order": order })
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
        // Generic periodic tick worker for dynamically loaded plugins (e.g. JM keep-alive).
        let app_tick = app.clone();
        handles.push(tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                let ctx = ProviderContext::new(app_tick.clone());
                let cfg = app_tick.config();
                for p in app_tick.providers.all() {
                    if !p.is_builtin() && app_tick.providers.is_enabled(&cfg, p.id()) {
                        p.tick(&ctx).await;
                    }
                }
            }
        }));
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
                message: "未安装或未知的站点 Provider".into(),
                error: Some(ProviderError::new(
                    id,
                    ProviderErrorKind::NotFound,
                    404,
                    "未安装或未知的站点 Provider",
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
        let ids = self.ids();
        let futs = ids.iter().map(|id| self.health(app, id));
        join_all(futs).await
    }

    // --- Link Parsing ---

    pub fn parse_link(&self, input: &str) -> Option<ParsedLink> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        for p in self.all() {
            if p.capabilities().link_parser.supported
                && let Some(parsed) = p.parse_link(trimmed)
                && parsed.provider_id == p.metadata().id
            {
                return Some(parsed);
            }
        }
        None
    }

    // --- Image Host Matching, Request Headers & Descramble ---

    fn cache_key(&self) -> (u64, u64) {
        (self.inner.read().unwrap().version, crate::config_version())
    }

    fn resolve_image_provider_id(&self, app: &App, host: &str) -> Option<String> {
        let key = self.cache_key();
        let host_low = host.to_ascii_lowercase();
        {
            let cache = self.image_cache.read().unwrap();
            if cache.key == key
                && let Some(hit) = cache.allowed.get(&host_low)
            {
                return hit.clone();
            }
        }
        let ctx = ProviderContext::new(app.clone());
        let matched = self
            .all()
            .into_iter()
            .find(|p| p.matches_image_host(&ctx, &host_low))
            .map(|p| p.id().to_owned());
        let mut cache = self.image_cache.write().unwrap();
        if cache.key != key {
            cache.key = key;
            cache.allowed.clear();
            cache.specs.clear();
        }
        // Only cache positive matches: dynamic plugins (e.g. JM) may discover a new CDN
        // imgHost at runtime on another worker thread, so never permanently cache `None`.
        if matched.is_some() && cache.allowed.len() < 512 {
            cache.allowed.insert(host_low, matched.clone());
        }
        matched
    }

    pub fn is_allowed_image_host(&self, app: &App, host: &str) -> bool {
        self.resolve_image_provider_id(app, host).is_some()
    }

    pub fn image_fetch_spec(&self, app: &App, url: &Url) -> ImageFetchSpec {
        let Some(host) = url.host_str() else {
            return ImageFetchSpec::default();
        };
        let key = self.cache_key();
        let host_low = host.to_ascii_lowercase();
        {
            let cache = self.image_cache.read().unwrap();
            if cache.key == key
                && let Some(spec) = cache.specs.get(&host_low)
            {
                return spec.clone();
            }
        }
        let spec = if let Some(pid) = self.resolve_image_provider_id(app, &host_low)
            && let Some(p) = self.get(&pid)
        {
            let ctx = ProviderContext::new(app.clone());
            p.image_fetch_spec(&ctx, url)
        } else {
            ImageFetchSpec::default()
        };
        let mut cache = self.image_cache.write().unwrap();
        if cache.key != key {
            cache.key = key;
            cache.allowed.clear();
            cache.specs.clear();
        }
        if cache.specs.len() < 512 {
            cache.specs.insert(host_low, spec.clone());
        }
        spec
    }

    pub fn descramble_segments(&self, app: &App, query: &Query) -> u32 {
        // Cover thumbnails are never descrambled; avoid synchronous plugin round-trips.
        if query.get("cache_kind").map(String::as_str) == Some("cover") {
            return 0;
        }
        let ctx = ProviderContext::new(app.clone());
        if let Some(site) = query.get("site")
            && let Some(p) = self.get(site)
        {
            return if p.capabilities().reader.descrambled_images {
                p.descramble_segments(&ctx, query)
            } else {
                0
            };
        }
        for p in self.all() {
            if !p.capabilities().reader.descrambled_images {
                continue;
            }
            let n = p.descramble_segments(&ctx, query);
            if n > 1 {
                return n;
            }
        }
        0
    }

    // --- Settings Summaries & Admin Actions ---

    pub async fn settings_summaries(&self, app: &App) -> HashMap<String, Value> {
        let ctx = ProviderContext::new(app.clone());
        let providers = self.all();
        let futs = providers.iter().map(|p| {
            let ctx_c = ctx.clone();
            let p_c = p.clone();
            async move {
                let id = p_c.id().to_owned();
                p_c.settings_summary(&ctx_c).await.map(|s| (id, s))
            }
        });
        join_all(futs).await.into_iter().flatten().collect()
    }

    pub async fn admin_action(
        &self,
        app: &App,
        site: &str,
        action: &str,
        query: &Query,
        body: &Value,
    ) -> Result<Value> {
        let Some(p) = self.get(site) else {
            return Err(error(404, format!("请先在插件管理中安装 {site} 插件")));
        };
        let ctx = ProviderContext::new(app.clone());
        p.admin_action(&ctx, action, query, body).await
    }

    // --- Unified Dispatched Operations ---

    pub async fn search(&self, app: &App, site: &str, query: &SearchQuery) -> Result<SearchResult> {
        let cfg = app.config();
        let p = self.require_enabled(&cfg, site)?;
        let ctx = ProviderContext::new(app.clone());
        let mut result = p.search(&ctx, query).await?;
        // Bind the registered capability, never a policy supplied by a result card.
        let policy = p.capabilities().community.popularity.map(|spec| json!({
            "field": spec.field, "minimum": spec.minimum,
            "relaxed": spec.relaxed, "preview": spec.preview,
        }));
        for card in &mut result.galleries {
            card.extra.remove("popularityPolicy");
            if let Some(ref policy) = policy {
                card.extra.insert("popularityPolicy".into(), policy.clone());
            }
        }
        Ok(result)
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
