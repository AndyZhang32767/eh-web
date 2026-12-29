//! Dynamic `Provider` trait implementation backed by a readable JavaScript
//! code plugin (`plugin.js`, executed via the embedded `boa_engine` runtime).

use crate::models::{
    Gallery, GallerySummary, HealthStatus, ImageFetchSpec, Page, ParsedLink, ProviderCapabilities,
    ProviderConfig, ProviderHealth, ProviderMetadata, SearchQuery, SearchResult,
};
use crate::plugins::js_runtime::JsPluginRuntime;
use crate::providers::traits::{BoxFuture, Provider, ProviderContext};
use crate::{App, Query, Result, error, saved_language, string, tags, token_regex};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use url::Url;

pub struct DynamicPluginProvider {
    id: String,
    plugin_dir: PathBuf,
    runtime: Arc<JsPluginRuntime>,
    metadata: ProviderMetadata,
    capabilities: ProviderCapabilities,
    config: ProviderConfig,
    tag_translation_mode: String,
    token_bound_to_gid: bool,
}

impl DynamicPluginProvider {
    pub fn from_runtime(plugin_dir: PathBuf, runtime: Arc<JsPluginRuntime>) -> Result<Self> {
        let manifest = runtime.manifest();
        let id = manifest["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| error(500, "插件 manifest 缺少 id"))?
            .to_owned();
        let metadata: ProviderMetadata = serde_json::from_value(manifest["metadata"].clone())
            .map_err(|e| error(500, format!("解析插件 {id} metadata 失败：{e}")))?;
        let capabilities: ProviderCapabilities =
            serde_json::from_value(manifest["capabilities"].clone())
                .map_err(|e| error(500, format!("解析插件 {id} capabilities 失败：{e}")))?;
        // Pre-compile and validate declared `tagSearch` rules at plugin load time!
        if let Some(ref ts) = capabilities.search.tag_search {
            ts.validate_and_compile()
                .map_err(|e| error(500, format!("插件 {id} tagSearch 规则校验失败：{}", e.1)))?;
        }
        let config: ProviderConfig = if manifest["config"].is_object() {
            serde_json::from_value(manifest["config"].clone()).unwrap_or_default()
        } else {
            ProviderConfig::default()
        };
        let tag_translation_mode = manifest["tagTranslationMode"]
            .as_str()
            .unwrap_or("none")
            .to_owned();
        let token_bound_to_gid = manifest["tokenBoundToGid"].as_bool().unwrap_or(false);
        Ok(Self {
            id,
            plugin_dir,
            runtime,
            metadata,
            capabilities,
            config,
            tag_translation_mode,
            token_bound_to_gid,
        })
    }

    fn build_request(&self, app: &App, method: &str, params: Value) -> Value {
        let cfg = app.config();
        json!({
            "method": method,
            "ctx": {
                "proxy": string(&cfg["proxy"]),
                "dataDir": app.dir.to_string_lossy(),
                "pluginDir": self.plugin_dir.to_string_lossy(),
                "config": *cfg,
                "language": saved_language(&cfg),
            },
            "params": params,
        })
    }

    fn call_sync(&self, app: &App, method: &str, params: Value) -> Result<Value> {
        let req = self.build_request(app, method, params);
        self.runtime.invoke(req)
    }

    async fn call_async(&self, app: &App, method: &str, params: Value) -> Result<Value> {
        let req = self.build_request(app, method, params);
        let rt = self.runtime.clone();
        tokio::task::spawn_blocking(move || rt.invoke(req))
            .await
            .map_err(|e| error(500, format!("插件工作线程异常：{e}")))?
    }
}

impl Provider for DynamicPluginProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn is_builtin(&self) -> bool {
        false
    }

    fn metadata(&self) -> ProviderMetadata {
        self.metadata.clone()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities.clone()
    }

    fn default_config(&self) -> ProviderConfig {
        self.config.clone()
    }

    fn health<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, ProviderHealth> {
        let id = self.id.clone();
        let auth_supported = self.capabilities.auth.supported;
        Box::pin(async move {
            let start = Instant::now();
            let res = self.call_async(&ctx.app, "health", json!({})).await;
            let latency_ms = start.elapsed().as_millis() as u64;
            match res {
                Ok(raw) => {
                    let ok = raw["ok"].as_bool().unwrap_or(false);
                    let logged_in = auth_supported.then(|| raw["loggedIn"].as_bool().unwrap_or(false));
                    let msg = raw["message"]
                        .as_str()
                        .unwrap_or(if ok { "连接正常" } else { "无法访问" })
                        .to_owned();
                    let status = if ok {
                        HealthStatus::Healthy
                    } else {
                        HealthStatus::Offline
                    };
                    let mut details = serde_json::Map::new();
                    if let Some(obj) = raw.as_object() {
                        for (k, v) in obj {
                            if !matches!(k.as_str(), "ok" | "message") {
                                details.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    ProviderHealth {
                        provider_id: id,
                        status,
                        ok,
                        authenticated: logged_in,
                        latency_ms: Some(latency_ms),
                        message: msg,
                        error: None,
                        details,
                    }
                }
                Err(err) => ProviderHealth {
                    provider_id: id.clone(),
                    status: HealthStatus::Offline,
                    ok: false,
                    authenticated: None,
                    latency_ms: Some(latency_ms),
                    message: err.1.clone(),
                    error: Some(crate::models::ProviderError::from_http_error(id, &err)),
                    details: Default::default(),
                },
            }
        })
    }

    fn auth_status<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, Value> {
        Box::pin(async move {
            self.call_async(&ctx.app, "auth_status", json!({}))
                .await
                .unwrap_or_else(|e| json!({"ok": false, "loggedIn": false, "message": e.1}))
        })
    }

    fn valid_gallery(&self, gid: &str, token: &str) -> bool {
        let req = json!({
            "method": "valid_gallery",
            "ctx": { "proxy": "", "dataDir": "", "pluginDir": "", "config": {}, "language": "zh-CN" },
            "params": { "gid": gid, "token": token }
        });
        self.runtime
            .invoke(req)
            .ok()
            .and_then(|v| v["valid"].as_bool())
            .unwrap_or(false)
    }

    fn token_bound_to_gid(&self) -> bool {
        self.token_bound_to_gid
    }

    fn parse_link(&self, input: &str) -> Option<ParsedLink> {
        let req = json!({
            "method": "parse_link",
            "ctx": { "proxy": "", "dataDir": "", "pluginDir": "", "config": {}, "language": "zh-CN" },
            "params": { "input": input }
        });
        let data = self.runtime.invoke(req).ok()?;
        if data.is_null() {
            return None;
        }
        serde_json::from_value(data).ok()
    }

    fn matches_image_host(&self, ctx: &ProviderContext, host: &str) -> bool {
        self.call_sync(&ctx.app, "matches_image_host", json!({ "host": host }))
            .ok()
            .and_then(|v| v["matched"].as_bool())
            .unwrap_or(false)
    }

    fn image_fetch_spec(&self, ctx: &ProviderContext, url: &Url) -> ImageFetchSpec {
        let Ok(v) = self.call_sync(
            &ctx.app,
            "image_fetch_spec",
            json!({ "url": url.as_str() }),
        ) else {
            return ImageFetchSpec::default();
        };
        let extra_headers = v["extraHeaders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pair| {
                let arr = pair.as_array()?;
                Some((arr.first()?.as_str()?.to_owned(), arr.get(1)?.as_str()?.to_owned()))
            })
            .collect();
        ImageFetchSpec {
            referer: v["referer"].as_str().map(ToOwned::to_owned),
            user_agent: v["userAgent"].as_str().map(ToOwned::to_owned),
            extra_headers,
        }
    }

    fn descramble_segments(&self, ctx: &ProviderContext, query: &Query) -> u32 {
        if !self.capabilities.reader.descrambled_images {
            return 0;
        }
        if query.get("cache_kind").map(String::as_str) == Some("cover") {
            return 0;
        }
        if self.id == "jm" && !query.contains_key("jm_aid") {
            return 0;
        }
        self.call_sync(&ctx.app, "descramble_segments", json!({ "query": query }))
            .ok()
            .and_then(|v| v["segments"].as_u64())
            .unwrap_or(0) as u32
    }

    fn search<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        query: &'a SearchQuery,
    ) -> BoxFuture<'a, Result<SearchResult>> {
        let mut raw = query.raw.clone();
        let utd_planned = raw.remove("_utd_planned").as_deref() == Some("1");
        let id = self.id.clone();
        let syntax_eh = self.capabilities.search.syntax_mode == "eh";
        let is_hitomi = self.tag_translation_mode == "hitomi";
        Box::pin(async move {
            let raw_search = raw.get("search").map(String::as_str).unwrap_or_default();
            let raw_tag = raw.get("tag").map(String::as_str).unwrap_or_default();
            let combined = if !raw_search.is_empty() && !raw_tag.is_empty() {
                format!("{raw_tag} {raw_search}")
            } else if !raw_search.is_empty() {
                raw_search.to_owned()
            } else {
                raw_tag.to_owned()
            };
            let resolved_search = if !combined.trim().is_empty() {
                if utd_planned {
                    Some(combined.clone())
                } else if syntax_eh {
                    Some(tags::resolve(&ctx.app, &combined).await)
                } else {
                    None
                }
            } else {
                None
            };
            let mut chinese_candidates: HashMap<String, Vec<String>> = HashMap::new();
            if is_hitomi
                && let Some(ref resolved) = resolved_search
            {
                for tok in token_regex().find_iter(resolved) {
                    let clean = tok
                        .as_str()
                        .trim_start_matches(['~', '-', '+'])
                        .replace('"', "")
                        .trim()
                        .trim_end_matches('$')
                        .trim()
                        .to_owned();
                    if !clean.is_empty() && !clean.contains(':') {
                        let cands = tags::resolve_hitomi_candidates(&ctx.app, &clean).await;
                        if !cands.is_empty() {
                            chinese_candidates.insert(clean, cands);
                        }
                    }
                }
            }
            let params = json!({
                "raw": raw,
                "resolvedSearch": resolved_search,
                "chineseCandidates": chinese_candidates,
            });
            let value = self.call_async(&ctx.app, "search", params).await?;
            Ok(SearchResult::from_legacy_value(&id, value))
        })
    }

    fn preview<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        query: &'a Query,
    ) -> BoxFuture<'a, Result<GallerySummary>> {
        let id = self.id.clone();
        let gid_owned = gid.to_owned();
        let query_owned = query.clone();
        Box::pin(async move {
            let value = self
                .call_async(
                    &ctx.app,
                    "preview",
                    json!({ "gid": gid_owned, "query": query_owned }),
                )
                .await?;
            Ok(GallerySummary::from_legacy_value(&id, 0, value))
        })
    }

    fn random<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { self.call_async(&ctx.app, "random", json!({})).await })
    }

    fn gallery<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        page: u64,
    ) -> BoxFuture<'a, Result<Gallery>> {
        let id = self.id.clone();
        let gid_owned = gid.to_owned();
        let token_owned = token.to_owned();
        let mode = self.tag_translation_mode.clone();
        Box::pin(async move {
            let mut data = self
                .call_async(
                    &ctx.app,
                    "gallery",
                    json!({ "gid": gid_owned, "token": token_owned, "page": page }),
                )
                .await?;
            match mode.as_str() {
                "nh" => tags::translate_nh(&ctx.app, &mut data),
                "hitomi" => tags::translate_hitomi(&ctx.app, &mut data),
                "eh" => tags::translate_gallery(&ctx.app, &mut data),
                _ => {}
            }
            Ok(Gallery::from_legacy_value(&id, &gid_owned, &token_owned, data))
        })
    }

    fn page<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        page: &'a str,
        query: &'a Query,
    ) -> BoxFuture<'a, Result<Page>> {
        let id = self.id.clone();
        let gid_owned = gid.to_owned();
        let token_owned = token.to_owned();
        let page_owned = page.to_owned();
        let query_owned = query.clone();
        Box::pin(async move {
            let data = self
                .call_async(
                    &ctx.app,
                    "page",
                    json!({
                        "gid": gid_owned,
                        "token": token_owned,
                        "page": page_owned,
                        "query": query_owned,
                    }),
                )
                .await?;
            let descramble = data["descrambleSegments"].as_u64().unwrap_or(0) as u32;
            Ok(Page::from_legacy_value(&id, descramble, data))
        })
    }

    fn chapter_page_count<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        chapter_id: &'a str,
    ) -> BoxFuture<'a, Result<u64>> {
        let cid = chapter_id.to_owned();
        Box::pin(async move {
            let data = self
                .call_async(&ctx.app, "chapter_page_count", json!({ "chapterId": cid }))
                .await?;
            data["pages"]
                .as_u64()
                .ok_or_else(|| error(502, "插件返回无效的章节页数"))
        })
    }

    fn comments<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        page: u64,
    ) -> BoxFuture<'a, Result<Value>> {
        let gid_owned = gid.to_owned();
        let token_owned = token.to_owned();
        Box::pin(async move {
            self.call_async(
                &ctx.app,
                "comments",
                json!({ "gid": gid_owned, "token": token_owned, "page": page }),
            )
            .await
        })
    }

    fn favorite<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        body: Option<&'a Value>,
    ) -> BoxFuture<'a, Result<Value>> {
        let gid_owned = gid.to_owned();
        let token_owned = token.to_owned();
        let body_owned = body.cloned().unwrap_or(Value::Null);
        Box::pin(async move {
            self.call_async(
                &ctx.app,
                "favorite",
                json!({ "gid": gid_owned, "token": token_owned, "body": body_owned }),
            )
            .await
        })
    }

    fn cloud_history<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, Vec<Value>> {
        Box::pin(async move {
            self.call_async(&ctx.app, "cloud_history", json!({}))
                .await
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
        })
    }

    fn admin_action<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        action: &'a str,
        query: &'a Query,
        body: &'a Value,
    ) -> BoxFuture<'a, Result<Value>> {
        let act = action.to_owned();
        let q_owned = query.clone();
        let b_owned = body.clone();
        Box::pin(async move {
            self.call_async(
                &ctx.app,
                "admin_action",
                json!({ "action": act, "query": q_owned, "body": b_owned }),
            )
            .await
        })
    }

    fn settings_summary<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, Option<Value>> {
        Box::pin(async move {
            self.call_async(&ctx.app, "settings_summary", json!({}))
                .await
                .ok()
        })
    }

    fn tick<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _ = self.call_async(&ctx.app, "tick", json!({})).await;
        })
    }
}
