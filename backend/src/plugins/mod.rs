//! Runtime Plugin Manager (`PluginManager`).
//!
//! - Default plugin directory: `%LOCALAPPDATA%\Eh-web\plugin` (overridable via `EH_PLUGIN_DIR`)
//! - Remote plugin channels on GitHub:
//!   - `stable`: `https://raw.githubusercontent.com/AndyZhang32767/eh-web/main/plugin`
//!   - `beta`:   `https://raw.githubusercontent.com/AndyZhang32767/eh-web/dev-v2/plugin`
//! - Loads inspectable JavaScript code plugins (`plugin.js`) via the embedded
//!   `boa_engine` runtime. Only plugins that declare a closed-source `nativeLibs`
//!   entry (such as JM's `jcon.dll`) load a standalone native library.

pub mod dynamic_provider;
pub mod js_runtime;
pub mod native_bridge;

use crate::plugins::dynamic_provider::DynamicPluginProvider;
use crate::plugins::js_runtime::JsPluginRuntime;
use crate::plugins::native_bridge::{NativeLibrary, NativeLibraryMap};
use crate::{App, Result, error, matches, now, read, save, string};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const GITHUB_RAW_MAIN: &str = "https://raw.githubusercontent.com/AndyZhang32767/eh-web/main/plugin";
const GITHUB_RAW_BETA: &str = "https://raw.githubusercontent.com/AndyZhang32767/eh-web/dev-v2/plugin";
const MAX_PLUGIN_SCRIPT_BYTES: usize = 2 * 1024 * 1024;
const MAX_PLUGIN_NATIVE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PLUGIN_ASSET_BYTES: usize = 4 * 1024 * 1024;

pub struct PluginManager {
    dir: PathBuf,
    install_lock: tokio::sync::Mutex<()>,
}

impl PluginManager {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            install_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn valid_channel(ch: &str) -> bool {
        matches!(ch, "stable" | "beta")
    }

    pub fn saved_channel(cfg: &Value) -> &'static str {
        match string(&cfg["pluginChannel"]) {
            "beta" => "beta",
            _ => "stable",
        }
    }

    pub fn channel_base_url(channel: &str) -> &'static str {
        match channel {
            "beta" => GITHUB_RAW_BETA,
            _ => GITHUB_RAW_MAIN,
        }
    }

    pub fn channel_branch(channel: &str) -> &'static str {
        match channel {
            "beta" => "dev-v2",
            _ => "main",
        }
    }

    /// Scans `self.dir` for installed plugins and dynamically loads & registers any not yet loaded.
    pub fn load_installed(&self, app: &App) -> Vec<String> {
        let mut loaded = Vec::new();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return loaded;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for plugin_dir in dirs {
            let manifest_path = plugin_dir.join("manifest.json");
            if !manifest_path.is_file() {
                continue;
            }
            if let Ok(manifest) = read(&manifest_path, Value::Null) {
                let id = string(&manifest["id"]).trim();
                if valid_plugin_id(id) && app.providers.contains(id) {
                    continue;
                }
            }
            match self.load_one(app, &plugin_dir) {
                Ok(id) => loaded.push(id),
                Err(e) => {
                    app.record_warning(format!(
                        "加载插件 {} 失败：{}",
                        plugin_dir.file_name().unwrap_or_default().to_string_lossy(),
                        e
                    ));
                }
            }
        }
        loaded
    }

    fn load_one(&self, app: &App, plugin_dir: &Path) -> Result<String> {
        let manifest = read(&plugin_dir.join("manifest.json"), Value::Null)?;
        let id = string(&manifest["id"]).trim().to_owned();
        if !valid_plugin_id(&id) {
            return Err(error(500, "插件 manifest id 无效"));
        }
        let rel_entry = string(&manifest["entry"]);
        if rel_entry.is_empty() {
            return Err(error(500, format!("插件 {id} 缺少代码入口 entry（请更新为新版代码插件）")));
        }
        let entry_path = safe_join(plugin_dir, rel_entry)?;
        if !entry_path.is_file() {
            return Err(error(500, format!("找不到插件脚本文件：{rel_entry}")));
        }
        let expected_sha = string(&manifest["sha256"]).trim().to_ascii_lowercase();
        if !expected_sha.is_empty() {
            let actual = sha256_file(&entry_path)?;
            if actual != expected_sha {
                return Err(error(500, format!("插件 {id} 脚本 SHA-256 校验失败，已拒绝加载")));
            }
        }
        let source_code = fs::read_to_string(&entry_path)
            .map_err(|e| error(500, format!("读取插件脚本 {rel_entry} 失败：{e}")))?;

        let mut native_libs: NativeLibraryMap = HashMap::new();
        for lib in manifest["nativeLibs"].as_array().into_iter().flatten() {
            let name = string(&lib["name"]).trim();
            let rel_path = string(&lib["path"]).trim();
            if name.is_empty() || rel_path.is_empty() {
                continue;
            }
            let lib_path = safe_join(plugin_dir, rel_path)?;
            if !lib_path.is_file() {
                return Err(error(500, format!("找不到插件原生库：{rel_path}")));
            }
            let lib_sha = string(&lib["sha256"]).trim().to_ascii_lowercase();
            if !lib_sha.is_empty() {
                let actual = sha256_file(&lib_path)?;
                if actual != lib_sha {
                    return Err(error(500, format!("插件 {id} 原生库 {name} SHA-256 校验失败")));
                }
            }
            native_libs.insert(
                name.to_owned(),
                Arc::new(NativeLibrary::load(name, &lib_path)?),
            );
        }

        let runtime = Arc::new(JsPluginRuntime::load(
            app.clone(),
            id.clone(),
            plugin_dir.to_path_buf(),
            source_code,
            Arc::new(native_libs),
        )?);
        let provider = DynamicPluginProvider::from_runtime(plugin_dir.to_path_buf(), runtime)?;
        app.providers.register(provider);
        Ok(id)
    }

    pub fn installed_list(&self, app: &App) -> Vec<Value> {
        let cfg = app.config();
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return out;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            let Ok(manifest) = read(&dir.join("manifest.json"), Value::Null) else {
                continue;
            };
            let id = string(&manifest["id"]).trim().to_owned();
            if !valid_plugin_id(&id) {
                continue;
            }
            let source = read(&dir.join(".source.json"), json!({})).unwrap_or_else(|_| json!({}));
            let loaded = app.providers.contains(&id);
            let enabled = loaded && app.providers.is_enabled(&cfg, &id);
            let icon = string(&manifest["icon"]);
            let icon_url = if let Some(asset_name) = icon.strip_prefix("assets/") {
                format!("api/plugins/{id}/assets/{asset_name}")
            } else {
                String::new()
            };
            out.push(json!({
                "id": id,
                "shortName": manifest["shortName"],
                "name": manifest["name"],
                "version": manifest["version"],
                "description": manifest["description"],
                "size": manifest["size"],
                "sha256": manifest["sha256"],
                "icon": icon_url,
                "channel": source["channel"].as_str().unwrap_or("local"),
                "installedAt": source["installedAt"],
                "loaded": loaded,
                "enabled": enabled,
            }));
        }
        out
    }

    pub async fn status(&self, app: &App, channel_override: Option<&str>, fetch_remote: bool) -> Value {
        let cfg = app.config();
        let channel = channel_override
            .filter(|c| Self::valid_channel(c))
            .unwrap_or_else(|| Self::saved_channel(&cfg));
        let installed = self.installed_list(app);
        let installed_map: HashMap<String, &Value> = installed
            .iter()
            .filter_map(|v| Some((v["id"].as_str()?.to_owned(), v)))
            .collect();

        let mut remote_error: Option<String> = None;
        let mut catalog: Vec<Value> = Vec::new();
        if fetch_remote {
            let index_url = format!("{}/index.json", Self::channel_base_url(channel));
            match fetch_bytes_bounded(app, &index_url, 256 * 1024).await {
                Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                    Ok(doc) => {
                        for item in doc["plugins"].as_array().into_iter().flatten() {
                            let id = string(&item["id"]);
                            if !valid_plugin_id(id) {
                                continue;
                            }
                            let local = installed_map.get(id).copied();
                            let installed_ver = local.and_then(|l| l["version"].as_str());
                            let installed_sha = local.and_then(|l| l["sha256"].as_str());
                            let remote_ver = string(&item["version"]);
                            let remote_sha = string(&item["sha256"]);
                            let update_available = local.is_some()
                                && (installed_ver != Some(remote_ver)
                                    || (!remote_sha.is_empty() && installed_sha != Some(remote_sha)));
                            let mut entry = item.clone();
                            entry["installed"] = json!(local.is_some());
                            entry["loaded"] = json!(app.providers.contains(id));
                            entry["installedVersion"] = json!(installed_ver);
                            entry["installedChannel"] =
                                json!(local.and_then(|l| l["channel"].as_str()));
                            entry["updateAvailable"] = json!(update_available);
                            if let Some(rel_icon) = item["icon"].as_str() {
                                entry["remoteIcon"] =
                                    json!(format!("{}/{rel_icon}", Self::channel_base_url(channel)));
                            }
                            catalog.push(entry);
                        }
                    }
                    Err(e) => remote_error = Some(format!("解析远端插件索引失败：{e}")),
                },
                Err(e) => remote_error = Some(format!("拉取 GitHub 插件列表失败：{}", e.1)),
            }
        }

        json!({
            "dir": self.dir.to_string_lossy(),
            "channel": channel,
            "branch": Self::channel_branch(channel),
            "sourceUrl": Self::channel_base_url(channel),
            "installed": installed,
            "catalog": catalog,
            "remoteError": remote_error,
        })
    }

    pub async fn install(&self, app: &App, id: &str, channel: &str) -> Result<Value> {
        if !valid_plugin_id(id) {
            return Err(error(400, "无效的插件 ID"));
        }
        if !Self::valid_channel(channel) {
            return Err(error(400, "无效的插件频道（仅支持 stable / beta）"));
        }
        let _guard = self.install_lock.lock().await;
        fs::create_dir_all(&self.dir)?;

        let base = Self::channel_base_url(channel);
        let manifest_url = format!("{base}/{id}/manifest.json");
        let manifest_bytes = fetch_bytes_bounded(app, &manifest_url, 256 * 1024).await?;
        let manifest: Value = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| error(502, format!("远端插件 manifest.json 格式无效：{e}")))?;
        if string(&manifest["id"]) != id {
            return Err(error(502, "远端插件 ID 与请求不一致"));
        }
        let rel_entry = string(&manifest["entry"]);
        let expected_sha = string(&manifest["sha256"]).trim().to_ascii_lowercase();
        if rel_entry.is_empty() || expected_sha.len() != 64 {
            return Err(error(502, "远端插件缺少代码入口或 SHA-256 校验值"));
        }

        // Download into an isolated staging directory first.
        let stage = tempfile::Builder::new()
            .prefix(&format!(".stage-{id}-"))
            .tempdir_in(&self.dir)?;
        let stage_path = stage.path();

        fs::write(stage_path.join("manifest.json"), &manifest_bytes)?;

        // Download inspectable code entry (`plugin.js`) and verify SHA-256.
        let entry_url = format!("{base}/{id}/{rel_entry}");
        let entry_bytes = fetch_bytes_bounded(app, &entry_url, MAX_PLUGIN_SCRIPT_BYTES).await?;
        let actual_sha = sha256_bytes(&entry_bytes);
        if actual_sha != expected_sha {
            return Err(error(
                502,
                format!(
                    "下载的插件脚本 SHA-256 校验不匹配，已中止安装（期望 {}，实际 {}）",
                    &expected_sha[..12],
                    &actual_sha[..12.min(actual_sha.len())]
                ),
            ));
        }
        let stage_entry = safe_join(stage_path, rel_entry)?;
        if let Some(parent) = stage_entry.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&stage_entry, &entry_bytes)?;

        // Download optional closed-source native libraries (e.g. JM's `jcon.dll`) and verify SHA-256.
        for lib in manifest["nativeLibs"].as_array().into_iter().flatten() {
            let rel_path = string(&lib["path"]);
            let lib_sha = string(&lib["sha256"]).trim().to_ascii_lowercase();
            if rel_path.is_empty() || lib_sha.len() != 64 {
                return Err(error(502, "远端插件 nativeLibs 声明缺少路径或 SHA-256 校验值"));
            }
            let lib_url = format!("{base}/{id}/{rel_path}");
            let lib_bytes = fetch_bytes_bounded(app, &lib_url, MAX_PLUGIN_NATIVE_BYTES).await?;
            if sha256_bytes(&lib_bytes) != lib_sha {
                return Err(error(502, format!("下载的原生库 {rel_path} SHA-256 校验不匹配")));
            }
            let stage_lib = safe_join(stage_path, rel_path)?;
            if let Some(parent) = stage_lib.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&stage_lib, &lib_bytes)?;
        }

        // Download declared assets (icons, etc.).
        for asset in manifest["assets"].as_array().into_iter().flatten() {
            let Some(rel_asset) = asset.as_str() else {
                continue;
            };
            let asset_dst = safe_join(stage_path, rel_asset)?;
            let asset_url = format!("{base}/{id}/{rel_asset}");
            let asset_bytes = fetch_bytes_bounded(app, &asset_url, MAX_PLUGIN_ASSET_BYTES).await?;
            if let Some(parent) = asset_dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(asset_dst, &asset_bytes)?;
        }

        let source_meta = json!({
            "channel": channel,
            "branch": Self::channel_branch(channel),
            "version": manifest["version"],
            "installedAt": now(),
        });
        save(&stage_path.join(".source.json"), &source_meta)?;

        // Unload currently loaded version (if any) so Windows releases the DLL file handle.
        if let Some(old_provider) = app.providers.unregister(id) {
            drop(old_provider);
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        }

        let target_dir = self.dir.join(id);
        if target_dir.exists() {
            fs::remove_dir_all(&target_dir)
                .map_err(|e| error(500, format!("替换旧插件目录失败（请重试或重启应用）：{e}")))?;
        }
        let persisted = stage.keep();
        if let Err(e) = fs::rename(&persisted, &target_dir) {
            let _ = fs::remove_dir_all(&persisted);
            return Err(error(500, format!("安装插件目录失败：{e}")));
        }

        // Hot-load and register immediately!
        self.load_one(app, &target_dir)?;

        Ok(json!({
            "ok": true,
            "id": id,
            "version": manifest["version"],
            "channel": channel,
            "loaded": app.providers.contains(id),
        }))
    }

    pub async fn uninstall(&self, app: &App, id: &str) -> Result<Value> {
        if !valid_plugin_id(id) {
            return Err(error(400, "无效的插件 ID"));
        }
        let _guard = self.install_lock.lock().await;
        if let Some(old) = app.providers.unregister(id) {
            drop(old);
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        }
        let target_dir = self.dir.join(id);
        if target_dir.exists() {
            fs::remove_dir_all(&target_dir)
                .map_err(|e| error(500, format!("删除插件文件失败（可能正被占用，请重启后重试）：{e}")))?;
        }
        Ok(json!({ "ok": true, "id": id }))
    }

    pub fn rescan(&self, app: &App) -> Value {
        let loaded = self.load_installed(app);
        json!({ "ok": true, "loaded": loaded })
    }

    pub fn serve_asset(&self, id: &str, file: &str) -> Result<Response> {
        if !valid_plugin_id(id) || file.is_empty() || file.contains(['/', '\\']) || file.contains("..") {
            return Err(error(404, "Plugin asset not found"));
        }
        let path = self.dir.join(id).join("assets").join(file);
        if !path.is_file() {
            return Err(error(404, "Plugin asset not found"));
        }
        let bytes = fs::read(&path)?;
        let mime = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "ico" => "image/x-icon",
            _ => "application/octet-stream",
        };
        Ok((
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "public, max-age=3600"),
            ],
            bytes,
        )
            .into_response())
    }
}

pub fn default_plugin_dir() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("EH_PLUGIN_DIR") {
        return PathBuf::from(override_dir);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("Eh-web").join("plugin");
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        return PathBuf::from(home)
            .join("AppData")
            .join("Local")
            .join("Eh-web")
            .join("plugin");
    }
    PathBuf::from("plugin")
}

fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && !matches!(id, "eh" | "ex")
        && matches(r"^[a-z0-9][a-z0-9_-]*$", id)
}

fn safe_join(root: &Path, rel: &str) -> Result<PathBuf> {
    let mut out = root.to_path_buf();
    for part in rel.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return Err(error(400, "插件文件路径不安全"));
        }
        out.push(part);
    }
    Ok(out)
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path)?;
    Ok(sha256_bytes(&bytes))
}

async fn fetch_bytes_bounded(app: &App, url: &str, limit: usize) -> Result<Vec<u8>> {
    let sep = if url.contains('?') { '&' } else { '?' };
    let fresh_url = format!("{url}{sep}_ts={}", now());
    let reply = app
        .client()?
        .get(&fresh_url)
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .header(reqwest::header::PRAGMA, "no-cache")
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await?;
    if !reply.status().is_success() {
        return Err(error(
            reply.status().as_u16(),
            format!("HTTP {} ({url})", reply.status()),
        ));
    }
    crate::providers::eh::client::bounded(reply, limit).await
}
