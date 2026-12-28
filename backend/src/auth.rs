use super::*;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::net::IpAddr;
use subtle::ConstantTimeEq;

// Keep the 13-digit timestamp format used by existing signed cookies.
const NO_DEADLINE: u64 = 9_999_999_999_999;
pub(super) const DEFAULT_ADMIN_USERNAME: &str = "admin";
pub(super) const DEFAULT_RETAINED_DAYS: u64 = 30;
const MAX_RETAINED_DAYS: u64 = 3650;
const DAY_MS: u64 = 86_400_000;

pub(super) fn admin_username(cfg: &Value) -> &str {
    let raw = string(&cfg["adminUsername"]).trim();
    if raw.is_empty() {
        DEFAULT_ADMIN_USERNAME
    } else {
        raw
    }
}

pub(super) fn account_username(cfg: &Value, user: Option<&str>) -> String {
    match user {
        None => admin_username(cfg).to_owned(),
        Some(id) => string(&cfg["users"][id]["remark"]).trim().to_owned(),
    }
}

pub(super) fn valid_username(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.chars().count() <= 80
        && !trimmed.chars().any(char::is_control)
}

pub(super) fn username_taken(cfg: &Value, candidate: &str, ignore_user: Option<&str>) -> bool {
    let lower = candidate.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    if ignore_user != Some("__admin__") && admin_username(cfg).to_lowercase() == lower {
        return true;
    }
    cfg["users"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(id, row)| {
            ignore_user != Some(id.as_str())
                && string(&row["remark"]).trim().to_lowercase() == lower
        })
}

pub(super) fn set_admin_username(app: &App, body: &Value) -> Result<Value> {
    set_current_username(app, None, body)
}

pub(super) fn set_current_username(app: &App, user: Option<&str>, body: &Value) -> Result<Value> {
    let name = string(&body["username"]).trim();
    if !valid_username(name) {
        return Err(error(400, "请输入 1–80 个字符的用户名"));
    }
    app.update(|cfg| {
        if let Some(id) = user {
            if !cfg["users"][id].is_object() {
                return Err(error(404, "找不到普通用户"));
            }
            if username_taken(cfg, name, Some(id)) {
                return Err(error(409, "此用户名已被使用"));
            }
            cfg["users"][id]["remark"] = json!(name);
        } else {
            if username_taken(cfg, name, Some("__admin__")) {
                return Err(error(409, "此用户名已被使用"));
            }
            cfg["adminUsername"] = json!(name);
        }
        Ok(json!({"username": name}))
    })
}

pub(super) fn timeout(cfg: &Value) -> u64 {
    cfg["sessionMinutes"]
        .as_u64()
        .filter(|n| *n <= 525600)
        .unwrap_or(0)
}

pub(super) fn retained_days(cfg: &Value) -> u64 {
    cfg["retainedSessionDays"]
        .as_u64()
        .filter(|n| *n <= MAX_RETAINED_DAYS)
        .unwrap_or(DEFAULT_RETAINED_DAYS)
}

pub(super) fn timeout_settings(cfg: &Value) -> Value {
    json!({
        "minutes": timeout(cfg),
        "retainedDays": retained_days(cfg),
    })
}

pub(super) fn set_timeout(app: &App, body: &Value) -> Result<Value> {
    let minutes = match body.get("minutes") {
        Some(v) => Some(
            v.as_u64()
                .filter(|n| *n <= 525600)
                .ok_or_else(|| error(400, "会话有效期应为 1–525600 分钟，0 表示关闭"))?,
        ),
        None => None,
    };
    let retained = match body.get("retainedDays") {
        Some(v) => Some(
            v.as_u64()
                .filter(|n| *n <= MAX_RETAINED_DAYS)
                .ok_or_else(|| error(400, "重置会话时间应为 1–3650 日，0 表示关闭"))?,
        ),
        None => None,
    };
    if minutes.is_none() && retained.is_none() {
        return Err(error(400, "请输入有效的会话设置"));
    }
    app.update(|cfg| {
        if let Some(m) = minutes {
            cfg["sessionMinutes"] = json!(m);
            if m > 0
                && let Some(records) = cfg["sessions"].as_object_mut()
            {
                let deadline = now() + m * 60_000;
                for row in records.values_mut() {
                    if row["expires"]
                        .as_u64()
                        .is_some_and(|expiry| expiry > deadline)
                    {
                        row["expires"] = json!(deadline);
                    }
                }
            }
        }
        if let Some(days) = retained {
            cfg["retainedSessionDays"] = json!(days);
            if days == 0 {
                cfg["retainedSessions"] = json!({});
            } else if let Some(records) = cfg["retainedSessions"].as_object_mut() {
                let deadline = now().saturating_add(days.saturating_mul(DAY_MS));
                for row in records.values_mut() {
                    if row["expires"]
                        .as_u64()
                        .is_some_and(|expiry| expiry > deadline)
                    {
                        row["expires"] = json!(deadline);
                    }
                }
            }
        }
        Ok(timeout_settings(cfg))
    })
}

pub(super) fn cookie<'a>(headers: &'a HeaderMap, prefix: &str) -> Option<&'a str> {
    // HTTP/2 may split the cookie list across multiple header fields.
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|h| h.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(prefix))
}

fn session_cookie(headers: &HeaderMap, tls: bool) -> Option<&str> {
    if tls && let Some(token) = cookie(headers, "__Host-ehweb_session=") {
        return Some(token);
    }
    cookie(headers, "ehweb_session=")
}

#[test]
fn reads_split_cookie_headers_and_prefers_https_session() {
    let mut headers = HeaderMap::new();
    for cookie in [
        "other=1",
        "ehweb_session=legacy",
        "__Host-ehweb_session=secure",
    ] {
        headers.append(header::COOKIE, cookie.parse().unwrap());
    }
    assert_eq!(session_cookie(&headers, true), Some("secure"));
    assert_eq!(session_cookie(&headers, false), Some("legacy"));
}

pub(super) struct Session {
    pub id: String,
    pub user: Option<String>,
}

pub(super) struct RetainedSession {
    pub id: String,
    pub user: Option<String>,
    pub username: String,
}

fn digest(password: &str, salt: &[u8]) -> [u8; 64] {
    let mut out = [0; 64];
    scrypt::scrypt(
        password.as_bytes(),
        salt,
        &scrypt::Params::new(14, 8, 1, 64).unwrap(),
        &mut out,
    )
    .unwrap();
    out
}
fn hash(password: &str) -> String {
    let salt = uuid::Uuid::new_v4();
    format!(
        "scrypt${}${}",
        hex::encode(salt.as_bytes()),
        hex::encode(digest(password, salt.as_bytes()))
    )
}
fn verify(password: &str, stored: &str) -> bool {
    let parts: Vec<_> = stored.split('$').collect();
    match parts.as_slice() {
        ["scrypt", salt, expected] => match (hex::decode(salt), hex::decode(expected)) {
            (Ok(salt), Ok(expected)) if expected.len() == 64 => {
                bool::from(digest(password, &salt).as_slice().ct_eq(&expected))
            }
            _ => false,
        },
        _ => false,
    }
}
fn password_hash<'a>(cfg: &'a Value, user: Option<&str>) -> &'a str {
    match user {
        Some(id) => string(&cfg["users"][id]["passwordHash"]),
        None => string(&cfg["passwordHash"]),
    }
}

fn admin_passcode(password: &str) -> bool {
    password.len() == 6 && password.bytes().all(|b| b.is_ascii_digit())
}

pub(super) struct PreparedPassword {
    hash: String,
}

impl PreparedPassword {
    pub fn into_hash(self, _cfg: &Value) -> Result<String> {
        Ok(self.hash)
    }
}

fn signature(cfg: &Value, value: &str, user: Option<&str>) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(string(&cfg["secret"]).as_bytes()).unwrap();
    mac.update(format!("{value}.{}", password_hash(cfg, user)).as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn record(
    headers: &HeaderMap,
    peer: IpAddr,
    expiry: u64,
    user: Option<&str>,
    desktop: bool,
) -> Value {
    let agent: String = headers
        .get(header::USER_AGENT)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
        .chars()
        .take(240)
        .collect();
    json!({"expires":expiry,"lastSeen":now(),"ip":peer.to_string(),"agent":agent,"user":user,"desktop":desktop})
}

fn store(cfg: &mut Value, id: &str, value: Value) {
    if !cfg["sessions"].is_object() {
        cfg["sessions"] = json!({});
    }
    cfg["sessions"]
        .as_object_mut()
        .unwrap()
        .retain(|_, r| r["expires"].as_u64().unwrap_or(0) > now());
    if value.is_null() {
        cfg["sessions"].as_object_mut().unwrap().remove(id);
    } else {
        cfg["sessions"][id] = value;
    }
}

fn store_retained(cfg: &mut Value, id: &str, value: Value) {
    if !cfg["retainedSessions"].is_object() {
        cfg["retainedSessions"] = json!({});
    }
    cfg["retainedSessions"]
        .as_object_mut()
        .unwrap()
        .retain(|_, r| r["expires"].as_u64().unwrap_or(0) > now());
    if value.is_null() {
        cfg["retainedSessions"].as_object_mut().unwrap().remove(id);
    } else {
        cfg["retainedSessions"][id] = value;
    }
}

fn revoke_active_only(cfg: &mut Value, id: &str) -> Result<()> {
    let old = &cfg["sessions"][id];
    if old.is_null() || old["revoked"] == true {
        return Err(error(404, "会话已结束"));
    }
    let value = if id.starts_with("legacy-") {
        json!({"expires":old["expires"],"revoked":true})
    } else {
        Value::Null
    };
    store(cfg, id, value);
    Ok(())
}

fn revoke_in(cfg: &mut Value, id: &str) -> Result<()> {
    let active_res = revoke_active_only(cfg, id);
    let had_retained = cfg["retainedSessions"]
        .as_object()
        .is_some_and(|m| m.contains_key(id));
    if had_retained {
        store_retained(cfg, id, Value::Null);
    }
    if active_res.is_ok() || had_retained {
        Ok(())
    } else {
        Err(error(404, "会话已结束"))
    }
}

pub(super) fn revoke(app: &App, id: &str) -> Result<()> {
    app.update(|cfg| revoke_in(cfg, id))
}

pub(super) fn revoke_retained(app: &App, id: &str) -> Result<()> {
    app.update(|cfg| {
        let had = cfg["retainedSessions"]
            .as_object()
            .is_some_and(|m| m.contains_key(id));
        if !had {
            return Err(error(404, "保留会话已结束"));
        }
        store_retained(cfg, id, Value::Null);
        Ok(())
    })
}

pub(super) fn revoke_user_sessions(cfg: &mut Value, user: Option<&str>) {
    if let Some(sessions) = cfg["sessions"].as_object_mut() {
        sessions.retain(|_, session| session["user"].as_str() != user);
    }
    if let Some(retained) = cfg["retainedSessions"].as_object_mut() {
        retained.retain(|_, session| session["user"].as_str() != user);
    }
}

fn is_desktop_session(row: &Value) -> bool {
    if row["revoked"] == true || row["expires"].as_u64().unwrap_or(0) <= now() {
        return false;
    }
    row["desktop"] == true
        || (row["desktop"].is_null()
            && row["user"].is_null()
            && matches!(string(&row["ip"]), "127.0.0.1" | "::1"))
}

pub(super) fn active_session_count(cfg: &Value) -> usize {
    let current = now();
    cfg.get("sessions")
        .and_then(Value::as_object)
        .map(|sessions| {
            sessions
                .values()
                .filter(|row| {
                    row["revoked"] != true && row["expires"].as_u64().unwrap_or(0) > current
                })
                .count()
        })
        .unwrap_or(0)
}

pub(super) fn revoke_all_sessions(app: &App) -> Result<usize> {
    let current = now();
    app.update(|cfg| {
        let ids: Vec<String> = cfg["sessions"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(id, row)| {
                (row["revoked"] != true && row["expires"].as_u64().unwrap_or(0) > current)
                    .then(|| id.clone())
            })
            .collect();
        let count = ids.len();
        for id in ids {
            let _ = revoke_in(cfg, &id);
        }
        cfg["retainedSessions"] = json!({});
        Ok(count)
    })
}

/// Locking the desktop removes active desktop sessions while preserving retained sessions
/// so the user sees "<username>, welcome back" when unlocking.
pub(super) fn revoke_desktop_sessions(app: &App) -> Result<bool> {
    let has_desktop = app
        .config()
        .get("sessions")
        .and_then(Value::as_object)
        .is_some_and(|sessions| sessions.values().any(is_desktop_session));
    if !has_desktop {
        return Ok(false);
    }
    app.update(|cfg| {
        let Some(sessions) = cfg["sessions"].as_object_mut() else {
            return Ok(false);
        };
        let ids: Vec<String> = sessions
            .iter()
            .filter_map(|(id, row)| is_desktop_session(row).then(|| id.clone()))
            .collect();
        if ids.is_empty() {
            return Ok(false);
        }
        for id in ids {
            let _ = revoke_active_only(cfg, &id);
        }
        Ok(true)
    })
}

fn parse_cookie_token<'a>(
    headers: &'a HeaderMap,
    tls: bool,
) -> Option<(String, String, Option<String>, u64, String)> {
    let raw = session_cookie(headers, tls)?;
    let token = percent_encoding::percent_decode_str(raw).decode_utf8_lossy();
    let (value, sig) = token.rsplit_once('.')?;
    let (id, time) = value
        .rsplit_once('.')
        .map_or((None, value), |(id, time)| (Some(id), time));
    let expires = time.parse::<u64>().ok()?;
    if time.len() != 13
        || sig.len() != 64
        || id.is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
    {
        return None;
    }
    let key = id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("legacy-{}", hex::encode(Sha256::digest(token.as_bytes()))));
    Some((
        value.to_owned(),
        sig.to_owned(),
        id.map(str::to_owned),
        expires,
        key,
    ))
}

pub(super) fn retained(
    app: &App,
    headers: &HeaderMap,
    desktop_only: bool,
    tls: bool,
) -> Option<RetainedSession> {
    let (value, sig, id, cookie_expires, key) = parse_cookie_token(headers, tls)?;
    id.as_ref()?;
    if cookie_expires <= now() {
        return None;
    }
    let cfg = app.config();
    let row = &cfg["retainedSessions"][&key];
    if row.is_null() {
        return None;
    }
    let retained_exp = row["expires"].as_u64().unwrap_or(0);
    if retained_exp <= now() {
        let _ = app.update(|c| {
            store_retained(c, &key, Value::Null);
            Ok(())
        });
        return None;
    }
    let user = row["user"].as_str().map(str::to_owned);
    if (desktop_only && user.is_some())
        || password_hash(&cfg, user.as_deref()).is_empty()
        || !bool::from(
            signature(&cfg, &value, user.as_deref())
                .as_bytes()
                .ct_eq(sig.as_bytes()),
        )
    {
        return None;
    }
    let username = account_username(&cfg, user.as_deref());
    if username.is_empty() {
        return None;
    }
    Some(RetainedSession {
        id: key,
        user,
        username,
    })
}

pub(super) fn current(
    app: &App,
    headers: &HeaderMap,
    ip: IpAddr,
    desktop_only: bool,
    tls: bool,
) -> Result<Option<Session>> {
    let Some((value, sig, id, expires, key)) = parse_cookie_token(headers, tls) else {
        return Ok(None);
    };
    if expires <= now() {
        return Ok(None);
    }
    let cfg = app.config();
    let old = &cfg["sessions"][&key];
    let user = old["user"].as_str().map(str::to_owned);
    if !old.is_null()
        && old["revoked"] != true
        && old["expires"].as_u64().is_some_and(|expiry| expiry <= now())
    {
        // Active session expired: delete from active table only; keep retained table intact.
        let _ = app.update(|c| {
            store(c, &key, Value::Null);
            Ok(())
        });
        return Ok(None);
    }
    if old["revoked"] == true
        || (id.is_some() && old.is_null())
        || (desktop_only && user.is_some())
        || password_hash(&cfg, user.as_deref()).is_empty()
        || !bool::from(
            signature(&cfg, &value, user.as_deref())
                .as_bytes()
                .ct_eq(sig.as_bytes()),
        )
    {
        return Ok(None);
    }
    if now().saturating_sub(old["lastSeen"].as_u64().unwrap_or(0)) >= 60_000 {
        return app.update(|cfg| {
            let old = &cfg["sessions"][&key];
            let active_expires = expires.min(old["expires"].as_u64().unwrap_or_else(|| {
                let minutes = timeout(cfg);
                if minutes == 0 {
                    expires
                } else {
                    now() + minutes * 60_000
                }
            }));
            if old["revoked"] == true
                || active_expires <= now()
                || (id.is_some() && old.is_null())
                || old["user"].as_str() != user.as_deref()
                || !bool::from(
                    signature(cfg, &value, user.as_deref())
                        .as_bytes()
                        .ct_eq(sig.as_bytes()),
                )
            {
                if active_expires <= now() && !old.is_null() && old["revoked"] != true {
                    store(cfg, &key, Value::Null);
                }
                return Ok(None);
            }
            store(
                cfg,
                &key,
                record(headers, ip, active_expires, user.as_deref(), desktop_only),
            );
            Ok(Some(Session { id: key, user }))
        });
    }
    Ok(Some(Session { id: key, user }))
}

pub(super) fn list(app: &App, current: &str) -> Value {
    let cfg = app.config();
    let current_time = now();
    let mut active = vec![];
    let mut active_ids = std::collections::HashSet::new();
    if let Some(records) = cfg["sessions"].as_object() {
        for (id, row) in records {
            if row["revoked"] == true || row["expires"].as_u64().unwrap_or(0) <= current_time {
                continue;
            }
            active_ids.insert(id.clone());
            let mut row = row.clone();
            if row["expires"] == NO_DEADLINE {
                row["expires"] = Value::Null;
            }
            row["id"] = json!(id);
            row["current"] = json!(id == current);
            let u = row["user"].as_str().map(str::to_owned);
            row["username"] = json!(account_username(&cfg, u.as_deref()));
            row["remark"] = if let Some(uid) = &u {
                cfg["users"][uid]["remark"].clone()
            } else {
                json!(admin_username(&cfg))
            };
            active.push(row);
        }
    }
    active.sort_by_key(|r| std::cmp::Reverse((r["current"] == true, r["lastSeen"].as_u64())));

    let mut retained = vec![];
    if let Some(records) = cfg["retainedSessions"].as_object() {
        for (id, row) in records {
            if row["expires"].as_u64().unwrap_or(0) <= current_time {
                continue;
            }
            let mut row = row.clone();
            row["id"] = json!(id);
            row["active"] = json!(active_ids.contains(id));
            row["current"] = json!(id == current);
            let u = row["user"].as_str();
            row["username"] = json!(account_username(&cfg, u));
            retained.push(row);
        }
    }
    retained.sort_by_key(|r| std::cmp::Reverse((r["active"] == true, r["lastSeen"].as_u64())));
    json!({"active": active, "retained": retained})
}

pub(super) fn clear(res: &mut Response, tls: bool) {
    res.headers_mut().insert(
        header::SET_COOKIE,
        "ehweb_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"
            .parse()
            .unwrap(),
    );
    if tls {
        res.headers_mut().append(
            header::SET_COOKIE,
            "__Host-ehweb_session=; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=0"
                .parse()
                .unwrap(),
        );
    }
}

pub(super) async fn prepare_password(
    app: &App,
    password: &str,
    admin: bool,
) -> Result<PreparedPassword> {
    if admin {
        if !admin_passcode(password) {
            return Err(error(400, "请输入 6 位数字作为管理员密码"));
        }
    } else if !(6..=128).contains(&password.chars().count()) {
        return Err(error(400, "请输入 6–128 个字符的密码"));
    }
    let password = password.to_owned();
    let permit = app
        .password_checks
        .clone()
        .acquire_owned()
        .await
        .expect("password checks are open");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let hash = hash(&password);
        Ok(PreparedPassword { hash })
    })
    .await
    .map_err(|e| error(500, e.to_string()))?
}

fn find_user_by_username(cfg: &Value, username: &str) -> Option<Option<String>> {
    let lower = username.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    if admin_username(cfg).to_lowercase() == lower {
        return Some(None);
    }
    cfg["users"]
        .as_object()
        .into_iter()
        .flatten()
        .find(|(_, row)| string(&row["remark"]).trim().to_lowercase() == lower)
        .map(|(id, _)| Some(id.clone()))
}

pub(super) async fn route(
    app: &App,
    parts: &axum::http::request::Parts,
    body: &Value,
    ip: IpAddr,
    tls: bool,
    desktop_only: bool,
    current: Option<&Session>,
) -> Result<Option<Response>> {
    let path = parts.uri.path().trim_end_matches('/');
    if parts.method == Method::GET && path == "/api/session" {
        let cfg = app.config();
        let setup_needed = password_hash(&cfg, None).is_empty();
        let retained_info = if current.is_none() && !setup_needed {
            retained(app, &parts.headers, desktop_only, tls).map(|r| {
                json!({
                    "username": r.username,
                    "admin": r.user.is_none(),
                })
            })
        } else {
            None
        };
        let mut payload = json!({
            "setup": setup_needed,
            "authed": current.is_some(),
            "desktopOnly": desktop_only,
            "admin": current.is_some_and(|s| s.user.is_none()),
            "username": current.map(|s| account_username(&cfg, s.user.as_deref())),
        });
        if desktop_only && !setup_needed {
            payload["adminUsername"] = json!(admin_username(&cfg));
        }
        if let Some(info) = retained_info {
            payload["retained"] = info;
        }
        if let Some(warning) = app.version_warning.lock().unwrap().clone() {
            payload["versionWarning"] = json!(warning);
        }
        let mut res = response(payload);
        res.headers_mut()
            .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
        return Ok(Some(res));
    }
    if parts.method != Method::POST {
        return Ok(None);
    }
    if path == "/api/session/version-ack" {
        *app.version_warning.lock().unwrap() = None;
        return Ok(Some(response(json!({"ok":true}))));
    }
    if path == "/api/session/lock" || path == "/api/session/logout" {
        if let Some(session) = current {
            let _ = app.update(|cfg| revoke_active_only(cfg, &session.id));
        }
        return Ok(Some(response(json!({"ok":true}))));
    }
    if path == "/api/session/switch-account" {
        if let Some(session) = current {
            let _ = revoke(app, &session.id);
        } else if let Some(ret) = retained(app, &parts.headers, desktop_only, tls) {
            let _ = revoke(app, &ret.id);
        }
        let mut res = response(json!({"ok":true}));
        clear(&mut res, tls);
        return Ok(Some(res));
    }
    let cfg = app.config();
    let setup = path == "/api/session/setup";
    let changing = matches!(path, "/api/admin/password" | "/api/session/password");
    let password = string(&body[if changing { "current" } else { "password" }]);
    let mut old_retained_id: Option<String> = None;

    let user = match path {
        "/api/session/setup" => {
            if !password_hash(&cfg, None).is_empty() {
                return Err(error(409, "Already set up"));
            }
            None
        }
        "/api/session/login" => {
            let blocked = {
                let mut attempts = app.attempts.lock().unwrap();
                let time = now();
                attempts.retain(|_, (start, _)| time.saturating_sub(*start) < 15 * 60 * 1000);
                let entry = attempts.entry(ip).or_insert((time, 0));
                entry.1 = entry.1.saturating_add(1);
                entry.1 > 10
            };
            if blocked {
                return Err(error(429, "Too many attempts, try again later"));
            }

            let raw_username = string(&body["username"]).trim();
            let retained_session = retained(app, &parts.headers, desktop_only, tls);
            if let Some(ret) = &retained_session {
                old_retained_id = Some(ret.id.clone());
            }

            let target_user: Option<String> = if raw_username.is_empty() {
                if desktop_only {
                    // Desktop console only permits admin login.
                    None
                } else {
                    // Welcome-back flow: identify user via retained session cookie.
                    let ret = retained_session
                        .ok_or_else(|| error(400, "请输入用户名和密码"))?;
                    ret.user
                }
            } else {
                let matched = find_user_by_username(&cfg, raw_username)
                    .ok_or_else(|| error(401, "用户名或密码错误"))?;
                if desktop_only && matched.is_some() {
                    return Err(error(403, "桌面端仅支持管理员登录"));
                }
                matched
            };

            if target_user.is_none() && !admin_passcode(password) {
                return Err(error(
                    401,
                    if raw_username.is_empty() {
                        "密码错误"
                    } else {
                        "用户名或密码错误"
                    },
                ));
            }
            if !(6..=128).contains(&password.chars().count()) {
                return Err(error(
                    401,
                    if raw_username.is_empty() {
                        "密码错误"
                    } else {
                        "用户名或密码错误"
                    },
                ));
            }
            let expected = password_hash(&cfg, target_user.as_deref()).to_owned();
            let password = password.to_owned();
            let permit = app
                .password_checks
                .clone()
                .acquire_owned()
                .await
                .expect("password checks are open");
            let ok = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                verify(&password, &expected)
            })
            .await
            .map_err(|e| error(500, e.to_string()))?;
            if !ok {
                return Err(error(
                    401,
                    if raw_username.is_empty() {
                        "密码错误"
                    } else {
                        "用户名或密码错误"
                    },
                ));
            }
            target_user
        }
        "/api/admin/password" | "/api/session/password" => {
            let session = current.ok_or_else(|| error(401, "Unauthorized"))?;
            if (path == "/api/admin/password") != session.user.is_none() {
                return Err(error(403, "请使用当前账号的密码设置"));
            }
            let password = password.to_owned();
            let expected = password_hash(&cfg, session.user.as_deref()).to_owned();
            if !tokio::task::spawn_blocking(move || verify(&password, &expected))
                .await
                .map_err(|e| error(500, e.to_string()))?
            {
                return Err(error(401, "当前密码错误"));
            }
            session.user.clone()
        }
        _ => return Ok(None),
    };

    let stored = password_hash(&cfg, user.as_deref()).to_owned();
    let next = if setup {
        Some(password)
    } else if changing {
        Some(string(&body["next"]))
    } else {
        None
    };
    let prepared = match next {
        Some(next) => Some(prepare_password(app, next, user.is_none()).await?),
        None => None,
    };
    let id = uuid::Uuid::new_v4().to_string();
    let (value, sig, cookie_max_age, username) = app.update(|cfg| {
        let minutes = timeout(cfg);
        let r_days = retained_days(cfg);
        let current_time = now();
        let active_expires = if minutes == 0 {
            NO_DEADLINE
        } else {
            current_time + minutes * 60_000
        };
        let retained_expires = if r_days == 0 {
            0
        } else {
            current_time.saturating_add(r_days.saturating_mul(DAY_MS))
        };
        let cookie_expires = if minutes == 0 {
            NO_DEADLINE
        } else {
            active_expires.max(retained_expires)
        };
        let cookie_max_age = if minutes == 0 {
            400 * 86400
        } else {
            (minutes * 60).max(r_days * 86400)
        };

        let value = format!("{id}.{cookie_expires}");
        if password_hash(cfg, user.as_deref()) != stored {
            return Err(error(409, "Password changed, retry"));
        }
        if changing
            && let Some(session) = current
            && cfg["sessions"][&session.id]["expires"]
                .as_u64()
                .unwrap_or(0)
                <= current_time
        {
            return Err(error(401, "Unauthorized"));
        }
        if let Some(session) = current {
            let _ = revoke_in(cfg, &session.id);
        }
        if let Some(old_id) = &old_retained_id {
            let _ = revoke_in(cfg, old_id);
        }
        if let Some(prepared) = prepared {
            let hash = prepared.into_hash(cfg)?;
            if let Some(user) = &user {
                cfg["users"][user]["passwordHash"] = json!(hash);
            } else {
                cfg["passwordHash"] = json!(hash);
                if setup && string(&cfg["adminUsername"]).trim().is_empty() {
                    cfg["adminUsername"] = json!(DEFAULT_ADMIN_USERNAME);
                }
            }
            if setup {
                cfg["setupStep"] = json!("remote");
                if valid_language(string(&body["language"])) {
                    cfg["language"] = body["language"].clone();
                }
            }
            revoke_user_sessions(cfg, user.as_deref());
        }
        store(
            cfg,
            &id,
            record(&parts.headers, ip, active_expires, user.as_deref(), desktop_only),
        );
        if r_days > 0 {
            store_retained(
                cfg,
                &id,
                record(
                    &parts.headers,
                    ip,
                    retained_expires,
                    user.as_deref(),
                    desktop_only,
                ),
            );
        }
        let sig = signature(cfg, &value, user.as_deref());
        let uname = account_username(cfg, user.as_deref());
        Ok((value, sig, cookie_max_age, uname))
    })?;
    let mut res = response(json!({"ok":true,"admin":user.is_none(),"username":username}));
    res.headers_mut().insert(
        header::SET_COOKIE,
        format!(
            "{}ehweb_session={value}.{sig}; Path=/; HttpOnly; SameSite=Strict; Max-Age={cookie_max_age}{}",
            if tls { "__Host-" } else { "" },
            if tls { "; Secure" } else { "" }
        )
        .parse()
        .unwrap(),
    );
    Ok(Some(res))
}
