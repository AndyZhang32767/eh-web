use super::*;
use std::sync::atomic::Ordering;
use unicode_normalization::UnicodeNormalization;

pub(super) const LIMIT: usize = 12 * 1024 * 1024;
pub struct Dictionary {
    entries: Vec<Entry>,
    index: HashMap<String, usize>,
    labels: HashMap<String, String>,
    revision: Option<String>,
}
impl Dictionary {
    pub(crate) fn translate_eh_tag(&self, ns: &str, name: &str) -> Option<&str> {
        let key = format!(
            "{}:{}",
            ns.trim().to_ascii_lowercase(),
            name.trim().to_ascii_lowercase()
        );
        self.index
            .get(&key)
            .or_else(|| {
                self.index
                    .get(&format!("other:{}", name.trim().to_ascii_lowercase()))
            })
            .map(|&i| self.entries[i].translation.as_str())
            .filter(|s| !s.trim().is_empty())
    }
}
struct Entry {
    namespace: &'static str,
    name: String,
    key: String,
    translation: String,
    names: Vec<String>,
}
pub(super) fn namespace(name: &str) -> Option<&'static str> {
    Some(match name {
        "language" | "l" | "lang" | "语言" | "語言" => "language",
        "artist" | "a" | "作者" => "artist",
        "parody" | "p" | "series" | "原作" => "parody",
        "character" | "c" | "char" | "角色" => "character",
        "group" | "g" | "circle" | "社团" | "社團" => "group",
        "cosplayer" | "cos" => "cosplayer",
        "location" | "loc" | "地点" | "地點" => "location",
        "female" | "f" | "女性" => "female",
        "male" | "m" | "男性" => "male",
        "mixed" | "x" => "mixed",
        "other" | "o" | "misc" => "other",
        "reclass" | "r" => "reclass",
        _ => return None,
    })
}
fn normalize(s: &str) -> String {
    s.nfkc()
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn split(s: &str) -> (Option<&'static str>, &str) {
    s.split_once(':')
        .map_or((None, s), |(ns, name)| (namespace(ns), name))
}
fn chinese(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x2E80..=0x2EFF
                | 0x2F00..=0x2FDF
                | 0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xF900..=0xFAFF
                | 0x20000..=0x2CEAF
                | 0x2CEB0..=0x2EBEF
                | 0x30000..=0x323AF
        )
    })
}
pub(super) fn canonical(s: &str) -> Option<String> {
    if s.encode_utf16().count() > 205 {
        return None;
    }
    let normalized = normalize(s);
    let (ns, name) = split(&normalized);
    if name.is_empty() || name.contains([':', '"', '$']) || name.chars().any(char::is_control) {
        return None;
    }
    Some(format!("{}:{name}", ns?))
}
pub(super) fn exact(key: &str) -> String {
    if let Some((ns, name)) = key.split_once(':')
        && name.contains(' ')
    {
        return format!("{ns}:\"{name}$\"");
    }
    format!("{key}$")
}
fn find_bracket_end(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = open + 1;
    let mut depth = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if i < bytes.len() && bytes[i].is_ascii() {
                    i += 1;
                }
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}
fn find_paren_end(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = open + 1;
    let mut depth = 1usize;
    let mut in_angle = false;
    let mut quote: Option<u8> = None;
    let mut seen_non_ws = false;
    let mut prev_ws = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i += 1;
            if i < bytes.len() && bytes[i].is_ascii() {
                i += 1;
            }
            seen_non_ws = true;
            prev_ws = false;
            continue;
        }
        if in_angle {
            if b == b'>' {
                in_angle = false;
            }
            i += 1;
            prev_ws = false;
            continue;
        }
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            prev_ws = false;
            continue;
        }
        match b {
            b'<' if !seen_non_ws => {
                in_angle = true;
                seen_non_ws = true;
                prev_ws = false;
            }
            b'"' | b'\'' if prev_ws && depth == 1 => {
                quote = Some(b);
                seen_non_ws = true;
                prev_ws = false;
            }
            b'(' => {
                depth += 1;
                seen_non_ws = true;
                prev_ws = false;
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                prev_ws = false;
            }
            b' ' | b'\t' | b'\r' | b'\n' => {
                prev_ws = true;
            }
            _ => {
                seen_non_ws = true;
                prev_ws = false;
            }
        }
        i += 1;
    }
    None
}
fn looks_like_link_dest(dest: &str) -> bool {
    let d = dest.trim();
    if d.is_empty() {
        return false;
    }
    let d = d.strip_prefix('<').unwrap_or(d);
    let lower = d.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("//")
        || lower.starts_with("mailto:")
        || d.starts_with('#')
        || d.starts_with('/')
}
fn find_img_tag_end(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.len() < open + 5 || !bytes[open..open + 4].eq_ignore_ascii_case(b"<img") {
        return None;
    }
    if !matches!(bytes[open + 4], b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>') {
        return None;
    }
    let mut i = open + 4;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}
fn strip_markdown_inline(s: &str, depth: usize) -> String {
    if depth >= 8 {
        return s.to_owned();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'!'
            && bytes.get(i + 1) == Some(&b'[')
            && let Some(rb) = find_bracket_end(s, i + 1)
            && bytes.get(rb + 1) == Some(&b'(')
            && let Some(rp) = find_paren_end(s, rb + 1)
        {
            i = rp + 1;
            if out.ends_with(char::is_whitespace) {
                while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
            }
            continue;
        }
        if bytes[i] == b'['
            && let Some(rb) = find_bracket_end(s, i)
            && bytes.get(rb + 1) == Some(&b'(')
            && let Some(rp) = find_paren_end(s, rb + 1)
            && looks_like_link_dest(&s[rb + 2..rp])
        {
            let label = strip_markdown_inline(&s[i + 1..rb], depth + 1);
            out.push_str(&label);
            i = rp + 1;
            if label.is_empty() && out.ends_with(char::is_whitespace) {
                while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
            }
            continue;
        }
        if bytes[i] == b'<'
            && let Some(end) = find_img_tag_end(s, i)
        {
            i = end + 1;
            if out.ends_with(char::is_whitespace) {
                while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
            }
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
fn clean_translation(raw: &str) -> String {
    if !raw.contains("![")
        && !raw.contains("](")
        && !raw
            .as_bytes()
            .windows(4)
            .any(|w| w.eq_ignore_ascii_case(b"<img"))
    {
        return raw.trim().to_owned();
    }
    strip_markdown_inline(raw, 0).trim().to_owned()
}
fn build(raw: &Value) -> Result<Dictionary> {
    let rows = raw["data"]
        .as_array()
        .ok_or_else(|| error(400, "请导入 EhPanda-Team 或 EhTagTranslation 的词库 JSON 文件"))?;
    let mut entries = Vec::new();
    let mut index = HashMap::new();
    let mut labels = HashMap::new();
    for row in rows {
        let Some(data) = row["data"].as_object() else {
            continue;
        };
        if row["namespace"] == "rows" {
            labels.extend(data.iter().filter_map(|(k, v)| {
                let label = clean_translation(v["name"].as_str()?);
                (!label.is_empty()).then(|| (k.clone(), label))
            }));
            continue;
        }
        let Some(ns) = namespace(string(&row["namespace"])) else {
            continue;
        };
        for (name, value) in data {
            let translation = clean_translation(string(&value["name"]));
            if translation.encode_utf16().count() > 250
                || name.is_empty()
                || name.encode_utf16().count() > 200
                || name.contains([':', '"', '$', '\r', '\n'])
            {
                continue;
            }
            let key = format!("{ns}:{name}");
            let mut names = Vec::new();
            if !translation.is_empty() {
                let aliases: &[&str] = match key.as_str() {
                    "language:chinese" => &["中文", "漢語", "华语", "華語"],
                    "language:japanese" => &["日文", "日語"],
                    "language:english" => &["英文", "英語"],
                    _ => &[],
                };
                names.push(normalize(&translation));
                for alias in aliases {
                    let alias = normalize(alias);
                    if !names.contains(&alias) {
                        names.push(alias)
                    }
                }
            }
            let entry = Entry {
                namespace: ns,
                name: name.clone(),
                key: key.clone(),
                translation,
                names,
            };
            if let Some(i) = index.get(&key).copied() {
                entries[i] = entry;
            } else {
                index.insert(key, entries.len());
                entries.push(entry);
            }
        }
    }
    if entries.is_empty() {
        return Err(error(400, "词库中没有可用标签"));
    }
    let sha = string(&raw["head"]["sha"]);
    Ok(Dictionary {
        entries,
        index,
        labels,
        revision: matches(r"(?i)^[a-f0-9]{7,64}$", sha).then(|| sha.to_owned()),
    })
}
pub(crate) fn current(app: &App) -> Option<Arc<Dictionary>> {
    app.dictionary.lock().unwrap().clone()
}
pub(super) fn load(dir: &Path) -> Option<Arc<Dictionary>> {
    read(&dir.join("tags.json"), Value::Null)
        .ok()
        .and_then(|v| build(&v).ok())
        .map(Arc::new)
}
fn summary(app: &App, db: Option<Arc<Dictionary>>) -> Value {
    let cfg = app.config();
    let source = saved_tag_source(&cfg);
    let language = saved_language(&cfg);
    if source == "utd" {
        let mut s = app.utd.status_json();
        s["language"] = json!(language);
        if s["count"].as_u64().unwrap_or(0) == 0
            && let Some(ref legacy) = db
        {
            s["fallbackCount"] = json!(legacy.entries.len());
        }
        return s;
    }
    json!({
        "count": db.as_ref().map_or(0, |db| db.entries.len()),
        "revision": db.as_ref().and_then(|db| db.revision.as_deref()),
        "source": source,
        "language": language,
    })
}
fn download_urls(source: &str, language: &str) -> &'static [&'static str] {
    match source {
        "ehtag" => &[
            "https://raw.githubusercontent.com/EhTagTranslation/DatabaseReleases/master/db.text.json",
            "https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json",
        ],
        _ => match language {
            "zh-TW" => &[
                "https://github.com/EhPanda-Team/ehpanda-tag-database/releases/latest/download/zh-Hant.json",
            ],
            "en" => &[
                "https://github.com/EhPanda-Team/ehpanda-tag-database/releases/latest/download/en.json",
            ],
            _ => &[
                "https://github.com/EhPanda-Team/ehpanda-tag-database/releases/latest/download/zh-Hans.json",
            ],
        },
    }
}
async fn write(app: &App, raw: Value) -> Result<Value> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let db = Arc::new(build(&raw)?);
        save(&app.dir.join("tags.json"), &raw)?;
        *app.dictionary.lock().unwrap() = Some(db.clone());
        Ok(summary(&app, Some(db)))
    })
    .await
    .map_err(|e| error(500, e.to_string()))?
}
pub(super) async fn install(app: &App, raw: Value) -> Result<Value> {
    let _lock = app
        .updating_tags
        .try_lock()
        .map_err(|_| error(409, "词库正在更新，请稍后重试"))?;
    write(app, raw).await
}
pub(super) async fn download(app: &App) -> Result<Value> {
    let _lock = app
        .updating_tags
        .try_lock()
        .map_err(|_| error(409, "词库正在更新，请稍后重试"))?;
    download_locked(app).await
}
async fn download_locked(app: &App) -> Result<Value> {
    let config = app.config();
    let proxy = string(&config["proxy"]);
    let source = saved_tag_source(&config);
    let language = saved_language(&config);
    if source == "utd" {
        let client = app.utd_client()?;
        let mut s = app.utd.download_and_install(&client, None).await?;
        s["language"] = json!(language);
        return Ok(s);
    }
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(30));
    if !proxy.is_empty() {
        builder = builder.proxy(reqwest::Proxy::all(proxy)?);
    }
    let client = builder.build()?;
    for url in download_urls(source, language) {
        let Ok(reply) = client
            .get(*url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
        else {
            continue;
        };
        let Ok(bytes) = providers::eh::client::bounded(reply, LIMIT).await else {
            continue;
        };
        if let Ok(raw) = serde_json::from_slice(&bytes) {
            return write(app, raw).await;
        }
    }
    Err(error(
        502,
        "无法从 GitHub 下载词库，可手动导入词库 JSON",
    ))
}
pub(super) async fn available(app: &App) -> Option<Arc<Dictionary>> {
    let cfg = app.config();
    if saved_tag_source(&cfg) == "utd" {
        if !app.utd.is_loaded() {
            let _lock = app.updating_tags.lock().await;
            if !app.utd.is_loaded() && !app.tried_dictionary.swap(true, Ordering::Relaxed) {
                let _ = download_locked(app).await;
            }
        }
        return current(app);
    }
    if let Some(db) = current(app) {
        return Some(db);
    }
    let _lock = app.updating_tags.lock().await;
    if current(app).is_none() && !app.tried_dictionary.swap(true, Ordering::Relaxed) {
        let _ = download_locked(app).await;
    }
    current(app)
}
pub(super) async fn status(app: &App) -> Value {
    let db = available(app).await;
    summary(app, db)
}
fn unique<'a>(db: &'a Dictionary, s: &str) -> Option<&'a str> {
    let normalized = normalize(s);
    let (ns, name) = split(&normalized);
    if s.contains(':') && ns.is_none() {
        return None;
    }
    let mut hits = db
        .entries
        .iter()
        .filter(|e| ns.is_none_or(|ns| e.namespace == ns) && e.names.iter().any(|v| v == name));
    let hit = hits.next()?;
    hits.next().is_none().then_some(hit.key.as_str())
}
fn builtin_languages() -> &'static Dictionary {
    static LANGUAGES: std::sync::OnceLock<Dictionary> = std::sync::OnceLock::new();
    LANGUAGES.get_or_init(|| {
        build(&json!({"data":[{"namespace":"language","data":{
            "chinese":{"name":"中文"},
            "english":{"name":"英语"},
            "japanese":{"name":"日语"}
        }}]}))
        .expect("valid built-in language tags")
    })
}
fn resolve_unique<'a>(db: Option<&'a Dictionary>, s: &str) -> Option<&'a str> {
    db.and_then(|db| unique(db, s))
        .or_else(|| unique(builtin_languages(), s))
}
fn lookup_translation<'a>(db: Option<&'a Dictionary>, ns: &str, name: &str) -> Option<&'a str> {
    db.and_then(|db| translation(db, ns, name))
        .or_else(|| translation(builtin_languages(), ns, name))
}
pub(super) async fn resolve_key(app: &App, s: &str) -> Option<String> {
    let key = canonical(s);
    if !chinese(s) {
        return key;
    }
    let db = available(app).await?;
    key.filter(|k| db.index.contains_key(k))
        .or_else(|| unique(&db, s).map(str::to_owned))
}
pub(super) fn suggest(app: &App, s: &str) -> Value {
    if s.trim().is_empty() || s.encode_utf16().count() > 200 {
        return json!([]);
    }
    if app.utd.is_loaded() {
        let cfg = app.config();
        let lang = saved_language(&cfg);
        let hits = app.utd.suggest(s, lang, 12);
        if !hits.is_empty() {
            return json!(hits);
        }
    }
    // The app loads the full dictionary in the background. Keep common language
    // suggestions available while that network request is pending or offline.
    let db = current(app);
    let db = db.as_deref().unwrap_or(builtin_languages());
    let term = normalize(s.replace('"', "").trim_end_matches('$'));
    let (ns, name) = split(&term);
    if s.contains(':') && ns.is_none() {
        return json!([]);
    }
    let mut ranks: [Vec<&Entry>; 3] = Default::default();
    for e in &db.entries {
        if ns.is_some_and(|ns| e.namespace != ns) {
            continue;
        }
        let names = || std::iter::once(e.name.as_str()).chain(e.names.iter().map(String::as_str));
        let rank = if names().any(|v| v == name) {
            0
        } else if names().any(|v| v.starts_with(name)) {
            1
        } else if names().any(|v| v.contains(name)) {
            2
        } else {
            continue;
        };
        if ranks[rank].len() < 12 {
            ranks[rank].push(e)
        }
    }
    json!(
        ranks
            .into_iter()
            .flatten()
            .take(12)
            .map(|e| json!({"key":e.key,"translation":e.translation,"query":exact(&e.key)}))
            .collect::<Vec<_>>()
    )
}
fn resolve_with_db(db: Option<&Dictionary>, s: &str) -> String {
    token_regex()
        .replace_all(s, |c: &regex::Captures<'_>| {
            let term = &c[0];
            let rest = term.trim_start_matches(['~', '-']);
            let bare = rest.strip_prefix("weak:").unwrap_or(rest);
            let name = bare.replace('"', "");
            if !chinese(&name) {
                return term.to_owned();
            }
            resolve_unique(db, name.trim_end_matches('$'))
                .map(|key| format!("{}{}", &term[..term.len() - bare.len()], exact(key)))
                .unwrap_or_else(|| term.to_owned())
        })
        .into_owned()
}
fn resolve_with_utd(utd: &crate::utd::UtdService, db: Option<&Dictionary>, s: &str) -> String {
    if !utd.is_loaded() {
        return resolve_with_db(db, s);
    }
    token_regex()
        .replace_all(s, |c: &regex::Captures<'_>| {
            let term = &c[0];
            let rest = term.trim_start_matches(['~', '-']);
            let bare = rest.strip_prefix("weak:").unwrap_or(rest);
            let name = bare.replace('"', "");
            let trimmed = name.trim_end_matches('$');
            let res = utd.resolve("auto", "eh", trimmed);
            if res.concepts.len() == 1 {
                let concept = &res.concepts[0];
                return format!("{}{}", &term[..term.len() - bare.len()], exact(&concept.id));
            }
            if chinese(&name) {
                resolve_unique(db, trimmed)
                    .map(|key| format!("{}{}", &term[..term.len() - bare.len()], exact(key)))
                    .unwrap_or_else(|| term.to_owned())
            } else {
                term.to_owned()
            }
        })
        .into_owned()
}
pub(super) async fn resolve(app: &App, s: &str) -> String {
    if s.encode_utf16().count() > 500 {
        return s.into();
    }
    if app.utd.is_loaded() {
        let db = current(app);
        return resolve_with_utd(&app.utd, db.as_deref(), s);
    }
    if !chinese(s) {
        return s.into();
    }
    let Some(db) = available(app).await else {
        return s.into();
    };
    resolve_with_utd(&app.utd, Some(&db), s)
}
pub(super) fn resolve_local(app: &App, s: &str) -> String {
    if s.encode_utf16().count() > 500 {
        return s.into();
    }
    let db = current(app);
    if app.utd.is_loaded() {
        return resolve_with_utd(&app.utd, db.as_deref(), s);
    }
    if !chinese(s) {
        return s.into();
    }
    resolve_with_db(db.as_deref(), s)
}
fn translation<'a>(db: &'a Dictionary, ns: &str, name: &str) -> Option<&'a str> {
    let key = format!("{}:{}", namespace(ns).unwrap_or(ns), normalize(name));
    let t = db.entries[*db.index.get(&key)?].translation.as_str();
    (!t.is_empty()).then_some(t)
}
fn namespace_label(ns: &str, language: &str) -> Option<&'static str> {
    match language {
        "en" => None,
        "zh-TW" => match ns {
            "language" => Some("語言"),
            "parody" => Some("原作"),
            "character" => Some("角色"),
            "group" => Some("社團"),
            "artist" => Some("作者"),
            "cosplayer" => Some("Coser"),
            "female" => Some("女性"),
            "male" => Some("男性"),
            "mixed" => Some("混合"),
            "other" => Some("其他"),
            "reclass" => Some("重新分類"),
            "location" => Some("地點"),
            "tag" => Some("標籤"),
            _ => None,
        },
        _ => match ns {
            "language" => Some("语言"),
            "parody" => Some("原作"),
            "character" => Some("角色"),
            "group" => Some("社团"),
            "artist" => Some("作者"),
            "cosplayer" => Some("Coser"),
            "female" => Some("女性"),
            "male" => Some("男性"),
            "mixed" => Some("混合"),
            "other" => Some("其他"),
            "reclass" => Some("重新分类"),
            "location" => Some("地点"),
            "tag" => Some("标签"),
            _ => None,
        },
    }
}

pub(super) fn search_labels(app: &App, query: &str) -> Value {
    if query.encode_utf16().count() > 500 {
        return json!([]);
    }
    let db = current(app);
    let cfg = app.config();
    let ui_lang = saved_language(&cfg);
    let terms = token_regex();
    let exact = cached_regex(r#"^([^:]+):(?:"([^"]+)\$"|([^"\s]+)\$)$"#);
    let labels: Vec<_> = terms
        .find_iter(query)
        .filter_map(|found| {
            let term = found.as_str();
            let rest = term.trim_start_matches(['~', '-']);
            let bare = rest.strip_prefix("weak:").unwrap_or(rest);
            let captures = exact.captures(bare)?;
            let ns = namespace(&normalize(&captures[1]))?;
            let name = normalize(captures.get(2).or_else(|| captures.get(3))?.as_str());
            let label = app
                .utd
                .translate_tag("eh", ns, &name, ui_lang)
                .or_else(|| lookup_translation(db.as_deref(), ns, &name).map(ToOwned::to_owned))?;
            Some(json!({"term":term,"label":format!("{}{label}", &term[..term.len()-bare.len()])}))
        })
        .collect();
    json!(labels)
}

fn history_labels_with_db(db: Option<&Dictionary>, query: &str) -> Value {
    if query.encode_utf16().count() > 500 {
        return json!([]);
    }
    let terms = token_regex();
    let labels: Vec<_> = terms
        .find_iter(query)
        .filter_map(|found| {
            let term = found.as_str();
            let rest = term.trim_start_matches(['~', '-']);
            let bare = rest.strip_prefix("weak:").unwrap_or(rest);
            let prefix = &term[..term.len() - bare.len()];
            let label = match bare.split_once(':') {
                Some((raw_ns, raw_val)) if !raw_ns.is_empty() && !raw_ns.contains('"') => {
                    let norm_ns = normalize(raw_ns);
                    let val = normalize(raw_val.replace('"', "").trim_end_matches('$'));
                    if val.is_empty() {
                        return None;
                    }
                    if let Some(ns) = namespace(&norm_ns) {
                        lookup_translation(db, ns, &val).or_else(|| {
                            if !chinese(&val) {
                                return None;
                            }
                            let key = resolve_unique(db, &format!("{ns}:{val}"))?;
                            let (k_ns, k_name) = key.split_once(':')?;
                            lookup_translation(db, k_ns, k_name)
                        })?
                    } else if norm_ns == "tag" || norm_ns == "tags" {
                        let d = db?;
                        let ns = find_nh_tag_namespace(d, &val)?;
                        translation(d, ns, &val)?
                    } else {
                        return None;
                    }
                }
                _ => {
                    let val = normalize(bare.replace('"', "").trim_end_matches('$'));
                    if val.is_empty() || !chinese(&val) {
                        return None;
                    }
                    let key = resolve_unique(db, &val)?;
                    let (ns, name) = key.split_once(':')?;
                    lookup_translation(db, ns, name)?
                }
            };
            Some(json!({"term":term,"label":format!("{prefix}{label}")}))
        })
        .collect();
    json!(labels)
}

pub(super) fn jm_history_labels(query: &str) -> Value {
    if query.encode_utf16().count() > 500 {
        return json!([]);
    }
    let terms = token_regex();
    let labels: Vec<_> = terms
        .find_iter(query)
        .filter_map(|found| {
            let term = found.as_str();
            let (kind, body) = if let Some(rest) = term.strip_prefix('+') {
                ("and", rest)
            } else if let Some(rest) = term.strip_prefix('-') {
                ("not", rest)
            } else {
                ("or", term)
            };
            let clean = body.replace('"', "").trim().to_owned();
            if clean.is_empty() {
                return None;
            }
            let prefix = match kind {
                "and" => "+",
                "not" => "-",
                _ => "",
            };
            Some(json!({"term": term, "label": format!("{prefix}{clean}"), "kind": kind}))
        })
        .collect();
    json!(labels)
}

pub(super) fn history_labels(app: &App, query: &str) -> Value {
    let db = current(app);
    history_labels_with_db(db.as_deref(), query)
}
pub(super) fn translate_gallery(app: &App, gallery: &mut Value) {
    let db = current(app);
    let has_utd = app.utd.is_loaded();
    if !has_utd && db.is_none() {
        return;
    }
    let cfg = app.config();
    let lang = saved_language(&cfg);
    for group in gallery["tags"].as_array_mut().into_iter().flatten() {
        let ns = string(&group["namespace"]).to_owned();
        if let Some(label) = db
            .as_deref()
            .and_then(|d| d.labels.get(&ns).map(String::as_str))
            .or_else(|| namespace_label(&ns, lang))
        {
            group["translation"] = json!(label);
        }
        for tag in group["tags"].as_array_mut().into_iter().flatten() {
            let name = string(&tag["name"]).to_owned();
            if let Some(label) = (has_utd
                .then(|| app.utd.translate_tag("eh", &ns, &name, lang))
                .flatten())
            .or_else(|| db.as_deref().and_then(|d| translation(d, &ns, &name).map(ToOwned::to_owned)))
            {
                tag["translation"] = json!(label);
            }
        }
    }
}
pub(super) fn translate_nh(app: &App, gallery: &mut Value) {
    let db = current(app);
    let has_utd = app.utd.is_loaded();
    let cfg = app.config();
    let lang = saved_language(&cfg);
    for group in gallery["tags"].as_array_mut().into_iter().flatten() {
        let ns = string(&group["namespace"]).to_owned();
        if let Some(label) = db
            .as_deref()
            .and_then(|db| db.labels.get(&ns).map(String::as_str))
            .or_else(|| namespace_label(&ns, lang))
        {
            group["translation"] = json!(label);
        }
        if !has_utd && db.is_none() {
            continue;
        }
        for tag in group["tags"].as_array_mut().into_iter().flatten() {
            let name = string(&tag["name"]).to_owned();
            if has_utd {
                if let Some(label) = app.utd.translate_tag("nh", &ns, &name, lang) {
                    tag["translation"] = json!(label);
                    if ns == "tag"
                        && let Some(resolved_ns) = app.utd.find_nh_tag_namespace(&name)
                    {
                        tag["ns"] = json!(resolved_ns);
                    }
                    continue;
                }
            }
            let Some(db) = db.as_deref() else {
                continue;
            };
            if ns == "tag" {
                for candidate in ["female", "male", "mixed", "other", "cosplayer", "location"] {
                    if let Some(label) = translation(db, candidate, &name) {
                        tag["translation"] = json!(label);
                        tag["ns"] = json!(candidate);
                        break;
                    }
                }
            } else if let Some(label) = translation(db, &ns, &name) {
                tag["translation"] = json!(label);
            }
        }
    }
}
pub(super) fn translate_hitomi(app: &App, gallery: &mut Value) {
    let db = current(app);
    let has_utd = app.utd.is_loaded();
    let cfg = app.config();
    let lang = saved_language(&cfg);
    for group in gallery["tags"].as_array_mut().into_iter().flatten() {
        let ns = string(&group["namespace"]).to_owned();
        if let Some(label) = db
            .as_deref()
            .and_then(|db| db.labels.get(&ns).map(String::as_str))
            .or_else(|| namespace_label(&ns, lang))
        {
            group["translation"] = json!(label);
        }
        if !has_utd && db.is_none() {
            continue;
        }
        for tag in group["tags"].as_array_mut().into_iter().flatten() {
            let name = string(&tag["name"]).to_owned();
            if has_utd
                && let Some(label) = app.utd.translate_tag("ht", &ns, &name, lang)
            {
                tag["translation"] = json!(label);
                continue;
            }
            let Some(db) = db.as_deref() else {
                continue;
            };
            // Never overwrite `tag["ns"]` on Hitomi: Hitomi `.nozomi` paths depend on
            // whether the tag is untyped (`tag/...`) vs `female:`/`male:`.
            if ns == "tag" {
                for candidate in ["other", "mixed", "female", "male", "cosplayer", "location"] {
                    if let Some(label) = translation(db, candidate, &name) {
                        tag["translation"] = json!(label);
                        break;
                    }
                }
            } else if let Some(label) = translation(db, &ns, &name).or_else(|| {
                if matches!(ns.as_str(), "female" | "male") {
                    ["mixed", "other"]
                        .into_iter()
                        .find_map(|fallback| translation(db, fallback, &name))
                } else {
                    None
                }
            }) {
                tag["translation"] = json!(label);
            }
        }
    }
}

pub(super) async fn resolve_hitomi_candidates(app: &App, s: &str) -> Vec<String> {
    if s.encode_utf16().count() > 200 {
        return Vec::new();
    }
    if app.utd.is_loaded() {
        let res = app.utd.resolve("auto", "ht", s);
        let mut keys = Vec::new();
        for c in res.concepts {
            for t in c.targets {
                let k = format!("{}:{}", t.namespace, t.name);
                if !keys.contains(&k) {
                    keys.push(k);
                }
                if keys.len() >= 6 {
                    return keys;
                }
            }
        }
        if !keys.is_empty() {
            return keys;
        }
    }
    if !chinese(s) {
        return Vec::new();
    }
    let Some(db) = available(app).await else {
        return Vec::new();
    };
    let normalized = normalize(s);
    let (ns, name) = split(&normalized);
    if s.contains(':') && ns.is_none() {
        return Vec::new();
    }
    let mut keys = Vec::new();
    for e in &db.entries {
        if ns.is_some_and(|want| e.namespace != want) {
            continue;
        }
        if e.names.iter().any(|v| v == name) {
            if !keys.contains(&e.key) {
                keys.push(e.key.clone());
            }
            if keys.len() >= 6 {
                break;
            }
        }
    }
    keys
}

fn find_nh_tag_namespace(db: &Dictionary, name: &str) -> Option<&'static str> {
    ["female", "male", "mixed", "other", "cosplayer", "location"]
        .into_iter()
        .find(|ns| translation(db, ns, name).is_some())
}

fn quote_term(prefix: Option<&str>, val: &str) -> String {
    let quoted = if val.contains(char::is_whitespace) {
        format!("\"{val}\"")
    } else {
        val.to_owned()
    };
    match prefix {
        Some(ns) => format!("{ns}:{quoted}"),
        None => quoted,
    }
}

fn parse_term_ops(term: &str) -> (bool, &'static str, bool, &'static str, &str) {
    let mut rest = term;
    let mut has_or = false;
    let mut has_plus = false;
    let mut negate = "";
    loop {
        if let Some(r) = rest.strip_prefix('~') {
            has_or = true;
            rest = r;
        } else if let Some(r) = rest.strip_prefix('+') {
            has_plus = true;
            rest = r;
        } else if let Some(r) = rest.strip_prefix('-') {
            negate = "-";
            rest = r;
        } else {
            break;
        }
    }
    let (weak_prefix, bare) = match rest.strip_prefix("weak:") {
        Some(r) => ("weak:", r),
        None => ("", rest),
    };
    (has_or, negate, has_plus, weak_prefix, bare)
}

fn quote_jm(prefix: &str, val: &str) -> String {
    let clean = val.trim().replace('"', "");
    if clean.contains(char::is_whitespace) {
        format!("{prefix}\"{clean}\"")
    } else {
        format!("{prefix}{clean}")
    }
}

fn match_language_code(ns: Option<&str>, raw_val: &str, db: Option<&Dictionary>) -> Option<&'static str> {
    if let Some(ns) = ns
        && !matches!(ns, "language" | "tag" | "tags")
    {
        return None;
    }
    let val = normalize(raw_val.replace('"', "").trim().trim_end_matches('$'));
    if val.is_empty() {
        return None;
    }
    match val.as_str() {
        "chinese" | "中文" | "汉语" | "漢語" | "华语" | "華語" | "国语" | "國語" | "简体中文"
        | "簡體中文" | "繁体中文" | "繁體中文" | "简中" | "簡中" | "繁中" | "汉化" | "漢化"
        | "中国语" | "中國語" => return Some("cn"),
        "japanese" | "日语" | "日語" | "日文" | "日本语" | "日本語" => return Some("jp"),
        "english" | "英语" | "英語" | "英文" => return Some("us"),
        _ => {}
    }
    if let Some(db) = db {
        for (lang, code) in [("chinese", "cn"), ("japanese", "jp"), ("english", "us")] {
            if let Some(t) = translation(db, "language", lang)
                && normalize(t) == val
            {
                return Some(code);
            }
        }
    }
    None
}

fn push_nh_country(list: &mut Vec<&'static str>, code: &'static str) {
    if !list.contains(&code) {
        list.push(code);
    }
}

fn format_nh_countries(list: &[&'static str]) -> String {
    let ordered: Vec<&str> = ["cn", "jp", "us"]
        .into_iter()
        .filter(|code| list.contains(code))
        .collect();
    if ordered.is_empty() || ordered.len() == 3 {
        String::new()
    } else {
        ordered.join(",")
    }
}

pub(super) fn map_query_with_db(
    db: Option<&Dictionary>,
    from_site: &str,
    target_site: &str,
    resolved: &str,
    raw: &str,
    countries: &str,
) -> Value {
    if (matches!(from_site, "eh" | "ex") && matches!(target_site, "eh" | "ex"))
        || (from_site == "jm" && target_site == "jm")
        || (from_site == "ht" && target_site == "ht")
    {
        return json!({"query": raw.trim(), "countries": "", "lang": "", "mapped": false, "dropped": []});
    }

    let token_re = token_regex();
    let to_nh = target_site == "nh";
    let to_jm = target_site == "jm";
    let to_ht = target_site == "ht";
    let mut nh_countries: Vec<&'static str> = Vec::new();
    let mut ht_langs: Vec<String> = Vec::new();
    let push_ht_lang = |list: &mut Vec<String>, lang: &str| {
        let l = lang.trim().to_ascii_lowercase();
        if !l.is_empty() && l != "all" && !list.contains(&l) {
            list.push(l);
        }
    };

    if from_site == "jm" {
        let mut out = Vec::new();
        let mut dropped = Vec::new();
        let mut mapped = false;
        for found in token_re.find_iter(raw) {
            let term = found.as_str();
            if term.starts_with('-') {
                dropped.push(term.to_owned());
                mapped = true;
                continue;
            }
            let stripped = term.trim_start_matches(['+', '-']);
            if stripped != term {
                mapped = true;
            }
            if to_nh
                && let Some(code) = match_language_code(None, stripped, db)
            {
                push_nh_country(&mut nh_countries, code);
                mapped = true;
                continue;
            }
            if to_ht
                && let Some(code) = match_language_code(None, stripped, db)
            {
                let lang = match code {
                    "cn" => "chinese",
                    "jp" => "japanese",
                    "us" => "english",
                    _ => "",
                };
                push_ht_lang(&mut ht_langs, lang);
                mapped = true;
                continue;
            }
            if !stripped.is_empty() {
                out.push(stripped.to_owned());
            }
        }
        let mut ht_lang_param = String::new();
        if to_ht {
            if ht_langs.len() == 1 {
                ht_lang_param = ht_langs[0].clone();
            } else if ht_langs.len() > 1 {
                for l in &ht_langs {
                    out.push(format!("~language:{l}$"));
                }
            }
        }
        return json!({
            "query": out.join(" "),
            "countries": format_nh_countries(&nh_countries),
            "lang": ht_lang_param,
            "mapped": mapped,
            "dropped": dropped
        });
    }

    let mut out = Vec::new();
    let mut dropped = Vec::new();
    let mut mapped = resolved.trim() != raw.trim();
    let mut has_language = false;

    for found in token_re.find_iter(resolved) {
        let term = found.as_str();
        let (has_or, negate, has_plus, weak_prefix, bare) = parse_term_ops(term);
        let ops = format!("{}{}{}", if has_or { "~" } else { "" }, negate, weak_prefix);
        let split = match bare.split_once(':') {
            Some((ns, val)) if !ns.is_empty() && !ns.contains('"') => {
                Some((ns.to_lowercase(), val))
            }
            _ => None,
        };

        if to_jm {
            if !weak_prefix.is_empty() || split.is_some() || has_or || !has_plus {
                mapped = true;
            }
            let jm_prefix = if negate == "-" { "-" } else { "+" };
            match split {
                Some((p, _))
                    if matches!(
                        p.as_str(),
                        "uploader"
                            | "comment"
                            | "favnote"
                            | "gid"
                            | "reclass"
                            | "pages"
                            | "favorites"
                            | "uploaded"
                            | "category"
                    ) || namespace(&p) == Some("reclass") =>
                {
                    dropped.push(term.to_owned());
                    mapped = true;
                }
                Some((p, rest)) if matches!(p.as_str(), "tag" | "tags") => {
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                        mapped = true;
                    } else if match_language_code(Some("tag"), &val, db) == Some("cn") {
                        mapped = true;
                    } else {
                        let zh = db
                            .and_then(|d| find_nh_tag_namespace(d, &val).and_then(|ns| translation(d, ns, &val)))
                            .unwrap_or(&val);
                        if match_language_code(None, zh, db) == Some("cn") {
                            mapped = true;
                        } else {
                            out.push(quote_jm(jm_prefix, zh));
                            mapped = true;
                        }
                    }
                }
                Some((p, rest)) if namespace(&p).is_some() => {
                    let ns = namespace(&p).unwrap();
                    if ns == "language" {
                        has_language = true;
                    }
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                        mapped = true;
                    } else if match_language_code(Some(ns), &val, db) == Some("cn") {
                        mapped = true;
                    } else {
                        let zh = lookup_translation(db, ns, &val).unwrap_or(&val);
                        if ns == "language" && match_language_code(Some("language"), zh, db) == Some("cn") {
                            mapped = true;
                        } else {
                            out.push(quote_jm(jm_prefix, zh));
                            mapped = true;
                        }
                    }
                }
                _ => {
                    let clean = bare.replace('"', "").trim().to_owned();
                    if match_language_code(None, &clean, db) == Some("cn") {
                        mapped = true;
                    } else if !clean.is_empty() {
                        out.push(quote_jm(jm_prefix, &clean));
                    }
                }
            }
        } else if to_nh {
            if has_or || has_plus || !weak_prefix.is_empty() {
                mapped = true;
            }
            match split {
                Some((p, _))
                    if matches!(
                        p.as_str(),
                        "uploader" | "comment" | "favnote" | "gid" | "reclass"
                    ) || namespace(&p) == Some("reclass") =>
                {
                    dropped.push(term.to_owned());
                    mapped = true;
                }
                Some((p, rest)) if matches!(p.as_str(), "tag" | "tags") => {
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                        mapped = true;
                    } else if negate.is_empty()
                        && let Some(code) = match_language_code(Some("tag"), &val, db)
                    {
                        push_nh_country(&mut nh_countries, code);
                        mapped = true;
                    } else if let Some(ns) = db.and_then(|db| find_nh_tag_namespace(db, &val)) {
                        let emitted = format!("{negate}{}", exact(&format!("{ns}:{val}")));
                        if emitted != term {
                            mapped = true;
                        }
                        out.push(emitted);
                    } else {
                        let emitted = format!("{negate}{}", quote_term(Some("tag"), &val));
                        if emitted != term {
                            mapped = true;
                        }
                        out.push(emitted);
                    }
                }
                Some((p, rest)) if namespace(&p).is_some() => {
                    let ns = namespace(&p).unwrap();
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                        mapped = true;
                    } else if negate.is_empty()
                        && ns == "language"
                        && let Some(code) = match_language_code(Some("language"), &val, db)
                    {
                        push_nh_country(&mut nh_countries, code);
                        mapped = true;
                    } else {
                        let emitted = format!("{negate}{}", exact(&format!("{ns}:{val}")));
                        if emitted != term {
                            mapped = true;
                        }
                        out.push(emitted);
                    }
                }
                _ => {
                    let clean = bare.replace('"', "");
                    let trimmed = clean.trim().trim_end_matches('$');
                    if negate.is_empty()
                        && let Some(code) = match_language_code(None, trimmed, db)
                    {
                        push_nh_country(&mut nh_countries, code);
                        mapped = true;
                    } else if chinese(trimmed)
                        && let Some(key) = resolve_unique(db, trimmed)
                    {
                        if negate.is_empty()
                            && let Some(lang) = key.strip_prefix("language:")
                            && let Some(code) = match_language_code(Some("language"), lang, db)
                        {
                            push_nh_country(&mut nh_countries, code);
                            mapped = true;
                        } else {
                            out.push(format!("{negate}{}", exact(key)));
                            mapped = true;
                        }
                    } else {
                        out.push(format!("{negate}{bare}"));
                    }
                }
            }
        } else if to_ht {
            if has_plus || !weak_prefix.is_empty() {
                mapped = true;
            }
            let ht_ops = format!("{}{}", if has_or { "~" } else { "" }, negate);
            match split {
                Some((p, _))
                    if matches!(
                        p.as_str(),
                        "uploader"
                            | "comment"
                            | "favnote"
                            | "gid"
                            | "reclass"
                            | "pages"
                            | "favorites"
                            | "uploaded"
                    ) || namespace(&p) == Some("reclass") =>
                {
                    dropped.push(term.to_owned());
                    mapped = true;
                }
                Some((p, rest)) if matches!(p.as_str(), "type" | "category") => {
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    mapped = true;
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                    } else {
                        out.push(format!("{ht_ops}{}", quote_term(Some("type"), &val)));
                    }
                }
                Some((p, rest)) if p == "series" => {
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    mapped = true;
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                    } else {
                        out.push(format!("{ht_ops}{}", exact(&format!("parody:{val}"))));
                    }
                }
                Some((p, rest)) if matches!(p.as_str(), "tag" | "tags") => {
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                        mapped = true;
                    } else if negate.is_empty()
                        && let Some(code) = match_language_code(Some("tag"), &val, db)
                    {
                        let lang = match code {
                            "cn" => "chinese",
                            "jp" => "japanese",
                            "us" => "english",
                            _ => "",
                        };
                        push_ht_lang(&mut ht_langs, lang);
                        has_language = true;
                        mapped = true;
                    } else if let Some(ns) = db.and_then(|db| find_nh_tag_namespace(db, &val)) {
                        let emitted = format!("{ht_ops}{}", exact(&format!("{ns}:{val}")));
                        if emitted != term {
                            mapped = true;
                        }
                        out.push(emitted);
                    } else {
                        let emitted = format!("{ht_ops}{}", quote_term(Some("tag"), &val));
                        if emitted != term {
                            mapped = true;
                        }
                        out.push(emitted);
                    }
                }
                Some((p, rest)) if namespace(&p).is_some() => {
                    let ns = namespace(&p).unwrap();
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                        mapped = true;
                    } else if negate.is_empty() && ns == "language" {
                        has_language = true;
                        push_ht_lang(&mut ht_langs, &val);
                        mapped = true;
                    } else {
                        if ns == "language" {
                            has_language = true;
                        }
                        let emitted = format!("{ht_ops}{}", exact(&format!("{ns}:{val}")));
                        if emitted != term {
                            mapped = true;
                        }
                        out.push(emitted);
                    }
                }
                _ => {
                    let clean = bare.replace('"', "");
                    let trimmed = clean.trim().trim_end_matches('$');
                    if negate.is_empty()
                        && let Some(code) = match_language_code(None, trimmed, db)
                    {
                        let lang = match code {
                            "cn" => "chinese",
                            "jp" => "japanese",
                            "us" => "english",
                            _ => "",
                        };
                        push_ht_lang(&mut ht_langs, lang);
                        has_language = true;
                        mapped = true;
                    } else if chinese(trimmed)
                        && let Some(key) = resolve_unique(db, trimmed)
                    {
                        if negate.is_empty()
                            && let Some(lang) = key.strip_prefix("language:")
                        {
                            push_ht_lang(&mut ht_langs, lang);
                            has_language = true;
                            mapped = true;
                        } else {
                            out.push(format!("{ht_ops}{}", exact(key)));
                            mapped = true;
                        }
                    } else {
                        out.push(format!("{ht_ops}{bare}"));
                    }
                }
            }
        } else {
            if has_plus {
                mapped = true;
            }
            match split {
                Some((p, _)) if matches!(p.as_str(), "pages" | "favorites" | "uploaded" | "type") => {
                    dropped.push(term.to_owned());
                    mapped = true;
                }
                Some((p, rest)) if p == "series" => {
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    mapped = true;
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                    } else {
                        out.push(format!("{ops}{}", exact(&format!("parody:{val}"))));
                    }
                }
                Some((p, rest)) if p == "category" => {
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    mapped = true;
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                    } else {
                        out.push(format!("{ops}{}", quote_term(None, &val)));
                    }
                }
                Some((p, rest)) if matches!(p.as_str(), "tag" | "tags") => {
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    mapped = true;
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                    } else if let Some(ns) = db.and_then(|db| find_nh_tag_namespace(db, &val)) {
                        out.push(format!("{ops}{}", exact(&format!("{ns}:{val}"))));
                    } else {
                        out.push(format!("{ops}{}", quote_term(None, &val)));
                    }
                }
                Some((p, rest)) if namespace(&p).is_some() => {
                    let ns = namespace(&p).unwrap();
                    if ns == "language" {
                        has_language = true;
                    }
                    let val = normalize(rest.replace('"', "").trim_end_matches('$'));
                    if val.is_empty() {
                        dropped.push(term.to_owned());
                        mapped = true;
                    } else {
                        let emitted = format!("{ops}{}", exact(&format!("{ns}:{val}")));
                        if emitted != term {
                            mapped = true;
                        }
                        out.push(emitted);
                    }
                }
                _ => {
                    let clean = bare.replace('"', "");
                    let trimmed = clean.trim().trim_end_matches('$');
                    if chinese(trimmed)
                        && let Some(key) = resolve_unique(db, trimmed)
                    {
                        out.push(format!("{ops}{}", exact(key)));
                        mapped = true;
                    } else if has_plus {
                        out.push(format!("{ops}{bare}"));
                    } else {
                        out.push(term.to_owned());
                    }
                }
            }
        }
    }

    if !to_nh && !countries.is_empty() && !has_language {
        let mut selected = Vec::new();
        for code in countries.split(',') {
            let lang = match code {
                "cn" => Some("chinese"),
                "jp" => Some("japanese"),
                "us" => Some("english"),
                _ => None,
            };
            if let Some(lang) = lang
                && !selected.contains(&lang)
            {
                selected.push(lang);
            }
        }
        if to_jm {
            for lang in selected {
                if lang == "chinese" {
                    mapped = true;
                    continue;
                }
                let zh = lookup_translation(db, "language", lang).unwrap_or(lang);
                out.push(quote_jm("+", zh));
                mapped = true;
            }
        } else if to_ht {
            for lang in selected {
                push_ht_lang(&mut ht_langs, lang);
                mapped = true;
            }
        } else if selected.len() == 1 {
            out.push(format!("language:{}$", selected[0]));
            mapped = true;
        } else if selected.len() == 2 {
            out.push(format!("~language:{}$", selected[0]));
            out.push(format!("~language:{}$", selected[1]));
            mapped = true;
        }
    }

    let mut ht_lang_param = String::new();
    if to_ht {
        if ht_langs.len() == 1 {
            ht_lang_param = ht_langs[0].clone();
        } else if ht_langs.len() > 1 {
            for l in &ht_langs {
                out.push(format!("~language:{l}$"));
            }
        }
    }

    json!({
        "query": out.join(" "),
        "countries": format_nh_countries(&nh_countries),
        "lang": ht_lang_param,
        "mapped": mapped,
        "dropped": dropped
    })
}

pub(super) async fn map_query(
    app: &App,
    from_site: &str,
    target_site: &str,
    raw: &str,
    countries: &str,
) -> Value {
    if matches!(from_site, "eh" | "ex") && matches!(target_site, "eh" | "ex") {
        return map_query_with_db(None, from_site, target_site, raw, raw, countries);
    }
    if from_site == "jm" {
        let db = current(app);
        return map_query_with_db(db.as_deref(), from_site, target_site, raw, raw, countries);
    }
    let resolved = resolve(app, raw).await;
    let db = if target_site == "jm" || resolved.contains("tag:") || resolved.contains("tags:") {
        available(app).await
    } else {
        current(app)
    };
    map_query_with_db(
        db.as_deref(),
        from_site,
        target_site,
        &resolved,
        raw,
        countries,
    )
}

pub(super) fn translate_mine(app: &App, data: &mut Value) {
    let db = current(app);
    for tag in data["tags"].as_array_mut().into_iter().flatten() {
        if let Some(key) = canonical(string(&tag["key"])) {
            let (ns, name) = key.split_once(':').unwrap();
            if let Some(label) = db.as_ref().and_then(|db| translation(db, ns, name)) {
                tag["translation"] = json!(label);
            }
            tag["query"] = json!(exact(&key));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_db() -> Dictionary {
        build(&json!({
            "data": [
                {"namespace": "language", "data": {"chinese": {"name": "中文"}}},
                {"namespace": "female", "data": {
                    "schoolgirl": {"name": "女学生"},
                    "big breasts": {"name": "巨乳"}
                }},
                {"namespace": "artist", "data": {"baret": {"name": "baret"}}}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn maps_nh_tags_and_countries_to_eh() {
        let db = sample_db();
        let res = map_query_with_db(
            Some(&db),
            "nh",
            "eh",
            r#"tag:schoolgirl tag:"big breasts" tag:unknown pages:>20"#,
            r#"tag:schoolgirl tag:"big breasts" tag:unknown pages:>20"#,
            "cn",
        );
        assert_eq!(
            res["query"],
            r#"female:schoolgirl$ female:"big breasts$" unknown language:chinese$"#
        );
        assert_eq!(res["mapped"], true);
        assert_eq!(res["dropped"], json!(["pages:>20"]));

        let multi = map_query_with_db(Some(&db), "nh", "ex", "language:english", "language:english", "cn,jp");
        assert_eq!(multi["query"], "language:english$");

        let two_countries = map_query_with_db(Some(&db), "nh", "eh", "", "", "cn,jp");
        assert_eq!(two_countries["query"], "~language:chinese$ ~language:japanese$");

        let eh_to_ex = map_query_with_db(
            Some(&db),
            "eh",
            "ex",
            r#"female:schoolgirl$ "raw phrase" -language:chinese$"#,
            r#"female:schoolgirl$ "raw phrase" -language:chinese$"#,
            "",
        );
        assert_eq!(eh_to_ex["query"], r#"female:schoolgirl$ "raw phrase" -language:chinese$"#);
        assert_eq!(eh_to_ex["mapped"], false);
    }

    #[test]
    fn maps_eh_query_to_nh_preserving_compatible_tags() {
        let db = sample_db();
        let res = map_query_with_db(
            Some(&db),
            "eh",
            "nh",
            r#"uploader:alice ~female:schoolgirl$ reclass:misc$ -artist:baret"#,
            r#"uploader:alice ~female:schoolgirl$ reclass:misc$ -artist:baret"#,
            "",
        );
        assert_eq!(res["query"], "female:schoolgirl$ -artist:baret$");
        assert_eq!(res["mapped"], true);
        assert_eq!(res["dropped"], json!(["uploader:alice", "reclass:misc$"]));
    }

    #[test]
    fn resolve_local_and_history_labels_cover_eh_and_nh() {
        let db = sample_db();
        assert_eq!(resolve_with_db(None, "中文 -日语"), "language:chinese$ -language:japanese$");
        assert_eq!(resolve_with_db(Some(&db), "女学生"), "female:schoolgirl$");

        assert_eq!(
            history_labels_with_db(
                Some(&db),
                r#"language:chinese$ -f:"big breasts$" female:schoolgirl ~tag:schoolgirl 中文 title:unknown"#
            ),
            json!([
                {"term":"language:chinese$","label":"中文"},
                {"term":"-f:\"big breasts$\"","label":"-巨乳"},
                {"term":"female:schoolgirl","label":"女学生"},
                {"term":"~tag:schoolgirl","label":"~女学生"},
                {"term":"中文","label":"中文"}
            ])
        );

        assert_eq!(
            jm_history_labels(r#"+全彩 -人妻 纯爱"#),
            json!([
                {"term":"+全彩","label":"+全彩","kind":"and"},
                {"term":"-人妻","label":"-人妻","kind":"not"},
                {"term":"纯爱","label":"纯爱","kind":"or"}
            ])
        );

        let to_jm = map_query_with_db(
            Some(&db),
            "eh",
            "jm",
            r#"female:schoolgirl$ language:chinese$ tag:chinese 漢語 ~female:"big breasts$" uploader:alice"#,
            r#"female:schoolgirl$ language:chinese$ tag:chinese 漢語 ~female:"big breasts$" uploader:alice"#,
            "",
        );
        assert_eq!(to_jm["query"], "+女学生 +巨乳");
        assert_eq!(to_jm["dropped"], json!(["uploader:alice"]));

        let nh_cn_to_jm = map_query_with_db(
            Some(&db),
            "nh",
            "jm",
            "tag:schoolgirl",
            "tag:schoolgirl",
            "cn",
        );
        assert_eq!(nh_cn_to_jm["query"], "+女学生");

        let eh_lang_to_nh = map_query_with_db(
            Some(&db),
            "eh",
            "nh",
            r#"female:schoolgirl$ language:chinese$ ~language:japanese$"#,
            r#"female:schoolgirl$ language:chinese$ ~language:japanese$"#,
            "",
        );
        assert_eq!(eh_lang_to_nh["query"], "female:schoolgirl$");
        assert_eq!(eh_lang_to_nh["countries"], "cn,jp");

        let jm_lang_to_nh = map_query_with_db(
            Some(&db),
            "jm",
            "nh",
            "+女学生 +英语 -人妻",
            "+女学生 +英语 -人妻",
            "",
        );
        assert_eq!(jm_lang_to_nh["query"], "女学生");
        assert_eq!(jm_lang_to_nh["countries"], "us");
        assert_eq!(jm_lang_to_nh["dropped"], json!(["-人妻"]));

        let from_jm = map_query_with_db(
            Some(&db),
            "jm",
            "eh",
            "+女学生 -中文 +全彩 纯爱",
            "+女学生 -中文 +全彩 纯爱",
            "",
        );
        assert_eq!(from_jm["query"], "女学生 全彩 纯爱");
        assert_eq!(from_jm["dropped"], json!(["-中文"]));
        assert_eq!(from_jm["mapped"], true);

        let from_jm_to_nh = map_query_with_db(
            Some(&db),
            "jm",
            "nh",
            "+女学生 -人妻 纯爱",
            "+女学生 -人妻 纯爱",
            "",
        );
        assert_eq!(from_jm_to_nh["query"], "女学生 纯爱");
        assert_eq!(from_jm_to_nh["dropped"], json!(["-人妻"]));

        let eh_to_ht = map_query_with_db(
            Some(&db),
            "eh",
            "ht",
            r#"female:schoolgirl$ language:chinese$ ~female:"big breasts$" uploader:alice"#,
            r#"female:schoolgirl$ language:chinese$ ~female:"big breasts$" uploader:alice"#,
            "",
        );
        assert_eq!(eh_to_ht["query"], r#"female:schoolgirl$ ~female:"big breasts$""#);
        assert_eq!(eh_to_ht["lang"], "chinese");
        assert_eq!(eh_to_ht["dropped"], json!(["uploader:alice"]));

        let nh_to_ht = map_query_with_db(
            Some(&db),
            "nh",
            "ht",
            "tag:schoolgirl",
            "tag:schoolgirl",
            "cn",
        );
        assert_eq!(nh_to_ht["query"], "female:schoolgirl$");
        assert_eq!(nh_to_ht["lang"], "chinese");
    }

    #[test]
    fn selects_tag_source_urls_and_handles_english_index() {
        assert_eq!(
            download_urls("ehpanda", "zh-CN"),
            &["https://github.com/EhPanda-Team/ehpanda-tag-database/releases/latest/download/zh-Hans.json"]
        );
        assert_eq!(
            download_urls("ehpanda", "zh-TW"),
            &["https://github.com/EhPanda-Team/ehpanda-tag-database/releases/latest/download/zh-Hant.json"]
        );
        assert_eq!(
            download_urls("ehpanda", "en"),
            &["https://github.com/EhPanda-Team/ehpanda-tag-database/releases/latest/download/en.json"]
        );
        assert_eq!(
            download_urls("ehtag", "zh-TW"),
            &[
                "https://raw.githubusercontent.com/EhTagTranslation/DatabaseReleases/master/db.text.json",
                "https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json",
            ]
        );

        let en_db = build(&json!({
            "data": [
                {"namespace": "female", "data": {"schoolgirl": {"name": ""}}}
            ]
        }))
        .unwrap();
        assert_eq!(en_db.entries.len(), 1);
        assert_eq!(translation(&en_db, "female", "schoolgirl"), None);
    }

    #[test]
    fn strips_raw_markdown_icons_and_links_from_translations() {
        let long_url = format!("https://p.sda1.dev/{}/1.jpg", "a".repeat(260));
        let db = build(&json!({
            "data": [
                {"namespace": "rows", "data": {
                    "parody": {"name": "![icon](https://example.com/p.png)原作"},
                    "empty": {"name": ""}
                }},
                {"namespace": "parody", "data": {
                    "genshin impact": {"name": "![icon](https://p.sda1.dev/5/d3c970768e4b7e4d63ead4e46f28aa03/1.jpg)原神"},
                    "girls frontline": {"name": "![icon](https://example.com/Girls'_Frontline_(CN).png) 少女前线"},
                    "hidden icon": {"name": "![icon](# \"https://example.com/a)b.jpg\")隐藏图标"},
                    "long icon": {"name": format!("![icon]({long_url})长链接作品")},
                    "linked": {"name": "[![icon](https://example.com/1.png)星穹铁道](https://example.com/hsr)"},
                    "html img": {"name": "<img src=\"https://example.com/a.png\"> 碧蓝档案"},
                    "middle icon": {"name": "前缀 ![icon](https://example.com/1.png) ![icon](https://example.com/2.png) 后缀"},
                    "icon only": {"name": "![icon](https://example.com/only.png)"},
                    "literal brackets": {"name": "[社团](别名)"},
                    "unclosed": {"name": "A![alt](unclosed"}
                }}
            ]
        }))
        .unwrap();

        assert_eq!(db.labels.get("parody").map(String::as_str), Some("原作"));
        assert!(!db.labels.contains_key("empty"));
        assert_eq!(translation(&db, "parody", "genshin impact"), Some("原神"));
        assert_eq!(translation(&db, "parody", "girls frontline"), Some("少女前线"));
        assert_eq!(translation(&db, "parody", "hidden icon"), Some("隐藏图标"));
        assert_eq!(translation(&db, "parody", "long icon"), Some("长链接作品"));
        assert_eq!(translation(&db, "parody", "linked"), Some("星穹铁道"));
        assert_eq!(translation(&db, "parody", "html img"), Some("碧蓝档案"));
        assert_eq!(translation(&db, "parody", "middle icon"), Some("前缀 后缀"));
        assert_eq!(translation(&db, "parody", "icon only"), None);
        assert_eq!(translation(&db, "parody", "literal brackets"), Some("[社团](别名)"));
        assert_eq!(translation(&db, "parody", "unclosed"), Some("A![alt](unclosed"));
        assert_eq!(
            resolve_with_db(Some(&db), "原神"),
            r#"parody:"genshin impact$""#
        );
        assert_eq!(
            history_labels_with_db(Some(&db), r#"parody:"genshin impact$""#),
            json!([{"term": r#"parody:"genshin impact$""#, "label": "原神"}])
        );
    }
}
