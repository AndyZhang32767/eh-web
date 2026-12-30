use super::*;
use futures_util::{StreamExt, stream};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    time::Duration,
};
use uuid::Uuid;

const OWNER: &str = ".eh-web-download";
fn job_db(dir: &Path) -> PathBuf {
    dir.join("downloads.json")
}
pub(super) fn load(dir: &Path) -> Result<Vec<Value>> {
    let Value::Array(mut jobs) = read(&job_db(dir), json!([]))? else {
        return Err(error(500, "无法读取下载任务"));
    };
    let mut changed = false;
    for job in &mut jobs {
        if matches!(string(&job["status"]), "downloading" | "pausing") {
            job["status"] = json!("paused");
            changed = true;
        }
        if sync_job_names(job) {
            changed = true;
        }
    }
    if changed {
        save(&job_db(dir), &jobs)?;
    }
    Ok(jobs)
}
fn edit<T>(app: &App, f: impl FnOnce(&mut Vec<Value>) -> Result<T>) -> Result<T> {
    let mut current = app.jobs.lock().unwrap();
    let mut next = current.clone();
    let result = f(&mut next)?;
    if *current != next {
        save(&job_db(&app.dir), &next)?;
        *current = next;
    }
    Ok(result)
}
fn public(job: &Value) -> Value {
    let display = display_title(job);
    json!({"id":job["id"],"site":job["site"],"gid":job["gid"],"token":job["token"],"title":display,"displayTitle":display,
        "matchName":job_match_name(job),"folder":job["folder"],"total":job["total"],"completed":job["completed"],"status":job["status"],"error":job["error"]})
}
pub(super) fn list(app: &App) -> Value {
    Value::Array(
        app.jobs
            .lock()
            .unwrap()
            .iter()
            .rev()
            .map(public)
            .collect(),
    )
}
fn removable(job: &Value) -> bool {
    matches!(string(&job["status"]), "completed" | "paused" | "error")
}
pub(super) fn clear(app: &App, id: Option<&str>) -> Result<Value> {
    edit(app, |jobs| {
        if let Some(id) = id {
            let row = jobs
                .iter()
                .find(|j| j["id"] == id)
                .ok_or_else(|| error(404, "找不到下载任务"))?;
            if !removable(row) {
                return Err(error(409, "请先暂停或等待下载完成"));
            }
        }
        let count = jobs.len();
        jobs.retain(|j| !removable(j) || id.is_some_and(|id| j["id"] != id));
        Ok(json!({"removed":count-jobs.len()}))
    })
}
fn canonical(path: &Path) -> io::Result<PathBuf> {
    let value = fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        let parsed = value.to_string_lossy();
        if let Some(unc) = parsed.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{unc}")));
        }
        if let Some(drive) = parsed.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(drive));
        }
    }
    Ok(value)
}
pub(super) fn settings(app: &App, local: bool, body: &Value) -> Result<Value> {
    if !local {
        return Err(error(403, "请在服务所在电脑设置下载位置"));
    }
    let directory = if let Some(dir) = body.get("directory").filter(|v| !v.is_null() && **v != "") {
        let path = Path::new(string(dir));
        if !path.is_absolute() || string(dir).contains('\0') {
            return Err(error(400, "请选择已存在的绝对路径"));
        }
        let invalid = || error(400, "下载目录不存在或无法写入");
        let path = canonical(path).map_err(|_| invalid())?;
        tempfile::NamedTempFile::new_in(&path).map_err(|_| invalid())?;
        Some(path)
    } else {
        None
    };
    let result = app.update(|cfg| {
        let mut value = cfg["downloads"].clone();
        for key in ["enabled", "concurrency", "resolution", "ascending"] {
            if let Some(v) = body.get(key) {
                value[key] = v.clone();
            }
        }
        if value["enabled"].as_bool().is_none()
            || value["ascending"].as_bool().is_none()
            || !value["concurrency"]
                .as_u64()
                .is_some_and(|v| (1..=50).contains(&v))
            || width(value["resolution"].as_u64()).is_none()
        {
            return Err(error(400, "下载设置无效"));
        }
        if let Some(dir) = directory {
            cfg["downloadDirectory"] = json!(dir);
        }
        cfg["downloads"] = value.clone();
        value["directory"] = cfg["downloadDirectory"].clone();
        Ok(value)
    })?;
    if result["enabled"] == false {
        edit(app, |jobs| {
            for job in jobs.iter_mut().filter(|job| job["status"] == "downloading") {
                job["status"] = json!("pausing");
            }
            Ok(())
        })?;
    }
    app.queue.notify_one();
    Ok(result)
}
fn is_multi_chapter_job(job: &Value) -> bool {
    job["multiChapter"] == true || job["jmAlbum"] == true
}

pub(super) fn enqueue(app: &App, site: &str, body: &Value) -> Result<Value> {
    let cfg = app.config();
    if cfg["downloads"]["enabled"] != true {
        return Err(error(409, "下载功能已停用"));
    }
    let root = string(&cfg["downloadDirectory"]);
    if root.is_empty() {
        return Err(error(409, "请先在电脑端的「管理 → 下载设置」选择下载位置"));
    }
    let (gid, token) = (string(&body["gid"]), string(&body["token"]));
    if !app.providers.valid_gallery(site, gid, token) {
        return Err(error(400, "画廊编号无效"));
    }
    let download_caps = app.providers.capabilities(site).map(|c| c.download);
    let multi_chapter = download_caps.as_ref().is_some_and(|d| d.multi_chapter);
    let token_is_chapter_or_gid = download_caps
        .as_ref()
        .is_some_and(|d| d.token_is_chapter_or_gid);
    let overwrite = body["overwrite"] == true;
    let row = edit(app, |jobs| {
        if let Some(row) = jobs.iter_mut().find(|j| {
            j["site"] == site
                && j["gid"] == gid
                && if multi_chapter {
                    is_multi_chapter_job(j)
                } else {
                    j["token"] == token
                }
        }) {
            if overwrite && matches!(string(&row["status"]), "completed" | "paused" | "error") {
                row["status"] = json!("queued");
                row["error"] = Value::Null;
                row["reset"] = json!(true);
                row["sha256"] = Value::Null;
                row["completed"] = json!(0);
                if let Some(t) = body["title"].as_str().filter(|t| !t.is_empty()) {
                    let display: String = t.chars().take(500).collect();
                    row["title"] = json!(display);
                    row["displayTitle"] = json!(display);
                    row["matchName"] = json!(sanitize_windows_name(&display));
                }
            }
            return Ok(public(row));
        }
        let title: String = body["title"]
            .as_str()
            .map(|t| t.chars().take(500).collect())
            .unwrap_or_else(|| format!("画廊 {gid}"));
        let match_name = sanitize_windows_name(&title);
        let token = if multi_chapter && token_is_chapter_or_gid {
            gid
        } else {
            token
        };
        let job = json!({"id":Uuid::new_v4().to_string(),"site":site,"gid":gid,"token":token,"root":root,"title":title,"displayTitle":title,"matchName":match_name,"multiChapter":multi_chapter,
            "folder":"","total":0,"completed":0,"status":"queued","error":null,"reset":false,"sha256":null});
        let row = public(&job);
        jobs.push(job);
        Ok(row)
    })?;
    app.queue.notify_one();
    Ok(row)
}
fn find<'a>(jobs: &'a mut [Value], id: &str) -> Result<&'a mut Value> {
    jobs.iter_mut()
        .find(|j| j["id"] == id)
        .ok_or_else(|| error(404, "找不到下载任务"))
}
pub(super) fn change(app: &App, id: &str, action: &str) -> Result<Value> {
    if action == "remove" {
        return clear(app, Some(id));
    }
    let enabled = app.config()["downloads"]["enabled"] == true;
    let row = edit(app, |jobs| {
        let job = find(jobs, id)?;
        match (action, string(&job["status"])) {
            ("pause", "queued") => job["status"] = json!("paused"),
            ("pause", "downloading") => job["status"] = json!("pausing"),
            ("resume", "paused" | "error") | ("restart", "paused" | "error" | "completed") => {
                if !enabled {
                    return Err(error(409, "下载功能已停用"));
                }
                job["status"] = json!("queued");
                job["error"] = Value::Null;
                let reset = action == "restart" || job["reset"] == true;
                job["reset"] = json!(reset);
                if reset {
                    job["sha256"] = Value::Null;
                    job["completed"] = json!(0);
                }
            }
            _ => return Err(error(409, "当前任务状态无法执行此操作")),
        }
        Ok(public(job))
    })?;
    app.queue.notify_one();
    Ok(row)
}
fn patch(app: &App, id: &str, patch: Value) -> Result<()> {
    edit(app, |jobs| {
        merge(find(jobs, id)?, patch);
        Ok(())
    })
}
fn active(app: &App, id: &str) -> bool {
    app.jobs
        .lock()
        .unwrap()
        .iter()
        .any(|job| job["id"] == id && job["status"] == "downloading")
}
fn is_windows_illegal(c: char) -> bool {
    c.is_control() || "<>:\"/\\|?*".contains(c)
}

fn is_windows_reserved_name(value: &str) -> bool {
    matches(
        r"(?i)^(con|conin\$|conout\$|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³])(?:[ .]|$)",
        value,
    )
}

fn has_valid_filename_char(raw: &str) -> bool {
    raw.chars()
        .any(|c| !is_windows_illegal(c) && !c.is_whitespace() && c != '.')
}

fn sanitize_windows_name(raw: &str) -> String {
    if !has_valid_filename_char(raw) {
        return String::new();
    }
    let cleaned: String = raw
        .chars()
        .map(|c| if is_windows_illegal(c) { '_' } else { c })
        .collect();
    let mut value = cleaned.trim().trim_end_matches([' ', '.']).to_owned();
    if is_windows_reserved_name(&value) {
        value.insert(0, '_');
        value.truncate(value.trim_end_matches([' ', '.']).len());
    }
    value
}

pub(crate) fn strip_duplicate_suffix(name: &str) -> &str {
    let Some(rest) = name.strip_suffix(')') else {
        return name;
    };
    let Some((prefix, num)) = rest.rsplit_once(" (") else {
        return name;
    };
    if !prefix.is_empty()
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
        && num.parse::<u32>().is_ok_and(|n| (2..=1000).contains(&n))
    {
        prefix
    } else {
        name
    }
}

fn display_title(job: &Value) -> &str {
    let display = string(&job["displayTitle"]);
    if !display.is_empty() {
        return display;
    }
    let title = string(&job["title"]);
    if !title.is_empty() {
        return title;
    }
    string(&job["folder"])
}

fn job_match_name(job: &Value) -> String {
    let stored = string(&job["matchName"]);
    if !stored.is_empty() {
        return stored.to_owned();
    }
    let from_display = sanitize_windows_name(display_title(job));
    if !from_display.is_empty() {
        return from_display;
    }
    sanitize_windows_name(string(&job["folder"]))
}

fn sync_job_names(job: &mut Value) -> bool {
    let mut changed = false;
    let display = display_title(job).to_owned();
    if !display.is_empty() {
        if string(&job["displayTitle"]) != display {
            job["displayTitle"] = json!(display);
            changed = true;
        }
        if string(&job["title"]) != display {
            job["title"] = json!(display);
            changed = true;
        }
    }
    if string(&job["matchName"]).is_empty() {
        let computed = {
            let from_display = sanitize_windows_name(&display);
            if !from_display.is_empty() {
                from_display
            } else {
                sanitize_windows_name(string(&job["folder"]))
            }
        };
        if !computed.is_empty() {
            job["matchName"] = json!(computed);
            changed = true;
        }
    }
    changed
}

fn folder_name(root: &Path, title: &str, fallback: &str, reserve: usize) -> String {
    if !has_valid_filename_char(title) {
        return fallback.to_owned();
    }
    let cleaned: String = title
        .chars()
        .map(|c| if is_windows_illegal(c) { '_' } else { c })
        .collect();
    // Reserve space within Windows MAX_PATH (259 UTF-16 code units excluding NUL)
    // for '\', duplicate suffix " (1000)", and child filenames like "\.eh-web-download" / "\00000001.jpeg".
    let root_utf16 = root.to_string_lossy().encode_utf16().count();
    let max_utf16 = 259usize.saturating_sub(root_utf16 + reserve).clamp(16, 180);
    let mut value = String::new();
    let mut utf16 = 0usize;
    for c in cleaned.trim().chars() {
        let next_utf16 = utf16 + c.len_utf16();
        if next_utf16 > max_utf16 || value.len() + c.len_utf8() > 230 {
            break;
        }
        value.push(c);
        utf16 = next_utf16;
    }
    value.truncate(value.trim_end_matches([' ', '.']).len());
    if is_windows_reserved_name(&value) {
        value.insert(0, '_');
        while value.encode_utf16().count() > max_utf16 || value.len() > 230 {
            value.pop();
        }
        value.truncate(value.trim_end_matches([' ', '.']).len());
    }
    if value.is_empty() {
        fallback.to_owned()
    } else {
        value
    }
}
fn exists(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
fn owned(root: &Path, name: &str, id: &str) -> Result<Option<PathBuf>> {
    use std::path::Component;
    let mut components = Path::new(name).components();
    if !matches!(components.next(),Some(Component::Normal(v)) if v==name)
        || components.next().is_some()
        || name.contains(['/', '\\', ':'])
    {
        return Err(error(409, "下载文件夹无效"));
    }
    let folder = root.join(name);
    let Some(metadata) = exists(&folder)? else {
        return Ok(None);
    };
    let marker = folder.join(OWNER);
    if !metadata.is_dir()
        || canonical(&folder)? != folder
        || !exists(&marker)?.is_some_and(|m| m.is_file())
        || fs::read_to_string(marker)? != id
    {
        return Err(error(409, "文件夹已被替换或不属于此下载任务"));
    }
    Ok(Some(folder))
}
fn create_folder(folder: &Path, id: &str) -> io::Result<()> {
    fs::create_dir(folder)?;
    let marker = folder.join(OWNER);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(marker)?
        .write_all(id.as_bytes())
}
fn prepare(app: &App, job: &Value, root: &Path, title: &str, multi: bool) -> Result<PathBuf> {
    let id = string(&job["id"]);
    let name = string(&job["folder"]);
    if name.is_empty() {
        let reserve = if multi { 76 } else { 36 };
        let base = folder_name(
            root,
            title,
            &format!("画廊 {}", job["gid"].as_str().unwrap_or_default()),
            reserve,
        );
        for index in 1..=1000 {
            let name = if index == 1 {
                base.clone()
            } else {
                format!("{base} ({index})")
            };
            let directory = root.join(&name);
            match create_folder(&directory, id) {
                Ok(()) => {
                    patch(app, id, json!({"folder":name,"reset":false}))?;
                    return Ok(directory);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        return Err(error(409, "同名下载文件夹过多"));
    }
    let folder = root.join(name);
    if job["reset"] == true {
        if Uuid::parse_str(id).is_err() {
            return Err(error(409, "下载任务编号无效"));
        }
        let trash_name = format!(".eh-web-restart-{id}");
        let backup = owned(root, &trash_name, id)?;
        match owned(root, name, id) {
            Ok(Some(original)) => {
                if backup.is_none() {
                    fs::rename(&original, root.join(&trash_name))?;
                }
                create_folder(&folder, id)?;
            }
            Ok(None) => {
                create_folder(&folder, id)?;
            }
            Err(_) => {
                if let Some(meta) = exists(&folder)? {
                    if meta.is_dir() && canonical(&folder).ok().as_deref() == Some(folder.as_path()) {
                        fs::remove_dir_all(&folder)?;
                    } else if meta.is_file() {
                        fs::remove_file(&folder)?;
                    } else {
                        return Err(error(409, "下载文件夹异常，无法覆盖"));
                    }
                }
                create_folder(&folder, id)?;
            }
        }
        patch(app, id, json!({"completed":0,"reset":false,"sha256":null}))?;
        if let Some(trash) = owned(root, &trash_name, id)? {
            fs::remove_dir_all(trash)?;
        }
    } else {
        let original = owned(root, name, id)?;
        if original.is_none() {
            create_folder(&folder, id)?;
            patch(app, id, json!({"completed":0,"sha256":null}))?;
        }
    }
    Ok(folder)
}
fn has_page(file: &Path, page: u64) -> Result<bool> {
    match exists(file)? {
        Some(m) if m.is_file() && m.len() > 0 => Ok(true),
        Some(_) => Err(error(409, format!("第 {page} 页的本地文件异常"))),
        None => Ok(false),
    }
}
async fn fetch_page(
    app: &App,
    job: &Value,
    page: u64,
    token: &str,
    width: u32,
    folder: &str,
    cache_title: &str,
    cache_chapter: Option<&str>,
) -> Result<Option<tempfile::NamedTempFile>> {
    let (id, site, gid) = (
        string(&job["id"]),
        string(&job["site"]),
        string(&job["gid"]),
    );
    if !cache_title.is_empty() && active(app, id) {
        let app_c = app.clone();
        let t_c = cache_title.to_owned();
        let ch_c = cache_chapter.map(str::to_owned);
        if let Ok(Some((bytes, _))) = tokio::task::spawn_blocking(move || {
            cache::read_page(&app_c, &t_c, ch_c.as_deref(), page)
        })
        .await
        {
            let root = Path::new(string(&job["root"]));
            let folder_path =
                owned(root, folder, id)?.ok_or_else(|| error(409, "下载文件夹已移动"))?;
            if let Ok(staged) = images::stage_from_bytes(app, bytes, width, &folder_path).await {
                return Ok(Some(staged));
            }
        }
    }
    let mut skip = String::new();
    let mut tried = std::collections::HashSet::new();
    let mut last = error(502, "图片下载失败");
    for attempt in 1..=5 {
        if !active(app, id) {
            return Ok(None);
        }
        let mut phase = "画廊页面";
        let result = async {
            let mut page_query = Query::new();
            if !skip.is_empty() {
                page_query.insert("nl".into(), skip.clone());
            }
            if width > 0 {
                page_query.insert("width".into(), width.to_string());
            }
            let page_info = app
                .providers
                .page(app, site, gid, token, &page.to_string(), &page_query)
                .await?;
            if !active(app, id) {
                return Ok(None);
            }
            let key = page_info.reload_token.as_deref().unwrap_or_default();
            skip = if !key.is_empty() && tried.insert(key.to_owned()) {
                key.to_owned()
            } else {
                String::new()
            };
            phase = "图片节点";
            let src = page_info.download_url();
            if matches(r"(?i)(?:^|[/-])509\.(?:gif|png|jpe?g)(?:\?|$)", src) {
                return Err(error(509, "站点图片配额不足"));
            }
            let reply = providers::eh::client::image(app, src, page_info.referer.as_deref(), 30).await?;
            let root = Path::new(string(&job["root"]));
            let folder = owned(root, folder, id)?.ok_or_else(|| error(409, "下载文件夹已移动"))?;
            let descramble = page_info.descramble_segments;
            images::stage_with_descramble(app, reply, width, descramble, &folder)
                .await
                .map(Some)
        }
        .await;
        match result {
            Ok(output) => return Ok(output),
            Err(e) => {
                let stop = matches!(e.0, 409 | 429 | 509)
                    || (phase == "画廊页面" && matches!(e.0, 401 | 403 | 404));
                last = error(e.0, format!("第 {page} 页 · {phase}：{}", e.1));
                if stop {
                    break;
                }
            }
        }
        if attempt < 5 && active(app, id) {
            tokio::time::sleep(Duration::from_millis(300 * attempt)).await;
        }
    }
    if active(app, id) { Err(last) } else { Ok(None) }
}
fn commit_page(
    app: &App,
    id: &str,
    root: &Path,
    folder: &str,
    chapter: Option<(&str, &str)>,
    path: &Path,
    staged: tempfile::NamedTempFile,
) -> Result<()> {
    edit(app, |jobs| {
        let row = find(jobs, id)?;
        if row["status"] != "downloading" {
            return Ok(());
        }
        output_directory(root, folder, id, chapter)?;
        staged.persist_noclobber(path).map_err(|e| e.error)?;
        row["completed"] = json!(row["completed"].as_u64().unwrap_or(0) + 1);
        Ok(())
    })
}
fn output_directory(
    root: &Path,
    folder: &str,
    id: &str,
    chapter: Option<(&str, &str)>,
) -> Result<PathBuf> {
    let album = owned(root, folder, id)?.ok_or_else(|| error(409, "下载文件夹已移动"))?;
    match chapter {
        Some((name, token)) => owned(&album, name, &format!("{id}:{token}"))?
            .ok_or_else(|| error(409, "章节文件夹已移动")),
        None => Ok(album),
    }
}

fn chapter_folder_name(
    album: &Path,
    chapter: &Value,
    used: &mut std::collections::HashSet<String>,
) -> String {
    let fallback = format!("第{}话", string(&chapter["sort"]));
    let base = folder_name(album, string(&chapter["name"]), &fallback, 43);
    let mut name = base.clone();
    for index in 1.. {
        if used.insert(name.to_lowercase()) {
            break;
        }
        let token = string(&chapter["id"]);
        name = if index == 1 {
            format!("{base} ({token})")
        } else {
            format!("{base} ({token}-{index})")
        };
    }
    name
}
fn collect_tokens(gallery: &Value, tokens: &mut HashMap<u64, String>) {
    for thumb in gallery["thumbs"].as_array().into_iter().flatten() {
        if let (Some(page), Some(token)) = (thumb["page"].as_u64(), thumb["ptoken"].as_str()) {
            tokens.insert(page, token.to_owned());
        }
    }
}
async fn run(app: &App, job: &Value) -> Result<()> {
    let (id, site, gid, token) = (
        string(&job["id"]),
        string(&job["site"]),
        string(&job["gid"]),
        string(&job["token"]),
    );
    let root = Path::new(string(&job["root"]));
    if canonical(root).ok().as_deref() != Some(root) || !root.is_dir() {
        return Err(error(409, "下载位置已变更，请恢复原目录"));
    }
    let gallery = app
        .providers
        .gallery(app, site, gid, token, 0)
        .await?
        .into_wire_value();
    if !active(app, id) {
        return Ok(());
    }
    let multi_chapter = app
        .providers
        .capabilities(site)
        .is_some_and(|c| c.download.multi_chapter);
    let title = string(&gallery["title"]);
    let chapters = gallery["chapters"]
        .as_array()
        .filter(|chapters| multi_chapter && chapters.len() > 1);
    let active_chapter = string(&gallery["activeChapter"]);
    let gallery_pages = gallery["pages"].as_u64().unwrap_or(0);
    let mut chapter_pages = Vec::new();
    if let Some(chapters) = chapters {
        let mut counts = stream::iter(chapters.clone())
            .map(|chapter| async move {
                let token = string(&chapter["id"]);
                let name = string(&chapter["name"]);
                let inline_pages = chapter["pages"].as_u64().filter(|&p| p > 0);
                let pages = if let Some(p) = inline_pages {
                    Ok(p)
                } else if token == active_chapter && gallery_pages > 0 {
                    Ok(gallery_pages)
                } else {
                    app.providers.chapter_page_count(app, site, token).await
                };
                match pages {
                    Ok(pages) if pages > 0 => Ok(pages),
                    Ok(_) => Err(error(502, format!("{name}没有可下载的页面"))),
                    Err(e) => Err(error(e.0, format!("{name}：{}", e.1))),
                }
            })
            .buffered(3);
        while let Some(pages) = counts.next().await {
            if !active(app, id) {
                return Ok(());
            }
            chapter_pages.push(pages?);
        }
    }
    let total = if chapters.is_some() {
        chapter_pages.iter().sum()
    } else {
        gallery_pages
    };
    if total == 0 {
        return Err(error(502, "画廊没有可下载的页面"));
    }
    let directory = prepare(app, job, root, title, chapters.is_some())?;
    let folder = directory
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or_else(|| error(409, "下载文件夹无效"))?;
    patch(
        app,
        id,
        json!({
            "title": title,
            "displayTitle": title,
            "matchName": sanitize_windows_name(title),
            "total": total,
            "completed": 0
        }),
    )?;
    if let Some(chapters) = chapters {
        let mut used = std::collections::HashSet::new();
        for (chapter, pages) in chapters.iter().zip(chapter_pages) {
            if !active(app, id) {
                return Ok(());
            }
            let token = string(&chapter["id"]);
            let name = chapter_folder_name(&directory, chapter, &mut used);
            let album = output_directory(root, folder, id, None)?;
            let owner = format!("{id}:{token}");
            if owned(&album, &name, &owner)?.is_none() {
                create_folder(&album.join(&name), &owner)?;
            }
            let cache_ch = {
                let n = string(&chapter["name"]).trim();
                if !n.is_empty() {
                    n.to_owned()
                } else {
                    let s = string(&chapter["sort"]).trim();
                    if !s.is_empty() {
                        format!("第{s}话")
                    } else {
                        token.to_owned()
                    }
                }
            };
            let legacy = !is_multi_chapter_job(job) && token == active_chapter;
            download_pages(
                app,
                job,
                folder,
                Some((&name, token)),
                pages,
                &gallery,
                legacy,
                title,
                Some(cache_ch.as_str()),
            )
            .await
            .map_err(|e| {
                error(
                    e.0,
                    format!("{}：{}", chapter["name"].as_str().unwrap_or_default(), e.1),
                )
            })?;
        }
    } else {
        let single_cache_ch = if multi_chapter {
            let first = gallery["chapters"].as_array().and_then(|arr| arr.first());
            let name = first.map(|c| string(&c["name"]).trim()).unwrap_or("");
            if !name.is_empty() {
                Some(name.to_owned())
            } else {
                let sort = first.map(|c| string(&c["sort"]).trim()).unwrap_or("");
                if !sort.is_empty() {
                    Some(format!("第{sort}话"))
                } else if !active_chapter.is_empty() {
                    Some(active_chapter.to_owned())
                } else {
                    Some(gid.to_owned())
                }
            }
        } else {
            None
        };
        download_pages(
            app,
            job,
            folder,
            None,
            total,
            &gallery,
            false,
            title,
            single_cache_ch.as_deref(),
        )
        .await?;
    }
    if active(app, id) {
        let dir_for_hash = directory.clone();
        let (digest, _) = tokio::task::spawn_blocking(move || compute_folder_sha256(&dir_for_hash))
            .await
            .map_err(|_| error(500, "计算下载校验值失败"))??;
        patch(app, id, json!({"sha256": digest}))?;
    }
    Ok(())
}

async fn download_pages(
    app: &App,
    job: &Value,
    folder: &str,
    chapter: Option<(&str, &str)>,
    total: u64,
    gallery: &Value,
    migrate_flat_pages: bool,
    cache_title: &str,
    cache_chapter: Option<&str>,
) -> Result<()> {
    let (id, site, gid, token) = (
        string(&job["id"]),
        string(&job["site"]),
        string(&job["gid"]),
        string(&job["token"]),
    );
    let root = Path::new(string(&job["root"]));
    let directory = output_directory(root, folder, id, chapter)?;
    let mut completed = 0;
    let mut pending = Vec::new();
    for page in 1..=total {
        if !active(app, id) {
            return Ok(());
        }
        let path = directory.join(format!("{page:08}.jpeg"));
        if has_page(&path, page)? {
            completed += 1;
            continue;
        }
        let old = directory.join(format!("{page}.jpeg"));
        if old != path && has_page(&old, page)? {
            output_directory(root, folder, id, chapter)?;
            fs::rename(old, path)?;
            completed += 1;
            continue;
        }
        if migrate_flat_pages {
            let album = output_directory(root, folder, id, None)?;
            for legacy in [
                album.join(format!("{page:08}.jpeg")),
                album.join(format!("{page}.jpeg")),
            ] {
                if has_page(&legacy, page)? {
                    output_directory(root, folder, id, chapter)?;
                    fs::rename(legacy, &path)?;
                    completed += 1;
                    break;
                }
            }
            if has_page(&path, page)? {
                continue;
            }
        }
        pending.push((page, path));
    }
    edit(app, |jobs| {
        let row = find(jobs, id)?;
        row["completed"] = json!(row["completed"].as_u64().unwrap_or(0) + completed);
        Ok(())
    })?;
    let mut tokens = HashMap::new();
    if chapter.is_none() {
        collect_tokens(gallery, &mut tokens);
    }
    let mut index = 0;
    let details = gallery["detailPageCount"].as_u64().unwrap_or(1);
    let settings = app.config()["downloads"].clone();
    let concurrency = settings["concurrency"].as_u64().unwrap_or(3).clamp(1, 50) as usize;
    let width = width(settings["resolution"].as_u64()).unwrap_or(0);
    let ordered = settings["ascending"] == true;
    for batch in pending.chunks(concurrency) {
        if !active(app, id) {
            return Ok(());
        }
        for (page, _) in batch {
            if chapter.is_some() {
                break;
            }
            while !tokens.contains_key(page) && index + 1 < details {
                index += 1;
                let result = app
                    .providers
                    .gallery(app, site, gid, token, index)
                    .await?
                    .into_wire_value();
                if !active(app, id) {
                    return Ok(());
                }
                collect_tokens(&result, &mut tokens);
            }
            if !tokens.contains_key(page) {
                return Err(error(502, format!("找不到第 {page} 页")));
            }
        }
        let work = stream::iter(batch.iter().map(|(page, path)| {
            let token = chapter.map_or_else(|| tokens[page].as_str(), |(_, token)| token);
            async move {
                (
                    path,
                    fetch_page(
                        app,
                        job,
                        *page,
                        token,
                        width,
                        folder,
                        cache_title,
                        cache_chapter,
                    )
                    .await,
                )
            }
        }));
        let mut outcomes: std::pin::Pin<Box<dyn futures_util::Stream<Item = (_, _)> + Send + '_>> =
            if ordered {
                Box::pin(work.buffered(concurrency))
            } else {
                Box::pin(work.buffer_unordered(concurrency))
            };
        let mut failure = None;
        while let Some((path, result)) = outcomes.next().await {
            if !active(app, id) {
                return Ok(());
            }
            let result = result.and_then(|picture| {
                if let Some(picture) = picture {
                    if failure.is_none() || !ordered {
                        commit_page(app, id, root, folder, chapter, path, picture)
                    } else {
                        Ok(())
                    }
                } else {
                    Ok(())
                }
            });
            if let Err(e) = result
                && failure.is_none()
            {
                failure = Some(e);
            }
        }
        if let Some(e) = failure {
            return Err(e);
        }
    }
    Ok(())
}
pub(crate) fn normalize_title(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub(crate) fn match_key(raw: &str) -> String {
    let sanitized = sanitize_windows_name(raw);
    if sanitized.is_empty() {
        String::new()
    } else {
        normalize_title(&sanitized)
    }
}

pub(crate) fn legacy_space_match_key(raw: &str) -> String {
    if !has_valid_filename_char(raw) {
        return String::new();
    }
    let cleaned: String = raw
        .chars()
        .map(|c| if is_windows_illegal(c) { ' ' } else { c })
        .collect();
    normalize_title(cleaned.trim().trim_end_matches([' ', '.']))
}

fn job_matches_title(job: &Value, raw_title: &str) -> bool {
    if raw_title.trim().is_empty() {
        return false;
    }
    let target_key = match_key(raw_title);
    let target_norm = normalize_title(raw_title);
    let display = display_title(job);
    let stored_match = job_match_name(job);
    let folder = string(&job["folder"]);
    let folder_base = strip_duplicate_suffix(folder);

    if !target_norm.is_empty() && normalize_title(display) == target_norm {
        return true;
    }
    if !target_key.is_empty()
        && [
            match_key(&stored_match),
            match_key(display),
            match_key(folder),
            match_key(folder_base),
        ]
        .into_iter()
        .any(|k| !k.is_empty() && k == target_key)
    {
        return true;
    }
    let root = string(&job["root"]);
    if !root.is_empty() && !folder.is_empty() {
        let root_path = Path::new(root);
        let folder_lower = folder.to_lowercase();
        let folder_base_lower = folder_base.to_lowercase();
        for reserve in [36usize, 76usize] {
            let expected = folder_name(root_path, raw_title, "", reserve).to_lowercase();
            if !expected.is_empty()
                && (expected == folder_lower || expected == folder_base_lower)
            {
                return true;
            }
        }
    }
    if !folder.is_empty() {
        let target_legacy = legacy_space_match_key(raw_title);
        if !target_legacy.is_empty()
            && (legacy_space_match_key(folder) == target_legacy
                || legacy_space_match_key(folder_base) == target_legacy)
        {
            return true;
        }
    }
    false
}

fn folder_matches_job(disk_folder: &str, root: &Path, job: &Value) -> bool {
    let existing_folder = string(&job["folder"]);
    if !existing_folder.is_empty() && existing_folder.eq_ignore_ascii_case(disk_folder) {
        return true;
    }
    let disk_base = strip_duplicate_suffix(disk_folder);
    let disk_key = match_key(disk_folder);
    let disk_base_key = match_key(disk_base);
    let stored_key = match_key(&job_match_name(job));
    let display = display_title(job);
    let display_key = match_key(display);
    if !disk_key.is_empty()
        && ((!stored_key.is_empty() && (stored_key == disk_key || stored_key == disk_base_key))
            || (!display_key.is_empty()
                && (display_key == disk_key || display_key == disk_base_key)))
    {
        return true;
    }
    if !display.is_empty() {
        for reserve in [36usize, 76usize] {
            let expected = folder_name(root, display, "", reserve);
            if !expected.is_empty()
                && (expected.eq_ignore_ascii_case(disk_folder)
                    || expected.eq_ignore_ascii_case(disk_base))
            {
                return true;
            }
        }
        let legacy_display = legacy_space_match_key(display);
        if !legacy_display.is_empty()
            && (legacy_space_match_key(disk_folder) == legacy_display
                || legacy_space_match_key(disk_base) == legacy_display)
        {
            return true;
        }
    }
    false
}

fn collect_downloaded_files(dir: &Path, prefix: &str, depth: u8, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let entries = fs::read_dir(dir)?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if meta.is_file() {
            out.push((rel, path));
        } else if meta.is_dir() && depth < 1 {
            collect_downloaded_files(&path, &rel, depth + 1, out)?;
        }
    }
    Ok(())
}

fn compute_folder_sha256(folder: &Path) -> Result<(String, usize)> {
    let mut files = Vec::new();
    collect_downloaded_files(folder, "", 0, &mut files)?;
    if files.is_empty() {
        return Err(error(404, "下载目录中未找到已下载图片"));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    for (rel, path) in &files {
        let mut file = fs::File::open(path)?;
        let len = file.metadata()?.len();
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update(len.to_le_bytes());
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
    }
    Ok((hex::encode(hasher.finalize()), files.len()))
}

fn chapter_page_counts(folder: &Path, job_id: &str) -> HashMap<String, u64> {
    let mut result = HashMap::new();
    let prefix = format!("{job_id}:");
    let Ok(entries) = fs::read_dir(folder) else {
        return result;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(owner) = fs::read_to_string(path.join(OWNER)) else {
            continue;
        };
        let Some(chapter_id) = owner.strip_prefix(&prefix) else {
            continue;
        };
        if let Ok(sub_entries) = fs::read_dir(&path) {
            let count = sub_entries
                .flatten()
                .filter(|e| {
                    !e.file_name().to_string_lossy().starts_with('.')
                        && e.path().is_file()
                })
                .count() as u64;
            if count > 0 {
                result.insert(chapter_id.to_owned(), count);
            }
        }
    }
    result
}

pub(super) fn annotate_list(app: &App, data: &mut Value) {
    let completed_jobs: Vec<Value> = app
        .jobs
        .lock()
        .unwrap()
        .iter()
        .filter(|j| j["status"] == "completed")
        .cloned()
        .collect();
    if completed_jobs.is_empty() {
        return;
    }
    let mut keys = std::collections::HashSet::new();
    let mut legacy_keys = std::collections::HashSet::new();
    let mut root_folders: Vec<(String, String, String)> = Vec::new();
    for j in &completed_jobs {
        let display = display_title(j);
        let stored_match = job_match_name(j);
        let folder = string(&j["folder"]);
        let folder_base = strip_duplicate_suffix(folder);
        for candidate in [
            normalize_title(display),
            match_key(&stored_match),
            match_key(display),
            match_key(folder),
            match_key(folder_base),
        ] {
            if !candidate.is_empty() {
                keys.insert(candidate);
            }
        }
        if !folder.is_empty() {
            for legacy in [legacy_space_match_key(folder), legacy_space_match_key(folder_base)] {
                if !legacy.is_empty() {
                    legacy_keys.insert(legacy);
                }
            }
            let root = string(&j["root"]);
            if !root.is_empty() {
                root_folders.push((
                    root.to_owned(),
                    folder.to_lowercase(),
                    folder_base.to_lowercase(),
                ));
            }
        }
    }
    if keys.is_empty() && legacy_keys.is_empty() && root_folders.is_empty() {
        return;
    }
    if let Some(galleries) = data["galleries"].as_array_mut() {
        for g in galleries {
            let hit = [string(&g["title"]), string(&g["titleJpn"])]
                .into_iter()
                .filter(|t| !t.trim().is_empty())
                .any(|raw| {
                    let norm = normalize_title(raw);
                    let mk = match_key(raw);
                    if (!norm.is_empty() && keys.contains(&norm))
                        || (!mk.is_empty() && keys.contains(&mk))
                    {
                        return true;
                    }
                    let lk = legacy_space_match_key(raw);
                    if !lk.is_empty() && legacy_keys.contains(&lk) {
                        return true;
                    }
                    root_folders.iter().any(|(root, folder_l, base_l)| {
                        let root_path = Path::new(root);
                        [36usize, 76usize].into_iter().any(|reserve| {
                            let expected = folder_name(root_path, raw, "", reserve).to_lowercase();
                            !expected.is_empty()
                                && (&expected == folder_l || &expected == base_l)
                        })
                    })
                });
            if hit {
                g["downloaded"] = json!(true);
            }
        }
    }
}

pub(super) async fn verify(
    app: &App,
    job_id: &str,
    site: &str,
    gid: &str,
    token: &str,
    title: &str,
) -> Result<Value> {
    let matched = {
        let jobs = app.jobs.lock().unwrap();
        if !job_id.is_empty() {
            jobs.iter().find(|j| j["id"] == job_id).cloned()
        } else {
            let match_identity = |j: &Value| {
                j["site"] == site
                    && j["gid"] == gid
                    && (app.providers.token_bound_to_gid(site) || token.is_empty() || j["token"] == token)
            };
            let match_title = |j: &Value| job_matches_title(j, title);
            jobs.iter()
                .rev()
                .find(|j| j["status"] == "completed" && match_identity(j))
                .or_else(|| {
                    jobs.iter()
                        .rev()
                        .find(|j| j["status"] == "completed" && match_title(j))
                })
                .or_else(|| {
                    jobs.iter().rev().find(|j| {
                        matches!(string(&j["status"]), "queued" | "downloading" | "pausing")
                            && (match_identity(j) || match_title(j))
                    })
                })
                .cloned()
        }
    };
    let Some(job) = matched else {
        return Ok(json!({"status": "none"}));
    };
    let id = string(&job["id"]).to_owned();
    let job_status = string(&job["status"]);
    if matches!(job_status, "queued" | "downloading" | "pausing") {
        return Ok(json!({
            "status": "downloading",
            "jobStatus": job_status,
            "jobId": id,
            "completed": job["completed"],
            "total": job["total"],
        }));
    }
    if job_status != "completed" {
        return Ok(json!({
            "status": job_status,
            "jobStatus": job_status,
            "jobId": id,
            "completed": job["completed"],
            "total": job["total"],
        }));
    }
    let root = string(&job["root"]).to_owned();
    let folder = string(&job["folder"]).to_owned();
    let saved_sha = string(&job["sha256"]).to_owned();
    let expected_total = job["total"].as_u64().unwrap_or(0);
    let id_clone = id.clone();
    let root_clone = root.clone();
    let folder_clone = folder.clone();
    let saved_clone = saved_sha.clone();
    let check = tokio::task::spawn_blocking(move || -> (bool, Option<String>, HashMap<String, u64>) {
        if root_clone.is_empty() || folder_clone.is_empty() {
            return (false, None, HashMap::new());
        }
        let Ok(Some(dir)) = owned(Path::new(&root_clone), &folder_clone, &id_clone) else {
            return (false, None, HashMap::new());
        };
        let Ok((actual_sha, file_count)) = compute_folder_sha256(&dir) else {
            return (false, None, HashMap::new());
        };
        if saved_clone.is_empty() {
            if expected_total == 0 || (file_count as u64) >= expected_total {
                let chapters = chapter_page_counts(&dir, &id_clone);
                (true, Some(actual_sha), chapters)
            } else {
                (false, None, HashMap::new())
            }
        } else if actual_sha == saved_clone {
            let chapters = chapter_page_counts(&dir, &id_clone);
            (true, None, chapters)
        } else {
            (false, None, HashMap::new())
        }
    })
    .await
    .map_err(|_| error(500, "校验下载文件失败"))?;
    let (valid, backfill_sha, chapters) = check;
    if let Some(sha) = backfill_sha {
        let _ = patch(app, &id, json!({"sha256": sha}));
    }
    if valid {
        Ok(json!({
            "status": "valid",
            "jobId": id,
            "chapters": if chapters.is_empty() { Value::Null } else { json!(chapters) },
        }))
    } else {
        Ok(json!({
            "status": "invalid",
            "jobId": id,
        }))
    }
}

fn sniff_image_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

fn list_local_chapters(album: &Path, job_id: &str) -> Vec<(String, String, u64, PathBuf)> {
    let prefix = format!("{job_id}:");
    let mut chapters = Vec::new();
    let Ok(entries) = fs::read_dir(album) else {
        return chapters;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(owner) = fs::read_to_string(path.join(OWNER)) else {
            continue;
        };
        let Some(chapter_id) = owner.trim().strip_prefix(&prefix) else {
            continue;
        };
        let count = fs::read_dir(&path)
            .ok()
            .map(|iter| {
                iter.flatten()
                    .filter(|e| !e.file_name().to_string_lossy().starts_with('.') && e.path().is_file())
                    .count() as u64
            })
            .unwrap_or(0);
        chapters.push((chapter_id.to_owned(), name, count, path));
    }
    chapters.sort_by(|a, b| a.1.cmp(&b.1));
    chapters
}

pub(super) async fn local_detail(app: &App, id: &str) -> Result<Value> {
    let job = app
        .jobs
        .lock()
        .unwrap()
        .iter()
        .find(|j| j["id"] == id)
        .cloned()
        .ok_or_else(|| error(404, "找不到下载任务"))?;
    let root = string(&job["root"]).to_owned();
    let folder = string(&job["folder"]).to_owned();
    let job_id = id.to_owned();
    let (available, flat_pages, chapters) = tokio::task::spawn_blocking(move || {
        if root.is_empty() || folder.is_empty() {
            return (false, 0u64, Vec::new());
        }
        let Ok(Some(album)) = owned(Path::new(&root), &folder, &job_id) else {
            return (false, 0u64, Vec::new());
        };
        let chs = list_local_chapters(&album, &job_id);
        if !chs.is_empty() {
            let list: Vec<Value> = chs
                .into_iter()
                .map(|(cid, name, pages, _)| json!({"id": cid, "name": name, "pages": pages}))
                .collect();
            return (true, 0u64, list);
        }
        let count = fs::read_dir(&album)
            .ok()
            .map(|iter| {
                iter.flatten()
                    .filter(|e| !e.file_name().to_string_lossy().starts_with('.') && e.path().is_file())
                    .count() as u64
            })
            .unwrap_or(0);
        (count > 0, count, Vec::new())
    })
    .await
    .map_err(|_| error(500, "读取本地下载详情失败"))?;
    let job_total = job["total"].as_u64().unwrap_or(0);
    let pages = if !chapters.is_empty() {
        chapters[0]["pages"].as_u64().unwrap_or(0)
    } else if flat_pages > 0 {
        flat_pages.max(job_total)
    } else {
        job_total
    };
    let display = display_title(&job);
    Ok(json!({
        "id": job["id"],
        "site": job["site"],
        "gid": job["gid"],
        "token": job["token"],
        "title": display,
        "displayTitle": display,
        "matchName": job_match_name(&job),
        "folder": job["folder"],
        "status": job["status"],
        "completed": job["completed"],
        "total": job_total,
        "available": available,
        "pages": pages,
        "chapters": chapters,
    }))
}

fn scan_page_numbers(dir: &Path) -> Vec<u64> {
    let mut pages = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return pages;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 {
            continue;
        }
        if let Some((stem, _ext)) = name.rsplit_once('.')
            && let Ok(num) = stem.parse::<u64>()
            && num > 0
        {
            pages.push(num);
        }
    }
    pages.sort_unstable();
    pages.dedup();
    pages
}

pub(super) async fn local_progress(app: &App, id: &str, chapter: &str) -> Result<Value> {
    let job = app
        .jobs
        .lock()
        .unwrap()
        .iter()
        .find(|j| j["id"] == id)
        .cloned()
        .ok_or_else(|| error(404, "找不到下载任务"))?;
    let root = string(&job["root"]).to_owned();
    let folder = string(&job["folder"]).to_owned();
    let job_id = id.to_owned();
    let chapter = chapter.to_owned();
    let (pages, chapters) = tokio::task::spawn_blocking(move || {
        if root.is_empty() || folder.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let Ok(Some(album)) = owned(Path::new(&root), &folder, &job_id) else {
            return (Vec::new(), Vec::new());
        };
        let chs = list_local_chapters(&album, &job_id);
        let chapter_list: Vec<Value> = chs
            .iter()
            .map(|(cid, name, count, _)| json!({"id": cid, "name": name, "pages": count}))
            .collect();
        let target_dir = if !chapter.is_empty() {
            chs.iter()
                .find(|(cid, _, _, _)| cid == &chapter)
                .map(|(_, _, _, p)| p.clone())
                .unwrap_or_else(|| album.clone())
        } else if !chs.is_empty() {
            let flat = scan_page_numbers(&album);
            if !flat.is_empty() {
                return (flat, chapter_list);
            }
            chs[0].3.clone()
        } else {
            album.clone()
        };
        (scan_page_numbers(&target_dir), chapter_list)
    })
    .await
    .map_err(|_| error(500, "读取下载进度失败"))?;
    Ok(json!({
        "jobId": job["id"],
        "status": job["status"],
        "completed": job["completed"],
        "total": job["total"],
        "pages": pages,
        "chapters": chapters,
    }))
}

pub(super) async fn local_page(
    app: &App,
    id: &str,
    page: u64,
    chapter: &str,
) -> Result<Response> {
    if page == 0 {
        return Err(error(400, "页码无效"));
    }
    let job = app
        .jobs
        .lock()
        .unwrap()
        .iter()
        .find(|j| j["id"] == id)
        .cloned()
        .ok_or_else(|| error(404, "找不到下载任务"))?;
    let root = string(&job["root"]).to_owned();
    let folder = string(&job["folder"]).to_owned();
    let job_id = id.to_owned();
    let chapter = chapter.to_owned();
    let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
        let album = owned(Path::new(&root), &folder, &job_id)?
            .ok_or_else(|| error(404, "本地下载目录不存在"))?;
        let mut target_dir = album.clone();
        if !chapter.is_empty() {
            let expected_owner = format!("{job_id}:{chapter}");
            if let Ok(entries) = fs::read_dir(&album) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir()
                        && fs::read_to_string(path.join(OWNER)).ok().as_deref()
                            == Some(expected_owner.as_str())
                    {
                        target_dir = path;
                        break;
                    }
                }
            }
        } else {
            let primary_flat = album.join(format!("{page:08}.jpeg"));
            let fallback_flat = album.join(format!("{page}.jpeg"));
            if !primary_flat.is_file() && !fallback_flat.is_file() {
                let chs = list_local_chapters(&album, &job_id);
                if let Some((_, _, _, first_dir)) = chs.into_iter().next() {
                    target_dir = first_dir;
                }
            }
        }
        let primary = target_dir.join(format!("{page:08}.jpeg"));
        let file_path = if primary.is_file() {
            primary
        } else {
            let fallback = target_dir.join(format!("{page}.jpeg"));
            if fallback.is_file() {
                fallback
            } else {
                return Err(error(404, format!("本地缺少第 {page} 页")));
            }
        };
        Ok(fs::read(file_path)?)
    })
    .await
    .map_err(|_| error(500, "读取本地缓存失败"))??;
    let mime = sniff_image_mime(&bytes);
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, max-age=3600"),
        ],
        bytes,
    )
        .into_response())
}

fn count_folder_pages(folder: &Path) -> usize {
    let mut files = Vec::new();
    if collect_downloaded_files(folder, "", 0, &mut files).is_ok() {
        files.len()
    } else {
        0
    }
}

fn scan_and_backfill_sha256(
    jobs: &mut Vec<Value>,
    download_dir: &str,
) -> bool {
    let mut changed = false;
    let mut known_folders = std::collections::HashSet::new();
    let mut matched_job_ids = std::collections::HashSet::new();

    for job in jobs.iter_mut() {
        if sync_job_names(job) {
            changed = true;
        }
        if job["status"] != "completed" {
            continue;
        }
        let id = string(&job["id"]).to_owned();
        let root_str = string(&job["root"]).to_owned();
        let folder_name = string(&job["folder"]).to_owned();
        if root_str.is_empty() || folder_name.is_empty() {
            continue;
        }
        let root = Path::new(&root_str);
        if let Ok(Some(dir)) = owned(root, &folder_name, &id) {
            known_folders.insert(dir.clone());
            matched_job_ids.insert(id);
            if let Ok((digest, count)) = compute_folder_sha256(&dir) {
                if string(&job["sha256"]) != digest {
                    job["sha256"] = json!(digest);
                    changed = true;
                }
                if job["total"].as_u64().unwrap_or(0) == 0 && count > 0 {
                    job["total"] = json!(count as u64);
                    job["completed"] = json!(count as u64);
                    changed = true;
                }
            }
        }
    }

    if !download_dir.is_empty() {
        let root = Path::new(download_dir);
        if let Ok(canonical_root) = canonical(root)
            && canonical_root.is_dir()
            && let Ok(entries) = fs::read_dir(&canonical_root)
        {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if !meta.is_dir() {
                    continue;
                }
                let Ok(canon_dir) = canonical(&path) else {
                    continue;
                };
                if known_folders.contains(&canon_dir) {
                    continue;
                }
                let marker = canon_dir.join(OWNER);
                if let Ok(owner_id) = fs::read_to_string(&marker) {
                    let owner_id = owner_id.trim();
                    if let Some(job) = jobs.iter_mut().find(|j| string(&j["id"]) == owner_id) {
                        matched_job_ids.insert(owner_id.to_owned());
                        if let Ok((digest, count)) = compute_folder_sha256(&canon_dir) {
                            if string(&job["sha256"]) != digest {
                                job["sha256"] = json!(digest);
                                changed = true;
                            }
                            if string(&job["root"]).is_empty() {
                                job["root"] = json!(canonical_root.to_string_lossy().into_owned());
                                changed = true;
                            }
                            if string(&job["folder"]) != name {
                                job["folder"] = json!(name);
                                changed = true;
                            }
                            if job["status"] == "completed" && job["total"].as_u64().unwrap_or(0) == 0 && count > 0 {
                                job["total"] = json!(count as u64);
                                job["completed"] = json!(count as u64);
                                changed = true;
                            }
                        }
                        continue;
                    }
                }
                if let Some(job) = jobs.iter_mut().find(|j| {
                    let id = string(&j["id"]);
                    !id.is_empty()
                        && !matched_job_ids.contains(id)
                        && folder_matches_job(&name, &canonical_root, j)
                }) {
                    let job_id = string(&job["id"]).to_owned();
                    if let Ok((digest, count)) = compute_folder_sha256(&canon_dir)
                        && count > 0
                        && fs::write(&marker, job_id.as_bytes()).is_ok()
                    {
                        matched_job_ids.insert(job_id);
                        known_folders.insert(canon_dir);
                        let root_s = canonical_root.to_string_lossy().into_owned();
                        if string(&job["root"]) != root_s {
                            job["root"] = json!(root_s);
                            changed = true;
                        }
                        if string(&job["folder"]) != name {
                            job["folder"] = json!(name);
                            changed = true;
                        }
                        if string(&job["sha256"]) != digest {
                            job["sha256"] = json!(digest);
                            changed = true;
                        }
                        if job["status"] == "completed" && job["total"].as_u64().unwrap_or(0) == 0 {
                            job["total"] = json!(count as u64);
                            job["completed"] = json!(count as u64);
                            changed = true;
                        }
                        continue;
                    }
                }
                if let Ok((digest, count)) = compute_folder_sha256(&canon_dir)
                    && count > 0
                {
                    let new_id = Uuid::new_v4().to_string();
                    if fs::write(&marker, new_id.as_bytes()).is_ok() {
                        let page_count = count_folder_pages(&canon_dir) as u64;
                        let match_name = sanitize_windows_name(&name);
                        jobs.push(json!({
                            "id": new_id,
                            "site": "eh",
                            "gid": "",
                            "token": "",
                            "root": canonical_root.to_string_lossy().into_owned(),
                            "title": name,
                            "displayTitle": name,
                            "matchName": match_name,
                            "multiChapter": false,
                            "folder": name,
                            "total": page_count,
                            "completed": page_count,
                            "status": "completed",
                            "error": null,
                            "reset": false,
                            "sha256": digest,
                        }));
                        changed = true;
                    }
                }
            }
        }
    }

    changed
}

pub(super) async fn scan_all_on_upgrade(app: App, latest_path: PathBuf, version: &'static str) {
    let download_dir = string(&app.config()["downloadDirectory"]).to_owned();
    let snapshot = app.jobs.lock().unwrap().clone();
    let scanned = tokio::task::spawn_blocking(move || {
        let mut jobs = snapshot;
        let changed = scan_and_backfill_sha256(&mut jobs, &download_dir);
        (jobs, changed)
    })
    .await;
    if let Ok((updated_jobs, changed)) = scanned {
        if changed {
            let mut by_id: HashMap<String, Value> = HashMap::new();
            let mut newly_discovered = Vec::new();
            for j in updated_jobs {
                let id = string(&j["id"]).to_owned();
                if id.is_empty() {
                    continue;
                }
                by_id.insert(id, j);
            }
            let _ = edit(&app, |jobs| {
                for job in jobs.iter_mut() {
                    let id = string(&job["id"]).to_owned();
                    if let Some(updated) = by_id.remove(&id) {
                        sync_job_names(job);
                        if !string(&updated["root"]).is_empty() && string(&job["root"]).is_empty() {
                            job["root"] = updated["root"].clone();
                        }
                        if !string(&updated["folder"]).is_empty() && string(&job["folder"]) != string(&updated["folder"]) {
                            job["folder"] = updated["folder"].clone();
                        }
                        if job["status"] == "completed" && !string(&updated["sha256"]).is_empty() {
                            job["sha256"] = updated["sha256"].clone();
                        }
                        if job["total"].as_u64().unwrap_or(0) == 0 && updated["total"].as_u64().unwrap_or(0) > 0 {
                            job["total"] = updated["total"].clone();
                            job["completed"] = updated["completed"].clone();
                        }
                    }
                }
                for (_, extra) in by_id {
                    if extra["status"] == "completed" && !string(&extra["sha256"]).is_empty() {
                        newly_discovered.push(extra);
                    }
                }
                jobs.extend(newly_discovered);
                Ok(())
            });
        }
        let _ = save(&latest_path, &json!({"version": version, "updatedAt": now()}));
    }
}

pub(super) async fn worker(app: App) {
    loop {
        let enabled = app.config()["downloads"]["enabled"] == true;
        let next = if enabled {
            edit(&app, |jobs| {
                Ok(jobs
                    .iter_mut()
                    .find(|job| job["status"] == "queued")
                    .map(|job| {
                        job["status"] = json!("downloading");
                        job.clone()
                    }))
            })
        } else {
            Ok(None)
        };
        match next {
            Ok(Some(job)) => {
                let result = run(&app, &job).await;
                let id = string(&job["id"]);
                if let Err(e) = edit(&app, |jobs| {
                    let row = find(jobs, id)?;
                    if row["status"] == "pausing" {
                        row["status"] = json!("paused");
                    } else if let Err(e) = result {
                        row["status"] = json!("error");
                        row["error"] = json!(e.1);
                    } else {
                        row["status"] = json!("completed");
                    }
                    Ok(())
                }) {
                    eprintln!("Unable to persist download queue: {e}");
                }
            }
            Ok(None) => app.queue.notified().await,
            Err(e) => {
                eprintln!("Unable to persist download queue: {e}");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_windows_folder_names_with_underscores_and_truncation() {
        let root = Path::new(r"D:\Downloads");
        assert_eq!(
            folder_name(root, "A<b>c:d\"e/f\\g|h?i*j\n...", "画廊 123", 36),
            "A_b_c_d_e_f_g_h_i_j_"
        );
        assert_eq!(folder_name(root, "Re:Zero / What?", "画廊 123", 36), "Re_Zero _ What_");
        assert_eq!(folder_name(root, "CON", "画廊 123", 36), "_CON");
        assert_eq!(folder_name(root, "   :<>?*  ", "画廊 456", 36), "画廊 456");

        let deep_root = Path::new(
            r"C:\Users\Administrator\Documents\MyVeryLongDownloadsDirectory\Archive\Subfolder\DeepPath\Sub",
        );
        let long_title = "测".repeat(200);
        let name = folder_name(deep_root, &long_title, "画廊 789", 36);
        let full_len = deep_root.to_string_lossy().encode_utf16().count()
            + 1
            + name.encode_utf16().count()
            + r" (1000)\.eh-web-download".encode_utf16().count();
        assert!(full_len <= 259, "full_len={full_len} exceeded MAX_PATH");
        assert!(name.starts_with("测测测"));
    }

    #[test]
    fn multi_chapter_folders_distinguish_duplicate_titles_and_keep_unnamed_chapter_numbers() {
        let album = Path::new(r"D:\Downloads\Album");
        let mut used = std::collections::HashSet::new();
        for (chapter, expected) in [
            (json!({"id":"101","name":"Part/One","sort":"1"}), "Part_One"),
            (
                json!({"id":"102","name":"part:one","sort":"2"}),
                "part_one (102)",
            ),
            (json!({"id":"103","name":"","sort":"3"}), "第3话"),
        ] {
            assert_eq!(chapter_folder_name(album, &chapter, &mut used), expected);
        }
        assert!(is_multi_chapter_job(&json!({"multiChapter": true})));
        assert!(is_multi_chapter_job(&json!({"jmAlbum": true})));
        assert!(!is_multi_chapter_job(&json!({"multiChapter": false})));
    }

    #[test]
    fn computes_deterministic_sha256_and_detects_tampering() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(OWNER), "job-1").unwrap();
        fs::write(temp.path().join("00000001.jpeg"), b"page-one-bytes").unwrap();
        fs::write(temp.path().join("00000002.jpeg"), b"page-two-bytes").unwrap();
        let (hash1, count1) = compute_folder_sha256(temp.path()).unwrap();
        assert_eq!(count1, 2);
        assert_eq!(hash1.len(), 64);
        let (hash2, _) = compute_folder_sha256(temp.path()).unwrap();
        assert_eq!(hash1, hash2);

        fs::write(temp.path().join("00000002.jpeg"), b"tampered-bytes").unwrap();
        let (hash3, _) = compute_folder_sha256(temp.path()).unwrap();
        assert_ne!(hash1, hash3);
    }

    #[test]
    fn scans_download_root_and_updates_all_sha256_digests() {
        let root = tempfile::tempdir().unwrap();
        let existing_dir = root.path().join("Existing Book");
        fs::create_dir(&existing_dir).unwrap();
        fs::write(existing_dir.join(OWNER), "job-existing").unwrap();
        fs::write(existing_dir.join("00000001.jpeg"), b"img-a").unwrap();

        let orphan_dir = root.path().join("Orphan Book");
        fs::create_dir(&orphan_dir).unwrap();
        fs::write(orphan_dir.join("00000001.jpeg"), b"img-b").unwrap();

        let canon_root = canonical(root.path()).unwrap();
        let mut jobs = vec![json!({
            "id": "job-existing",
            "site": "eh",
            "gid": "1",
            "token": "0123456789",
            "root": canon_root.to_string_lossy().into_owned(),
            "title": "Existing Book",
            "folder": "Existing Book",
            "total": 1,
            "completed": 1,
            "status": "completed",
            "error": null,
            "reset": false
        })];

        let changed = scan_and_backfill_sha256(&mut jobs, &canon_root.to_string_lossy());
        assert!(changed);
        assert_eq!(jobs.len(), 2);
        assert_eq!(string(&jobs[0]["sha256"]).len(), 64);
        assert_eq!(string(&jobs[1]["title"]), "Orphan Book");
        assert_eq!(string(&jobs[1]["sha256"]).len(), 64);
    }

    #[test]
    fn scan_page_numbers_skips_partial_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(OWNER), "job-1").unwrap();
        fs::write(dir.path().join(".partial-abc.jpeg"), b"in-progress").unwrap();
        fs::write(dir.path().join("00000003.jpeg"), b"p3").unwrap();
        fs::write(dir.path().join("00000001.jpeg"), b"p1").unwrap();
        fs::write(dir.path().join("00000002.jpeg"), b"").unwrap();
        assert_eq!(scan_page_numbers(dir.path()), vec![1, 3]);
    }

    #[tokio::test]
    async fn verify_skips_sha256_for_downloading_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = json!({});
        let image_cache = cache::load(dir.path(), cache::DEFAULT_MAX_MB);
        let app: App = Arc::new(StateData {
            dir: dir.path().to_path_buf(),
            config: Mutex::new(Arc::new(cfg)),
            attempts: Mutex::default(),
            password_checks: Arc::new(tokio::sync::Semaphore::new(2)),
            client: Mutex::default(),
            jobs: Mutex::new(vec![json!({
                "id": "job-dl",
                "site": "eh",
                "gid": "100",
                "token": "0123456789",
                "root": dir.path().to_string_lossy().into_owned(),
                "title": "Active Book",
                "folder": "Active Book",
                "total": 20,
                "completed": 3,
                "status": "downloading",
                "error": null,
                "reset": false,
                "sha256": null
            })]),
            history: Mutex::new(json!([])),
            search_history: Mutex::new(json!({})),
            user_records: Mutex::default(),
            queue: tokio::sync::Notify::new(),
            image_decoders: Arc::new(tokio::sync::Semaphore::new(2)),
            dictionary: Mutex::new(None),
            tried_dictionary: Default::default(),
            updating_tags: tokio::sync::Mutex::new(()),
            remote: tokio::sync::Mutex::new(Remote::default()),
            ssl: tokio::sync::Mutex::default(),
            cache: Mutex::new(image_cache),
            cache_mgr: Arc::new(cache_manager::GlobalCacheManager::open(
                dir.path().join("cache"),
            )),
            providers: Arc::new(providers::build_default_registry()),
            plugins: Arc::new(plugins::PluginManager::new(dir.path().join("plugin"))),
            utd: Arc::new(utd::UtdService::open_dir(dir.path().to_path_buf())),
            ugi: Arc::new(gallery_index::UgiService::open_dir(dir.path().to_path_buf())),
            exposure: Arc::new(search::ExposureService::open_dir(dir.path().to_path_buf())),
            preferences: Arc::new(search::PreferenceService::open_dir(dir.path().to_path_buf())),
            user_profiles: Arc::new(search::DynamicUserProfileService::open_dir(
                dir.path().to_path_buf(),
            )),
            history_import: Arc::new(search::HistoryImportManager::open_dir(
                dir.path().to_path_buf(),
            )),
            visual: Arc::new(visual::VisualEmbedderService::open_dir(
                dir.path().to_path_buf(),
            )),
            priority: Arc::new(search::TaskPriorityCoordinator::default()),
            recommendations: Arc::new(search::RecommendationService::open_dir(
                dir.path().to_path_buf(),
            )),
            search_sessions: Arc::new(search::SearchSessionStore::new()),
            stream_sessions: Arc::new(search::StreamingSearchStore::new()),
            provider_stats: Arc::new(search::ProviderStatsTracker::new()),
            scheduler: Arc::new(search::SearchScheduler::new()),
            version_warning: Mutex::new(None),
            recent_errors: Mutex::default(),
            recent_warnings: Mutex::default(),
            started_at: now(),
            local_port: 0,
            desktop: false,
        });
        let by_id = verify(&app, "job-dl", "", "", "", "").await.unwrap();
        assert_eq!(by_id["status"], "downloading");
        assert_eq!(by_id["jobId"], "job-dl");

        let by_meta = verify(&app, "", "eh", "100", "0123456789", "Active Book")
            .await
            .unwrap();
        assert_eq!(by_meta["status"], "downloading");
        assert_eq!(by_meta["jobId"], "job-dl");
    }

    #[tokio::test]
    async fn matches_sanitized_folders_and_separates_display_and_match_names() {
        let root = tempfile::tempdir().unwrap();
        let canon_root = canonical(root.path()).unwrap();

        // 1. Orphan folder on disk sanitized with '_' (no gid/token, no owner marker yet)
        let orphan_name = "Re_Zero _ What_ _Special_";
        let orphan_dir = canon_root.join(orphan_name);
        fs::create_dir(&orphan_dir).unwrap();
        fs::write(orphan_dir.join("00000001.jpeg"), b"page-1").unwrap();

        // 2. Existing job record with illegal chars in displayTitle, folder missing owner marker on disk
        let existing_folder = "Fate_Stay Night _ Unlimited_";
        let existing_dir = canon_root.join(existing_folder);
        fs::create_dir(&existing_dir).unwrap();
        fs::write(existing_dir.join("00000001.jpeg"), b"fate-page-1").unwrap();

        // 3. Legacy space-sanitized folder from older version
        let legacy_folder = "Old Title   Space";
        let legacy_dir = canon_root.join(legacy_folder);
        fs::create_dir(&legacy_dir).unwrap();
        fs::write(legacy_dir.join(OWNER), "job-legacy").unwrap();
        fs::write(legacy_dir.join("00000001.jpeg"), b"legacy-page-1").unwrap();

        let mut jobs = vec![
            json!({
                "id": "job-fate",
                "site": "eh",
                "gid": "200",
                "token": "0123456789",
                "root": "",
                "title": "Fate:Stay Night / Unlimited?",
                "folder": "",
                "total": 1,
                "completed": 1,
                "status": "completed",
                "error": null,
                "reset": false
            }),
            json!({
                "id": "job-legacy",
                "site": "eh",
                "gid": "",
                "token": "",
                "root": canon_root.to_string_lossy().into_owned(),
                "title": legacy_folder,
                "folder": legacy_folder,
                "total": 1,
                "completed": 1,
                "status": "completed",
                "error": null,
                "reset": false
            }),
        ];

        assert!(scan_and_backfill_sha256(&mut jobs, &canon_root.to_string_lossy()));
        assert_eq!(jobs.len(), 3);

        // Existing job preserved its original displayTitle while binding to the sanitized folder
        let fate = jobs.iter().find(|j| j["id"] == "job-fate").unwrap();
        assert_eq!(string(&fate["displayTitle"]), "Fate:Stay Night / Unlimited?");
        assert_eq!(string(&fate["title"]), "Fate:Stay Night / Unlimited?");
        assert_eq!(string(&fate["matchName"]), "Fate_Stay Night _ Unlimited_");
        assert_eq!(string(&fate["folder"]), existing_folder);

        // Orphan folder discovered with separate displayTitle / matchName / folder
        let orphan = jobs.iter().find(|j| string(&j["folder"]) == orphan_name).unwrap();
        assert_eq!(string(&orphan["displayTitle"]), orphan_name);
        assert_eq!(string(&orphan["matchName"]), orphan_name);

        // Build App to test annotate_list & verify
        let data_dir = tempfile::tempdir().unwrap();
        save(&job_db(data_dir.path()), &jobs).unwrap();
        let loaded = load(data_dir.path()).unwrap();
        let app: App = Arc::new(StateData {
            dir: data_dir.path().to_path_buf(),
            config: Mutex::new(Arc::new(json!({}))),
            attempts: Mutex::default(),
            password_checks: Arc::new(tokio::sync::Semaphore::new(2)),
            client: Mutex::default(),
            jobs: Mutex::new(loaded),
            history: Mutex::new(json!([])),
            search_history: Mutex::new(json!({})),
            user_records: Mutex::default(),
            queue: tokio::sync::Notify::new(),
            image_decoders: Arc::new(tokio::sync::Semaphore::new(2)),
            dictionary: Mutex::new(None),
            tried_dictionary: Default::default(),
            updating_tags: tokio::sync::Mutex::new(()),
            remote: tokio::sync::Mutex::new(Remote::default()),
            ssl: tokio::sync::Mutex::default(),
            cache: Mutex::new(cache::load(data_dir.path(), cache::DEFAULT_MAX_MB)),
            cache_mgr: Arc::new(cache_manager::GlobalCacheManager::open(
                data_dir.path().join("cache"),
            )),
            providers: Arc::new(providers::build_default_registry()),
            plugins: Arc::new(plugins::PluginManager::new(data_dir.path().join("plugin"))),
            utd: Arc::new(utd::UtdService::open_dir(data_dir.path().to_path_buf())),
            ugi: Arc::new(gallery_index::UgiService::open_dir(data_dir.path().to_path_buf())),
            exposure: Arc::new(search::ExposureService::open_dir(data_dir.path().to_path_buf())),
            preferences: Arc::new(search::PreferenceService::open_dir(data_dir.path().to_path_buf())),
            user_profiles: Arc::new(search::DynamicUserProfileService::open_dir(
                data_dir.path().to_path_buf(),
            )),
            history_import: Arc::new(search::HistoryImportManager::open_dir(
                data_dir.path().to_path_buf(),
            )),
            visual: Arc::new(visual::VisualEmbedderService::open_dir(
                data_dir.path().to_path_buf(),
            )),
            priority: Arc::new(search::TaskPriorityCoordinator::default()),
            recommendations: Arc::new(search::RecommendationService::open_dir(
                data_dir.path().to_path_buf(),
            )),
            search_sessions: Arc::new(search::SearchSessionStore::new()),
            stream_sessions: Arc::new(search::StreamingSearchStore::new()),
            provider_stats: Arc::new(search::ProviderStatsTracker::new()),
            scheduler: Arc::new(search::SearchScheduler::new()),
            version_warning: Mutex::new(None),
            recent_errors: Mutex::default(),
            recent_warnings: Mutex::default(),
            started_at: now(),
            local_port: 0,
            desktop: false,
        });

        let mut list = json!({
            "galleries": [
                {"title": "Re:Zero / What? *Special*", "titleJpn": ""},
                {"title": "Fate:Stay Night / Unlimited?", "titleJpn": ""},
                {"title": "Old Title : Space?", "titleJpn": ""},
                {"title": "Unrelated Book", "titleJpn": ""}
            ]
        });
        annotate_list(&app, &mut list);
        assert_eq!(list["galleries"][0]["downloaded"], json!(true));
        assert_eq!(list["galleries"][1]["downloaded"], json!(true));
        assert_eq!(list["galleries"][2]["downloaded"], json!(true));
        assert!(list["galleries"][3].get("downloaded").is_none());

        // Verify matches online title with illegal chars against '_' sanitized orphan folder on disk
        let verified = verify(&app, "", "ex", "999", "abcdef0123", "Re:Zero / What? *Special*")
            .await
            .unwrap();
        assert_eq!(verified["status"], "valid");
        assert_eq!(verified["jobId"], orphan["id"]);
    }
}
