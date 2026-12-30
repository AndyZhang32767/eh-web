use super::*;

const DEFAULT_LIMIT: usize = 200;
const DEFAULT_SEARCH_LIMIT: usize = 10;
const MIN_SEARCH_LIMIT: u64 = 1;
pub const SCHEMA_VERSION: u64 = 2;

/// Atomic, idempotent schema migration for `history.json` (run BEFORE truncation!).
///
/// - Creates a `.v1.bak` backup of the original file before rewriting.
/// - Preserves every existing field (`site`, `gid`, `token`, `page`, `total`, `time`,
///   plus any unrecognized legacy fields and entries belonging to uninstalled providers).
/// - Rolls back from backup if atomic write fails.
pub fn migrate_history_file(path: &Path) -> Result<Value> {
    let existed = path.is_file();
    let mut history = read(
        path,
        json!({"schemaVersion": SCHEMA_VERSION, "limit": DEFAULT_LIMIT, "entries": []}),
    )?;
    if !history.is_object() {
        return Err(error(500, "无法读取阅读历史"));
    }
    let current_ver = history["schemaVersion"].as_u64().unwrap_or(1);
    if !history["entries"].is_array() {
        history["entries"] = json!([]);
    }
    if current_ver < SCHEMA_VERSION {
        let backup = PathBuf::from(format!("{}.v{current_ver}.bak", path.display()));
        if existed && !backup.exists() {
            fs::copy(path, &backup)?;
        }
        // Deduplicate strictly identical `(site, gid, token)` keeping newest while preserving
        // all extra/unrecognized fields and uninstalled-provider records.
        let mut seen = std::collections::HashSet::new();
        let mut cleaned = Vec::new();
        for entry in history["entries"].as_array().cloned().unwrap_or_default() {
            let k = (
                string(&entry["site"]).to_owned(),
                string(&entry["gid"]).to_owned(),
                string(&entry["token"]).to_owned(),
            );
            if k.0.is_empty() || k.1.is_empty() || seen.insert(k) {
                cleaned.push(entry);
            }
        }
        history["entries"] = Value::Array(cleaned);
        history["schemaVersion"] = json!(SCHEMA_VERSION);
        if existed {
            if let Err(e) = save(path, &history) {
                if backup.exists() {
                    let _ = fs::copy(&backup, path);
                }
                return Err(e);
            }
        }
    }
    Ok(history)
}

/// Atomic, idempotent schema migration for `search_history.json` (run BEFORE truncation!).
/// Never overwrites raw historical search expressions with new UTD syntax.
pub fn migrate_search_history_file(path: &Path) -> Result<Value> {
    let existed = path.is_file();
    let mut search = read(
        path,
        json!({"schemaVersion": SCHEMA_VERSION, "limit": DEFAULT_SEARCH_LIMIT, "eh": [], "nh": [], "jm": [], "ht": []}),
    )?;
    if !search.is_object() {
        return Err(error(500, "无法读取搜索记录"));
    }
    let current_ver = search["schemaVersion"].as_u64().unwrap_or(1);
    if current_ver < SCHEMA_VERSION {
        let backup = PathBuf::from(format!("{}.v{current_ver}.bak", path.display()));
        if existed && !backup.exists() {
            fs::copy(path, &backup)?;
        }
        search["schemaVersion"] = json!(SCHEMA_VERSION);
        if existed {
            if let Err(e) = save(path, &search) {
                if backup.exists() {
                    let _ = fs::copy(&backup, path);
                }
                return Err(e);
            }
        }
    }
    Ok(search)
}

pub(super) fn load(dir: &Path) -> Result<Value> {
    let path = dir.join("history.json");
    let mut history = migrate_history_file(&path)?;
    let limit = limit(&history);
    let entries = history["entries"]
        .as_array_mut()
        .ok_or_else(|| error(500, "无法读取阅读历史"))?;
    entries.truncate(limit);
    Ok(history)
}

/// Links existing reading history entries to protected UGI Work IDs without modifying
/// per-gallery reading progress or removing records for uninstalled providers.
pub(super) fn link_existing_to_ugi(app: &App) {
    let snapshot: Vec<(String, String, String, String, u64, u64)> = {
        let hist = app.history.lock().unwrap();
        hist["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let site = e["site"].as_str()?.to_owned();
                let gid = e["gid"].as_str()?.to_owned();
                let token = e["token"].as_str().unwrap_or("").to_owned();
                let title = e["title"].as_str().unwrap_or("").to_owned();
                let total = e["total"].as_u64().unwrap_or(0);
                let time = e["time"].as_u64().unwrap_or(0);
                (!site.is_empty() && !gid.is_empty()).then_some((site, gid, token, title, total, time))
            })
            .collect()
    };
    for (site, gid, token, title, total, time) in snapshot {
        if let Ok(wid) = app.ugi.register_protected_gallery(
            &app.utd,
            &site,
            &gid,
            &token,
            &title,
            (total > 0).then_some(total as u32),
            None,
        ) {
            if time > 0 {
                app.exposure.record_read("admin", &wid, time);
            }
        }
    }
}

fn limit(history: &Value) -> usize {
    history["limit"]
        .as_u64()
        .map_or(DEFAULT_LIMIT, |n| usize::try_from(n).unwrap_or(usize::MAX))
}

pub(super) fn settings(app: &App) -> Value {
    json!({
        "limit": limit(&app.history.lock().unwrap()),
        "searchLimit": search_limit(&app.search_history.lock().unwrap())
    })
}

pub(super) fn entries(app: &App, user: Option<&str>, query: &Query) -> Result<Value> {
    let history = match user {
        Some(id) => users::read_record(app, id, "history", json!({"entries":[]}))?,
        None => app.history.lock().unwrap().clone(),
    };
    let entries: Vec<_> = history["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| {
            ["site", "gid", "token"].into_iter().all(|field| {
                query
                    .get(field)
                    .is_none_or(|value| entry[field] == value.as_str())
            })
        })
        .collect();
    Ok(json!(entries))
}

pub(super) fn entries_with_cloud(app: &App, query: &Query, cloud: Vec<Value>) -> Value {
    let mut merged: Vec<Value> = {
        let history = app.history.lock().unwrap();
        history["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| {
                ["site", "gid", "token"].into_iter().all(|field| {
                    query
                        .get(field)
                        .is_none_or(|value| entry[field] == value.as_str())
                })
            })
            .cloned()
            .collect()
    };
    for remote in cloud {
        let gid = string(&remote["gid"]);
        if gid.is_empty() {
            continue;
        }
        if let Some(existing) = merged.iter_mut().find(|e| string(&e["gid"]) == gid) {
            let rt = remote["time"].as_u64().unwrap_or(0);
            let lt = existing["time"].as_u64().unwrap_or(0);
            if rt > lt {
                existing["time"] = json!(rt);
            }
            existing["cloud"] = json!(true);
        } else {
            merged.push(remote);
        }
    }
    merged.sort_by_key(|entry| std::cmp::Reverse(entry["time"].as_u64()));
    json!(merged)
}

fn update(app: &App, user: Option<&str>, change: impl FnOnce(&mut Value)) -> Result<()> {
    let apply = |next: &mut Value| {
        change(next);
        let limit = limit(next);
        next["entries"].as_array_mut().unwrap().truncate(limit);
        Ok(())
    };
    if let Some(id) = user {
        return users::update_record(app, id, "history", json!({"entries":[]}), apply);
    }
    let mut history = app.history.lock().unwrap();
    let mut next = history.clone();
    apply(&mut next)?;
    if next != *history {
        save(&app.dir.join("history.json"), &next)?;
        *history = next;
    }
    Ok(())
}

pub(super) fn set_limit(app: &App, body: &Value) -> Result<Value> {
    if body.get("limit").is_none() && body.get("searchLimit").is_none() {
        return Err(error(400, "请输入有效的记录条数"));
    }
    if let Some(raw_limit) = body.get("limit") {
        let n = raw_limit
            .as_u64()
            .ok_or_else(|| error(400, "请输入不小于 0 的浏览记录条数"))?;
        update(app, None, |history| history["limit"] = json!(n))?;
    }
    if let Some(raw_search) = body.get("searchLimit") {
        let n = raw_search
            .as_u64()
            .filter(|n| *n >= MIN_SEARCH_LIMIT)
            .ok_or_else(|| error(400, "请输入不小于 1 的搜索记录条数"))?;
        update_search(app, None, |search| search["limit"] = json!(n))?;
    }
    Ok(settings(app))
}

fn key(entry: &Value) -> (&str, &str, &str) {
    (
        string(&entry["site"]),
        string(&entry["gid"]),
        string(&entry["token"]),
    )
}

fn valid_key<'a>(app: &App, entry: &'a Value) -> Result<(&'a str, &'a str, &'a str)> {
    let (site, gid, token) = key(entry);
    if !app.providers.valid_gallery(site, gid, token) {
        return Err(error(400, "阅读历史标识无效"));
    }
    Ok((site, gid, token))
}

pub(super) fn remove(app: &App, user: Option<&str>, body: &Value) -> Result<Value> {
    let entry_key = valid_key(app, body)?;
    update(app, user, |history| {
        history["entries"]
            .as_array_mut()
            .unwrap()
            .retain(|entry| key(entry) != entry_key)
    })?;
    Ok(json!({"ok":true}))
}

fn record(app: &App, raw: &Value) -> Result<Value> {
    let (site, gid, token) = valid_key(app, raw)?;
    let invalid = || error(400, "阅读历史记录无效");
    let page = raw["page"].as_u64().ok_or_else(invalid)?;
    let total = raw["total"].as_u64().ok_or_else(invalid)?;
    if page == 0 || page > total || total > 1_000_000 {
        return Err(invalid());
    }
    let time = raw["time"]
        .as_u64()
        .filter(|t| *t <= 8_640_000_000_000_000)
        .ok_or_else(invalid)?
        .min(now());
    let title: String = string(&raw["title"]).chars().take(500).collect();
    let thumb: String = string(&raw["thumb"]).trim().chars().take(1024).collect();
    let mut obj = json!({"site":site,"gid":gid,"token":token,"title":title,"page":page,"total":total,"time":time});
    if !thumb.is_empty() {
        obj["thumb"] = json!(thumb);
    }
    Ok(obj)
}

pub(super) fn store(app: &App, user: Option<&str>, body: &Value) -> Result<Value> {
    let records = body["entries"]
        .as_array()
        .filter(|entries| entries.len() <= 20)
        .ok_or_else(|| error(400, "单次最多写入 20 条阅读历史"))?;
    let records: Vec<_> = records.iter().map(|r| record(app, r)).collect::<Result<_>>()?;
    let user_scope = user.unwrap_or("admin");
    let mut enriched_records = Vec::with_capacity(records.len());
    for mut rec in records {
        if let Ok(wid) = app.ugi.register_protected_gallery(
            &app.utd,
            string(&rec["site"]),
            string(&rec["gid"]),
            string(&rec["token"]),
            string(&rec["title"]),
            rec["total"].as_u64().map(|t| t as u32),
            None,
        ) {
            rec["workId"] = json!(wid);
            if let Some(t) = rec["time"].as_u64() {
                app.exposure.record_read(user_scope, &wid, t);
            }
        }
        enriched_records.push(rec);
    }
    update(app, user, |history| {
        if limit(history) == 0 {
            return;
        }
        let entries = history["entries"].as_array_mut().unwrap();
        for record in enriched_records {
            if let Some(index) = entries.iter().position(|entry| key(entry) == key(&record)) {
                if entries[index]["time"].as_u64() > record["time"].as_u64() {
                    continue;
                }
                entries.swap_remove(index);
            }
            entries.push(record);
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry["time"].as_u64()));
    })?;
    Ok(json!({"ok":true}))
}

// ---------- search history (per-provider bucket) ----------

fn search_limit(search: &Value) -> usize {
    search["limit"]
        .as_u64()
        .map(|n| usize::try_from(n.max(MIN_SEARCH_LIMIT)).unwrap_or(usize::MAX))
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
}

pub(super) fn load_search(dir: &Path) -> Result<Value> {
    let path = dir.join("search_history.json");
    let mut search = migrate_search_history_file(&path)?;
    if !search.is_object() {
        return Err(error(500, "无法读取搜索记录"));
    }
    let limit = search_limit(&search);
    search["limit"] = json!(limit);
    if !search["eh"].is_array() {
        search["eh"] = json!([]);
    }
    if let Some(obj) = search.as_object_mut() {
        for (key, val) in obj.iter_mut() {
            if matches!(key.as_str(), "schemaVersion" | "limit") {
                continue;
            }
            if let Some(arr) = val.as_array_mut() {
                arr.truncate(limit);
            }
        }
    }
    Ok(search)
}

fn update_search(app: &App, user: Option<&str>, change: impl FnOnce(&mut Value)) -> Result<()> {
    let buckets = app.providers.search_buckets();
    let apply = |next: &mut Value| {
        change(next);
        let limit = search_limit(next);
        for bucket in &buckets {
            if !next[bucket.as_str()].is_array() {
                next[bucket.as_str()] = json!([]);
            }
            next[bucket.as_str()].as_array_mut().unwrap().truncate(limit);
        }
        Ok(())
    };
    if let Some(id) = user {
        return users::update_record(app, id, "search", json!({"eh":[]}), apply);
    }
    let mut search = app.search_history.lock().unwrap();
    let mut next = search.clone();
    apply(&mut next)?;
    if next != *search {
        save(&app.dir.join("search_history.json"), &next)?;
        *search = next;
    }
    Ok(())
}

pub(super) fn search_entries(app: &App, user: Option<&str>, site: &str) -> Result<Value> {
    let bucket = app.providers.search_bucket(site);
    let syntax_jm = app
        .providers
        .capabilities(site)
        .is_some_and(|c| c.search.syntax_mode == "jm");
    let items: Vec<(String, u64)> = {
        let search = match user {
            Some(id) => users::read_record(app, id, "search", json!({}))?,
            None => app.search_history.lock().unwrap().clone(),
        };
        search[bucket.as_str()]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let query = entry["query"].as_str()?.trim().to_owned();
                if query.is_empty() {
                    return None;
                }
                let time = entry["time"].as_u64().unwrap_or(0);
                Some((query, time))
            })
            .collect()
    };
    Ok(json!(
        items
            .into_iter()
            .map(|(query, time)| {
                let labels = if query.starts_with("#/paste/") {
                    json!([])
                } else if syntax_jm {
                    tags::jm_history_labels(&query)
                } else {
                    tags::history_labels(app, &query)
                };
                json!({"query":query,"time":time,"labels":labels})
            })
            .collect::<Vec<_>>()
    ))
}

pub(super) fn store_search(
    app: &App,
    user: Option<&str>,
    site: &str,
    body: &Value,
) -> Result<Value> {
    let raw = string(&body["query"]).trim().to_owned();
    let paste = raw.starts_with("#/paste/");
    let limit = if paste { 16384 } else { 500 };
    if raw.is_empty() || raw.encode_utf16().count() > limit {
        return Err(error(400, "搜索关键词无效"));
    }
    let bucket = app.providers.search_bucket(site);
    let syntax_jm = app
        .providers
        .capabilities(site)
        .is_some_and(|c| c.search.syntax_mode == "jm");
    let resolved = if paste || syntax_jm {
        raw
    } else {
        tags::resolve_local(app, &raw).trim().to_owned()
    };
    if resolved.is_empty() || resolved.encode_utf16().count() > limit {
        return Err(error(400, "搜索关键词无效"));
    }
    let stamp = now();
    update_search(app, user, |search| {
        if !search[bucket.as_str()].is_array() {
            search[bucket.as_str()] = json!([]);
        }
        let arr = search[bucket.as_str()].as_array_mut().unwrap();
        arr.retain(|entry| !string(&entry["query"]).eq_ignore_ascii_case(&resolved));
        arr.insert(0, json!({"query":resolved,"time":stamp}));
    })?;
    Ok(json!({"ok":true}))
}

pub(super) fn remove_search(
    app: &App,
    user: Option<&str>,
    site: &str,
    body: &Value,
) -> Result<Value> {
    let query = string(&body["query"]).trim().to_owned();
    if query.is_empty() {
        return Err(error(400, "搜索关键词无效"));
    }
    let bucket = app.providers.search_bucket(site);
    update_search(app, user, |search| {
        if let Some(arr) = search[bucket.as_str()].as_array_mut() {
            arr.retain(|entry| string(&entry["query"]) != query);
        }
    })?;
    Ok(json!({"ok":true}))
}

pub(super) fn clear_search(app: &App, user: Option<&str>) -> Result<Value> {
    let buckets = app.providers.search_buckets();
    update_search(app, user, |search| {
        for bucket in &buckets {
            search[bucket.as_str()] = json!([]);
        }
    })?;
    Ok(json!({"ok":true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_buckets_separate_eh_ex_nh_jm_and_ht() {
        let mgr = providers::build_default_registry();
        assert_eq!(mgr.search_bucket("eh"), "eh");
        assert_eq!(mgr.search_bucket("ex"), "eh");
        assert_eq!(mgr.search_bucket("nh"), "nh");
        assert_eq!(mgr.search_bucket("jm"), "jm");
        assert_eq!(mgr.search_bucket("ht"), "ht");
    }

    #[test]
    fn load_search_defaults_enforces_min_without_upper_cap() {
        let dir = tempfile::tempdir().unwrap();
        let initial = load_search(dir.path()).unwrap();
        assert_eq!(DEFAULT_SEARCH_LIMIT, 10);
        assert_eq!(
            initial,
            json!({"schemaVersion":SCHEMA_VERSION,"limit":DEFAULT_SEARCH_LIMIT,"eh":[],"nh":[],"jm":[],"ht":[]})
        );

        std::fs::write(
            dir.path().join("search_history.json"),
            json!({
                "limit": 0,
                "eh": [{"query":"a","time":2},{"query":"b","time":1}],
                "nh": [{"query":"c","time":2},{"query":"d","time":1}],
                "jm": [{"query":"+e","time":2},{"query":"f","time":1}],
                "ht": [{"query":"g","time":2},{"query":"h","time":1}]
            })
            .to_string(),
        )
        .unwrap();
        let clamped_min = load_search(dir.path()).unwrap();
        assert_eq!(clamped_min["limit"], 1);
        assert_eq!(clamped_min["eh"].as_array().unwrap().len(), 1);
        assert_eq!(clamped_min["nh"].as_array().unwrap().len(), 1);
        assert_eq!(clamped_min["jm"].as_array().unwrap().len(), 1);
        assert_eq!(clamped_min["ht"].as_array().unwrap().len(), 1);

        let entries: Vec<_> = (0..12)
            .map(|i| json!({"query": format!("q{i}"), "time": i}))
            .collect();
        std::fs::write(
            dir.path().join("search_history.json"),
            json!({
                "limit": 50,
                "eh": entries,
                "nh": entries,
                "jm": entries,
                "ht": entries
            })
            .to_string(),
        )
        .unwrap();
        let high_limit = load_search(dir.path()).unwrap();
        assert_eq!(high_limit["limit"], 50);
        assert_eq!(high_limit["eh"].as_array().unwrap().len(), 12);
        assert_eq!(high_limit["nh"].as_array().unwrap().len(), 12);
        assert_eq!(high_limit["jm"].as_array().unwrap().len(), 12);
        assert_eq!(high_limit["ht"].as_array().unwrap().len(), 12);
    }
}
