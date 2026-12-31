//! Global Dynamic Cache Manager (Per-Category Weighted SLRU Pop Queues + Proportional Global Pop Out).
//!
//! Incrementally upgrades EH Web's existing Queue Pop Out cache mechanism:
//! - Single shared global budget (default 768 MB, user-configurable) with **dynamic soft
//!   proportional quotas** (no reserved physical space, no independent hard caps):
//!     * `image`            : 55% (422.40 MB @ 768 MB)
//!     * `cover`            : 20% (153.60 MB @ 768 MB)
//!     * `path`             :  2% ( 15.36 MB @ 768 MB)
//!     * `ugi`              : 12% ( 92.16 MB @ 768 MB)  [UGI index + 176 B cover fingerprints]
//!     * `visual_embedding` :  8% ( 61.44 MB @ 768 MB)
//!     * `search`           :  3% ( 23.04 MB @ 768 MB)  [search sessions + rec snapshots]
//! - Any category may freely borrow unused capacity when global usage is below High Watermark (95%).
//! - Each category owns an independent logical Weighted SLRU Pop Queue (`probation` + `protected`
//!   ordered MRU head -> LRU tail) + Pin protection + per-category eviction statistics.
//! - Global Pop Out Scheduler (95% High -> 85% Low, 100% Hard Limit):
//!     1. Purges expired/invalid entries first.
//!     2. Computes `actual_bytes / target_quota_bytes` per category.
//!     3. Prioritizes the most over-quota category, popping the lowest-value unpinned object
//!        from that category's Pop Queue first.
//!     4. Falls back to other categories only when over-quota categories have no safely
//!        evictable items left.
//! - Permanent business data (history, favorites, downloads, preferences, protected UGI links,
//!   manually confirmed/split relations, model weights) is strictly protected from eviction.

use crate::now;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const HIGH_WATERMARK_RATIO: f64 = 0.95;
pub const LOW_WATERMARK_RATIO: f64 = 0.85;
pub const PROTECTED_SOFT_RATIO: f64 = 0.60;

pub const QUOTA_IMAGE: f64 = 0.55;
pub const QUOTA_COVER: f64 = 0.20;
pub const QUOTA_PATH: f64 = 0.02;
pub const QUOTA_UGI: f64 = 0.12;
pub const QUOTA_VISUAL: f64 = 0.08;
pub const QUOTA_SEARCH: f64 = 0.03;

const SLRU_INDEX_FILE: &str = "_slru_index.json";
const VISUAL_EMB_DIR: &str = "_visual_embeddings";
const PROMOTE_HIT_THRESHOLD: f64 = 1.85;
const FREQ_DECAY_HALF_LIFE_MS: f64 = 6.0 * 3600.0 * 1000.0; // 6 hours

pub fn ugi_work_cache_key(work_id: &str) -> String {
    format!("ugi:wk:{work_id}")
}

/// Normalizes legacy cache type IDs into the 6 canonical cache categories (plus plugin types).
pub fn canonical_cache_type(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ugi_temp" | "ugi_index" | "ugi" => "ugi".into(),
        "search_session" | "rec_snapshot" | "search" => "search".into(),
        "visual_embedding" | "visual" => "visual_embedding".into(),
        "image" => "image".into(),
        "cover" => "cover".into(),
        "path" => "path".into(),
        other => other.to_owned(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueTier {
    Probation,
    Protected,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheTypeMeta {
    pub id: String,
    pub label: String,
    /// Dynamic soft proportional quota target in `[0.0, 1.0]` (non-hard; steers eviction priority).
    pub target_ratio: f64,
    /// Relative retention weight (higher = more valuable to retain).
    pub base_weight: f64,
    /// Network refetch cost in `[0.0, 1.0]`.
    pub network_cost: f64,
    /// Local recomputation cost in `[0.0, 1.0]`.
    pub compute_cost: f64,
    /// Optional default TTL in milliseconds (`None` = no hard TTL).
    pub default_ttl_ms: Option<u64>,
    pub builtin: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheObjectMeta {
    pub key: String,
    pub cache_type: String,
    pub bytes: u64,
    pub tier: QueueTier,
    pub created_at: u64,
    pub last_accessed_at: u64,
    /// Time-decayed genuine user access frequency (background prefetch does NOT increment this!).
    pub decayed_freq: f64,
    pub ttl_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_path: Option<String>,
    #[serde(default)]
    pub is_dir: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvictedObject {
    pub key: String,
    pub cache_type: String,
    pub bytes: u64,
    pub rel_path: Option<String>,
    pub is_dir: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TypeUsageSummary {
    pub id: String,
    pub label: String,
    pub bytes: u64,
    pub actual_ratio: f64,
    pub target_ratio: f64,
    pub target_bytes: u64,
    pub reclaimable_bytes: u64,
    pub protected_bytes: u64,
    pub count: usize,
    pub probation_count: usize,
    pub protected_count: usize,
    pub pinned_bytes: u64,
    pub evictions: u64,
    pub evicted_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulerDiagnostics {
    pub high_watermark_ratio: f64,
    pub low_watermark_ratio: f64,
    pub high_watermark_bytes: u64,
    pub low_watermark_bytes: u64,
    pub reserved_bytes: u64,
    pub pinned_bytes: u64,
    pub pinned_count: usize,
    pub probation_count: usize,
    pub protected_count: usize,
    pub total_evictions: u64,
    pub total_evicted_bytes: u64,
    pub last_sweep_at: Option<u64>,
    pub state: String, // "normal" | "above_high" | "protected_over_cap" | "disabled"
    pub registered_types: Vec<CacheTypeMeta>,
    pub per_type: Vec<TypeUsageSummary>,
}

/// Visual Embedding cache record (recomputable; strictly separate from durable user preference
/// centers and model weight files!).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualEmbeddingEntry {
    pub content_id: String,
    pub model_version: String,
    pub preprocess_version: String,
    pub vector: Vec<f32>,
    pub created_at: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct PersistedSlruIndex {
    version: u32,
    entries: Vec<CacheObjectMeta>,
}

/// Independent per-category Weighted SLRU Pop Queue (head = MRU, tail = LRU / first Pop Out).
#[derive(Default)]
struct CategoryQueue {
    probation: VecDeque<String>,
    protected: VecDeque<String>,
    evictions: u64,
    evicted_bytes: u64,
}

impl CategoryQueue {
    fn remove_key(&mut self, key: &str) {
        if let Some(pos) = self.probation.iter().position(|k| k == key) {
            self.probation.remove(pos);
        }
        if let Some(pos) = self.protected.iter().position(|k| k == key) {
            self.protected.remove(pos);
        }
    }

    fn push_front(&mut self, tier: QueueTier, key: String) {
        self.remove_key(&key);
        match tier {
            QueueTier::Probation => self.probation.push_front(key),
            QueueTier::Protected => self.protected.push_front(key),
        }
    }
}

struct ManagerInner {
    cache_dir: PathBuf,
    types: HashMap<String, CacheTypeMeta>,
    entries: HashMap<String, CacheObjectMeta>,
    queues: HashMap<String, CategoryQueue>,
    pins: HashMap<String, usize>,
    reserved_bytes: u64,
    total_evictions: u64,
    total_evicted_bytes: u64,
    last_sweep_at: Option<u64>,
    dirty_since_save: usize,
}

impl ManagerInner {
    fn rebuild_queues_from_entries(&mut self) {
        self.queues.clear();
        for tid in self.types.keys() {
            self.queues.insert(tid.clone(), CategoryQueue::default());
        }
        let mut sorted: Vec<&CacheObjectMeta> = self.entries.values().collect();
        // Sort newest-accessed first so push_back builds MRU head -> LRU tail!
        sorted.sort_by(|a, b| {
            b.last_accessed_at
                .cmp(&a.last_accessed_at)
                .then_with(|| a.key.cmp(&b.key))
        });
        for e in sorted {
            let q = self.queues.entry(e.cache_type.clone()).or_default();
            match e.tier {
                QueueTier::Probation => q.probation.push_back(e.key.clone()),
                QueueTier::Protected => q.protected.push_back(e.key.clone()),
            }
        }
    }
}

/// Unified dynamic cache scheduler with independent per-category Pop Queues and
/// proportional soft-quota Global Pop Out.
pub struct GlobalCacheManager {
    inner: Mutex<ManagerInner>,
}

/// RAII atomic space reservation guard. Automatically releases unused reservation bytes on drop
/// so concurrent writers can never breach the 100% hard limit or leak reserved capacity.
pub struct SpaceReservation {
    mgr: Arc<GlobalCacheManager>,
    bytes: u64,
    active: bool,
}

impl SpaceReservation {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn commit(mut self) {
        if self.active {
            self.active = false;
            self.mgr.release_reservation(self.bytes);
        }
    }
}

impl Drop for SpaceReservation {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.mgr.release_reservation(self.bytes);
        }
    }
}

/// RAII reference-counted Pin guard protecting an actively used cache object from eviction.
pub struct PinGuard {
    mgr: Arc<GlobalCacheManager>,
    key: String,
}

impl Drop for PinGuard {
    fn drop(&mut self) {
        self.mgr.unpin(&self.key);
    }
}

fn default_cache_types() -> HashMap<String, CacheTypeMeta> {
    let list = [
        CacheTypeMeta {
            id: "image".into(),
            label: "图片缓存".into(),
            target_ratio: QUOTA_IMAGE,
            base_weight: 1.0,
            network_cost: 0.70,
            compute_cost: 0.25,
            default_ttl_ms: None,
            builtin: true,
        },
        CacheTypeMeta {
            id: "cover".into(),
            label: "封面缓存".into(),
            target_ratio: QUOTA_COVER,
            base_weight: 1.35,
            network_cost: 0.55,
            compute_cost: 0.15,
            default_ttl_ms: None,
            builtin: true,
        },
        CacheTypeMeta {
            id: "path".into(),
            label: "路径缓存".into(),
            target_ratio: QUOTA_PATH,
            base_weight: 1.15,
            network_cost: 0.10,
            compute_cost: 0.10,
            default_ttl_ms: None,
            builtin: true,
        },
        CacheTypeMeta {
            id: "ugi".into(),
            label: "UGI 作品索引及图像指纹".into(),
            target_ratio: QUOTA_UGI,
            base_weight: 1.30,
            network_cost: 0.25,
            compute_cost: 0.60,
            default_ttl_ms: None,
            builtin: true,
        },
        CacheTypeMeta {
            id: "visual_embedding".into(),
            label: "视觉 Embedding 缓存".into(),
            target_ratio: QUOTA_VISUAL,
            base_weight: 1.85,
            network_cost: 0.10,
            compute_cost: 0.92,
            default_ttl_ms: Some(30 * 24 * 3600 * 1000),
            builtin: true,
        },
        CacheTypeMeta {
            id: "search".into(),
            label: "搜索及推荐缓存".into(),
            target_ratio: QUOTA_SEARCH,
            base_weight: 1.05,
            network_cost: 0.50,
            compute_cost: 0.30,
            default_ttl_ms: Some(24 * 3600 * 1000),
            builtin: true,
        },
    ];
    list.into_iter().map(|t| (t.id.clone(), t)).collect()
}

/// Computes the deterministic visual embedding cache key from content ID, model version,
/// and preprocessing pipeline version.
pub fn visual_embedding_cache_key(
    content_id: &str,
    model_version: &str,
    preprocess_version: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(content_id.as_bytes());
    h.update(b"|");
    h.update(model_version.as_bytes());
    h.update(b"|");
    h.update(preprocess_version.as_bytes());
    format!("vemb:{}", hex::encode(&h.finalize()[..16]))
}

const VISUAL_EMB_MAGIC: &[u8; 4] = b"EHV1";

fn encode_fp16_cache_file(
    model_version: &str,
    preprocess_version: &str,
    vector: &[f32],
) -> Vec<u8> {
    let mv = model_version.as_bytes();
    let pv = preprocess_version.as_bytes();
    let fp16 = crate::visual::encode_fp16_vec(vector);
    let mut buf = Vec::with_capacity(10 + mv.len() + pv.len() + fp16.len());
    buf.extend_from_slice(VISUAL_EMB_MAGIC);
    buf.extend_from_slice(&(mv.len() as u16).to_le_bytes());
    buf.extend_from_slice(&(pv.len() as u16).to_le_bytes());
    buf.extend_from_slice(&(vector.len() as u16).to_le_bytes());
    buf.extend_from_slice(mv);
    buf.extend_from_slice(pv);
    buf.extend_from_slice(&fp16);
    buf
}

fn decode_fp16_cache_file(bytes: &[u8]) -> Option<(String, String, Vec<f32>)> {
    if bytes.len() < 10 || &bytes[0..4] != VISUAL_EMB_MAGIC {
        return None;
    }
    let mv_len = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    let pv_len = u16::from_le_bytes([bytes[6], bytes[7]]) as usize;
    let dim = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
    let vec_start = 10 + mv_len + pv_len;
    let vec_end = vec_start + dim * 2;
    if bytes.len() != vec_end || dim == 0 {
        return None;
    }
    let mv = String::from_utf8(bytes[10..10 + mv_len].to_vec()).ok()?;
    let pv = String::from_utf8(bytes[10 + mv_len..vec_start].to_vec()).ok()?;
    let vec = crate::visual::decode_fp16_vec(&bytes[vec_start..vec_end])?;
    Some((mv, pv, vec))
}

impl GlobalCacheManager {
    pub fn open(cache_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&cache_dir);
        let mut entries = HashMap::new();
        let index_path = cache_dir.join(SLRU_INDEX_FILE);
        if let Ok(bytes) = fs::read(&index_path)
            && let Ok(persisted) = serde_json::from_slice::<PersistedSlruIndex>(&bytes)
        {
            for mut e in persisted.entries {
                e.cache_type = canonical_cache_type(&e.cache_type);
                entries.insert(e.key.clone(), e);
            }
        }
        let mut inner = ManagerInner {
            cache_dir,
            types: default_cache_types(),
            entries,
            queues: HashMap::new(),
            pins: HashMap::new(),
            reserved_bytes: 0,
            total_evictions: 0,
            total_evicted_bytes: 0,
            last_sweep_at: None,
            dirty_since_save: 0,
        };
        inner.rebuild_queues_from_entries();
        let mgr = Self {
            inner: Mutex::new(inner),
        };
        mgr.reconcile_visual_embeddings_on_disk();
        mgr
    }

    /// Registers a custom plugin cache type dynamically.
    pub fn register_plugin_type(
        &self,
        id: &str,
        label: &str,
        base_weight: f64,
        network_cost: f64,
        compute_cost: f64,
        default_ttl_ms: Option<u64>,
    ) {
        let clean_id = canonical_cache_type(id);
        if clean_id.is_empty() {
            return;
        }
        let mut st = self.inner.lock().unwrap();
        st.types.insert(
            clean_id.clone(),
            CacheTypeMeta {
                id: clean_id.clone(),
                label: label.trim().to_owned(),
                target_ratio: 0.05,
                base_weight: base_weight.clamp(0.2, 5.0),
                network_cost: network_cost.clamp(0.0, 1.0),
                compute_cost: compute_cost.clamp(0.0, 1.0),
                default_ttl_ms,
                builtin: false,
            },
        );
        st.queues.entry(clean_id).or_default();
    }

    /// Reconciles visual embedding files on disk after startup or crash recovery.
    pub fn reconcile_visual_embeddings_on_disk(&self) {
        let mut st = self.inner.lock().unwrap();
        let dir = st.cache_dir.join(VISUAL_EMB_DIR);
        let mut disk_files: HashMap<String, (String, u64)> = HashMap::new();
        if let Ok(read_dir) = fs::read_dir(&dir) {
            for entry in read_dir.flatten() {
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if !meta.is_file() || meta.len() == 0 {
                    continue;
                }
                if let Some(fname) = entry.file_name().to_str()
                    && let Some(stem) = fname
                        .strip_suffix(".f16")
                        .or_else(|| fname.strip_suffix(".json"))
                {
                    let key = format!("vemb:{stem}");
                    disk_files.insert(key, (format!("{VISUAL_EMB_DIR}/{fname}"), meta.len()));
                }
            }
        }
        st.entries
            .retain(|k, v| v.cache_type != "visual_embedding" || disk_files.contains_key(k));
        let ts = now();
        let default_ttl = st
            .types
            .get("visual_embedding")
            .and_then(|t| t.default_ttl_ms);
        for (key, (rel_path, bytes)) in disk_files {
            st.entries
                .entry(key.clone())
                .and_modify(|e| {
                    e.bytes = bytes;
                    e.rel_path = Some(rel_path.clone());
                })
                .or_insert(CacheObjectMeta {
                    key,
                    cache_type: "visual_embedding".into(),
                    bytes,
                    tier: QueueTier::Probation,
                    created_at: ts,
                    last_accessed_at: ts,
                    decayed_freq: 1.0,
                    ttl_ms: default_ttl,
                    rel_path: Some(rel_path),
                    is_dir: false,
                });
        }
        st.rebuild_queues_from_entries();
    }

    pub fn sync_existing_object(
        &self,
        key: &str,
        cache_type: &str,
        bytes: u64,
        rel_path: Option<String>,
        is_dir: bool,
    ) {
        let ctype = canonical_cache_type(cache_type);
        let mut st = self.inner.lock().unwrap();
        let ts = now();
        let default_ttl = st.types.get(&ctype).and_then(|t| t.default_ttl_ms);
        let is_new = !st.entries.contains_key(key);
        st.entries
            .entry(key.to_owned())
            .and_modify(|e| {
                e.cache_type = ctype.clone();
                e.bytes = bytes;
                e.rel_path = rel_path.clone();
                e.is_dir = is_dir;
            })
            .or_insert(CacheObjectMeta {
                key: key.to_owned(),
                cache_type: ctype.clone(),
                bytes,
                tier: QueueTier::Probation,
                created_at: ts,
                last_accessed_at: ts,
                decayed_freq: 1.0,
                ttl_ms: default_ttl,
                rel_path,
                is_dir,
            });
        if is_new {
            st.queues
                .entry(ctype)
                .or_default()
                .push_front(QueueTier::Probation, key.to_owned());
        }
    }

    pub fn retain_keys_for_type(
        &self,
        cache_type: &str,
        live_keys: &std::collections::HashSet<String>,
    ) {
        let ctype = canonical_cache_type(cache_type);
        let mut st = self.inner.lock().unwrap();
        st.entries
            .retain(|k, v| v.cache_type != ctype || live_keys.contains(k));
        if let Some(q) = st.queues.get_mut(&ctype) {
            q.probation.retain(|k| live_keys.contains(k));
            q.protected.retain(|k| live_keys.contains(k));
        }
    }

    /// Registers or updates an object in its category's independent Pop Queue.
    /// Brand-new objects ALWAYS enter the MRU front of `QueueTier::Probation` so bulk writes
    /// never flush already-promoted `Protected` objects!
    pub fn register_write(
        &self,
        key: &str,
        cache_type: &str,
        bytes: u64,
        rel_path: Option<String>,
        is_dir: bool,
        ttl_override_ms: Option<u64>,
    ) {
        let ctype = canonical_cache_type(cache_type);
        let mut st = self.inner.lock().unwrap();
        let ts = now();
        let ttl = ttl_override_ms.or_else(|| st.types.get(&ctype).and_then(|t| t.default_ttl_ms));
        let tier = if let Some(e) = st.entries.get_mut(key) {
            e.cache_type = ctype.clone();
            e.bytes = bytes;
            e.last_accessed_at = ts;
            if rel_path.is_some() {
                e.rel_path = rel_path;
            }
            e.is_dir = is_dir;
            if ttl_override_ms.is_some() {
                e.ttl_ms = ttl;
            }
            e.tier
        } else {
            st.entries.insert(
                key.to_owned(),
                CacheObjectMeta {
                    key: key.to_owned(),
                    cache_type: ctype.clone(),
                    bytes,
                    tier: QueueTier::Probation,
                    created_at: ts,
                    last_accessed_at: ts,
                    decayed_freq: 1.0,
                    ttl_ms: ttl,
                    rel_path,
                    is_dir,
                },
            );
            QueueTier::Probation
        };
        st.queues
            .entry(ctype)
            .or_default()
            .push_front(tier, key.to_owned());
        st.dirty_since_save += 1;
        if st.dirty_since_save >= 8 {
            Self::persist_locked(&mut st);
        }
    }

    /// Records an access to an existing cache object.
    ///
    /// - When `is_background == true`: does NOT increment frequency, does NOT move to MRU head,
    ///   and does NOT promote from `Probation` to `Protected`.
    /// - When `is_background == false`: updates `last_accessed_at`, increments time-decayed
    ///   frequency, moves the entry to the **MRU front** of its category queue, and promotes to
    ///   `Protected` once `decayed_freq >= 2.0`.
    pub fn record_access(&self, key: &str, is_background: bool) {
        if is_background {
            return;
        }
        let mut st = self.inner.lock().unwrap();
        let Some((ctype, new_tier)) = st.entries.get_mut(key).map(|entry| {
            let ts = now();
            let dt = ts.saturating_sub(entry.last_accessed_at) as f64;
            let decay = (-dt * std::f64::consts::LN_2 / FREQ_DECAY_HALF_LIFE_MS).exp();
            entry.decayed_freq = (entry.decayed_freq * decay + 1.0).min(100.0);
            entry.last_accessed_at = ts;
            if entry.tier == QueueTier::Probation && entry.decayed_freq >= PROMOTE_HIT_THRESHOLD {
                entry.tier = QueueTier::Protected;
            }
            (entry.cache_type.clone(), entry.tier)
        }) else {
            return;
        };
        st.queues
            .entry(ctype)
            .or_default()
            .push_front(new_tier, key.to_owned());
        st.dirty_since_save += 1;
        if st.dirty_since_save >= 12 {
            Self::persist_locked(&mut st);
        }
    }

    pub fn remove_entry(&self, key: &str) -> Option<CacheObjectMeta> {
        let mut st = self.inner.lock().unwrap();
        let removed = st.entries.remove(key);
        if let Some(ref e) = removed {
            if let Some(q) = st.queues.get_mut(&e.cache_type) {
                q.remove_key(key);
            }
            st.dirty_since_save += 1;
        }
        removed
    }

    /// Returns the ordered keys (head = MRU -> tail = LRU) of a specific category's Pop Queue.
    pub fn category_queue_order(&self, cache_type: &str, tier: QueueTier) -> Vec<String> {
        let ctype = canonical_cache_type(cache_type);
        let st = self.inner.lock().unwrap();
        let Some(q) = st.queues.get(&ctype) else {
            return Vec::new();
        };
        match tier {
            QueueTier::Probation => q.probation.iter().cloned().collect(),
            QueueTier::Protected => q.protected.iter().cloned().collect(),
        }
    }

    pub fn entry_decayed_freq(&self, key: &str) -> Option<f64> {
        self.inner.lock().unwrap().entries.get(key).map(|e| e.decayed_freq)
    }

    /// Pins a cache object while an active task is using it.
    pub fn pin(self: &Arc<Self>, key: &str) -> PinGuard {
        {
            let mut st = self.inner.lock().unwrap();
            *st.pins.entry(key.to_owned()).or_insert(0) += 1;
        }
        PinGuard {
            mgr: self.clone(),
            key: key.to_owned(),
        }
    }

    pub fn unpin(&self, key: &str) {
        let mut st = self.inner.lock().unwrap();
        if let Some(cnt) = st.pins.get_mut(key) {
            if *cnt <= 1 {
                st.pins.remove(key);
            } else {
                *cnt -= 1;
            }
        }
    }

    pub fn is_pinned(&self, key: &str) -> bool {
        self.inner.lock().unwrap().pins.contains_key(key)
    }

    /// Atomically reserves `requested_bytes` prior to writing a cache object.
    /// Category soft quotas NEVER block writes when global space is available!
    pub fn try_reserve(
        self: &Arc<Self>,
        requested_bytes: u64,
        external_used_bytes: u64,
        max_bytes: u64,
    ) -> Option<SpaceReservation> {
        if max_bytes == 0 || requested_bytes == 0 || requested_bytes > max_bytes {
            return None;
        }
        let mut st = self.inner.lock().unwrap();
        let slru_used: u64 = st.entries.values().map(|e| e.bytes).sum();
        let current_total = slru_used
            .saturating_add(external_used_bytes)
            .saturating_add(st.reserved_bytes);
        if current_total.saturating_add(requested_bytes) > max_bytes {
            return None;
        }
        st.reserved_bytes = st.reserved_bytes.saturating_add(requested_bytes);
        Some(SpaceReservation {
            mgr: self.clone(),
            bytes: requested_bytes,
            active: true,
        })
    }

    fn release_reservation(&self, bytes: u64) {
        let mut st = self.inner.lock().unwrap();
        st.reserved_bytes = st.reserved_bytes.saturating_sub(bytes);
    }

    pub fn reserved_bytes(&self) -> u64 {
        self.inner.lock().unwrap().reserved_bytes
    }

    /// Computes retention score for an object within its category Pop Queue (LOWER => popped FIRST).
    fn retention_score(
        entry: &CacheObjectMeta,
        meta: Option<&CacheTypeMeta>,
        queue_tail_rank: f64, // 0.0 at tail (oldest), 1.0 at head (MRU)
        now_ms: u64,
    ) -> f64 {
        if let Some(ttl) = entry.ttl_ms
            && now_ms.saturating_sub(entry.created_at) >= ttl
        {
            return f64::NEG_INFINITY;
        }

        let dt_ms = now_ms.saturating_sub(entry.last_accessed_at) as f64;
        let recency = (-dt_ms / (12.0 * 3600.0 * 1000.0)).exp().clamp(0.01, 1.0);
        let freq_decay = (-dt_ms * std::f64::consts::LN_2 / FREQ_DECAY_HALF_LIFE_MS).exp();
        let eff_freq = (entry.decayed_freq * freq_decay).max(0.05);

        let type_weight = meta.map(|m| m.base_weight).unwrap_or(1.0);
        let net_cost = meta.map(|m| m.network_cost).unwrap_or(0.5);
        let compute_cost = meta.map(|m| m.compute_cost).unwrap_or(0.2);
        let rebuild_factor = 1.0 + 0.8 * net_cost + 1.2 * compute_cost;

        let size_kb = (entry.bytes as f64 / 1024.0).max(1.0);
        let size_penalty = 1.0 / (std::f64::consts::E + size_kb).ln();

        let tier_mult = match entry.tier {
            QueueTier::Protected => 2.5,
            QueueTier::Probation => 1.0,
        };

        // Combine recency, queue position (head=MRU > tail=LRU), decayed frequency, size & cost
        type_weight
            * rebuild_factor
            * tier_mult
            * (0.30 * recency + 0.25 * (0.2 + 0.8 * queue_tail_rank) + 0.45 * (1.0 + eff_freq).ln())
            * size_penalty
    }

    /// Global Proportional Pop Out Scheduler (Section 8):
    ///
    /// - When global space is below High Watermark (95%), NO eviction runs regardless of whether
    ///   any individual category exceeds its soft target quota (categories freely borrow capacity!).
    /// - At High Watermark (>= 95%) or explicit reservation pressure:
    ///     1. Evicts all expired TTL entries across all categories first.
    ///     2. Computes `actual_bytes / target_quota_bytes` for every category.
    ///     3. Selects the most over-quota category (`ratio > 1.0`) that has evictable entries,
    ///        and pops the lowest retention-value unpinned object from that category's Pop Queue.
    ///     4. Repeats until `total_used <= target_bytes` (default 85% Low Watermark).
    ///     5. Falls back to the globally lowest-value evictable object across other categories
    ///        only if over-quota categories have no safely evictable entries remaining.
    pub fn pop_out_to_target(
        &self,
        external_used_bytes: u64,
        max_bytes: u64,
        explicit_target_bytes: Option<u64>,
        keep_keys: &[&str],
    ) -> Vec<EvictedObject> {
        self.pop_out_with_external_breakdown(
            external_used_bytes,
            &[],
            max_bytes,
            explicit_target_bytes,
            keep_keys,
        )
    }

    pub fn pop_out_with_external_breakdown(
        &self,
        external_used_bytes: u64,
        external_by_type: &[(&str, u64)],
        max_bytes: u64,
        explicit_target_bytes: Option<u64>,
        keep_keys: &[&str],
    ) -> Vec<EvictedObject> {
        let mut st = self.inner.lock().unwrap();
        let ts = now();

        if max_bytes == 0 {
            let keys: Vec<String> = st
                .entries
                .keys()
                .filter(|k| !st.pins.contains_key(*k) && !keep_keys.iter().any(|kk| kk == k))
                .cloned()
                .collect();
            let mut evicted = Vec::new();
            for k in keys {
                if let Some(e) = st.entries.remove(&k) {
                    if let Some(q) = st.queues.get_mut(&e.cache_type) {
                        q.remove_key(&k);
                        q.evictions += 1;
                        q.evicted_bytes = q.evicted_bytes.saturating_add(e.bytes);
                    }
                    evicted.push(EvictedObject {
                        key: e.key,
                        cache_type: e.cache_type,
                        bytes: e.bytes,
                        rel_path: e.rel_path,
                        is_dir: e.is_dir,
                        reason: "cap_zero".into(),
                    });
                }
            }
            if !evicted.is_empty() {
                st.total_evictions += evicted.len() as u64;
                st.total_evicted_bytes += evicted.iter().map(|e| e.bytes).sum::<u64>();
                st.last_sweep_at = Some(ts);
                Self::persist_locked(&mut st);
            }
            return evicted;
        }

        let high_bytes = ((max_bytes as f64) * HIGH_WATERMARK_RATIO) as u64;
        let low_bytes = ((max_bytes as f64) * LOW_WATERMARK_RATIO) as u64;
        let target_bytes = explicit_target_bytes.unwrap_or(low_bytes).min(max_bytes);

        let mut slru_used: u64 = st.entries.values().map(|e| e.bytes).sum();
        let mut total_used = slru_used
            .saturating_add(external_used_bytes)
            .saturating_add(st.reserved_bytes);

        let has_expired = st.entries.values().any(|e| {
            e.ttl_ms
                .is_some_and(|ttl| ts.saturating_sub(e.created_at) >= ttl)
        });
        if explicit_target_bytes.is_none() && total_used < high_bytes && !has_expired {
            return Vec::new();
        }

        // Demote oldest tail Protected items per category when Protected exceeds its soft share
        let protected_cap = ((max_bytes as f64) * PROTECTED_SOFT_RATIO) as u64;
        let mut protected_bytes: u64 = st
            .entries
            .values()
            .filter(|e| e.tier == QueueTier::Protected)
            .map(|e| e.bytes)
            .sum();
        if protected_bytes > protected_cap {
            let mut prot_keys: Vec<(String, String, u64)> = st
                .entries
                .values()
                .filter(|e| e.tier == QueueTier::Protected)
                .map(|e| (e.key.clone(), e.cache_type.clone(), e.last_accessed_at))
                .collect();
            prot_keys.sort_by_key(|(_, _, last)| *last);
            for (k, ctype, _) in prot_keys {
                if protected_bytes <= protected_cap {
                    break;
                }
                if let Some(e) = st.entries.get_mut(&k) {
                    e.tier = QueueTier::Probation;
                    e.decayed_freq = (e.decayed_freq * 0.5).min(1.5);
                    protected_bytes = protected_bytes.saturating_sub(e.bytes);
                }
                if let Some(q) = st.queues.get_mut(&ctype) {
                    q.remove_key(&k);
                    q.probation.push_back(k);
                }
            }
        }

        let mut evicted = Vec::new();

        // Step 1: Purge all expired TTL entries across all categories first!
        let expired_keys: Vec<String> = st
            .entries
            .values()
            .filter(|e| {
                !st.pins.contains_key(&e.key)
                    && !keep_keys.iter().any(|kk| *kk == e.key.as_str())
                    && e.ttl_ms
                        .is_some_and(|ttl| ts.saturating_sub(e.created_at) >= ttl)
            })
            .map(|e| e.key.clone())
            .collect();
        for k in expired_keys {
            if let Some(e) = st.entries.remove(&k) {
                slru_used = slru_used.saturating_sub(e.bytes);
                total_used = slru_used
                    .saturating_add(external_used_bytes)
                    .saturating_add(st.reserved_bytes);
                if let Some(q) = st.queues.get_mut(&e.cache_type) {
                    q.remove_key(&k);
                    q.evictions += 1;
                    q.evicted_bytes = q.evicted_bytes.saturating_add(e.bytes);
                }
                evicted.push(EvictedObject {
                    key: e.key,
                    cache_type: e.cache_type,
                    bytes: e.bytes,
                    rel_path: e.rel_path,
                    is_dir: e.is_dir,
                    reason: "ttl_expired".into(),
                });
            }
        }

        // Track current per-category byte totals (SLRU + external breakdown)
        let mut cat_bytes: HashMap<String, u64> = HashMap::new();
        for e in st.entries.values() {
            *cat_bytes.entry(e.cache_type.clone()).or_insert(0) += e.bytes;
        }
        for &(tid, b) in external_by_type {
            *cat_bytes.entry(canonical_cache_type(tid)).or_insert(0) += b;
        }

        // Step 2–6: Iteratively pick the most over-quota category and pop its lowest-value item
        while total_used > target_bytes {
            // Find all categories that still have at least one unpinned, non-kept evictable object
            let mut best_over_quota: Option<(String, f64)> = None;
            let mut evictable_cats: Vec<String> = Vec::new();

            for (cid, q) in &st.queues {
                let has_evictable = q.probation.iter().chain(q.protected.iter()).any(|k| {
                    st.entries.contains_key(k)
                        && !st.pins.contains_key(k)
                        && !keep_keys.iter().any(|kk| *kk == k.as_str())
                });
                if !has_evictable {
                    continue;
                }
                evictable_cats.push(cid.clone());
                let target_ratio = st
                    .types
                    .get(cid)
                    .map(|m| m.target_ratio)
                    .unwrap_or(0.05)
                    .max(0.01);
                let target_quota = (max_bytes as f64) * target_ratio;
                let actual = *cat_bytes.get(cid).unwrap_or(&0) as f64;
                let ratio = actual / target_quota.max(1.0);
                if ratio > 1.0
                    && best_over_quota
                        .as_ref()
                        .is_none_or(|(prev_id, prev_r)| ratio > *prev_r || ((ratio - *prev_r).abs() < 1e-9 && cid < prev_id))
                {
                    best_over_quota = Some((cid.clone(), ratio));
                }
            }

            if evictable_cats.is_empty() {
                break;
            }

            // Pick victim key: from the most over-quota category first, otherwise lowest-value globally
            let victim_key: Option<(String, &'static str)> = if let Some((over_cat, _)) = best_over_quota {
                Self::pick_victim_in_category(&st, &over_cat, keep_keys, ts)
                    .map(|k| (k, "over_quota_pop_out"))
            } else {
                let mut best_global: Option<(String, f64)> = None;
                for cid in &evictable_cats {
                    if let Some((k, score)) =
                        Self::pick_victim_with_score_in_category(&st, cid, keep_keys, ts)
                        && best_global
                            .as_ref()
                            .is_none_or(|(pk, ps)| score < *ps || ((score - *ps).abs() < 1e-12 && k < *pk))
                    {
                        best_global = Some((k, score));
                    }
                }
                best_global.map(|(k, _)| (k, "weighted_slru_pop_out"))
            };

            let Some((key, reason)) = victim_key else {
                break;
            };

            if let Some(e) = st.entries.remove(&key) {
                slru_used = slru_used.saturating_sub(e.bytes);
                total_used = slru_used
                    .saturating_add(external_used_bytes)
                    .saturating_add(st.reserved_bytes);
                if let Some(cb) = cat_bytes.get_mut(&e.cache_type) {
                    *cb = cb.saturating_sub(e.bytes);
                }
                if let Some(q) = st.queues.get_mut(&e.cache_type) {
                    q.remove_key(&key);
                    q.evictions += 1;
                    q.evicted_bytes = q.evicted_bytes.saturating_add(e.bytes);
                }
                evicted.push(EvictedObject {
                    key: e.key,
                    cache_type: e.cache_type,
                    bytes: e.bytes,
                    rel_path: e.rel_path,
                    is_dir: e.is_dir,
                    reason: reason.into(),
                });
            } else {
                break;
            }
        }

        if !evicted.is_empty() {
            st.total_evictions += evicted.len() as u64;
            st.total_evicted_bytes += evicted.iter().map(|e| e.bytes).sum::<u64>();
            st.last_sweep_at = Some(ts);
            Self::persist_locked(&mut st);
        }

        evicted
    }

    fn pick_victim_in_category(
        st: &ManagerInner,
        cat_id: &str,
        keep_keys: &[&str],
        ts: u64,
    ) -> Option<String> {
        Self::pick_victim_with_score_in_category(st, cat_id, keep_keys, ts).map(|(k, _)| k)
    }

    fn pick_victim_with_score_in_category(
        st: &ManagerInner,
        cat_id: &str,
        keep_keys: &[&str],
        ts: u64,
    ) -> Option<(String, f64)> {
        let q = st.queues.get(cat_id)?;
        let meta = st.types.get(cat_id);

        // Prefer popping from Probation queue first; fall back to Protected only if Probation has no evictable entry
        for queue in [&q.probation, &q.protected] {
            let len = queue.len();
            let mut best: Option<(String, f64)> = None;
            // Iterate from tail (LRU) toward head (MRU)
            for (rev_idx, k) in queue.iter().rev().enumerate() {
                if st.pins.contains_key(k) || keep_keys.iter().any(|kk| *kk == k.as_str()) {
                    continue;
                }
                let Some(entry) = st.entries.get(k) else {
                    continue;
                };
                // 0.0 at tail (oldest/first to evict), 1.0 at head (MRU)
                let tail_rank = if len <= 1 {
                    0.0
                } else {
                    (rev_idx as f64) / ((len - 1) as f64)
                };
                let score = Self::retention_score(entry, meta, tail_rank, ts);
                if best
                    .as_ref()
                    .is_none_or(|(_, ps)| score < *ps)
                {
                    best = Some((k.clone(), score));
                }
            }
            if best.is_some() {
                return best;
            }
        }
        None
    }

    /// Fast check whether a valid FP16/JSON visual embedding exists on disk without decoding.
    pub fn has_visual_embedding(
        &self,
        content_id: &str,
        model_version: &str,
        preprocess_version: &str,
    ) -> bool {
        let key = visual_embedding_cache_key(content_id, model_version, preprocess_version);
        let stem = key.strip_prefix("vemb:").unwrap_or(&key);
        let dir = {
            let st = self.inner.lock().unwrap();
            st.cache_dir.join(VISUAL_EMB_DIR)
        };
        dir.join(format!("{stem}.f16")).is_file() || dir.join(format!("{stem}.json")).is_file()
    }

    /// Reads a cached recomputable Visual Embedding vector (stored as compact FP16 `768 B`
    /// binary and converted to FP32 for cosine similarity; also reads legacy `.json`).
    pub fn get_visual_embedding(
        &self,
        content_id: &str,
        model_version: &str,
        preprocess_version: &str,
        is_background: bool,
    ) -> Option<VisualEmbeddingEntry> {
        let key = visual_embedding_cache_key(content_id, model_version, preprocess_version);
        let stem = key.strip_prefix("vemb:").unwrap_or(&key);
        let dir = {
            let st = self.inner.lock().unwrap();
            st.cache_dir.join(VISUAL_EMB_DIR)
        };
        let f16_path = dir.join(format!("{stem}.f16"));
        if let Ok(bytes) = fs::read(&f16_path)
            && let Some((mv, pv, vector)) = decode_fp16_cache_file(&bytes)
            && mv == model_version
            && pv == preprocess_version
        {
            self.record_access(&key, is_background);
            return Some(VisualEmbeddingEntry {
                content_id: content_id.to_owned(),
                model_version: mv,
                preprocess_version: pv,
                vector,
                created_at: 0,
            });
        }
        let json_path = dir.join(format!("{stem}.json"));
        let bytes = fs::read(&json_path).ok()?;
        let entry: VisualEmbeddingEntry = serde_json::from_slice(&bytes).ok()?;
        if entry.model_version != model_version || entry.preprocess_version != preprocess_version {
            return None;
        }
        self.record_access(&key, is_background);
        Some(entry)
    }

    /// Writes a recomputable Visual Embedding vector into the unified global cache using
    /// compact IEEE-754 FP16 encoding (~768 B raw vector for 384-d) with atomic reservation
    /// & Weighted SLRU tracking (dynamic 8% soft quota, borrows freely!).
    pub fn put_visual_embedding(
        self: &Arc<Self>,
        content_id: &str,
        model_version: &str,
        preprocess_version: &str,
        vector: Vec<f32>,
        external_used_bytes: u64,
        max_bytes: u64,
    ) -> bool {
        if vector.is_empty() || max_bytes == 0 {
            return false;
        }
        let key = visual_embedding_cache_key(content_id, model_version, preprocess_version);
        let stem = key.strip_prefix("vemb:").unwrap_or(&key);
        let encoded = encode_fp16_cache_file(model_version, preprocess_version, &vector);
        let size = encoded.len() as u64;
        let reservation = match self.try_reserve(size, external_used_bytes, max_bytes) {
            Some(r) => r,
            None => {
                let target = max_bytes.saturating_sub(size);
                let evicted =
                    self.pop_out_to_target(external_used_bytes, max_bytes, Some(target), &[&key]);
                self.delete_evicted_disk_files(&evicted);
                match self.try_reserve(size, external_used_bytes, max_bytes) {
                    Some(r) => r,
                    None => return false,
                }
            }
        };

        let dir = {
            let st = self.inner.lock().unwrap();
            st.cache_dir.join(VISUAL_EMB_DIR)
        };
        if fs::create_dir_all(&dir).is_err() {
            return false;
        }
        let dest = dir.join(format!("{stem}.f16"));
        let Ok(mut tmp) = tempfile::Builder::new()
            .prefix(".vemb-")
            .suffix(".tmp")
            .tempfile_in(&dir)
        else {
            return false;
        };
        if std::io::Write::write_all(tmp.as_file_mut(), &encoded).is_err() {
            return false;
        }
        if tmp.persist(&dest).is_err() {
            return false;
        }
        self.register_write(
            &key,
            "visual_embedding",
            size,
            Some(format!("{VISUAL_EMB_DIR}/{stem}.f16")),
            false,
            None,
        );
        reservation.commit();
        true
    }

    pub fn invalidate_visual_embeddings(&self, keep_model: Option<&str>) -> usize {
        let dir = {
            let st = self.inner.lock().unwrap();
            st.cache_dir.join(VISUAL_EMB_DIR)
        };
        let mut removed = 0usize;
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.flatten() {
                let path = e.path();
                let ext = path.extension().and_then(|s| s.to_str());
                if !matches!(ext, Some("f16" | "json")) {
                    continue;
                }
                let should_drop = match keep_model {
                    None => true,
                    Some(mv) => {
                        if ext == Some("f16") {
                            fs::read(&path)
                                .ok()
                                .and_then(|b| decode_fp16_cache_file(&b))
                                .is_none_or(|(m, _, _)| m != mv)
                        } else {
                            fs::read(&path)
                                .ok()
                                .and_then(|b| serde_json::from_slice::<VisualEmbeddingEntry>(&b).ok())
                                .is_none_or(|v| v.model_version != mv)
                        }
                    }
                };
                if should_drop {
                    let _ = fs::remove_file(&path);
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        self.remove_entry(&format!("vemb:{stem}"));
                    }
                    removed += 1;
                }
            }
        }
        removed
    }

    pub fn visual_embedding_stats(&self) -> (u64, usize) {
        let st = self.inner.lock().unwrap();
        let mut bytes = 0u64;
        let mut count = 0usize;
        for e in st.entries.values() {
            if e.cache_type == "visual_embedding" {
                bytes = bytes.saturating_add(e.bytes);
                count += 1;
            }
        }
        (bytes, count)
    }

    pub fn delete_evicted_disk_files(&self, evicted: &[EvictedObject]) {
        let root = self.inner.lock().unwrap().cache_dir.clone();
        for item in evicted {
            if let Some(ref rel) = item.rel_path {
                let full = root.join(rel);
                if item.is_dir {
                    let _ = fs::remove_dir_all(&full);
                } else {
                    let _ = fs::remove_file(&full);
                }
            }
        }
    }

    pub fn clear_all(&self) {
        let mut st = self.inner.lock().unwrap();
        let dir = st.cache_dir.join(VISUAL_EMB_DIR);
        let _ = fs::remove_dir_all(&dir);
        let pinned: std::collections::HashSet<String> = st.pins.keys().cloned().collect();
        st.entries.retain(|k, _| pinned.contains(k));
        st.rebuild_queues_from_entries();
        Self::persist_locked(&mut st);
    }

    pub fn flush(&self) {
        let mut st = self.inner.lock().unwrap();
        Self::persist_locked(&mut st);
    }

    fn persist_locked(st: &mut ManagerInner) {
        let snapshot = PersistedSlruIndex {
            version: 2,
            entries: st.entries.values().cloned().collect(),
        };
        let path = st.cache_dir.join(SLRU_INDEX_FILE);
        let _ = fs::create_dir_all(&st.cache_dir);
        if crate::save(&path, &snapshot).is_ok() {
            st.dirty_since_save = 0;
        }
    }

    /// Returns complete scheduler diagnostics including per-category actual/target ratios,
    /// reclaimable/protected bytes, Probation/Protected queue counts, and cumulative evictions.
    ///
    /// `category_overrides`: `(id, actual_bytes, count, reclaimable_bytes, protected_bytes)`
    /// for externally accounted categories (`path`, `ugi`, `search`) or authoritative disk sizes.
    pub fn diagnostics(
        &self,
        total_used_bytes: u64,
        protected_bytes: u64,
        max_bytes: u64,
        category_overrides: &[(&str, u64, usize, u64, u64)],
    ) -> SchedulerDiagnostics {
        let st = self.inner.lock().unwrap();
        let high_bytes = ((max_bytes as f64) * HIGH_WATERMARK_RATIO) as u64;
        let low_bytes = ((max_bytes as f64) * LOW_WATERMARK_RATIO) as u64;

        let mut probation_count = 0usize;
        let mut protected_count = 0usize;
        let mut pinned_bytes = 0u64;
        let mut pinned_count = 0usize;
        let mut by_type: HashMap<String, TypeUsageSummary> = st
            .types
            .values()
            .map(|t| {
                let q = st.queues.get(&t.id);
                (
                    t.id.clone(),
                    TypeUsageSummary {
                        id: t.id.clone(),
                        label: t.label.clone(),
                        bytes: 0,
                        actual_ratio: 0.0,
                        target_ratio: t.target_ratio,
                        target_bytes: ((max_bytes as f64) * t.target_ratio) as u64,
                        reclaimable_bytes: 0,
                        protected_bytes: 0,
                        count: 0,
                        probation_count: 0,
                        protected_count: 0,
                        pinned_bytes: 0,
                        evictions: q.map(|x| x.evictions).unwrap_or(0),
                        evicted_bytes: q.map(|x| x.evicted_bytes).unwrap_or(0),
                    },
                )
            })
            .collect();

        for e in st.entries.values() {
            match e.tier {
                QueueTier::Probation => probation_count += 1,
                QueueTier::Protected => protected_count += 1,
            }
            let is_pin = st.pins.contains_key(&e.key);
            if is_pin {
                pinned_bytes = pinned_bytes.saturating_add(e.bytes);
                pinned_count += 1;
            }
            let q = st.queues.get(&e.cache_type);
            let row = by_type
                .entry(e.cache_type.clone())
                .or_insert_with(|| TypeUsageSummary {
                    id: e.cache_type.clone(),
                    label: e.cache_type.clone(),
                    bytes: 0,
                    actual_ratio: 0.0,
                    target_ratio: 0.05,
                    target_bytes: ((max_bytes as f64) * 0.05) as u64,
                    reclaimable_bytes: 0,
                    protected_bytes: 0,
                    count: 0,
                    probation_count: 0,
                    protected_count: 0,
                    pinned_bytes: 0,
                    evictions: q.map(|x| x.evictions).unwrap_or(0),
                    evicted_bytes: q.map(|x| x.evicted_bytes).unwrap_or(0),
                });
            row.bytes = row.bytes.saturating_add(e.bytes);
            row.count += 1;
            if e.tier == QueueTier::Probation {
                row.probation_count += 1;
            } else {
                row.protected_count += 1;
            }
            if is_pin {
                row.pinned_bytes = row.pinned_bytes.saturating_add(e.bytes);
                row.protected_bytes = row.protected_bytes.saturating_add(e.bytes);
            } else {
                row.reclaimable_bytes = row.reclaimable_bytes.saturating_add(e.bytes);
            }
        }

        // Apply authoritative disk/external statistics for categories like `path`, `ugi`, `search`
        for &(tid, bytes, count, reclaimable, prot) in category_overrides {
            let cid = canonical_cache_type(tid);
            if let Some(row) = by_type.get_mut(&cid) {
                row.bytes = bytes;
                row.count = count.max(row.count);
                row.reclaimable_bytes = reclaimable;
                row.protected_bytes = prot.saturating_add(row.pinned_bytes).min(bytes);
            }
        }

        for row in by_type.values_mut() {
            row.actual_ratio = if max_bytes > 0 {
                (row.bytes as f64) / (max_bytes as f64)
            } else {
                0.0
            };
        }

        const CANON_ORDER: [&str; 6] = [
            "image",
            "cover",
            "path",
            "ugi",
            "visual_embedding",
            "search",
        ];
        let mut per_type: Vec<TypeUsageSummary> = by_type.into_values().collect();
        per_type.sort_by(|a, b| {
            let ia = CANON_ORDER
                .iter()
                .position(|&x| x == a.id)
                .unwrap_or(CANON_ORDER.len());
            let ib = CANON_ORDER
                .iter()
                .position(|&x| x == b.id)
                .unwrap_or(CANON_ORDER.len());
            ia.cmp(&ib).then_with(|| a.id.cmp(&b.id))
        });

        let mut registered_types: Vec<CacheTypeMeta> = st.types.values().cloned().collect();
        registered_types.sort_by(|a, b| a.id.cmp(&b.id));

        let state = if max_bytes == 0 {
            "disabled"
        } else if protected_bytes > max_bytes {
            "protected_over_cap"
        } else if total_used_bytes.saturating_add(st.reserved_bytes) >= high_bytes {
            "above_high"
        } else {
            "normal"
        };

        SchedulerDiagnostics {
            high_watermark_ratio: HIGH_WATERMARK_RATIO,
            low_watermark_ratio: LOW_WATERMARK_RATIO,
            high_watermark_bytes: high_bytes,
            low_watermark_bytes: low_bytes,
            reserved_bytes: st.reserved_bytes,
            pinned_bytes,
            pinned_count,
            probation_count,
            protected_count,
            total_evictions: st.total_evictions,
            total_evicted_bytes: st.total_evicted_bytes,
            last_sweep_at: st.last_sweep_at,
            state: state.into(),
            registered_types,
            per_type,
        }
    }

    pub fn entry_tier(&self, key: &str) -> Option<QueueTier> {
        self.inner.lock().unwrap().entries.get(key).map(|e| e.tier)
    }

    pub fn has_entry(&self, key: &str) -> bool {
        self.inner.lock().unwrap().entries.contains_key(key)
    }
}
