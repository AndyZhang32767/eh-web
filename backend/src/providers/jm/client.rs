//! 18comic (JMComic) adapter backed by the static protocol library (`jcon.lib`).
//!
//! Delegates protocol constants, domain/CDN presets, domain-server decryption,
//! signing headers, payload decryption, media paths, and scramble segmentation
//! to `jcon.lib`.

use crate::*;
use futures_util::{StreamExt, stream};
use std::{
    collections::HashSet,
    sync::OnceLock,
    time::{Duration, Instant},
};

const CACHE_TTL: Duration = Duration::from_secs(600);
const CACHE_SIZE: usize = 64;

#[link(name = "jcon", kind = "static")]
unsafe extern "C" {
    fn jcon_default_api_domain(out: *mut u8, cap: usize) -> isize;
    fn jcon_api_domain_count() -> usize;
    fn jcon_api_domain_at(idx: usize, out: *mut u8, cap: usize) -> isize;
    fn jcon_img_cdn_count() -> usize;
    fn jcon_img_cdn_at(idx: usize, out: *mut u8, cap: usize) -> isize;
    fn jcon_domain_server_count() -> usize;
    fn jcon_domain_server_at(idx: usize, out: *mut u8, cap: usize) -> isize;
    fn jcon_user_agent(out: *mut u8, cap: usize) -> isize;
    fn jcon_default_scramble_id() -> u64;
    fn jcon_endpoint_path(kind: u32, out: *mut u8, cap: usize) -> isize;
    fn jcon_build_headers_ver(
        ts: u64,
        ver_ptr: *const u8,
        ver_len: usize,
        use_content_secret: u8,
        token_out: *mut u8,
        token_cap: usize,
        param_out: *mut u8,
        param_cap: usize,
    ) -> isize;
    fn jcon_decrypt_data(
        ts: u64,
        b64_ptr: *const u8,
        b64_len: usize,
        out: *mut u8,
        out_cap: usize,
    ) -> isize;
    fn jcon_decrypt_domain_server(
        b64_ptr: *const u8,
        b64_len: usize,
        out: *mut u8,
        out_cap: usize,
    ) -> isize;
    fn jcon_scramble_num(
        photo_id: u64,
        filename_ptr: *const u8,
        filename_len: usize,
        scramble_id: u64,
    ) -> u32;
    fn jcon_media_path(
        kind: u32,
        id: u64,
        name_ptr: *const u8,
        name_len: usize,
        out: *mut u8,
        cap: usize,
    ) -> isize;
}

mod ffi {
    use super::*;

    fn read_buf(cap: usize, fill: impl FnOnce(*mut u8, usize) -> isize) -> String {
        let mut buf = vec![0u8; cap];
        let n = fill(buf.as_mut_ptr(), buf.len());
        if n <= 0 {
            return String::new();
        }
        buf.truncate((n as usize).min(buf.len()));
        String::from_utf8_lossy(&buf).into_owned()
    }

    pub(crate) fn default_api_domain() -> String {
        read_buf(128, |p, c| unsafe { jcon_default_api_domain(p, c) })
    }

    pub(crate) fn api_domains() -> Vec<String> {
        let count = unsafe { jcon_api_domain_count() };
        (0..count)
            .map(|idx| read_buf(128, |p, c| unsafe { jcon_api_domain_at(idx, p, c) }))
            .filter(|s| !s.is_empty())
            .collect()
    }

    pub(crate) fn img_cdn_domains() -> Vec<String> {
        let count = unsafe { jcon_img_cdn_count() };
        (0..count)
            .map(|idx| read_buf(128, |p, c| unsafe { jcon_img_cdn_at(idx, p, c) }))
            .filter(|s| !s.is_empty())
            .collect()
    }

    pub(crate) fn domain_server_urls() -> Vec<String> {
        let count = unsafe { jcon_domain_server_count() };
        (0..count)
            .map(|idx| read_buf(256, |p, c| unsafe { jcon_domain_server_at(idx, p, c) }))
            .filter(|s| !s.is_empty())
            .collect()
    }

    pub(crate) fn user_agent() -> String {
        read_buf(256, |p, c| unsafe { jcon_user_agent(p, c) })
    }

    pub(crate) fn default_scramble_id() -> u64 {
        unsafe { jcon_default_scramble_id() }
    }

    pub(crate) fn endpoint(kind: u32) -> String {
        read_buf(64, |p, c| unsafe { jcon_endpoint_path(kind, p, c) })
    }

    pub(crate) fn headers_with_ver(
        ts: u64,
        ver: Option<&str>,
        use_content_secret: bool,
    ) -> Result<(String, String)> {
        let mut token = [0u8; 32];
        let mut param = [0u8; 64];
        let ver_bytes = ver.unwrap_or_default().as_bytes();
        let n = unsafe {
            jcon_build_headers_ver(
                ts,
                if ver_bytes.is_empty() {
                    core::ptr::null()
                } else {
                    ver_bytes.as_ptr()
                },
                ver_bytes.len(),
                u8::from(use_content_secret),
                token.as_mut_ptr(),
                token.len(),
                param.as_mut_ptr(),
                param.len(),
            )
        };
        if n <= 0 {
            return Err(error(500, "18comic 签名生成失败"));
        }
        let token_str = String::from_utf8_lossy(&token).into_owned();
        let param_str = String::from_utf8_lossy(&param[..(n as usize).min(param.len())]).into_owned();
        Ok((token_str, param_str))
    }

    pub(crate) fn decrypt(ts: u64, b64: &str) -> Result<Value> {
        let mut out = vec![0u8; b64.len().max(16)];
        let n = unsafe { jcon_decrypt_data(ts, b64.as_ptr(), b64.len(), out.as_mut_ptr(), out.len()) };
        if n < 0 {
            return Err(error(502, "18comic 数据解密失败"));
        }
        out.truncate((n as usize).min(out.len()));
        serde_json::from_slice(&out)
            .map_err(|e| error(502, format!("18comic 返回了无法识别的 JSON：{e}")))
    }

    pub(crate) fn decrypt_domain_server(raw: &str) -> Result<Value> {
        let mut out = vec![0u8; raw.len().max(16)];
        let n = unsafe {
            jcon_decrypt_domain_server(raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
        };
        if n < 0 {
            return Err(error(502, "18comic 线路服务器响应解密失败"));
        }
        out.truncate((n as usize).min(out.len()));
        serde_json::from_slice(&out)
            .map_err(|e| error(502, format!("18comic 线路服务器 JSON 无效：{e}")))
    }

    pub(crate) fn media_path(kind: u32, id: u64, name: &str) -> String {
        read_buf(256, |p, c| unsafe {
            jcon_media_path(kind, id, name.as_ptr(), name.len(), p, c)
        })
    }

    pub(crate) fn scramble(photo_id: u64, filename: &str, scramble_id: u64) -> u32 {
        unsafe { jcon_scramble_num(photo_id, filename.as_ptr(), filename.len(), scramble_id) }
    }
}

const EP_SETTING: u32 = 0;
const EP_LOGIN: u32 = 1;
const EP_WEEK: u32 = 2;
const EP_WEEK_FILTER: u32 = 3;
const EP_PROMOTE: u32 = 4;
const EP_PROMOTE_LIST: u32 = 5;
const EP_FAVORITE: u32 = 6;
const EP_SEARCH: u32 = 7;
const EP_CATEGORIES_FILTER: u32 = 8;
const EP_ALBUM: u32 = 9;
const EP_CHAPTER: u32 = 10;
const EP_WATCH_LIST: u32 = 11;
const EP_FORUM: u32 = 12;

const MEDIA_ALBUM_ID: u32 = 0;
const MEDIA_ALBUM_FILE: u32 = 1;
const MEDIA_PHOTO_FILE: u32 = 2;

#[derive(Clone)]
struct SettingCache {
    api_domain: String,
    img_host: String,
    scramble_id: u64,
    fetched_at: Instant,
}

static SETTING_CACHE: OnceLock<Mutex<Option<SettingCache>>> = OnceLock::new();
static ALBUM_CACHE: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
static CHAPTER_CACHE: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
static JM_CLIENT_CACHE: OnceLock<Mutex<Option<(String, reqwest::Client)>>> = OnceLock::new();
static RUNTIME_VERSION: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static ANON_COOKIES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
static LIVE_LINES: OnceLock<Mutex<Option<(Instant, Vec<(String, String)>)>>> = OnceLock::new();

fn setting_cache() -> &'static Mutex<Option<SettingCache>> {
    SETTING_CACHE.get_or_init(Default::default)
}

fn cache_bucket(
    slot: &'static OnceLock<Mutex<HashMap<String, (Instant, Value)>>>,
) -> &'static Mutex<HashMap<String, (Instant, Value)>> {
    slot.get_or_init(Default::default)
}

fn jm_client(app: &App) -> Result<reqwest::Client> {
    let proxy = app.config()["proxy"].as_str().unwrap_or_default().to_owned();
    let cache = JM_CLIENT_CACHE.get_or_init(Default::default);
    let mut guard = cache.lock().unwrap();
    if let Some((key, client)) = &*guard
        && *key == proxy
    {
        return Ok(client.clone());
    }
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::limited(5))
        .user_agent(ffi::user_agent())
        .timeout(Duration::from_secs(30));
    if !proxy.is_empty() {
        builder = builder.proxy(reqwest::Proxy::all(&proxy)?);
    }
    let client = builder.build()?;
    *guard = Some((proxy, client.clone()));
    Ok(client)
}

pub(crate) fn user_agent() -> String {
    ffi::user_agent()
}

pub(crate) fn valid_gallery(gid: &str, token: &str) -> bool {
    matches(r"^[1-9]\d{0,9}$", gid) && matches(r"^[1-9]\d{0,9}$", token)
}

pub(crate) fn scramble_num(photo_id: u64, filename: &str, scramble_id: u64) -> u32 {
    ffi::scramble(photo_id, filename, scramble_id)
}

fn normalize_domain(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host.is_empty() || host.contains(char::is_whitespace) || host == "localhost" {
        return None;
    }
    Some(host)
}

fn normalize_img_cdn(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Some(String::new());
    }
    if trimmed.eq_ignore_ascii_case("main") {
        return Some("main".to_owned());
    }
    normalize_domain(trimmed)
}

pub(crate) fn api_domain(app: &App) -> String {
    let cfg = app.config();
    let configured = string(&cfg["jm"]["apiDomain"]).trim();
    if let Some(host) = normalize_domain(configured)
        && !host.is_empty()
        && host != "www.cdnmhws.cc"
    {
        return host;
    }
    ffi::default_api_domain()
}

pub(crate) fn img_cdn_setting(app: &App) -> String {
    let cfg = app.config();
    normalize_img_cdn(string(&cfg["jm"]["imgCdn"])).unwrap_or_default()
}

fn effective_img_host(app: &App, setting_img_host: &str) -> String {
    match img_cdn_setting(app).as_str() {
        "main" => format!("https://{}", api_domain(app)),
        host if !host.is_empty() => format!("https://{host}"),
        _ => setting_img_host.to_owned(),
    }
}

pub(crate) fn referer_for(app: &App) -> String {
    format!("https://{}/", api_domain(app))
}

fn normalize_host_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = Url::parse(&candidate).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    Some(format!("{}://{host}", parsed.scheme()))
}

pub(crate) fn allowed_image_host(app: &App, host: &str) -> bool {
    let domain_host = api_domain(app);
    if crate::providers::eh::client::domain(host, &domain_host) {
        return true;
    }
    let img_cdn = img_cdn_setting(app);
    if !img_cdn.is_empty() && img_cdn != "main" && crate::providers::eh::client::domain(host, &img_cdn) {
        return true;
    }
    let cached = setting_cache().lock().unwrap().clone();
    if let Some(entry) = cached
        && let Ok(parsed) = Url::parse(&entry.img_host)
        && let Some(img_domain) = parsed.host_str()
        && crate::providers::eh::client::domain(host, img_domain)
    {
        return true;
    }
    ffi::img_cdn_domains()
        .iter()
        .any(|cdn| crate::providers::eh::client::domain(host, cdn))
}

pub(crate) fn preset_api_lines() -> Vec<Value> {
    let live = LIVE_LINES
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .clone();
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    if let Some((_, live_entries)) = live {
        for (domain, label) in live_entries {
            if seen.insert(domain.clone()) {
                items.push(json!({ "domain": domain, "label": label }));
            }
        }
    }
    for (idx, domain) in ffi::api_domains().into_iter().enumerate() {
        if seen.insert(domain.clone()) {
            items.push(json!({
                "domain": domain,
                "label": format!("内置线路 {}", idx + 1),
            }));
        }
    }
    items
}

pub(crate) fn preset_img_cdns() -> Vec<Value> {
    ffi::img_cdn_domains()
        .into_iter()
        .enumerate()
        .map(|(idx, domain)| {
            json!({
                "domain": domain,
                "label": format!("CDN 节点 {}", idx + 1),
            })
        })
        .collect()
}

fn parse_live_lines(payload: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = payload["jm3_Server"].as_array() {
        for (idx, item) in arr.iter().enumerate() {
            let (raw_dom, raw_label) = if let Some(pair) = item.as_array() {
                (
                    pair.first().and_then(Value::as_str).unwrap_or_default(),
                    pair.get(1).and_then(Value::as_str).unwrap_or_default(),
                )
            } else {
                (item.as_str().unwrap_or_default(), "")
            };
            if let Some(domain) = normalize_domain(raw_dom)
                && !domain.is_empty()
                && seen.insert(domain.clone())
            {
                let label = if raw_label.trim().is_empty() {
                    format!("官方線路 {}", idx + 1)
                } else {
                    raw_label.trim().to_owned()
                };
                out.push((domain, label));
            }
        }
    }
    for key in ["Server", "Setting"] {
        if let Some(arr) = payload[key].as_array() {
            for (idx, item) in arr.iter().enumerate() {
                if let Some(raw_dom) = item.as_str()
                    && let Some(domain) = normalize_domain(raw_dom)
                    && !domain.is_empty()
                    && seen.insert(domain.clone())
                {
                    out.push((domain, format!("官方线路 {}", idx + 1)));
                }
            }
        }
    }
    out
}

pub(crate) async fn lines(app: &App, refresh: bool) -> Value {
    let mut refreshed = false;
    let mut fetch_error: Option<String> = None;
    let cache = LIVE_LINES.get_or_init(Default::default);
    let need_fetch = refresh
        || cache
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(|(t, items)| t.elapsed() >= CACHE_TTL || items.is_empty());

    if need_fetch {
        let mut last_err = None;
        if let Ok(client) = jm_client(app) {
            for url in ffi::domain_server_urls() {
                match client.get(&url).send().await {
                    Ok(resp) if resp.status().is_success() => match resp.text().await {
                        Ok(body) => match ffi::decrypt_domain_server(&body) {
                            Ok(json_val) => {
                                let parsed = parse_live_lines(&json_val);
                                if !parsed.is_empty() {
                                    *cache.lock().unwrap() = Some((Instant::now(), parsed));
                                    refreshed = true;
                                    last_err = None;
                                    break;
                                }
                                last_err = Some("官方线路服务器未返回有效域名列表".to_owned());
                            }
                            Err(e) => last_err = Some(e.1),
                        },
                        Err(e) => last_err = Some(e.to_string()),
                    },
                    Ok(resp) => {
                        last_err = Some(format!("线路服务器返回 HTTP {}", resp.status()));
                    }
                    Err(e) => last_err = Some(e.without_url().to_string()),
                }
            }
        }
        fetch_error = last_err;
    }

    let resolved_img_host = setting_cache()
        .lock()
        .unwrap()
        .clone()
        .map(|s| effective_img_host(app, &s.img_host));
    json!({
        "apiLines": preset_api_lines(),
        "imgCdns": preset_img_cdns(),
        "apiDomain": api_domain(app),
        "imgCdn": img_cdn_setting(app),
        "resolvedImgHost": resolved_img_host,
        "refreshed": refreshed,
        "error": fetch_error,
    })
}

fn avs_cookie(app: &App) -> String {
    string(&app.config()["jm"]["avs"]).trim().to_owned()
}

fn extract_avs(headers: &HeaderMap) -> Option<String> {
    let mut found = None;
    for val in headers.get_all(header::SET_COOKIE) {
        let Ok(raw) = val.to_str() else { continue };
        let Some(first) = raw.split(';').next() else {
            continue;
        };
        let Some((name, value)) = first.split_once('=') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("AVS") {
            let v = value.trim();
            if !v.is_empty() && v != "deleted" {
                found = Some(v.to_owned());
            }
        }
    }
    found
}

fn record_anon_cookies(headers: &HeaderMap) {
    let jar = ANON_COOKIES.get_or_init(Default::default);
    let mut guard = jar.lock().unwrap();
    for val in headers.get_all(header::SET_COOKIE) {
        let Ok(raw) = val.to_str() else { continue };
        let Some(first) = raw.split(';').next() else {
            continue;
        };
        let Some((k, v)) = first.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let value = v.trim();
        if key.is_empty() || key.eq_ignore_ascii_case("AVS") {
            continue;
        }
        if value.is_empty() || value == "deleted" {
            guard.remove(key);
        } else {
            guard.insert(key.to_owned(), value.to_owned());
        }
    }
}

fn version_is_newer(candidate: &str, baseline: &str) -> bool {
    let parse_parts = |s: &str| -> Option<Vec<u32>> {
        let parts: Option<Vec<u32>> = s
            .trim()
            .split('.')
            .map(|p| p.parse::<u32>().ok())
            .collect();
        parts.filter(|v| !v.is_empty())
    };
    let (Some(mut a), Some(mut b)) = (parse_parts(candidate), parse_parts(baseline)) else {
        return false;
    };
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a > b
}

fn active_version() -> Option<String> {
    RUNTIME_VERSION
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .clone()
}

fn maybe_update_runtime_version(candidate: &str) {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return;
    }
    let baseline = active_version().unwrap_or_else(|| "2.1.14".to_owned());
    if version_is_newer(trimmed, &baseline) {
        *RUNTIME_VERSION.get_or_init(Default::default).lock().unwrap() = Some(trimmed.to_owned());
    }
}

async fn request_api(
    app: &App,
    method: Method,
    ep_kind: u32,
    query: &[(&str, String)],
    form: Option<&[(&str, String)]>,
    use_content_secret: bool,
    cookie_override: Option<&str>,
) -> Result<(Value, Option<String>)> {
    let host = api_domain(app);
    request_api_on_domain(
        app,
        &host,
        method,
        ep_kind,
        query,
        form,
        use_content_secret,
        cookie_override,
    )
    .await
}

async fn request_api_on_domain(
    app: &App,
    host: &str,
    method: Method,
    ep_kind: u32,
    query: &[(&str, String)],
    form: Option<&[(&str, String)]>,
    use_content_secret: bool,
    cookie_override: Option<&str>,
) -> Result<(Value, Option<String>)> {
    // The bundled protocol library only defines paths through EP_WATCH_LIST.
    let path = if ep_kind == EP_FORUM { "/forum".to_owned() } else { ffi::endpoint(ep_kind) };
    let mut target = Url::parse(&format!("https://{host}{path}"))
        .map_err(|e| error(400, format!("18comic 域名无效：{e}")))?;
    if !query.is_empty() {
        target.query_pairs_mut().extend_pairs(query);
    }
    let ts = (now() / 1000).max(1);
    let ver = active_version();
    let (token, tokenparam) = ffi::headers_with_ver(ts, ver.as_deref(), use_content_secret)?;

    let mut req = jm_client(app)?
        .request(method, target)
        .header(header::USER_AGENT, ffi::user_agent())
        .header(header::ACCEPT, "application/json, */*")
        .header("token", token)
        .header("tokenparam", tokenparam);

    let anonymous_alternate = cookie_override == Some("") && host != api_domain(app);
    let mut cookie_pairs: Vec<String> = if anonymous_alternate {
        Vec::new()
    } else {
        let jar = ANON_COOKIES.get_or_init(Default::default).lock().unwrap();
        jar.iter().map(|(k, v)| format!("{k}={v}")).collect()
    };
    let avs = match cookie_override {
        Some(v) => v.trim().to_owned(),
        None => avs_cookie(app),
    };
    if !avs.is_empty() {
        cookie_pairs.push(format!("AVS={avs}"));
    }
    if !cookie_pairs.is_empty() {
        req = req.header(header::COOKIE, cookie_pairs.join("; "));
    }
    if let Some(fields) = form {
        req = req.form(fields);
    }

    let reply = req.send().await?;
    let captured_avs = extract_avs(reply.headers());
    if !anonymous_alternate {
        record_anon_cookies(reply.headers());
    }
    let status = reply.status();
    let challenge = reply
        .headers()
        .get("cf-mitigated")
        .is_some_and(|v| v == "challenge");
    if challenge {
        return Err(error(
            403,
            "18comic 当前 API 线路返回了 Cloudflare 验证，请更换代理或在管理页切换 API 线路后重试",
        ));
    }
    let body_text = reply.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = parsed["errorMsg"]
            .as_str()
            .or_else(|| parsed["error"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        return Err(match status.as_u16() {
            401 => error(
                401,
                msg.map(|m| format!("18comic：{m}"))
                    .unwrap_or_else(|| "18comic 登录状态已过期，请在管理页重新登录".to_owned()),
            ),
            404 => error(404, "18comic 上找不到该本子或接口"),
            code => error(
                code,
                msg.unwrap_or_else(|| format!("18comic API 线路 HTTP {status}")),
            ),
        });
    }

    if !parsed.is_object() {
        return Err(error(
            502,
            format!("18comic API 线路（{host}）返回了非 JSON 响应，请更换代理或切换 API 线路"),
        ));
    }

    let Some(api_code) = parsed["code"].as_u64() else {
        return Err(error(
            502,
            format!("18comic API 线路（{host}）响应缺少状态码"),
        ));
    };
    if api_code != 200 {
        let msg = string(&parsed["errorMsg"]).trim();
        let detail = if msg.is_empty() {
            format!("18comic 接口返回错误码 {api_code}")
        } else {
            format!("18comic：{msg}")
        };
        let status_code = if api_code == 401 { 401 } else { 502 };
        return Err(error(status_code, detail));
    }

    let data = if let Some(cipher) = parsed["data"].as_str() {
        if cipher.is_empty() {
            json!({})
        } else {
            ffi::decrypt(ts, cipher)?
        }
    } else if !parsed["data"].is_null() {
        parsed["data"].clone()
    } else {
        parsed
    };
    Ok((data, captured_avs))
}

async fn get_api(app: &App, ep_kind: u32, query: &[(&str, String)]) -> Result<Value> {
    Ok(request_api(app, Method::GET, ep_kind, query, None, false, None).await?.0)
}

async fn ensure_setting(app: &App) -> Result<SettingCache> {
    let domain = api_domain(app);
    if let Some(cached) = setting_cache().lock().unwrap().clone()
        && cached.api_domain == domain
        && cached.fetched_at.elapsed() < CACHE_TTL
    {
        return Ok(cached);
    }
    let data = get_api(app, EP_SETTING, &[]).await?;
    if let Some(ver) = data["jm3_version"].as_str() {
        maybe_update_runtime_version(ver);
    }
    let img_host = data["img_host"]
        .as_str()
        .and_then(normalize_host_url)
        .or_else(|| ffi::img_cdn_domains().into_iter().next().map(|h| format!("https://{h}")))
        .unwrap_or_else(|| format!("https://{domain}"));
    let scramble_id = data["scramble_id"]
        .as_u64()
        .or_else(|| data["scramble_id"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or_else(ffi::default_scramble_id);
    let entry = SettingCache {
        api_domain: domain,
        img_host,
        scramble_id,
        fetched_at: Instant::now(),
    };
    *setting_cache().lock().unwrap() = Some(entry.clone());
    Ok(entry)
}

pub(crate) async fn login(app: &App, username: &str, password: &str) -> Result<Value> {
    let username = username.trim();
    if username.is_empty() || password.is_empty() {
        return Err(error(400, "请输入 18comic 账号和密码"));
    }
    let _ = ensure_setting(app).await;
    let form = [
        ("username", username.to_owned()),
        ("password", password.to_owned()),
    ];
    let (data, captured_avs) =
        request_api(app, Method::POST, EP_LOGIN, &[], Some(&form), false, Some("")).await?;
    let avs = data["s"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(captured_avs)
        .or_else(|| {
            data["avs"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default();
    if avs.is_empty() {
        return Err(error(
            401,
            "18comic 登录未返回有效会话（AVS），请检查账号密码、代理或切换 API 线路",
        ));
    }
    let display_name = data["username"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(username)
        .to_owned();
    let uid = data["uid"]
        .as_u64()
        .map(|n| n.to_string())
        .or_else(|| data["uid"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let domain = api_domain(app);
    let img_cdn = img_cdn_setting(app);
    let auto_keep_alive = app.config()["jm"]["autoKeepAlive"].as_bool().unwrap_or(false);
    app.patch(json!({
        "jm": {
            "username": display_name,
            "loginUsername": username,
            "password": password,
            "uid": uid,
            "avs": avs,
            "apiDomain": domain,
            "imgCdn": img_cdn,
            "autoKeepAlive": auto_keep_alive,
        }
    }))?;
    Ok(json!({"username": display_name, "uid": uid}))
}

pub(crate) fn logout(app: &App) -> Result<()> {
    let domain = string(&app.config()["jm"]["apiDomain"]).trim().to_owned();
    let img_cdn = img_cdn_setting(app);
    let auto_keep_alive = app.config()["jm"]["autoKeepAlive"].as_bool().unwrap_or(false);
    app.patch(json!({
        "jm": {
            "username": "",
            "loginUsername": "",
            "password": "",
            "uid": "",
            "avs": "",
            "apiDomain": domain,
            "imgCdn": img_cdn,
            "autoKeepAlive": auto_keep_alive,
        }
    }))
}

pub(crate) fn save_settings(app: &App, body: &Value) -> Result<Value> {
    let mut jm = app.config()["jm"].clone();
    if !jm.is_object() {
        jm = json!({"username":"","loginUsername":"","password":"","uid":"","avs":"","apiDomain":"","imgCdn":"","autoKeepAlive":false});
    }
    let mut network_changed = false;
    if let Some(raw_domain) = body.get("apiDomain").and_then(Value::as_str) {
        let domain = normalize_domain(raw_domain)
            .ok_or_else(|| error(400, "请输入有效的 18comic API 线路域名"))?;
        if jm["apiDomain"].as_str() != Some(domain.as_str()) {
            network_changed = true;
        }
        jm["apiDomain"] = json!(domain);
    }
    if let Some(raw_cdn) = body.get("imgCdn").and_then(Value::as_str) {
        let img_cdn = normalize_img_cdn(raw_cdn)
            .ok_or_else(|| error(400, "请输入有效的 18comic 图片 CDN 域名"))?;
        if jm["imgCdn"].as_str() != Some(img_cdn.as_str()) {
            network_changed = true;
        }
        jm["imgCdn"] = json!(img_cdn);
    }
    if let Some(keep_alive) = body.get("autoKeepAlive").and_then(Value::as_bool) {
        jm["autoKeepAlive"] = json!(keep_alive);
    }
    app.patch(json!({ "jm": jm }))?;
    if network_changed {
        *setting_cache().lock().unwrap() = None;
        ANON_COOKIES.get_or_init(Default::default).lock().unwrap().clear();
    }
    Ok(json!({
        "apiDomain": api_domain(app),
        "imgCdn": img_cdn_setting(app),
        "autoKeepAlive": app.config()["jm"]["autoKeepAlive"].as_bool().unwrap_or(false),
    }))
}

#[derive(Default, Clone)]
struct KeepAliveState {
    last_check_at: Option<u64>,
    last_tcping_at: Option<u64>,
    last_refresh_at: Option<u64>,
    best_api_ms: Option<u64>,
    best_cdn_ms: Option<u64>,
    last_message: String,
}

static KEEP_ALIVE_STATE: OnceLock<Mutex<KeepAliveState>> = OnceLock::new();

fn keep_alive_state() -> &'static Mutex<KeepAliveState> {
    KEEP_ALIVE_STATE.get_or_init(Default::default)
}

pub(crate) fn keep_alive_info() -> Value {
    let s = keep_alive_state().lock().unwrap().clone();
    json!({
        "lastCheckAt": s.last_check_at,
        "lastTcpingAt": s.last_tcping_at,
        "lastRefreshAt": s.last_refresh_at,
        "bestApiMs": s.best_api_ms,
        "bestCdnMs": s.best_cdn_ms,
        "lastMessage": s.last_message,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LocalClock {
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
}

#[cfg(windows)]
fn local_clock_now() -> LocalClock {
    #[repr(C)]
    struct WinSystemTime {
        w_year: u16,
        w_month: u16,
        w_day_of_week: u16,
        w_day: u16,
        w_hour: u16,
        w_minute: u16,
        w_second: u16,
        w_milliseconds: u16,
    }
    unsafe extern "system" {
        fn GetLocalTime(lpSystemTime: *mut WinSystemTime);
    }
    let mut st = WinSystemTime {
        w_year: 0,
        w_month: 0,
        w_day_of_week: 0,
        w_day: 0,
        w_hour: 0,
        w_minute: 0,
        w_second: 0,
        w_milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    LocalClock {
        year: st.w_year,
        month: st.w_month,
        day: st.w_day,
        hour: st.w_hour,
        minute: st.w_minute,
    }
}

#[cfg(not(windows))]
fn local_clock_now() -> LocalClock {
    let secs = (now() / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = (rem / 3600) as u16;
    let minute = ((rem % 3600) / 60) as u16;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as u16;
    LocalClock {
        year,
        month: m as u16,
        day: d as u16,
        hour,
        minute,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeepAliveTask {
    None,
    CheckLoginOnly,
    TcpingAndCheckLogin,
    DailyRefreshTcpingLogin,
}

fn scheduled_task_for(clock: LocalClock) -> KeepAliveTask {
    match (clock.hour, clock.minute) {
        (0, 10) => KeepAliveTask::DailyRefreshTcpingLogin,
        (_, 10) => KeepAliveTask::TcpingAndCheckLogin,
        (_, 40) => KeepAliveTask::CheckLoginOnly,
        _ => KeepAliveTask::None,
    }
}

async fn tcping_host(app: &App, host: &str, proxy: &str) -> Option<u64> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let started = Instant::now();
    let trimmed_proxy = proxy.trim();
    if trimmed_proxy.is_empty() {
        tokio::time::timeout(
            Duration::from_secs(4),
            tokio::net::TcpStream::connect((host, 443)),
        )
        .await
        .ok()?
        .ok()?;
        return Some(started.elapsed().as_millis().max(1) as u64);
    }

    let proxy_candidate = if trimmed_proxy.contains("://") {
        trimmed_proxy.to_owned()
    } else {
        format!("http://{trimmed_proxy}")
    };
    if let Ok(parsed) = Url::parse(&proxy_candidate)
        && matches!(parsed.scheme(), "http" | "https")
        && parsed.username().is_empty()
        && let Some(proxy_host) = parsed.host_str()
    {
        let proxy_port = parsed.port_or_known_default().unwrap_or(8080);
        let probe = async {
            let mut stream = tokio::net::TcpStream::connect((proxy_host, proxy_port))
                .await
                .ok()?;
            let req = format!(
                "CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\nProxy-Connection: Keep-Alive\r\n\r\n"
            );
            stream.write_all(req.as_bytes()).await.ok()?;
            let mut buf = [0u8; 512];
            let n = stream.read(&mut buf).await.ok()?;
            let head = String::from_utf8_lossy(&buf[..n]);
            let first_line = head.lines().next()?;
            first_line.contains(" 200 ").then_some(())
        };
        tokio::time::timeout(Duration::from_secs(4), probe).await.ok()??;
        return Some(started.elapsed().as_millis().max(1) as u64);
    }

    let client = jm_client(app).ok()?;
    let resp = tokio::time::timeout(
        Duration::from_secs(4),
        client.head(format!("https://{host}/favicon.ico")).send(),
    )
    .await
    .ok()?
    .ok()?;
    let _ = resp.status();
    Some(started.elapsed().as_millis().max(1) as u64)
}

async fn tcping_candidates(app: &App, hosts: Vec<String>) -> Vec<(String, u64)> {
    let proxy = app.config()["proxy"].as_str().unwrap_or_default().to_owned();
    let mut set = tokio::task::JoinSet::new();
    for host in hosts {
        let app_c = app.clone();
        let proxy_c = proxy.clone();
        set.spawn(async move {
            let rtt = tcping_host(&app_c, &host, &proxy_c).await;
            (host, rtt)
        });
    }
    let mut results = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok((host, Some(ms))) = res {
            results.push((host, ms));
        }
    }
    results.sort_by_key(|(_, ms)| *ms);
    results
}

async fn tcping_and_select_best(app: &App) -> (Option<String>, Option<u64>, Option<String>, Option<u64>) {
    let mut seen_api = HashSet::new();
    let mut api_candidates = Vec::new();
    for domain in preset_api_lines()
        .into_iter()
        .filter_map(|v| v["domain"].as_str().map(str::to_owned))
        .chain(std::iter::once(api_domain(app)))
    {
        if seen_api.insert(domain.clone()) {
            api_candidates.push(domain);
        }
    }

    let mut seen_cdn = HashSet::new();
    let mut cdn_candidates = Vec::new();
    for domain in ffi::img_cdn_domains().into_iter().chain({
        let cur = img_cdn_setting(app);
        (!cur.is_empty() && cur != "main").then_some(cur).into_iter()
    }) {
        if seen_cdn.insert(domain.clone()) {
            cdn_candidates.push(domain);
        }
    }

    let (api_rtts, cdn_rtts) = tokio::join!(
        tcping_candidates(app, api_candidates),
        tcping_candidates(app, cdn_candidates)
    );

    let mut best_api: Option<(String, u64)> = None;
    for (host, ms) in api_rtts {
        if request_api_on_domain(app, &host, Method::GET, EP_SETTING, &[], None, false, None)
            .await
            .is_ok()
        {
            best_api = Some((host, ms));
            break;
        }
    }
    let best_cdn = cdn_rtts.into_iter().next();

    let cur_api = api_domain(app);
    let cur_cdn = img_cdn_setting(app);
    let next_api = best_api.as_ref().map(|(h, _)| h.clone());
    let next_cdn = best_cdn.as_ref().map(|(h, _)| h.clone());

    if next_api.as_deref().is_some_and(|h| h != cur_api)
        || next_cdn.as_deref().is_some_and(|h| h != cur_cdn)
    {
        let mut jm = app.config()["jm"].clone();
        if !jm.is_object() {
            jm = json!({"username":"","loginUsername":"","password":"","uid":"","avs":"","apiDomain":"","imgCdn":"","autoKeepAlive":false});
        }
        if let Some(ref h) = next_api {
            jm["apiDomain"] = json!(h);
        }
        if let Some(ref h) = next_cdn {
            jm["imgCdn"] = json!(h);
        }
        if app.patch(json!({ "jm": jm })).is_ok() {
            *setting_cache().lock().unwrap() = None;
            ANON_COOKIES.get_or_init(Default::default).lock().unwrap().clear();
        }
    }

    let mut st = keep_alive_state().lock().unwrap();
    st.last_tcping_at = Some(now());
    st.best_api_ms = best_api.as_ref().map(|(_, ms)| *ms);
    st.best_cdn_ms = best_cdn.as_ref().map(|(_, ms)| *ms);
    (
        best_api.as_ref().map(|(h, _)| h.clone()),
        best_api.map(|(_, ms)| ms),
        best_cdn.as_ref().map(|(h, _)| h.clone()),
        best_cdn.map(|(_, ms)| ms),
    )
}

async fn check_and_relogin(app: &App) -> Result<String> {
    let avs = avs_cookie(app);
    let mut need_relogin = avs.is_empty();
    if !need_relogin {
        match request_api(app, Method::POST, EP_LOGIN, &[], None, false, None).await {
            Ok(_) => {
                let mut st = keep_alive_state().lock().unwrap();
                st.last_check_at = Some(now());
                st.last_message = "登录状态正常".to_owned();
                return Ok("登录状态正常".to_owned());
            }
            Err(Error(401, _)) => need_relogin = true,
            Err(e) => return Err(e),
        }
    }

    if need_relogin {
        let cfg = app.config();
        let login_user = string(&cfg["jm"]["loginUsername"]).trim().to_owned();
        let login_pass = string(&cfg["jm"]["password"]).to_owned();
        if !login_user.is_empty() && !login_pass.is_empty() {
            login(app, &login_user, &login_pass).await?;
            let msg = "检测到会话失效，已自动重新登录".to_owned();
            let mut st = keep_alive_state().lock().unwrap();
            st.last_check_at = Some(now());
            st.last_message = msg.clone();
            return Ok(msg);
        }
    }
    let msg = if avs.is_empty() {
        "未登录 18comic（缺少自动重登凭据）".to_owned()
    } else {
        "无法确认登录状态".to_owned()
    };
    let mut st = keep_alive_state().lock().unwrap();
    st.last_check_at = Some(now());
    st.last_message = msg.clone();
    Ok(msg)
}

pub(crate) async fn run_tcping_now(app: &App) -> Value {
    let (best_api, best_api_ms, best_cdn, best_cdn_ms) = tcping_and_select_best(app).await;
    let login_res = check_and_relogin(app).await;
    let login_msg = match &login_res {
        Ok(m) => m.clone(),
        Err(e) => {
            keep_alive_state().lock().unwrap().last_message = e.1.clone();
            e.1.clone()
        }
    };
    json!({
        "ok": best_api.is_some() || best_cdn.is_some(),
        "apiDomain": api_domain(app),
        "imgCdn": img_cdn_setting(app),
        "bestApi": best_api,
        "bestApiMs": best_api_ms,
        "bestCdn": best_cdn,
        "bestCdnMs": best_cdn_ms,
        "loginStatus": login_msg,
    })
}

pub(crate) async fn keep_alive_worker(app: App) {
    let mut ticker = tokio::time::interval(Duration::from_secs(15));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_slot: Option<(u16, u16, u16, u16, u16)> = None;
    loop {
        ticker.tick().await;
        if app.config()["jm"]["autoKeepAlive"].as_bool() != Some(true) {
            continue;
        }
        let clock = local_clock_now();
        let slot = (clock.year, clock.month, clock.day, clock.hour, clock.minute);
        if last_slot == Some(slot) {
            continue;
        }
        let task = scheduled_task_for(clock);
        if task == KeepAliveTask::None {
            continue;
        }
        last_slot = Some(slot);

        match task {
            KeepAliveTask::DailyRefreshTcpingLogin => {
                let r = lines(&app, true).await;
                if r["refreshed"].as_bool() == Some(true) {
                    keep_alive_state().lock().unwrap().last_refresh_at = Some(now());
                }
                let (_, api_ms, _, cdn_ms) = tcping_and_select_best(&app).await;
                let login_msg = match check_and_relogin(&app).await {
                    Ok(m) => m,
                    Err(e) => format!("自动检查登录失败：{}", e.1),
                };
                keep_alive_state().lock().unwrap().last_message = format!(
                    "00:10 定时维护：已刷新线路 · API {} · CDN {} · {}",
                    api_ms.map(|v| format!("{v}ms")).unwrap_or_else(|| "超时".into()),
                    cdn_ms.map(|v| format!("{v}ms")).unwrap_or_else(|| "超时".into()),
                    login_msg
                );
            }
            KeepAliveTask::TcpingAndCheckLogin => {
                let (_, api_ms, _, cdn_ms) = tcping_and_select_best(&app).await;
                let login_msg = match check_and_relogin(&app).await {
                    Ok(m) => m,
                    Err(e) => format!("自动检查登录失败：{}", e.1),
                };
                keep_alive_state().lock().unwrap().last_message = format!(
                    ":{:02} 测速优选：API {} · CDN {} · {}",
                    clock.minute,
                    api_ms.map(|v| format!("{v}ms")).unwrap_or_else(|| "超时".into()),
                    cdn_ms.map(|v| format!("{v}ms")).unwrap_or_else(|| "超时".into()),
                    login_msg
                );
            }
            KeepAliveTask::CheckLoginOnly => {
                if let Err(e) = check_and_relogin(&app).await {
                    let mut st = keep_alive_state().lock().unwrap();
                    st.last_check_at = Some(now());
                    st.last_message = format!(":40 检查登录失败：{}", e.1);
                }
            }
            KeepAliveTask::None => {}
        }
    }
}

pub(crate) async fn status(app: &App) -> Value {
    let probe = async {
        *setting_cache().lock().unwrap() = None;
        let setting = ensure_setting(app).await?;
        let active_img = effective_img_host(app, &setting.img_host);
        if !avs_cookie(app).is_empty() {
            let _ = request_api(app, Method::POST, EP_LOGIN, &[], None, false, None).await?;
        }
        Ok::<String, Error>(active_img)
    };
    match tokio::time::timeout(Duration::from_secs(30), probe).await {
        Ok(Ok(img_host)) => json!({"ok":true,"domain":api_domain(app),"imgHost":img_host}),
        Ok(Err(e)) => json!({"ok":false,"error":e.1,"domain":api_domain(app)}),
        Err(_) => json!({"ok":false,"error":"连接超时（30 秒）","domain":api_domain(app)}),
    }
}

fn id_str(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| matches(r"^[1-9]\d{0,9}$", s))
        .map(str::to_owned)
        .or_else(|| value.as_u64().filter(|n| *n > 0).map(|n| n.to_string()))
}

fn count_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.trim().replace(',', "").parse().ok()))
}

fn album_cover_url(img_host: &str, gid: &str, thumb_raw: &str) -> String {
    if thumb_raw.starts_with("http://") || thumb_raw.starts_with("https://") {
        thumb_raw.to_owned()
    } else if thumb_raw.starts_with('/') {
        format!("{img_host}{thumb_raw}")
    } else if !thumb_raw.is_empty() && !thumb_raw.contains('/') {
        format!("{img_host}{}", ffi::media_path(MEDIA_ALBUM_FILE, 0, thumb_raw))
    } else {
        let gid_num: u64 = gid.parse().unwrap_or(0);
        format!("{img_host}{}", ffi::media_path(MEDIA_ALBUM_ID, gid_num, ""))
    }
}

pub(crate) async fn preview(app: &App, gid: &str, photo: bool) -> Result<Value> {
    if !valid_gallery(gid, gid) {
        return Err(error(400, "Invalid gallery id"));
    }
    let setting = ensure_setting(app).await?;
    let img_host = effective_img_host(app, &setting.img_host);
    let mut album_id = gid.to_owned();
    if photo {
        let chapter = raw_chapter(app, gid).await?;
        if let Some(id) = id_str(&chapter["series_id"]).filter(|id| valid_gallery(id, id)) {
            album_id = id;
        }
    }
    let mut album = raw_album(app, &album_id).await?;
    if !album.is_object() {
        return Err(error(502, "Invalid JM album"));
    }
    album["id"] = json!(album_id);
    if album["author"].is_array() {
        album["author"] = album["author"][0].clone();
    }
    let mut result = card(&album, &img_host).ok_or_else(|| error(502, "Invalid JM album"))?;
    if photo {
        result["token"] = json!(gid);
    }
    Ok(result)
}

fn card(item: &Value, img_host: &str) -> Option<Value> {
    let gid = id_str(&item["id"]).or_else(|| id_str(&item["aid"]))?;
    let title = item["name"]
        .as_str()
        .or_else(|| item["title"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let author = item["author"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let category = item["category"]["title"]
        .as_str()
        .or_else(|| item["category_sub"]["title"].as_str())
        .or_else(|| item["category"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let thumb = album_cover_url(img_host, &gid, string(&item["image"]).trim());
    let favorites = count_u64(&item["likes"]);
    Some(json!({
        "gid": gid,
        "token": gid,
        "title": title,
        "titleJpn": null,
        "thumb": thumb,
        "pages": null,
        "favorites": favorites,
        "language": null,
        "category": category,
        "rating": null,
        "uploader": author,
    }))
}

fn has_next_page(page: u64, count: usize, total: u64) -> bool {
    if count == 0 {
        return false;
    }
    if total > 0 {
        let per_page = if page == 1 {
            count as u64
        } else if count >= 80 {
            80
        } else {
            count as u64
        };
        if page == 1 {
            return (count as u64) < total;
        }
        return count >= 20 && (page - 1) * per_page + (count as u64) < total;
    }
    count >= 20
}

fn is_hidden_promote_section(title: &str) -> bool {
    let t = title.trim();
    t == "連載更新→右滑看更多→"
        || ((t.contains("連載更新") || t.contains("连载更新")) && t.contains("右滑看更多"))
}

pub(crate) async fn list(app: &App, query: Query) -> Result<Value> {
    let setting = ensure_setting(app).await?;
    let img_host = effective_img_host(app, &setting.img_host);
    let page = ["next", "prev"]
        .iter()
        .find_map(|key| q(&query, key).parse::<u64>().ok())
        .filter(|n| (1..=10_000).contains(n))
        .unwrap_or(1);
    let kind = q(&query, "type");

    if kind == "favorites" {
        if avs_cookie(app).is_empty() {
            return Err(error(401, "请先在管理页登录 18comic 账号以查看收藏"));
        }
        let folder_id = match q(&query, "favcat") {
            "" | "all" => "0",
            v => v,
        };
        let sort = match q(&query, "sort") {
            "mp" => "mp",
            _ => "mr",
        };
        let data = get_api(
            app,
            EP_FAVORITE,
            &[
                ("page", page.to_string()),
                ("folder_id", folder_id.to_owned()),
                ("o", sort.to_owned()),
            ],
        )
        .await?;
        let items = data["list"]
            .as_array()
            .or_else(|| data["content"].as_array())
            .cloned()
            .unwrap_or_default();
        let total = count_u64(&data["total"]).unwrap_or(0);
        let galleries: Vec<_> = items
            .iter()
            .filter_map(|it| card(it, &img_host))
            .collect();
        let mut fav_cats = vec![json!({"index": "0", "name": "全部收藏", "count": total})];
        for folder in data["folder_list"].as_array().into_iter().flatten() {
            let Some(fid) = id_str(&folder["FID"]).or_else(|| id_str(&folder["id"])) else {
                continue;
            };
            let name = string(&folder["name"]).trim();
            if !name.is_empty() && fid != "0" {
                fav_cats.push(json!({
                    "index": fid,
                    "name": name,
                    "count": count_u64(&folder["total"]).unwrap_or(0),
                }));
            }
        }
        let has_next = has_next_page(page, items.len(), total);
        return Ok(json!({
            "galleries": galleries,
            "next": has_next.then(|| (page + 1).to_string()),
            "prev": (page > 1).then(|| (page - 1).to_string()),
            "favCats": fav_cats,
            "notice": if galleries.is_empty() { Some("当前收藏夹暂无本子") } else { None },
        }));
    }

    if kind == "popular" {
        let week_meta = get_api(app, EP_WEEK, &[]).await?;
        let categories: Vec<Value> = week_meta["categories"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let id = c["id"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| c["id"].as_u64().map(|n| n.to_string()))?;
                let title = string(&c["time"]).trim().to_owned();
                let label = if title.is_empty() {
                    string(&c["title"]).trim().to_owned()
                } else {
                    title
                };
                Some(json!({"id": id, "title": label}))
            })
            .collect();
        let types: Vec<Value> = week_meta["type"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                let id = string(&t["id"]).trim();
                let title = string(&t["title"]).trim();
                (!id.is_empty()).then(|| json!({"id": id, "title": title}))
            })
            .collect();
        let selected_id = match q(&query, "weekId") {
            "" => categories
                .first()
                .and_then(|c| c["id"].as_str())
                .unwrap_or("0")
                .to_owned(),
            v => v.to_owned(),
        };
        let selected_type = match q(&query, "weekType") {
            "" => types
                .first()
                .and_then(|t| t["id"].as_str())
                .unwrap_or("all")
                .to_owned(),
            v => v.to_owned(),
        };
        let data = get_api(
            app,
            EP_WEEK_FILTER,
            &[
                ("id", selected_id.clone()),
                ("type", selected_type.clone()),
                ("page", (page - 1).to_string()),
            ],
        )
        .await?;
        let items = data["list"]
            .as_array()
            .or_else(|| data["content"].as_array())
            .cloned()
            .unwrap_or_default();
        let total = count_u64(&data["total"]).unwrap_or(0);
        let galleries: Vec<_> = items
            .iter()
            .filter_map(|it| card(it, &img_host))
            .collect();
        let has_next = has_next_page(page, items.len(), total);
        return Ok(json!({
            "galleries": galleries,
            "next": has_next.then(|| (page + 1).to_string()),
            "prev": (page > 1).then(|| (page - 1).to_string()),
            "favCats": [],
            "weekFilters": {
                "categories": categories,
                "types": types,
                "selectedId": selected_id,
                "selectedType": selected_type,
            },
            "notice": if galleries.is_empty() { Some("本周暂无推荐内容") } else { None },
        }));
    }

    if kind == "watched" {
        let requested_id = q(&query, "promoteId").trim();
        let promote = get_api(app, EP_PROMOTE, &[("page", "0".into())]).await?;
        let blocks = promote.as_array().cloned().unwrap_or_default();
        let sections: Vec<Value> = blocks
            .iter()
            .filter_map(|b| {
                let id = b["id"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| b["id"].as_u64().map(|n| n.to_string()))?;
                let title = string(&b["title"]).trim();
                (!title.is_empty() && !is_hidden_promote_section(title))
                    .then(|| json!({"id": id, "title": title}))
            })
            .collect();

        let selected_id = if !requested_id.is_empty()
            && sections.iter().any(|s| s["id"] == requested_id)
        {
            requested_id.to_owned()
        } else {
            sections
                .iter()
                .find(|s| string(&s["title"]).to_ascii_uppercase().contains("C108"))
                .or_else(|| sections.first())
                .and_then(|s| s["id"].as_str())
                .unwrap_or("0")
                .to_owned()
        };

        let (items, total) = if page > 1 || (!requested_id.is_empty() && selected_id != "0") {
            let list_data = get_api(
                app,
                EP_PROMOTE_LIST,
                &[("id", selected_id.clone()), ("page", page.to_string())],
            )
            .await?;
            (
                list_data["list"]
                    .as_array()
                    .or_else(|| list_data["content"].as_array())
                    .cloned()
                    .unwrap_or_default(),
                count_u64(&list_data["total"]).unwrap_or(0),
            )
        } else {
            let chosen = blocks
                .iter()
                .filter(|b| !is_hidden_promote_section(string(&b["title"])))
                .find(|b| {
                    b["id"].as_str().is_some_and(|s| s == selected_id)
                        || b["id"].as_u64().is_some_and(|n| n.to_string() == selected_id)
                })
                .or_else(|| {
                    blocks
                        .iter()
                        .find(|b| !is_hidden_promote_section(string(&b["title"])))
                });
            let items = chosen
                .and_then(|b| b["content"].as_array().or_else(|| b["list"].as_array()))
                .cloned()
                .unwrap_or_default();
            let total = chosen.and_then(|b| count_u64(&b["total"])).unwrap_or(0);
            (items, total)
        };
        let galleries: Vec<_> = items
            .iter()
            .filter_map(|it| card(it, &img_host))
            .collect();
        let has_next = if selected_id == "0" {
            false
        } else if total > 0 {
            has_next_page(page, items.len(), total)
        } else {
            page == 1 && !galleries.is_empty()
        };
        return Ok(json!({
            "galleries": galleries,
            "next": has_next.then(|| (page + 1).to_string()),
            "prev": (page > 1).then(|| (page - 1).to_string()),
            "favCats": [],
            "promoteSections": sections,
            "selectedPromoteId": selected_id,
            "notice": if galleries.is_empty() { Some("当前推荐板块暂无内容") } else { None },
        }));
    }

    let sort = match q(&query, "sort") {
        "" | "mr" | "date" => "mr",
        "mv" | "popular" => "mv",
        "mv_t" | "popular-today" => "mv_t",
        "mv_w" | "popular-week" => "mv_w",
        "mv_m" | "popular-month" => "mv_m",
        "mp" => "mp",
        "tf" => "tf",
        _ => "mr",
    };
    let mut search = q(&query, "search").trim().to_owned();
    if search.is_empty() && kind == "tag" {
        let tag = q(&query, "tag").trim();
        if let Some((_, val)) = tag.split_once(':') {
            search = val.replace(['"', '$'], "");
        } else {
            search = tag.replace(['"', '$'], "");
        }
    }

    if !search.is_empty() {
        let bare = search.strip_prefix("JM").or_else(|| search.strip_prefix("jm"));
        let normalized_search = match bare {
            Some(num) if matches(r"^[1-9]\d{0,9}$", num.trim()) => num.trim().to_owned(),
            _ => search,
        };
        let data = get_api(
            app,
            EP_SEARCH,
            &[
                ("search_query", normalized_search),
                ("page", page.to_string()),
                ("o", sort.to_owned()),
                ("main_tag", "0".into()),
            ],
        )
        .await?;
        if let Some(redirect) = id_str(&data["redirect_aid"]) {
            let album = raw_album(app, &redirect).await?;
            let galleries: Vec<_> = card(&album, &img_host).into_iter().collect();
            return Ok(json!({
                "galleries": galleries,
                "next": Value::Null,
                "prev": Value::Null,
                "favCats": [],
                "notice": if galleries.is_empty() { Some("找不到指定车号本子") } else { None },
            }));
        }
        let items = data["content"]
            .as_array()
            .or_else(|| data["list"].as_array())
            .cloned()
            .unwrap_or_default();
        let total = count_u64(&data["total"]).unwrap_or(0);
        let galleries: Vec<_> = items
            .iter()
            .filter_map(|it| card(it, &img_host))
            .collect();
        let has_next = has_next_page(page, items.len(), total);
        return Ok(json!({
            "galleries": galleries,
            "next": has_next.then(|| (page + 1).to_string()),
            "prev": (page > 1).then(|| (page - 1).to_string()),
            "favCats": [],
            "notice": if galleries.is_empty() { Some("18comic 上没有符合条件的本子") } else { None },
        }));
    }

    let category = match q(&query, "cats") {
        "" => "0",
        c if matches(r"^[a-zA-Z0-9_]{1,32}$", c) => c,
        _ => "0",
    };
    let data = get_api(
        app,
        EP_CATEGORIES_FILTER,
        &[
            ("page", page.to_string()),
            ("o", sort.to_owned()),
            ("c", category.to_owned()),
        ],
    )
    .await?;
    let items = data["content"]
        .as_array()
        .or_else(|| data["list"].as_array())
        .cloned()
        .unwrap_or_default();
    let total = count_u64(&data["total"]).unwrap_or(0);
    let galleries: Vec<_> = items
        .iter()
        .filter_map(|it| card(it, &img_host))
        .collect();
    let has_next = has_next_page(page, items.len(), total);
    Ok(json!({
        "galleries": galleries,
        "next": has_next.then(|| (page + 1).to_string()),
        "prev": (page > 1).then(|| (page - 1).to_string()),
        "favCats": [],
        "notice": if galleries.is_empty() { Some("当前分类暂无内容") } else { None },
    }))
}

fn forum_comment(row: &Value) -> Value {
    let name = row["nickname"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| string(&row["username"]));
    let body = cached_regex(r"(?i)<br\s*/?>").replace_all(string(&row["content"]), "\n");
    let text = scraper::Html::parse_fragment(&body)
        .root_element()
        .text()
        .collect::<String>();
    let replies: Vec<_> = row["replys"]
        .as_array()
        .into_iter()
        .flatten()
        .map(forum_comment)
        .collect();
    json!({"head":name,"score":string(&row["addtime"]),"text":text.trim(),"replies":replies})
}

pub(crate) async fn comments(app: &App, gid: &str, page: u64) -> Result<Value> {
    let data = get_api(
        app,
        EP_FORUM,
        &[
            ("mode", "all".into()),
            ("aid", gid.into()),
            ("page", page.to_string()),
        ],
    )
    .await?;
    let rows = data["list"]
        .as_array()
        .ok_or_else(|| error(502, "Invalid JM comments"))?;
    let comments: Vec<_> = rows.iter().map(forum_comment).collect();
    Ok(json!({"comments":comments,"total":count_u64(&data["total"])}))
}

#[test]
fn forum_preserves_replies_and_breaks() {
    let item = forum_comment(
        &json!({"username":"A","content":"a<br>b &amp; c","replys":[{"nickname":"B","content":"reply"}]}),
    );
    assert_eq!(item["text"], "a\nb & c");
    assert_eq!(item["replies"][0]["head"], "B");
}

async fn raw_album(app: &App, gid: &str) -> Result<Value> {
    let cache = cache_bucket(&ALBUM_CACHE);
    if let Some((time, value)) = cache.lock().unwrap().get(gid)
        && time.elapsed() < CACHE_TTL
    {
        return Ok(value.clone());
    }
    let value = get_api(app, EP_ALBUM, &[("id", gid.to_owned())]).await?;
    let mut cache = cache.lock().unwrap();
    if cache.len() >= CACHE_SIZE {
        cache.retain(|_, (time, _)| time.elapsed() < CACHE_TTL);
        if cache.len() >= CACHE_SIZE {
            cache.clear();
        }
    }
    cache.insert(gid.to_owned(), (Instant::now(), value.clone()));
    Ok(value)
}

fn invalidate_album(gid: &str) {
    cache_bucket(&ALBUM_CACHE).lock().unwrap().remove(gid);
}

async fn raw_chapter(app: &App, chapter_id: &str) -> Result<Value> {
    let domain = api_domain(app);
    let cache_key = format!("{domain}:{chapter_id}");
    let cache = cache_bucket(&CHAPTER_CACHE);
    if let Some((time, value)) = cache.lock().unwrap().get(&cache_key)
        && time.elapsed() < CACHE_TTL
    {
        return Ok(value.clone());
    }
    let query = [("id", chapter_id.to_owned())];
    let primary = request_api_on_domain(
        app,
        &domain,
        Method::GET,
        EP_CHAPTER,
        &query,
        None,
        false,
        None,
    )
    .await
    .map(|(value, _)| value);
    let value = match primary {
        Ok(value) if chapter_images(&value).next().is_some() => value,
        Err(err) if err.0 < 500 => return Err(err),
        incomplete => {
            // Some lines return chapter metadata with an empty image list.
            let mut seen = HashSet::from([domain]);
            let hosts = std::iter::once(ffi::default_api_domain())
                .chain(ffi::api_domains())
                .filter(|host| !host.is_empty() && seen.insert(host.clone()))
                .take(3);
            let query = &query;
            let mut attempts = stream::iter(hosts)
                .map(|host| async move {
                    request_api_on_domain(
                        app,
                        &host,
                        Method::GET,
                        EP_CHAPTER,
                        query,
                        None,
                        false,
                        Some(""),
                    )
                    .await
                })
                .buffer_unordered(3);
            let fallback = tokio::time::timeout(Duration::from_secs(8), async {
                while let Some(attempt) = attempts.next().await {
                    if let Ok((value, _)) = attempt
                        && chapter_images(&value).next().is_some()
                    {
                        return Some(value);
                    }
                }
                None
            })
            .await;
            match fallback {
                Ok(Some(value)) => value,
                _ => return incomplete,
            }
        }
    };
    let mut cache = cache.lock().unwrap();
    if cache.len() >= CACHE_SIZE {
        cache.retain(|_, (time, _)| time.elapsed() < CACHE_TTL);
        if cache.len() >= CACHE_SIZE {
            cache.clear();
        }
    }
    cache.insert(cache_key, (Instant::now(), value.clone()));
    Ok(value)
}

fn chapter_images(chapter: &Value) -> impl Iterator<Item = &str> {
    chapter["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

pub(crate) async fn chapter_page_count(app: &App, chapter_id: &str) -> Result<u64> {
    Ok(chapter_images(&raw_chapter(app, chapter_id).await?).count() as u64)
}

fn percent_encode(raw: &str) -> String {
    percent_encoding::utf8_percent_encode(raw, percent_encoding::NON_ALPHANUMERIC).to_string()
}

fn jm_img_proxy(raw_url: &str, aid: u64, img_name: &str, sid: u64) -> String {
    format!(
        "/api/img?u={}&jm_aid={aid}&jm_img={}&jm_sid={sid}",
        percent_encode(raw_url),
        percent_encode(img_name),
    )
}

fn native_image_proxy(raw_url: &str) -> String {
    format!("/api/img?u={}", percent_encode(raw_url))
}

pub(crate) async fn gallery(app: &App, gid: &str, token: &str) -> Result<Value> {
    if !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery id"));
    }
    let setting = ensure_setting(app).await?;
    let img_host = effective_img_host(app, &setting.img_host);
    let album = raw_album(app, gid).await?;

    let mut chapters: Vec<Value> = album["series"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, s)| {
            let cid = id_str(&s["id"])?;
            let sort = id_str(&s["sort"]).unwrap_or_else(|| (index + 1).to_string());
            let name = string(&s["name"]).trim().to_owned();
            let label = if !name.is_empty() {
                name
            } else {
                format!("第{sort}话")
            };
            Some(json!({"id": cid, "sort": sort, "name": label}))
        })
        .collect();

    let chapter_id = if chapters.is_empty() {
        chapters.push(json!({"id": gid, "sort": "1", "name": "全一话"}));
        gid.to_owned()
    } else if chapters.iter().any(|c| c["id"] == token) {
        token.to_owned()
    } else {
        string(&chapters[0]["id"]).to_owned()
    };
    for c in &mut chapters {
        let active = c["id"] == chapter_id;
        c["active"] = json!(active);
    }

    let chapter = raw_chapter(app, &chapter_id).await?;
    let aid_num: u64 = chapter_id.parse().unwrap_or(0);
    let sid = chapter["scramble_id"]
        .as_u64()
        .or_else(|| chapter["scramble_id"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(setting.scramble_id);
    let thumbs: Vec<_> = chapter_images(&chapter)
        .enumerate()
        .map(|(idx, name)| {
            let page_num = idx + 1;
            let raw_url = format!(
                "{img_host}{}",
                ffi::media_path(MEDIA_PHOTO_FILE, aid_num, name)
            );
            json!({
                "page": page_num,
                "ptoken": chapter_id,
                "title": format!("第 {page_num} 页"),
                "sprite": {
                    "url": jm_img_proxy(&raw_url, aid_num, name, sid),
                    "nativeSrc": native_image_proxy(&raw_url),
                    "segments": scramble_num(aid_num, name, sid),
                    "x": 0,
                    "y": 0,
                    "w": 100,
                    "h": 142
                }
            })
        })
        .collect();

    let mut groups = Vec::new();
    for (field, ns, label) in [
        ("author", "artist", "作者"),
        ("works", "parody", "作品"),
        ("actors", "character", "角色"),
        ("tags", "tag", "标签"),
    ] {
        let list: Vec<_> = album[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let name = v.as_str()?.trim();
                (!name.is_empty()).then(|| json!({"name": name, "translation": name, "ns": ns}))
            })
            .collect();
        if !list.is_empty() {
            groups.push(json!({"namespace": ns, "translation": label, "tags": list}));
        }
    }

    let mut info = serde_json::Map::new();
    info.insert("车号".into(), json!(format!("JM{gid}")));
    if chapters.len() > 1 {
        info.insert("章节数".into(), json!(chapters.len()));
    }
    if let Some(views) = album["total_views"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        info.insert("浏览量".into(), json!(views));
    } else if let Some(views) = album["total_views"].as_u64() {
        info.insert("浏览量".into(), json!(views));
    }
    if let Some(likes) = count_u64(&album["likes"]) {
        info.insert("喜欢数".into(), json!(likes));
    }
    let desc = string(&album["description"]).trim();
    if !desc.is_empty() {
        info.insert("简介".into(), json!(desc));
    }

    let uploader = album["author"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let favorited = album["is_favorite"].as_bool().unwrap_or(false);
    let cover = album_cover_url(&img_host, gid, "");
    let pages_count = thumbs.len() as u64;

    Ok(json!({
        "title": album["name"],
        "titleJpn": null,
        "category": album["category"]["title"].as_str().unwrap_or("18comic"),
        "uploader": uploader,
        "cover": cover,
        "info": info,
        "pages": pages_count,
        "rating": null,
        "ratingCount": 0,
        "favorited": favorited,
        "favoriteName": if favorited { Some("已收藏") } else { None::<&str> },
        "tags": groups,
        "thumbs": thumbs,
        "detailPageCount": 1,
        "detailPage": 0,
        "comments": [],
        "chapters": chapters,
        "activeChapter": chapter_id,
        "site": "jm",
    }))
}

pub(crate) async fn favorite(
    app: &App,
    gid: &str,
    token: &str,
    body: Option<&Value>,
) -> Result<Value> {
    if !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery id"));
    }
    if avs_cookie(app).is_empty() {
        return Err(error(401, "请先在管理页登录 18comic 账号"));
    }
    let fresh = get_api(app, EP_ALBUM, &[("id", gid.to_owned())]).await?;
    let current = fresh["is_favorite"].as_bool().unwrap_or(false);
    let Some(body) = body else {
        return Ok(json!({ "favorited": current }));
    };
    let want = body["favorited"]
        .as_bool()
        .ok_or_else(|| error(400, "无效的收藏操作"))?;
    if want != current {
        let form = [("aid", gid.to_owned())];
        let _ = request_api(app, Method::POST, EP_FAVORITE, &[], Some(&form), false, None).await?;
        invalidate_album(gid);
    }
    Ok(json!({ "ok": true, "favorited": want }))
}

pub(crate) async fn page(app: &App, gid: &str, token: &str, page: &str) -> Result<Value> {
    if !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery id"));
    }
    if !matches(r"^[1-9]\d{0,6}$", page) {
        return Err(error(400, "Invalid page id"));
    }
    let number: usize = page.parse().unwrap_or(0);
    let setting = ensure_setting(app).await?;
    let img_host = effective_img_host(app, &setting.img_host);
    let chapter = raw_chapter(app, token).await?;
    let name = chapter_images(&chapter)
        .nth(number.saturating_sub(1))
        .ok_or_else(|| error(404, format!("找不到第 {number} 页")))?;
    let aid_num: u64 = token.parse().unwrap_or(0);
    let sid = chapter["scramble_id"]
        .as_u64()
        .or_else(|| chapter["scramble_id"].as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(setting.scramble_id);
    let raw_url = format!("{img_host}{}", ffi::media_path(MEDIA_PHOTO_FILE, aid_num, name));
    let proxied = jm_img_proxy(&raw_url, aid_num, name, sid);
    let referer = referer_for(app);
    Ok(json!({
        "src": proxied,
        "nativeSrc": native_image_proxy(&raw_url),
        "segments": scramble_num(aid_num, name, sid),
        "rawUrl": raw_url,
        "nl": null,
        "referer": referer,
        "original": proxied,
        "info": name,
        "jm": { "aid": aid_num, "img": name, "sid": sid },
    }))
}

pub(crate) async fn watch_list(app: &App) -> Vec<Value> {
    if avs_cookie(app).is_empty() {
        return Vec::new();
    }
    let Ok(data) = get_api(app, EP_WATCH_LIST, &[("page", "1".into())]).await else {
        return Vec::new();
    };
    let items = data["list"]
        .as_array()
        .or_else(|| data["content"].as_array())
        .or_else(|| data.as_array())
        .cloned()
        .unwrap_or_default();
    let stamp = now();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let Some(gid) = id_str(&item["id"]).or_else(|| id_str(&item["aid"])) else {
            continue;
        };
        if !seen.insert(gid.clone()) {
            continue;
        }
        let token = id_str(&item["last_chapter_id"])
            .or_else(|| id_str(&item["chapter_id"]))
            .unwrap_or_else(|| gid.clone());
        let title = item["name"]
            .as_str()
            .or_else(|| item["title"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&gid);
        let page = count_u64(&item["page"]).unwrap_or(1).max(1);
        let total = count_u64(&item["total"]).unwrap_or(page).max(page);
        let time = count_u64(&item["update_at"])
            .map(|s| if s < 10_000_000_000 { s * 1000 } else { s })
            .unwrap_or(stamp);
        out.push(json!({
            "site": "jm",
            "gid": gid,
            "token": token,
            "title": title,
            "page": page,
            "total": total,
            "time": time,
            "cloud": true,
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn chapter_pages_use_only_nonempty_image_names() {
        let chapter = json!({"images": [" 00001.webp ", null, "", "00002.webp"]});
        assert_eq!(
            chapter_images(&chapter).collect::<Vec<_>>(),
            ["00001.webp", "00002.webp"]
        );
        assert!(chapter_images(&json!({"images": []})).next().is_none());
    }

    #[test]
    fn extract_avs_prefers_last_valid_cookie() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::SET_COOKIE,
            HeaderValue::from_static("AVS=deleted; path=/"),
        );
        headers.append(
            header::SET_COOKIE,
            HeaderValue::from_static("AVS=first_cookie; path=/; HttpOnly"),
        );
        headers.append(
            header::SET_COOKIE,
            HeaderValue::from_static("ipm5=abc123; path=/"),
        );
        headers.append(
            header::SET_COOKIE,
            HeaderValue::from_static("AVS=latest_valid; path=/; Secure"),
        );
        headers.append(
            header::SET_COOKIE,
            HeaderValue::from_static("AVS=deleted; path=/"),
        );
        assert_eq!(extract_avs(&headers).as_deref(), Some("latest_valid"));
    }

    #[test]
    fn normalize_img_cdn_handles_auto_main_and_domains() {
        assert_eq!(normalize_img_cdn("").as_deref(), Some(""));
        assert_eq!(normalize_img_cdn("auto").as_deref(), Some(""));
        assert_eq!(normalize_img_cdn("AUTO").as_deref(), Some(""));
        assert_eq!(normalize_img_cdn("main").as_deref(), Some("main"));
        assert_eq!(
            normalize_img_cdn("https://CDN-MSP2.JMAPIPROXY2.CC/").as_deref(),
            Some("cdn-msp2.jmapiproxy2.cc")
        );
        assert!(normalize_img_cdn("http://localhost:8080").is_none());
    }

    #[test]
    fn jcon_presets_and_version_comparison_work() {
        let apis = ffi::api_domains();
        let cdns = ffi::img_cdn_domains();
        let servers = ffi::domain_server_urls();
        assert!(!apis.is_empty());
        assert!(!cdns.is_empty());
        assert!(!servers.is_empty());
        assert!(version_is_newer("2.1.15", "2.1.14"));
        assert!(!version_is_newer("2.1.14", "2.1.14"));
        assert!(!version_is_newer("2.0.13", "2.1.14"));

        let parsed = parse_live_lines(&json!({
            "jm3_Server": [["www.cdnutc.club", "線路1"], ["www.cdnutc.cc", "線路2"]],
            "Server": ["www.cdnutc.club", "www.cdngwc.net"]
        }));
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], ("www.cdnutc.club".to_owned(), "線路1".to_owned()));
        assert_eq!(parsed[2].0, "www.cdngwc.net");
    }

    #[test]
    fn local_clock_and_keep_alive_schedule_work() {
        let now_clock = local_clock_now();
        assert!((2020..=2100).contains(&now_clock.year));
        assert!((1..=12).contains(&now_clock.month));
        assert!((1..=31).contains(&now_clock.day));
        assert!(now_clock.hour < 24 && now_clock.minute < 60);

        let slot = |hour, minute| LocalClock {
            year: 2026,
            month: 12,
            day: 2,
            hour,
            minute,
        };
        assert_eq!(
            scheduled_task_for(slot(0, 10)),
            KeepAliveTask::DailyRefreshTcpingLogin
        );
        assert_eq!(
            scheduled_task_for(slot(15, 10)),
            KeepAliveTask::TcpingAndCheckLogin
        );
        assert_eq!(scheduled_task_for(slot(15, 40)), KeepAliveTask::CheckLoginOnly);
        assert_eq!(scheduled_task_for(slot(0, 40)), KeepAliveTask::CheckLoginOnly);
        assert_eq!(scheduled_task_for(slot(15, 0)), KeepAliveTask::None);
    }

    #[test]
    fn hidden_promote_section_is_filtered_out() {
        assert!(is_hidden_promote_section("連載更新→右滑看更多→"));
        assert!(is_hidden_promote_section("连载更新→右滑看更多→"));
        assert!(!is_hidden_promote_section("C108同人精選"));
        assert!(!is_hidden_promote_section("最新漢化"));
    }
}
