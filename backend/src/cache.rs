use super::*;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

pub(super) const DEFAULT_MAX_MB: u64 = 768;
pub(super) const MAX_LIMIT_MB: u64 = 65_536;
const QUEUE_FILE: &str = "queue.json";
const COVERS_DIR: &str = "_covers";
const COVERS_QUEUE_FILE: &str = "_covers_queue.json";
const PATHS_DIR: &str = "_paths";
const PATHS_FILE: &str = "routes.json";

#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheFolder {
    folder: String,
    bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CoverEntry {
    file: String,
    key: String,
    bytes: u64,
}

pub(super) struct ImageCache {
    dir: PathBuf,
    /// Ordered newest -> oldest. Eviction pops from the back by title folder.
    queue: VecDeque<CacheFolder>,
    /// Ordered newest -> oldest cover image entries inside `_covers/`.
    cover_queue: VecDeque<CoverEntry>,
    /// Cached path/route mappings persisted in `_paths/routes.json`.
    routes: serde_json::Map<String, Value>,
    image_bytes: u64,
    cover_bytes: u64,
    path_bytes: u64,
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

fn file_len(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .unwrap_or(0)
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

fn cover_key(url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hex::encode(&hasher.finalize()[..16])
}

fn find_cover_file(covers_dir: &Path, key: &str) -> Option<(PathBuf, String, &'static str)> {
    if !covers_dir.is_dir() {
        return None;
    }
    for ext in IMAGE_EXTS {
        let filename = format!("{key}.{ext}");
        let candidate = covers_dir.join(&filename);
        if let Ok(meta) = fs::metadata(&candidate)
            && meta.is_file()
            && meta.len() > 0
        {
            return Some((candidate, filename, mime_for_ext(ext)));
        }
    }
    None
}

impl ImageCache {
    fn total_bytes(&self) -> u64 {
        self.image_bytes
            .saturating_add(self.cover_bytes)
            .saturating_add(self.path_bytes)
    }

    fn recompute_path_bytes(&mut self) {
        let q_len = if self.queue.is_empty() {
            0
        } else {
            file_len(&self.dir.join(QUEUE_FILE))
        };
        let c_len = if self.cover_queue.is_empty() {
            0
        } else {
            file_len(&self.dir.join(COVERS_QUEUE_FILE))
        };
        let r_len = if self.routes.is_empty() {
            0
        } else {
            file_len(&self.dir.join(PATHS_DIR).join(PATHS_FILE))
        };
        self.path_bytes = q_len.saturating_add(c_len).saturating_add(r_len);
    }

    fn save_queue(&mut self) {
        let names: Vec<&str> = self.queue.iter().map(|f| f.folder.as_str()).collect();
        let _ = save(&self.dir.join(QUEUE_FILE), &json!(names));
        self.recompute_path_bytes();
    }

    fn save_cover_queue(&mut self) {
        let entries: Vec<Value> = self
            .cover_queue
            .iter()
            .map(|c| json!({"file": c.file, "key": c.key}))
            .collect();
        let _ = save(&self.dir.join(COVERS_QUEUE_FILE), &json!(entries));
        self.recompute_path_bytes();
    }

    fn save_routes(&mut self) {
        let paths_dir = self.dir.join(PATHS_DIR);
        if self.routes.is_empty() {
            let _ = fs::remove_file(paths_dir.join(PATHS_FILE));
        } else if fs::create_dir_all(&paths_dir).is_ok() {
            let _ = save(&paths_dir.join(PATHS_FILE), &Value::Object(self.routes.clone()));
        }
        self.recompute_path_bytes();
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

    fn touch_cover(&mut self, key: &str) -> bool {
        if let Some(pos) = self.cover_queue.iter().position(|c| c.key == key) {
            if pos > 0 {
                if let Some(item) = self.cover_queue.remove(pos) {
                    self.cover_queue.push_front(item);
                }
                self.save_cover_queue();
            }
            return true;
        }
        false
    }

    fn remove_routes_for_album(&mut self, album: &str) -> bool {
        let prefix = format!("page:{album}/");
        let before = self.routes.len();
        self.routes.retain(|k, _| !k.starts_with(&prefix));
        self.routes.len() != before
    }

    fn remove_route_for_cover(&mut self, key: &str) -> bool {
        self.routes.remove(&format!("cover:{key}")).is_some()
    }

    fn evict_to(&mut self, max_bytes: u64, keep_head: bool) {
        let mut queue_changed = false;
        let mut covers_changed = false;
        let mut routes_changed = false;

        if max_bytes == 0 {
            for entry in self.queue.drain(..) {
                let _ = fs::remove_dir_all(self.dir.join(&entry.folder));
            }
            let covers_dir = self.dir.join(COVERS_DIR);
            for entry in self.cover_queue.drain(..) {
                let _ = fs::remove_file(covers_dir.join(&entry.file));
            }
            self.routes.clear();
            self.image_bytes = 0;
            self.cover_bytes = 0;
            let _ = fs::remove_file(self.dir.join(QUEUE_FILE));
            let _ = fs::remove_file(self.dir.join(COVERS_QUEUE_FILE));
            let _ = fs::remove_file(self.dir.join(PATHS_DIR).join(PATHS_FILE));
            self.path_bytes = 0;
            return;
        }

        let covers_dir = self.dir.join(COVERS_DIR);
        while self.total_bytes() > max_bytes {
            // Evict oldest album folders first when not protecting head, otherwise oldest covers.
            let can_evict_folder = if keep_head {
                self.queue.len() > 1
            } else {
                !self.queue.is_empty()
            };
            if can_evict_folder {
                let evicted = self.queue.pop_back().unwrap();
                let _ = fs::remove_dir_all(self.dir.join(&evicted.folder));
                self.image_bytes = self.image_bytes.saturating_sub(evicted.bytes);
                if self.remove_routes_for_album(&evicted.folder) {
                    routes_changed = true;
                }
                queue_changed = true;
            } else if let Some(evicted) = self.cover_queue.pop_back() {
                let _ = fs::remove_file(covers_dir.join(&evicted.file));
                self.cover_bytes = self.cover_bytes.saturating_sub(evicted.bytes);
                if self.remove_route_for_cover(&evicted.key) {
                    routes_changed = true;
                }
                covers_changed = true;
            } else {
                break;
            }
        }
        if queue_changed {
            self.save_queue();
        }
        if covers_changed {
            self.save_cover_queue();
        }
        if routes_changed {
            self.save_routes();
        }
    }
}

pub(super) fn load(data_dir: &Path, max_mb: u64) -> ImageCache {
    let dir = data_dir.join("cache");
    let _ = fs::create_dir_all(&dir);
    let saved_names = match read(&dir.join(QUEUE_FILE), json!([])) {
        Ok(Value::Array(names)) => names,
        _ => Vec::new(),
    };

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
                if name == COVERS_DIR || name == PATHS_DIR {
                    continue;
                }
                disk_folders.insert(name.to_owned(), dir_size(&entry.path()));
            }
        }
    }

    let mut queue = VecDeque::with_capacity(disk_folders.len());
    let mut image_bytes = 0u64;
    for entry in saved_names {
        if let Value::String(name) = entry
            && let Some(bytes) = disk_folders.remove(&name)
        {
            image_bytes = image_bytes.saturating_add(bytes);
            queue.push_back(CacheFolder {
                folder: name,
                bytes,
            });
        }
    }
    let mut extras: Vec<(String, u64)> = disk_folders.into_iter().collect();
    extras.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, bytes) in extras {
        image_bytes = image_bytes.saturating_add(bytes);
        queue.push_back(CacheFolder {
            folder: name,
            bytes,
        });
    }

    // Load cover cache entries from `_covers/`
    let covers_dir = dir.join(COVERS_DIR);
    let mut disk_covers: HashMap<String, u64> = HashMap::new();
    if let Ok(entries) = fs::read_dir(&covers_dir) {
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            if let Some(name) = entry.file_name().to_str()
                && !name.starts_with('.')
            {
                disk_covers.insert(name.to_owned(), meta.len());
            }
        }
    }
    let saved_covers = match read(&dir.join(COVERS_QUEUE_FILE), json!([])) {
        Ok(Value::Array(rows)) => rows,
        _ => Vec::new(),
    };
    let mut cover_queue = VecDeque::with_capacity(disk_covers.len());
    let mut cover_bytes = 0u64;
    for row in saved_covers {
        let file = string(&row["file"]).to_owned();
        if file.is_empty() {
            continue;
        }
        if let Some(bytes) = disk_covers.remove(&file) {
            let key = {
                let k = string(&row["key"]);
                if k.is_empty() {
                    file.split('.').next().unwrap_or(&file).to_owned()
                } else {
                    k.to_owned()
                }
            };
            cover_bytes = cover_bytes.saturating_add(bytes);
            cover_queue.push_back(CoverEntry { file, key, bytes });
        }
    }
    let mut extra_covers: Vec<(String, u64)> = disk_covers.into_iter().collect();
    extra_covers.sort_by(|a, b| a.0.cmp(&b.0));
    for (file, bytes) in extra_covers {
        let key = file.split('.').next().unwrap_or(&file).to_owned();
        cover_bytes = cover_bytes.saturating_add(bytes);
        cover_queue.push_back(CoverEntry { file, key, bytes });
    }

    let routes = match read(&dir.join(PATHS_DIR).join(PATHS_FILE), json!({})) {
        Ok(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };

    let mut cache = ImageCache {
        dir,
        queue,
        cover_queue,
        routes,
        image_bytes,
        cover_bytes,
        path_bytes: 0,
    };
    cache.recompute_path_bytes();
    cache.evict_to(max_bytes_for(max_mb), false);
    if !cache.queue.is_empty() {
        cache.save_queue();
    }
    if !cache.cover_queue.is_empty() {
        cache.save_cover_queue();
    }
    cache
}

pub(super) fn status(app: &App) -> Value {
    let max_mb = saved_max_mb(&app.config());
    let max_bytes = max_bytes_for(max_mb);
    let cache = app.cache.lock().unwrap();
    let used_bytes = cache.total_bytes();
    let ugi_stats = app.ugi.stats();
    let search_cache_bytes = app
        .search_sessions
        .approx_bytes()
        .saturating_add(app.stream_sessions.approx_bytes());
    let visual_cache_bytes = app.preferences.visual_cache_bytes();
    let rec_snapshot_bytes = app.recommendations.disk_bytes();
    let exposure_bytes = app.exposure.disk_bytes();
    let total_used_bytes = used_bytes
        .saturating_add(ugi_stats.disk_bytes)
        .saturating_add(search_cache_bytes)
        .saturating_add(visual_cache_bytes)
        .saturating_add(rec_snapshot_bytes);
    let free_bytes = max_bytes.saturating_sub(total_used_bytes);
    let reclaimable_bytes = cache
        .image_bytes
        .saturating_add(cache.cover_bytes)
        .saturating_add(cache.path_bytes)
        .saturating_add(search_cache_bytes)
        .saturating_add(visual_cache_bytes)
        .saturating_add(rec_snapshot_bytes)
        .saturating_add(ugi_stats.reclaimable_bytes_est);
    json!({
        "usedBytes": total_used_bytes,
        "imageBytes": cache.image_bytes,
        "coverBytes": cache.cover_bytes,
        "pathBytes": cache.path_bytes,
        "ugiBytes": ugi_stats.disk_bytes,
        "ugiSoftLimitBytes": ugi_stats.soft_limit_bytes,
        "ugiMemCacheBytes": ugi_stats.mem_cache_bytes,
        "ugiProtectedWorks": ugi_stats.protected_works,
        "ugiTemporaryWorks": ugi_stats.temporary_works,
        "ugiReclaimableBytes": ugi_stats.reclaimable_bytes_est,
        "ugiOverSoftCap": ugi_stats.protected_over_soft_cap,
        "searchCacheBytes": search_cache_bytes,
        "visualCacheBytes": visual_cache_bytes,
        "recSnapshotBytes": rec_snapshot_bytes,
        "exposureBytes": exposure_bytes,
        "reclaimableBytes": reclaimable_bytes,
        "freeBytes": free_bytes,
        "maxBytes": max_bytes,
        "maxMb": max_mb,
        "folders": cache.queue.len(),
        "covers": cache.cover_queue.len(),
        "paths": cache.routes.len(),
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
        let ugi_bytes = app.ugi.disk_bytes();
        let budget_for_media = max_bytes_for(max_mb).saturating_sub(ugi_bytes);
        cache.evict_to(budget_for_media, false);
    }
    let _ = app.ugi.enforce_soft_limit();
    Ok(status(app))
}

pub(super) fn clear(app: &App) -> Result<Value> {
    let mut cache = app.cache.lock().unwrap();
    let root = cache.dir.clone();
    for entry in cache.queue.drain(..) {
        let _ = fs::remove_dir_all(root.join(&entry.folder));
    }
    cache.cover_queue.clear();
    cache.routes.clear();
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.metadata().is_ok_and(|m| m.is_dir()) {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
    }
    cache.image_bytes = 0;
    cache.cover_bytes = 0;
    cache.path_bytes = 0;
    drop(cache);
    app.search_sessions.clear();
    app.stream_sessions.clear();
    app.recommendations.clear_cache();
    let _ = app.preferences.clear_visual_cache(None);
    let _ = app.ugi.clear_reclaimable();
    Ok(status(app))
}

/// Clears only reclaimable UGI temporary data while strictly preserving protected
/// history, favorite, download, and manually confirmed Work identities.
pub(super) fn clear_ugi(app: &App) -> Result<Value> {
    let _ = app.ugi.clear_reclaimable()?;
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

pub(super) fn read_cover(app: &App, url: &str) -> Option<(Vec<u8>, &'static str)> {
    let url = url.trim();
    if url.is_empty() || saved_max_mb(&app.config()) == 0 {
        return None;
    }
    let key = cover_key(url);
    let covers_dir = {
        let cache = app.cache.lock().unwrap();
        cache.dir.join(COVERS_DIR)
    };
    let (file, _, mime) = find_cover_file(&covers_dir, &key)?;
    let bytes = fs::read(&file).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let mut cache = app.cache.lock().unwrap();
    cache.touch_cover(&key);
    Some((bytes, mime))
}

pub(super) fn put_cover(app: &App, url: &str, mime: &str, bytes: &[u8]) {
    let url = url.trim();
    if url.is_empty() || bytes.is_empty() {
        return;
    }
    let max_bytes = max_bytes_for(saved_max_mb(&app.config()));
    let new_size = bytes.len() as u64;
    if max_bytes == 0 || new_size > max_bytes {
        return;
    }
    let key = cover_key(url);
    let covers_dir = {
        let mut cache = app.cache.lock().unwrap();
        let covers_dir = cache.dir.join(COVERS_DIR);
        let existing_bytes = cache
            .cover_queue
            .iter()
            .find(|c| c.key == key)
            .map(|c| c.bytes)
            .unwrap_or(0);
        let projected = cache
            .total_bytes()
            .saturating_sub(existing_bytes)
            .saturating_add(new_size);
        if projected > max_bytes {
            let mut needed = projected - max_bytes;
            let mut covers_changed = false;
            let mut queue_changed = false;
            let mut routes_changed = false;
            while needed > 0 {
                if let Some(last) = cache.cover_queue.back()
                    && last.key != key
                {
                    let evicted = cache.cover_queue.pop_back().unwrap();
                    let _ = fs::remove_file(covers_dir.join(&evicted.file));
                    cache.cover_bytes = cache.cover_bytes.saturating_sub(evicted.bytes);
                    if cache.remove_route_for_cover(&evicted.key) {
                        routes_changed = true;
                    }
                    needed = needed.saturating_sub(evicted.bytes);
                    covers_changed = true;
                } else if let Some(evicted) = cache.queue.pop_back() {
                    let _ = fs::remove_dir_all(cache.dir.join(&evicted.folder));
                    cache.image_bytes = cache.image_bytes.saturating_sub(evicted.bytes);
                    if cache.remove_routes_for_album(&evicted.folder) {
                        routes_changed = true;
                    }
                    needed = needed.saturating_sub(evicted.bytes);
                    queue_changed = true;
                } else {
                    break;
                }
            }
            if covers_changed {
                cache.save_cover_queue();
            }
            if queue_changed {
                cache.save_queue();
            }
            if routes_changed {
                cache.save_routes();
            }
        }
        covers_dir
    };

    if fs::create_dir_all(&covers_dir).is_err() {
        return;
    }
    let ext = ext_for_mime(mime);
    let filename = format!("{key}.{ext}");
    let dest = covers_dir.join(&filename);
    for old_ext in IMAGE_EXTS {
        let candidate = covers_dir.join(format!("{key}.{old_ext}"));
        if candidate != dest {
            let _ = fs::remove_file(&candidate);
        }
    }
    let Ok(mut tmp) = tempfile::Builder::new()
        .prefix(".cover-")
        .suffix(".tmp")
        .tempfile_in(&covers_dir)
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
    if let Some(pos) = cache.cover_queue.iter().position(|c| c.key == key) {
        let old = cache.cover_queue.remove(pos).unwrap();
        cache.cover_bytes = cache.cover_bytes.saturating_sub(old.bytes);
    }
    cache.cover_bytes = cache.cover_bytes.saturating_add(new_size);
    cache.cover_queue.push_front(CoverEntry {
        file: filename.clone(),
        key: key.clone(),
        bytes: new_size,
    });
    cache.routes.insert(
        format!("cover:{key}"),
        json!({"url": url, "path": format!("{COVERS_DIR}/{filename}"), "mime": mime}),
    );
    cache.save_cover_queue();
    cache.save_routes();
    cache.evict_to(max_bytes, true);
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
        // Evict oldest folders (or covers) before writing if needed.
        let projected_total = cache
            .total_bytes()
            .saturating_sub(existing_bytes)
            .saturating_add(new_size);
        if projected_total > max_bytes {
            let mut needed = projected_total - max_bytes;
            let mut queue_changed = false;
            let mut covers_changed = false;
            let mut routes_changed = false;
            let covers_dir = cache.dir.join(COVERS_DIR);
            while needed > 0 {
                if let Some(last) = cache.queue.back()
                    && last.folder != album
                {
                    let evicted = cache.queue.pop_back().unwrap();
                    let _ = fs::remove_dir_all(cache.dir.join(&evicted.folder));
                    cache.image_bytes = cache.image_bytes.saturating_sub(evicted.bytes);
                    if cache.remove_routes_for_album(&evicted.folder) {
                        routes_changed = true;
                    }
                    needed = needed.saturating_sub(evicted.bytes);
                    queue_changed = true;
                } else if let Some(evicted) = cache.cover_queue.pop_back() {
                    let _ = fs::remove_file(covers_dir.join(&evicted.file));
                    cache.cover_bytes = cache.cover_bytes.saturating_sub(evicted.bytes);
                    if cache.remove_route_for_cover(&evicted.key) {
                        routes_changed = true;
                    }
                    needed = needed.saturating_sub(evicted.bytes);
                    covers_changed = true;
                } else {
                    break;
                }
            }
            if queue_changed {
                cache.save_queue();
            }
            if covers_changed {
                cache.save_cover_queue();
            }
            if routes_changed {
                cache.save_routes();
            }
        }
        (album, dir)
    };

    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let ext = ext_for_mime(mime);
    let filename = format!("{page:08}.{ext}");
    let dest = dir.join(&filename);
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

    let rel_path = match chapter.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ch) => format!("{album}/{}/{filename}", sanitize_segment(ch, "chapter", 64)),
        None => format!("{album}/{filename}"),
    };
    let route_key = match chapter.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ch) => format!("page:{album}/{ch}/{page}"),
        None => format!("page:{album}/{page}"),
    };

    let mut cache = app.cache.lock().unwrap();
    if let Some(pos) = cache.queue.iter().position(|f| f.folder == album) {
        let mut entry = cache.queue.remove(pos).unwrap();
        cache.image_bytes = cache.image_bytes.saturating_sub(entry.bytes);
        entry.bytes = entry
            .bytes
            .saturating_sub(removed_bytes)
            .saturating_add(new_size);
        cache.image_bytes = cache.image_bytes.saturating_add(entry.bytes);
        cache.queue.push_front(entry);
    } else {
        cache.image_bytes = cache.image_bytes.saturating_add(new_size);
        cache.queue.push_front(CacheFolder {
            folder: album,
            bytes: new_size,
        });
    }
    cache
        .routes
        .insert(route_key, json!({"path": rel_path, "mime": mime}));
    cache.save_queue();
    cache.save_routes();
    cache.evict_to(max_bytes, true);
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
            config: Mutex::new(Arc::new(cfg)),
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
            providers: Arc::new(providers::build_default_registry()),
            plugins: Arc::new(plugins::PluginManager::new(dir.join("plugin"))),
            utd: Arc::new(utd::UtdService::open_dir(dir.to_path_buf())),
            ugi: Arc::new(gallery_index::UgiService::open_dir(dir.to_path_buf())),
            exposure: Arc::new(search::ExposureService::open_dir(dir.to_path_buf())),
            preferences: Arc::new(search::PreferenceService::open_dir(dir.to_path_buf())),
            priority: Arc::new(search::TaskPriorityCoordinator::default()),
            recommendations: Arc::new(search::RecommendationService::open_dir(dir.to_path_buf())),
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

        // Cover image: 100 KB
        let cover_bytes = vec![0xCCu8; 100 * 1024];
        put_cover(&app, "https://example.test/cover1.webp", "image/webp", &cover_bytes);
        let (read_cov, cov_mime) = read_cover(&app, "https://example.test/cover1.webp").unwrap();
        assert_eq!(read_cov.len(), 100 * 1024);
        assert_eq!(cov_mime, "image/webp");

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
        let st = status(&app);
        assert_eq!(st["imageBytes"], json!(600 * 1024));
        assert_eq!(st["coverBytes"], json!(100 * 1024));
        assert!(st["pathBytes"].as_u64().unwrap() > 0);
        assert_eq!(
            st["usedBytes"].as_u64().unwrap(),
            st["imageBytes"].as_u64().unwrap()
                + st["coverBytes"].as_u64().unwrap()
                + st["pathBytes"].as_u64().unwrap()
                + st["ugiBytes"].as_u64().unwrap()
                + st["searchCacheBytes"].as_u64().unwrap()
        );
        assert_eq!(st["folders"], json!(1));
        assert_eq!(st["covers"], json!(1));

        // Clear cache removes all media/path/session caches while keeping UGI schema healthy
        clear(&app).unwrap();
        let after = status(&app);
        assert_eq!(after["imageBytes"], json!(0));
        assert_eq!(after["coverBytes"], json!(0));
        assert_eq!(after["pathBytes"], json!(0));
        assert_eq!(after["searchCacheBytes"], json!(0));
        assert_eq!(after["usedBytes"], after["ugiBytes"]);
        assert_eq!(after["folders"], json!(0));
        assert_eq!(after["covers"], json!(0));
        assert!(!tmp.path().join("cache").join("Album B").exists());
    }
}
