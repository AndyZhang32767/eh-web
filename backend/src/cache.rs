use super::*;
use std::collections::VecDeque;

pub(super) const DEFAULT_MAX_MB: u64 = 128;
pub(super) const MAX_LIMIT_MB: u64 = 65_536;
const QUEUE_FILE: &str = "queue.json";

#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheFolder {
    folder: String,
    bytes: u64,
}

pub(super) struct ImageCache {
    dir: PathBuf,
    /// Ordered newest -> oldest. Eviction pops from the back (队末) by title folder.
    queue: VecDeque<CacheFolder>,
    used_bytes: u64,
}

pub(super) fn saved_max_mb(cfg: &Value) -> u64 {
    cfg["cache"]["maxMb"]
        .as_u64()
        .filter(|&v| v <= MAX_LIMIT_MB)
        .unwrap_or(DEFAULT_MAX_MB)
}

fn max_bytes_for(mb: u64) -> u64 {
    mb.saturating_mul(1024 * 1024)
}

fn sanitize_segment(raw: &str, fallback: &str, max_chars: usize) -> String {
    let has_valid = raw.chars().any(|c| {
        !c.is_control() && !"<>:\"/\\|?*".contains(c) && !c.is_whitespace() && c != '.'
    });
    if !has_valid {
        return fallback.to_owned();
    }
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut name: String = collapsed.chars().take(max_chars).collect();
    name = name.trim_matches([' ', '.']).to_owned();
    if name.is_empty() || name == "." || name == ".." {
        return fallback.to_owned();
    }
    if matches(
        r"(?i)^(con|conin\$|conout\$|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³])(?:[ .]|$)",
        &name,
    ) {
        name.insert(0, '_');
        while name.chars().count() > max_chars {
            name.pop();
        }
        name = name.trim_end_matches([' ', '.']).to_owned();
    }
    if name.is_empty() {
        fallback.to_owned()
    } else {
        name
    }
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            total = total.saturating_add(dir_size(&entry.path()));
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

fn ext_for_mime(mime: &str) -> &'static str {
    let lower = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match lower.as_str() {
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/avif" => "avif",
        _ => "jpeg",
    }
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "avif" => "image/avif",
        _ => "image/jpeg",
    }
}

const IMAGE_EXTS: [&str; 6] = ["jpeg", "jpg", "png", "webp", "gif", "avif"];

fn target_dir(cache_root: &Path, title: &str, chapter: Option<&str>) -> (String, PathBuf) {
    let album = sanitize_segment(title, "untitled", 96);
    let mut path = cache_root.join(&album);
    if let Some(ch) = chapter.map(str::trim).filter(|s| !s.is_empty()) {
        path = path.join(sanitize_segment(ch, "chapter", 64));
    }
    (album, path)
}

fn find_page_file(dir: &Path, page: u64) -> Option<(PathBuf, &'static str)> {
    if !dir.is_dir() {
        return None;
    }
    let stems = [format!("{page:08}"), page.to_string()];
    for stem in stems {
        for ext in IMAGE_EXTS {
            let candidate = dir.join(format!("{stem}.{ext}"));
            if let Ok(meta) = fs::metadata(&candidate)
                && meta.is_file()
                && meta.len() > 0
            {
                return Some((candidate, mime_for_ext(ext)));
            }
        }
    }
    None
}

impl ImageCache {
    fn save_queue(&self) {
        let names: Vec<&str> = self.queue.iter().map(|f| f.folder.as_str()).collect();
        let _ = save(&self.dir.join(QUEUE_FILE), &json!(names));
    }

    fn touch(&mut self, folder: &str) -> bool {
        if let Some(pos) = self.queue.iter().position(|f| f.folder == folder) {
            if pos > 0 {
                if let Some(item) = self.queue.remove(pos) {
                    self.queue.push_front(item);
                }
                self.save_queue();
            }
            return true;
        }
        false
    }

    fn evict_to(&mut self, max_bytes: u64, keep_head: bool) {
        let mut changed = false;
        while self.used_bytes > max_bytes {
            if keep_head && self.queue.len() <= 1 {
                break;
            }
            let Some(evicted) = self.queue.pop_back() else {
                break;
            };
            let _ = fs::remove_dir_all(self.dir.join(&evicted.folder));
            self.used_bytes = self.used_bytes.saturating_sub(evicted.bytes);
            changed = true;
        }
        if changed {
            self.save_queue();
        }
    }
}

pub(super) fn load(data_dir: &Path, max_mb: u64) -> ImageCache {
    let dir = data_dir.join("cache");
    let _ = fs::create_dir_all(&dir);
    let saved_names: Vec<String> = read(&dir.join(QUEUE_FILE), json!([]))
        .ok()
        .and_then(|v| v.as_array().cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    let mut disk_folders: HashMap<String, u64> = HashMap::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_dir() {
                continue;
            }
            if let Some(name) = entry.file_name().to_str() {
                disk_folders.insert(name.to_owned(), dir_size(&entry.path()));
            }
        }
    }

    let mut queue = VecDeque::new();
    let mut used_bytes = 0u64;
    let mut seen = std::collections::HashSet::new();
    for name in saved_names {
        if let Some(bytes) = disk_folders.remove(&name)
            && seen.insert(name.clone())
        {
            used_bytes = used_bytes.saturating_add(bytes);
            queue.push_back(CacheFolder {
                folder: name,
                bytes,
            });
        }
    }
    let mut extras: Vec<(String, u64)> = disk_folders.into_iter().collect();
    extras.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, bytes) in extras {
        used_bytes = used_bytes.saturating_add(bytes);
        queue.push_back(CacheFolder {
            folder: name,
            bytes,
        });
    }

    let mut cache = ImageCache {
        dir,
        queue,
        used_bytes,
    };
    cache.evict_to(max_bytes_for(max_mb), false);
    cache.save_queue();
    cache
}

pub(super) fn status(app: &App) -> Value {
    let max_mb = saved_max_mb(&app.config());
    let cache = app.cache.lock().unwrap();
    json!({
        "usedBytes": cache.used_bytes,
        "maxBytes": max_bytes_for(max_mb),
        "maxMb": max_mb,
        "folders": cache.queue.len(),
    })
}

pub(super) fn set_max_mb(app: &App, max_mb: u64) -> Result<Value> {
    if max_mb > MAX_LIMIT_MB {
        return Err(error(
            400,
            format!("缓存大小需在 0–{MAX_LIMIT_MB} MB 之间"),
        ));
    }
    app.patch(json!({"cache": {"maxMb": max_mb}}))?;
    {
        let mut cache = app.cache.lock().unwrap();
        cache.evict_to(max_bytes_for(max_mb), false);
    }
    Ok(status(app))
}

pub(super) fn clear(app: &App) -> Result<Value> {
    let mut cache = app.cache.lock().unwrap();
    let root = cache.dir.clone();
    for entry in cache.queue.drain(..) {
        let _ = fs::remove_dir_all(root.join(&entry.folder));
    }
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            if entry.metadata().is_ok_and(|m| m.is_dir()) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    cache.used_bytes = 0;
    cache.save_queue();
    drop(cache);
    Ok(status(app))
}

pub(super) fn list_pages(app: &App, title: &str, chapter: Option<&str>) -> Value {
    let max_mb = saved_max_mb(&app.config());
    if title.trim().is_empty() {
        return json!({"enabled": max_mb > 0, "pages": []});
    }
    let dir = {
        let cache = app.cache.lock().unwrap();
        let (_, path) = target_dir(&cache.dir, title, chapter);
        path
    };
    let mut pages = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Some((stem, ext)) = name.rsplit_once('.')
                && IMAGE_EXTS.contains(&ext)
                && let Ok(num) = stem.parse::<u64>()
                && num > 0
            {
                pages.push(num);
            }
        }
    }
    pages.sort_unstable();
    pages.dedup();
    json!({"enabled": max_mb > 0, "pages": pages})
}

pub(super) fn read_page(
    app: &App,
    title: &str,
    chapter: Option<&str>,
    page: u64,
) -> Option<(Vec<u8>, &'static str)> {
    if title.trim().is_empty() || page == 0 {
        return None;
    }
    let (album, dir) = {
        let cache = app.cache.lock().unwrap();
        target_dir(&cache.dir, title, chapter)
    };
    let (file, mime) = find_page_file(&dir, page)?;
    let bytes = fs::read(&file).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let mut cache = app.cache.lock().unwrap();
    cache.touch(&album);
    Some((bytes, mime))
}

pub(super) fn put_page(
    app: &App,
    title: &str,
    chapter: Option<&str>,
    page: u64,
    mime: &str,
    bytes: &[u8],
) {
    if title.trim().is_empty() || page == 0 || bytes.is_empty() {
        return;
    }
    let max_bytes = max_bytes_for(saved_max_mb(&app.config()));
    let new_size = bytes.len() as u64;
    if max_bytes == 0 || new_size > max_bytes {
        return;
    }
    let (album, dir) = {
        let mut cache = app.cache.lock().unwrap();
        let (album, dir) = target_dir(&cache.dir, title, chapter);
        let existing_bytes = find_page_file(&dir, page)
            .and_then(|(p, _)| fs::metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let current_folder_bytes = cache
            .queue
            .iter()
            .find(|f| f.folder == album)
            .map(|f| f.bytes)
            .unwrap_or(0);
        // Ensure a single gallery cannot exceed the configured total cache size.
        if current_folder_bytes
            .saturating_sub(existing_bytes)
            .saturating_add(new_size)
            > max_bytes
        {
            return;
        }
        // Evict oldest folders (by title) before writing if needed.
        let projected_total = cache
            .used_bytes
            .saturating_sub(existing_bytes)
            .saturating_add(new_size);
        if projected_total > max_bytes {
            let mut needed = projected_total - max_bytes;
            let mut changed = false;
            while needed > 0 {
                let Some(last) = cache.queue.back() else {
                    break;
                };
                if last.folder == album {
                    break;
                }
                let evicted = cache.queue.pop_back().unwrap();
                let _ = fs::remove_dir_all(cache.dir.join(&evicted.folder));
                cache.used_bytes = cache.used_bytes.saturating_sub(evicted.bytes);
                needed = needed.saturating_sub(evicted.bytes);
                changed = true;
            }
            if changed {
                cache.save_queue();
            }
        }
        (album, dir)
    };

    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let ext = ext_for_mime(mime);
    let dest = dir.join(format!("{page:08}.{ext}"));
    let mut removed_bytes = 0u64;
    for old_ext in IMAGE_EXTS {
        for stem in [format!("{page:08}"), page.to_string()] {
            let candidate = dir.join(format!("{stem}.{old_ext}"));
            if candidate != dest
                && let Ok(meta) = fs::metadata(&candidate)
                && meta.is_file()
            {
                if fs::remove_file(&candidate).is_ok() {
                    removed_bytes = removed_bytes.saturating_add(meta.len());
                }
            }
        }
    }
    if let Ok(meta) = fs::metadata(&dest)
        && meta.is_file()
    {
        removed_bytes = removed_bytes.saturating_add(meta.len());
    }
    let Ok(mut tmp) = tempfile::Builder::new()
        .prefix(".cache-")
        .suffix(".tmp")
        .tempfile_in(&dir)
    else {
        return;
    };
    if std::io::Write::write_all(tmp.as_file_mut(), bytes).is_err() {
        return;
    }
    if tmp.persist(&dest).is_err() {
        return;
    }

    let mut cache = app.cache.lock().unwrap();
    if let Some(pos) = cache.queue.iter().position(|f| f.folder == album) {
        let mut entry = cache.queue.remove(pos).unwrap();
        cache.used_bytes = cache.used_bytes.saturating_sub(entry.bytes);
        entry.bytes = entry
            .bytes
            .saturating_sub(removed_bytes)
            .saturating_add(new_size);
        cache.used_bytes = cache.used_bytes.saturating_add(entry.bytes);
        cache.queue.push_front(entry);
    } else {
        cache.used_bytes = cache.used_bytes.saturating_add(new_size);
        cache.queue.push_front(CacheFolder {
            folder: album,
            bytes: new_size,
        });
    }
    cache.evict_to(max_bytes, true);
    cache.save_queue();
}

pub(super) async fn page_response(app: &App, query: &Query) -> Result<Response> {
    let title = q(query, "title").to_owned();
    let chapter = {
        let s = q(query, "chapter").trim();
        (!s.is_empty()).then(|| s.to_owned())
    };
    let page: u64 = q(query, "page")
        .parse()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| error(400, "Invalid page number"))?;
    let app = app.clone();
    let hit = tokio::task::spawn_blocking(move || {
        read_page(&app, &title, chapter.as_deref(), page)
    })
    .await
    .map_err(|e| error(500, e.to_string()))?;
    let Some((bytes, mime)) = hit else {
        return Err(error(404, "Cache miss"));
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, max-age=86400"),
            (header::CONTENT_SECURITY_POLICY, "sandbox"),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app(dir: &Path, max_mb: u64) -> App {
        let cfg = json!({"cache": {"maxMb": max_mb}});
        let cache = load(dir, max_mb);
        Arc::new(StateData {
            dir: dir.to_path_buf(),
            config: Mutex::new(cfg),
            attempts: Mutex::default(),
            password_checks: Arc::new(tokio::sync::Semaphore::new(2)),
            client: Mutex::default(),
            jobs: Mutex::new(Vec::new()),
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
            cache: Mutex::new(cache),
            version_warning: Mutex::new(None),
            recent_errors: Mutex::default(),
            recent_warnings: Mutex::default(),
            started_at: now(),
            local_port: 0,
            desktop: false,
        })
    }

    #[test]
    fn caches_by_title_chapter_page_and_evicts_oldest_title_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path(), 1); // 1 MB limit

        // Album A (JM with chapter): 600 KB
        let chunk_a = vec![0xAAu8; 600 * 1024];
        put_page(&app, "Album: A/Test", Some("第1话"), 1, "image/jpeg", &chunk_a);
        let expected_path = tmp
            .path()
            .join("cache")
            .join("Album_ A_Test")
            .join("第1话")
            .join("00000001.jpeg");
        assert!(expected_path.is_file());
        assert_eq!(
            list_pages(&app, "Album: A/Test", Some("第1话"))["pages"],
            json!([1])
        );

        // Album B (EH, no chapter): 600 KB -> exceeds 1 MB, so Album A folder is popped!
        let chunk_b = vec![0xBBu8; 600 * 1024];
        put_page(&app, "Album B", None, 2, "image/png", &chunk_b);
        assert!(!tmp.path().join("cache").join("Album_ A_Test").exists());
        assert!(
            tmp.path()
                .join("cache")
                .join("Album B")
                .join("00000002.png")
                .is_file()
        );
        let (bytes, mime) = read_page(&app, "Album B", None, 2).unwrap();
        assert_eq!(bytes.len(), 600 * 1024);
        assert_eq!(mime, "image/png");
        assert_eq!(status(&app)["usedBytes"], json!(600 * 1024));
        assert_eq!(status(&app)["folders"], json!(1));

        // Clear cache removes everything
        clear(&app).unwrap();
        assert_eq!(status(&app)["usedBytes"], json!(0));
        assert_eq!(status(&app)["folders"], json!(0));
        assert!(!tmp.path().join("cache").join("Album B").exists());
    }
}
