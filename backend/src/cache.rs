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
const SLRU_INDEX_FILE: &str = "_slru_index.json";
const VISUAL_EMB_DIR: &str = "_visual_embeddings";

pub(crate) fn image_cache_key(album: &str) -> String {
    format!("img:{album}")
}

pub(crate) fn cover_cache_key(key: &str) -> String {
    format!("cov:{key}")
}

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
    queue_dirty: bool,
    cover_queue_dirty: bool,
    routes_dirty: bool,
    dirty_ops: u32,
    last_flush_at: u64,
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

use crate::dir_size;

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

fn save_index_fast(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("cache directory"))?;
    {
        let mut writer = io::BufWriter::new(file.as_file_mut());
        serde_json::to_writer(&mut writer, value).map_err(|e| error(500, e.to_string()))?;
        writer.flush()?;
    }
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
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
            file_len(&self.dir.join(QUEUE_FILE)).max((self.queue.len() as u64) * 24)
        };
        let c_len = if self.cover_queue.is_empty() {
            0
        } else {
            file_len(&self.dir.join(COVERS_QUEUE_FILE)).max((self.cover_queue.len() as u64) * 56)
        };
        let r_len = if self.routes.is_empty() {
            0
        } else {
            file_len(&self.dir.join(PATHS_DIR).join(PATHS_FILE))
                .max((self.routes.len() as u64) * 72)
        };
        self.path_bytes = q_len.saturating_add(c_len).saturating_add(r_len);
    }

    fn save_queue(&mut self) {
        let names: Vec<&str> = self.queue.iter().map(|f| f.folder.as_str()).collect();
        let _ = save_index_fast(&self.dir.join(QUEUE_FILE), &json!(names));
        self.queue_dirty = false;
        self.recompute_path_bytes();
    }

    fn save_cover_queue(&mut self) {
        let entries: Vec<Value> = self
            .cover_queue
            .iter()
            .map(|c| json!({"file": c.file, "key": c.key}))
            .collect();
        let _ = save_index_fast(&self.dir.join(COVERS_QUEUE_FILE), &json!(entries));
        self.cover_queue_dirty = false;
        self.recompute_path_bytes();
    }

    fn save_routes(&mut self) {
        let paths_dir = self.dir.join(PATHS_DIR);
        if self.routes.is_empty() {
            let _ = fs::remove_file(paths_dir.join(PATHS_FILE));
        } else if fs::create_dir_all(&paths_dir).is_ok() {
            let _ = save_index_fast(&paths_dir.join(PATHS_FILE), &Value::Object(self.routes.clone()));
        }
        self.routes_dirty = false;
        self.recompute_path_bytes();
    }

    fn flush_dirty(&mut self, force: bool) {
        if !self.queue_dirty && !self.cover_queue_dirty && !self.routes_dirty {
            return;
        }
        let ts = now();
        if !force && self.dirty_ops < 24 && ts.saturating_sub(self.last_flush_at) < 3_000 {
            self.recompute_path_bytes();
            return;
        }
        if self.queue_dirty {
            self.save_queue();
        }
        if self.cover_queue_dirty {
            self.save_cover_queue();
        }
        if self.routes_dirty {
            self.save_routes();
        }
        self.dirty_ops = 0;
        self.last_flush_at = ts;
    }

    fn touch(&mut self, folder: &str) -> bool {
        if let Some(pos) = self.queue.iter().position(|f| f.folder == folder) {
            if pos > 0 {
                if let Some(item) = self.queue.remove(pos) {
                    self.queue.push_front(item);
                }
                self.queue_dirty = true;
                self.dirty_ops = self.dirty_ops.saturating_add(1);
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
                self.cover_queue_dirty = true;
                self.dirty_ops = self.dirty_ops.saturating_add(1);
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
                if name == COVERS_DIR || name == PATHS_DIR || name == VISUAL_EMB_DIR {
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
        queue_dirty: false,
        cover_queue_dirty: false,
        routes_dirty: false,
        dirty_ops: 0,
        last_flush_at: now(),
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

/// Reconciles on-disk `ImageCache` folders & covers into `GlobalCacheManager` on startup
/// (smoothly migrating legacy caches and recovering accurate sizes after crash).
pub(crate) fn reconcile_with_manager(
    cache: &ImageCache,
    mgr: &crate::cache_manager::GlobalCacheManager,
) {
    let mut live_imgs = std::collections::HashSet::new();
    for f in &cache.queue {
        let key = image_cache_key(&f.folder);
        live_imgs.insert(key.clone());
        mgr.sync_existing_object(&key, "image", f.bytes, Some(f.folder.clone()), true);
    }
    mgr.retain_keys_for_type("image", &live_imgs);

    let mut live_covs = std::collections::HashSet::new();
    for c in &cache.cover_queue {
        let key = cover_cache_key(&c.key);
        live_covs.insert(key.clone());
        mgr.sync_existing_object(
            &key,
            "cover",
            c.bytes,
            Some(format!("{COVERS_DIR}/{}", c.file)),
            false,
        );
    }
    mgr.retain_keys_for_type("cover", &live_covs);
    mgr.reconcile_visual_embeddings_on_disk();
}

/// External non-SLRU bytes counted inside the unified global budget (zero double-counting),
/// alongside per-category breakdown for proportional Global Pop Out scheduling.
pub(crate) fn external_used_breakdown(app: &App) -> (u64, Vec<(&'static str, u64)>) {
    let path_bytes = app.cache.lock().unwrap().path_bytes;
    let ugi_bytes = app.ugi.disk_bytes();
    let search_bytes = app
        .search_sessions
        .approx_bytes()
        .saturating_add(app.stream_sessions.approx_bytes())
        .saturating_add(app.recommendations.disk_bytes());
    let total = path_bytes
        .saturating_add(ugi_bytes)
        .saturating_add(search_bytes);
    (
        total,
        vec![
            ("path", path_bytes),
            ("ugi", ugi_bytes),
            ("search", search_bytes),
        ],
    )
}

pub(crate) fn external_used_bytes(app: &App) -> u64 {
    external_used_breakdown(app).0
}

/// Applies per-category Weighted SLRU Pop Out evictions to disk and keeps legacy `ImageCache`
/// queues in sync. Evicting a cover file NEVER deletes its UGI fingerprint!
pub(crate) fn apply_evictions(app: &App, evicted: &[crate::cache_manager::EvictedObject]) {
    if evicted.is_empty() {
        return;
    }
    app.cache_mgr.delete_evicted_disk_files(evicted);
    let mut cache = app.cache.lock().unwrap();
    let mut queue_changed = false;
    let mut covers_changed = false;
    let mut routes_changed = false;
    let mut ugi_work_ids: Vec<String> = Vec::new();
    for item in evicted {
        match item.cache_type.as_str() {
            "image" => {
                let folder = item.key.strip_prefix("img:").unwrap_or(&item.key);
                if let Some(pos) = cache.queue.iter().position(|f| f.folder == folder) {
                    let removed = cache.queue.remove(pos).unwrap();
                    cache.image_bytes = cache.image_bytes.saturating_sub(removed.bytes);
                    if cache.remove_routes_for_album(&removed.folder) {
                        routes_changed = true;
                    }
                    queue_changed = true;
                }
            }
            "cover" => {
                // Evict only the cover file; persisted 176 B UGI fingerprints remain valid!
                let ckey = item.key.strip_prefix("cov:").unwrap_or(&item.key);
                if let Some(pos) = cache.cover_queue.iter().position(|c| c.key == ckey) {
                    let removed = cache.cover_queue.remove(pos).unwrap();
                    cache.cover_bytes = cache.cover_bytes.saturating_sub(removed.bytes);
                    if cache.remove_route_for_cover(&removed.key) {
                        routes_changed = true;
                    }
                    covers_changed = true;
                }
            }
            "ugi" => {
                if let Some(wid) = item.key.strip_prefix("ugi:wk:") {
                    ugi_work_ids.push(wid.to_owned());
                }
            }
            _ => {}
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
    drop(cache);
    for wid in ugi_work_ids {
        let _ = app.ugi.evict_work_cache_entry(&wid);
    }
}

/// Runs a high-watermark (95% -> 85%) batched proportional Global Pop Out sweep when needed.
pub(crate) fn sweep_if_high_watermark(app: &App, keep_keys: &[&str]) -> usize {
    let max_bytes = max_bytes_for(saved_max_mb(&app.config()));
    if max_bytes == 0 {
        return 0;
    }
    let (ext, breakdown) = external_used_breakdown(app);
    let evicted =
        app.cache_mgr
            .pop_out_with_external_breakdown(ext, &breakdown, max_bytes, None, keep_keys);
    let count = evicted.len();
    if count > 0 {
        apply_evictions(app, &evicted);
    }
    // If global pressure is still above Low Watermark and UGI has reclaimable temporary data
    // exceeding its 12% dynamic soft target, reclaim a batch of temporary UGI entries cleanly.
    let low_bytes = ((max_bytes as f64) * crate::cache_manager::LOW_WATERMARK_RATIO) as u64;
    let ugi_target = ((max_bytes as f64) * crate::cache_manager::QUOTA_UGI) as u64;
    let ugi_disk = app.ugi.disk_bytes();
    let total_now = {
        let c = app.cache.lock().unwrap();
        c.total_bytes()
    }
    .saturating_add(ugi_disk)
    .saturating_add(app.cache_mgr.visual_embedding_stats().0);
    if total_now > low_bytes && ugi_disk > ugi_target {
        let _ = app.ugi.evict_reclaimable_batch(128);
    }
    count
}

/// Flushes any batched dirty cache index metadata to disk (called on periodic sweeper & shutdown).
pub(crate) fn flush_dirty_metadata(app: &App) {
    let mut cache = app.cache.lock().unwrap();
    cache.flush_dirty(true);
}

/// Spawns the low-overhead background watermark sweeper so batch Pop Out never blocks
/// active search or reading threads.
pub(crate) fn spawn_watermark_sweeper(app: App) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(15));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            flush_dirty_metadata(&app);
            if app.priority.active_high_priority_count() > 0 {
                continue;
            }
            let _ = sweep_if_high_watermark(&app, &[]);
        }
    })
}

pub(crate) fn status(app: &App) -> Value {
    let max_mb = saved_max_mb(&app.config());
    let max_bytes = max_bytes_for(max_mb);
    let (image_bytes, cover_bytes, path_bytes, folders, covers, paths) = {
        let cache = app.cache.lock().unwrap();
        (
            cache.image_bytes,
            cache.cover_bytes,
            cache.path_bytes,
            cache.queue.len(),
            cache.cover_queue.len(),
            cache.routes.len(),
        )
    };
    let ugi_stats = app.ugi.stats();
    let search_cache_bytes = app
        .search_sessions
        .approx_bytes()
        .saturating_add(app.stream_sessions.approx_bytes());
    let (visual_emb_bytes, visual_emb_count) = app.cache_mgr.visual_embedding_stats();
    let rec_snapshot_bytes = app.recommendations.disk_bytes();
    let combined_search_bytes = search_cache_bytes.saturating_add(rec_snapshot_bytes);
    let model_weights_bytes = app
        .visual
        .dir_bytes()
        .max(app.preferences.model_weights_bytes());
    let exposure_bytes = app.exposure.disk_bytes();

    let total_used_bytes = image_bytes
        .saturating_add(cover_bytes)
        .saturating_add(path_bytes)
        .saturating_add(ugi_stats.disk_bytes)
        .saturating_add(combined_search_bytes)
        .saturating_add(visual_emb_bytes);

    let ugi_protected_bytes = ugi_stats
        .disk_bytes
        .saturating_sub(ugi_stats.reclaimable_bytes_est);
    let ugi_total_items = (ugi_stats.protected_works + ugi_stats.temporary_works) as usize;

    let diag = app.cache_mgr.diagnostics(
        total_used_bytes,
        ugi_protected_bytes,
        max_bytes,
        &[
            ("path", path_bytes, paths, path_bytes, 0),
            (
                "ugi",
                ugi_stats.disk_bytes,
                ugi_total_items,
                ugi_stats.reclaimable_bytes_est,
                ugi_protected_bytes,
            ),
            (
                "search",
                combined_search_bytes,
                usize::from(search_cache_bytes > 0) + usize::from(rec_snapshot_bytes > 0),
                combined_search_bytes,
                0,
            ),
        ],
    );

    let protected_bytes = ugi_protected_bytes.saturating_add(diag.pinned_bytes);
    let protected_over_global_cap = max_bytes > 0 && protected_bytes > max_bytes;
    let free_bytes = max_bytes.saturating_sub(total_used_bytes);
    let reclaimable_bytes = total_used_bytes.saturating_sub(protected_bytes);

    json!({
        "usedBytes": total_used_bytes,
        "imageBytes": image_bytes,
        "coverBytes": cover_bytes,
        "pathBytes": path_bytes,
        "ugiBytes": ugi_stats.disk_bytes,
        "ugiLogicalBytes": ugi_stats.logical_bytes,
        "ugiFreelistBytes": ugi_stats.freelist_bytes,
        "ugiMemCacheBytes": ugi_stats.mem_cache_bytes,
        "ugiProtectedWorks": ugi_stats.protected_works,
        "ugiTemporaryWorks": ugi_stats.temporary_works,
        "ugiFingerprints": ugi_stats.fingerprint_count,
        "ugiReclaimableBytes": ugi_stats.reclaimable_bytes_est,
        "searchCacheBytes": search_cache_bytes,
        "visualCacheBytes": visual_emb_bytes,
        "visualEmbeddingBytes": visual_emb_bytes,
        "visualEmbeddingCount": visual_emb_count,
        "recSnapshotBytes": rec_snapshot_bytes,
        "modelWeightsBytes": model_weights_bytes,
        "exposureBytes": exposure_bytes,
        "protectedBytes": protected_bytes,
        "pinnedBytes": diag.pinned_bytes,
        "reservedBytes": diag.reserved_bytes,
        "protectedOverGlobalCap": protected_over_global_cap,
        "reclaimableBytes": reclaimable_bytes,
        "freeBytes": free_bytes,
        "maxBytes": max_bytes,
        "maxMb": max_mb,
        "folders": folders,
        "covers": covers,
        "paths": paths,
        "scheduler": diag,
    })
}

pub(crate) fn set_max_mb(app: &App, max_mb: u64) -> Result<Value> {
    if max_mb > MAX_LIMIT_MB {
        return Err(error(
            400,
            format!("缓存大小需在 0–{MAX_LIMIT_MB} MB 之间"),
        ));
    }
    app.patch(json!({"cache": {"maxMb": max_mb}}))?;
    let max_bytes = max_bytes_for(max_mb);
    let (ext, breakdown) = external_used_breakdown(app);
    let evicted = app.cache_mgr.pop_out_with_external_breakdown(
        ext,
        &breakdown,
        max_bytes,
        Some(max_bytes),
        &[],
    );
    apply_evictions(app, &evicted);
    if max_bytes == 0 {
        let mut cache = app.cache.lock().unwrap();
        if cache.queue.is_empty() && cache.cover_queue.is_empty() {
            cache.routes.clear();
            let _ = fs::remove_file(cache.dir.join(QUEUE_FILE));
            let _ = fs::remove_file(cache.dir.join(COVERS_QUEUE_FILE));
            let _ = fs::remove_file(cache.dir.join(PATHS_DIR).join(PATHS_FILE));
            cache.path_bytes = 0;
        }
    }
    Ok(status(app))
}

pub(crate) fn clear(app: &App) -> Result<Value> {
    {
        let mut cache = app.cache.lock().unwrap();
        let root = cache.dir.clone();
        let covers_dir = root.join(COVERS_DIR);
        let mut kept_queue = VecDeque::new();
        let mut kept_image_bytes = 0u64;
        for entry in cache.queue.drain(..) {
            if app.cache_mgr.is_pinned(&image_cache_key(&entry.folder)) {
                kept_image_bytes = kept_image_bytes.saturating_add(entry.bytes);
                kept_queue.push_back(entry);
            } else {
                let _ = fs::remove_dir_all(root.join(&entry.folder));
            }
        }
        let mut kept_covers = VecDeque::new();
        let mut kept_cover_bytes = 0u64;
        for entry in cache.cover_queue.drain(..) {
            if app.cache_mgr.is_pinned(&cover_cache_key(&entry.key)) {
                kept_cover_bytes = kept_cover_bytes.saturating_add(entry.bytes);
                kept_covers.push_back(entry);
            } else {
                let _ = fs::remove_file(covers_dir.join(&entry.file));
            }
        }
        cache.queue = kept_queue;
        cache.cover_queue = kept_covers;
        cache.image_bytes = kept_image_bytes;
        cache.cover_bytes = kept_cover_bytes;
        cache.routes.clear();
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == SLRU_INDEX_FILE || name == COVERS_DIR {
                    continue;
                }
                if cache.queue.iter().any(|q| q.folder == name) {
                    continue;
                }
                if entry.metadata().is_ok_and(|m| m.is_dir()) {
                    let _ = fs::remove_dir_all(&path);
                } else {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        cache.recompute_path_bytes();
    }
    app.cache_mgr.clear_all();
    app.search_sessions.clear();
    app.stream_sessions.clear();
    app.recommendations.clear_cache();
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

pub(crate) fn read_cover(app: &App, url: &str) -> Option<(Vec<u8>, &'static str)> {
    read_cover_with_mode(app, url, false)
}

pub(crate) fn read_cover_with_mode(
    app: &App,
    url: &str,
    is_background: bool,
) -> Option<(Vec<u8>, &'static str)> {
    let url = url.trim();
    if url.is_empty() || saved_max_mb(&app.config()) == 0 {
        return None;
    }
    let key = cover_key(url);
    let obj_key = cover_cache_key(&key);
    let _pin = app.cache_mgr.pin(&obj_key);
    let covers_dir = {
        let cache = app.cache.lock().unwrap();
        cache.dir.join(COVERS_DIR)
    };
    let (file, _, mime) = find_cover_file(&covers_dir, &key)?;
    let bytes = fs::read(&file).ok()?;
    if bytes.is_empty() {
        return None;
    }
    if !is_background {
        let mut cache = app.cache.lock().unwrap();
        cache.touch_cover(&key);
    }
    app.cache_mgr.record_access(&obj_key, is_background);
    Some((bytes, mime))
}

pub(crate) fn put_cover(app: &App, url: &str, mime: &str, bytes: &[u8]) {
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
    let obj_key = cover_cache_key(&key);
    let (covers_dir, existing_bytes) = {
        let cache = app.cache.lock().unwrap();
        let covers_dir = cache.dir.join(COVERS_DIR);
        let existing_bytes = cache
            .cover_queue
            .iter()
            .find(|c| c.key == key)
            .map(|c| c.bytes)
            .unwrap_or(0);
        (covers_dir, existing_bytes)
    };

    // Atomic pre-write capacity reservation via GlobalCacheManager (Proportional Pop Out if needed)
    let delta = new_size.saturating_sub(existing_bytes);
    let reservation = if delta > 0 {
        let (ext, breakdown) = external_used_breakdown(app);
        match app.cache_mgr.try_reserve(delta, ext, max_bytes) {
            Some(r) => Some(r),
            None => {
                let target = max_bytes.saturating_sub(delta);
                let evicted = app.cache_mgr.pop_out_with_external_breakdown(
                    ext,
                    &breakdown,
                    max_bytes,
                    Some(target),
                    &[&obj_key],
                );
                apply_evictions(app, &evicted);
                let ext2 = external_used_bytes(app);
                match app.cache_mgr.try_reserve(delta, ext2, max_bytes) {
                    Some(r) => Some(r),
                    None => return, // Graceful skip: preserve hard limit & pinned caches
                }
            }
        }
    } else {
        None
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

    {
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
        cache.cover_queue_dirty = true;
        cache.routes_dirty = true;
        cache.dirty_ops = cache.dirty_ops.saturating_add(1);
        cache.flush_dirty(false);
    }
    app.cache_mgr.register_write(
        &obj_key,
        "cover",
        new_size,
        Some(format!("{COVERS_DIR}/{filename}")),
        false,
        None,
    );
    if let Some(res) = reservation {
        res.commit();
    }
    let _ = sweep_if_high_watermark(app, &[&obj_key]);

    // Asynchronously extract & persist the 176 B cover fingerprint into UGI without blocking
    // cover delivery or search first paint! Reuses existing fingerprints automatically.
    let ugi_bg = app.ugi.clone();
    let url_owned = url.to_owned();
    let bytes_owned = bytes.to_vec();
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(move || {
            let _ = ugi_bg.cache_cover_url_fingerprint(&url_owned, &bytes_owned);
        });
    } else {
        let _ = ugi_bg.cache_cover_url_fingerprint(&url_owned, &bytes_owned);
    }

    // Visual preference embeddings are computed on the configured daily fixed schedule
    // rather than in real-time during cover browsing/search to keep foreground loading fast.
}

pub(crate) fn read_page(
    app: &App,
    title: &str,
    chapter: Option<&str>,
    page: u64,
) -> Option<(Vec<u8>, &'static str)> {
    read_page_with_mode(app, title, chapter, page, false)
}

pub(crate) fn read_page_with_mode(
    app: &App,
    title: &str,
    chapter: Option<&str>,
    page: u64,
    is_background: bool,
) -> Option<(Vec<u8>, &'static str)> {
    if title.trim().is_empty() || page == 0 {
        return None;
    }
    let (album, dir) = {
        let cache = app.cache.lock().unwrap();
        target_dir(&cache.dir, title, chapter)
    };
    let obj_key = image_cache_key(&album);
    let _pin = app.cache_mgr.pin(&obj_key);
    let (file, mime) = find_page_file(&dir, page)?;
    let bytes = fs::read(&file).ok()?;
    if bytes.is_empty() {
        return None;
    }
    if !is_background {
        let mut cache = app.cache.lock().unwrap();
        cache.touch(&album);
    }
    app.cache_mgr.record_access(&obj_key, is_background);
    Some((bytes, mime))
}

pub(crate) fn put_page(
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
    let (album, dir, existing_bytes, current_folder_bytes) = {
        let cache = app.cache.lock().unwrap();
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
        (album, dir, existing_bytes, current_folder_bytes)
    };
    if current_folder_bytes
        .saturating_sub(existing_bytes)
        .saturating_add(new_size)
        > max_bytes
    {
        return;
    }

    let obj_key = image_cache_key(&album);
    let delta = new_size.saturating_sub(existing_bytes);
    let reservation = if delta > 0 {
        let (ext, breakdown) = external_used_breakdown(app);
        match app.cache_mgr.try_reserve(delta, ext, max_bytes) {
            Some(r) => Some(r),
            None => {
                let target = max_bytes.saturating_sub(delta);
                let evicted = app.cache_mgr.pop_out_with_external_breakdown(
                    ext,
                    &breakdown,
                    max_bytes,
                    Some(target),
                    &[&obj_key],
                );
                apply_evictions(app, &evicted);
                let ext2 = external_used_bytes(app);
                match app.cache_mgr.try_reserve(delta, ext2, max_bytes) {
                    Some(r) => Some(r),
                    None => return, // Graceful skip: degrade to streaming instead of exceeding cap
                }
            }
        }
    } else {
        None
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

    let updated_folder_bytes = {
        let mut cache = app.cache.lock().unwrap();
        let next_bytes = if let Some(pos) = cache.queue.iter().position(|f| f.folder == album) {
            let mut entry = cache.queue.remove(pos).unwrap();
            cache.image_bytes = cache.image_bytes.saturating_sub(entry.bytes);
            entry.bytes = entry
                .bytes
                .saturating_sub(removed_bytes)
                .saturating_add(new_size);
            let b = entry.bytes;
            cache.image_bytes = cache.image_bytes.saturating_add(b);
            cache.queue.push_front(entry);
            b
        } else {
            cache.image_bytes = cache.image_bytes.saturating_add(new_size);
            cache.queue.push_front(CacheFolder {
                folder: album.clone(),
                bytes: new_size,
            });
            new_size
        };
        cache
            .routes
            .insert(route_key, json!({"path": rel_path, "mime": mime}));
        cache.queue_dirty = true;
        cache.routes_dirty = true;
        cache.dirty_ops = cache.dirty_ops.saturating_add(1);
        cache.flush_dirty(false);
        next_bytes
    };

    app.cache_mgr.register_write(
        &obj_key,
        "image",
        updated_folder_bytes,
        Some(album),
        true,
        None,
    );
    if let Some(res) = reservation {
        res.commit();
    }
    let _ = sweep_if_high_watermark(app, &[&obj_key]);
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
        let cache_mgr = Arc::new(crate::cache_manager::GlobalCacheManager::open(dir.join("cache")));
        reconcile_with_manager(&cache, &cache_mgr);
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
            cache_mgr,
            providers: Arc::new(providers::build_default_registry()),
            plugins: Arc::new(plugins::PluginManager::new(dir.join("plugin"))),
            utd: Arc::new(utd::UtdService::open_dir(dir.to_path_buf())),
            ugi: Arc::new(gallery_index::UgiService::open_dir(dir.to_path_buf())),
            exposure: Arc::new(search::ExposureService::open_dir(dir.to_path_buf())),
            preferences: Arc::new(search::PreferenceService::open_dir(dir.to_path_buf())),
            user_profiles: Arc::new(search::DynamicUserProfileService::open_dir(dir.to_path_buf())),
            history_import: Arc::new(search::HistoryImportManager::open_dir(dir.to_path_buf())),
            visual: Arc::new(visual::VisualEmbedderService::open_dir(dir.to_path_buf())),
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

    #[test]
    fn weighted_slru_protects_hot_and_visual_embeddings_from_bulk_sequential_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path(), 2); // 2 MB shared dynamic cap

        // 1. Hot album accessed repeatedly by real user -> promoted to Protected
        let hot_bytes = vec![0x11u8; 300 * 1024];
        put_page(&app, "Hot Favorite Book", None, 1, "image/jpeg", &hot_bytes);
        assert_eq!(
            app.cache_mgr.entry_tier(&image_cache_key("Hot Favorite Book")),
            Some(crate::cache_manager::QueueTier::Probation)
        );
        // Background prefetch read MUST NOT promote to Protected!
        let _ = read_page_with_mode(&app, "Hot Favorite Book", None, 1, true);
        let _ = read_page_with_mode(&app, "Hot Favorite Book", None, 1, true);
        assert_eq!(
            app.cache_mgr.entry_tier(&image_cache_key("Hot Favorite Book")),
            Some(crate::cache_manager::QueueTier::Probation)
        );
        // Genuine user accesses promote to Protected!
        let _ = read_page(&app, "Hot Favorite Book", None, 1).unwrap();
        let _ = read_page(&app, "Hot Favorite Book", None, 1).unwrap();
        assert_eq!(
            app.cache_mgr.entry_tier(&image_cache_key("Hot Favorite Book")),
            Some(crate::cache_manager::QueueTier::Protected)
        );

        // 2. Visual Embedding cached with high retention weight (small + high compute cost)
        let max_bytes = max_bytes_for(2);
        let ok = app.cache_mgr.put_visual_embedding(
            "eh:1001",
            "clip-v1",
            "prep-v1",
            vec![0.1, 0.2, 0.3, 0.9],
            external_used_bytes(&app),
            max_bytes,
        );
        assert!(ok);

        // 3. Bulk sequential image writes (6 albums x 320 KB = 1.92 MB) compete for shared space
        for i in 0..6 {
            let title = format!("Sequential Bulk Album {i}");
            let data = vec![0x22u8; 320 * 1024];
            put_page(&app, &title, None, 1, "image/jpeg", &data);
        }

        // Hot Protected album AND Visual Embedding MUST survive bulk sequential writes!
        assert!(
            read_page(&app, "Hot Favorite Book", None, 1).is_some(),
            "Protected hot album must not be flushed by sequential bulk image writes"
        );
        assert!(
            app.cache_mgr
                .get_visual_embedding("eh:1001", "clip-v1", "prep-v1", false)
                .is_some(),
            "High-weight visual embedding must survive bulk image writes"
        );
        // Model/preprocess version mismatch cleanly invalidates lookup
        assert!(
            app.cache_mgr
                .get_visual_embedding("eh:1001", "clip-v2", "prep-v1", false)
                .is_none()
        );
    }

    #[test]
    fn watermarks_pinning_concurrent_reservation_cap_lowering_crash_recovery_and_business_data_safety() {
        let tmp = tempfile::tempdir().unwrap();
        let app = test_app(tmp.path(), 1); // 1 MB cap (high=95%, low=85%)

        // Persist durable business data: user preference profile, protected UGI work, model weights
        let mut prof = crate::search::UserPreferenceProfile::default();
        prof.preferred_tags.push("female:kemonomimi".into());
        prof.blocked_tags.push("male:guro".into());
        app.preferences.save_profile("admin", prof).unwrap();
        app.ugi
            .register_protected_gallery(&app.utd, "eh", "777", "tok777", "[Artist] Protected History Book", Some(24), None)
            .unwrap();
        let models_dir = tmp.path().join("models");
        fs::create_dir_all(&models_dir).unwrap();
        fs::write(models_dir.join("clip_tiny.bin"), vec![0x55u8; 4096]).unwrap();

        // Write PinnedTest 0 and pin it actively BEFORE writing more albums that cross High Watermark!
        put_page(&app, "PinnedTest 0", None, 1, "image/jpeg", &vec![0x33u8; 280 * 1024]);
        let pin_guard = app.cache_mgr.pin(&image_cache_key("PinnedTest 0"));
        assert!(app.cache_mgr.is_pinned(&image_cache_key("PinnedTest 0")));
        for i in 1..3 {
            put_page(&app, &format!("PinnedTest {i}"), None, 1, "image/jpeg", &vec![0x33u8; 280 * 1024]);
        }

        // Push past High Watermark (95% of 1 MB) -> triggers batch Pop Out down toward Low Watermark (85%)
        // while keeping PinnedTest 0 strictly protected!
        put_page(&app, "WatermarkTrigger", None, 1, "image/jpeg", &vec![0x44u8; 200 * 1024]);
        assert!(
            read_page(&app, "PinnedTest 0", None, 1).is_some(),
            "Active pinned cache object MUST NOT be evicted during watermark sweep"
        );
        let st_mid = status(&app);
        assert!(st_mid["usedBytes"].as_u64().unwrap() <= max_bytes_for(1));
        assert!(st_mid["pinnedBytes"].as_u64().unwrap() >= 280 * 1024);
        assert_eq!(st_mid["modelWeightsBytes"].as_u64().unwrap(), 4096);

        // Concurrent atomic space reservation prevents breaching 100% hard limit
        let max_b = max_bytes_for(1);
        let ext = external_used_bytes(&app);
        let r_too_big = app.cache_mgr.try_reserve(max_b + 1, ext, max_b);
        assert!(r_too_big.is_none(), "object exceeding hard cap must gracefully skip cache");
        let r1 = app.cache_mgr.try_reserve(16 * 1024, ext, max_b);
        if let Some(res1) = r1 {
            assert_eq!(app.cache_mgr.reserved_bytes(), 16 * 1024);
            drop(res1); // Uncommitted drop releases reservation cleanly (no leak!)
            assert_eq!(app.cache_mgr.reserved_bytes(), 0);
        }

        // Release pin and lower global cap to 0 MB (backward-compatible disable image cache)
        drop(pin_guard);
        assert!(!app.cache_mgr.is_pinned(&image_cache_key("PinnedTest 0")));
        let lowered = set_max_mb(&app, 0).unwrap();
        assert_eq!(lowered["maxMb"], json!(0));
        assert_eq!(lowered["imageBytes"], json!(0));
        assert_eq!(lowered["scheduler"]["state"], json!("disabled"));

        // Crash recovery simulation: write raw folder on disk without updating SLRU index,
        // reload fresh ImageCache + GlobalCacheManager -> disk accounting recovers accurately!
        set_max_mb(&app, 4).unwrap();
        let crash_dir = tmp.path().join("cache").join("CrashOrphanBook");
        fs::create_dir_all(&crash_dir).unwrap();
        fs::write(crash_dir.join("00000001.jpeg"), vec![0x77u8; 50 * 1024]).unwrap();
        let reloaded_cache = load(tmp.path(), 4);
        let reloaded_mgr = crate::cache_manager::GlobalCacheManager::open(tmp.path().join("cache"));
        reconcile_with_manager(&reloaded_cache, &reloaded_mgr);
        assert!(reloaded_mgr.has_entry(&image_cache_key("CrashOrphanBook")));
        assert_eq!(reloaded_cache.image_bytes, 50 * 1024);

        // Full cache clear MUST NOT delete any durable business data!
        clear(&app).unwrap();
        let prof_after = app.preferences.get_profile("admin");
        assert!(prof_after.preferred_tags.contains(&"female:kemonomimi".to_owned()));
        assert!(prof_after.blocked_tags.contains(&"male:guro".to_owned()));
        assert!(app.ugi.lookup_work_id("eh", "777").is_some(), "Protected UGI identity preserved");
        assert!(models_dir.join("clip_tiny.bin").is_file(), "Model weights preserved");
    }
}
