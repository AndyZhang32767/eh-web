//! Shared runtime & C-ABI bridge for EH Web dynamic Provider plugins (`.dll`).
//!
//! ABI v1 exports:
//! - `eh_plugin_abi_version() -> u32`
//! - `eh_plugin_manifest() -> *mut c_char`
//! - `eh_plugin_invoke(req_json: *const c_char) -> *mut c_char`
//! - `eh_plugin_free(ptr: *mut c_char)`
//! - `eh_plugin_shutdown()`

pub use reqwest::{self, Method, StatusCode, header, header::HeaderMap};
pub use serde_json::{self, Value, json};
pub use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};
pub use url::Url;

pub const ABI_VERSION: u32 = 1;

#[derive(Debug)]
pub struct Error(pub u16, pub String);

pub type Result<T> = std::result::Result<T, Error>;

pub fn error(status: u16, message: impl Into<String>) -> Error {
    Error(status, message.into())
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        error(500, e.to_string())
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        error(
            if e.is_timeout() { 504 } else { 502 },
            e.without_url().to_string(),
        )
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}

impl std::error::Error for Error {}

pub type Query = HashMap<String, String>;

pub fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

pub fn q<'a>(query: &'a Query, key: &str) -> &'a str {
    query.get(key).map(String::as_str).unwrap_or_default()
}

pub fn cached_regex(pattern: &'static str) -> &'static regex::Regex {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, &'static regex::Regex>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some(&re) = cache.get(pattern) {
        return re;
    }
    let re: &'static regex::Regex =
        Box::leak(Box::new(regex::Regex::new(pattern).expect("valid pattern")));
    cache.insert(pattern, re);
    re
}

pub fn token_regex() -> &'static regex::Regex {
    cached_regex(r#"(?:[^\s"]+|"[^"]*")+"#)
}

pub fn matches(pattern: &'static str, s: &str) -> bool {
    cached_regex(pattern).is_match(s)
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn domain(host: &str, root: &str) -> bool {
    host == root || host.strip_suffix(root).is_some_and(|s| s.ends_with('.'))
}

pub fn merge(value: &mut Value, patch: Value) {
    if let (Some(base), Value::Object(fields)) = (value.as_object_mut(), patch) {
        base.extend(fields);
    }
}

pub fn save(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("data directory"))?;
    {
        let mut writer = io::BufWriter::new(file.as_file_mut());
        serde_json::to_writer_pretty(&mut writer, value).map_err(|e| error(500, e.to_string()))?;
        writer.flush()?;
    }
    file.as_file_mut().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub fn read(path: &Path, fallback: Value) -> Result<Value> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .map_err(|e| error(500, format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(fallback),
        Err(e) => Err(e.into()),
    }
}

// ---------- Host-provided context & config patch accumulator ----------

pub struct PluginApp {
    pub dir: PathBuf,
    pub plugin_dir: PathBuf,
    pub config: Mutex<Arc<Value>>,
    pub pending_patch: Mutex<Option<Value>>,
    pub hitomi_favorites: Mutex<Value>,
    pub resolved_search: Option<String>,
    pub chinese_candidates: HashMap<String, Vec<String>>,
}

pub type App = Arc<PluginApp>;

impl PluginApp {
    pub fn from_ctx(ctx: &Value, params: &Value) -> App {
        let dir = PathBuf::from(string(&ctx["dataDir"]));
        let plugin_dir = PathBuf::from(string(&ctx["pluginDir"]));
        let cfg = ctx["config"].clone();
        let hitomi_favs = if dir.as_os_str().is_empty() {
            json!([])
        } else {
            read(&dir.join("hitomi_favorites.json"), json!([])).unwrap_or_else(|_| json!([]))
        };
        let resolved_search = params["resolvedSearch"].as_str().map(ToOwned::to_owned);
        let chinese_candidates = params["chineseCandidates"]
            .as_object()
            .map(|obj| {
                obj.iter()
                    .map(|(k, v)| {
                        let list = v
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                            .collect();
                        (k.clone(), list)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Arc::new(Self {
            dir,
            plugin_dir,
            config: Mutex::new(Arc::new(cfg)),
            pending_patch: Mutex::new(None),
            hitomi_favorites: Mutex::new(hitomi_favs),
            resolved_search,
            chinese_candidates,
        })
    }

    pub fn config(&self) -> Arc<Value> {
        self.config.lock().unwrap().clone()
    }

    pub fn update<T>(&self, f: impl FnOnce(&mut Value) -> Result<T>) -> Result<T> {
        let mut config = self.config.lock().unwrap();
        let before = (**config).clone();
        let mut next = before.clone();
        let result = f(&mut next)?;
        if next != before {
            let mut diff = serde_json::Map::new();
            if let (Some(b_obj), Some(n_obj)) = (before.as_object(), next.as_object()) {
                for (k, v) in n_obj {
                    if b_obj.get(k) != Some(v) {
                        diff.insert(k.clone(), v.clone());
                    }
                }
            }
            if !diff.is_empty() {
                let mut guard = self.pending_patch.lock().unwrap();
                match guard.as_mut() {
                    Some(existing) => merge(existing, Value::Object(diff)),
                    None => *guard = Some(Value::Object(diff)),
                }
            }
            *config = Arc::new(next);
        }
        Ok(result)
    }

    pub fn patch(&self, patch: Value) -> Result<()> {
        self.update(|c| {
            merge(c, patch);
            Ok(())
        })
    }

    pub fn take_config_patch(&self) -> Option<Value> {
        self.pending_patch.lock().unwrap().take()
    }

    pub fn client(&self) -> Result<reqwest::Client> {
        static CLIENT_CACHE: OnceLock<Mutex<Option<(String, reqwest::Client)>>> = OnceLock::new();
        let config = self.config();
        let proxy = string(&config["proxy"]);
        let cache = CLIENT_CACHE.get_or_init(Default::default);
        let mut guard = cache.lock().unwrap();
        if let Some((key, client)) = &*guard
            && key == proxy
        {
            return Ok(client.clone());
        }
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36")
            .timeout(std::time::Duration::from_secs(30));
        if !proxy.is_empty() {
            builder = builder.proxy(reqwest::Proxy::all(proxy)?);
        }
        let client = builder.build()?;
        *guard = Some((proxy.to_owned(), client.clone()));
        Ok(client)
    }
}

/// Tag resolution shim backed by host-provided pre-resolved terms & candidate maps.
/// Full tag translation is applied by the host immediately after `gallery` returns.
pub mod tags {
    use super::*;

    pub fn namespace(name: &str) -> Option<&'static str> {
        Some(match name {
            "language" | "l" | "lang" | "语言" | "語言" => "language",
            "artist" | "a" | "作者" => "artist",
            "parody" | "p" | "series" | "原作" => "parody",
            "character" | "c" | "char" | "角色" => "character",
            "group" | "g" | "circle" | "社团" | "社團" => "group",
            "cosplayer" | "cos" => "cosplayer",
            "location" | "loc" | "地点" | "地點" => "location",
            "female" | "f" | "女性" => "female",
            "male" | "m" | "男性" => "male",
            "mixed" | "x" => "mixed",
            "other" | "o" | "misc" => "other",
            "reclass" | "r" => "reclass",
            _ => return None,
        })
    }

    pub async fn resolve(app: &App, raw: &str) -> String {
        app.resolved_search
            .clone()
            .unwrap_or_else(|| raw.to_owned())
    }

    pub async fn resolve_hitomi_candidates(app: &App, term: &str) -> Vec<String> {
        app.chinese_candidates
            .get(term)
            .cloned()
            .unwrap_or_default()
    }

    pub fn translate_nh(_app: &App, _gallery: &mut Value) {
        // Performed centrally by host's tag dictionary after plugin returns.
    }

    pub fn translate_hitomi(_app: &App, _gallery: &mut Value) {
        // Performed centrally by host's tag dictionary after plugin returns.
    }
}

// ---------- Shared Tokio Runtime & C-ABI String Helpers ----------

pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("plugin tokio runtime")
    })
}

pub fn into_c_string(s: String) -> *mut std::ffi::c_char {
    let clean = s.replace('\0', "");
    std::ffi::CString::new(clean)
        .unwrap_or_else(|_| std::ffi::CString::new("{}").unwrap())
        .into_raw()
}

pub unsafe fn free_c_string(ptr: *mut std::ffi::c_char) {
    if !ptr.is_null() {
        let _ = unsafe { std::ffi::CString::from_raw(ptr) };
    }
}

pub fn invoke_envelope<F, Fut>(raw_req: *const std::ffi::c_char, handler: F) -> *mut std::ffi::c_char
where
    F: FnOnce(String, App, Value) -> Fut,
    Fut: std::future::Future<Output = Result<Value>>,
{
    if raw_req.is_null() {
        return into_c_string(
            json!({"ok": false, "error": {"status": 400, "message": "Null plugin request"}})
                .to_string(),
        );
    }
    let req_str = match unsafe { std::ffi::CStr::from_ptr(raw_req) }.to_str() {
        Ok(s) => s,
        Err(_) => {
            return into_c_string(
                json!({"ok": false, "error": {"status": 400, "message": "Invalid UTF-8 request"}})
                    .to_string(),
            );
        }
    };
    let req: Value = match serde_json::from_str(req_str) {
        Ok(v) => v,
        Err(e) => {
            return into_c_string(
                json!({"ok": false, "error": {"status": 400, "message": format!("Invalid JSON: {e}")}})
                    .to_string(),
            );
        }
    };
    let method = string(&req["method"]).to_owned();
    let app = PluginApp::from_ctx(&req["ctx"], &req["params"]);
    let params = req["params"].clone();
    let app_ref = app.clone();
    let res = runtime().block_on(handler(method, app_ref, params));
    let config_patch = app.take_config_patch();
    let out = match res {
        Ok(data) => {
            let mut resp = json!({ "ok": true, "data": data });
            if let Some(patch) = config_patch {
                resp["configPatch"] = patch;
            }
            resp
        }
        Err(err) => {
            let mut resp = json!({
                "ok": false,
                "error": { "status": err.0, "message": err.1 }
            });
            if let Some(patch) = config_patch {
                resp["configPatch"] = patch;
            }
            resp
        }
    };
    into_c_string(out.to_string())
}

pub fn query_from_value(v: &Value) -> Query {
    v.as_object()
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

#[macro_export]
macro_rules! export_plugin {
    (manifest: $manifest_fn:ident, invoke: $invoke_fn:ident) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn eh_plugin_abi_version() -> u32 {
            $crate::ABI_VERSION
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn eh_plugin_manifest() -> *mut std::ffi::c_char {
            $crate::into_c_string($manifest_fn().to_string())
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn eh_plugin_invoke(
            req_json: *const std::ffi::c_char,
        ) -> *mut std::ffi::c_char {
            $crate::invoke_envelope(req_json, $invoke_fn)
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn eh_plugin_free(ptr: *mut std::ffi::c_char) {
            unsafe { $crate::free_c_string(ptr) };
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn eh_plugin_shutdown() {}
    };
}
