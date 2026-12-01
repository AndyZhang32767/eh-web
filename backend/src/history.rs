use super::*;

const DEFAULT_LIMIT: usize = 200;
const MAX_LIMIT: u64 = 2000;

pub(super) fn load(dir: &Path) -> Result<Value> {
    let path = dir.join("history.json");
    let mut history = read(&path, json!({"limit":DEFAULT_LIMIT,"entries":[]}))?;
    let limit = limit(&history);
    let entries = history["entries"]
        .as_array_mut()
        .ok_or_else(|| error(500, "无法读取阅读历史"))?;
    entries.truncate(limit);
    Ok(history)
}

fn limit(history: &Value) -> usize {
    history["limit"]
        .as_u64()
        .filter(|n| *n <= MAX_LIMIT)
        .map_or(DEFAULT_LIMIT, |n| n as usize)
}

pub(super) fn settings(app: &App) -> Value {
    json!({"limit":limit(&app.history.lock().unwrap())})
}

pub(super) fn entries(app: &App, query: &Query) -> Value {
    let history = app.history.lock().unwrap();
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
    json!(entries)
}

fn update(app: &App, change: impl FnOnce(&mut Value)) -> Result<()> {
    let mut history = app.history.lock().unwrap();
    let mut next = history.clone();
    change(&mut next);
    let limit = limit(&next);
    next["entries"].as_array_mut().unwrap().truncate(limit);
    if next != *history {
        save(&app.dir.join("history.json"), &next)?;
        *history = next;
    }
    Ok(())
}

pub(super) fn set_limit(app: &App, body: &Value) -> Result<Value> {
    let n = body["limit"]
        .as_u64()
        .filter(|n| *n <= MAX_LIMIT)
        .ok_or_else(|| error(400, "请输入 0–2000 之间的记录条数"))?;
    update(app, |history| history["limit"] = json!(n))?;
    Ok(json!({"limit":n}))
}

fn key(entry: &Value) -> (&str, &str, &str) {
    (
        string(&entry["site"]),
        string(&entry["gid"]),
        string(&entry["token"]),
    )
}

fn valid_key(entry: &Value) -> Result<(&str, &str, &str)> {
    let (site, gid, token) = key(entry);
    let ok = match site {
        "eh" | "ex" => matches(r"^[0-9]{1,16}$", gid) && matches(r"^[0-9a-f]{10}$", token),
        "nh" => nh::valid_gallery(gid, token),
        _ => false,
    };
    if !ok {
        return Err(error(400, "阅读历史标识无效"));
    }
    Ok((site, gid, token))
}

pub(super) fn remove(app: &App, body: &Value) -> Result<Value> {
    let entry_key = valid_key(body)?;
    update(app, |history| {
        history["entries"]
            .as_array_mut()
            .unwrap()
            .retain(|entry| key(entry) != entry_key)
    })?;
    Ok(json!({"ok":true}))
}

fn record(raw: &Value) -> Result<Value> {
    let (site, gid, token) = valid_key(raw)?;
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
    Ok(
        json!({"site":site,"gid":gid,"token":token,"title":title,"page":page,"total":total,"time":time}),
    )
}

pub(super) fn store(app: &App, body: &Value) -> Result<Value> {
    let records = body["entries"]
        .as_array()
        .filter(|entries| entries.len() <= 20)
        .ok_or_else(|| error(400, "单次最多写入 20 条阅读历史"))?;
    let records: Vec<_> = records.iter().map(record).collect::<Result<_>>()?;
    update(app, |history| {
        if limit(history) == 0 {
            return;
        }
        let entries = history["entries"].as_array_mut().unwrap();
        for record in records {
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
