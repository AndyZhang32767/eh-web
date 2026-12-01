use super::*;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::net::IpAddr;
use subtle::ConstantTimeEq;

const TTL: u64 = 30 * 24 * 3600 * 1000;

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
fn signature(cfg: &Value, value: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(string(&cfg["secret"]).as_bytes()).unwrap();
    mac.update(format!("{value}.{}", string(&cfg["passwordHash"])).as_bytes());
    hex::encode(mac.finalize().into_bytes())
}
fn record(headers: &HeaderMap, peer: IpAddr, expiry: u64) -> Value {
    let agent: String = headers
        .get(header::USER_AGENT)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
        .chars()
        .take(240)
        .collect();
    json!({"expires":expiry,"lastSeen":now(),"ip":peer.to_string(),"agent":agent})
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
pub(super) fn current(app: &App, headers: &HeaderMap, ip: IpAddr) -> Result<Option<String>> {
    let Some(token) = headers
        .get(header::COOKIE)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| {
            h.split(';')
                .find_map(|p| p.trim().strip_prefix("ehweb_session="))
        })
    else {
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
    if string(&cfg["passwordHash"]).is_empty()
        || !bool::from(signature(&cfg, value).as_bytes().ct_eq(sig.as_bytes()))
    {
        return Ok(None);
    }
    let key = id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("legacy-{}", hex::encode(Sha256::digest(token.as_bytes()))));
    let old = &cfg["sessions"][&key];
    if old["revoked"] == true || (id.is_some() && old.is_null()) {
        return Ok(None);
    }
    if now().saturating_sub(old["lastSeen"].as_u64().unwrap_or(0)) >= 60_000 {
        return app.update(|cfg| {
            let old = &cfg["sessions"][&key];
            if old["revoked"] == true
                || (id.is_some() && old.is_null())
                || !bool::from(signature(cfg, value).as_bytes().ct_eq(sig.as_bytes()))
            {
                return Ok(None);
            }
            store(cfg, &key, record(headers, ip, expires));
            Ok(Some(key))
        });
    }
    Ok(Some(key))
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
            row["id"] = json!(id);
            row["current"] = json!(id == current);
            sessions.push(row);
        }
    }
    sessions.sort_by_key(|r| std::cmp::Reverse((r["current"] == true, r["lastSeen"].as_u64())));
    json!(sessions)
}
pub(super) fn clear(res: &mut Response) {
    res.headers_mut().insert(
        header::SET_COOKIE,
        "ehweb_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"
            .parse()
            .unwrap(),
    );
}
pub(super) async fn route(
    app: &App,
    parts: &axum::http::request::Parts,
    body: &Value,
    ip: IpAddr,
    tls: bool,
    current: Option<&str>,
) -> Result<Option<Response>> {
    let path = parts.uri.path().trim_end_matches('/');
    let method = parts.method.clone();
    if method == Method::GET && path == "/api/session" {
        return Ok(Some(response(
            json!({"setup":string(&app.config()["passwordHash"]).is_empty(),"authed":current.is_some()}),
        )));
    }
    if method != Method::POST {
        return Ok(None);
    }
    if path == "/api/session/logout" {
        if let Some(id) = current {
            let _ = revoke(app, id);
        }
        let mut res = response(json!({"ok":true}));
        clear(&mut res);
        return Ok(Some(res));
    }
    let cfg = app.config();
    let stored = string(&cfg["passwordHash"]).to_owned();
    let valid = |pw: &str| pw.len() == 6 && pw.bytes().all(|b| b.is_ascii_digit());
    let invalid = || error(400, "请输入 6 位数字作为访问密码");
    let next = match path {
        "/api/session/setup" => {
            if !stored.is_empty() {
                return Err(error(409, "Already set up"));
            }
            let pw = string(&body["password"]);
            if !valid(pw) {
                return Err(invalid());
            }
            Some(pw.to_owned())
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
            None
        }
        "/api/admin/password" => {
            if current.is_none() {
                return Err(error(401, "Login required"));
            }
            Some(string(&body["next"]).to_owned())
        }
        _ => return Ok(None),
    };
    let password = string(
        &body[if path == "/api/admin/password" {
            "current"
        } else {
            "password"
        }],
    )
    .to_owned();
    let setup = path == "/api/session/setup";
    let expected = stored.clone();
    let changing = path == "/api/admin/password";
    let hash = tokio::task::spawn_blocking(move || {
        if !setup && !verify(&password, &expected) {
            return Err(error(
                401,
                if changing {
                    "Current password is wrong"
                } else {
                    "Wrong password"
                },
            ));
        }
        if next.as_deref().is_some_and(|pw| !valid(pw)) {
            return Err(invalid());
        }
        Ok(next.map(|pw| hash(&pw)))
    })
    .await
    .map_err(|e| error(500, e.to_string()))??;
    let id = uuid::Uuid::new_v4().to_string();
    let expires = now() + TTL;
    let value = format!("{id}.{expires}");
    let sig = app.update(|cfg| {
        if cfg["passwordHash"] != stored {
            return Err(error(409, "Password changed, retry"));
        }
        if let Some(id) = current {
            let _ = revoke_in(cfg, id);
        }
        if let Some(hash) = hash {
            cfg["passwordHash"] = json!(hash);
            cfg["sessions"] = json!({});
        }
        store(cfg, &id, record(&parts.headers, ip, expires));
        Ok(signature(cfg, &value))
    })?;
    let mut res = response(json!({"ok":true}));
    res.headers_mut().insert(
        header::SET_COOKIE,
        format!(
            "ehweb_session={value}.{sig}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{}",
            TTL / 1000,
            if tls { "; Secure" } else { "" }
        )
        .parse()
        .unwrap(),
    );
    Ok(Some(res))
}
