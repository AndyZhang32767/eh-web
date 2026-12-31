//! Non-Blocking Asynchronous History Backfill, Metadata Enrichment, and DINOv2 Embedding
//! Extraction Task Manager (Sections 2, 3, 4, 5, 6, 7, 8, 9, 10).
//!
//! Architecture & Guarantees:
//! - Strictly isolated per-user jobs (`history_import/job_<scope>.json`) and concurrency guards:
//!   two different users can backfill concurrently without leaking history, checkpoints, or weights.
//! - Survives server restarts: any persisted `"running"` checkpoint is restored as `"paused"`
//!   and can be resumed cleanly without repeating already-committed history events.
//! - Independent missingness checks for cover, tags, authors, language, category, and total pages:
//!   History -> UGI -> Local metadata cache -> Provider Preview -> Provider Gallery Detail.
//! - 4-stage embedding reuse priority:
//!   User sample -> Shared FP16 Embedding cache -> Local cover cache -> Remote cover via Provider.
//! - Pipelined concurrent network/embedding fetch (batch of 3) with STRICTLY CHRONOLOGICAL
//!   oldest-to-newest commit order into `DynamicUserProfileService::ingest_history_backfill_item`.
//! - Incremental visualization refresh (`viz_revision`): bumps as soon as >= 3 valid embeddings
//!   exist and every batch thereafter so the frontend updates PCA projection progressively.

use crate::gallery_index::cover_url_key;
use crate::search::profile_viz::MIN_PCA_SAMPLES;
use crate::search::recommendation::saved_recommendation_settings;
use crate::search::sanitize_scope;
use crate::search::tag_normalize::{
    parse_provider_tags_value, sanitize_tag_list, tags_need_repair_or_backfill,
};
use crate::search::user_profile::{
    EnrichedTagPatch, HistoricalProfileSeedItem, TagRepairReport, is_valid_compatible_embedding,
    standardize_tags_with_utd,
};
use crate::visual::{DINOV2_MODEL_VERSION, DINOV2_PREPROCESS_VERSION};
use crate::{App, Query, Result, error, now};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PIPELINE_BATCH_SIZE: usize = 3;
const VIZ_REFRESH_BATCH_STEP: usize = 3;
const MAX_LOCAL_META_CACHE: usize = 4_000;
const MAX_STORED_FAILED_RECORDS: usize = 500;

/// Single normalized history work item queued in a user's persisted backfill checkpoint.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedHistoryItem {
    pub event_id: String,
    pub site: String,
    pub gid: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub work_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub thumb: String,
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub total: Option<u32>,
    #[serde(default)]
    pub time_ms: u64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedHistoryItem {
    pub item: QueuedHistoryItem,
    pub reason: String,
    pub failed_at: u64,
    pub retry_count: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedGalleryMeta {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub thumb: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub total_pages: Option<u32>,
    #[serde(default)]
    pub updated_at: u64,
}

/// Public JSON status snapshot returned by `GET /api/profile/history-import/status` and controls.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportStatus {
    pub user_id: String,
    pub job_id: String,
    /// `"idle" | "running" | "paused" | "completed" | "cancelled" | "failed"`
    pub status: String,
    /// `"idle" | "scanning_history" | "enriching_metadata" | "extracting_embeddings" | "updating_profile" | "paused" | "completed" | "cancelled" | "failed"`
    pub stage: String,
    pub total: usize,
    pub processed: usize,
    pub skipped: usize,
    pub metadata_enriched: usize,
    pub covers_fetched: usize,
    pub embeddings_reused: usize,
    pub embeddings_computed: usize,
    pub samples_added: usize,
    pub samples_enriched: usize,
    pub failed: usize,
    pub failed_retryable: usize,
    pub started_at: Option<u64>,
    pub updated_at: u64,
    pub completed_at: Option<u64>,
    pub elapsed_ms: u64,
    pub eta_ms: Option<u64>,
    /// Monotonic revision incremented when >= 3 valid embeddings become available and per batch.
    pub viz_revision: u64,
    #[serde(default)]
    pub embedded_sample_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub is_retry_pass: bool,
}

impl HistoryImportStatus {
    pub fn idle(user_id: &str) -> Self {
        Self {
            user_id: user_id.to_owned(),
            job_id: String::new(),
            status: "idle".into(),
            stage: "idle".into(),
            total: 0,
            processed: 0,
            skipped: 0,
            metadata_enriched: 0,
            covers_fetched: 0,
            embeddings_reused: 0,
            embeddings_computed: 0,
            samples_added: 0,
            samples_enriched: 0,
            failed: 0,
            failed_retryable: 0,
            started_at: None,
            updated_at: now(),
            completed_at: None,
            elapsed_ms: 0,
            eta_ms: None,
            viz_revision: 0,
            embedded_sample_count: 0,
            last_error: None,
            is_retry_pass: false,
        }
    }
}

/// Persisted checkpoint stored per user under `history_import/job_<scope>.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedJobCheckpoint {
    pub status: HistoryImportStatus,
    pub queue: Vec<QueuedHistoryItem>,
    pub cursor_index: usize,
    pub failed_items: Vec<FailedHistoryItem>,
    #[serde(default)]
    pub elapsed_base_ms: u64,
    #[serde(default)]
    pub session_started_at: Option<u64>,
    #[serde(default)]
    pub samples_since_viz_bump: usize,
}

struct ActiveWorkerControl {
    pause_requested: Arc<AtomicBool>,
    cancel_requested: Arc<AtomicBool>,
}

/// Per-item prepared result returned from the concurrent prefetch stage before ordered commit.
struct PreparedBackfillItem {
    queued: QueuedHistoryItem,
    seed: HistoricalProfileSeedItem,
    metadata_enriched: bool,
    cover_fetched: bool,
    embedding_reused: bool,
    embedding_computed: bool,
    failure_reason: Option<String>,
}

pub struct HistoryImportManager {
    dir: PathBuf,
    jobs: Mutex<HashMap<String, PersistedJobCheckpoint>>,
    active: Mutex<HashMap<String, ActiveWorkerControl>>,
    meta_cache: Mutex<HashMap<String, CachedGalleryMeta>>,
}

/// Builds a stable, deterministic history event ID so repeated runs & resumes are 100% idempotent.
pub fn stable_history_event_id(site: &str, gid: &str, time_ms: u64) -> String {
    format!(
        "hist_v2:{}:{}:{}",
        site.trim().to_ascii_lowercase(),
        gid.trim(),
        time_ms
    )
}

/// Normalizes raw history JSON entries into strictly oldest-to-newest `QueuedHistoryItem`s.
pub fn normalize_history_entries(
    raw_entries: Vec<Value>,
    allowed_sites: Option<&[String]>,
) -> Vec<QueuedHistoryItem> {
    let mut entries = raw_entries;
    if let Some(allowed) = allowed_sites {
        entries.retain(|e| {
            let s = e["site"].as_str().unwrap_or("").trim();
            allowed.iter().any(|a| a == s)
        });
    }
    // Existing history storage is newest-first; reverse first so identical timestamps preserve oldest-first!
    entries.reverse();
    entries.sort_by_key(|e| e["time"].as_u64().unwrap_or(0));

    let mut out = Vec::with_capacity(entries.len());
    let mut seen_eids = HashSet::new();

    for e in entries {
        let site = e["site"].as_str().unwrap_or("eh").trim().to_ascii_lowercase();
        let gid = e["gid"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| e["gid"].as_u64().map(|n| n.to_string()))
            .unwrap_or_default();
        if gid.is_empty() {
            continue;
        }
        let time_ms = e["time"].as_u64().unwrap_or(0);
        let eid = stable_history_event_id(&site, &gid, time_ms);
        if !seen_eids.insert(eid.clone()) {
            continue;
        }
        let token = e["token"].as_str().unwrap_or("").trim().to_owned();
        let work_id = e["workId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let title = e["title"].as_str().unwrap_or("").trim().to_owned();
        let thumb = e["thumb"]
            .as_str()
            .or_else(|| e["cover"].as_str())
            .unwrap_or("")
            .trim()
            .to_owned();
        let page = e["page"]
            .as_u64()
            .and_then(|v| (v > 0).then_some(v as u32));
        let total = e["total"]
            .as_u64()
            .or_else(|| e["pages"].as_u64())
            .and_then(|v| (v > 0).then_some(v as u32));
        let tags = parse_provider_tags_value(&e["tags"]);
        let authors: Vec<String> = e["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
            .filter(|s| !s.is_empty())
            .collect();
        let language = e["language"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let category = e["category"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        out.push(QueuedHistoryItem {
            event_id: eid,
            site,
            gid,
            token,
            work_id,
            title,
            thumb,
            page,
            total,
            time_ms,
            tags,
            authors,
            language,
            category,
        });
    }
    out
}

impl HistoryImportManager {
    pub fn open_dir(data_dir: PathBuf) -> Self {
        let dir = data_dir.join("history_import");
        let meta_path = dir.join("meta_cache.json");
        let meta_cache = fs::read(&meta_path)
            .ok()
            .and_then(|b| serde_json::from_slice::<HashMap<String, CachedGalleryMeta>>(&b).ok())
            .unwrap_or_default();

        // Load any existing checkpoints; transition interrupted "running" jobs to "paused" for resume!
        let mut jobs = HashMap::new();
        if let Ok(rd) = fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let path = ent.path();
                let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !fname.starts_with("job_") || !fname.ends_with(".json") {
                    continue;
                }
                if let Ok(bytes) = fs::read(&path)
                    && let Ok(mut ck) = serde_json::from_slice::<PersistedJobCheckpoint>(&bytes)
                {
                    let scope = sanitize_scope(&ck.status.user_id);
                    if ck.status.status == "running" {
                        ck.status.status = "paused".into();
                        ck.status.stage = "paused".into();
                        ck.status.updated_at = now();
                        ck.session_started_at = None;
                        let _ = crate::save(&path, &ck);
                    }
                    jobs.insert(scope, ck);
                }
            }
        }

        Self {
            dir,
            jobs: Mutex::new(jobs),
            active: Mutex::new(HashMap::new()),
            meta_cache: Mutex::new(meta_cache),
        }
    }

    fn job_path(&self, scope: &str) -> PathBuf {
        self.dir.join(format!("job_{}.json", sanitize_scope(scope)))
    }

    fn meta_cache_path(&self) -> PathBuf {
        self.dir.join("meta_cache.json")
    }

    fn persist_checkpoint_locked(&self, ck: &PersistedJobCheckpoint) {
        let _ = fs::create_dir_all(&self.dir);
        let _ = crate::save(&self.job_path(&ck.status.user_id), ck);
    }

    fn get_cached_meta(&self, site: &str, gid: &str) -> Option<CachedGalleryMeta> {
        let key = format!("{}:{}", site.trim().to_ascii_lowercase(), gid.trim());
        self.meta_cache.lock().unwrap().get(&key).cloned().map(|mut m| {
            let (clean, _) = sanitize_tag_list(&m.tags);
            m.tags = clean;
            m
        })
    }

    /// Cleans any invalid tags (`[object Object]`, `null`, etc.) persisted in the local metadata
    /// cache and checkpoint queues so future backfills re-fetch missing tags cleanly.
    pub fn purge_invalid_cached_tags(&self) -> usize {
        let mut cleaned = 0usize;
        let meta_snapshot = {
            let mut guard = self.meta_cache.lock().unwrap();
            for m in guard.values_mut() {
                let (clean, removed) = sanitize_tag_list(&m.tags);
                if removed > 0 {
                    m.tags = clean;
                    cleaned += removed;
                }
            }
            if cleaned > 0 { Some(guard.clone()) } else { None }
        };
        if let Some(snap) = meta_snapshot {
            let _ = fs::create_dir_all(&self.dir);
            let _ = crate::save(&self.meta_cache_path(), &snap);
        }

        let mut jobs = self.jobs.lock().unwrap();
        for ck in jobs.values_mut() {
            let mut touched = false;
            for q in &mut ck.queue {
                let (clean, removed) = sanitize_tag_list(&q.tags);
                if removed > 0 {
                    q.tags = clean;
                    cleaned += removed;
                    touched = true;
                }
            }
            if touched {
                self.persist_checkpoint_locked(ck);
            }
        }
        cleaned
    }

    fn put_cached_meta(&self, site: &str, gid: &str, meta: CachedGalleryMeta) {
        let key = format!("{}:{}", site.trim().to_ascii_lowercase(), gid.trim());
        let snapshot = {
            let mut guard = self.meta_cache.lock().unwrap();
            if guard.len() >= MAX_LOCAL_META_CACHE && !guard.contains_key(&key) {
                if let Some(oldest_k) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.updated_at)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_k);
                }
            }
            guard.insert(key, meta);
            guard.clone()
        };
        let _ = fs::create_dir_all(&self.dir);
        let _ = crate::save(&self.meta_cache_path(), &snapshot);
    }

    /// Returns the current backfill task status for `user_scope` (never leaks other users' jobs).
    pub fn status(&self, user_scope: &str) -> HistoryImportStatus {
        let scope = sanitize_scope(user_scope);
        let mut guard = self.jobs.lock().unwrap();
        let Some(ck) = guard.get_mut(&scope) else {
            return HistoryImportStatus::idle(&scope);
        };
        Self::refresh_timing(ck);
        ck.status.clone()
    }

    fn refresh_timing(ck: &mut PersistedJobCheckpoint) {
        let t = now();
        let live_delta = ck
            .session_started_at
            .map(|s| t.saturating_sub(s))
            .unwrap_or(0);
        ck.status.elapsed_ms = ck.elapsed_base_ms.saturating_add(live_delta);
        if ck.status.status == "running" && ck.status.processed > 0 && ck.status.total > ck.status.processed {
            let remaining = (ck.status.total - ck.status.processed) as u64;
            let avg_ms = (ck.status.elapsed_ms / (ck.status.processed as u64)).max(10);
            ck.status.eta_ms = Some(remaining.saturating_mul(avg_ms));
        } else if ck.status.status != "running" {
            ck.status.eta_ms = None;
        }
        ck.status.failed_retryable = ck.failed_items.len();
    }

    /// Starts (or returns existing active / resumes paused) incremental history backfill for `user_scope`.
    pub fn start(
        self: &Arc<Self>,
        app: App,
        user_scope: &str,
        raw_history_entries: Vec<Value>,
        allowed_sites: Option<Vec<String>>,
    ) -> Result<HistoryImportStatus> {
        let scope = sanitize_scope(user_scope);

        // If already running for this user, return current live status (per-user concurrency guard!)
        {
            let active = self.active.lock().unwrap();
            if active.contains_key(&scope) {
                return Ok(self.status(&scope));
            }
        }

        let items = normalize_history_entries(raw_history_entries, allowed_sites.as_deref());
        if items.is_empty() {
            return Err(error(400, "当前账号暂无有效阅读历史记录"));
        }

        let ts = now();
        let prev_viz_rev = {
            let guard = self.jobs.lock().unwrap();
            guard.get(&scope).map(|c| c.status.viz_revision).unwrap_or(0)
        };
        let embedded_now = count_valid_embeddings(&app, &scope);

        let ck = PersistedJobCheckpoint {
            status: HistoryImportStatus {
                user_id: scope.clone(),
                job_id: format!("hi_{}_{}", scope, ts),
                status: "running".into(),
                stage: "scanning_history".into(),
                total: items.len(),
                processed: 0,
                skipped: 0,
                metadata_enriched: 0,
                covers_fetched: 0,
                embeddings_reused: 0,
                embeddings_computed: 0,
                samples_added: 0,
                samples_enriched: 0,
                failed: 0,
                failed_retryable: 0,
                started_at: Some(ts),
                updated_at: ts,
                completed_at: None,
                elapsed_ms: 0,
                eta_ms: None,
                viz_revision: prev_viz_rev,
                embedded_sample_count: embedded_now,
                last_error: None,
                is_retry_pass: false,
            },
            queue: items,
            cursor_index: 0,
            failed_items: Vec::new(),
            elapsed_base_ms: 0,
            session_started_at: Some(ts),
            samples_since_viz_bump: 0,
        };

        let status_out = ck.status.clone();
        {
            let mut guard = self.jobs.lock().unwrap();
            self.persist_checkpoint_locked(&ck);
            guard.insert(scope.clone(), ck);
        }

        self.spawn_worker(app, scope);
        Ok(status_out)
    }

    /// Requests a cooperative pause for `user_scope`'s running job; checkpoint is saved cleanly.
    pub fn pause(&self, user_scope: &str) -> Result<HistoryImportStatus> {
        let scope = sanitize_scope(user_scope);
        {
            let active = self.active.lock().unwrap();
            if let Some(ctrl) = active.get(&scope) {
                ctrl.pause_requested.store(true, Ordering::SeqCst);
            }
        }
        let mut guard = self.jobs.lock().unwrap();
        let Some(ck) = guard.get_mut(&scope) else {
            return Err(error(404, "当前没有正在运行的历史向量生成任务"));
        };
        if ck.status.status == "running" {
            Self::refresh_timing(ck);
            ck.elapsed_base_ms = ck.status.elapsed_ms;
            ck.session_started_at = None;
            ck.status.status = "paused".into();
            ck.status.stage = "paused".into();
            ck.status.eta_ms = None;
            ck.status.updated_at = now();
            self.persist_checkpoint_locked(ck);
        }
        Ok(ck.status.clone())
    }

    /// Resumes a paused checkpoint (including one recovered after a server restart!).
    pub fn resume(self: &Arc<Self>, app: App, user_scope: &str) -> Result<HistoryImportStatus> {
        let scope = sanitize_scope(user_scope);
        {
            let active = self.active.lock().unwrap();
            if active.contains_key(&scope) {
                return Ok(self.status(&scope));
            }
        }

        let status_out = {
            let mut guard = self.jobs.lock().unwrap();
            let Some(ck) = guard.get_mut(&scope) else {
                return Err(error(404, "没有可恢复的历史向量生成任务"));
            };
            if ck.status.status != "paused" {
                return Err(error(400, "当前任务不处于暂停状态，无法恢复"));
            }
            if ck.cursor_index >= ck.queue.len() {
                ck.status.status = "completed".into();
                ck.status.stage = "completed".into();
                ck.status.completed_at = Some(now());
                ck.status.updated_at = now();
                self.persist_checkpoint_locked(ck);
                return Ok(ck.status.clone());
            }
            let ts = now();
            ck.status.status = "running".into();
            ck.status.stage = "enriching_metadata".into();
            ck.status.updated_at = ts;
            ck.session_started_at = Some(ts);
            self.persist_checkpoint_locked(ck);
            ck.status.clone()
        };

        self.spawn_worker(app, scope);
        Ok(status_out)
    }

    /// Cancels a running or paused job while preserving all already-committed user profile samples!
    pub fn cancel(&self, user_scope: &str) -> Result<HistoryImportStatus> {
        let scope = sanitize_scope(user_scope);
        {
            let active = self.active.lock().unwrap();
            if let Some(ctrl) = active.get(&scope) {
                ctrl.cancel_requested.store(true, Ordering::SeqCst);
            }
        }
        let mut guard = self.jobs.lock().unwrap();
        let Some(ck) = guard.get_mut(&scope) else {
            return Err(error(404, "当前没有可取消的历史向量生成任务"));
        };
        if matches!(ck.status.status.as_str(), "running" | "paused") {
            Self::refresh_timing(ck);
            ck.elapsed_base_ms = ck.status.elapsed_ms;
            ck.session_started_at = None;
            ck.status.status = "cancelled".into();
            ck.status.stage = "cancelled".into();
            ck.status.eta_ms = None;
            ck.status.completed_at = Some(now());
            ck.status.updated_at = now();
            self.persist_checkpoint_locked(ck);
        }
        Ok(ck.status.clone())
    }

    /// Retries ONLY the failed records from the user's last backfill checkpoint without repeating
    /// already-succeeded records or inflating learning weights.
    pub fn retry_failed(
        self: &Arc<Self>,
        app: App,
        user_scope: &str,
    ) -> Result<HistoryImportStatus> {
        let scope = sanitize_scope(user_scope);
        {
            let active = self.active.lock().unwrap();
            if active.contains_key(&scope) {
                return Err(error(409, "历史向量生成任务正在运行中，请先暂停或等待完成"));
            }
        }

        let status_out = {
            let mut guard = self.jobs.lock().unwrap();
            let Some(ck) = guard.get_mut(&scope) else {
                return Err(error(404, "没有可重试的失败记录"));
            };
            if ck.failed_items.is_empty() {
                return Err(error(400, "当前没有失败的历史记录需要重试"));
            }
            let retry_queue: Vec<QueuedHistoryItem> = ck
                .failed_items
                .drain(..)
                .map(|f| f.item)
                .collect();
            let ts = now();
            let prev_viz_rev = ck.status.viz_revision;
            let embedded_now = count_valid_embeddings(&app, &scope);

            *ck = PersistedJobCheckpoint {
                status: HistoryImportStatus {
                    user_id: scope.clone(),
                    job_id: format!("hi_retry_{}_{}", scope, ts),
                    status: "running".into(),
                    stage: "enriching_metadata".into(),
                    total: retry_queue.len(),
                    processed: 0,
                    skipped: 0,
                    metadata_enriched: 0,
                    covers_fetched: 0,
                    embeddings_reused: 0,
                    embeddings_computed: 0,
                    samples_added: 0,
                    samples_enriched: 0,
                    failed: 0,
                    failed_retryable: 0,
                    started_at: Some(ts),
                    updated_at: ts,
                    completed_at: None,
                    elapsed_ms: 0,
                    eta_ms: None,
                    viz_revision: prev_viz_rev,
                    embedded_sample_count: embedded_now,
                    last_error: None,
                    is_retry_pass: true,
                },
                queue: retry_queue,
                cursor_index: 0,
                failed_items: Vec::new(),
                elapsed_base_ms: 0,
                session_started_at: Some(ts),
                samples_since_viz_bump: 0,
            };
            self.persist_checkpoint_locked(ck);
            ck.status.clone()
        };

        self.spawn_worker(app, scope);
        Ok(status_out)
    }

    fn spawn_worker(self: &Arc<Self>, app: App, scope: String) {
        let pause_flag = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        {
            let mut active = self.active.lock().unwrap();
            active.insert(
                scope.clone(),
                ActiveWorkerControl {
                    pause_requested: pause_flag.clone(),
                    cancel_requested: cancel_flag.clone(),
                },
            );
        }

        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            Arc::clone(&mgr)
                .run_worker_loop(app, scope.clone(), pause_flag, cancel_flag)
                .await;
            let mut active = mgr.active.lock().unwrap();
            active.remove(&scope);
        });
    }

    async fn run_worker_loop(
        self: Arc<Self>,
        app: App,
        scope: String,
        pause_flag: Arc<AtomicBool>,
        cancel_flag: Arc<AtomicBool>,
    ) {
        let cfg = app.config();
        let rec_settings = saved_recommendation_settings(&cfg);
        let tuning = rec_settings.tuning;
        let max_bytes = crate::cache::saved_max_mb(&cfg).saturating_mul(1024 * 1024);

        loop {
            if cancel_flag.load(Ordering::SeqCst) {
                self.mark_terminal(&scope, "cancelled", None);
                return;
            }
            if pause_flag.load(Ordering::SeqCst) {
                self.mark_paused(&scope);
                return;
            }

            // Yield briefly while interactive foreground user search or reading is active
            if app.priority.active_high_priority_count() > 0 {
                tokio::time::sleep(Duration::from_millis(150)).await;
                continue;
            }

            // Slice the next chronological batch from the checkpoint queue
            let (batch, is_retry_pass) = {
                let mut guard = self.jobs.lock().unwrap();
                let Some(ck) = guard.get_mut(&scope) else {
                    return;
                };
                if ck.status.status != "running" {
                    return;
                }
                if ck.cursor_index >= ck.queue.len() {
                    Self::refresh_timing(ck);
                    ck.elapsed_base_ms = ck.status.elapsed_ms;
                    ck.session_started_at = None;
                    ck.status.status = "completed".into();
                    ck.status.stage = "completed".into();
                    ck.status.eta_ms = None;
                    ck.status.completed_at = Some(now());
                    ck.status.updated_at = now();
                    ck.status.embedded_sample_count = count_valid_embeddings(&app, &scope);
                    if ck.samples_since_viz_bump > 0
                        && ck.status.embedded_sample_count >= MIN_PCA_SAMPLES
                    {
                        ck.status.viz_revision += 1;
                        ck.samples_since_viz_bump = 0;
                    }
                    self.persist_checkpoint_locked(ck);
                    return;
                }
                ck.status.stage = "enriching_metadata".into();
                ck.status.updated_at = now();
                let end = (ck.cursor_index + PIPELINE_BATCH_SIZE).min(ck.queue.len());
                (
                    ck.queue[ck.cursor_index..end].to_vec(),
                    ck.status.is_retry_pass,
                )
            };

            // Stage A: Pipelined concurrent network metadata + cover + DINOv2 embedding fetch
            // (results collected in exact batch order for chronological commit!)
            let mut futs = Vec::with_capacity(batch.len());
            for item in batch {
                let app_c = app.clone();
                let mgr_c = Arc::clone(&self);
                let scope_c = scope.clone();
                futs.push(tokio::spawn(async move {
                    prepare_backfill_item(
                        &app_c,
                        &mgr_c,
                        &scope_c,
                        item,
                        max_bytes,
                        is_retry_pass,
                    )
                    .await
                }));
            }

            {
                let mut guard = self.jobs.lock().unwrap();
                if let Some(ck) = guard.get_mut(&scope) {
                    ck.status.stage = "extracting_embeddings".into();
                    ck.status.updated_at = now();
                }
            }

            let mut prepared_batch: Vec<PreparedBackfillItem> = Vec::with_capacity(futs.len());
            for h in futs {
                if let Ok(res) = h.await {
                    prepared_batch.push(res);
                }
            }

            // Re-check cancel/pause before committing; if paused mid-batch, still commit ONLY
            // what we process cleanly item-by-item while checking flags so cursor stays exact!
            {
                let mut guard = self.jobs.lock().unwrap();
                if let Some(ck) = guard.get_mut(&scope) {
                    ck.status.stage = "updating_profile".into();
                    ck.status.updated_at = now();
                }
            }

            // Stage B: Strictly CHRONOLOGICAL commit into user profile + checkpoint advance
            for prep in prepared_batch {
                if cancel_flag.load(Ordering::SeqCst) {
                    self.mark_terminal(&scope, "cancelled", None);
                    return;
                }
                if pause_flag.load(Ordering::SeqCst) {
                    self.mark_paused(&scope);
                    return;
                }

                let apply_res =
                    app.user_profiles
                        .ingest_history_backfill_item(&scope, prep.seed, &tuning);
                let emb_count_now = count_valid_embeddings(&app, &scope);

                let should_init_pca = {
                    let mut guard = self.jobs.lock().unwrap();
                    let Some(ck) = guard.get_mut(&scope) else {
                        return;
                    };

                    ck.cursor_index = ck.cursor_index.saturating_add(1);
                    ck.status.processed = ck.cursor_index;
                    if prep.metadata_enriched {
                        ck.status.metadata_enriched += 1;
                    }
                    if prep.cover_fetched {
                        ck.status.covers_fetched += 1;
                    }
                    if prep.embedding_reused {
                        ck.status.embeddings_reused += 1;
                    }
                    if prep.embedding_computed {
                        ck.status.embeddings_computed += 1;
                    }

                    let mut init_pca = false;
                    match apply_res {
                        Ok(outcome) => {
                            if outcome.skipped_duplicate {
                                ck.status.skipped += 1;
                            }
                            if outcome.added_new_sample {
                                ck.status.samples_added += 1;
                                ck.samples_since_viz_bump += 1;
                            }
                            if outcome.enriched_existing_sample {
                                ck.status.samples_enriched += 1;
                                ck.samples_since_viz_bump += 1;
                            }
                        }
                        Err(e) => {
                            ck.status.last_error = Some(e.1.clone());
                            ck.status.failed += 1;
                            if ck.failed_items.len() < MAX_STORED_FAILED_RECORDS {
                                ck.failed_items.push(FailedHistoryItem {
                                    item: prep.queued.clone(),
                                    reason: e.1,
                                    failed_at: now(),
                                    retry_count: 1,
                                });
                            }
                        }
                    }

                    if let Some(reason) = prep.failure_reason {
                        ck.status.failed += 1;
                        ck.status.last_error = Some(reason.clone());
                        if ck.failed_items.len() < MAX_STORED_FAILED_RECORDS {
                            ck.failed_items.push(FailedHistoryItem {
                                item: prep.queued,
                                reason,
                                failed_at: now(),
                                retry_count: 1,
                            });
                        }
                    }

                    ck.status.embedded_sample_count = emb_count_now;
                    // Progressive visualization refresh (Section 9):
                    // 1) Immediately as soon as >= 3 valid embeddings exist for the first time!
                    // 2) Every VIZ_REFRESH_BATCH_STEP new/enriched samples thereafter!
                    if emb_count_now >= MIN_PCA_SAMPLES
                        && (ck.status.viz_revision == 0
                            || ck.samples_since_viz_bump >= VIZ_REFRESH_BATCH_STEP)
                    {
                        ck.status.viz_revision += 1;
                        ck.samples_since_viz_bump = 0;
                        init_pca = true;
                    }

                    Self::refresh_timing(ck);
                    ck.status.updated_at = now();
                    self.persist_checkpoint_locked(ck);
                    init_pca
                };

                // Lazily fit initial stable PCA basis on first >= 3 valid vectors so visualization is
                // immediately ready without waiting for the entire history job to finish!
                if should_init_pca && app.user_profiles.get(&scope).pca_basis.is_none() {
                    let _ = app
                        .user_profiles
                        .visualization(&scope, &app.utd, &app.ugi, "zh-CN", false);
                }
            }
        }
    }

    fn mark_paused(&self, scope: &str) {
        let mut guard = self.jobs.lock().unwrap();
        if let Some(ck) = guard.get_mut(scope)
            && ck.status.status == "running"
        {
            Self::refresh_timing(ck);
            ck.elapsed_base_ms = ck.status.elapsed_ms;
            ck.session_started_at = None;
            ck.status.status = "paused".into();
            ck.status.stage = "paused".into();
            ck.status.eta_ms = None;
            ck.status.updated_at = now();
            self.persist_checkpoint_locked(ck);
        }
    }

    fn mark_terminal(&self, scope: &str, status: &str, err: Option<String>) {
        let mut guard = self.jobs.lock().unwrap();
        if let Some(ck) = guard.get_mut(scope) {
            Self::refresh_timing(ck);
            ck.elapsed_base_ms = ck.status.elapsed_ms;
            ck.session_started_at = None;
            ck.status.status = status.into();
            ck.status.stage = status.into();
            ck.status.eta_ms = None;
            ck.status.completed_at = Some(now());
            ck.status.updated_at = now();
            if err.is_some() {
                ck.status.last_error = err;
            }
            self.persist_checkpoint_locked(ck);
        }
    }
}

fn count_valid_embeddings(app: &App, scope: &str) -> usize {
    let prof = app.user_profiles.get(scope);
    prof.representative_samples
        .iter()
        .filter(|s| {
            s.embedding.as_deref().is_some_and(|e| {
                is_valid_compatible_embedding(
                    e,
                    s.embedding_model_version.as_deref(),
                    s.embedding_preprocess_version.as_deref(),
                )
            })
        })
        .count()
}

/// Extracts tags, authors, language, category, cover, title, and page count from a Provider
/// `Gallery` JSON wire payload without duplicating site-specific scraping code.
fn extract_gallery_detail_fields(
    gdata: &Value,
) -> (
    Option<String>,
    Option<String>,
    Vec<String>,
    Vec<String>,
    Option<String>,
    Option<String>,
    Option<u32>,
) {
    let thumb = gdata["cover"]
        .as_str()
        .or_else(|| gdata["thumb"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let title = gdata["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let category = gdata["category"]
        .as_str()
        .or_else(|| gdata["info"]["category"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let mut language = gdata["language"]
        .as_str()
        .or_else(|| gdata["info"]["language"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let pages = gdata["pages"]
        .as_u64()
        .or_else(|| gdata["total"].as_u64())
        .and_then(|n| (n > 0).then_some(n as u32));

    let tags = parse_provider_tags_value(&gdata["tags"]);
    let mut authors = Vec::new();
    for t in &tags {
        if let Some((ns, val)) = t.split_once(':') {
            let ns_l = ns.trim().to_ascii_lowercase();
            let val_t = val.trim();
            if matches!(ns_l.as_str(), "artist" | "group" | "author")
                && !val_t.is_empty()
                && !authors.iter().any(|a: &String| a.eq_ignore_ascii_case(val_t))
            {
                authors.push(val_t.to_owned());
            } else if ns_l == "language"
                && language.is_none()
                && !val_t.is_empty()
                && !val_t.eq_ignore_ascii_case("translated")
            {
                language = Some(val_t.to_owned());
            }
        }
    }
    if let Some(arr) = gdata["authors"].as_array() {
        for item in arr {
            if let Some(a) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && !authors.iter().any(|x| x.eq_ignore_ascii_case(a))
            {
                authors.push(a.to_owned());
            }
        }
    }

    (thumb, title, tags, authors, language, category, pages)
}

/// Executes the 5-stage independent metadata backfill + UTD standardization + UGI deduplication
/// + 4-stage embedding reuse/extraction pipeline for ONE queued history item.
async fn prepare_backfill_item(
    app: &App,
    mgr: &HistoryImportManager,
    user_scope: &str,
    queued: QueuedHistoryItem,
    max_cache_bytes: u64,
    is_retry_pass: bool,
) -> PreparedBackfillItem {
    let site = queued.site.clone();
    let gid = queued.gid.clone();
    let mut token = queued.token.clone();
    let mut title = queued.title.clone();
    let mut thumb_url = queued.thumb.clone();
    let mut tags = queued.tags.clone();
    let mut authors = queued.authors.clone();
    let mut language = queued.language.clone();
    let mut category = queued.category.clone();
    let mut total_pages = queued.total;
    let mut metadata_enriched = false;
    let mut failure_notes: Vec<String> = Vec::new();

    // Resolve initial UGI work_id if already known
    let mut work_id = queued
        .work_id
        .clone()
        .or_else(|| app.ugi.lookup_work_id(&site, &gid));

    // Stage 2: UGI work metadata lookup (independent missingness check!)
    if let Some(ref wid) = work_id
        && let Some(work_val) = app.ugi.get_work(wid)
    {
        if title.is_empty()
            && let Some(t) = work_val["canonicalTitle"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            title = t.to_owned();
            metadata_enriched = true;
        }
        if let Some(galleries) = work_val["galleries"].as_array() {
            for g in galleries {
                if token.is_empty()
                    && g["providerId"].as_str() == Some(site.as_str())
                    && g["nativeId"].as_str() == Some(gid.as_str())
                    && let Some(tok) = g["token"].as_str().map(str::trim).filter(|s| !s.is_empty())
                {
                    token = tok.to_owned();
                }
                if total_pages.is_none()
                    && let Some(p) = g["pages"].as_u64().filter(|&n| n > 0)
                {
                    total_pages = Some(p as u32);
                    metadata_enriched = true;
                }
            }
        }
    }

    // Stage 3: Local metadata cache lookup
    if let Some(cached) = mgr.get_cached_meta(&site, &gid) {
        if title.is_empty() && !cached.title.is_empty() {
            title = cached.title;
            metadata_enriched = true;
        }
        if thumb_url.is_empty() && !cached.thumb.is_empty() {
            thumb_url = cached.thumb;
            metadata_enriched = true;
        }
        if token.is_empty() && !cached.token.is_empty() {
            token = cached.token;
        }
        if tags.is_empty() && !cached.tags.is_empty() {
            tags = cached.tags;
            metadata_enriched = true;
        }
        if authors.is_empty() && !cached.authors.is_empty() {
            authors = cached.authors;
            metadata_enriched = true;
        }
        if language.is_none() && cached.language.is_some() {
            language = cached.language;
            metadata_enriched = true;
        }
        if category.is_none() && cached.category.is_some() {
            category = cached.category;
            metadata_enriched = true;
        }
        if total_pages.is_none() && cached.total_pages.is_some() {
            total_pages = cached.total_pages;
            metadata_enriched = true;
        }
    }

    // Independent missingness predicate (FIXED: NEVER skips Provider fetch just because thumb exists,
    // AND treats invalid tag lists like `["[object Object]"]` as missing!)
    let needs_provider_meta = |thumb: &str,
                               tags: &[String],
                               authors: &[String],
                               lang: &Option<String>,
                               cat: &Option<String>,
                               tot: &Option<u32>,
                               ttl: &str| {
        thumb.is_empty()
            || tags_need_repair_or_backfill(tags)
            || authors.is_empty()
            || lang.is_none()
            || cat.is_none()
            || tot.is_none()
            || ttl.is_empty()
    };

    let mut fetched_remote_meta = false;

    // Stage 4: Provider Preview via unified Provider Registry
    if needs_provider_meta(&thumb_url, &tags, &authors, &language, &category, &total_pages, &title)
        && app.providers.contains(&site)
    {
        let empty_q = Query::new();
        match app.providers.preview(app, &site, &gid, &empty_q).await {
            Ok(card) => {
                if thumb_url.is_empty()
                    && let Some(t) = card.thumb.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    thumb_url = t.to_owned();
                    metadata_enriched = true;
                    fetched_remote_meta = true;
                }
                if title.is_empty() && !card.title.trim().is_empty() {
                    title = card.title.trim().to_owned();
                    metadata_enriched = true;
                    fetched_remote_meta = true;
                }
                if token.is_empty() && !card.token.trim().is_empty() {
                    token = card.token.trim().to_owned();
                }
                if category.is_none()
                    && let Some(c) = card.category.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    category = Some(c.to_owned());
                    metadata_enriched = true;
                    fetched_remote_meta = true;
                }
                if language.is_none()
                    && let Some(l) = card.language.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    language = Some(l.to_owned());
                    metadata_enriched = true;
                    fetched_remote_meta = true;
                }
                if total_pages.is_none()
                    && let Some(p) = card.pages.filter(|&n| n > 0)
                {
                    total_pages = Some(p as u32);
                    metadata_enriched = true;
                    fetched_remote_meta = true;
                }
                if tags.is_empty() {
                    let pt = crate::search::preferences::extract_summary_tags(&card);
                    if !pt.is_empty() {
                        tags = pt;
                        metadata_enriched = true;
                        fetched_remote_meta = true;
                    }
                }
            }
            Err(e) => {
                failure_notes.push(format!("preview: {}", e.1));
            }
        }
    }

    // Stage 5: Provider Gallery Detail via unified Provider Registry (independent of thumb presence!)
    if needs_provider_meta(&thumb_url, &tags, &authors, &language, &category, &total_pages, &title)
        && app.providers.contains(&site)
    {
        let token_eff = if !token.is_empty() {
            token.as_str()
        } else if !app.providers.token_bound_to_gid(&site) {
            ""
        } else {
            gid.as_str()
        };
        if !token_eff.is_empty() || !app.providers.token_bound_to_gid(&site) {
            match app.providers.gallery(app, &site, &gid, token_eff, 0).await {
                Ok(gal) => {
                    let (g_thumb, g_title, g_tags, g_authors, g_lang, g_cat, g_pages) =
                        extract_gallery_detail_fields(&gal.data);
                    if thumb_url.is_empty() && let Some(t) = g_thumb {
                        thumb_url = t;
                        metadata_enriched = true;
                        fetched_remote_meta = true;
                    }
                    if title.is_empty() && let Some(t) = g_title {
                        title = t;
                        metadata_enriched = true;
                        fetched_remote_meta = true;
                    }
                    if tags.is_empty() && !g_tags.is_empty() {
                        tags = g_tags;
                        metadata_enriched = true;
                        fetched_remote_meta = true;
                    }
                    if authors.is_empty() && !g_authors.is_empty() {
                        authors = g_authors;
                        metadata_enriched = true;
                        fetched_remote_meta = true;
                    }
                    if language.is_none() && g_lang.is_some() {
                        language = g_lang;
                        metadata_enriched = true;
                        fetched_remote_meta = true;
                    }
                    if category.is_none() && g_cat.is_some() {
                        category = g_cat;
                        metadata_enriched = true;
                        fetched_remote_meta = true;
                    }
                    if total_pages.is_none() && g_pages.is_some() {
                        total_pages = g_pages;
                        metadata_enriched = true;
                        fetched_remote_meta = true;
                    }
                }
                Err(e) => {
                    failure_notes.push(format!("detail: {}", e.1));
                }
            }
        }
    }

    // Derive missing authors/language from tags & title parser as local fallback
    for t in &tags {
        if let Some((ns, val)) = t.split_once(':') {
            let nsl = ns.trim().to_ascii_lowercase();
            let v = val.trim();
            if matches!(nsl.as_str(), "artist" | "group" | "author")
                && !v.is_empty()
                && !authors.iter().any(|a| a.eq_ignore_ascii_case(v))
            {
                authors.push(v.to_owned());
            } else if nsl == "language"
                && language.is_none()
                && !v.is_empty()
                && !v.eq_ignore_ascii_case("translated")
            {
                language = Some(v.to_owned());
            }
        }
    }
    if authors.is_empty() || language.is_none() {
        let mut parsed = crate::gallery_index::title_parser::parse_title(&title);
        crate::gallery_index::title_parser::enrich_with_utd(&mut parsed, &app.utd);
        if authors.is_empty() && !parsed.artists.is_empty() {
            authors = parsed.artists;
        }
        if language.is_none() && parsed.language.is_some() {
            language = parsed.language;
        }
    }

    // Persist newly enriched metadata into local cache for subsequent resumes/users
    if fetched_remote_meta {
        mgr.put_cached_meta(
            &site,
            &gid,
            CachedGalleryMeta {
                title: title.clone(),
                thumb: thumb_url.clone(),
                token: token.clone(),
                tags: tags.clone(),
                authors: authors.clone(),
                language: language.clone(),
                category: category.clone(),
                total_pages,
                updated_at: now(),
            },
        );
    }

    // Register / unify cross-platform identity in UGI (protected because referenced by history!)
    if work_id.is_none() || !title.is_empty() {
        if let Ok(unified_wid) = app.ugi.register_protected_gallery(
            &app.utd,
            &site,
            &gid,
            &token,
            &title,
            total_pages,
            language.as_deref(),
        ) {
            work_id = Some(unified_wid);
        }
    }
    let final_work_id = work_id.unwrap_or_else(|| format!("{site}:{gid}"));

    // UTD standardization (Section 3): retains native tags, preserves 1-to-many / many-to-many,
    // never forces ambiguous tags, weights each concept at most once per work!
    let std_tags = standardize_tags_with_utd(&app.utd, &site, &tags);

    // 4-Stage Embedding Reuse & Extraction Priority (Section 5)
    let mut embedding: Option<Vec<f32>> = None;
    let mut embedding_reused = false;
    let mut embedding_computed = false;
    let mut cover_fetched = false;

    // 1. Current user's existing learning sample embedding for this UGI work_id
    if let Some(existing_emb) = app
        .user_profiles
        .lookup_existing_sample_embedding(user_scope, &final_work_id)
    {
        embedding = Some(existing_emb);
        embedding_reused = true;
    }

    // 2. Shared FP16 Embedding cache (validated for model_version + preprocess_version + dim + norm)
    if embedding.is_none() && !thumb_url.is_empty() {
        let cid = cover_url_key(&thumb_url);
        if let Some(cached) = app.cache_mgr.get_visual_embedding(
            &cid,
            DINOV2_MODEL_VERSION,
            DINOV2_PREPROCESS_VERSION,
            false,
        ) && is_valid_compatible_embedding(
            &cached.vector,
            Some(&cached.model_version),
            Some(&cached.preprocess_version),
        ) {
            embedding = Some(cached.vector);
            embedding_reused = true;
        }
    }

    // 3. Local cover disk cache -> 4. Remote cover via Provider + DINOv2 inference
    if embedding.is_none() && !thumb_url.is_empty() {
        let cid = cover_url_key(&thumb_url);
        let app_c = app.clone();
        let thumb_c = thumb_url.clone();
        let cached_bytes = tokio::task::spawn_blocking(move || {
            crate::cache::read_cover_with_mode(&app_c, &thumb_c, false)
        })
        .await
        .ok()
        .flatten();

        let cover_bytes_res = if let Some((bytes, _mime)) = cached_bytes {
            Ok(bytes)
        } else {
            match crate::providers::eh::client::fetch_cover_bytes(app, &thumb_url).await {
                Ok((bytes, _)) => {
                    cover_fetched = true;
                    Ok(bytes)
                }
                Err(e) => Err(e),
            }
        };

        match cover_bytes_res {
            Ok(bytes) => match app.visual.embed_bytes(bytes).await {
                Ok(vec) if is_valid_compatible_embedding(&vec, None, None) => {
                    let ext = crate::cache::external_used_bytes(app);
                    let _ = app.cache_mgr.put_visual_embedding(
                        &cid,
                        DINOV2_MODEL_VERSION,
                        DINOV2_PREPROCESS_VERSION,
                        vec.clone(),
                        ext,
                        max_cache_bytes,
                    );
                    embedding = Some(vec);
                    embedding_computed = true;
                }
                Ok(_) => {
                    failure_notes.push("DINOv2 向量校验失败".into());
                }
                Err(e) => {
                    failure_notes.push(format!("embed: {}", e.1));
                }
            },
            Err(e) => {
                failure_notes.push(format!("cover: {}", e.1));
            }
        }
    } else if embedding.is_none() && thumb_url.is_empty() {
        failure_notes.push("缺少封面地址，无法提取视觉向量".into());
    }

    // Record failure only when we could NOT produce a valid embedding (so retry-failed can retry it)
    let failure_reason = if embedding.is_none() && !failure_notes.is_empty() {
        Some(failure_notes.join("; "))
    } else {
        None
    };

    let seed = HistoricalProfileSeedItem {
        event_id: queued.event_id.clone(),
        work_id: final_work_id,
        title,
        provider_id: site,
        gallery_id: gid,
        category,
        cover_url: (!thumb_url.is_empty()).then_some(thumb_url),
        pages_viewed: queued.page,
        total_pages,
        timestamp_ms: queued.time_ms,
        tags: std_tags.native_tags,
        utd_concept_ids: std_tags.utd_concept_ids,
        weighting_tags: std_tags.weighting_tags,
        authors,
        language,
        embedding,
        allow_enrich_if_processed: is_retry_pass,
    };

    PreparedBackfillItem {
        queued,
        seed,
        metadata_enriched,
        cover_fetched,
        embedding_reused,
        embedding_computed,
        failure_reason,
    }
}

/// Dedicated tag integrity repair pipeline for `POST /api/profile/repair-tags` (Sections 2 & 7):
/// 1. Cleans malformed tags (`[object Object]`, `null`, etc.) from local metadata cache & checkpoints.
/// 2. Detects samples with invalid or missing tags in the current user's profile.
/// 3. Re-fetches ONLY missing tags via existing Provider `preview` / `gallery` interfaces
///    (NEVER re-downloads covers or recomputes DINOv2 embeddings!).
/// 4. Applies UTD standardization and cleanly recomputes tag weights & summaries while preserving
///    all existing DINOv2 embeddings, reading progress, CTR windows, calibration history, and feedback.
pub async fn repair_user_profile_tags(
    app: &App,
    user: Option<&str>,
    user_scope: &str,
    allowed_sites: &[String],
) -> Result<TagRepairReport> {
    let cached_meta_cleaned = app.history_import.purge_invalid_cached_tags();

    // Build lookup map of (work_id -> (site, gid, token)) from current user's history + UGI
    let hist_val = match user {
        Some(id) => crate::users::read_record(app, id, "history", serde_json::json!({"entries": []}))
            .unwrap_or_else(|_| serde_json::json!({"entries": []})),
        None => app.history.lock().unwrap().clone(),
    };
    let mut locator_by_wid: HashMap<String, (String, String, String)> = HashMap::new();
    for e in hist_val["entries"].as_array().into_iter().flatten() {
        let site = e["site"].as_str().unwrap_or("").trim().to_ascii_lowercase();
        let gid = e["gid"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| e["gid"].as_u64().map(|n| n.to_string()))
            .unwrap_or_default();
        if site.is_empty() || gid.is_empty() {
            continue;
        }
        let token = e["token"].as_str().unwrap_or("").trim().to_owned();
        let wid = e["workId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| app.ugi.lookup_work_id(&site, &gid))
            .unwrap_or_else(|| format!("{site}:{gid}"));
        locator_by_wid
            .entry(wid)
            .or_insert_with(|| (site, gid, token));
    }

    let targets = app.user_profiles.detect_tag_repair_targets(user_scope);
    let mut patches: HashMap<String, EnrichedTagPatch> = HashMap::new();
    let mut works_refetched = 0usize;
    let mut works_refetch_failed = 0usize;

    // Fetch missing tags in small concurrent batches (3 at a time), ZERO cover downloads!
    for chunk in targets.chunks(PIPELINE_BATCH_SIZE) {
        let mut futs = Vec::with_capacity(chunk.len());
        for t in chunk {
            let mut site = t.provider_id.trim().to_ascii_lowercase();
            let mut gid = t.gallery_id.trim().to_owned();
            let mut token = String::new();
            if let Some((hs, hg, ht)) = locator_by_wid.get(&t.work_id) {
                if site.is_empty() || site == "ugi" {
                    site = hs.clone();
                }
                if gid.is_empty() {
                    gid = hg.clone();
                }
                token = ht.clone();
            }
            if (site.is_empty() || gid.is_empty() || token.is_empty())
                && let Some(work_val) = app.ugi.get_work(&t.work_id)
                && let Some(first) = work_val["galleries"].as_array().and_then(|a| a.first())
            {
                if site.is_empty() || site == "ugi" {
                    site = first["providerId"].as_str().unwrap_or("").trim().to_ascii_lowercase();
                }
                if gid.is_empty() {
                    gid = first["nativeId"].as_str().unwrap_or("").trim().to_owned();
                }
                if token.is_empty() {
                    token = first["token"].as_str().unwrap_or("").trim().to_owned();
                }
            }
            let wid = t.work_id.clone();
            let allowed = user.is_none() || allowed_sites.iter().any(|a| a == &site);
            let app_c = app.clone();
            futs.push(tokio::spawn(async move {
                if !allowed || site.is_empty() || gid.is_empty() || !app_c.providers.contains(&site) {
                    return (wid, None, false);
                }
                // Check local meta cache first
                if let Some(cached) = app_c.history_import.get_cached_meta(&site, &gid)
                    && !cached.tags.is_empty()
                {
                    return (
                        wid,
                        Some(EnrichedTagPatch {
                            tags: cached.tags,
                            authors: cached.authors,
                            language: cached.language,
                            category: cached.category,
                        }),
                        false,
                    );
                }
                let mut tags = Vec::new();
                let mut authors = Vec::new();
                let mut language = None;
                let mut category = None;
                let mut had_err = false;

                let empty_q = Query::new();
                if let Ok(card) = app_c.providers.preview(&app_c, &site, &gid, &empty_q).await {
                    tags = crate::search::preferences::extract_summary_tags(&card);
                    if token.is_empty() && !card.token.trim().is_empty() {
                        token = card.token.trim().to_owned();
                    }
                    if category.is_none() {
                        category = card.category.clone();
                    }
                    if language.is_none() {
                        language = card.language.clone();
                    }
                }
                if tags.is_empty() {
                    let token_eff = if !token.is_empty() {
                        token.as_str()
                    } else if !app_c.providers.token_bound_to_gid(&site) {
                        ""
                    } else {
                        gid.as_str()
                    };
                    if !token_eff.is_empty() || !app_c.providers.token_bound_to_gid(&site) {
                        match app_c.providers.gallery(&app_c, &site, &gid, token_eff, 0).await {
                            Ok(gal) => {
                                let (_, _, g_tags, g_authors, g_lang, g_cat, _) =
                                    extract_gallery_detail_fields(&gal.data);
                                if !g_tags.is_empty() {
                                    tags = g_tags;
                                }
                                if !g_authors.is_empty() {
                                    authors = g_authors;
                                }
                                if language.is_none() {
                                    language = g_lang;
                                }
                                if category.is_none() {
                                    category = g_cat;
                                }
                            }
                            Err(_) => {
                                had_err = true;
                            }
                        }
                    }
                }
                if !tags.is_empty() {
                    let mut meta = app_c
                        .history_import
                        .get_cached_meta(&site, &gid)
                        .unwrap_or_default();
                    meta.tags = tags.clone();
                    if meta.authors.is_empty() {
                        meta.authors = authors.clone();
                    }
                    if meta.language.is_none() {
                        meta.language = language.clone();
                    }
                    if meta.category.is_none() {
                        meta.category = category.clone();
                    }
                    meta.updated_at = now();
                    app_c.history_import.put_cached_meta(&site, &gid, meta);
                    (
                        wid,
                        Some(EnrichedTagPatch {
                            tags,
                            authors,
                            language,
                            category,
                        }),
                        false,
                    )
                } else {
                    (wid, None, had_err)
                }
            }));
        }
        for h in futs {
            if let Ok((wid, patch_opt, failed)) = h.await {
                if let Some(p) = patch_opt {
                    patches.insert(wid, p);
                    works_refetched += 1;
                } else if failed {
                    works_refetch_failed += 1;
                }
            }
        }
    }

    let mut report = app
        .user_profiles
        .apply_tag_repair(user_scope, &app.utd, &patches)?;
    report.cached_meta_cleaned = cached_meta_cleaned;
    report.works_refetched = works_refetched;
    report.works_refetch_failed = works_refetch_failed;
    Ok(report)
}
