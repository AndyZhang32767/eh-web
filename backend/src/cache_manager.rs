//! Global Dynamic Cache Manager (Weighted SLRU + High/Low Watermarks + Atomic Reservation + Pinning).
//!
//! Incrementally upgrades EH Web's existing Queue Pop Out cache mechanism into a unified
//! dynamic cache scheduler:
//! - Single shared global budget (default 768 MB, no fixed per-category quotas).
//! - Weighted SLRU with two logical queues: `Probation` (new entries) and `Protected`
//!   (repeated genuine accesses). Background prefetches / bulk scans NEVER inflate access
//!   frequency or promote entries to `Protected`.
//! - Composite eviction priority scoring across all 8 dimensions: recency, time-decayed
//!   effective frequency, byte size, network fetch cost, local compute cost, type base weight,
//!   TTL expiration, and active task pin/reference count.
//! - High Watermark (95%) / Low Watermark (85%) / Hard Limit (100%) with atomic pre-write
//!   space reservation (`SpaceReservation` RAII guard) and graceful streaming degradation.
//! - Reference-counted `PinGuard` protection for active tasks; permanent business data
//!   (history, favorites, downloads, preferences, protected UGI links, model weights) is
//!   strictly off-limits to cache eviction.
//! - Extensible plugin cache type registration & recomputable Visual Embedding cache keyed
//!   by `(content_id, model_version, preprocess_version)`.

use crate::now;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const HIGH_WATERMARK_RATIO: f64 = 0.95;
pub const LOW_WATERMARK_RATIO: f64 = 0.85;
pub const PROTECTED_SOFT_RATIO: f64 = 0.60;
const SLRU_INDEX_FILE: &str = "_slru_index.json";
const VISUAL_EMB_DIR: &str = "_visual_embeddings";
const PROMOTE_HIT_THRESHOLD: f64 = 2.0;
const FREQ_DECAY_HALF_LIFE_MS: f64 = 6.0 * 3600.0 * 1000.0; // 6 hours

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
    /// Optional relative path inside cache directory for automatic disk cleanup on Pop Out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_path: Option<String>,
    /// True if `rel_path` is a directory (e.g., an album folder).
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
    pub count: usize,
    pub probation_count: usize,
    pub protected_count: usize,
    pub pinned_bytes: u64,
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

struct ManagerInner {
    cache_dir: PathBuf,
    types: HashMap<String, CacheTypeMeta>,
    entries: HashMap<String, CacheObjectMeta>,
    pins: HashMap<String, usize>,
    reserved_bytes: u64,
    total_evictions: u64,
    total_evicted_bytes: u64,
    last_sweep_at: Option<u64>,
    dirty_since_save: usize,
}

/// Unified dynamic cache scheduler shared across image pages, covers, routes, UGI temporary
/// entries, search/recommendation sessions, visual embeddings, and plugin caches.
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

    /// Consumes the reservation after the cache write has been registered into `GlobalCacheManager`.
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
            base_weight: 1.0,
            network_cost: 0.70,
            compute_cost: 0.25,
            default_ttl_ms: None,
            builtin: true,
        },
        CacheTypeMeta {
            id: "cover".into(),
            label: "封面缓存".into(),
            base_weight: 1.35,
            network_cost: 0.55,
            compute_cost: 0.15,
            default_ttl_ms: None,
            builtin: true,
        },
        CacheTypeMeta {
            id: "path".into(),
            label: "路径缓存".into(),
            base_weight: 1.15,
            network_cost: 0.10,
            compute_cost: 0.10,
            default_ttl_ms: None,
            builtin: true,
        },
        CacheTypeMeta {
            id: "ugi_temp".into(),
            label: "UGI 临时索引".into(),
            base_weight: 1.10,
            network_cost: 0.20,
            compute_cost: 0.45,
            default_ttl_ms: Some(7 * 24 * 3600 * 1000),
            builtin: true,
        },
        CacheTypeMeta {
            id: "search_session".into(),
            label: "搜索会话缓存".into(),
            base_weight: 0.90,
            network_cost: 0.45,
            compute_cost: 0.25,
            default_ttl_ms: Some(30 * 60 * 1000),
            builtin: true,
        },
        CacheTypeMeta {
            id: "rec_snapshot".into(),
            label: "推荐快照缓存".into(),
            base_weight: 1.25,
            network_cost: 0.65,
            compute_cost: 0.35,
            default_ttl_ms: Some(24 * 3600 * 1000),
            builtin: true,
        },
        CacheTypeMeta {
            id: "visual_embedding".into(),
            label: "视觉 Embedding 缓存".into(),
            base_weight: 1.85,
            network_cost: 0.10,
            compute_cost: 0.92,
            default_ttl_ms: Some(30 * 24 * 3600 * 1000),
            builtin: true,
        },
    ];
    list.into_iter().map(|t| (t.id.clone(), t)).collect()
}

/// Computes the deterministic visual embedding cache key from content ID, model version,
/// and preprocessing pipeline version (Section 5).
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

impl GlobalCacheManager {
    pub fn open(cache_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&cache_dir);
        let mut entries = HashMap::new();
        let index_path = cache_dir.join(SLRU_INDEX_FILE);
        if let Ok(bytes) = fs::read(&index_path)
            && let Ok(persisted) = serde_json::from_slice::<PersistedSlruIndex>(&bytes)
        {
            for e in persisted.entries {
                entries.insert(e.key.clone(), e);
            }
        }
        let mgr = Self {
            inner: Mutex::new(ManagerInner {
                cache_dir,
                types: default_cache_types(),
                entries,
                pins: HashMap::new(),
                reserved_bytes: 0,
                total_evictions: 0,
                total_evicted_bytes: 0,
                last_sweep_at: None,
                dirty_since_save: 0,
            }),
        };
        mgr.reconcile_visual_embeddings_on_disk();
        mgr
    }

    /// Registers a custom plugin cache type dynamically (Section 1).
    pub fn register_plugin_type(
        &self,
        id: &str,
        label: &str,
        base_weight: f64,
        network_cost: f64,
        compute_cost: f64,
        default_ttl_ms: Option<u64>,
    ) {
        let clean_id = id.trim().to_ascii_lowercase();
        if clean_id.is_empty() {
            return;
        }
        let mut st = self.inner.lock().unwrap();
        st.types.insert(
            clean_id.clone(),
            CacheTypeMeta {
                id: clean_id,
                label: label.trim().to_owned(),
                base_weight: base_weight.clamp(0.2, 5.0),
                network_cost: network_cost.clamp(0.0, 1.0),
                compute_cost: compute_cost.clamp(0.0, 1.0),
                default_ttl_ms,
                builtin: false,
            },
        );
    }

    /// Reconciles visual embedding files on disk after startup or crash recovery (Section 8).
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
                    && let Some(stem) = fname.strip_suffix(".json")
                {
                    let key = format!("vemb:{stem}");
                    disk_files.insert(key, (format!("{VISUAL_EMB_DIR}/{fname}"), meta.len()));
                }
            }
        }
        // Drop stale visual_embedding entries no longer on disk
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
    }

    /// Synchronizes an existing on-disk cache object (image album folder, cover file, or plugin
    /// file) into the Weighted SLRU index during startup migration or crash recovery.
    pub fn sync_existing_object(
        &self,
        key: &str,
        cache_type: &str,
        bytes: u64,
        rel_path: Option<String>,
        is_dir: bool,
    ) {
        let mut st = self.inner.lock().unwrap();
        let ts = now();
        let default_ttl = st.types.get(cache_type).and_then(|t| t.default_ttl_ms);
        st.entries
            .entry(key.to_owned())
            .and_modify(|e| {
                e.bytes = bytes;
                e.rel_path = rel_path.clone();
                e.is_dir = is_dir;
            })
            .or_insert(CacheObjectMeta {
                key: key.to_owned(),
                cache_type: cache_type.to_owned(),
                bytes,
                tier: QueueTier::Probation,
                created_at: ts,
                last_accessed_at: ts,
                decayed_freq: 1.0,
                ttl_ms: default_ttl,
                rel_path,
                is_dir,
            });
    }

    /// Removes stale SLRU entries of a specific `cache_type` whose keys are no longer on disk.
    pub fn retain_keys_for_type(&self, cache_type: &str, live_keys: &std::collections::HashSet<String>) {
        let mut st = self.inner.lock().unwrap();
        st.entries
            .retain(|k, v| v.cache_type != cache_type || live_keys.contains(k));
    }

    /// Registers or updates an object in the Weighted SLRU scheduler.
    /// Brand-new objects ALWAYS enter `QueueTier::Probation` so bulk writes never flush
    /// already-promoted `Protected` objects!
    pub fn register_write(
        &self,
        key: &str,
        cache_type: &str,
        bytes: u64,
        rel_path: Option<String>,
        is_dir: bool,
        ttl_override_ms: Option<u64>,
    ) {
        let mut st = self.inner.lock().unwrap();
        let ts = now();
        let ttl = ttl_override_ms.or_else(|| st.types.get(cache_type).and_then(|t| t.default_ttl_ms));
        st.entries
            .entry(key.to_owned())
            .and_modify(|e| {
                e.bytes = bytes;
                e.last_accessed_at = ts;
                if rel_path.is_some() {
                    e.rel_path = rel_path.clone();
                }
                e.is_dir = is_dir;
                if ttl_override_ms.is_some() {
                    e.ttl_ms = ttl;
                }
            })
            .or_insert(CacheObjectMeta {
                key: key.to_owned(),
                cache_type: cache_type.to_owned(),
                bytes,
                tier: QueueTier::Probation,
                created_at: ts,
                last_accessed_at: ts,
                decayed_freq: 1.0,
                ttl_ms: ttl,
                rel_path,
                is_dir,
            });
        st.dirty_since_save += 1;
        if st.dirty_since_save >= 8 {
            Self::persist_locked(&mut st);
        }
    }

    /// Records an access to an existing cache object.
    ///
    /// - When `is_background == true` (prefetch / bulk scan): does NOT increment frequency and
    ///   does NOT promote from `Probation` to `Protected` (Section 2)!
    /// - When `is_background == false` (genuine user access): applies exponential time decay
    ///   to `decayed_freq`, adds `1.0`, and promotes to `Protected` once `decayed_freq >= 2.0`.
    pub fn record_access(&self, key: &str, is_background: bool) {
        let mut st = self.inner.lock().unwrap();
        let Some(entry) = st.entries.get_mut(key) else {
            return;
        };
        if is_background {
            return;
        }
        let ts = now();
        let dt = ts.saturating_sub(entry.last_accessed_at) as f64;
        let decay = (-dt * std::f64::consts::LN_2 / FREQ_DECAY_HALF_LIFE_MS).exp();
        entry.decayed_freq = (entry.decayed_freq * decay + 1.0).min(100.0);
        entry.last_accessed_at = ts;
        if entry.tier == QueueTier::Probation && entry.decayed_freq >= PROMOTE_HIT_THRESHOLD {
            entry.tier = QueueTier::Protected;
        }
        st.dirty_since_save += 1;
        if st.dirty_since_save >= 12 {
            Self::persist_locked(&mut st);
        }
    }

    pub fn remove_entry(&self, key: &str) -> Option<CacheObjectMeta> {
        let mut st = self.inner.lock().unwrap();
        let removed = st.entries.remove(key);
        if removed.is_some() {
            st.dirty_since_save += 1;
        }
        removed
    }

    /// Pins a cache object while an active task (reading, search, refresh) is using it (Section 4).
    /// Returns an RAII `PinGuard` that automatically unpins on drop.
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

    /// Atomically reserves `requested_bytes` prior to writing a cache object (Section 3).
    ///
    /// - `external_used_bytes`: non-SLRU-tracked bytes counted in the global cap (e.g. protected UGI
    ///   disk bytes + path metadata + search sessions).
    /// - If `total_used + reserved + requested_bytes <= max_bytes`, succeeds immediately.
    /// - Returns `None` if `max_bytes == 0` or `requested_bytes > max_bytes` or headroom is
    ///   insufficient even after accounting for evictable items (caller gracefully skips caching!).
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

    /// Computes retention score for an object (LOWER score => popped out FIRST).
    /// Combines all 8 dimensions: recency, decayed frequency, size, network cost, compute cost,
    /// type base weight, TTL expiration, and tier (Probation vs Protected).
    fn retention_score(entry: &CacheObjectMeta, meta: Option<&CacheTypeMeta>, now_ms: u64) -> f64 {
        // Expired TTL objects get -inf so they are always evicted first!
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

        // Larger objects yield more freed space per eviction (inverse log-KB weighting)
        let size_kb = (entry.bytes as f64 / 1024.0).max(1.0);
        let size_penalty = 1.0 / (std::f64::consts::E + size_kb).ln();

        // Protected tier enjoys a significant retention multiplier over Probation
        let tier_mult = match entry.tier {
            QueueTier::Protected => 2.5,
            QueueTier::Probation => 1.0,
        };

        type_weight * rebuild_factor * tier_mult * (0.45 * recency + 0.55 * (1.0 + eff_freq).ln()) * size_penalty
    }

    /// Checks whether total usage has crossed the High Watermark (95%) and executes batched
    /// Weighted SLRU Pop Out down to the Low Watermark (85%) or an explicit `target_bytes`.
    ///
    /// Also demotes stale `Protected` entries back to `Probation` when `Protected` exceeds its
    /// soft share (`PROTECTED_SOFT_RATIO`) so old high-value entries gracefully age out.
    pub fn pop_out_to_target(
        &self,
        external_used_bytes: u64,
        max_bytes: u64,
        explicit_target_bytes: Option<u64>,
        keep_keys: &[&str],
    ) -> Vec<EvictedObject> {
        let mut st = self.inner.lock().unwrap();
        let ts = now();

        if max_bytes == 0 {
            // Respect 0 MB semantics: pop all non-pinned image/cover/visual objects
            let keys: Vec<String> = st
                .entries
                .keys()
                .filter(|k| !st.pins.contains_key(*k) && !keep_keys.iter().any(|kk| kk == k))
                .cloned()
                .collect();
            let mut evicted = Vec::new();
            for k in keys {
                if let Some(e) = st.entries.remove(&k) {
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

        // If no explicit target was provided, only trigger batch Pop Out when >= High Watermark (95%)
        // OR when expired TTL items exist.
        let has_expired = st.entries.values().any(|e| {
            e.ttl_ms
                .is_some_and(|ttl| ts.saturating_sub(e.created_at) >= ttl)
        });
        if explicit_target_bytes.is_none() && total_used < high_bytes && !has_expired {
            return Vec::new();
        }

        // Demote oldest unused Protected items back to Probation if Protected > 60% of budget
        let protected_cap = ((max_bytes as f64) * PROTECTED_SOFT_RATIO) as u64;
        let mut protected_bytes: u64 = st
            .entries
            .values()
            .filter(|e| e.tier == QueueTier::Protected)
            .map(|e| e.bytes)
            .sum();
        if protected_bytes > protected_cap {
            let mut prot_keys: Vec<(String, u64)> = st
                .entries
                .values()
                .filter(|e| e.tier == QueueTier::Protected)
                .map(|e| (e.key.clone(), e.last_accessed_at))
                .collect();
            prot_keys.sort_by_key(|(_, last)| *last);
            for (k, _) in prot_keys {
                if protected_bytes <= protected_cap {
                    break;
                }
                if let Some(e) = st.entries.get_mut(&k) {
                    e.tier = QueueTier::Probation;
                    e.decayed_freq = (e.decayed_freq * 0.5).min(1.5);
                    protected_bytes = protected_bytes.saturating_sub(e.bytes);
                }
            }
        }

        // Rank all non-pinned, non-kept candidates by retention score ascending (lowest popped first)
        let mut candidates: Vec<(String, f64, bool)> = st
            .entries
            .values()
            .filter(|e| {
                !st.pins.contains_key(&e.key)
                    && !keep_keys.iter().any(|kk| *kk == e.key.as_str())
            })
            .map(|e| {
                let score = Self::retention_score(e, st.types.get(&e.cache_type), ts);
                let expired = score.is_infinite() && score.is_sign_negative();
                (e.key.clone(), score, expired)
            })
            .collect();

        candidates.sort_by(|a, b| {
            a.1.partial_cmp(&b.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });

        let mut evicted = Vec::new();
        for (key, _, is_expired) in candidates {
            if !is_expired && total_used <= target_bytes {
                break;
            }
            if let Some(e) = st.entries.remove(&key) {
                slru_used = slru_used.saturating_sub(e.bytes);
                total_used = slru_used
                    .saturating_add(external_used_bytes)
                    .saturating_add(st.reserved_bytes);
                evicted.push(EvictedObject {
                    key: e.key,
                    cache_type: e.cache_type,
                    bytes: e.bytes,
                    rel_path: e.rel_path,
                    is_dir: e.is_dir,
                    reason: if is_expired {
                        "ttl_expired".into()
                    } else {
                        "weighted_slru_pop_out".into()
                    },
                });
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

    /// Reads a cached recomputable Visual Embedding vector by `(content_id, model_version, preprocess_version)`.
    pub fn get_visual_embedding(
        &self,
        content_id: &str,
        model_version: &str,
        preprocess_version: &str,
        is_background: bool,
    ) -> Option<VisualEmbeddingEntry> {
        let key = visual_embedding_cache_key(content_id, model_version, preprocess_version);
        let stem = key.strip_prefix("vemb:").unwrap_or(&key);
        let path = {
            let st = self.inner.lock().unwrap();
            st.cache_dir.join(VISUAL_EMB_DIR).join(format!("{stem}.json"))
        };
        let bytes = fs::read(&path).ok()?;
        let entry: VisualEmbeddingEntry = serde_json::from_slice(&bytes).ok()?;
        if entry.model_version != model_version || entry.preprocess_version != preprocess_version {
            return None;
        }
        self.record_access(&key, is_background);
        Some(entry)
    }

    /// Writes a recomputable Visual Embedding vector into the unified global cache with
    /// atomic reservation & Weighted SLRU tracking (no fixed quota, high retention weight!).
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
        let entry = VisualEmbeddingEntry {
            content_id: content_id.to_owned(),
            model_version: model_version.to_owned(),
            preprocess_version: preprocess_version.to_owned(),
            vector,
            created_at: now(),
        };
        let Ok(encoded) = serde_json::to_vec(&entry) else {
            return false;
        };
        let size = encoded.len() as u64;
        // Pre-write reservation (evict via Pop Out first if needed)
        let reservation = match self.try_reserve(size, external_used_bytes, max_bytes) {
            Some(r) => r,
            None => {
                let target = max_bytes.saturating_sub(size);
                let evicted = self.pop_out_to_target(external_used_bytes, max_bytes, Some(target), &[&key]);
                self.delete_evicted_disk_files(&evicted);
                match self.try_reserve(size, external_used_bytes, max_bytes) {
                    Some(r) => r,
                    None => return false, // Graceful degradation: skip persistent cache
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
        let dest = dir.join(format!("{stem}.json"));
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
            Some(format!("{VISUAL_EMB_DIR}/{stem}.json")),
            false,
            None,
        );
        reservation.commit();
        true
    }

    /// Invalidates all visual embeddings that do not match the active model/preprocess version.
    pub fn invalidate_visual_embeddings(&self, keep_model: Option<&str>) -> usize {
        let dir = {
            let st = self.inner.lock().unwrap();
            st.cache_dir.join(VISUAL_EMB_DIR)
        };
        let mut removed = 0usize;
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let should_drop = match keep_model {
                    None => true,
                    Some(mv) => fs::read(&path)
                        .ok()
                        .and_then(|b| serde_json::from_slice::<VisualEmbeddingEntry>(&b).ok())
                        .is_none_or(|v| v.model_version != mv),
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
        Self::persist_locked(&mut st);
    }

    pub fn flush(&self) {
        let mut st = self.inner.lock().unwrap();
        Self::persist_locked(&mut st);
    }

    fn persist_locked(st: &mut ManagerInner) {
        let snapshot = PersistedSlruIndex {
            version: 1,
            entries: st.entries.values().cloned().collect(),
        };
        let path = st.cache_dir.join(SLRU_INDEX_FILE);
        let _ = fs::create_dir_all(&st.cache_dir);
        if crate::save(&path, &snapshot).is_ok() {
            st.dirty_since_save = 0;
        }
    }

    pub fn diagnostics(
        &self,
        total_used_bytes: u64,
        protected_bytes: u64,
        max_bytes: u64,
        extra_type_counts: &[(&str, u64, usize)],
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
                (
                    t.id.clone(),
                    TypeUsageSummary {
                        id: t.id.clone(),
                        label: t.label.clone(),
                        bytes: 0,
                        count: 0,
                        probation_count: 0,
                        protected_count: 0,
                        pinned_bytes: 0,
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
            let row = by_type
                .entry(e.cache_type.clone())
                .or_insert_with(|| TypeUsageSummary {
                    id: e.cache_type.clone(),
                    label: e.cache_type.clone(),
                    bytes: 0,
                    count: 0,
                    probation_count: 0,
                    protected_count: 0,
                    pinned_bytes: 0,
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
            }
        }

        // Merge externally accounted categories (path, ugi_temp, search_session, rec_snapshot)
        for &(tid, bytes, count) in extra_type_counts {
            if let Some(row) = by_type.get_mut(tid) {
                row.bytes = row.bytes.saturating_add(bytes);
                row.count = row.count.saturating_add(count);
            }
        }

        let mut per_type: Vec<TypeUsageSummary> = by_type.into_values().collect();
        per_type.sort_by(|a, b| a.id.cmp(&b.id));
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
