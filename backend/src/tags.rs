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
/// Only explicit EH tag syntax participates in dictionary lookup. A word being
/// present in the dictionary is never evidence that the user selected a tag.
pub(crate) fn is_search_tag(term: &str) -> bool {
    let rest = term.trim_start_matches(['~', '-', '+']);
    let bare = rest.strip_prefix("weak:").unwrap_or(rest);
    let Some((ns, value)) = bare.split_once(':') else {
        let unquoted = bare.trim_matches('"');
        return unquoted.len() > 1 && unquoted.ends_with('$');
    };
    !value.is_empty()
        && matches!(
            crate::utd::normalize_namespace(ns, "eh").as_str(),
            "language"
                | "artist"
                | "parody"
                | "character"
                | "group"
                | "cosplayer"
                | "location"
                | "female"
                | "male"
                | "mixed"
                | "other"
                | "reclass"
                | "tag"
                | "category"
                | "type"
        )
}

#[derive(Default)]
pub(crate) struct SearchParts {
    pub tags: Vec<String>,
    pub text: String,
}

impl SearchParts {
    pub fn combined(&self) -> String {
        let mut query = self.tags.join(" ");
        append_text(&mut query, &self.text);
        query
    }
}

pub(crate) fn append_text(query: &mut String, text: &str) {
    if !query.is_empty() && !text.is_empty() {
        query.push(' ');
    }
    query.push_str(text);
}

/// Remove each tag and one separator, copying the other slices verbatim (including
/// quotes, punctuation, repeated spaces and even unmatched quotes).
pub(crate) fn split_search(s: &str) -> SearchParts {
    let mut parts = SearchParts::default();
    let mut end = 0;
    let mut terms = token_regex().find_iter(s).peekable();
    while let Some(found) = terms.next() {
        let term = found.as_str();
        let operator = term.eq_ignore_ascii_case("OR")
            && !parts.tags.is_empty()
            && s[end..found.start()].trim().is_empty()
            && terms
                .peek()
                .is_some_and(|next| is_search_tag(next.as_str()));
        if !is_search_tag(term) && !operator {
            continue;
        }
        parts.text.push_str(&s[end..found.start()]);
        parts.tags.push(term.to_owned());
        end = found.end();
        if let Some(space) = s[end..].chars().next().filter(|c| c.is_whitespace()) {
            end += space.len_utf8();
        } else if parts.text.ends_with(char::is_whitespace) {
            parts.text.pop();
        }
    }
    parts.text.push_str(&s[end..]);
    if parts.text.trim().is_empty() {
        parts.text.clear();
    }
    parts
}

fn resolve_tags(
    parts: &mut SearchParts,
    utd: Option<&crate::utd::UtdService>,
    db: Option<&Dictionary>,
) {
    for term in &mut parts.tags {
        if term.eq_ignore_ascii_case("or") {
            continue;
        }
        let rest = term.trim_start_matches(['~', '-', '+']);
        let bare = rest.strip_prefix("weak:").unwrap_or(rest);
        let name = bare.replace('"', "");
        let name = name.trim_end_matches('$');
        let resolved = utd
            .and_then(|utd| {
                let res = utd.resolve("auto", "eh", name);
                (res.concepts.len() == 1).then(|| exact(&res.concepts[0].id))
            })
            .or_else(|| {
                if !chinese(name) {
                    return None;
                }
                resolve_unique(db, name).map(exact)
            });
        if let Some(key) = resolved {
            *term = format!("{}{key}", &term[..term.len() - bare.len()]);
        }
    }
}

/// The separate tag parameter denotes one tag, including when its name has spaces.
pub(crate) fn explicit_tag(raw: &str) -> String {
    let raw = raw.trim();
    let (ns, value) = raw.split_once(':').unwrap_or(("tag", raw));
    let value = value.trim_matches('"').trim_end_matches('$');
    exact(&format!("{ns}:{value}"))
}

pub(crate) fn search_parts(search: &str, tag: &str) -> SearchParts {
    let mut parts = split_search(if !tag.is_empty() && search == tag {
        ""
    } else {
        search
    });
    if !tag.trim().is_empty() {
        parts.tags.insert(0, explicit_tag(tag));
    }
    parts
}

pub(crate) async fn resolve_parts(app: &App, search: &str, tag: &str) -> SearchParts {
    let mut parts = search_parts(search, tag);
    if !parts.tags.is_empty() && search.encode_utf16().count() + tag.encode_utf16().count() <= 500 {
        let db = if !app.utd.is_loaded() && parts.tags.iter().any(|t| chinese(t)) {
            available(app).await
        } else {
            current(app)
        };
        resolve_tags(
            &mut parts,
            app.utd.is_loaded().then_some(app.utd.as_ref()),
            db.as_deref(),
        );
    }
    parts
}

pub(super) fn resolve_local(app: &App, s: &str) -> String {
    let mut parts = split_search(s);
    if !parts.tags.is_empty() && s.encode_utf16().count() <= 500 {
        let db = current(app);
        resolve_tags(
            &mut parts,
            app.utd.is_loaded().then_some(app.utd.as_ref()),
            db.as_deref(),
        );
    }
    parts.combined()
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
            let rest = term.trim_start_matches(['~', '-', '+']);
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
            let rest = term.trim_start_matches(['~', '-', '+']);
            let bare = rest.strip_prefix("weak:").unwrap_or(rest);
            if !is_search_tag(term) {
                return None;
            }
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
                        let ns = find_untyped_tag_namespace(d, &val)?;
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

pub(super) fn history_labels(app: &App, query: &str) -> Value {
    let db = current(app);
    history_labels_with_db(db.as_deref(), query)
}

pub(super) fn translate_gallery(app: &App, gallery: &mut Value) {
    translate_provider_gallery(app, "eh", gallery, false);
}

pub(super) fn translate_provider_gallery(
    app: &App,
    site: &str,
    gallery: &mut Value,
    resolve_untyped_ns: bool,
) {
    let db = current(app);
    let has_utd = app.utd.is_loaded();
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
        if !has_utd && db.is_none() {
            continue;
        }
        for tag in group["tags"].as_array_mut().into_iter().flatten() {
            let name = string(&tag["name"]).to_owned();
            if has_utd
                && let Some(label) = app.utd.translate_tag(site, &ns, &name, lang)
            {
                tag["translation"] = json!(label);
                if resolve_untyped_ns
                    && ns == "tag"
                    && let Some(resolved_ns) = app.utd.find_untyped_tag_namespace(&name)
                {
                    tag["ns"] = json!(resolved_ns);
                }
                continue;
            }
            let Some(db) = db.as_deref() else {
                continue;
            };
            if ns == "tag" {
                let order = if resolve_untyped_ns {
                    ["female", "male", "mixed", "other", "cosplayer", "location"]
                } else {
                    ["other", "mixed", "female", "male", "cosplayer", "location"]
                };
                for candidate in order {
                    if let Some(label) = translation(db, candidate, &name) {
                        tag["translation"] = json!(label);
                        if resolve_untyped_ns {
                            tag["ns"] = json!(candidate);
                        }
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

fn find_untyped_tag_namespace(db: &Dictionary, name: &str) -> Option<&'static str> {
    ["female", "male", "mixed", "other", "cosplayer", "location"]
        .into_iter()
        .find(|ns| translation(db, ns, name).is_some())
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
    fn resolve_local_and_history_labels_cover_standard_and_untyped_tags() {
        let db = sample_db();
        let mut parts = split_search("中文   女学生 -语言:日语 female:女学生");
        resolve_tags(&mut parts, None, Some(&db));
        assert_eq!(parts.combined(), "-language:japanese$ female:schoolgirl$ 中文   女学生");
        assert_eq!(split_search("  Blue   Sky  ").combined(), "  Blue   Sky  ");
        assert_eq!(split_search("A  artist:Alice$ B").combined(), "artist:Alice$ A  B");
        assert_eq!(split_search("Blue OR Sky").combined(), "Blue OR Sky");
        assert_eq!(split_search("artist:A$ OR  Sky").text, "OR  Sky");
        assert_eq!(split_search("artist:A$ OR artist:B$").tags, ["artist:A$", "OR", "artist:B$"]);
        assert_eq!(split_search("title:Sky$  $ 中文").text, "title:Sky$  $ 中文");

        assert_eq!(
            history_labels_with_db(
                Some(&db),
                r#"language:chinese$ -f:"big breasts$" female:schoolgirl ~tag:schoolgirl 中文 title:unknown"#
            ),
            json!([
                {"term":"language:chinese$","label":"中文"},
                {"term":"-f:\"big breasts$\"","label":"-巨乳"},
                {"term":"female:schoolgirl","label":"女学生"},
                {"term":"~tag:schoolgirl","label":"~女学生"}
            ])
        );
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
        let mut parts = split_search("parody:原神");
        resolve_tags(&mut parts, None, Some(&db));
        assert_eq!(
            parts.combined(),
            r#"parody:"genshin impact$""#
        );
        assert_eq!(
            history_labels_with_db(Some(&db), r#"parody:"genshin impact$""#),
            json!([{"term": r#"parody:"genshin impact$""#, "label": "原神"}])
        );
    }
}
