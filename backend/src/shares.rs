use super::*;
use hmac::{Hmac, Mac};
use sha2::Sha256;

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn valid_id(id: &str) -> bool {
    matches(r"^[0-9a-f]{32}$", id)
}

fn missing() -> Error {
    error(404, "分享链接已失效")
}

fn url(cfg: &Value, id: &str) -> String {
    format!("{}/{id}", string(&cfg["sslAccess"]["origin"]))
}

fn summary(cfg: &Value) -> Value {
    let mut rows: Vec<_> = cfg["shares"].as_object().into_iter().flatten().map(|(id, row)| {
        json!({"id":id,"title":row["title"],"site":row["site"],"createdAt":row["createdAt"],"url":url(cfg,id)})
    }).collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row["createdAt"].as_u64().unwrap_or_default()));
    json!(rows)
}

async fn available(app: &App) -> Result<()> {
    if ssl::settings(app, false).await["running"] == true {
        Ok(())
    } else {
        Err(error(409, "请先在管理界面启用 SSL 设置"))
    }
}

pub(super) async fn create(app: &App, body: &Value) -> Result<Value> {
    available(app).await?;
    let (site, gid, token) = (
        string(&body["site"]),
        string(&body["gid"]),
        string(&body["token"]),
    );
    let valid = app.providers.valid_gallery(site, gid, token);
    if !valid || gid.len() > 16 {
        return Err(error(400, "画廊信息无效"));
    }
    let title: String = string(&body["title"]).trim().chars().take(240).collect();
    app.update(|cfg| {
        if cfg["sslAccess"]["enabled"] != true {
            return Err(error(409, "SSL 已关闭"));
        }
        if !cfg["shares"].is_object() {
            cfg["shares"] = json!({});
        }
        let rows = cfg["shares"].as_object_mut().unwrap();
        // Reuse the existing link for the same gallery until it is reset or deleted.
        let id = if let Some((id, _)) = rows
            .iter()
            .find(|(_, row)| row["site"] == site && row["gid"] == gid && row["token"] == token)
        {
            id.clone()
        } else {
            if rows.len() >= 2048 {
                return Err(error(409, "分享链接数量已达上限"));
            }
            let id = new_id();
            rows.insert(
                id.clone(),
                json!({"site":site,"gid":gid,"token":token,
                "title":if title.is_empty() {gid} else {&title},"createdAt":now()}),
            );
            id
        };
        Ok(json!({"url":url(cfg,&id)}))
    })
}

pub(super) fn count(cfg: &Value) -> usize {
    cfg.get("shares")
        .and_then(Value::as_object)
        .map(serde_json::Map::len)
        .unwrap_or(0)
}

pub(super) fn clear_all(app: &App) -> Result<usize> {
    app.update(|cfg| {
        let removed = cfg["shares"].as_object().map(serde_json::Map::len).unwrap_or(0);
        if removed > 0 {
            cfg["shares"] = json!({});
        }
        Ok(removed)
    })
}

pub(super) async fn list(app: &App) -> Result<Value> {
    available(app).await?;
    Ok(summary(&app.config()))
}

pub(super) async fn manage(app: &App, body: &Value) -> Result<Value> {
    available(app).await?;
    let action = string(&body["action"]);
    let all = body["all"] == true;
    let ids = body["ids"].as_array();
    if !matches!(action, "delete" | "reset")
        || (!all
            && !ids.is_some_and(|ids| !ids.is_empty() && ids.iter().all(|id| valid_id(string(id)))))
    {
        return Err(error(400, "请选择要处理的分享链接"));
    }
    app.update(|cfg| {
        if cfg["sslAccess"]["enabled"] != true {
            return Err(error(409, "SSL 已关闭"));
        }
        if let Some(rows) = cfg["shares"].as_object_mut() {
            let selected: Vec<_> = if all {
                rows.keys().cloned().collect()
            } else {
                ids.unwrap()
                    .iter()
                    .map(|id| string(id).to_owned())
                    .collect()
            };
            for id in selected {
                if let Some(row) = rows.remove(&id)
                    && action == "reset"
                {
                    rows.insert(new_id(), row);
                }
            }
        }
        Ok(summary(cfg))
    })
}

fn image_mac(secret: &str, id: &str, query: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(b"eh-web/share-image/v1/");
    mac.update(id.as_bytes());
    mac.update(query.as_bytes());
    mac
}

fn image_url(secret: &str, id: &str, raw: &Value) -> Value {
    let raw = string(raw);
    if raw.is_empty() {
        return Value::Null;
    }
    let query = match raw
        .strip_prefix("/api/img?")
        .or_else(|| raw.strip_prefix("api/img?"))
    {
        Some(query) => query.to_owned(),
        None => url::form_urlencoded::Serializer::new(String::new())
            .append_pair("u", raw)
            .finish(),
    };
    let sig = hex::encode(image_mac(secret, id, &query).finalize().into_bytes());
    json!(format!("/api/share/{id}/image/{sig}?{query}"))
}

pub(super) async fn public(app: &App, path: &str, query: Option<&str>) -> Result<Option<Response>> {
    if let Some(id) = path.strip_prefix('/').filter(|id| valid_id(id)) {
        let status = if app.config()["shares"][id].is_object() {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        };
        let asset = assets::get("index.html").expect("app shell");
        return Ok(Some(
            (
                status,
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CACHE_CONTROL, "private, no-store"),
                ],
                asset.bytes(),
            )
                .into_response(),
        ));
    }
    let Some(rest) = path.strip_prefix("/api/share/") else {
        return Ok(None);
    };
    let (id, action) = rest.split_once('/').ok_or_else(missing)?;
    if !valid_id(id) {
        return Err(missing());
    }
    let cfg = app.config();
    let row = &cfg["shares"][id];
    if cfg["sslAccess"]["enabled"] != true || !row.is_object() {
        return Err(missing());
    }
    let secret = string(&cfg["secret"]);
    let query = query.unwrap_or_default();
    if let Some(sig) = action.strip_prefix("image/") {
        if sig.len() != 64 {
            return Err(missing());
        }
        let sig = hex::decode(sig).map_err(|_| missing())?;
        image_mac(secret, id, query)
            .verify_slice(&sig)
            .map_err(|_| missing())?;
        let mut response = providers::eh::client::image_response(
            app,
            &url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect(),
        )
        .await?;
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, "private, no-store".parse().unwrap());
        return Ok(Some(response));
    }
    if !matches!(action, "gallery" | "page" | "comments") {
        return Err(missing());
    }
    let query: Query = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let site = string(&row["site"]);
    let gid = string(&row["gid"]);
    let token = string(&row["token"]);
    if action == "comments" {
        return Ok(Some(ssl::no_store(gallery_comments(app, site, gid, token, &query).await?)));
    }
    let detail_page = q(&query, "p").parse().unwrap_or(0);
    let chapter = q(&query, "chapter");
    // Only chapter IDs advertised by the shared album can be opened.
    let mut data = gallery_data(app, site, gid, token, detail_page).await?;
    let has_chapters = app
        .providers
        .capabilities(site)
        .is_some_and(|c| c.reader.chapters);
    if has_chapters && !chapter.is_empty() && data["activeChapter"] != chapter {
        if !data["chapters"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| row["id"] == chapter)
        {
            return Err(missing());
        }
        data = gallery_data(app, site, gid, chapter, 0).await?;
    }
    let result = match action {
        "gallery" => {
            data["cover"] = image_url(secret, id, &data["cover"]);
            if let Some(thumbs) = data["thumbs"].as_array_mut() {
                for thumb in thumbs {
                    let sprite = &mut thumb["sprite"];
                    sprite["url"] = image_url(secret, id, &sprite["url"]);
                    if let Some(sprite) = sprite.as_object_mut() {
                        sprite.remove("nativeSrc");
                    }
                    thumb.as_object_mut().unwrap().remove("ptoken");
                }
            }
            data.as_object_mut().unwrap().remove("favorited");
            data.as_object_mut().unwrap().remove("favoriteName");
            data
        }
        "page" => {
            let page: u64 = q(&query, "page").parse().map_err(|_| missing())?;
            let thumb = data["thumbs"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|thumb| thumb["page"] == page)
                .ok_or_else(missing)?;
            let page = page.to_string();
            let page_token = if has_chapters {
                string(&data["activeChapter"])
            } else if app.providers.token_bound_to_gid(site) {
                token
            } else {
                let pt = string(&thumb["ptoken"]);
                if pt.is_empty() { token } else { pt }
            };
            let info = app
                .providers
                .page(app, site, gid, page_token, &page, &Query::new())
                .await?
                .into_wire_value();
            json!({"src":image_url(secret, id, &info["src"]),
                "first":data["thumbs"][0]["page"],
                "last":data["thumbs"].as_array().and_then(|thumbs| thumbs.last()).map(|thumb| &thumb["page"])})
        }
        _ => return Err(missing()),
    };
    Ok(Some(ssl::no_store(result)))
}
