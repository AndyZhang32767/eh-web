use super::*;

fn normalize_sites_with(
    valid_sites: &[String],
    value: Option<&Value>,
    allow_missing: bool,
) -> Result<Vec<String>> {
    let Some(raw) = value else {
        return if allow_missing {
            Ok(valid_sites.to_vec())
        } else {
            Err(error(400, "请至少选择一个可见分组"))
        };
    };
    let arr = raw
        .as_array()
        .ok_or_else(|| error(400, "可见分组格式无效"))?;
    let mut selected = Vec::new();
    for item in arr {
        let Some(site) = item.as_str() else {
            return Err(error(400, "可见分组包含无效站点"));
        };
        if !valid_sites.iter().any(|s| s == site) {
            return Err(error(400, "可见分组包含无效站点"));
        }
    }
    for site in valid_sites {
        if arr.iter().any(|v| v.as_str() == Some(site.as_str())) {
            selected.push(site.clone());
        }
    }
    if selected.is_empty() {
        return Err(error(400, "请至少选择一个可见分组"));
    }
    Ok(selected)
}

pub(super) fn allowed_sites(cfg: &Value, id: &str, valid_sites: &[String]) -> Vec<String> {
    let raw = cfg["users"][id].get("sites");
    // A temporarily uninstalled provider must not widen an existing site grant.
    match raw {
        None => valid_sites.to_vec(),
        Some(value) => valid_sites.iter()
            .filter(|site| value.as_array().is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(site.as_str()))))
            .cloned()
            .collect(),
    }
}

pub(super) fn can_use_dynamic_library(cfg: &Value, id: &str) -> bool {
    cfg["users"][id]
        .get("dynamicLibrary")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

pub(super) fn can_use_dynamic_profile(cfg: &Value, id: &str) -> bool {
    cfg["users"][id]
        .get("dynamicProfile")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn directory(app: &App, id: &str) -> Result<PathBuf> {
    let parsed = uuid::Uuid::parse_str(id).map_err(|_| error(404, "找不到普通用户"))?;
    Ok(app.dir.join("users").join(parsed.to_string()))
}

pub(super) fn list(cfg: &Value, valid_sites: &[String]) -> Value {
    let mut users: Vec<_> = cfg["users"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, user)| {
            let sites = allowed_sites(cfg, id, valid_sites);
            let dynamic_library = can_use_dynamic_library(cfg, id);
            let dynamic_profile = can_use_dynamic_profile(cfg, id);
            json!({
                "id": id,
                "remark": user["remark"],
                "sites": sites,
                "dynamicLibrary": dynamic_library,
                "dynamicProfile": dynamic_profile,
            })
        })
        .collect();
    users.sort_by(|a, b| string(&a["remark"]).cmp(string(&b["remark"])));
    json!(users)
}

pub(super) async fn create(app: &App, body: &Value) -> Result<Value> {
    let remark = string(&body["remark"]).trim();
    if !auth::valid_username(remark) {
        return Err(error(400, "请输入 1–80 个字符的用户名"));
    }
    if auth::username_taken(&app.config(), remark, None) {
        return Err(error(409, "此用户名已被使用"));
    }
    let sites = normalize_sites_with(&app.providers.ids(), body.get("sites"), true)?;
    let dynamic_library = body
        .get("dynamicLibrary")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let dynamic_profile = body
        .get("dynamicProfile")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let prepared = auth::prepare_password(app, string(&body["password"]), false).await?;
    let id = uuid::Uuid::new_v4().to_string();
    let dir = directory(app, &id)?;
    app.update(|cfg| {
        if auth::username_taken(cfg, remark, None) {
            return Err(error(409, "此用户名已被使用"));
        }
        let hash = prepared.into_hash(cfg)?;
        fs::create_dir_all(&dir)?;
        cfg["users"][&id] = json!({
            "remark": remark,
            "passwordHash": hash,
            "sites": sites,
            "dynamicLibrary": dynamic_library,
            "dynamicProfile": dynamic_profile,
        });
        Ok(json!({
            "id": id,
            "remark": remark,
            "sites": sites,
            "dynamicLibrary": dynamic_library,
            "dynamicProfile": dynamic_profile,
        }))
    })
}

fn exists(cfg: &Value, id: &str) -> Result<()> {
    if !cfg["users"][id].is_object() {
        return Err(error(404, "找不到普通用户"));
    }
    Ok(())
}

pub(super) async fn manage(app: &App, id: &str, action: &str, body: &Value) -> Result<Value> {
    match action {
        "rename" | "username" => {
            let raw = string(&body["username"]).trim();
            let name = if raw.is_empty() {
                string(&body["remark"]).trim()
            } else {
                raw
            };
            if !auth::valid_username(name) {
                return Err(error(400, "请输入 1–80 个字符的用户名"));
            }
            app.update(|cfg| {
                exists(cfg, id)?;
                if auth::username_taken(cfg, name, Some(id)) {
                    return Err(error(409, "此用户名已被使用"));
                }
                cfg["users"][id]["remark"] = json!(name);
                Ok(())
            })?;
            return Ok(json!({"ok":true,"username":name,"remark":name}));
        }
        "sites" | "permissions" => {
            let sites = if body.get("sites").is_some() {
                Some(normalize_sites_with(
                    &app.providers.ids(),
                    body.get("sites"),
                    false,
                )?)
            } else if action == "sites" {
                return Err(error(400, "请至少选择一个可见分组"));
            } else {
                None
            };
            let dynamic_library = body.get("dynamicLibrary").and_then(Value::as_bool);
            let dynamic_profile = body.get("dynamicProfile").and_then(Value::as_bool);
            let updated = app.update(|cfg| {
                exists(cfg, id)?;
                if let Some(ref s) = sites {
                    cfg["users"][id]["sites"] = json!(s);
                }
                if let Some(dl) = dynamic_library {
                    cfg["users"][id]["dynamicLibrary"] = json!(dl);
                }
                if let Some(dp) = dynamic_profile {
                    cfg["users"][id]["dynamicProfile"] = json!(dp);
                }
                let final_sites = allowed_sites(cfg, id, &app.providers.ids());
                Ok(json!({
                    "ok": true,
                    "sites": final_sites,
                    "dynamicLibrary": can_use_dynamic_library(cfg, id),
                    "dynamicProfile": can_use_dynamic_profile(cfg, id),
                }))
            })?;
            return Ok(updated);
        }
        "password" => {
            let prepared = auth::prepare_password(app, string(&body["password"]), false).await?;
            app.update(|cfg| {
                exists(cfg, id)?;
                let hash = prepared.into_hash(cfg)?;
                cfg["users"][id]["passwordHash"] = json!(hash);
                auth::revoke_user_sessions(cfg, Some(id));
                Ok(())
            })?;
        }
        "clear-history" => {
            edit_records(app, id, |records| {
                records.remove("history");
                records.remove("search");
                Ok(())
            })?;
        }
        "delete" => {
            let _guard = app.user_records.lock().unwrap();
            let dir = directory(app, id)?;
            app.update(|cfg| {
                exists(cfg, id)?;
                cfg["users"].as_object_mut().unwrap().remove(id);
                auth::revoke_user_sessions(cfg, Some(id));
                Ok(())
            })?;
            let _ = app.user_profiles.reset_profile(id);
            let _ = app.exposure.clear(Some(id));
            let _ = fs::remove_file(app.dir.join("user_profiles").join(format!("profile_{id}.json")));
            let _ = fs::remove_file(app.dir.join(format!("preferences_{id}.json")));
            let _ = fs::remove_file(app.dir.join("rec_cache").join(format!("rec_snapshot_{id}.json")));
            let _ = fs::remove_file(app.dir.join("rec_cache").join(format!("rec_queue_{id}.json")));
            if let Err(e) = fs::remove_file(dir.join("records.json"))
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e.into());
            }
            if let Err(e) = fs::remove_dir(dir)
                && !matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                )
            {
                return Err(e.into());
            }
        }
        _ => return Err(error(404, "不支持的用户操作")),
    }
    Ok(json!({"ok":true}))
}

fn edit_records<T>(
    app: &App,
    id: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>) -> Result<T>,
) -> Result<T> {
    let _guard = app.user_records.lock().unwrap();
    exists(&app.config(), id)?;
    let dir = directory(app, id)?;
    let path = dir.join("records.json");
    let records = read(&path, json!({}))?;
    let mut next = records
        .as_object()
        .ok_or_else(|| error(500, "无法读取用户记录"))?
        .clone();
    let result = edit(&mut next)?;
    let next = Value::Object(next);
    if next != records {
        fs::create_dir_all(dir)?;
        save(&path, &next)?;
    }
    Ok(result)
}

pub(super) fn read_record(app: &App, id: &str, field: &str, default: Value) -> Result<Value> {
    let _guard = app.user_records.lock().unwrap();
    exists(&app.config(), id)?;
    let records = read(&directory(app, id)?.join("records.json"), json!({}))?;
    Ok(records.get(field).cloned().unwrap_or(default))
}

pub(super) fn update_record<T>(
    app: &App,
    id: &str,
    field: &str,
    default: Value,
    edit: impl FnOnce(&mut Value) -> Result<T>,
) -> Result<T> {
    edit_records(app, id, |records| {
        edit(records.entry(field).or_insert(default))
    })
}

pub(super) fn favorites(app: &App, user: &str, site: &str) -> Result<Value> {
    let items = read_record(app, user, "favorites", json!([]))?;
    Ok(json!({"galleries":items.as_array().into_iter().flatten()
        .filter(|item| item["site"] == site).collect::<Vec<_>>()}))
}

pub(super) fn all_favorites(app: &App, user: &str, allowed_sites: &[String]) -> Result<Value> {
    let items = read_record(app, user, "favorites", json!([]))?;
    let galleries: Vec<&Value> = items
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            item["site"]
                .as_str()
                .is_some_and(|s| allowed_sites.iter().any(|a| a == s))
        })
        .collect();
    let total = galleries.len();
    Ok(json!({ "galleries": galleries, "total": total }))
}

fn favorite_matches(app: &App, item: &Value, site: &str, gid: &str, token: &str) -> bool {
    item["site"] == site
        && item["gid"] == gid
        && (app.providers.token_bound_to_gid(site) || item["token"] == token)
}

pub(super) fn is_favorite(
    app: &App,
    user: &str,
    site: &str,
    gid: &str,
    token: &str,
) -> Result<bool> {
    Ok(read_record(app, user, "favorites", json!([]))?
        .as_array()
        .into_iter()
        .flatten()
        .any(|item| favorite_matches(app, item, site, gid, token)))
}

pub(super) async fn favorite(
    app: &App,
    user: &str,
    site: &str,
    gid: &str,
    token: &str,
    body: &Value,
) -> Result<Value> {
    if !app.providers.valid_gallery(site, gid, token) {
        return Err(error(400, "画廊编号无效"));
    }
    let want = body["favorited"]
        .as_bool()
        .ok_or_else(|| error(400, "无效的收藏操作"))?;
    if want == is_favorite(app, user, site, gid, token)? {
        return Ok(json!({"favorited":want}));
    }
    let item = if want {
        let g = gallery_data(app, site, gid, token, 0).await?;
        let stored_token = if app.providers.token_bound_to_gid(site) {
            gid
        } else {
            token
        };
        Some(
            json!({"site":site,"gid":gid,"token":stored_token,
            "title":g["title"],"titleJpn":g["titleJpn"],"thumb":g["cover"],"category":g["category"],
            "pages":g["pages"],"rating":g["rating"],"uploader":g["uploader"]}),
        )
    } else {
        None
    };
    update_record(app, user, "favorites", json!([]), |items| {
        let items = items
            .as_array_mut()
            .ok_or_else(|| error(500, "无法读取收藏夹"))?;
        items.retain(|item| !favorite_matches(app, item, site, gid, token));
        if let Some(item) = item {
            items.insert(0, item);
        }
        Ok(json!({"favorited":want}))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_grants_follow_registration_without_expanding_access() {
        let cfg = json!({"users":{"reader":{"sites":["custom"]}}});
        let mut ids = vec!["eh".to_string()];
        assert!(allowed_sites(&cfg, "reader", &ids).is_empty());
        let mgr = crate::providers::build_default_registry();
        assert!(mgr.allowed_enabled_sites(&cfg, &[]).is_empty());
        ids.push("custom".into());
        assert_eq!(allowed_sites(&cfg, "reader", &ids), ["custom"]);
        assert!(normalize_sites_with(&ids, Some(&json!(["unknown"])), false).is_err());
    }
}
