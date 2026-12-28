//! Hitomi.la support via its CDN static JSON/JS metadata, `.nozomi` binary ID lists,
//! `gg.js` dynamic image routing, and CDN B-Tree keyword search index.
//!
//! Favorites and reading history are stored locally because Hitomi.la has no user accounts.
use super::*;
use futures_util::{StreamExt, stream};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
    time::{Duration, Instant},
};

const LTN_BASE: &str = "https://ltn.gold-usergeneratedcontent.net";
const CDN_DOMAIN: &str = "gold-usergeneratedcontent.net";
pub(super) const REFERER: &str = "https://hitomi.la/";
const PAGE_SIZE: usize = 25;
const GG_TTL: Duration = Duration::from_secs(1800);
const NOZOMI_TTL: Duration = Duration::from_secs(300);
const GALLERY_TTL: Duration = Duration::from_secs(600);
const VERSION_TTL: Duration = Duration::from_secs(600);
const MAX_GALLERY_CACHE: usize = 256;
const MAX_NOZOMI_CACHE: usize = 64;
const BTREE_NODE_SIZE: usize = 464;
const BTREE_B: usize = 16;

const PATH_ENCODE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

pub(super) const TYPES: [&str; 6] = [
    "doujinshi",
    "manga",
    "artistcg",
    "gamecg",
    "imageset",
    "anime",
];

const LANGUAGES: [(&str, &str, &str); 5] = [
    ("chinese", "cn", "中文"),
    ("japanese", "jp", "日语"),
    ("english", "us", "英语"),
    ("korean", "kr", "韩语"),
    ("all", "all", "全部"),
];

pub(super) fn valid_gallery(gid: &str, token: &str) -> bool {
    matches(r"^[1-9]\d{0,9}$", gid) && (token.is_empty() || token == gid)
}

pub(super) fn allowed_image_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == CDN_DOMAIN || host.ends_with(&format!(".{CDN_DOMAIN}"))
}

// ---------- gg.js image router ----------

#[derive(Clone, Debug)]
struct GgState {
    fetched: Instant,
    b: String,
    default_o: u32,
    matched_o: u32,
    cases: HashSet<u32>,
}

impl GgState {
    fn m(&self, g: u32) -> u32 {
        if self.cases.contains(&g) {
            self.matched_o
        } else {
            self.default_o
        }
    }

    fn s_num(hash: &str) -> Option<u32> {
        let bytes = hash.as_bytes();
        if bytes.len() < 3 {
            return None;
        }
        let n = bytes.len();
        let rearranged = [bytes[n - 1], bytes[n - 3], bytes[n - 2]];
        let hex = std::str::from_utf8(&rearranged).ok()?;
        u32::from_str_radix(hex, 16).ok()
    }

    fn image_url(&self, hash: &str, has_webp: bool, has_avif: bool) -> Option<String> {
        let g = Self::s_num(hash)?;
        let bucket = self.m(g) + 1;
        if has_webp || !has_avif {
            Some(format!("https://w{bucket}.{CDN_DOMAIN}/{}{g}/{hash}.webp", self.b))
        } else {
            Some(format!("https://a{bucket}.{CDN_DOMAIN}/{}{g}/{hash}.avif", self.b))
        }
    }

    fn thumb_url(&self, hash: &str, small: bool) -> Option<String> {
        let g = Self::s_num(hash)?;
        let n = hash.len();
        if n < 3 {
            return None;
        }
        let dir = if small { "webpsmalltn" } else { "webpbigtn" };
        let sub_char = (b'a' + (self.m(g) as u8).min(25)) as char;
        let last = &hash[n - 1..];
        let prev2 = &hash[n - 3..n - 1];
        Some(format!("https://{sub_char}tn.{CDN_DOMAIN}/{dir}/{last}/{prev2}/{hash}.webp"))
    }
}

fn parse_gg(script: &str) -> Result<GgState> {
    let b = cached_regex(r#"b\s*:\s*['"]([^'"]+)['"]"#)
        .captures(script)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
        .ok_or_else(|| error(502, "无法解析 Hitomi 图片路由 (gg.js b)"))?;
    let default_o = cached_regex(r"var\s+o\s*=\s*(\d+)")
        .captures(script)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u32>().ok())
        .unwrap_or(0);
    let matched_o = cached_regex(r"case\s+\d+\s*:[\s\S]*?\bo\s*=\s*(\d+)")
        .captures(script)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u32>().ok())
        .unwrap_or_else(|| if default_o == 0 { 1 } else { 0 });
    let case_re = cached_regex(r"case\s+(\d+)\s*:");
    let mut cases = HashSet::new();
    for cap in case_re.captures_iter(script) {
        if let Some(v) = cap.get(1).and_then(|m| m.as_str().parse::<u32>().ok()) {
            cases.insert(v);
        }
    }
    Ok(GgState {
        fetched: Instant::now(),
        b,
        default_o,
        matched_o,
        cases,
    })
}

async fn gg(app: &App, force_refresh: bool) -> Result<GgState> {
    static CACHE: OnceLock<tokio::sync::Mutex<Option<GgState>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    let mut guard = lock.lock().await;
    if !force_refresh
        && let Some(state) = guard.as_ref()
        && state.fetched.elapsed() < GG_TTL
    {
        return Ok(state.clone());
    }
    let reply = app
        .client()?
        .get(format!("{LTN_BASE}/gg.js"))
        .header(header::REFERER, REFERER)
        .send()
        .await?;
    if !reply.status().is_success() {
        return Err(error(
            reply.status().as_u16(),
            format!("获取 Hitomi gg.js 失败：HTTP {}", reply.status()),
        ));
    }
    let text = reply.text().await?;
    let parsed = parse_gg(&text)?;
    *guard = Some(parsed.clone());
    Ok(parsed)
}

// ---------- CDN fetch helpers ----------

async fn fetch_bytes(app: &App, url: &str, range: Option<(u64, u64)>) -> Result<(StatusCode, Option<u64>, Vec<u8>)> {
    let mut req = app
        .client()?
        .get(url)
        .header(header::REFERER, REFERER);
    if let Some((start, end)) = range {
        req = req.header(header::RANGE, format!("bytes={start}-{end}"));
    }
    let reply = req.send().await?;
    let status = reply.status();
    let total = reply
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit('/').next())
        .and_then(|n| n.parse::<u64>().ok());
    let bytes = reply.bytes().await?.to_vec();
    Ok((status, total, bytes))
}

fn decode_u32_be(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn encode_segment(raw: &str) -> String {
    utf8_percent_encode(raw.trim().to_ascii_lowercase().as_str(), PATH_ENCODE).to_string()
}

async fn fetch_nozomi_range(app: &App, path: &str, page: usize) -> Result<(Vec<u32>, usize)> {
    let start = ((page.saturating_sub(1)) * PAGE_SIZE * 4) as u64;
    let end = start + (PAGE_SIZE * 4) as u64 - 1;
    let url = format!("{LTN_BASE}/{path}");
    let (status, total_bytes, bytes) = fetch_bytes(app, &url, Some((start, end))).await?;
    if status == StatusCode::NOT_FOUND || status == StatusCode::RANGE_NOT_SATISFIABLE {
        return Ok((Vec::new(), 0));
    }
    if !status.is_success() {
        return Err(error(
            status.as_u16(),
            format!("Hitomi 索引请求失败：HTTP {status}"),
        ));
    }
    let ids = decode_u32_be(&bytes);
    let total = total_bytes
        .map(|b| (b / 4) as usize)
        .unwrap_or_else(|| (page.saturating_sub(1)) * PAGE_SIZE + ids.len());
    Ok((ids, total))
}

async fn fetch_nozomi_all(app: &App, path: &str) -> Result<Vec<u32>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Arc<Vec<u32>>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((ts, ids)) = cache.lock().unwrap().get(path)
        && ts.elapsed() < NOZOMI_TTL
    {
        return Ok((**ids).clone());
    }
    let url = format!("{LTN_BASE}/{path}");
    let (status, _, bytes) = fetch_bytes(app, &url, None).await?;
    if status == StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    if !status.is_success() {
        return Err(error(
            status.as_u16(),
            format!("Hitomi 标签索引请求失败：HTTP {status}"),
        ));
    }
    let ids = decode_u32_be(&bytes);
    let mut guard = cache.lock().unwrap();
    if guard.len() >= MAX_NOZOMI_CACHE {
        guard.retain(|_, (ts, _)| ts.elapsed() < NOZOMI_TTL);
        if guard.len() >= MAX_NOZOMI_CACHE {
            guard.clear();
        }
    }
    guard.insert(path.to_owned(), (Instant::now(), Arc::new(ids.clone())));
    Ok(ids)
}

// ---------- CDN B-Tree keyword search index ----------

#[derive(Debug)]
struct BTreeNode {
    keys: Vec<Vec<u8>>,
    datas: Vec<(u64, usize)>,
    subnodes: Vec<u64>,
}

fn decode_btree_node(data: &[u8]) -> Option<BTreeNode> {
    let mut pos = 0usize;
    let read_i32 = |pos: &mut usize| -> Option<i32> {
        let slice = data.get(*pos..*pos + 4)?;
        *pos += 4;
        Some(i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
    };
    let read_u64 = |pos: &mut usize| -> Option<u64> {
        let slice = data.get(*pos..*pos + 8)?;
        *pos += 8;
        Some(u64::from_be_bytes([
            slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
        ]))
    };

    let num_keys = usize::try_from(read_i32(&mut pos)?).ok()?;
    if num_keys > BTREE_B * 4 {
        return None;
    }
    let mut keys = Vec::with_capacity(num_keys);
    for _ in 0..num_keys {
        let key_size = usize::try_from(read_i32(&mut pos)?).ok()?;
        if key_size == 0 || key_size > 32 {
            return None;
        }
        let key = data.get(pos..pos + key_size)?.to_vec();
        pos += key_size;
        keys.push(key);
    }

    let num_datas = usize::try_from(read_i32(&mut pos)?).ok()?;
    if num_datas > BTREE_B * 4 {
        return None;
    }
    let mut datas = Vec::with_capacity(num_datas);
    for _ in 0..num_datas {
        let offset = read_u64(&mut pos)?;
        let length = usize::try_from(read_i32(&mut pos)?).ok()?;
        datas.push((offset, length));
    }

    let mut subnodes = Vec::with_capacity(BTREE_B + 1);
    for _ in 0..=BTREE_B {
        subnodes.push(read_u64(&mut pos)?);
    }

    Some(BTreeNode {
        keys,
        datas,
        subnodes,
    })
}

async fn galleries_index_version(app: &App) -> Result<String> {
    static VER: OnceLock<tokio::sync::Mutex<Option<(Instant, String)>>> = OnceLock::new();
    let lock = VER.get_or_init(|| tokio::sync::Mutex::new(None));
    let mut guard = lock.lock().await;
    if let Some((ts, v)) = guard.as_ref()
        && ts.elapsed() < VERSION_TTL
    {
        return Ok(v.clone());
    }
    let url = format!("{LTN_BASE}/galleriesindex/version");
    let (status, _, bytes) = fetch_bytes(app, &url, None).await?;
    if !status.is_success() {
        return Err(error(
            status.as_u16(),
            format!("获取 Hitomi 搜索索引版本失败：HTTP {status}"),
        ));
    }
    let ver = String::from_utf8_lossy(&bytes).trim().to_owned();
    if ver.is_empty() || !matches(r"^[0-9a-zA-Z._-]+$", &ver) {
        return Err(error(502, "Hitomi 搜索索引版本格式无效"));
    }
    *guard = Some((Instant::now(), ver.clone()));
    Ok(ver)
}

fn hash_term(term: &str) -> [u8; 4] {
    let mut hasher = Sha256::new();
    hasher.update(term.as_bytes());
    let digest = hasher.finalize();
    [digest[0], digest[1], digest[2], digest[3]]
}

async fn search_btree_keyword(app: &App, term: &str) -> Result<Vec<u32>> {
    let normalized = term.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Ok(Vec::new());
    }
    let cache_key = format!("btree:{normalized}");
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Arc<Vec<u32>>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((ts, ids)) = cache.lock().unwrap().get(&cache_key)
        && ts.elapsed() < NOZOMI_TTL
    {
        return Ok((**ids).clone());
    }

    let version = galleries_index_version(app).await?;
    let index_url = format!("{LTN_BASE}/galleriesindex/galleries.{version}.index");
    let data_url = format!("{LTN_BASE}/galleriesindex/galleries.{version}.data");
    let target = hash_term(&normalized);

    let mut addr = 0u64;
    let mut found: Option<(u64, usize)> = None;
    for _ in 0..16 {
        let (status, _, bytes) = fetch_bytes(
            app,
            &index_url,
            Some((addr, addr + BTREE_NODE_SIZE as u64 - 1)),
        )
        .await?;
        if !status.is_success() {
            break;
        }
        let Some(node) = decode_btree_node(&bytes) else {
            break;
        };
        let mut idx = node.keys.len();
        let mut exact = false;
        for (i, key) in node.keys.iter().enumerate() {
            match target.as_slice().cmp(key.as_slice()) {
                std::cmp::Ordering::Equal => {
                    idx = i;
                    exact = true;
                    break;
                }
                std::cmp::Ordering::Less => {
                    idx = i;
                    break;
                }
                std::cmp::Ordering::Greater => {}
            }
        }
        if exact {
            found = node.datas.get(idx).copied();
            break;
        }
        let is_leaf = node.subnodes.iter().all(|&s| s == 0);
        if is_leaf {
            break;
        }
        let next = node.subnodes.get(idx).copied().unwrap_or(0);
        if next == 0 || next == addr {
            break;
        }
        addr = next;
    }

    let ids = if let Some((offset, length)) = found.filter(|(_, l)| *l >= 4 && *l <= 40 * 1024 * 1024) {
        let (status, _, bytes) = fetch_bytes(
            app,
            &data_url,
            Some((offset, offset + length as u64 - 1)),
        )
        .await?;
        if status.is_success() && bytes.len() >= 4 {
            let count = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).max(0) as usize;
            let mut list = decode_u32_be(&bytes[4..]);
            list.truncate(count);
            list.sort_unstable_by(|a, b| b.cmp(a));
            list
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let mut guard = cache.lock().unwrap();
    if guard.len() >= MAX_NOZOMI_CACHE {
        guard.retain(|_, (ts, _)| ts.elapsed() < NOZOMI_TTL);
        if guard.len() >= MAX_NOZOMI_CACHE {
            guard.clear();
        }
    }
    guard.insert(cache_key, (Instant::now(), Arc::new(ids.clone())));
    Ok(ids)
}

// ---------- Gallery metadata & card ----------

async fn raw_gallery(app: &App, gid: &str) -> Result<Value> {
    if !matches(r"^[1-9]\d{0,9}$", gid) {
        return Err(error(400, "Invalid gallery id"));
    }
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((ts, val)) = cache.lock().unwrap().get(gid)
        && ts.elapsed() < GALLERY_TTL
    {
        return Ok(val.clone());
    }
    let url = format!("{LTN_BASE}/galleries/{gid}.js");
    let (status, _, bytes) = fetch_bytes(app, &url, None).await?;
    if status == StatusCode::NOT_FOUND {
        return Err(error(404, "Hitomi.la 上找不到该画廊"));
    }
    if !status.is_success() {
        return Err(error(
            status.as_u16(),
            format!("获取 Hitomi 画廊详情失败：HTTP {status}"),
        ));
    }
    let text = String::from_utf8_lossy(&bytes);
    let body = text
        .trim()
        .strip_prefix("var galleryinfo =")
        .or_else(|| text.trim().strip_prefix("var galleryinfo="))
        .unwrap_or(text.trim())
        .trim()
        .trim_end_matches(';');
    let parsed: Value = serde_json::from_str(body)
        .map_err(|e| error(502, format!("无法解析 Hitomi 画廊数据：{e}")))?;

    let mut guard = cache.lock().unwrap();
    if guard.len() >= MAX_GALLERY_CACHE {
        guard.retain(|_, (ts, _)| ts.elapsed() < GALLERY_TTL);
        if guard.len() >= MAX_GALLERY_CACHE {
            guard.clear();
        }
    }
    guard.insert(gid.to_owned(), (Instant::now(), parsed.clone()));
    Ok(parsed)
}

fn display_category(raw_type: &str) -> &'static str {
    match raw_type.to_ascii_lowercase().as_str() {
        "doujinshi" => "Doujinshi",
        "manga" => "Manga",
        "artistcg" => "Artist CG",
        "gamecg" => "Game CG",
        "imageset" => "Image Set",
        "anime" => "Anime",
        _ => "Misc",
    }
}

fn lang_badge(raw: &str) -> Option<&'static str> {
    let lower = raw.to_ascii_lowercase();
    LANGUAGES
        .iter()
        .find(|(name, _, _)| *name == lower)
        .map(|(_, code, _)| *code)
        .filter(|code| *code != "all")
}

fn lang_label(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    LANGUAGES
        .iter()
        .find(|(name, _, _)| *name == lower)
        .map(|(_, _, label)| (*label).to_owned())
        .unwrap_or_else(|| raw.to_owned())
}

fn gallery_id_str(raw: &Value) -> String {
    raw["id"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| raw["id"].as_u64().map(|n| n.to_string()))
        .unwrap_or_default()
}

fn first_cover_thumb(raw: &Value, router: &GgState) -> Option<String> {
    let file = raw["files"].as_array()?.first()?;
    let hash = string(&file["hash"]);
    if hash.len() < 3 {
        return None;
    }
    router.thumb_url(hash, false)
}

fn build_card(raw: &Value, router: &GgState) -> Option<Value> {
    let gid = gallery_id_str(raw);
    if gid.is_empty() {
        return None;
    }
    let title = string(&raw["title"]);
    let jpn = string(&raw["japanese_title"]);
    let pages = raw["files"].as_array().map(Vec::len).unwrap_or(0);
    let lang = string(&raw["language"]);
    let category = display_category(string(&raw["type"]));
    let uploader = raw["artists"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|a| a["artist"].as_str())
        .unwrap_or("");
    Some(json!({
        "gid": gid,
        "token": gid,
        "title": if title.is_empty() { jpn } else { title },
        "titleJpn": jpn,
        "thumb": first_cover_thumb(raw, router),
        "pages": pages,
        "category": category,
        "language": lang_badge(lang),
        "rating": null,
        "uploader": uploader,
        "posted": string(&raw["date"]),
    }))
}

async fn fetch_cards(app: &App, ids: &[u32], router: &GgState) -> Vec<Value> {
    let mut results: Vec<(usize, Option<Value>)> = stream::iter(ids.iter().copied().enumerate())
        .map(|(idx, id)| {
            let app = app.clone();
            let router = router.clone();
            async move {
                let raw = raw_gallery(&app, &id.to_string()).await.ok();
                let card = raw.and_then(|v| build_card(&v, &router));
                (idx, card)
            }
        })
        .buffer_unordered(8)
        .collect()
        .await;
    results.sort_by_key(|(idx, _)| *idx);
    results.into_iter().filter_map(|(_, card)| card).collect()
}

// ---------- Query parsing & multi-tag intersection ----------

#[derive(Debug, PartialEq, Eq)]
enum SearchTerm {
    Nozomi(String),
    UntypedTag(String),
    Keyword(String),
}

#[derive(Debug)]
struct ParsedQuery {
    positive: Vec<SearchTerm>,
    negative: Vec<SearchTerm>,
}

fn nozomi_path_for(ns: &str, value: &str) -> Option<String> {
    let val = value.trim().to_ascii_lowercase();
    if val.is_empty() {
        return None;
    }
    let enc = encode_segment(&val);
    match ns {
        "female" => Some(format!("tag/female:{enc}-all.nozomi")),
        "male" => Some(format!("tag/male:{enc}-all.nozomi")),
        "tag" | "tags" | "other" | "mixed" | "cosplayer" | "location" => {
            Some(format!("tag/{enc}-all.nozomi"))
        }
        "artist" => Some(format!("artist/{enc}-all.nozomi")),
        "group" => Some(format!("group/{enc}-all.nozomi")),
        "parody" | "series" => Some(format!("series/{enc}-all.nozomi")),
        "character" => Some(format!("character/{enc}-all.nozomi")),
        "type" | "category" => {
            let t = normalize_type(&val)?;
            Some(format!("type/{t}-all.nozomi"))
        }
        "language" => Some(format!("index-{enc}.nozomi")),
        _ => None,
    }
}

fn normalize_type(raw: &str) -> Option<&'static str> {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    match cleaned.as_str() {
        "doujinshi" => Some("doujinshi"),
        "manga" => Some("manga"),
        "artistcg" => Some("artistcg"),
        "gamecg" => Some("gamecg"),
        "imageset" => Some("imageset"),
        "anime" => Some("anime"),
        _ => None,
    }
}

fn parse_query(resolved: &str) -> ParsedQuery {
    let mut positive = Vec::new();
    let mut negative = Vec::new();

    for found in token_regex().find_iter(resolved) {
        let raw_term = found.as_str();
        let rest = raw_term.trim_start_matches('~');
        let (negate, rest) = rest
            .strip_prefix('-')
            .map_or((false, rest), |r| (true, r.trim_start_matches('~')));
        let bare = rest.strip_prefix("weak:").unwrap_or(rest);
        let split = match bare.split_once(':') {
            Some((ns, val)) if !ns.is_empty() && !ns.contains('"') => {
                Some((ns.to_ascii_lowercase(), val))
            }
            _ => None,
        };

        let term = match split {
            Some((ns, val)) => {
                let clean = val.replace('"', "").trim().trim_end_matches('$').trim().to_owned();
                if clean.is_empty() {
                    continue;
                }
                let mapped_ns = match ns.as_str() {
                    "type" | "category" | "series" | "tag" | "tags" => Some(ns.as_str()),
                    "title" => None,
                    "uploader" | "comment" | "favnote" | "gid" | "reclass" => continue,
                    other => tags::namespace(other),
                };
                match mapped_ns {
                    Some("tag" | "tags" | "other" | "mixed" | "cosplayer" | "location") => {
                        SearchTerm::UntypedTag(clean.to_ascii_lowercase())
                    }
                    Some(canonical) => match nozomi_path_for(canonical, &clean) {
                        Some(path) => SearchTerm::Nozomi(path),
                        None => continue,
                    },
                    None => {
                        let kw = bare.replace('"', "").trim().to_owned();
                        if kw.is_empty() {
                            continue;
                        }
                        SearchTerm::Keyword(kw)
                    }
                }
            }
            None => {
                let clean = bare.replace('"', "").trim().trim_end_matches('$').trim().to_owned();
                if clean.is_empty() {
                    continue;
                }
                SearchTerm::Keyword(clean)
            }
        };

        if negate {
            negative.push(term);
        } else {
            positive.push(term);
        }
    }

    ParsedQuery { positive, negative }
}

async fn resolve_term_ids(app: &App, term: &SearchTerm) -> Result<Vec<u32>> {
    match term {
        SearchTerm::Nozomi(path) => fetch_nozomi_all(app, path).await,
        SearchTerm::UntypedTag(name) => {
            let enc = encode_segment(name);
            let plain = fetch_nozomi_all(app, &format!("tag/{enc}-all.nozomi")).await?;
            if !plain.is_empty() {
                return Ok(plain);
            }
            // Many Hitomi tags live under female: or male: (e.g. converted from nHentai tag:).
            let female_path = format!("tag/female:{enc}-all.nozomi");
            let male_path = format!("tag/male:{enc}-all.nozomi");
            let (f, m) = tokio::try_join!(
                fetch_nozomi_all(app, &female_path),
                fetch_nozomi_all(app, &male_path),
            )?;
            Ok(union_desc(&[f, m]))
        }
        SearchTerm::Keyword(kw) => {
            // Split multi-word phrases into individual B-Tree word lookups and intersect them.
            let words: Vec<&str> = kw.split_whitespace().filter(|w| !w.is_empty()).collect();
            if words.is_empty() {
                return Ok(Vec::new());
            }
            let mut acc: Option<Vec<u32>> = None;
            for word in words {
                let ids = search_btree_keyword(app, word).await?;
                acc = Some(match acc {
                    None => ids,
                    Some(prev) => intersect_preserving_order(&prev, &ids),
                });
                if acc.as_ref().is_some_and(Vec::is_empty) {
                    break;
                }
            }
            Ok(acc.unwrap_or_default())
        }
    }
}

fn intersect_preserving_order(base: &[u32], other: &[u32]) -> Vec<u32> {
    if base.is_empty() || other.is_empty() {
        return Vec::new();
    }
    let set: HashSet<u32> = other.iter().copied().collect();
    base.iter().copied().filter(|id| set.contains(id)).collect()
}

fn subtract_ids(base: &[u32], excluded: &[u32]) -> Vec<u32> {
    if base.is_empty() || excluded.is_empty() {
        return base.to_vec();
    }
    let set: HashSet<u32> = excluded.iter().copied().collect();
    base.iter().copied().filter(|id| !set.contains(id)).collect()
}

fn union_desc(lists: &[Vec<u32>]) -> Vec<u32> {
    let mut set = HashSet::new();
    for list in lists {
        set.extend(list.iter().copied());
    }
    let mut merged: Vec<u32> = set.into_iter().collect();
    merged.sort_unstable_by(|a, b| b.cmp(a));
    merged
}

// ---------- Local admin favorites cache (hitomi_favorites.json) ----------

pub(super) fn load_favorites(dir: &Path) -> Result<Value> {
    let path = dir.join("hitomi_favorites.json");
    let data = read(&path, json!([]))?;
    if data.is_array() {
        Ok(data)
    } else {
        Ok(json!([]))
    }
}

fn admin_is_favorite(app: &App, gid: &str) -> bool {
    app.hitomi_favorites
        .lock()
        .unwrap()
        .as_array()
        .into_iter()
        .flatten()
        .any(|item| string(&item["gid"]) == gid)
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
    let Some(body) = body else {
        return Ok(json!({"favorited": admin_is_favorite(app, gid)}));
    };
    let want = body["favorited"]
        .as_bool()
        .ok_or_else(|| error(400, "无效的收藏操作"))?;
    if want == admin_is_favorite(app, gid) {
        return Ok(json!({"ok": true, "favorited": want}));
    }
    let card_item = if want {
        let raw = raw_gallery(app, gid).await?;
        let router = gg(app, false).await?;
        let mut card = build_card(&raw, &router)
            .ok_or_else(|| error(502, "无法构建 Hitomi 画廊收藏记录"))?;
        card["savedAt"] = json!(now());
        Some(card)
    } else {
        None
    };

    let mut favs = app.hitomi_favorites.lock().unwrap();
    let mut next = favs.clone();
    let items = next
        .as_array_mut()
        .ok_or_else(|| error(500, "无法读取本地收藏夹"))?;
    items.retain(|item| string(&item["gid"]) != gid);
    if let Some(item) = card_item {
        items.insert(0, item);
    }
    save(&app.dir.join("hitomi_favorites.json"), &next)?;
    *favs = next;
    Ok(json!({"ok": true, "favorited": want}))
}

fn list_admin_favorites(app: &App, query: &Query, page: usize) -> Value {
    let search = q(query, "search").trim().to_ascii_lowercase();
    let all = app.hitomi_favorites.lock().unwrap().clone();
    let mut items: Vec<Value> = all
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            if search.is_empty() {
                return true;
            }
            let title = string(&item["title"]).to_ascii_lowercase();
            let jpn = string(&item["titleJpn"]).to_ascii_lowercase();
            let cat = string(&item["category"]).to_ascii_lowercase();
            let gid = string(&item["gid"]).to_ascii_lowercase();
            title.contains(&search) || jpn.contains(&search) || cat.contains(&search) || gid.contains(&search)
        })
        .cloned()
        .collect();
    let total = items.len();
    let start = (page.saturating_sub(1)) * PAGE_SIZE;
    let slice: Vec<Value> = if start < total {
        items.drain(start..(start + PAGE_SIZE).min(total)).collect()
    } else {
        Vec::new()
    };
    let has_next = start + PAGE_SIZE < total;
    json!({
        "galleries": slice,
        "next": has_next.then(|| (page + 1).to_string()),
        "prev": (page > 1).then(|| (page - 1).to_string()),
        "favCats": [],
        "notice": if slice.is_empty() { Some("暂无收藏的画廊") } else { None },
    })
}

// ---------- Public endpoints ----------

pub(super) async fn preview(app: &App, gid: &str) -> Result<Value> {
    if !matches(r"^[1-9]\d{0,9}$", gid) {
        return Err(error(400, "Invalid gallery id"));
    }
    let raw = raw_gallery(app, gid).await?;
    let router = gg(app, false).await?;
    build_card(&raw, &router).ok_or_else(|| error(502, "Invalid Hitomi gallery"))
}

pub(super) async fn list(app: &App, query: Query) -> Result<Value> {
    let kind = q(&query, "type");
    if kind == "watched" {
        return Err(error(400, "Hitomi.la 不支持订阅"));
    }
    let page = ["next", "prev"]
        .iter()
        .find_map(|key| q(&query, key).parse::<usize>().ok())
        .filter(|n| (1..=100_000).contains(n))
        .unwrap_or(1);

    if kind == "favorites" {
        return Ok(list_admin_favorites(app, &query, page));
    }

    let raw_lang = q(&query, "lang").to_ascii_lowercase();
    let lang = match raw_lang.as_str() {
        "" | "all" => "all",
        "chinese" | "cn" => "chinese",
        "japanese" | "jp" => "japanese",
        "english" | "us" => "english",
        "korean" | "kr" => "korean",
        other if matches(r"^[a-z]{2,24}$", other) => other,
        _ => return Err(error(400, "语言筛选无效")),
    };

    let period = match q(&query, "sort") {
        "popular-today" => Some("today"),
        "popular-week" => Some("week"),
        "popular-month" => Some("month"),
        "popular-year" => Some("year"),
        "" | "date" => None,
        _ => return Err(error(400, "排序参数无效")),
    };
    let effective_period = if kind == "popular" {
        Some(period.unwrap_or("week"))
    } else {
        period
    };

    let selected_types: Vec<&'static str> = {
        let raw_types = q(&query, "types");
        if raw_types.is_empty() {
            Vec::new()
        } else {
            let mut out = Vec::new();
            for part in raw_types.split(',') {
                let t = normalize_type(part).ok_or_else(|| error(400, "分类筛选无效"))?;
                if !out.contains(&t) {
                    out.push(t);
                }
            }
            if out.len() == TYPES.len() {
                Vec::new()
            } else {
                out
            }
        }
    };

    let min_pages: Option<usize> = {
        let v = q(&query, "minPages");
        if v.is_empty() { None } else { v.parse::<usize>().ok() }
    };
    let max_pages: Option<usize> = {
        let v = q(&query, "maxPages");
        if v.is_empty() { None } else { v.parse::<usize>().ok() }
    };
    if let (Some(min), Some(max)) = (min_pages, max_pages)
        && min > max
    {
        return Err(error(400, "最少页数应小于或等于最多页数"));
    }

    let raw_search = q(&query, "search");
    let raw_tag = q(&query, "tag");
    let combined_raw = if !raw_search.is_empty() && !raw_tag.is_empty() {
        format!("{raw_tag} {raw_search}")
    } else if !raw_search.is_empty() {
        raw_search.to_owned()
    } else {
        raw_tag.to_owned()
    };

    let resolved = if combined_raw.trim().is_empty() {
        String::new()
    } else {
        tags::resolve(app, &combined_raw).await
    };
    let parsed = parse_query(&resolved);
    let router = gg(app, false).await?;

    let simple_nozomi = parsed.positive.is_empty()
        && parsed.negative.is_empty()
        && selected_types.is_empty()
        && min_pages.is_none()
        && max_pages.is_none();

    if simple_nozomi {
        let path = match effective_period {
            Some(p) => format!("popular/{p}-{lang}.nozomi"),
            None => format!("index-{lang}.nozomi"),
        };
        let (ids, total) = fetch_nozomi_range(app, &path, page).await?;
        let galleries = fetch_cards(app, &ids, &router).await;
        let has_next = page * PAGE_SIZE < total;
        return Ok(json!({
            "galleries": galleries,
            "next": has_next.then(|| (page + 1).to_string()),
            "prev": (page > 1).then(|| (page - 1).to_string()),
            "favCats": [],
            "notice": if galleries.is_empty() { Some("没有找到匹配的画廊") } else { None },
        }));
    }

    // Build base ID list & intersect all positive constraints + type union + language + popularity order.
    let mut base: Option<Vec<u32>> = None;

    if let Some(p) = effective_period {
        base = Some(fetch_nozomi_all(app, &format!("popular/{p}-{lang}.nozomi")).await?);
    } else if lang != "all" {
        base = Some(fetch_nozomi_all(app, &format!("index-{lang}.nozomi")).await?);
    }

    if !selected_types.is_empty() {
        let mut type_lists = Vec::with_capacity(selected_types.len());
        for t in &selected_types {
            let path = if lang != "all" && effective_period.is_none() && base.is_none() {
                format!("type/{t}-{lang}.nozomi")
            } else {
                format!("type/{t}-all.nozomi")
            };
            type_lists.push(fetch_nozomi_all(app, &path).await?);
        }
        let type_union = union_desc(&type_lists);
        base = Some(match base {
            None => type_union,
            Some(prev) => intersect_preserving_order(&prev, &type_union),
        });
    }

    for term in &parsed.positive {
        let ids = resolve_term_ids(app, term).await?;
        base = Some(match base {
            None => ids,
            Some(prev) => intersect_preserving_order(&prev, &ids),
        });
        if base.as_ref().is_some_and(Vec::is_empty) {
            break;
        }
    }

    // If only negative terms / page filters were supplied, start from index-{lang}.nozomi
    let mut matched = match base {
        Some(ids) => ids,
        None => fetch_nozomi_all(app, &format!("index-{lang}.nozomi")).await?,
    };

    for term in &parsed.negative {
        if matched.is_empty() {
            break;
        }
        let excluded = resolve_term_ids(app, term).await?;
        matched = subtract_ids(&matched, &excluded);
    }

    let total = matched.len();
    let start = (page.saturating_sub(1)) * PAGE_SIZE;
    let (galleries, has_next) = if min_pages.is_none() && max_pages.is_none() {
        let slice = if start < total {
            &matched[start..(start + PAGE_SIZE).min(total)]
        } else {
            &[]
        };
        let cards = fetch_cards(app, slice, &router).await;
        (cards, start + PAGE_SIZE < total)
    } else {
        // Scan up to 100 candidates from the page offset when page count filter is active.
        let end = (start + PAGE_SIZE * 4).min(total);
        let slice = if start < end { &matched[start..end] } else { &[] };
        let cards: Vec<Value> = fetch_cards(app, slice, &router)
            .await
            .into_iter()
            .filter(|c| {
                let p = c["pages"].as_u64().unwrap_or(0) as usize;
                min_pages.is_none_or(|min| p >= min) && max_pages.is_none_or(|max| p <= max)
            })
            .take(PAGE_SIZE)
            .collect();
        (cards, end < total)
    };

    Ok(json!({
        "galleries": galleries,
        "next": has_next.then(|| (page + 1).to_string()),
        "prev": (page > 1).then(|| (page - 1).to_string()),
        "favCats": [],
        "notice": if galleries.is_empty() { Some("没有找到匹配的画廊") } else { None },
    }))
}

pub(super) async fn gallery(app: &App, gid: &str, token: &str) -> Result<Value> {
    if !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery id"));
    }
    let raw = raw_gallery(app, gid).await?;
    let router = gg(app, false).await?;

    let mut groups: Vec<(&str, Vec<Value>)> = [
        "language",
        "parody",
        "character",
        "group",
        "artist",
        "female",
        "male",
        "tag",
    ]
    .into_iter()
    .map(|ns| (ns, Vec::new()))
    .collect();

    let mut push_tag = |ns: &str, name: &str| {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == ns) {
            list.push(json!({"name": name, "ns": ns}));
        }
    };

    let lang = string(&raw["language"]);
    if !lang.is_empty() {
        push_tag("language", lang);
    }
    for row in raw["parodys"].as_array().into_iter().flatten() {
        push_tag("parody", string(&row["parody"]));
    }
    for row in raw["characters"].as_array().into_iter().flatten() {
        push_tag("character", string(&row["character"]));
    }
    for row in raw["groups"].as_array().into_iter().flatten() {
        push_tag("group", string(&row["group"]));
    }
    for row in raw["artists"].as_array().into_iter().flatten() {
        push_tag("artist", string(&row["artist"]));
    }
    for row in raw["tags"].as_array().into_iter().flatten() {
        let name = string(&row["tag"]);
        let is_female = row["female"].as_u64() == Some(1) || row["female"].as_str() == Some("1");
        let is_male = row["male"].as_u64() == Some(1) || row["male"].as_str() == Some("1");
        let ns = if is_female {
            "female"
        } else if is_male {
            "male"
        } else {
            "tag"
        };
        push_tag(ns, name);
    }

    let tag_groups: Vec<Value> = groups
        .into_iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(ns, list)| json!({"namespace": ns, "tags": list}))
        .collect();

    let files = raw["files"].as_array().cloned().unwrap_or_default();
    let thumbs: Vec<Value> = files
        .iter()
        .enumerate()
        .filter_map(|(idx, f)| {
            let hash = string(&f["hash"]);
            let url = router.thumb_url(hash, true)?;
            let number = (idx + 1) as u64;
            Some(json!({
                "page": number,
                "ptoken": gid,
                "title": format!("第 {number} 页"),
                "sprite": {
                    "url": url,
                    "x": 0,
                    "y": 0,
                    "w": f["width"],
                    "h": f["height"],
                }
            }))
        })
        .collect();

    let category = display_category(string(&raw["type"]));
    let mut info = serde_json::Map::new();
    info.insert("分类".into(), json!(category));
    if !lang.is_empty() {
        info.insert("语言".into(), json!(lang_label(lang)));
    }
    let posted = string(&raw["date"]).trim();
    if !posted.is_empty() {
        info.insert("上传时间".into(), json!(posted));
    }
    info.insert("页数".into(), json!(files.len()));

    let title = string(&raw["title"]);
    let jpn = string(&raw["japanese_title"]);
    let uploader = raw["artists"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|a| a["artist"].as_str())
        .unwrap_or("");

    let mut data = json!({
        "title": if title.is_empty() { jpn } else { title },
        "titleJpn": jpn,
        "category": category,
        "uploader": uploader,
        "cover": first_cover_thumb(&raw, &router),
        "info": info,
        "pages": files.len(),
        "rating": null,
        "ratingCount": 0,
        "favorited": admin_is_favorite(app, gid),
        "favoriteName": null,
        "tags": tag_groups,
        "thumbs": thumbs,
        "detailPageCount": 1,
        "detailPage": 0,
        "comments": [],
        "language": lang_badge(lang),
        "site": "ht",
    });
    tags::translate_hitomi(app, &mut data);
    Ok(data)
}

pub(super) async fn page(app: &App, gid: &str, token: &str, page: &str) -> Result<Value> {
    if !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery id"));
    }
    if !matches(r"^[1-9]\d{0,6}$", page) {
        return Err(error(400, "Invalid page id"));
    }
    let number: usize = page.parse().unwrap_or(0);
    let raw = raw_gallery(app, gid).await?;
    let files = raw["files"]
        .as_array()
        .ok_or_else(|| error(502, "Hitomi 画廊缺少图片列表"))?;
    let file = files
        .get(number.saturating_sub(1))
        .ok_or_else(|| error(404, "页码超出范围"))?;
    let hash = string(&file["hash"]);
    let has_webp = file["haswebp"].as_u64() == Some(1);
    let has_avif = file["hasavif"].as_u64() == Some(1);
    let router = gg(app, false).await?;
    let src = router
        .image_url(hash, has_webp, has_avif)
        .ok_or_else(|| error(502, "无法生成 Hitomi 图片地址"))?;
    Ok(json!({
        "src": src,
        "nl": null,
        "referer": REFERER,
        "original": src,
        "info": format!("{} × {}", file["width"], file["height"]),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gg_script_and_builds_urls() {
        let script = r#"
            'use strict';
            var gg = {
                m: function(g) {
                    var o = 0;
                    switch (g) {
                    case 2663:
                    case 1094:
                    o = 1;
                    break;
                    }
                    return o;
                },
                b: '1767080844/'
            };
        "#;
        let state = parse_gg(script).unwrap();
        assert_eq!(state.b, "1767080844/");
        assert_eq!(state.m(1094), 1);
        assert_eq!(state.m(123), 0);
        // last 3 chars: "46a" -> rearranged "a46" -> 0xa46 = 2630 (not in cases -> o=0 -> w1)
        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abc46a";
        assert_eq!(GgState::s_num(hash), Some(0xa46));
        assert_eq!(
            state.image_url(hash, true, true).unwrap(),
            format!("https://w1.gold-usergeneratedcontent.net/1767080844/2630/{hash}.webp")
        );
        assert_eq!(
            state.thumb_url(hash, false).unwrap(),
            format!("https://atn.gold-usergeneratedcontent.net/webpbigtn/a/46/{hash}.webp")
        );
    }

    #[test]
    fn parses_multi_tag_and_exclusion_queries() {
        let parsed = parse_query(r#"female:"big breasts"$ -male:yaoi$ type:doujinshi artist:test_author re:zero"#);
        assert_eq!(parsed.positive.len(), 4);
        assert_eq!(parsed.negative.len(), 1);
        assert_eq!(
            parsed.positive[0],
            SearchTerm::Nozomi("tag/female:big%20breasts-all.nozomi".into())
        );
        assert_eq!(
            parsed.positive[1],
            SearchTerm::Nozomi("type/doujinshi-all.nozomi".into())
        );
        assert_eq!(
            parsed.positive[2],
            SearchTerm::Nozomi("artist/test_author-all.nozomi".into())
        );
        assert_eq!(parsed.positive[3], SearchTerm::Keyword("re:zero".into()));
        assert_eq!(
            parsed.negative[0],
            SearchTerm::Nozomi("tag/male:yaoi-all.nozomi".into())
        );
    }

    #[test]
    fn intersects_and_subtracts_id_sets_preserving_order() {
        let a = vec![100, 90, 80, 70, 60];
        let b = vec![80, 100, 60, 50];
        let c = vec![80];
        let inter = intersect_preserving_order(&a, &b);
        assert_eq!(inter, vec![100, 80, 60]);
        assert_eq!(subtract_ids(&inter, &c), vec![100, 60]);
    }
}
