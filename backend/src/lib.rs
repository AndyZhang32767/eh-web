mod assets;
mod auth;
pub mod cache;
pub mod cache_manager;
mod downloads;
pub mod gallery_index;
pub mod history;
mod images;
pub mod models;
pub mod plugins;
pub mod providers;
pub mod search;
mod shares;
mod ssl;
mod tags;
mod users;
pub mod utd;
pub mod visual;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    env, fs, io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;

#[derive(Debug)]
pub struct Error(u16, String);
type Result<T> = std::result::Result<T, Error>;
fn error(status: u16, message: impl Into<String>) -> Error {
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
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.0).unwrap_or(StatusCode::BAD_GATEWAY),
            axum::Json(json!({"error":self.1})),
        )
            .into_response()
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for Error {}
pub type Query = HashMap<String, String>;
fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn q<'a>(query: &'a Query, key: &str) -> &'a str {
    query.get(key).map(String::as_str).unwrap_or_default()
}
fn cached_regex(pattern: &'static str) -> &'static regex::Regex {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, &'static regex::Regex>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some(&re) = cache.get(pattern) {
        return re;
    }
    let re: &'static regex::Regex = Box::leak(Box::new(
        regex::Regex::new(pattern).expect("valid pattern"),
    ));
    cache.insert(pattern, re);
    re
}
fn token_regex() -> &'static regex::Regex {
    cached_regex(r#"(?:[^\s"]+|"[^"]*")+"#)
}
fn matches(pattern: &'static str, s: &str) -> bool {
    cached_regex(pattern).is_match(s)
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub(crate) fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            total = total.saturating_add(dir_size(&entry.path()));
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}
fn response(v: Value) -> Response {
    axum::Json(v).into_response()
}
fn save(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    use std::io::Write;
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
fn read(path: &Path, fallback: Value) -> Result<Value> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .map_err(|e| error(500, format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(fallback),
        Err(e) => Err(e.into()),
    }
}
fn merge(value: &mut Value, patch: Value) {
    if let (Some(base), Value::Object(fields)) = (value.as_object_mut(), patch) {
        base.extend(fields);
    }
}
fn cookies() -> Value {
    json!({"ipb_member_id":"","ipb_pass_hash":"","igneous":"","sk":""})
}
fn valid_language(s: &str) -> bool {
    matches!(s, "zh-CN" | "zh-TW" | "en")
}
fn saved_language(cfg: &Value) -> &str {
    let lang = string(&cfg["language"]);
    if valid_language(lang) { lang } else { "zh-CN" }
}
fn valid_tag_source(s: &str) -> bool {
    matches!(s, "utd" | "ehpanda" | "ehtag")
}
fn saved_tag_source(cfg: &Value) -> &str {
    let source = string(&cfg["tagSource"]);
    if valid_tag_source(source) { source } else { "utd" }
}
fn valid_close_action(s: &str) -> bool {
    matches!(s, "exit" | "tray")
}
fn saved_close_action(cfg: &Value) -> &str {
    let action = string(&cfg["closeAction"]);
    if valid_close_action(action) { action } else { "exit" }
}
fn width(w: Option<u64>) -> Option<u32> {
    w.filter(|w| [0, 780, 1280, 1600, 2400].contains(w))
        .map(|w| w as u32)
}
pub struct StateData {
    dir: PathBuf,
    config: Mutex<Arc<Value>>,
    attempts: Mutex<HashMap<std::net::IpAddr, (u64, u32)>>,
    password_checks: Arc<tokio::sync::Semaphore>,
    client: Mutex<Option<(String, reqwest::Client, reqwest::Client)>>,
    jobs: Mutex<Vec<Value>>,
    history: Mutex<Value>,
    search_history: Mutex<Value>,
    user_records: Mutex<()>,
    queue: tokio::sync::Notify,
    image_decoders: Arc<tokio::sync::Semaphore>,
    dictionary: Mutex<Option<Arc<tags::Dictionary>>>,
    tried_dictionary: std::sync::atomic::AtomicBool,
    updating_tags: tokio::sync::Mutex<()>,
    remote: tokio::sync::Mutex<Remote>,
    ssl: tokio::sync::Mutex<ssl::Ssl>,
    cache: Mutex<cache::ImageCache>,
    pub cache_mgr: Arc<cache_manager::GlobalCacheManager>,
    pub providers: Arc<providers::ProviderManager>,
    plugins: Arc<plugins::PluginManager>,
    pub utd: Arc<utd::UtdService>,
    pub ugi: Arc<gallery_index::UgiService>,
    exposure: Arc<search::ExposureService>,
    preferences: Arc<search::PreferenceService>,
    pub user_profiles: Arc<search::DynamicUserProfileService>,
    pub history_import: Arc<search::HistoryImportManager>,
    pub visual: Arc<visual::VisualEmbedderService>,
    pub priority: Arc<search::TaskPriorityCoordinator>,
    recommendations: Arc<search::RecommendationService>,
    search_sessions: Arc<search::SearchSessionStore>,
    stream_sessions: Arc<search::StreamingSearchStore>,
    provider_stats: Arc<search::ProviderStatsTracker>,
    scheduler: Arc<search::SearchScheduler>,
    version_warning: Mutex<Option<String>>,
    recent_errors: Mutex<VecDeque<(u64, String)>>,
    recent_warnings: Mutex<VecDeque<(u64, String)>>,
    started_at: u64,
    local_port: u16,
    desktop: bool,
}
pub type App = Arc<StateData>;
impl StateData {
    // Readers share an immutable snapshot. Publish changes only after saving succeeds.
    fn config(&self) -> Arc<Value> {
        self.config.lock().unwrap().clone()
    }
    fn update<T>(&self, f: impl FnOnce(&mut Value) -> Result<T>) -> Result<T> {
        let mut config = self.config.lock().unwrap();
        let mut next = (**config).clone();
        let result = f(&mut next)?;
        save(&self.dir.join("config.json"), &next)?;
        *config = Arc::new(next);
        CONFIG_VERSION.fetch_add(1, std::sync::atomic::Ordering::Release);
        Ok(result)
    }
    fn patch(&self, patch: Value) -> Result<()> {
        self.update(|c| {
            merge(c, patch);
            Ok(())
        })
    }
    fn append_runtime_log(&self, level: &str, message: &str) {
        use std::io::Write;
        let path = self.dir.join("runtime.log");
        if let Ok(meta) = fs::metadata(&path)
            && meta.len() > 512 * 1024
        {
            let _ = fs::rename(&path, self.dir.join("runtime.log.1"));
        }
        if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
            let clean = message.replace(['\r', '\n'], " ");
            let _ = writeln!(file, "[{}] [{}] {}", now(), level, clean);
        }
    }
    fn record_error(&self, message: impl Into<String>) {
        let msg = message.into();
        self.append_runtime_log("ERROR", &msg);
        let mut list = self.recent_errors.lock().unwrap();
        if list.len() >= 8 {
            list.pop_back();
        }
        list.push_front((now(), msg));
    }
    fn record_warning(&self, message: impl Into<String>) {
        let msg = message.into();
        self.append_runtime_log("WARN", &msg);
        let mut list = self.recent_warnings.lock().unwrap();
        if list.len() >= 8 {
            list.pop_back();
        }
        list.push_front((now(), msg));
    }
    fn record_http_error(&self, err: &Error) {
        if err.0 >= 500 {
            self.record_error(format!("[{}] {}", err.0, err.1));
        } else if err.0 >= 400 && !matches!(err.0, 401 | 404) {
            self.record_warning(format!("[{}] {}", err.0, err.1));
        }
    }
    fn clients(&self) -> Result<(reqwest::Client, reqwest::Client)> {
        let config = self.config();
        let proxy = string(&config["proxy"]);
        let mut cache = self.client.lock().unwrap();
        if let Some((key, direct, redirect)) = &*cache
            && key == proxy
        {
            return Ok((direct.clone(), redirect.clone()));
        }
        let direct = http_client_builder(proxy)?
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        let redirect = http_client_builder(proxy)?
            .redirect(reqwest::redirect::Policy::limited(10))
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        *cache = Some((proxy.to_owned(), direct.clone(), redirect.clone()));
        Ok((direct, redirect))
    }

    fn client(&self) -> Result<reqwest::Client> {
        Ok(self.clients()?.0)
    }

    /// Shared HTTP client that follows up to 10 redirects with keep-alive connection pooling,
    /// honoring EH Web's configured proxy while leaving `app.client()` (no-redirect) untouched.
    pub(crate) fn redirect_client(&self) -> Result<reqwest::Client> {
        Ok(self.clients()?.1)
    }

    /// HTTP client for UTD release check & download: follows limited redirects (required for
    /// GitHub Release 302 asset redirects) while honoring EH Web's configured proxy and leaving
    /// `app.client()` (EH/EX no-redirect policy) untouched.
    pub(crate) fn utd_client(&self) -> Result<reqwest::Client> {
        self.redirect_client()
    }
}

static CONFIG_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn config_version() -> u64 {
    CONFIG_VERSION.load(std::sync::atomic::Ordering::Acquire)
}

// Only use the proxy saved in Network settings. An empty value means direct access,
// even when the host has a system proxy or HTTP_PROXY configured.
fn http_client_builder(proxy: &str) -> Result<reqwest::ClientBuilder> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(16)
        .tcp_nodelay(true)
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36");
    if !proxy.is_empty() {
        builder = builder.proxy(reqwest::Proxy::all(proxy)?);
    }
    Ok(builder)
}

async fn settings(app: &App, theme: &str) -> Value {
    let c = app.config();
    let mask_value = |raw: &str| {
        let v: Vec<_> = raw.chars().collect();
        if v.is_empty() {
            return String::new();
        }
        format!(
            "{}…{}",
            v.iter().take(4).collect::<String>(),
            v[v.len().saturating_sub(2)..].iter().collect::<String>()
        )
    };
    let mask = |key: &str| mask_value(string(&c["cookies"][key]));
    let mut out = json!({
        "proxy": c["proxy"],
        "defaultSite": c["defaultSite"],
        "theme": theme,
        "language": saved_language(&c),
        "tagSource": saved_tag_source(&c),
        "closeAction": saved_close_action(&c),
        "pluginChannel": plugins::PluginManager::saved_channel(&c),
        "pluginDir": app.plugins.dir().to_string_lossy(),
        "desktop": app.desktop,
        "adminUsername": auth::admin_username(&c),
        "username": c["username"],
        "cookies": {
            "ipb_member_id": c["cookies"]["ipb_member_id"],
            "ipb_pass_hash": mask("ipb_pass_hash"),
            "igneous": mask("igneous"),
            "sk": mask("sk"),
        },
    });
    for (id, summary) in app.providers.settings_summaries(app).await {
        out[id] = summary;
    }
    out
}

fn valid_theme(theme: &str) -> bool {
    matches!(
        theme,
        "system"
            | "site"
            | "eh-classic"
            | "ex-classic"
            | "nh-classic"
            | "jm-classic"
            | "modern-light"
            | "modern-dark"
            | "oled-black"
    )
}

fn saved_theme(config: &Value) -> &str {
    let theme = string(&config["theme"]);
    if valid_theme(theme) {
        theme
    } else {
        "modern-dark"
    }
}

// The desktop WebView keeps its appearance when closing to the tray revokes its login.
// Browser preferences are bound to the authenticated session, including on shared devices.
fn theme_key(desktop: bool, tls: bool, session: &str) -> String {
    if desktop {
        "ehweb_desktop_theme=".to_owned()
    } else {
        let prefix = if tls { "__Host-" } else { "" };
        format!("{prefix}ehweb_theme={session}.")
    }
}

fn session_theme<'a>(headers: &'a HeaderMap, key: &str, cfg: &'a Value) -> &'a str {
    auth::cookie(headers, key)
        .filter(|theme| valid_theme(theme))
        .unwrap_or_else(|| saved_theme(cfg))
}

#[derive(Default)]
struct Remote {
    active: Option<(u16, bool, axum_server::Handle<SocketAddr>)>,
    failure: Option<String>,
}
impl Drop for Remote {
    fn drop(&mut self) {
        if let Some((_, _, handle)) = &self.active {
            handle.shutdown();
        }
    }
}
fn router(app: &App, remote: bool, tls: bool, ssl: Option<(u64, bool)>) -> Router {
    Router::new()
        .fallback(any(dispatch))
        .with_state((app.clone(), remote, tls, ssl))
}
async fn remote_settings(app: &App, local: bool) -> Value {
    let cfg = app.config();
    let remote = app.remote.lock().await;
    let mut value = cfg["remoteAccess"].clone();
    let urls: Vec<_> = remote
        .active
        .as_ref()
        .filter(|_| local)
        .map(|(port, tls, _)| {
            if_addrs::get_if_addrs()
                .unwrap_or_default()
                .into_iter()
                .filter(|nic| !nic.is_loopback() && nic.ip().is_ipv4())
                .map(|nic| {
                    format!(
                        "{}://{}:{port}",
                        if *tls { "https" } else { "http" },
                        nic.ip()
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    merge(
        &mut value,
        json!({"running":remote.active.is_some(),"redirect":cfg["sslAccess"]["redirect"],"canManage":local,"tlsAvailable":tls_files().is_some(),
        "error":if local {remote.failure.as_deref()} else {None},"urls":urls}),
    );
    value
}
fn tls_files() -> Option<(PathBuf, PathBuf)> {
    Some((
        env::var_os("EH_TLS_CERT")?.into(),
        env::var_os("EH_TLS_KEY")?.into(),
    ))
}
async fn apply_remote(app: &App, value: Value, persist: bool, ssl_patch: Option<Value>) -> Result<()> {
    let enabled = value["enabled"].as_bool();
    let tls = value["tls"].as_bool();
    let port = value["port"]
        .as_u64()
        .and_then(|x| u16::try_from(x).ok())
        .filter(|x| *x != 0 && *x != app.local_port);
    let (Some(enabled), Some(tls), Some(port)) = (enabled, tls, port) else {
        return Err(error(400, "请输入 1–65535 之间且与本机管理端口不同的端口"));
    };
    let mut remote = app.remote.lock().await;
    let cfg = app.config();
    let ssl = ssl_patch.as_ref().unwrap_or(&cfg["sslAccess"]);
    let redirect = ssl["enabled"] == true && ssl["redirect"] == true;
    if redirect && enabled && tls {
        return Err(error(409, "自动跳转需要将远程访问协议设为 HTTP"));
    }
    let listen = enabled || redirect;
    let use_tls = tls && !redirect;
    if enabled && string(&app.config()["passwordHash"]).is_empty() {
        return Err(error(409, "请先设置访问密码"));
    }
    let same_port = listen && remote.active.as_ref().is_some_and(|(p, _, _)| *p == port);
    if same_port && remote.active.as_ref().is_some_and(|(_, t, _)| *t != use_tls) {
        return Err(error(
            409,
            "请先关闭远程访问，再在同一端口切换 HTTP / HTTPS",
        ));
    }
    let mut next = None;
    if listen && !same_port {
        let tls_config = if use_tls {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let invalid = || {
                error(
                    400,
                    "无法读取 HTTPS 证书或私钥，请检查 EH_TLS_CERT 和 EH_TLS_KEY",
                )
            };
            let (cert, key) = tls_files().ok_or_else(invalid)?;
            Some(
                axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key)
                    .await
                    .map_err(|_| invalid())?,
            )
        } else {
            None
        };
        let listener =
            std::net::TcpListener::bind(("0.0.0.0", port)).map_err(|e| match e.kind() {
                io::ErrorKind::AddrInUse => error(409, format!("端口 {port} 已被占用")),
                io::ErrorKind::PermissionDenied => error(403, format!("系统拒绝监听端口 {port}")),
                _ => e.into(),
            })?;
        listener.set_nonblocking(true)?;
        let handle = axum_server::Handle::new();
        next = Some((listener, tls_config, handle));
    }
    if persist {
        if let Some(ssl) = ssl_patch {
            app.patch(json!({"sslAccess":ssl}))?;
        } else {
            app.patch(json!({"remoteAccess":{"enabled":enabled,"tls":tls,"port":port}}))?;
        }
    }
    if !same_port && let Some((_, _, old)) = remote.active.take() {
        old.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
    }
    if let Some((listener, tls_config, handle)) = next {
        let service = router(app, true, use_tls, None).into_make_service_with_connect_info::<SocketAddr>();
        let live = handle.clone();
        tokio::spawn(async move {
            let result = if let Some(config) = tls_config {
                match axum_server::from_tcp_rustls(listener, config) {
                    Ok(server) => server.handle(live).serve(service).await,
                    Err(e) => Err(e),
                }
            } else {
                match axum_server::from_tcp(listener) {
                    Ok(server) => server.handle(live).serve(service).await,
                    Err(e) => Err(e),
                }
            };
            if let Err(e) = result {
                eprintln!("Remote listener: {e}");
            }
        });
        remote.active = Some((port, use_tls, handle));
    }
    remote.failure = None;
    Ok(())
}

async fn dispatch(
    State((app, remote, tls, ssl_listener)): State<(App, bool, bool, Option<(u64, bool)>)>,
    ConnectInfo(mut peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if app.desktop
        && !remote
        && req
            .headers()
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            != Some("127.0.0.1:32178")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let generation = ssl_listener.map(|(generation, _)| generation);
    if let Some((_, true)) = ssl_listener
        && let Some(ip) = req
            .headers()
            .get("x-real-ip")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok())
    {
        peer.set_ip(ip);
    }
    let mut result = if remote && !tls
        && let Some(response) = ssl::redirect(&app, peer.ip(), req.uri()).await
    {
        response
    } else if req.method() == Method::GET && req.uri().path() == "/api/web-revision" {
        ssl::revision(&app, generation).await
    } else if let Some(generation) = generation
        && !ssl::live(&app, generation).await
    {
        ([(header::CACHE_CONTROL, "no-store")], StatusCode::SERVICE_UNAVAILABLE).into_response()
    } else {
        handle(
            &app,
            !remote && peer.ip().to_canonical().is_loopback(),
            tls,
            generation.is_some(),
            peer,
            req,
        )
        .await
        .unwrap_or_else(|e| {
            app.record_http_error(&e);
            e.into_response()
        })
    };
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("x-frame-options", "DENY"),
    ] {
        result.headers_mut().insert(name, value.parse().unwrap());
    }
    if result.status().is_client_error() || result.status().is_server_error() {
        result
            .headers_mut()
            .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    }
    result
}

async fn gallery_comments(
    app: &App,
    site: &str,
    gid: &str,
    token: &str,
    query: &Query,
) -> Result<Value> {
    let page = q(query, "page").parse::<u64>().unwrap_or(1).clamp(1, 2000);
    app.providers.comments(app, site, gid, token, page).await
}

async fn gallery_data(app: &App, site: &str, gid: &str, token: &str, page: u64) -> Result<Value> {
    app.providers
        .gallery(app, site, gid, token, page)
        .await
        .map(models::Gallery::into_wire_value)
}

async fn handle(
    app: &App,
    local: bool,
    tls: bool,
    ssl_listener: bool,
    peer: SocketAddr,
    req: Request,
) -> Result<Response> {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path();
    let desktop_only = app.desktop && local;
    if ssl_listener && parts.method == Method::GET
        && let Some(result) = shares::public(app, path, parts.uri.query()).await?
    {
        return Ok(result);
    }
    if !path.starts_with("/api/") {
        if !matches!(parts.method, Method::GET | Method::HEAD) {
            return Ok(StatusCode::METHOD_NOT_ALLOWED.into_response());
        }
        let name = path.trim_start_matches('/');
        let name = if name.is_empty() { "index.html" } else { name };
        if name == "tray.html" && !desktop_only {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        let Some(asset) = assets::get(name) else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        if name == "index.html" {
            let body = if parts.method == Method::HEAD {
                Body::empty()
            } else {
                let html = String::from_utf8_lossy(asset.bytes());
                let session = auth::current(app, &parts.headers, peer.ip(), desktop_only, tls)?;
                match session {
                    Some(session) => {
                        let config = app.config();
                        let key = theme_key(desktop_only, tls, &session.id);
                        let theme = session_theme(&parts.headers, &key, &config);
                        let lang = saved_language(&config);
                        let site = app
                            .providers
                            .resolve_id(string(&config["defaultSite"]))
                            .filter(|id| app.providers.is_enabled(&config, id))
                            .unwrap_or_else(|| app.providers.enabled_ids(&config)[0].clone());
                        Body::from(html.replacen(
                            "<html lang=\"zh-CN\">",
                            &format!("<html lang=\"{lang}\" data-saved-theme=\"{theme}\" data-default-site=\"{site}\" data-saved-lang=\"{lang}\">"),
                            1,
                        ))
                    }
                    None if desktop_only => {
                        let config = app.config();
                        let key = theme_key(true, tls, "");
                        let theme = session_theme(&parts.headers, &key, &config);
                        Body::from(html.replacen(
                            "<html ",
                            &format!(r#"<html data-saved-theme="{theme}" "#),
                            1,
                        ))
                    }
                    None => Body::from(asset.bytes()),
                }
            };
            return Ok((
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CACHE_CONTROL, "private, no-store"),
                ],
                body,
            )
                .into_response());
        }
        let cache_control = if name == "tray.html" {
            "private, no-store"
        } else if name.ends_with(".js") || name.ends_with(".css") {
            "no-cache"
        } else {
            "public, max-age=3600"
        };
        if name != "tray.html"
            && parts
                .headers
                .get(header::IF_NONE_MATCH)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| {
                    v.split(',')
                        .any(|tag| tag.trim().trim_start_matches("W/") == asset.etag)
                })
        {
            return Ok((
                StatusCode::NOT_MODIFIED,
                [
                    (header::ETAG, asset.etag),
                    (header::CACHE_CONTROL, cache_control),
                ],
            )
                .into_response());
        }
        let accepts_gzip = parts
            .headers
            .get(header::ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.split(',').any(|p| p.trim().starts_with("gzip")));
        if accepts_gzip && let Some(gz) = asset.gzip_bytes() {
            return Ok((
                [
                    (header::CONTENT_TYPE, asset.mime),
                    (header::CACHE_CONTROL, cache_control),
                    (header::ETAG, asset.etag),
                    (header::CONTENT_ENCODING, "gzip"),
                    (header::VARY, "Accept-Encoding"),
                ],
                if parts.method == Method::HEAD {
                    Body::empty()
                } else {
                    Body::from(gz)
                },
            )
                .into_response());
        }
        return Ok((
            [
                (header::CONTENT_TYPE, asset.mime),
                (header::CACHE_CONTROL, cache_control),
                (header::ETAG, asset.etag),
            ],
            if parts.method == Method::HEAD {
                Body::empty()
            } else {
                Body::from(asset.bytes())
            },
        )
            .into_response());
    }
    let query: Query =
        url::form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let method = &parts.method;
    let headers = &parts.headers;
    if *method == Method::GET && path.starts_with("/api/plugins/") {
        let segs: Vec<_> = path.trim_end_matches('/').split('/').skip(2).collect();
        if let ["plugins", id, "assets", file] = segs.as_slice() {
            return app.plugins.serve_asset(id, file);
        }
    }
    let body = if method == Method::GET {
        Value::Null
    } else {
        if headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::trim)
            != Some("application/json")
        {
            return Err(error(415, "JSON required"));
        }
        let limit = if path == "/api/tags/dictionary/import" {
            tags::LIMIT
        } else {
            match path {
                "/api/admin/ssl" if local => 512 * 1024,
                "/api/admin/shares" => 128 * 1024,
                _ => 64 * 1024,
            }
        };
        let bytes = to_bytes(body, limit)
            .await
            .map_err(|_| error(413, "文件超过允许的大小"))?;
        if bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&bytes).map_err(|_| error(400, "JSON 格式不正确"))?
        }
    };
    let session = auth::current(app, headers, peer.ip(), desktop_only, tls)?;
    if let Some(r) = auth::route(
        app,
        &parts,
        &body,
        peer.ip(),
        tls,
        desktop_only,
        session.as_ref(),
    )
    .await?
    {
        return Ok(r);
    }
    let Some(session) = session else {
        return Err(error(401, "Unauthorized"));
    };
    let cfg = app.config();
    let segments: Vec<_> = path.trim_end_matches('/').split('/').skip(2).collect();
    let user = session.user.as_deref();
    let registered_ids = app.providers.ids();
    let user_allowed = user
        .map(|id| users::allowed_sites(&cfg, id, &registered_ids))
        .unwrap_or_else(|| registered_ids.clone());
    let allowed_sites = app.providers.allowed_enabled_sites(&cfg, &user_allowed);
    let can_dynamic_library = user
        .map(|id| users::can_use_dynamic_library(&cfg, id))
        .unwrap_or(true);
    let can_dynamic_profile = user
        .map(|id| users::can_use_dynamic_profile(&cfg, id))
        .unwrap_or(true);
    let default_site = {
        let configured = string(&cfg["defaultSite"]);
        if allowed_sites.iter().any(|s| s == configured) {
            configured.to_owned()
        } else {
            allowed_sites[0].clone()
        }
    };
    let explicit_site = app.providers.resolve_id(q(&query, "site"));
    let site_owned = explicit_site.unwrap_or_else(|| default_site.clone());
    let site = site_owned.as_str();
    if user.is_some()
        && matches!(
            segments.as_slice(),
            ["admin" | "downloads" | "rating", ..]
                | ["providers", "health" | "weights" | "order"]
                | ["providers", _, "toggle"]
                | ["providers", _, "admin", _]
                | ["ugi", "split" | "confirm"]
                | ["tags", "mine", ..]
                | ["tags", "dictionary", "update" | "import"]
        )
    {
        return Err(error(403, "仅管理员可使用此功能"));
    }
    if user.is_some()
        && matches!(
            (method, segments.as_slice()),
            (&Method::POST, ["search", "settings"])
                | (&Method::POST, ["recommendations", "settings"])
        )
    {
        return Err(error(403, "仅管理员可使用此功能"));
    }
    if user.is_some()
        && !can_dynamic_library
        && matches!(
            segments.as_slice(),
            ["search", ..]
                | ["recommendations", ..]
                | ["ugi", ..]
                | ["tags", "utd", ..]
        )
    {
        return Err(error(403, "无权访问动态资料库"));
    }
    if user.is_some()
        && !can_dynamic_profile
        && matches!(
            segments.as_slice(),
            ["profile", ..]
                | ["reading", "progress"]
                | ["preferences", "profile" | "feedback" | "visual", ..]
                | ["recommendations", "telemetry"]
        )
    {
        return Err(error(403, "无权使用独立用户画像"));
    }
    if user.is_some()
        && !allowed_sites.iter().any(|s| s == site)
        && matches!(
            segments.as_slice(),
            ["list"]
                | ["random"]
                | ["preview", _]
                | ["comments", _, _]
                | ["gallery", _, _]
                | ["page", _, _, _]
                | ["favorite", _, _]
                | ["tags", "map"]
        )
    {
        return Err(error(403, "无权访问该站点分组"));
    }
    let selected_theme = match (method, segments.as_slice()) {
        (&Method::POST, ["preferences"]) => Some(string(&body["theme"])),
        (&Method::POST, ["admin", "settings"]) => body.get("theme").map(string),
        _ => None,
    };
    if selected_theme.is_some_and(|theme| !valid_theme(theme)) {
        return Err(error(400, "Invalid theme"));
    }
    let selected_theme = selected_theme.map(str::to_owned);
    let current_theme_val = selected_theme
        .as_deref()
        .unwrap_or_else(|| {
            session_theme(headers, &theme_key(desktop_only, tls, &session.id), &cfg)
        })
        .to_owned();
    let data = match (method, segments.as_slice()) {
        (&Method::POST, ["session", "username"]) => {
            auth::set_current_username(app, user, &body)?
        }
        (&Method::POST, ["preferences"]) => json!({"theme": current_theme_val}),
        (&Method::GET, ["preferences"]) => {
            let mut prefs = json!({
                "theme": current_theme_val,
                "defaultSite": default_site,
                "allowedSites": allowed_sites,
                "language": saved_language(&cfg),
                "username": auth::account_username(&cfg, user),
                "permissions": {
                    "dynamicLibrary": can_dynamic_library,
                    "dynamicProfile": can_dynamic_profile,
                },
            });
            if user.is_none() && cfg["setupStep"].is_string() {
                prefs["setupStep"] = cfg["setupStep"].clone();
            }
            prefs
        }
        (&Method::GET, ["admin", "users"]) => users::list(&cfg, &registered_ids),
        (&Method::POST, ["admin", "users"]) => users::create(app, &body).await?,
        (&Method::POST, ["admin", "users", id, action]) => {
            users::manage(app, id, action, &body).await?
        }
        (&Method::GET, ["admin", "settings"]) => settings(app, &current_theme_val).await,
        (&Method::POST, ["admin", "settings"]) => {
            let mut patch = json!({});
            if let Some(step) = body.get("setupStep") {
                let step_str = step.as_str().unwrap_or("");
                let is_core_step = matches!(
                    step_str,
                    "remote" | "ssl" | "users" | "eh" | "downloads" | "appearance" | "window"
                        | "done"
                );
                let is_provider_step = !step_str.is_empty()
                    && (app.providers.contains(step_str)
                        || app.providers.ids().iter().any(|pid| {
                            app.providers
                                .capabilities(pid)
                                .and_then(|c| c.auth.account_group)
                                .is_some_and(|g| g == step_str)
                        }));
                if !is_core_step && !is_provider_step {
                    return Err(error(400, "Invalid setup step"));
                }
                patch["setupStep"] = step.clone();
            }
            if let Some(language) = body.get("language") {
                if !valid_language(string(language)) {
                    return Err(error(400, "语言设置无效"));
                }
                patch["language"] = language.clone();
            }
            if let Some(tag_source) = body.get("tagSource") {
                if !valid_tag_source(string(tag_source)) {
                    return Err(error(400, "词库来源设置无效"));
                }
                patch["tagSource"] = tag_source.clone();
            }
            if let Some(close_action) = body.get("closeAction") {
                if !valid_close_action(string(close_action)) {
                    return Err(error(400, "关闭窗口动作设置无效"));
                }
                patch["closeAction"] = close_action.clone();
            }
            if let Some(proxy) = body.get("proxy") {
                let proxy = string(proxy).trim();
                if !proxy.is_empty() && !matches(r"^https?://[\w.-]+(:\d+)?/?$", proxy) {
                    return Err(error(400, "Proxy must look like http://host:port"));
                }
                patch["proxy"] = json!(proxy);
            }
            if body.get("defaultSite").is_some() {
                let chosen = app
                    .providers
                    .resolve_id(string(&body["defaultSite"]))
                    .unwrap_or_else(|| "eh".to_owned());
                patch["defaultSite"] = json!(chosen);
            }
            if let Some(ch) = body.get("pluginChannel") {
                let ch = string(ch);
                if !plugins::PluginManager::valid_channel(ch) {
                    return Err(error(400, "插件频道设置无效"));
                }
                patch["pluginChannel"] = json!(ch);
            }
            if patch != json!({}) {
                app.patch(patch)?;
                app.providers.notify_config_update(app, &app.config()).await;
            }
            settings(app, &current_theme_val).await
        }
        (&Method::GET, ["admin", "plugins"]) => {
            let ch = q(&query, "channel");
            let fetch_remote = q(&query, "fetch") != "0" && q(&query, "remote") != "0";
            app.plugins
                .status(app, (!ch.is_empty()).then_some(ch), fetch_remote)
                .await
        }
        (&Method::POST, ["admin", "plugins", "channel"]) => {
            let ch = string(&body["channel"]);
            if !plugins::PluginManager::valid_channel(ch) {
                return Err(error(400, "无效的插件频道"));
            }
            app.patch(json!({ "pluginChannel": ch }))?;
            json!({
                "ok": true,
                "channel": ch,
                "branch": plugins::PluginManager::channel_branch(ch),
                "sourceUrl": plugins::PluginManager::channel_base_url(ch),
            })
        }
        (&Method::POST, ["admin", "plugins", "install"]) => {
            let id = string(&body["id"]).trim();
            let ch_raw = string(&body["channel"]);
            let ch = if ch_raw.is_empty() {
                plugins::PluginManager::saved_channel(&cfg)
            } else {
                ch_raw
            };
            app.plugins.install(app, id, ch).await?
        }
        (&Method::POST, ["admin", "plugins", "uninstall"]) => {
            let id = string(&body["id"]).trim();
            app.plugins.uninstall(app, id).await?
        }
        (&Method::POST, ["admin", "plugins", "rescan"]) => app.plugins.rescan(app),
        (&Method::GET, ["providers"]) => {
            let include_disabled = user.is_none() && q(&query, "all") == "1";
            app.providers.describe(&cfg, &allowed_sites, include_disabled)
        }
        (&Method::GET, ["providers", "health"]) => {
            json!({ "providers": app.providers.health_all(app).await })
        }
        (&Method::POST, ["providers", id, "toggle"]) => {
            let enabled = body["enabled"]
                .as_bool()
                .ok_or_else(|| error(400, "缺少 enabled 布尔值"))?;
            let result = app.providers.set_enabled(app, id, enabled)?;
            app.providers.notify_config_update(app, &app.config()).await;
            result
        }
        (&Method::POST, ["providers", "weights"]) => {
            app.providers.set_weights(app, &body["weights"])?
        }
        (&Method::POST, ["providers", "order"]) => {
            app.providers.set_order(app, &body["order"])?
        }
        (&Method::GET, ["providers", provider_id, "admin", action]) => {
            app.providers
                .admin_action(app, provider_id, action, &query, &body)
                .await?
        }
        (&Method::POST, ["providers", provider_id, "admin", action]) => {
            let mut result = app
                .providers
                .admin_action(app, provider_id, action, &query, &body)
                .await?;
            if let Some(obj) = result.as_object_mut() {
                obj.insert("settings".into(), settings(app, &current_theme_val).await);
            }
            result
        }
        (&Method::POST, ["providers", "parse-link"]) => {
            let input = string(&body["text"]).trim();
            if let Some(parsed) = app.providers.parse_link(input) {
                json!({
                    "matched": true,
                    "link": parsed,
                    "pasteKey": parsed.paste_key(),
                })
            } else {
                json!({ "matched": false })
            }
        }
        (&Method::POST, ["search", "sessions"]) => {
            let fss_req: search::FssSearchRequest = serde_json::from_value(body.clone())
                .map_err(|e| error(400, format!("搜索参数无效：{e}")))?;
            search::start_streaming_search(app, user, &allowed_sites, fss_req)?
        }
        (&Method::GET, ["search", "stream", session_id]) => {
            let user_scope = user.unwrap_or("admin");
            let sess = app
                .stream_sessions
                .get(user_scope, session_id)
                .ok_or_else(|| error(404, "搜索会话已过期或不存在"))?;
            let after_seq = headers
                .get("last-event-id")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| q(&query, "after").parse::<u64>().ok())
                .unwrap_or(0);
            return Ok(search::sse_stream_response(sess, after_seq));
        }
        (&Method::GET, ["search", "sessions", session_id, "events"]) => {
            let user_scope = user.unwrap_or("admin");
            let sess = app
                .stream_sessions
                .get(user_scope, session_id)
                .ok_or_else(|| error(404, "搜索会话已过期或不存在"))?;
            let after_seq = q(&query, "after").parse::<u64>().unwrap_or(0);
            let (status, events, last_seq, has_more) = sess.events_after(after_seq);
            json!({
                "sessionId": session_id,
                "status": status,
                "events": events,
                "lastSeq": last_seq,
                "hasMore": has_more,
            })
        }
        (&Method::GET, ["search", "sessions", session_id, "snapshot"]) => {
            let user_scope = user.unwrap_or("admin");
            let sess = app
                .stream_sessions
                .get(user_scope, session_id)
                .ok_or_else(|| error(404, "搜索会话已过期或不存在"))?;
            serde_json::to_value(sess.snapshot()).map_err(|e| error(500, e.to_string()))?
        }
        (&Method::POST, ["search", "sessions", session_id, "more"]) => {
            let user_scope = user.unwrap_or("admin");
            search::request_more_results(app, user_scope, session_id).await?
        }
        (&Method::POST, ["search", "sessions", session_id, "cancel"]) => {
            let user_scope = user.unwrap_or("admin");
            let sess = app
                .stream_sessions
                .get(user_scope, session_id)
                .ok_or_else(|| error(404, "搜索会话已过期或不存在"))?;
            let cancelled = sess.cancel();
            json!({ "ok": true, "cancelled": cancelled })
        }
        (&Method::POST, ["search", "fss"]) => {
            let fss_req: search::FssSearchRequest = serde_json::from_value(body.clone())
                .map_err(|e| error(400, format!("联邦搜索参数无效：{e}")))?;
            let resp = search::run_fss_search(app, user, &allowed_sites, fss_req).await?;
            serde_json::to_value(resp).map_err(|e| error(500, e.to_string()))?
        }
        (&Method::GET, ["search", "fss", session_id]) => {
            let user_scope = user.unwrap_or("admin");
            let resp = app
                .search_sessions
                .get_latest_session(user_scope, session_id)
                .ok_or_else(|| error(404, "搜索会话已过期或不存在"))?;
            serde_json::to_value(resp).map_err(|e| error(500, e.to_string()))?
        }
        (&Method::GET, ["search", "settings"]) => {
            let mut settings = search::saved_fss_settings(&cfg);
            settings["admissionStats"] = search::admission::stats();
            settings
        },
        (&Method::POST, ["search", "settings"]) => {
            let mut next = search::saved_fss_settings(&cfg);
            if let Some(m) = body.get("mode").and_then(Value::as_str) {
                if !matches!(m, "federated" | "legacy") {
                    return Err(error(400, "搜索模式必须为 federated 或 legacy"));
                }
                next["mode"] = json!(m);
            }
            if let Some(arr) = body.get("defaultExcludedCategories").and_then(Value::as_array) {
                let valid: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str())
                    .filter_map(search::CanonicalCategory::from_str_loose)
                    .map(|c| c.as_str().to_owned())
                    .collect();
                next["defaultExcludedCategories"] = json!(valid);
            }
            if let Some(up) = body.get("unknownCategoryPolicy").and_then(Value::as_str) {
                if !matches!(up, "include" | "exclude" | "separate") {
                    return Err(error(400, "未知分类策略无效"));
                }
                next["unknownCategoryPolicy"] = json!(up);
            }
            if let Some(policy) = body.get("admission") {
                let mut merged=next["admission"].clone();
                if let (Some(dst),Some(src))=(merged.as_object_mut(),policy.as_object()){
                    dst.extend(src.clone());
                }
                next["admission"] = search::admission::settings(&merged);
            }
            if let Some(rw) = body.get("rankingWeights")
                && let Ok(parsed) = serde_json::from_value::<search::RankingWeights>(rw.clone())
            {
                next["rankingWeights"] = json!(parsed);
            }
            if let Some(rw) = body.get("recommendationWeights")
                && let Ok(parsed) =
                    serde_json::from_value::<search::RecommendationWeights>(rw.clone())
            {
                next["recommendationWeights"] = json!(parsed);
            }
            if let Some(ex) = body.get("exploration")
                && let Ok(parsed) = serde_json::from_value::<search::ExplorationRatios>(ex.clone())
            {
                next["exploration"] = json!(parsed);
            }
            if let Some(p) = body.get("personalizationEnabled").and_then(Value::as_bool) {
                next["personalizationEnabled"] = json!(p);
            }
            if let Some(a) = body.get("decayAlpha").and_then(Value::as_f64)
                && a.is_finite()
                && (0.0..=0.75).contains(&a)
            {
                next["decayAlpha"] = json!(a);
            }
            if let Some(t) = body.get("decayTauDays").and_then(Value::as_f64)
                && t.is_finite()
                && (1.0..=365.0).contains(&t)
            {
                next["decayTauDays"] = json!(t);
            }
            if let Some(c) = body.get("maxConcurrency").and_then(Value::as_u64)
                && (1..=8).contains(&c)
            {
                next["maxConcurrency"] = json!(c);
            }
            if let Some(th) = body.get("coverMatchThreshold").and_then(Value::as_f64)
                && th.is_finite()
                && (0.50..=0.99).contains(&th)
            {
                next["coverMatchThreshold"] = json!(th);
                app.ugi.set_cover_match_threshold(th);
            }
            app.patch(json!({ "search": next }))?;
            if body.get("admission").is_some() || body.get("rankingWeights").is_some() {
                app.search_sessions.clear();
                app.stream_sessions.clear();
            }
            search::saved_fss_settings(&app.config())
        }
        (&Method::POST, ["search", "exposure"]) => {
            let enabled = search::saved_fss_settings(&cfg)["personalizationEnabled"]
                .as_bool()
                .unwrap_or(true);
            let user_scope = user.unwrap_or("admin");
            if !enabled {
                json!({ "ok": true, "recorded": 0, "enabled": false })
            } else {
                let ids: Vec<String> = body["workIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect();
                let n = app.exposure.record_impressions(user_scope, &ids)?;
                json!({ "ok": true, "recorded": n, "enabled": true })
            }
        }
        (&Method::GET, ["recommendations"]) => {
            let user_scope = user.unwrap_or("admin");
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let since_ts = q(&query, "since").parse::<u64>().unwrap_or(0);
            let mut snapshot = app.recommendations.get_snapshot(user_scope);
            let status = app.recommendations.status(user_scope, &rec_settings);
            let prof_summary = app
                .user_profiles
                .status_summary(user_scope, &rec_settings.tuning);
            let personalization_active = can_dynamic_profile
                && prof_summary.mode == search::RecommendationMode::Personalized
                && prof_summary.personalization_enabled;
            // Lightweight fast-path for background polls when snapshot hasn't changed!
            if since_ts > 0
                && let Some(ref snap) = snapshot
                && snap.generated_at <= since_ts
            {
                json!({
                    "unchanged": true,
                    "generatedAt": snap.generated_at,
                    "status": status,
                    "profileMode": if can_dynamic_profile { prof_summary.mode } else { search::RecommendationMode::General },
                    "personalizationActive": personalization_active,
                    "profileStatus": if can_dynamic_profile { Some(prof_summary) } else { None },
                })
            } else {
                let profile = app.preferences.get_profile(user_scope);
                if let Some(snap) = &mut snapshot {
                    if let Some(locked) = profile.active_locked_language() {
                        snap.items.retain(|it| {
                            let caps = app
                                .providers
                                .capabilities(&it.cluster.representative.provider_id);
                            search::preferences::cluster_matches_locked_language_with_caps(
                                &it.cluster,
                                locked,
                                caps.as_ref(),
                            )
                        });
                    }
                    let adm = search::admission::settings(&cfg["search"]["admission"]);
                    let color_on = adm["color"].as_bool().unwrap_or(true);
                    let needs_rescreen = snap.items.iter().any(|it| {
                        !search::admission::eligible(&it.cluster, &cfg)
                            || (color_on
                                && it
                                    .cluster
                                    .representative
                                    .extra
                                    .get("coverColorType")
                                    .is_none())
                    });
                    if needs_rescreen {
                        search::admission::screen_queue(app, &mut snap.items).await;
                    }
                }
                let signals = search::derive_user_signals(app, user);
                let is_cold_start = !profile.has_explicit_preferences()
                    && !signals.has_history_or_favorites
                    && prof_summary.valid_sample_count == 0;
                // If no snapshot yet and not already running, kick off progressive background fill
                if snapshot.is_none() && !app.recommendations.is_running(user_scope) {
                    let app_bg = app.clone();
                    let u_owned = user.map(ToOwned::to_owned);
                    let scope_owned = user_scope.to_owned();
                    let sites_owned = allowed_sites.clone();
                    let allow_bootstrap = can_dynamic_profile;
                    tokio::spawn(async move {
                        if allow_bootstrap {
                            let _ = search::recommendation::bootstrap_initial_profile_from_history(
                                &app_bg,
                                u_owned.as_deref(),
                                &scope_owned,
                            )
                            .await;
                        }
                        let _ = search::refresh_recommendations(
                            &app_bg,
                            u_owned.as_deref(),
                            &sites_owned,
                            search::TaskPriority::ManualRecommendation,
                        )
                        .await;
                    });
                }
                json!({
                    "snapshot": snapshot,
                    "status": status,
                    "isColdStart": is_cold_start,
                    "onboardingCompleted": profile.onboarding_completed,
                    "settings": rec_settings,
                    "profileMode": if can_dynamic_profile { prof_summary.mode } else { search::RecommendationMode::General },
                    "personalizationActive": personalization_active,
                    "profileStatus": if can_dynamic_profile { Some(prof_summary) } else { None },
                })
            }
        }
        (&Method::POST, ["recommendations", "refresh"]) => {
            let user_scope = user.unwrap_or("admin");
            let wait = q(&query, "wait") == "1" || body["wait"].as_bool() == Some(true);
            if wait {
                let snap = search::refresh_recommendations(
                    app,
                    user,
                    &allowed_sites,
                    search::TaskPriority::ManualRecommendation,
                )
                .await?;
                let rec_settings = search::saved_recommendation_settings(&cfg);
                let prof_summary = app
                    .user_profiles
                    .status_summary(user_scope, &rec_settings.tuning);
                json!({
                    "ok": true,
                    "snapshot": snap,
                    "status": app.recommendations.status(user_scope, &rec_settings),
                    "profileMode": prof_summary.mode,
                    "personalizationActive": prof_summary.mode == search::RecommendationMode::Personalized && prof_summary.personalization_enabled,
                    "profileStatus": prof_summary,
                })
            } else {
                let already = app.recommendations.is_running(user_scope);
                if !already {
                    let app_bg = app.clone();
                    let u_owned = user.map(ToOwned::to_owned);
                    let sites_owned = allowed_sites.clone();
                    tokio::spawn(async move {
                        let _ = search::refresh_recommendations(
                            &app_bg,
                            u_owned.as_deref(),
                            &sites_owned,
                            search::TaskPriority::ManualRecommendation,
                        )
                        .await;
                    });
                }
                let rec_settings = search::saved_recommendation_settings(&cfg);
                json!({
                    "ok": true,
                    "started": !already,
                    "status": app.recommendations.status(user_scope, &rec_settings),
                })
            }
        }
        (&Method::GET, ["recommendations", "settings"]) => {
            let user_scope = user.unwrap_or("admin");
            search::recommendation::settings_response(app, user_scope)
        }
        (&Method::POST, ["recommendations", "settings"]) => {
            let mut next = search::saved_recommendation_settings(&cfg);
            if let Some(v) = body.get("refreshOnStartup").and_then(Value::as_bool) {
                next.refresh_on_startup = v;
            }
            if let Some(v) = body.get("scheduleEnabled").and_then(Value::as_bool) {
                next.schedule_enabled = v;
            }
            if let Some(arr) = body.get("scheduleTimes").and_then(Value::as_array) {
                let raw: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect();
                let normalized = search::normalize_schedule_times(&raw);
                if normalized.is_empty() {
                    return Err(error(400, "请至少配置一个有效的刷新时间（HH:MM）"));
                }
                next.schedule_times = normalized;
            }
            if let Some(v) = body.get("poolSize").and_then(Value::as_u64) {
                next.tuning.queue_limit = (v as usize).clamp(next.tuning.batch_size, 1000);
                next.pool_size = next.tuning.queue_limit;
            }
            if let Some(v) = body.get("visualEnabled").and_then(Value::as_bool) {
                next.visual_enabled = v;
            }
            if let Some(v) = body.get("visualScheduleEnabled").and_then(Value::as_bool) {
                next.visual_schedule_enabled = v;
            }
            if let Some(value) = body.get("visualScheduleTimes").or_else(|| body.get("visualScheduleTime")) {
                let times = match value.as_str() {
                    Some(time) => vec![time.to_owned()],
                    None => serde_json::from_value::<Vec<String>>(value.clone())
                        .map_err(|_| error(400, "请提供视觉偏好计算时间列表"))?,
                };
                if times.is_empty() || times.len() > 12 || times.iter().any(|time| search::recommendation::parse_hhmm(time).is_none()) {
                    return Err(error(400, "请填写 1 到 12 个有效的视觉偏好计算时间（HH:MM）"));
                }
                next.visual_schedule_times = search::normalize_schedule_times(&times);
                next.visual_schedule_time = next.visual_schedule_times[0].clone();
            }
            if let Some(t_val) = body.get("tuning")
                && let Ok(mut parsed) =
                    serde_json::from_value::<search::ProfileTuningConfig>(t_val.clone())
            {
                parsed.clamp();
                next.pool_size = parsed.queue_limit;
                next.tuning = parsed;
            }
            app.patch(json!({ "recommendation": next }))?;
            search::recommendation::settings_response(app, user.unwrap_or("admin"))
        }
        (&Method::POST, ["recommendations", "telemetry"]) => {
            let user_scope = user.unwrap_or("admin");
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let batch: search::HomeTelemetryBatch = serde_json::from_value(body)
                .map_err(|e| error(400, format!("无效的推荐遥测数据：{e}")))?;
            let (settled, _) = app.user_profiles.record_home_telemetry(
                user_scope,
                batch,
                &rec_settings.tuning,
            )?;
            json!({
                "ok": true,
                "settledWindow": settled,
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
            })
        }
        (&Method::POST, ["reading", "progress"]) => {
            let user_scope = user.unwrap_or("admin");
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let site_hint = body["site"].as_str().map(ToOwned::to_owned);
            let gid_hint = body["gid"].as_str().map(ToOwned::to_owned);
            let title_hint = body["title"].as_str().map(ToOwned::to_owned);
            let cover_url_hint = body["coverUrl"].as_str().map(ToOwned::to_owned);
            let mut ev: search::ReadingProgressEvent = serde_json::from_value(body)
                .map_err(|e| error(400, format!("无效的阅读行为数据：{e}")))?;
            let (clean_tags, _) = search::sanitize_tag_list(&ev.tags);
            ev.tags = clean_tags;
            if ev.work_id.trim().is_empty()
                && let (Some(s), Some(g)) = (site_hint.as_deref(), gid_hint.as_deref())
            {
                ev.work_id = app
                    .ugi
                    .lookup_work_id(s, g)
                    .unwrap_or_else(|| format!("{s}:{g}"));
            }
            if ev.work_id.trim().is_empty() {
                return Err(error(400, "缺少作品标识"));
            }
            // Attach cached FP16 cover embedding automatically if available (zero duplicate inference!)
            if ev.embedding.is_none()
                && let Some(ref curl) = cover_url_hint
            {
                let cid = gallery_index::cover_url_key(curl);
                if let Some(cached) = app.cache_mgr.get_visual_embedding(
                    &cid,
                    visual::DINOV2_MODEL_VERSION,
                    visual::DINOV2_PREPROCESS_VERSION,
                    false,
                ) {
                    ev.embedding = Some(cached.vector);
                }
            }
            let wid_for_meta = ev.work_id.clone();
            let (outcome, _) =
                app.user_profiles
                    .record_reading_progress(user_scope, ev, &rec_settings.tuning)?;
            app.user_profiles.annotate_work_metadata(
                user_scope,
                &wid_for_meta,
                title_hint.as_deref(),
                site_hint.as_deref(),
            );
            json!({
                "ok": true,
                "outcome": outcome,
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
            })
        }
        (&Method::POST, ["profile", "feedback"]) => {
            let user_scope = user.unwrap_or("admin");
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let title_hint = body["title"].as_str().map(ToOwned::to_owned);
            let site_hint = body["site"].as_str().map(ToOwned::to_owned);
            let mut ev: search::ExplicitFeedbackEvent = serde_json::from_value(body)
                .map_err(|e| error(400, format!("无效的用户反馈数据：{e}")))?;
            let (clean_tags, _) = search::sanitize_tag_list(&ev.tags);
            ev.tags = clean_tags;
            let wid_for_meta = ev.work_id.clone();
            let _ = app
                .user_profiles
                .record_explicit_feedback(user_scope, ev, &rec_settings.tuning)?;
            app.user_profiles.annotate_work_metadata(
                user_scope,
                &wid_for_meta,
                title_hint.as_deref(),
                site_hint.as_deref(),
            );
            json!({
                "ok": true,
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
            })
        }
        (&Method::GET, ["profile", "visualization"]) => {
            let user_scope = user.unwrap_or("admin");
            let lang_param = q(&query, "lang");
            let ui_lang = if valid_language(lang_param) {
                lang_param
            } else {
                saved_language(&cfg)
            };
            let force_refit = q(&query, "refit") == "1";
            let eh_dict = tags::current(app);
            let viz = app.user_profiles.visualization_with_dict(
                user_scope,
                &app.utd,
                eh_dict.as_deref(),
                &app.ugi,
                ui_lang,
                force_refit,
            )?;
            serde_json::to_value(viz).map_err(|e| error(500, e.to_string()))?
        }
        (&Method::POST, ["profile", "repair-tags"]) => {
            let user_scope = user.unwrap_or("admin");
            let lang_param = q(&query, "lang");
            let ui_lang = if valid_language(lang_param) {
                lang_param
            } else {
                saved_language(&cfg)
            };
            let report = search::history_import::repair_user_profile_tags(
                app,
                user,
                user_scope,
                &allowed_sites,
            )
            .await?;
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let eh_dict = tags::current(app);
            let viz = app.user_profiles.visualization_with_dict(
                user_scope,
                &app.utd,
                eh_dict.as_deref(),
                &app.ugi,
                ui_lang,
                false,
            )?;
            json!({
                "ok": true,
                "report": report,
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
                "visualization": viz,
            })
        }
        (&Method::POST, ["profile", "history-import", "start"]) => {
            let user_scope = user.unwrap_or("admin");
            let hist_val = match user {
                Some(id) => users::read_record(app, id, "history", json!({"entries": []}))?,
                None => app.history.lock().unwrap().clone(),
            };
            let raw_entries = hist_val["entries"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let allowed_opt = user.map(|_| allowed_sites.clone());
            let st = app.history_import.start(
                app.clone(),
                user_scope,
                raw_entries,
                allowed_opt,
            )?;
            json!({
                "ok": true,
                "task": st,
            })
        }
        (&Method::GET, ["profile", "history-import", "status"]) => {
            let user_scope = user.unwrap_or("admin");
            let st = app.history_import.status(user_scope);
            json!({
                "ok": true,
                "task": st,
            })
        }
        (&Method::POST, ["profile", "history-import", "pause"]) => {
            let user_scope = user.unwrap_or("admin");
            let st = app.history_import.pause(user_scope)?;
            json!({
                "ok": true,
                "task": st,
            })
        }
        (&Method::POST, ["profile", "history-import", "resume"]) => {
            let user_scope = user.unwrap_or("admin");
            let st = app.history_import.resume(app.clone(), user_scope)?;
            json!({
                "ok": true,
                "task": st,
            })
        }
        (&Method::POST, ["profile", "history-import", "cancel"]) => {
            let user_scope = user.unwrap_or("admin");
            let st = app.history_import.cancel(user_scope)?;
            json!({
                "ok": true,
                "task": st,
            })
        }
        (&Method::POST, ["profile", "history-import", "retry-failed"]) => {
            let user_scope = user.unwrap_or("admin");
            let st = app.history_import.retry_failed(app.clone(), user_scope)?;
            json!({
                "ok": true,
                "task": st,
            })
        }
        (&Method::POST, ["profile", "rebuild"]) => {
            let user_scope = user.unwrap_or("admin");
            let lang_param = q(&query, "lang");
            let ui_lang = if valid_language(lang_param) {
                lang_param
            } else {
                saved_language(&cfg)
            };
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let _ = app
                .user_profiles
                .rebuild_profile_from_existing_samples(user_scope, &rec_settings.tuning)?;
            let eh_dict = tags::current(app);
            let viz = app.user_profiles.visualization_with_dict(
                user_scope,
                &app.utd,
                eh_dict.as_deref(),
                &app.ugi,
                ui_lang,
                false,
            )?;
            json!({
                "ok": true,
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
                "visualization": viz,
            })
        }
        (&Method::POST, ["profile", "rebuild-from-history"]) => {
            // Non-blocking compatibility alias -> starts incremental background history import
            let user_scope = user.unwrap_or("admin");
            let hist_val = match user {
                Some(id) => users::read_record(app, id, "history", json!({"entries": []}))?,
                None => app.history.lock().unwrap().clone(),
            };
            let raw_entries = hist_val["entries"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let allowed_opt = user.map(|_| allowed_sites.clone());
            let st = app.history_import.start(
                app.clone(),
                user_scope,
                raw_entries,
                allowed_opt,
            )?;
            let rec_settings = search::saved_recommendation_settings(&cfg);
            json!({
                "ok": true,
                "async": true,
                "task": st,
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
            })
        }
        (&Method::GET, ["profile", "status"]) => {
            let user_scope = user.unwrap_or("admin");
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let qs = app.recommendations.get_queue_state(user_scope);
            json!({
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
                "visualModel": app.visual.status(),
                "queueState": {
                    "pendingHits": qs.pending_hit_buffer.len(),
                    "totalBatches": qs.total_batches_published,
                    "totalPopped": qs.total_popped,
                    "lastRoundRequests": qs.last_round_requests,
                    "lastRoundHitRate": qs.last_round_hit_rate,
                    "lastRoundDupRate": qs.last_round_dup_rate,
                },
            })
        }
        (&Method::GET, ["profile", "export"]) => {
            let user_scope = user.unwrap_or("admin");
            let json_str = app.user_profiles.export_json(user_scope)?;
            json!({
                "ok": true,
                "filename": format!("eh-web-profile-{user_scope}.json"),
                "profile": serde_json::from_str::<Value>(&json_str).unwrap_or(json!({})),
            })
        }
        (&Method::POST, ["profile", "recalibrate"]) => {
            let user_scope = user.unwrap_or("admin");
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let deep = body["deep"].as_bool().unwrap_or(true);
            let _ = app.user_profiles.recalibrate_now(user_scope, deep)?;
            json!({
                "ok": true,
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
            })
        }
        (&Method::POST, ["profile", "reset"]) => {
            let user_scope = user.unwrap_or("admin");
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let _ = app.user_profiles.reset_profile(user_scope)?;
            json!({
                "ok": true,
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
            })
        }
        (&Method::POST, ["profile", "toggle"]) => {
            let user_scope = user.unwrap_or("admin");
            let rec_settings = search::saved_recommendation_settings(&cfg);
            let enabled = body["enabled"].as_bool().unwrap_or(true);
            let _ = app
                .user_profiles
                .set_personalization_enabled(user_scope, enabled)?;
            json!({
                "ok": true,
                "profile": app.user_profiles.status_summary(user_scope, &rec_settings.tuning),
            })
        }
        (&Method::GET, ["visual", "model"]) => {
            json!(app.visual.status())
        }
        (&Method::POST, ["visual", "model", "download"]) => {
            if user.is_some() {
                return Err(error(403, "仅管理员可下载视觉模型"));
            }
            let st = app.visual
                .download_model_and_runtime(string(&cfg["proxy"]))
                .await?;
            json!({ "ok": true, "model": st })
        }
        (&Method::POST, ["visual", "model", "delete"]) => {
            if user.is_some() {
                return Err(error(403, "仅管理员可删除视觉模型"));
            }
            let st = app.visual.delete_model()?;
            json!({ "ok": true, "model": st })
        }
        (&Method::POST, ["visual", "model", "unload"]) => {
            if user.is_some() {
                return Err(error(403, "仅管理员可释放视觉模型内存"));
            }
            let unloaded = app.visual.unload();
            json!({ "ok": true, "unloaded": unloaded, "model": app.visual.status() })
        }
        (&Method::POST, ["visual", "compute-now"]) => {
            if user.is_some() {
                return Err(error(403, "仅管理员可手动触发视觉偏好计算"));
            }
            let wait = q(&query, "wait") == "1" || body["wait"].as_bool() == Some(true);
            if wait {
                let st = search::recommendation::run_daily_visual_preference_computation(
                    app,
                    search::TaskPriority::ManualRecommendation,
                )
                .await?;
                json!({ "ok": true, "visualStatus": st })
            } else {
                let app_bg = app.clone();
                tokio::spawn(async move {
                    let _ = search::recommendation::run_daily_visual_preference_computation(
                        &app_bg,
                        search::TaskPriority::ManualRecommendation,
                    )
                    .await;
                });
                let rec_settings = search::saved_recommendation_settings(&cfg);
                json!({
                    "ok": true,
                    "started": true,
                    "visualStatus": app.recommendations.visual_status(&rec_settings),
                })
            }
        }
        (&Method::GET, ["preferences", "profile"]) => {
            let user_scope = user.unwrap_or("admin");
            let profile = app.preferences.get_profile(user_scope);
            let (vis_bytes, vis_count) = app.cache_mgr.visual_embedding_stats();
            json!({
                "profile": profile,
                "visualModelAvailable": app.preferences.visual_model_available(),
                "visualModelName": app.preferences.visual_model_name(),
                "visualCacheBytes": vis_bytes,
                "visualEmbeddingCount": vis_count,
                "modelWeightsBytes": app.preferences.model_weights_bytes(),
            })
        }
        (&Method::POST, ["preferences", "profile"]) => {
            let user_scope = user.unwrap_or("admin");
            let incoming: search::UserPreferenceProfile =
                serde_json::from_value(body.clone())
                    .map_err(|e| error(400, format!("偏好配置无效：{e}")))?;
            let saved = app.preferences.save_profile(user_scope, incoming)?;
            json!({ "ok": true, "profile": saved })
        }
        (&Method::POST, ["preferences", "feedback"]) => {
            let user_scope = user.unwrap_or("admin");
            let saved = app.preferences.apply_feedback(
                user_scope,
                string(&body["kind"]),
                string(&body["value"]),
                string(&body["action"]),
            )?;
            json!({ "ok": true, "profile": saved })
        }
        (&Method::POST, ["preferences", "visual", "clear"]) => {
            let user_scope = user.unwrap_or("admin");
            let scope = if user.is_none() && body["all"].as_bool() == Some(true) {
                None
            } else {
                Some(user_scope)
            };
            app.preferences.clear_user_visual_preferences(scope)?;
            // Ordinary users ONLY clear their own visual preferences and NEVER wipe shared embeddings!
            let dropped_emb = if user.is_none() {
                app.cache_mgr.invalidate_visual_embeddings(None)
            } else {
                0
            };
            let (vis_bytes, _) = app.cache_mgr.visual_embedding_stats();
            json!({
                "ok": true,
                "visualCacheBytes": vis_bytes,
                "droppedEmbeddings": dropped_emb,
            })
        }
        (&Method::POST, ["search", "exposure", "clear"]) => {
            let user_scope = user.unwrap_or("admin");
            let scope = if user.is_none() && body["all"].as_bool() == Some(true) {
                None
            } else {
                Some(user_scope)
            };
            app.exposure.clear(scope)?;
            json!({ "ok": true })
        }
        (&Method::GET, ["ugi", "stats"]) => {
            serde_json::to_value(app.ugi.stats()).map_err(|e| error(500, e.to_string()))?
        }
        (&Method::GET, ["ugi", "work", work_id]) => app
            .ugi
            .get_work(work_id)
            .ok_or_else(|| error(404, "未找到对应 Work 记录"))?,
        (&Method::POST, ["ugi", "split"]) => {
            let pid = string(&body["providerId"]);
            let nid = string(&body["nativeId"]);
            if pid.is_empty() || nid.is_empty() {
                return Err(error(400, "缺少 providerId 或 nativeId"));
            }
            let new_wid = app.ugi.split_gallery(pid, nid)?;
            json!({ "ok": true, "workId": new_wid })
        }
        (&Method::POST, ["ugi", "confirm"]) => {
            let pa = string(&body["providerA"]);
            let na = string(&body["nativeA"]);
            let pb = string(&body["providerB"]);
            let nb = string(&body["nativeB"]);
            if pa.is_empty() || na.is_empty() || pb.is_empty() || nb.is_empty() {
                return Err(error(400, "缺少需要关联的作品标识"));
            }
            let wid = app.ugi.confirm_same_work(pa, na, pb, nb)?;
            json!({ "ok": true, "workId": wid })
        }
        (&Method::GET, ["search", "federated"]) => {
            let requested: Vec<String> = {
                let raw_list = q(&query, "providers");
                if raw_list.is_empty() {
                    allowed_sites.clone()
                } else {
                    raw_list
                        .split(',')
                        .map(str::trim)
                        .filter(|s| allowed_sites.iter().any(|a| a == s))
                        .map(ToOwned::to_owned)
                        .collect()
                }
            };
            let cursor = search::FederatedCursor::decode(q(&query, "cursor")).unwrap_or_default();
            let timeout_ms = q(&query, "timeoutMs")
                .parse::<u64>()
                .unwrap_or(12_000)
                .clamp(1_000, 30_000);
            let dedup = q(&query, "dedup") != "0";
            let mut sq = models::SearchQuery::from_raw(query.clone());
            if sq.text.is_empty() {
                sq.text = q(&query, "q").to_owned();
            }
            let norm = search::NormalizedQuery::from_search_query(site, &sq);
            let resp = search::search_federated(
                app,
                search::FederatedRequest {
                    query: norm,
                    providers: requested,
                    cursor,
                    timeout: std::time::Duration::from_millis(timeout_ms),
                    wrrf: search::WrrfConfig {
                        deduplicate_titles: dedup,
                        ..Default::default()
                    },
                },
            )
            .await;
            serde_json::to_value(resp).map_err(|e| error(500, e.to_string()))?
        }
        (&Method::POST, ["admin", "username"]) => auth::set_admin_username(app, &body)?,
        (&Method::GET, ["admin", "sessions"]) => auth::list(app, &session.id),
        (&Method::GET, ["admin", "session-timeout"]) => auth::timeout_settings(&cfg),
        (&Method::POST, ["admin", "session-timeout"]) => auth::set_timeout(app, &body)?,
        (&Method::POST, ["admin", "sessions", id]) => {
            auth::revoke(app, id)?;
            let current = *id == session.id;
            let mut res = response(json!({"current":current}));
            if current {
                auth::clear(&mut res, tls);
            }
            return Ok(res);
        }
        (&Method::POST, ["admin", "retained-sessions", id]) => {
            auth::revoke_retained(app, id)?;
            json!({"ok":true})
        }
        (&Method::GET, ["admin", "remote-access"]) => remote_settings(app, local).await,
        (&Method::GET, ["admin", "ssl"]) => ssl::settings(app, local).await,
        (&Method::POST, ["admin", "ssl"]) => {
            if !local {
                return Err(error(403, "请在服务所在电脑的本机页面修改 SSL 设置"));
            }
            ssl::apply(app, &body, true).await?;
            ssl::settings(app, local).await
        }
        (&Method::POST, ["shares"]) => shares::create(app, &body).await?,
        (&Method::GET, ["admin", "shares"]) => shares::list(app).await?,
        (&Method::POST, ["admin", "shares"]) => shares::manage(app, &body).await?,
        (&Method::POST, ["admin", "remote-access"]) => {
            if !local {
                return Err(error(403, "请在服务所在电脑的本机页面修改远程访问设置"));
            }
            {
                let _guard = app.ssl.lock().await;
                apply_remote(app, body, true, None).await?;
            }
            remote_settings(app, local).await
        }
        (&Method::GET, ["admin", "downloads"]) => {
            let dir = string(&cfg["downloadDirectory"]);
            let mut value = cfg["downloads"].clone();
            merge(
                &mut value,
                json!({"canManage":local,"configured":!dir.is_empty(),"directory":if local {Some(dir)} else {None}}),
            );
            value
        }
        (&Method::POST, ["admin", "downloads"]) => downloads::settings(app, local, &body)?,
        (&Method::GET, ["reader-settings"]) => cfg["reader"].clone(),
        (&Method::GET, ["history"]) => {
            let hist_site = q(&query, "site");
            if user.is_some()
                && !hist_site.is_empty()
                && !allowed_sites.iter().any(|s| s == hist_site)
            {
                return Err(error(403, "无权访问该站点分组"));
            }
            if user.is_none()
                && !hist_site.is_empty()
                && !query.contains_key("gid")
                && !query.contains_key("token")
                && app.providers.contains(hist_site)
            {
                let cloud = app.providers.cloud_history(app, hist_site).await;
                if !cloud.is_empty() {
                    history::entries_with_cloud(app, &query, cloud)
                } else {
                    history::entries(app, user, &query)?
                }
            } else {
                let mut res = history::entries(app, user, &query)?;
                if user.is_some()
                    && let Some(arr) = res.as_array_mut()
                {
                    arr.retain(|e| {
                        let s = string(&e["site"]);
                        allowed_sites.iter().any(|a| a == s)
                    });
                }
                res
            }
        }
        (&Method::POST, ["history"]) => {
            if user.is_some()
                && let Some(arr) = body["entries"].as_array()
                && arr.iter().any(|e| {
                    let s = string(&e["site"]);
                    !s.is_empty() && !allowed_sites.iter().any(|a| a == s)
                })
            {
                return Err(error(403, "无权写入该站点分组的阅读历史"));
            }
            history::store(app, user, &body)?
        }
        (&Method::POST, ["history", "remove"]) => history::remove(app, user, &body)?,
        (&Method::GET, ["search-history"]) => {
            let bucket_site = if user.is_none() && !q(&query, "site").is_empty() {
                q(&query, "site")
            } else {
                site
            };
            history::search_entries(app, user, bucket_site)?
        }
        (&Method::POST, ["search-history"]) => {
            let bucket_site = if user.is_none() && !q(&query, "site").is_empty() {
                q(&query, "site")
            } else {
                site
            };
            history::store_search(app, user, bucket_site, &body)?
        }
        (&Method::POST, ["search-history", "remove"]) => {
            let bucket_site = if user.is_none() && !q(&query, "site").is_empty() {
                q(&query, "site")
            } else {
                site
            };
            history::remove_search(app, user, bucket_site, &body)?
        }
        (&Method::POST, ["search-history", "clear"]) => history::clear_search(app, user)?,
        (&Method::GET, ["admin", "history-settings"]) => history::settings(app),
        (&Method::POST, ["admin", "history-settings"]) => history::set_limit(app, &body)?,
        (&Method::POST, ["admin", "reader-settings"]) => {
            let preload = body["preload"].as_u64().filter(|n| *n <= 100);
            if preload.is_none() || width(body["resolution"].as_u64()).is_none() {
                return Err(error(400, "阅读器设置无效"));
            }
            let value = json!({"preload":body["preload"],"resolution":body["resolution"]});
            app.patch(json!({"reader":value}))?;
            value
        }
        (&Method::GET, ["admin", "cache"]) => cache::status(app),
        (&Method::POST, ["admin", "cache"]) => {
            let max_mb = body["maxMb"]
                .as_u64()
                .ok_or_else(|| error(400, "缓存大小无效"))?;
            cache::set_max_mb(app, max_mb)?
        }
        (&Method::POST, ["admin", "cache", "clear"]) => cache::clear(app)?,
        (&Method::POST, ["admin", "cache", "clear-ugi"]) => cache::clear_ugi(app)?,
        (&Method::GET, ["cache", "pages"]) => {
            let ch = q(&query, "chapter").trim();
            cache::list_pages(app, q(&query, "title"), (!ch.is_empty()).then_some(ch))
        }
        (&Method::GET, ["cache", "page"]) => return cache::page_response(app, &query).await,
        (&Method::GET, ["downloads"]) => downloads::list(app),
        (&Method::GET, ["downloads", "verify"]) => {
            downloads::verify(
                app,
                q(&query, "id"),
                site,
                q(&query, "gid"),
                q(&query, "token"),
                q(&query, "title"),
            )
            .await?
        }
        (&Method::GET, ["downloads", "local", id, "detail"]) => {
            downloads::local_detail(app, id).await?
        }
        (&Method::GET, ["downloads", "local", id, "progress"]) => {
            downloads::local_progress(app, id, q(&query, "chapter")).await?
        }
        (&Method::GET, ["downloads", "local", id, page]) => {
            return downloads::local_page(
                app,
                id,
                page.parse().unwrap_or(0),
                q(&query, "chapter"),
            )
            .await;
        }
        (&Method::POST, ["downloads"]) => {
            return Ok((
                StatusCode::ACCEPTED,
                axum::Json(downloads::enqueue(app, site, &body)?),
            )
                .into_response());
        }
        (&Method::POST, ["downloads", "clear"]) => downloads::clear(app, None)?,
        (&Method::POST, ["downloads", id]) => downloads::change(app, id, string(&body["action"]))?,
        (&Method::GET, ["admin", "status"]) => providers::eh::client::status(app).await,
        (&Method::POST, ["admin", "login"]) => {
            let (username, password) = (string(&body["username"]), string(&body["password"]));
            if username.is_empty() || password.is_empty() {
                return Err(error(400, "Username and password required"));
            }
            let member = providers::eh::client::login(app, username, password).await?;
            json!({"ok":true,"memberId":member,"ex":providers::eh::client::refresh(app).await,"settings":settings(app, &current_theme_val).await})
        }
        (&Method::POST, ["admin", "cookies"]) => {
            providers::eh::client::set_cookies(app, &body)?;
            let ex = if string(&body["igneous"]).is_empty() {
                providers::eh::client::refresh(app).await
            } else {
                Value::Null
            };
            json!({"ok":true,"ex":ex,"settings":settings(app, &current_theme_val).await})
        }
        (&Method::POST, ["admin", "refresh-ex"]) => {
            json!({"ok":true,"ex":providers::eh::client::refresh(app).await,"settings":settings(app, &current_theme_val).await})
        }
        (&Method::POST, ["admin", "logout"]) => {
            app.patch(json!({"cookies":cookies(),"username":""}))?;
            json!({"ok":true,"settings":settings(app, &current_theme_val).await})
        }
        (&Method::GET, ["admin", plugin_id, action])
            if app.providers.get(plugin_id).is_some_and(|p| !p.is_builtin()) =>
        {
            app.providers
                .admin_action(app, plugin_id, action, &query, &body)
                .await?
        }
        (&Method::POST, ["admin", plugin_id, action])
            if app.providers.get(plugin_id).is_some_and(|p| !p.is_builtin()) =>
        {
            let mut result = app
                .providers
                .admin_action(app, plugin_id, action, &query, &body)
                .await?;
            if let Some(obj) = result.as_object_mut() {
                obj.insert("settings".into(), settings(app, &current_theme_val).await);
            }
            result
        }
        (&Method::GET, ["favorites", "unified"]) => {
            if let Some(id) = user {
                users::all_favorites(app, id, &allowed_sites)?
            } else {
                json!({ "admin": true, "galleries": [], "total": 0 })
            }
        }
        (&Method::GET, ["list"]) => {
            let mut data = if let Some(id) = user.filter(|_| q(&query, "type") == "favorites") {
                users::favorites(app, id, site)?
            } else if user.is_some()
                && q(&query, "type") == "watched"
                && app
                    .providers
                    .capabilities(site)
                    .is_some_and(|c| c.subscription.admin_only)
            {
                return Err(error(403, "仅管理员可查看站点订阅"));
            } else {
                let sq = models::SearchQuery::from_raw(query);
                search::execute_planned_search(app, site, &sq, site)
                    .await?
                    .to_wire_value()
            };
            if user.is_none() {
                downloads::annotate_list(app, &mut data);
            }
            data
        }
        (&Method::GET, ["random"]) => app.providers.random(app, site).await?,
        (&Method::GET, ["preview", gid]) => {
            let card = app
                .providers
                .preview(app, site, gid, &query)
                .await?
                .to_wire_value();
            let mut list = json!({"galleries": [card]});
            if user.is_none() {
                downloads::annotate_list(app, &mut list);
            }
            list["galleries"][0].take()
        }
        (&Method::POST, ["rating", gid, token]) => {
            app.providers.rate(app, site, gid, token, &body).await?
        }
        (&Method::GET, ["comments", gid, token]) => {
            gallery_comments(app, site, gid, token, &query).await?
        }
        (&Method::GET, ["gallery", gid, token]) => {
            let mut data =
                gallery_data(app, site, gid, token, q(&query, "p").parse().unwrap_or(0)).await?;
            if let Some(id) = user {
                data["favorited"] = json!(users::is_favorite(app, id, site, gid, token)?);
                data["favoriteName"] = Value::Null;
            }
            data
        }
        (&Method::GET, ["tags", "dictionary"]) => tags::status(app).await,
        (&Method::POST, ["tags", "dictionary", "update"]) => tags::download(app).await?,
        (&Method::POST, ["tags", "dictionary", "import"]) => tags::install(app, body).await?,
        (&Method::GET, ["tags", "utd", "status"]) => app.utd.status_json(),
        (&Method::GET, ["tags", "utd", "check"]) => {
            let client = app.utd_client()?;
            app.utd.check_remote_version(&client, None).await?
        }
        (&Method::GET, ["tags", "utd", "resolve"]) => {
            let src = q(&query, "from");
            let dst = q(&query, "to");
            let text = q(&query, "q");
            let src_site = if src.is_empty() { "auto" } else { src };
            let dst_site = if dst.is_empty() { site } else { dst };
            serde_json::to_value(app.utd.resolve(src_site, dst_site, text))
                .map_err(|e| error(500, e.to_string()))?
        }
        (&Method::GET, ["tags", "utd", "plan"]) => {
            let target = q(&query, "to");
            let target_site = if target.is_empty() { site } else { target };
            let text = q(&query, "q");
            let Some(caps) = app.providers.capabilities(target_site) else {
                return Err(error(404, "未找到目标站点"));
            };
            let plan = search::plan_query(&app.utd, target_site, &caps.search, text, site)?;
            serde_json::to_value(plan).map_err(|e| error(500, e.to_string()))?
        }
        (&Method::GET, ["tags", "suggest"]) => tags::suggest(app, q(&query, "q")),
        (&Method::GET, ["tags", "search-labels"]) => tags::search_labels(app, q(&query, "q")),
        (&Method::GET, ["tags", "map"]) => {
            tags::map_query(
                app,
                q(&query, "from"),
                site,
                q(&query, "q"),
                q(&query, "countries"),
            )
            .await
        }
        (&Method::GET, ["tags", "mine"]) => {
            app.providers
                .my_tags(app, site, q(&query, "set"), None)
                .await?
        }
        (&Method::POST, ["tags", "mine"]) => {
            app.providers
                .my_tags(app, site, q(&query, "set"), Some(&body))
                .await?
        }
        (&Method::GET, ["page", gid, token, page]) => {
            let _hp = app.priority.enter_high_priority();
            app.providers
                .page(app, site, gid, token, page, &query)
                .await?
                .into_wire_value()
        }
        (&Method::GET, ["favorite", gid, token]) => {
            if let Some(id) = user {
                json!({"favorited":users::is_favorite(app, id, site, gid, token)?})
            } else {
                app.providers.favorite(app, site, gid, token, None).await?
            }
        }
        (&Method::POST, ["favorite", gid, token]) => {
            if let Some(id) = user {
                users::favorite(app, id, site, gid, token, &body).await?
            } else {
                app.providers
                    .favorite(app, site, gid, token, Some(&body))
                    .await?
            }
        }
        (&Method::GET, ["img"]) => {
            let _hp = app.priority.enter_high_priority();
            return providers::eh::client::image_response(app, &query).await;
        }
        _ => return Err(error(404, "Not found")),
    };
    let mut res = response(data);
    if let Some(theme) = selected_theme {
        let key = theme_key(desktop_only, tls, &session.id);
        let secure = if tls { "; Secure" } else { "" };
        let cookie = format!(
            "{key}{theme}; Path=/; HttpOnly; SameSite=Strict; Max-Age=34560000{secure}"
        );
        res.headers_mut()
            .insert(header::SET_COOKIE, cookie.parse().unwrap());
    }
    res.headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    Ok(res)
}

fn compare_semver(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |s: &str| -> Vec<u64> {
        let core = s.trim().trim_start_matches(['v', 'V']);
        let core = core.split(['-', '+']).next().unwrap_or("");
        core.split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let va = parse(a);
    let vb = parse(b);
    let len = va.len().max(vb.len());
    for i in 0..len {
        let ord = va.get(i).copied().unwrap_or(0).cmp(&vb.get(i).copied().unwrap_or(0));
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    std::cmp::Ordering::Equal
}

#[derive(Clone)]
pub struct DesktopControl {
    app: App,
}

impl DesktopControl {
    pub fn minimize_to_tray(&self) -> bool {
        let cfg = self.app.config();
        saved_close_action(&cfg) == "tray"
    }

    pub fn language(&self) -> String {
        let cfg = self.app.config();
        saved_language(&cfg).to_owned()
    }

    pub fn lock_desktop(&self) -> bool {
        auth::revoke_desktop_sessions(&self.app).unwrap_or(false)
    }

    pub fn revoke_all_sessions(&self) -> usize {
        auth::revoke_all_sessions(&self.app).unwrap_or(0)
    }

    pub fn clear_all_shares(&self) -> usize {
        shares::clear_all(&self.app).unwrap_or(0)
    }

    pub fn clear_cache(&self) -> Result<Value> {
        cache::clear(&self.app)
    }

    pub fn register_test_provider<P: providers::traits::Provider + 'static>(&self, provider: P) {
        self.app.providers.register(provider);
    }

    pub fn tray_snapshot(&self) -> Value {
        let cfg = self.app.config();
        let (remote_running, remote_port, remote_error) = self
            .app
            .remote
            .try_lock()
            .map(|r| {
                (
                    r.active.is_some(),
                    r.active.as_ref().map(|(port, _, _)| *port),
                    r.failure.clone(),
                )
            })
            .unwrap_or((false, None, None));
        let (ssl_running, ssl_port, ssl_error) = self
            .app
            .ssl
            .try_lock()
            .map(|s| s.tray_info())
            .unwrap_or((false, None, None));

        let mut errors: Vec<Value> = self
            .app
            .recent_errors
            .lock()
            .unwrap()
            .iter()
            .take(5)
            .map(|(ts, msg)| json!({"time": ts, "message": msg}))
            .collect();
        if let Some(err) = &remote_error {
            errors.insert(0, json!({"time": now(), "message": format!("HTTP: {err}")}));
        }
        if let Some(err) = &ssl_error {
            errors.insert(0, json!({"time": now(), "message": format!("SSL: {err}")}));
        }
        errors.truncate(5);

        let mut warnings: Vec<Value> = self
            .app
            .recent_warnings
            .lock()
            .unwrap()
            .iter()
            .take(5)
            .map(|(ts, msg)| json!({"time": ts, "message": msg}))
            .collect();
        if let Some(prev) = self.app.version_warning.lock().unwrap().as_ref() {
            warnings.insert(
                0,
                json!({"time": self.app.started_at, "message": format!("数据版本高于当前应用 (v{prev})")}),
            );
        }
        warnings.truncate(5);

        let state = if remote_error.is_some() || ssl_error.is_some() {
            "error"
        } else if !warnings.is_empty() || !errors.is_empty() {
            "warning"
        } else {
            "running"
        };

        let uptime_sec = now().saturating_sub(self.app.started_at) / 1000;
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "language": saved_language(&cfg),
            "theme": saved_theme(&cfg),
            "site": self
                .app
                .providers
                .resolve_id(string(&cfg["defaultSite"]))
                .unwrap_or_else(|| "eh".to_owned()),
            "status": {
                "state": state,
                "localPort": self.app.local_port,
                "remoteEnabled": cfg["remoteAccess"]["enabled"] == true,
                "remoteRunning": remote_running,
                "remotePort": remote_port.or_else(|| cfg["remoteAccess"]["port"].as_u64().map(|p| p as u16)),
                "sslEnabled": cfg["sslAccess"]["enabled"] == true,
                "sslRunning": ssl_running,
                "sslPort": ssl_port.or_else(|| cfg["sslAccess"]["port"].as_u64().map(|p| p as u16)),
                "activeSessions": auth::active_session_count(&cfg),
                "shareCount": shares::count(&cfg),
                "uptimeSec": uptime_sec,
                "recentErrors": errors,
                "recentWarnings": warnings,
            },
            "cache": cache::status(&self.app),
        })
    }
}

pub async fn serve<F: std::future::Future<Output = ()> + Send + 'static>(
    data_dir: PathBuf,
    host: &str,
    port: u16,
    desktop: bool,
    ready: impl FnOnce(SocketAddr),
    shutdown: F,
) -> Result<()> {
    serve_inner(
        data_dir,
        plugins::default_plugin_dir(),
        host,
        port,
        desktop,
        |addr, _| ready(addr),
        shutdown,
    )
    .await
}

pub async fn serve_with_plugin_dir<F: std::future::Future<Output = ()> + Send + 'static>(
    data_dir: PathBuf,
    plugin_dir: PathBuf,
    host: &str,
    port: u16,
    desktop: bool,
    ready: impl FnOnce(SocketAddr),
    shutdown: F,
) -> Result<()> {
    serve_inner(
        data_dir,
        plugin_dir,
        host,
        port,
        desktop,
        |addr, _| ready(addr),
        shutdown,
    )
    .await
}

pub async fn serve_with_control<F: std::future::Future<Output = ()> + Send + 'static>(
    data_dir: PathBuf,
    plugin_dir: PathBuf,
    host: &str,
    port: u16,
    ready: impl FnOnce(SocketAddr, DesktopControl),
    shutdown: F,
) -> Result<()> {
    serve_inner(data_dir, plugin_dir, host, port, false, ready, shutdown).await
}

pub async fn serve_desktop<F: std::future::Future<Output = ()> + Send + 'static>(
    data_dir: PathBuf,
    host: &str,
    port: u16,
    ready: impl FnOnce(SocketAddr, DesktopControl),
    shutdown: F,
) -> Result<()> {
    serve_inner(
        data_dir,
        plugins::default_plugin_dir(),
        host,
        port,
        true,
        ready,
        shutdown,
    )
    .await
}

fn config_with_defaults(saved: Value) -> Value {
    let mut cfg = json!({"secret":"","passwordHash":"","adminUsername":auth::DEFAULT_ADMIN_USERNAME,"proxy":"http://127.0.0.1:10808","defaultSite":"eh","theme":"modern-dark","language":"zh-CN","tagSource":"utd","closeAction":"exit","pluginChannel":"stable",
        "remoteAccess":{"enabled":false,"port":8080,"tls":false},"downloadDirectory":"",
        "downloads":{"enabled":true,"concurrency":3,"resolution":0,"ascending":true},
        "reader":{"preload":5,"resolution":0},"cache":{"maxMb":cache::DEFAULT_MAX_MB},"retainedSessionDays":auth::DEFAULT_RETAINED_DAYS,"sessions":{},"retainedSessions":{},"users":{},"cookies":cookies(),"username":"",
        "providers":{"enabled":{},"weights":{}},
        "recommendation":{"refreshOnStartup":true,"scheduleEnabled":true,"scheduleTimes":["08:00","12:00","18:00","22:00"],"minStartupIntervalSecs":900,"poolSize":48,"visualScheduleEnabled":true,"visualScheduleTime":"03:00"},
        "search":{"mode":"federated","defaultExcludedCategories":["cosplay","misc","image_set"],"unknownCategoryPolicy":"exclude","personalizationEnabled":true,"decayAlpha":0.35,"decayTauDays":30.0,"maxConcurrency":3}});
    cfg["sslAccess"] = ssl::defaults();
    if let Value::Object(fields) = saved {
        for (key, value) in fields {
            match key.as_str() {
                "sslAccess" | "cookies" | "remoteAccess" | "downloads"
                | "reader" | "cache" | "providers" | "search" | "recommendation" => {
                    merge(&mut cfg[key], value);
                }
                _ => {
                    if cfg[&key].is_object() && value.is_object() {
                        merge(&mut cfg[key], value);
                    } else {
                        cfg[key] = value;
                    }
                }
            }
        }
    }
    cfg
}

async fn serve_inner<F: std::future::Future<Output = ()> + Send + 'static>(
    data_dir: PathBuf,
    plugin_dir: PathBuf,
    host: &str,
    port: u16,
    desktop: bool,
    ready: impl FnOnce(SocketAddr, DesktopControl),
    shutdown: F,
) -> Result<()> {
    fs::create_dir_all(&data_dir)?;
    let saved = read(&data_dir.join("config.json"), json!({}))?;
    let mut cfg = config_with_defaults(saved);
    if string(&cfg["secret"]).is_empty() {
        cfg["secret"] = json!(format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ));
        save(&data_dir.join("config.json"), &cfg)?;
    }
    let jobs = downloads::load(&data_dir)?;
    let dictionary = tags::load(&data_dir);
    let listener = tokio::net::TcpListener::bind((host, port)).await?;
    let address = listener.local_addr()?;
    let history = history::load(&data_dir)?;
    let search_history = history::load_search(&data_dir)?;
    let image_cache = cache::load(&data_dir, cache::saved_max_mb(&cfg));
    let cache_mgr = Arc::new(cache_manager::GlobalCacheManager::open(data_dir.join("cache")));
    cache::reconcile_with_manager(&image_cache, &cache_mgr);
    let providers = Arc::new(providers::build_default_registry());
    let plugins = Arc::new(plugins::PluginManager::new(plugin_dir));
    let utd = Arc::new(utd::UtdService::open_dir(data_dir.clone()));
    let ugi = Arc::new(gallery_index::UgiService::open_dir(data_dir.clone()));
    if let Some(th) = search::saved_fss_settings(&cfg)["coverMatchThreshold"].as_f64() {
        ugi.set_cover_match_threshold(th);
    }
    let exposure = Arc::new(search::ExposureService::open_dir(data_dir.clone()));
    let preferences = Arc::new(search::PreferenceService::open_dir(data_dir.clone()));
    let user_profiles = Arc::new(search::DynamicUserProfileService::open_dir(data_dir.clone()));
    let history_import = Arc::new(search::HistoryImportManager::open_dir(data_dir.clone()));
    let visual = Arc::new(visual::VisualEmbedderService::open_dir(data_dir.clone()));
    let priority = Arc::new(search::TaskPriorityCoordinator::default());
    let recommendations = Arc::new(search::RecommendationService::open_dir(data_dir.clone()));
    let search_sessions = Arc::new(search::SearchSessionStore::new());
    let stream_sessions = Arc::new(search::StreamingSearchStore::new());
    let provider_stats = Arc::new(search::ProviderStatsTracker::new());
    let scheduler = Arc::new(search::SearchScheduler::new());
    let app = Arc::new(StateData {
        dir: data_dir,
        config: Mutex::new(Arc::new(cfg)),
        attempts: Mutex::default(),
        password_checks: Arc::new(tokio::sync::Semaphore::new(2)),
        client: Mutex::default(),
        jobs: Mutex::new(jobs),
        history: Mutex::new(history),
        search_history: Mutex::new(search_history),
        user_records: Mutex::default(),
        queue: tokio::sync::Notify::new(),
        image_decoders: Arc::new(tokio::sync::Semaphore::new(2)),
        dictionary: Mutex::new(dictionary),
        tried_dictionary: Default::default(),
        updating_tags: tokio::sync::Mutex::new(()),
        remote: tokio::sync::Mutex::new(Remote::default()),
        ssl: tokio::sync::Mutex::default(),
        cache: Mutex::new(image_cache),
        cache_mgr,
        providers,
        plugins,
        utd,
        ugi,
        exposure,
        preferences,
        user_profiles,
        history_import,
        visual,
        priority,
        recommendations,
        search_sessions,
        stream_sessions,
        provider_stats,
        scheduler,
        version_warning: Mutex::new(None),
        recent_errors: Mutex::default(),
        recent_warnings: Mutex::default(),
        started_at: now(),
        local_port: address.port(),
        desktop,
    });
    // Link existing reading history entries into protected UGI Work identities non-destructively.
    history::link_existing_to_ugi(&app);

    // Scan %LOCALAPPDATA%\Eh-web\plugin and register all installed runtime plugins!
    app.plugins.load_installed(&app);
    app.providers.init_all(&app).await;
    let latest_path = app.dir.join("latest.json");
    let app_version = env!("CARGO_PKG_VERSION");
    let sha_scanner = if !latest_path.is_file() {
        Some(tokio::spawn(downloads::scan_all_on_upgrade(
            app.clone(),
            latest_path,
            app_version,
        )))
    } else {
        let prev = read(&latest_path, json!({})).unwrap_or_else(|_| json!({}));
        let prev_ver = string(&prev["version"]).trim().to_owned();
        if prev_ver.is_empty() || compare_semver(&prev_ver, app_version) == std::cmp::Ordering::Less {
            let _ = save(&latest_path, &json!({"version": app_version, "updatedAt": now()}));
        } else if compare_semver(&prev_ver, app_version) == std::cmp::Ordering::Greater {
            *app.version_warning.lock().unwrap() = Some(prev_ver);
        }
        None
    };
    let remote_cfg = app.config()["remoteAccess"].clone();
    ready(address, DesktopControl { app: app.clone() });
    if (remote_cfg["enabled"] == true || app.config()["sslAccess"]["redirect"] == true)
        && let Err(e) = apply_remote(&app, remote_cfg, false, None).await
    {
        app.remote.lock().await.failure = Some(e.1);
    }
    ssl::start(&app).await;
    let worker = tokio::spawn(downloads::worker(app.clone()));
    let rec_daemon = search::spawn_recommendation_daemon(app.clone());
    let cache_sweeper = cache::spawn_watermark_sweeper(app.clone());
    let visual_worker = app.visual.start_background_worker(
        app.cache_mgr.clone(),
        app.priority.clone(),
        app.clone(),
    );
    let provider_tasks = app.providers.spawn_background_tasks(&app);
    let result = axum::serve(
        listener,
        router(&app, false, false, None).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await;
    worker.abort();
    rec_daemon.abort();
    cache_sweeper.abort();
    visual_worker.abort();
    cache::flush_dirty_metadata(&app);
    app.cache_mgr.flush();
    for task in provider_tasks {
        task.abort();
    }
    if let Some(task) = sha_scanner {
        task.abort();
    }
    app.providers.shutdown_all(&app).await;
    *app.remote.lock().await = Remote::default();
    *app.ssl.lock().await = ssl::Ssl::default();
    Ok(result?)
}

pub fn default_data() -> PathBuf {
    env::var_os("EH_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../data"))
}

/// Constructs an isolated in-memory + tempdir `App` instance for integration testing.
#[doc(hidden)]
pub fn new_test_app_in_dir(dir: PathBuf) -> App {
    let cache_mgr = Arc::new(cache_manager::GlobalCacheManager::open(dir.join("cache")));
    let image_cache = cache::load(&dir, cache::DEFAULT_MAX_MB);
    Arc::new(StateData {
        dir: dir.clone(),
        config: Mutex::new(Arc::new(json!({}))),
        attempts: Mutex::default(),
        password_checks: Arc::new(tokio::sync::Semaphore::new(2)),
        client: Mutex::default(),
        jobs: Mutex::new(Vec::new()),
        history: Mutex::new(json!({"entries": []})),
        search_history: Mutex::new(json!({})),
        user_records: Mutex::default(),
        queue: tokio::sync::Notify::new(),
        image_decoders: Arc::new(tokio::sync::Semaphore::new(2)),
        dictionary: Mutex::new(None),
        tried_dictionary: Default::default(),
        updating_tags: tokio::sync::Mutex::new(()),
        remote: tokio::sync::Mutex::new(Remote::default()),
        ssl: tokio::sync::Mutex::new(ssl::Ssl::default()),
        cache: Mutex::new(image_cache),
        cache_mgr,
        providers: Arc::new(providers::build_default_registry()),
        plugins: Arc::new(plugins::PluginManager::new(dir.join("plugin"))),
        utd: Arc::new(utd::UtdService::open_dir(dir.clone())),
        ugi: Arc::new(gallery_index::UgiService::open_dir(dir.clone())),
        exposure: Arc::new(search::ExposureService::open_dir(dir.clone())),
        preferences: Arc::new(search::PreferenceService::open_dir(dir.clone())),
        user_profiles: Arc::new(search::DynamicUserProfileService::open_dir(dir.clone())),
        history_import: Arc::new(search::HistoryImportManager::open_dir(dir.clone())),
        visual: Arc::new(visual::VisualEmbedderService::open_dir(dir.clone())),
        priority: Arc::new(search::TaskPriorityCoordinator::default()),
        recommendations: Arc::new(search::RecommendationService::open_dir(dir)),
        search_sessions: Arc::new(search::SearchSessionStore::new()),
        stream_sessions: Arc::new(search::StreamingSearchStore::new()),
        provider_stats: Arc::new(search::ProviderStatsTracker::new()),
        scheduler: Arc::new(search::SearchScheduler::new()),
        version_warning: Mutex::new(None),
        recent_errors: Mutex::default(),
        recent_warnings: Mutex::default(),
        started_at: now(),
        local_port: 0,
        desktop: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn config_preserves_saved_records_and_nested_defaults() {
        let cfg = config_with_defaults(json!({
            "downloads": {"concurrency": 7},
            "reader": null,
            "sessions": {"one": {"expires": 123}},
            "custom": "keep"
        }));
        assert_eq!(cfg["downloads"]["concurrency"], 7);
        assert_eq!(cfg["downloads"]["enabled"], true);
        assert_eq!(cfg["reader"]["preload"], 5);
        assert_eq!(cfg["sessions"]["one"]["expires"], 123);
        assert_eq!(cfg["custom"], "keep");
        assert_eq!(cfg["sslAccess"], ssl::defaults());
    }

    #[test]
    fn theme_cookies_are_scoped_to_the_desktop_or_current_login() {
        let cfg = json!({"theme":"modern-light"});
        let mut headers = HeaderMap::new();
        for cookie in [
            "ehweb_desktop_theme=site",
            "ehweb_theme=one.oled-black",
            "__Host-ehweb_theme=one.jm-classic",
            "ehweb_theme=three.invalid",
        ] {
            headers.append(header::COOKIE, cookie.parse().unwrap());
        }
        let read = |desktop, tls, id| session_theme(&headers, &theme_key(desktop, tls, id), &cfg);
        assert_eq!(read(true, false, ""), "site");
        assert_eq!(read(false, false, "one"), "oled-black");
        assert_eq!(read(false, true, "one"), "jm-classic");
        assert_eq!(read(false, false, "two"), "modern-light");
        assert_eq!(read(false, false, "three"), "modern-light");
    }

    #[test]
    fn compares_semver_versions_numerically() {
        assert_eq!(compare_semver("1.3.0", "1.3.0"), Ordering::Equal);
        assert_eq!(compare_semver("1.2.1", "1.3.0"), Ordering::Less);
        assert_eq!(compare_semver("1.10.0", "1.3.0"), Ordering::Greater);
        assert_eq!(compare_semver("v2.0.0", "1.9.9"), Ordering::Greater);
        assert_eq!(compare_semver("1.3.0-beta.1", "1.3.0"), Ordering::Equal);
    }

    pub(crate) fn test_app(dir: &tempfile::TempDir, cfg: Value) -> App {
        Arc::new(StateData {
            dir: dir.path().to_path_buf(),
            config: Mutex::new(Arc::new(cfg)),
            attempts: Mutex::default(),
            password_checks: Arc::new(tokio::sync::Semaphore::new(1)),
            client: Mutex::default(),
            jobs: Mutex::new(Vec::new()),
            history: Mutex::new(json!({})),
            search_history: Mutex::new(json!({})),
            user_records: Mutex::default(),
            queue: tokio::sync::Notify::new(),
            image_decoders: Arc::new(tokio::sync::Semaphore::new(1)),
            dictionary: Mutex::new(None),
            tried_dictionary: Default::default(),
            updating_tags: tokio::sync::Mutex::new(()),
            remote: tokio::sync::Mutex::new(Remote::default()),
            ssl: tokio::sync::Mutex::default(),
            cache: Mutex::new(cache::load(dir.path(), cache::DEFAULT_MAX_MB)),
            cache_mgr: Arc::new(cache_manager::GlobalCacheManager::open(
                dir.path().join("cache"),
            )),
            providers: Arc::new(providers::build_default_registry()),
            plugins: Arc::new(plugins::PluginManager::new(dir.path().join("plugin"))),
            utd: Arc::new(utd::UtdService::open_dir(dir.path().to_path_buf())),
            ugi: Arc::new(gallery_index::UgiService::open_dir(dir.path().to_path_buf())),
            exposure: Arc::new(search::ExposureService::open_dir(dir.path().to_path_buf())),
            preferences: Arc::new(search::PreferenceService::open_dir(dir.path().to_path_buf())),
            user_profiles: Arc::new(search::DynamicUserProfileService::open_dir(
                dir.path().to_path_buf(),
            )),
            history_import: Arc::new(search::HistoryImportManager::open_dir(
                dir.path().to_path_buf(),
            )),
            visual: Arc::new(visual::VisualEmbedderService::open_dir(
                dir.path().to_path_buf(),
            )),
            priority: Arc::new(search::TaskPriorityCoordinator::default()),
            recommendations: Arc::new(search::RecommendationService::open_dir(
                dir.path().to_path_buf(),
            )),
            search_sessions: Arc::new(search::SearchSessionStore::new()),
            stream_sessions: Arc::new(search::StreamingSearchStore::new()),
            provider_stats: Arc::new(search::ProviderStatsTracker::new()),
            scheduler: Arc::new(search::SearchScheduler::new()),
            version_warning: Mutex::new(None),
            recent_errors: Mutex::default(),
            recent_warnings: Mutex::default(),
            started_at: now(),
            local_port: 0,
            desktop: true,
        })
    }

    #[test]
    fn validates_close_action_and_revokes_only_desktop_sessions() {
        assert_eq!(saved_close_action(&json!({})), "exit");
        assert_eq!(saved_close_action(&json!({"closeAction": "tray"})), "tray");
        assert_eq!(saved_close_action(&json!({"closeAction": "exit"})), "exit");
        assert_eq!(saved_close_action(&json!({"closeAction": "invalid"})), "exit");

        let dir = tempfile::tempdir().unwrap();
        let future = now() + 3_600_000;
        let cfg = json!({
            "closeAction": "tray",
            "sessions": {
                "desktop-1": {"expires": future, "lastSeen": now(), "ip": "127.0.0.1", "agent": "wv2", "user": null, "desktop": true},
                "preupgrade-local": {"expires": future, "lastSeen": now(), "ip": "127.0.0.1", "agent": "wv2", "user": null},
                "lan-admin": {"expires": future, "lastSeen": now(), "ip": "192.168.1.20", "agent": "mobile", "user": null, "desktop": false},
                "lan-user": {"expires": future, "lastSeen": now(), "ip": "192.168.1.21", "agent": "mobile", "user": "u1", "desktop": false}
            }
        });
        let app = test_app(&dir, cfg);
        let control = DesktopControl { app: app.clone() };
        assert!(control.minimize_to_tray());
        let before = app.config();
        assert!(Arc::ptr_eq(&before, &app.config()));
        assert!(control.lock_desktop());
        assert!(!Arc::ptr_eq(&before, &app.config()));
        assert!(before["sessions"]["desktop-1"].is_object());
        assert!(!control.lock_desktop());

        let after = app.config();
        let sessions = after["sessions"].as_object().unwrap();
        assert!(!sessions.contains_key("desktop-1"));
        assert!(!sessions.contains_key("preupgrade-local"));
        assert!(sessions.contains_key("lan-admin"));
        assert!(sessions.contains_key("lan-user"));
    }
}
