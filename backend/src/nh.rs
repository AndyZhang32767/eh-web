//! nhentai support through its public v2 JSON API (https://nhentai.net/api/v2/docs).
//!
//! The frontend keeps using E-Hentai search syntax so confirmed tags still render as
//! chips; queries are converted to nhentai syntax here, right before the request.
use super::*;
use std::{
    collections::HashSet,
    sync::OnceLock,
    time::{Duration, Instant},
};

const API: &str = "https://nhentai.net/api/v2";
const AGENT: &str = concat!(
    "EH-Web/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/AndyZhang32767/eh-web)"
);
pub(super) const REFERER: &str = "https://nhentai.net/";
const IMAGE_SERVERS: [&str; 4] = [
    "https://i1.nhentai.net",
    "https://i2.nhentai.net",
    "https://i3.nhentai.net",
    "https://i4.nhentai.net",
];
const THUMB_SERVERS: [&str; 4] = [
    "https://t1.nhentai.net",
    "https://t2.nhentai.net",
    "https://t3.nhentai.net",
    "https://t4.nhentai.net",
];
/// Country/region filter codes and the nhentai language each one searches for.
/// nhentai has no Simplified/Traditional split, so Chinese is a single option.
const COUNTRIES: [(&str, &str, &str); 3] = [
    ("cn", "chinese", "中文"),
    ("jp", "japanese", "日语"),
    ("us", "english", "英语"),
];
/// Well-known nhentai language tag ids, used to badge listing cards (which only carry ids).
const LANGUAGE_IDS: [(u64, &str); 3] = [(29963, "cn"), (12227, "us"), (6346, "jp")];
const CACHE_TTL: Duration = Duration::from_secs(600);
const CACHE_SIZE: usize = 64;

pub(super) fn valid_gallery(gid: &str, token: &str) -> bool {
    matches(r"^[1-9]\d{0,9}$", gid) && matches(r"^\d{1,16}$", token)
}

fn api_key(app: &App) -> String {
    string(&app.config()["nh"]["apiKey"]).trim().to_owned()
}

async fn request_json(
    app: &App,
    method: Method,
    path: &str,
    query: &[(&str, String)],
    auth: Option<&str>,
) -> Result<Value> {
    let mut target =
        Url::parse(&format!("{API}{path}")).map_err(|e| error(400, e.to_string()))?;
    if !query.is_empty() {
        target.query_pairs_mut().extend_pairs(query);
    }
    let key = auth.map(str::trim).map(str::to_owned).unwrap_or_else(|| api_key(app));
    let mut req = app
        .client()?
        .request(method, target)
        .header(header::USER_AGENT, AGENT)
        .header(header::ACCEPT, "application/json");
    if !key.is_empty() {
        req = req.header(header::AUTHORIZATION, format!("Key {key}"));
    }
    let reply = req.send().await?;
    let status = reply.status();
    if status.is_success() {
        return reply
            .json()
            .await
            .map_err(|e| error(502, format!("nhentai 返回了无法识别的数据：{e}")));
    }
    let challenge = reply
        .headers()
        .get("cf-mitigated")
        .is_some_and(|v| v == "challenge");
    let body: Value = reply.json().await.unwrap_or(Value::Null);
    let detail = body["error"]
        .as_str()
        .or_else(|| body["detail"].as_str())
        .map(str::to_owned);
    Err(match status.as_u16() {
        _ if challenge => error(
            403,
            "nhentai 返回了 Cloudflare 验证页面，请更换代理节点后重试",
        ),
        401 => error(401, "Nhentai 账号凭证无效或已过期，请在管理页重新登录"),
        404 => error(404, "nhentai 上找不到该画廊"),
        429 => error(
            429,
            "nhentai 请求过于频繁，请稍后再试（未登录时每分钟最多搜索 10 次）",
        ),
        code => error(
            code,
            detail.map_or_else(
                || format!("nhentai HTTP {status}"),
                |d| format!("nhentai：{d}"),
            ),
        ),
    })
}

async fn get(app: &App, path: &str, query: &[(&str, String)]) -> Result<Value> {
    request_json(app, Method::GET, path, query, None).await
}

pub(super) async fn login(app: &App, key: &str) -> Result<Value> {
    let key = key.trim();
    if key.is_empty()
        || key.len() > 256
        || key.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(error(400, "请输入有效的 Nhentai API Key"));
    }
    let user = request_json(app, Method::GET, "/user", &[], Some(key)).await?;
    let username = string(&user["username"]).trim().to_owned();
    if username.is_empty() {
        return Err(error(502, "未能读取 Nhentai 用户名"));
    }
    let user_id = user["id"].as_u64();
    app.patch(json!({"nh":{"apiKey":key,"username":username,"userId":user_id}}))?;
    Ok(json!({"username":username,"userId":user_id}))
}

pub(super) fn logout(app: &App) -> Result<()> {
    app.patch(json!({"nh":{"apiKey":"","username":"","userId":Value::Null}}))
}

pub(super) async fn status(app: &App) -> Value {
    let probe = async {
        if !api_key(app).is_empty() {
            get(app, "/user", &[]).await.map(|_| ())
        } else {
            get(app, "/cdn", &[]).await.map(|_| ())
        }
    };
    match tokio::time::timeout(Duration::from_secs(30), probe).await {
        Ok(Ok(())) => json!({"ok":true}),
        Ok(Err(e)) => json!({"ok":false,"error":e.1}),
        Err(_) => json!({"ok":false,"error":"连接超时（30 秒）"}),
    }
}

pub(super) async fn random(app: &App) -> Result<Value> {
    let data = get(app, "/galleries/random", &[]).await?;
    let id = data["id"]
        .as_u64()
        .ok_or_else(|| error(502, "nhentai 未返回有效的随机画廊编号"))?;
    let raw = raw_gallery(app, &id.to_string()).await?;
    let token = string(&raw["media_id"]);
    if !matches(r"^\d{1,16}$", token) {
        return Err(error(502, "nhentai 画廊媒体编号无效"));
    }
    Ok(json!({"gid":id,"token":token}))
}

fn media(servers: &[&str; 4], path: &str, seed: u64) -> Option<String> {
    matches(r"^galleries/\d{1,16}/[\w.]{1,64}$", path)
        .then(|| format!("{}/{path}", servers[(seed % 4) as usize]))
}

fn language_code(name: &str) -> Option<&'static str> {
    COUNTRIES
        .iter()
        .find(|(_, language, _)| *language == name)
        .map(|(code, _, _)| *code)
}

/// Converts one E-Hentai style search term to nhentai syntax, or drops it when
/// nhentai has no equivalent (for example `uploader:` or `reclass:`).
fn convert_term(term: &str) -> Option<String> {
    let rest = term.trim_start_matches('~');
    let (negate, rest) = rest
        .strip_prefix('-')
        .map_or(("", rest), |rest| ("-", rest.trim_start_matches('~')));
    let bare = rest.strip_prefix("weak:").unwrap_or(rest);
    let (prefix, value) = match bare.split_once(':') {
        Some((ns, value)) if !ns.is_empty() && !ns.contains('"') => {
            (Some(ns.to_lowercase()), value)
        }
        _ => (None, bare),
    };
    let value = value.replace('"', "");
    let value = value.trim().trim_end_matches('$').trim();
    if value.is_empty() {
        return None;
    }
    let namespace = match prefix.as_deref() {
        None => None,
        Some("tag" | "tags") => Some("tag"),
        Some("category") => Some("category"),
        Some("pages" | "favorites" | "uploaded") => {
            return Some(format!("{negate}{}:{value}", prefix.unwrap()));
        }
        Some("title") => None,
        Some("uploader" | "comment" | "favnote" | "gid") => return None,
        Some(ns) => match tags::namespace(ns) {
            Some(ns @ ("language" | "artist" | "parody" | "character" | "group")) => Some(ns),
            Some("female" | "male" | "mixed" | "other" | "location" | "cosplayer") => {
                Some("tag")
            }
            Some(_) => return None,
            // Not a namespace (for example "re:zero"): keep it as a keyword.
            None => return Some(quote(negate, None, bare.replace('"', "").trim())),
        },
    };
    Some(quote(negate, namespace, value))
}

fn quote(negate: &str, namespace: Option<&str>, value: &str) -> String {
    let value = if value.contains(char::is_whitespace) {
        format!("\"{value}\"")
    } else {
        value.to_owned()
    };
    match namespace {
        Some(ns) => format!("{negate}{ns}:{value}"),
        None => format!("{negate}{value}"),
    }
}

pub(super) fn convert_query(s: &str) -> String {
    token_regex()
        .find_iter(s)
        .filter_map(|term| convert_term(term.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn country_terms(codes: &str) -> Result<Vec<String>> {
    if codes.is_empty() {
        return Ok(Vec::new());
    }
    let mut selected = HashSet::new();
    for code in codes.split(',') {
        let (_, language, _) = COUNTRIES
            .iter()
            .find(|(key, _, _)| *key == code)
            .ok_or_else(|| error(400, "国家/地区筛选无效"))?;
        selected.insert(*language);
    }
    Ok(match selected.len() {
        0 => Vec::new(),
        n if n == COUNTRIES.len() => Vec::new(),
        1 => vec![format!("language:{}", selected.iter().next().unwrap())],
        // nhentai has no OR operator, so exclude the languages that were not chosen.
        _ => COUNTRIES
            .iter()
            .filter(|(_, language, _)| !selected.contains(language))
            .map(|(_, language, _)| format!("-language:{language}"))
            .collect(),
    })
}

pub(super) async fn preview(app: &App, gid: &str) -> Result<Value> {
    if !matches(r"^[1-9]\d{0,9}$", gid) {
        return Err(error(400, "Invalid gallery id"));
    }
    let raw = raw_gallery(app, gid).await?;
    let ids: Vec<_> = raw["tags"].as_array().into_iter().flatten()
        .filter_map(|tag| tag["id"].as_u64()).collect();
    let title = &raw["title"];
    let thumbnail = string(&raw["thumbnail"]["path"]);
    card(&json!({
        "id": raw["id"], "media_id": raw["media_id"], "tag_ids": ids,
        "english_title": if string(&title["english"]).is_empty() { &title["pretty"] } else { &title["english"] },
        "japanese_title": title["japanese"], "num_pages": raw["num_pages"],
        "num_favorites": raw["num_favorites"],
        "thumbnail": if thumbnail.is_empty() { string(&raw["cover"]["path"]) } else { thumbnail },
    })).ok_or_else(|| error(502, "Invalid nhentai gallery"))
}

fn card(g: &Value) -> Option<Value> {
    let id = g["id"].as_u64()?;
    let token = string(&g["media_id"]);
    if !matches(r"^\d{1,16}$", token) {
        return None;
    }
    let ids: HashSet<u64> = g["tag_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .collect();
    let language = LANGUAGE_IDS
        .iter()
        .find(|(tag, _)| ids.contains(tag))
        .map(|(_, code)| *code);
    Some(json!({"gid":id,"token":token,"title":g["english_title"],"titleJpn":g["japanese_title"],
        "thumb":media(&THUMB_SERVERS, string(&g["thumbnail"]), id),"pages":g["num_pages"],
        "favorites":g["num_favorites"],"language":language,"category":null,"rating":null,"uploader":null}))
}

fn page_number(query: &Query, key: &str) -> Result<Option<u32>> {
    let value = q(query, key);
    if value.is_empty() {
        return Ok(None);
    }
    if !matches(r"^[1-9]\d{0,4}$", value) {
        return Err(error(
            400,
            "请输入有效的页数范围，最少页数应小于或等于最多页数",
        ));
    }
    Ok(value.parse().ok())
}

pub(super) async fn list(app: &App, query: Query) -> Result<Value> {
    let kind = q(&query, "type");
    if kind == "watched" {
        return Err(error(400, "Nhentai 不支持订阅，请使用随机或切换到 EH/EX"));
    }
    let page = ["next", "prev"]
        .iter()
        .find_map(|key| q(&query, key).parse::<u64>().ok())
        .filter(|n| (1..=1_000_000).contains(n))
        .unwrap_or(1);
    if kind == "favorites" {
        if api_key(app).is_empty() {
            return Err(error(401, "请先在管理页登录 Nhentai 账号以查看收藏"));
        }
        let mut params = vec![("page", page.to_string())];
        let search = q(&query, "search");
        if !search.is_empty() {
            let converted = convert_query(&tags::resolve(app, search).await);
            if !converted.trim().is_empty() {
                params.push(("q", converted));
            }
        }
        let data = get(app, "/favorites", &params).await?;
        let items = data["result"].as_array().cloned().unwrap_or_default();
        let pages = data["num_pages"].as_u64().unwrap_or(1);
        let galleries: Vec<_> = items.iter().filter_map(card).collect();
        return Ok(json!({"galleries":galleries,"next":(page < pages).then(|| (page + 1).to_string()),
            "prev":(page > 1).then(|| (page - 1).to_string()),"favCats":[],
            "notice":if galleries.is_empty() {Some("暂无收藏的画廊")} else {None}}));
    }
    let sort = match q(&query, "sort") {
        "" | "date" => "date",
        "popular" => "popular",
        "popular-today" => "popular-today",
        "popular-week" => "popular-week",
        "popular-month" => "popular-month",
        _ => return Err(error(400, "排序参数无效")),
    };
    let (items, pages) = if kind == "popular" {
        let data = get(app, "/galleries/popular", &[]).await?;
        (data.as_array().cloned().unwrap_or_default(), 1)
    } else {
        let mut terms = Vec::new();
        let search = q(&query, "search");
        let tag = q(&query, "tag");
        if !search.is_empty() {
            terms.push(convert_query(&tags::resolve(app, search).await));
        } else if kind == "tag" && !tag.is_empty() {
            let (ns, name) = tag.split_once(':').unwrap_or(("tag", tag));
            terms.push(convert_query(&format!(
                "{ns}:\"{}\"",
                name.replace(['"', '$'], "")
            )));
        }
        terms.extend(country_terms(q(&query, "countries"))?);
        let (min, max) = (page_number(&query, "minPages")?, page_number(&query, "maxPages")?);
        if let (Some(min), Some(max)) = (min, max)
            && min > max
        {
            return Err(error(
                400,
                "请输入有效的页数范围，最少页数应小于或等于最多页数",
            ));
        }
        terms.extend(min.map(|n| format!("pages:>={n}")));
        terms.extend(max.map(|n| format!("pages:<={n}")));
        let text = terms
            .into_iter()
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let data = if text.is_empty() && sort == "date" {
            get(
                app,
                "/galleries",
                &[("page", page.to_string()), ("per_page", "25".into())],
            )
            .await?
        } else {
            let search_query = if text.is_empty() {
                "pages:>0".to_owned()
            } else {
                text
            };
            get(
                app,
                "/search",
                &[
                    ("query", search_query),
                    ("page", page.to_string()),
                    ("sort", sort.into()),
                ],
            )
            .await?
        };
        (
            data["result"].as_array().cloned().unwrap_or_default(),
            data["num_pages"].as_u64().unwrap_or(1),
        )
    };
    let galleries: Vec<_> = items.iter().filter_map(card).collect();
    Ok(json!({"galleries":galleries,"next":(page < pages).then(|| (page + 1).to_string()),
        "prev":(page > 1).then(|| (page - 1).to_string()),"favCats":[],
        "notice":if galleries.is_empty() {Some("nhentai 上没有符合条件的画廊")} else {None}}))
}

async fn raw_gallery(app: &App, gid: &str) -> Result<Value> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((time, value)) = cache.lock().unwrap().get(gid)
        && time.elapsed() < CACHE_TTL
    {
        return Ok(value.clone());
    }
    let value = get(app, &format!("/galleries/{gid}"), &[]).await?;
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

async fn checked(app: &App, gid: &str, token: &str) -> Result<Value> {
    if !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery id"));
    }
    let raw = raw_gallery(app, gid).await?;
    if string(&raw["media_id"]) != token {
        return Err(error(404, "nhentai 画廊编号不匹配"));
    }
    Ok(raw)
}

/// UTC `YYYY-MM-DD HH:MM` without pulling in a date library.
fn date(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60
    )
}

fn comment_page(data: &Value, page: u64) -> Result<Value> {
    let rows = data["result"]
        .as_array()
        .ok_or_else(|| error(502, "Invalid NH comments"))?;
    let comments: Vec<_> = rows
        .iter()
        .map(|row| {
            json!({
                "head":row["poster"]["username"],
                "score":row["post_date"].as_u64().map(date),
                "text":row["body"]
            })
        })
        .collect();
    Ok(json!({"comments":comments,"more":page < data["num_pages"].as_u64().unwrap_or(1)}))
}

pub(super) async fn comments(app: &App, gid: &str, page: u64) -> Result<Value> {
    let data = get(
        app,
        &format!("/galleries/{gid}/comments"),
        &[("page", page.to_string())],
    )
    .await?;
    comment_page(&data, page)
}

#[test]
fn parses_gallery_comments() {
    let data =
        json!({"result":[{"poster":{"username":"A"},"body":"test","post_date":0}],"num_pages":2});
    let result = comment_page(&data, 1).unwrap();
    assert_eq!(result["comments"][0]["head"], "A");
    assert_eq!(result["comments"][0]["text"], "test");
    assert_eq!(result["more"], true);
    assert_eq!(comment_page(&data, 2).unwrap()["more"], false);
}

pub(super) async fn gallery(app: &App, gid: &str, token: &str) -> Result<Value> {
    let raw = checked(app, gid, token).await?;
    let id = raw["id"].as_u64().unwrap_or_default();
    let mut category = String::new();
    let mut language = None;
    let mut groups: Vec<(&str, Vec<Value>)> = ["language", "parody", "character", "group", "artist", "tag"]
        .into_iter()
        .map(|ns| (ns, Vec::new()))
        .collect();
    for tag in raw["tags"].as_array().into_iter().flatten() {
        let (kind, name) = (string(&tag["type"]), string(&tag["name"]));
        if name.is_empty() {
            continue;
        }
        if kind == "category" {
            category = name.to_owned();
            continue;
        }
        if kind == "language" {
            language = language.or(language_code(name));
        }
        if let Some((_, list)) = groups.iter_mut().find(|(ns, _)| *ns == kind) {
            list.push(json!({"name":name,"ns":kind}));
        }
    }
    let tags: Vec<_> = groups
        .into_iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(ns, list)| json!({"namespace":ns,"tags":list}))
        .collect();
    let thumbs: Vec<_> = raw["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|page| {
            let number = page["number"].as_u64()?;
            Some(json!({"page":number,"ptoken":token,"title":format!("第 {number} 页"),
                "sprite":{"url":media(&THUMB_SERVERS, string(&page["thumbnail"]), number),"x":0,"y":0,
                    "w":page["thumbnail_width"],"h":page["thumbnail_height"]}}))
        })
        .collect();
    let mut info = serde_json::Map::new();
    if let Some(label) = language.and_then(|code| COUNTRIES.iter().find(|(c, _, _)| *c == code)) {
        info.insert("语言".into(), json!(label.2));
    }
    if let Some(time) = raw["upload_date"].as_u64() {
        info.insert("上传时间".into(), json!(format!("{} UTC", date(time))));
    }
    info.insert("页数".into(), json!(raw["num_pages"]));
    info.insert("收藏数".into(), json!(raw["num_favorites"]));
    let scanlator = string(&raw["scanlator"]).trim();
    if !scanlator.is_empty() {
        info.insert("翻译组".into(), json!(scanlator));
    }
    let favorited = if !api_key(app).is_empty() {
        get(app, &format!("/galleries/{gid}/favorite"), &[])
            .await
            .ok()
            .and_then(|v| v["favorited"].as_bool())
            .unwrap_or(false)
    } else {
        false
    };
    let title = &raw["title"];
    let english = string(&title["english"]);
    let mut data = json!({"title":if english.is_empty() {&title["pretty"]} else {&title["english"]},
        "titleJpn":title["japanese"],"category":category,"uploader":"",
        "cover":media(&THUMB_SERVERS, string(&raw["cover"]["path"]), id)
            .or_else(|| media(&THUMB_SERVERS, string(&raw["thumbnail"]["path"]), id)),
        "info":info,"pages":raw["num_pages"].as_u64().unwrap_or(thumbs.len() as u64),"rating":null,"ratingCount":0,
        "favorited":favorited,"favoriteName":null,"tags":tags,"thumbs":thumbs,"detailPageCount":1,"detailPage":0,
        "comments":[],"language":language,"site":"nh"});
    tags::translate_nh(app, &mut data);
    Ok(data)
}

pub(super) async fn favorite(
    app: &App,
    gid: &str,
    token: &str,
    body: Option<&Value>,
) -> Result<Value> {
    if !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery id"));
    }
    if api_key(app).is_empty() {
        return Err(error(401, "请先在管理页登录 Nhentai 账号"));
    }
    let path = format!("/galleries/{gid}/favorite");
    let Some(body) = body else {
        let data = get(app, &path, &[]).await?;
        return Ok(json!({"favorited":data["favorited"].as_bool().unwrap_or(false)}));
    };
    let want = body["favorited"]
        .as_bool()
        .ok_or_else(|| error(400, "无效的收藏操作"))?;
    let method = if want { Method::POST } else { Method::DELETE };
    let data = request_json(app, method, &path, &[], None).await?;
    Ok(json!({
        "ok": true,
        "favorited": data["favorited"].as_bool().unwrap_or(want),
        "numFavorites": data["num_favorites"]
    }))
}

pub(super) async fn page(app: &App, gid: &str, token: &str, page: &str) -> Result<Value> {
    if !matches(r"^[1-9]\d{0,6}$", page) {
        return Err(error(400, "Invalid page id"));
    }
    let number: u64 = page.parse().unwrap_or_default();
    let raw = checked(app, gid, token).await?;
    let entry = raw["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["number"].as_u64() == Some(number))
        .ok_or_else(|| error(404, format!("找不到第 {number} 页")))?;
    let src = media(&IMAGE_SERVERS, string(&entry["path"]), number)
        .ok_or_else(|| error(502, "nhentai 图片地址无效"))?;
    Ok(json!({"src":src,"nl":null,"referer":REFERER,"original":src,
        "info":format!("{} × {}", entry["width"], entry["height"])}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eh_terms_become_nhentai_queries() {
        assert_eq!(
            convert_query(r#"female:"big breasts$" -language:english$ ~male:yaoi$ parody:"touhou project$""#),
            r#"tag:"big breasts" -language:english tag:yaoi parody:"touhou project""#
        );
        assert_eq!(
            convert_query(r#"weak:artist:baret$ title:"sample title" uploader:x reclass:misc$ re:zero"#),
            r#"artist:baret "sample title" re:zero"#
        );
        assert_eq!(convert_query("pages:>10 tag:anal"), "pages:>10 tag:anal");
    }

    #[test]
    fn country_filter_maps_to_languages() {
        assert!(country_terms("").unwrap().is_empty());
        assert_eq!(country_terms("cn").unwrap(), ["language:chinese"]);
        assert_eq!(country_terms("cn,jp").unwrap(), ["-language:english"]);
        assert!(country_terms("cn,jp,us").unwrap().is_empty());
        assert!(country_terms("tw").is_err());
    }

    #[test]
    fn media_paths_and_dates_are_validated() {
        assert_eq!(
            media(&IMAGE_SERVERS, "galleries/4369300/2.webp", 1).as_deref(),
            Some("https://i2.nhentai.net/galleries/4369300/2.webp")
        );
        assert!(media(&IMAGE_SERVERS, "../etc/passwd", 0).is_none());
        assert!(media(&IMAGE_SERVERS, "galleries/1/a/../b.jpg", 0).is_none());
        assert_eq!(date(1_796_134_733), "2026-12-01 14:18");
        assert!(valid_gallery("701962", "4369300"));
        assert!(!valid_gallery("0", "4369300"));
        assert!(!valid_gallery("701962", "abcdef0123"));
    }
}
