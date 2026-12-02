use super::*;
use futures_util::{StreamExt, stream};
use std::{io::Write, time::Duration};
use uuid::Uuid;

const OWNER: &str = ".eh-web-download";
fn job_db(dir: &Path) -> PathBuf {
    dir.join("downloads.json")
}
pub(super) fn load(dir: &Path) -> Result<Vec<Value>> {
    let value = read(&job_db(dir), json!([]))?;
    let mut jobs = value
        .as_array()
        .cloned()
        .ok_or_else(|| error(500, "无法读取下载任务"))?;
    let mut changed = false;
    for job in &mut jobs {
        if matches!(string(&job["status"]), "downloading" | "pausing") {
            job["status"] = json!("paused");
            changed = true;
        }
    }
    if changed {
        save(&job_db(dir), &json!(jobs))?;
    }
    Ok(jobs)
}
fn edit<T>(app: &App, f: impl FnOnce(&mut Vec<Value>) -> Result<T>) -> Result<T> {
    let mut current = app.jobs.lock().unwrap();
    let mut next = current.clone();
    let result = f(&mut next)?;
    if *current != next {
        save(&job_db(&app.dir), &json!(next))?;
        *current = next;
    }
    Ok(result)
}
fn public(job: &Value) -> Value {
    json!({"id":job["id"],"site":job["site"],"gid":job["gid"],"token":job["token"],"title":job["title"],
        "folder":job["folder"],"total":job["total"],"completed":job["completed"],"status":job["status"],"error":job["error"]})
}
pub(super) fn list(app: &App) -> Value {
    json!(
        app.jobs
            .lock()
            .unwrap()
            .iter()
            .rev()
            .map(public)
            .collect::<Vec<_>>()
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
    let valid = match site {
        "nh" => nh::valid_gallery(gid, token),
        "jm" => jm::valid_gallery(gid, token),
        _ => matches(r"^[0-9]{1,16}$", gid) && matches(r"^[a-f0-9]{10}$", token),
    };
    if !valid {
        return Err(error(400, "画廊编号无效"));
    }
    let jm_album = site == "jm";
    let row = edit(app, |jobs| {
        if let Some(row) = jobs.iter().find(|j| {
            j["site"] == site
                && j["gid"] == gid
                && if jm_album {
                    j["jmAlbum"] == true
                } else {
                    j["token"] == token
                }
        }) {
            return Ok(public(row));
        }
        let title = body["title"]
            .as_str()
            .map(|t| t.chars().take(500).collect())
            .unwrap_or_else(|| format!("画廊 {gid}"));
        let token = if jm_album { gid } else { token };
        let job = json!({"id":Uuid::new_v4().to_string(),"site":site,"gid":gid,"token":token,"root":root,"title":title,"jmAlbum":jm_album,
            "folder":"","total":0,"completed":0,"status":"queued","error":null,"reset":false});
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
            ("resume" | "restart", "paused" | "error") => {
                if !enabled {
                    return Err(error(409, "下载功能已停用"));
                }
                job["status"] = json!("queued");
                job["error"] = Value::Null;
                job["reset"] = json!(action == "restart" || job["reset"] == true);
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
fn folder_name(root: &Path, title: &str, fallback: &str, reserve: usize) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                ' '
            } else {
                c
            }
        })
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
    if matches(
        r"(?i)^(con|conin\$|conout\$|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³])(?:[ .]|$)",
        &value,
    ) {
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
    let original = owned(root, name, id)?;
    if job["reset"] == true {
        if Uuid::parse_str(id).is_err() {
            return Err(error(409, "下载任务编号无效"));
        }
        let trash_name = format!(".eh-web-restart-{id}");
        let backup = owned(root, &trash_name, id)?;
        if let Some(original) = &original
            && backup.is_none()
        {
            fs::rename(original, root.join(&trash_name))?;
        }
        if original.is_none() || backup.is_none() {
            create_folder(&folder, id)?;
        }
        patch(app, id, json!({"completed":0,"reset":false}))?;
        if let Some(trash) = owned(root, &trash_name, id)? {
            fs::remove_dir_all(trash)?;
        }
    } else if original.is_none() {
        create_folder(&folder, id)?;
        patch(app, id, json!({"completed":0}))?;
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
) -> Result<Option<tempfile::NamedTempFile>> {
    let (id, site, gid) = (
        string(&job["id"]),
        string(&job["site"]),
        string(&job["gid"]),
    );
    let mut skip = String::new();
    let mut tried = std::collections::HashSet::new();
    let mut last = error(502, "图片下载失败");
    for attempt in 1..=5 {
        if !active(app, id) {
            return Ok(None);
        }
        let mut phase = "画廊页面";
        let result = async {
            let info = if site == "nh" {
                nh::page(app, gid, token, &page.to_string()).await?
            } else if site == "jm" {
                jm::page(app, gid, token, &page.to_string()).await?
            } else {
                eh::page(app, site, gid, token, &page.to_string(), &skip, width).await?
            };
            if !active(app, id) {
                return Ok(None);
            }
            let key = string(&info["nl"]);
            skip = if !key.is_empty() && tried.insert(key.to_owned()) {
                key.to_owned()
            } else {
                String::new()
            };
            phase = "图片节点";
            let src = if site == "jm" {
                string(&info["rawUrl"])
            } else {
                string(&info["src"])
            };
            if matches(r"(?i)(?:^|[/-])509\.(?:gif|png|jpe?g)(?:\?|$)", src) {
                return Err(error(509, "站点图片配额不足"));
            }
            let reply = eh::image(app, src, info["referer"].as_str(), 30).await?;
            let root = Path::new(string(&job["root"]));
            let folder = owned(root, folder, id)?.ok_or_else(|| error(409, "下载文件夹已移动"))?;
            let descramble = if site == "jm" {
                let aid = info["jm"]["aid"].as_u64().unwrap_or(0);
                let img = string(&info["jm"]["img"]);
                let sid = info["jm"]["sid"].as_u64().unwrap_or(0);
                jm::scramble_num(aid, img, sid)
            } else {
                0
            };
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
    let gallery = if site == "nh" {
        nh::gallery(app, gid, token).await?
    } else if site == "jm" {
        jm::gallery(app, gid, token).await?
    } else {
        eh::gallery(app, site, gid, token, 0).await?
    };
    if !active(app, id) {
        return Ok(());
    }
    let title = string(&gallery["title"]);
    let jm_chapters = gallery["chapters"]
        .as_array()
        .filter(|chapters| site == "jm" && chapters.len() > 1);
    let active_chapter = string(&gallery["activeChapter"]);
    let gallery_pages = gallery["pages"].as_u64().unwrap_or(0);
    let mut chapter_pages = Vec::new();
    if let Some(chapters) = jm_chapters {
        let mut counts = stream::iter(chapters.clone())
            .map(|chapter| async move {
                let token = string(&chapter["id"]);
                let name = string(&chapter["name"]);
                let pages = if token == active_chapter && gallery_pages > 0 {
                    Ok(gallery_pages)
                } else {
                    jm::chapter_page_count(app, token).await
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
    let total = if jm_chapters.is_some() {
        chapter_pages.iter().sum()
    } else {
        gallery_pages
    };
    if total == 0 {
        return Err(error(502, "画廊没有可下载的页面"));
    }
    let directory = prepare(app, job, root, title, jm_chapters.is_some())?;
    let folder = directory
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or_else(|| error(409, "下载文件夹无效"))?;
    patch(app, id, json!({"title":title,"total":total,"completed":0}))?;
    if let Some(chapters) = jm_chapters {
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
            let legacy = job["jmAlbum"] != true && token == active_chapter;
            download_pages(
                app,
                job,
                folder,
                Some((&name, token)),
                pages,
                &gallery,
                legacy,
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
        download_pages(app, job, folder, None, total, &gallery, false).await?;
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
                let result = eh::gallery(app, site, gid, token, index).await?;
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
                    fetch_page(app, job, *page, token, width, folder).await,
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
    fn sanitizes_windows_folder_names_with_spaces_and_truncation() {
        let root = Path::new(r"D:\Downloads");
        assert_eq!(
            folder_name(root, "A<b>c:d\"e/f\\g|h?i*j\n...", "画廊 123", 36),
            "A b c d e f g h i j"
        );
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
    fn jm_chapter_folders_distinguish_duplicate_titles_and_keep_unnamed_chapter_numbers() {
        let album = Path::new(r"D:\Downloads\Album");
        let mut used = std::collections::HashSet::new();
        for (chapter, expected) in [
            (json!({"id":"101","name":"Part/One","sort":"1"}), "Part One"),
            (
                json!({"id":"102","name":"part:one","sort":"2"}),
                "part one (102)",
            ),
            (json!({"id":"103","name":"","sort":"3"}), "第3话"),
        ] {
            assert_eq!(chapter_folder_name(album, &chapter, &mut used), expected);
        }
    }
}
