use super::*;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::net::IpAddr;
use subtle::ConstantTimeEq;

// Keep the 13-digit timestamp format used by existing signed cookies.
const NO_DEADLINE: u64 = 9_999_999_999_999;

pub(super) fn timeout(cfg: &Value) -> u64 {
    cfg["sessionMinutes"]
        .as_u64()
        .filter(|n| *n <= 525600)
        .unwrap_or(0)
}

pub(super) fn set_timeout(app: &App, body: &Value) -> Result<Value> {
    let minutes = body["minutes"]
        .as_u64()
        .filter(|n| *n <= 525600)
        .ok_or_else(|| error(400, "会话有效期应为 1–525600 分钟，0 表示关闭"))?;
    app.update(|cfg| {
        cfg["sessionMinutes"] = json!(minutes);
        if minutes > 0
            && let Some(records) = cfg["sessions"].as_object_mut()
        {
            let deadline = now() + minutes * 60_000;
            for row in records.values_mut() {
                if row["expires"]
                    .as_u64()
                    .is_some_and(|expiry| expiry > deadline)
                {
                    row["expires"] = json!(deadline);
                }
            }
        }
        Ok(json!({"minutes":minutes}))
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

type Credentials = Vec<(Option<String>, String)>;

fn credentials(cfg: &Value) -> Credentials {
    let mut entries = vec![(None, password_hash(cfg, None).to_owned())];
    entries.extend(
        cfg["users"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(id, user)| (Some(id.clone()), string(&user["passwordHash"]).to_owned())),
    );
    entries
}

fn admin_passcode(password: &str) -> bool {
    password.len() == 6 && password.bytes().all(|b| b.is_ascii_digit())
}

pub(super) struct PreparedPassword {
    credentials: Credentials,
    hash: String,
}

impl PreparedPassword {
    pub fn into_hash(self, cfg: &Value) -> Result<String> {
        if credentials(cfg) != self.credentials {
            return Err(error(409, "账号密码已更新，请重试"));
        }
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
fn revoke_in(cfg: &mut Value, id: &str) -> Result<()> {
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
pub(super) fn revoke(app: &App, id: &str) -> Result<()> {
    app.update(|cfg| revoke_in(cfg, id))
}
pub(super) fn revoke_user_sessions(cfg: &mut Value, user: Option<&str>) {
    if let Some(sessions) = cfg["sessions"].as_object_mut() {
        sessions.retain(|_, session| session["user"].as_str() != user);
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
        let Some(sessions) = cfg["sessions"].as_object_mut() else {
            return Ok(0);
        };
        let ids: Vec<String> = sessions
            .iter()
            .filter_map(|(id, row)| {
                (row["revoked"] != true && row["expires"].as_u64().unwrap_or(0) > current)
                    .then(|| id.clone())
            })
            .collect();
        let count = ids.len();
        for id in ids {
            let _ = revoke_in(cfg, &id);
        }
        Ok(count)
    })
}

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
            let _ = revoke_in(cfg, &id);
        }
        Ok(true)
    })
}

pub(super) fn current(
    app: &App,
    headers: &HeaderMap,
    ip: IpAddr,
    desktop_only: bool,
    tls: bool,
) -> Result<Option<Session>> {
    let Some(token) = session_cookie(headers, tls) else {
        return Ok(None);
    };
    let token = percent_encoding::percent_decode_str(token).decode_utf8_lossy();
    let Some((value, sig)) = token.rsplit_once('.') else {
        return Ok(None);
    };
    let (id, time) = value
        .rsplit_once('.')
        .map_or((None, value), |(id, time)| (Some(id), time));
    let Ok(expires) = time.parse::<u64>() else {
        return Ok(None);
    };
    if expires <= now()
        || time.len() != 13
        || sig.len() != 64
        || id.is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
    {
        return Ok(None);
    }
    let cfg = app.config();
    let key = id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("legacy-{}", hex::encode(Sha256::digest(token.as_bytes()))));
    let old = &cfg["sessions"][&key];
    let user = old["user"].as_str().map(str::to_owned);
    if old["revoked"] == true
        || old["expires"]
            .as_u64()
            .is_some_and(|expiry| expiry <= now())
        || (id.is_some() && old.is_null())
        || (desktop_only && user.is_some())
        || password_hash(&cfg, user.as_deref()).is_empty()
        || !bool::from(
            signature(&cfg, value, user.as_deref())
                .as_bytes()
                .ct_eq(sig.as_bytes()),
        )
    {
        return Ok(None);
    }
    if now().saturating_sub(old["lastSeen"].as_u64().unwrap_or(0)) >= 60_000 {
        return app.update(|cfg| {
            let old = &cfg["sessions"][&key];
            let expires = expires.min(old["expires"].as_u64().unwrap_or_else(|| {
                let minutes = timeout(cfg);
                if minutes == 0 {
                    expires
                } else {
                    now() + minutes * 60_000
                }
            }));
            if old["revoked"] == true
                || expires <= now()
                || (id.is_some() && old.is_null())
                || old["user"].as_str() != user.as_deref()
                || !bool::from(
                    signature(cfg, value, user.as_deref())
                        .as_bytes()
                        .ct_eq(sig.as_bytes()),
                )
            {
                return Ok(None);
            }
            store(
                cfg,
                &key,
                record(headers, ip, expires, user.as_deref(), desktop_only),
            );
            Ok(Some(Session { id: key, user }))
        });
    }
    Ok(Some(Session { id: key, user }))
}
pub(super) fn list(app: &App, current: &str) -> Value {
    let cfg = app.config();
    let mut sessions = vec![];
    if let Some(records) = cfg["sessions"].as_object() {
        for (id, row) in records {
            if row["revoked"] == true || row["expires"].as_u64().unwrap_or(0) <= now() {
                continue;
            }
            let mut row = row.clone();
            if row["expires"] == NO_DEADLINE {
                row["expires"] = Value::Null;
            }
            row["id"] = json!(id);
            row["current"] = json!(id == current);
            row["remark"] = cfg["users"][string(&row["user"])]["remark"].clone();
            sessions.push(row);
        }
    }
    sessions.sort_by_key(|r| std::cmp::Reverse((r["current"] == true, r["lastSeen"].as_u64())));
    json!(sessions)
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
    let credentials = credentials(&app.config());
    let password = password.to_owned();
    let permit = app
        .password_checks
        .clone()
        .acquire_owned()
        .await
        .expect("password checks are open");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if credentials
            .iter()
            .any(|(_, stored)| verify(&password, stored))
        {
            return Err(error(409, "此密码已被使用，请换一个密码"));
        }
        let hash = hash(&password);
        Ok(PreparedPassword { credentials, hash })
    })
    .await
    .map_err(|e| error(500, e.to_string()))?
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
        let mut payload = json!({
            "setup": password_hash(&app.config(), None).is_empty(),
            "authed": current.is_some(),
            "desktopOnly": desktop_only,
            "admin": current.is_some_and(|s| s.user.is_none()),
        });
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
    if path == "/api/session/logout" {
        if let Some(session) = current {
            let _ = revoke(app, &session.id);
        }
        let mut res = response(json!({"ok":true}));
        clear(&mut res, tls);
        return Ok(Some(res));
    }
    let cfg = app.config();
    let setup = path == "/api/session/setup";
    let changing = matches!(path, "/api/admin/password" | "/api/session/password");
    let login = path == "/api/session/login";
    let password = string(&body[if changing { "current" } else { "password" }]);
    let login_credentials = if login && !desktop_only {
        Some(credentials(&cfg))
    } else {
        None
    };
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
            if desktop_only && !admin_passcode(password) {
                return Err(error(403, "桌面端仅支持管理员登录"));
            }
            if !(6..=128).contains(&password.chars().count()) {
                return Err(error(401, "密码错误"));
            }
            let candidates = login_credentials
                .clone()
                .unwrap_or_else(|| vec![(None, password_hash(&cfg, None).to_owned())]);
            let password = password.to_owned();
            let permit = app
                .password_checks
                .clone()
                .acquire_owned()
                .await
                .expect("password checks are open");
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let mut matched = candidates.into_iter().filter(|(user, stored)| {
                    (user.is_some() || admin_passcode(&password)) && verify(&password, stored)
                });
                let (user, _) = matched.next().ok_or_else(|| error(401, "密码错误"))?;
                if matched.next().is_some() {
                    return Err(error(401, "此密码无法登录，请由管理员重置密码"));
                }
                Ok(user)
            })
            .await
            .map_err(|e| error(500, e.to_string()))??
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
    let (value, sig, minutes) = app.update(|cfg| {
        let minutes = timeout(cfg);
        let expires = if minutes == 0 {
            NO_DEADLINE
        } else {
            now() + minutes * 60_000
        };
        let value = format!("{id}.{expires}");
        if password_hash(cfg, user.as_deref()) != stored
            || login_credentials
                .as_ref()
                .is_some_and(|known| *known != credentials(cfg))
        {
            return Err(error(409, "Password changed, retry"));
        }
        if changing
            && let Some(session) = current
            && cfg["sessions"][&session.id]["expires"]
                .as_u64()
                .unwrap_or(0)
                <= now()
        {
            return Err(error(401, "Unauthorized"));
        }
        if let Some(session) = current {
            let _ = revoke_in(cfg, &session.id);
        }
        if let Some(prepared) = prepared {
            let hash = prepared.into_hash(cfg)?;
            if let Some(user) = &user {
                cfg["users"][user]["passwordHash"] = json!(hash);
            } else {
                cfg["passwordHash"] = json!(hash);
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
            record(&parts.headers, ip, expires, user.as_deref(), desktop_only),
        );
        let sig = signature(cfg, &value, user.as_deref());
        Ok((value, sig, minutes))
    })?;
    let mut res = response(json!({"ok":true,"admin":user.is_none()}));
    res.headers_mut().insert(
        header::SET_COOKIE,
        format!(
            "{}ehweb_session={value}.{sig}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{}",
            if tls { "__Host-" } else { "" },
            if minutes == 0 {
                400 * 86400
            } else {
                minutes * 60
            },
            if tls { "; Secure" } else { "" }
        )
        .parse()
        .unwrap(),
    );
    Ok(Some(res))
}
