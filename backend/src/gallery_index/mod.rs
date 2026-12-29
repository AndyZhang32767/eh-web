//! Universal Gallery Index (UGI) — lightweight, on-demand SQLite identity index.
//!
//! Strictly separated from UTD (`utd.sqlite`). Maintains the 4-level entity hierarchy:
//!   Series -> Work -> Edition -> Gallery (`(provider_id, native_id)`)
//!
//! Storage budget (Section 26):
//! - Soft disk cap: 64 MB (counted inside global 768 MB cache budget, including WAL/SHM).
//! - In-memory cache cap: 4 MB.
//! - On-demand persistence: ordinary search candidates stay ephemeral in-session;
//!   only confirmed duplicates, protected references (history/favorites/downloads),
//!   and manual overrides are persisted.
//! - Protected identity records are NEVER evicted during cache cleanup.

pub mod identity;
pub mod title_parser;

use crate::gallery_index::identity::{MatchCandidateInfo, MatchDecision, evaluate_pair};
use crate::gallery_index::title_parser::{ParsedTitle, enrich_with_utd, parse_title};
use crate::models::GallerySummary;
use crate::utd::UtdService;
use crate::{Result, error, now};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const UGI_SOFT_LIMIT_BYTES: u64 = 64 * 1024 * 1024;
pub const UGI_MEM_CACHE_LIMIT_BYTES: usize = 4 * 1024 * 1024;
const PENDING_TTL_MS: u64 = 7 * 24 * 3600 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UgiEditionView {
    pub edition_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_type: Option<String>,
    pub galleries: Vec<UgiGalleryRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UgiGalleryRef {
    pub provider_id: String,
    pub native_id: String,
    pub token: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_native: Option<String>,
    #[serde(default)]
    pub canonical_categories: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    pub confidence: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UgiWorkCluster {
    pub work_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    pub canonical_title: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub circle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_or_chapter: Option<String>,
    pub is_collection: bool,
    pub representative: GallerySummary,
    pub editions: Vec<UgiEditionView>,
    pub sources: Vec<String>,
    pub languages: Vec<String>,
    pub contains_work_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UgiStats {
    pub disk_bytes: u64,
    /// Logical data size excluding SQLite freelist pages & transient WAL overhead.
    pub logical_bytes: u64,
    /// SQLite reclaimable freelist bytes not yet shrunk back to OS disk.
    pub freelist_bytes: u64,
    pub soft_limit_bytes: u64,
    pub mem_cache_bytes: usize,
    pub mem_cache_limit_bytes: usize,
    pub protected_works: u64,
    pub temporary_works: u64,
    pub total_galleries: u64,
    pub pending_links: u64,
    pub reclaimable_bytes_est: u64,
    pub protected_over_soft_cap: bool,
    pub healthy: bool,
}

struct MemEntry {
    work_id: String,
    approx_bytes: usize,
    last_used: u64,
}

struct UgiInner {
    conn: Connection,
    mem_cache: HashMap<(String, String), MemEntry>,
    mem_bytes: usize,
}

pub struct UgiService {
    db_path: PathBuf,
    soft_limit_bytes: u64,
    inner: Mutex<UgiInner>,
}

fn stable_hash_id(prefix: &str, seed: &str) -> String {
    let mut h = Sha256::new();
    h.update(seed.as_bytes());
    let digest = hex::encode(h.finalize());
    format!("{prefix}_{}", &digest[..16])
}

fn edition_key_for(parsed: &ParsedTitle, lang_override: Option<&str>) -> String {
    let lang = lang_override
        .or(parsed.language.as_deref())
        .unwrap_or("unknown")
        .to_ascii_lowercase();
    let tl = parsed
        .translators
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let rel = parsed
        .release_types
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    format!("{lang}|{tl}|{rel}")
}

fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "
        PRAGMA auto_vacuum = INCREMENTAL;
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA foreign_keys = ON;

        CREATE TABLE IF NOT EXISTS series (
            series_id TEXT PRIMARY KEY,
            canonical_name TEXT NOT NULL,
            series_key TEXT NOT NULL,
            parody_concept_id TEXT,
            last_accessed INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_series_key ON series(series_key);

        CREATE TABLE IF NOT EXISTS works (
            work_id TEXT PRIMARY KEY,
            series_id TEXT,
            canonical_title TEXT NOT NULL,
            core_title_key TEXT NOT NULL,
            author_concept_id TEXT,
            circle_concept_id TEXT,
            volume_or_chapter TEXT,
            is_collection INTEGER NOT NULL DEFAULT 0,
            protected INTEGER NOT NULL DEFAULT 0,
            manual_confirmed INTEGER NOT NULL DEFAULT 0,
            last_accessed INTEGER NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_works_title ON works(core_title_key);
        CREATE INDEX IF NOT EXISTS idx_works_author ON works(author_concept_id);
        CREATE INDEX IF NOT EXISTS idx_works_series ON works(series_id);
        CREATE INDEX IF NOT EXISTS idx_works_lru ON works(protected, last_accessed);

        CREATE TABLE IF NOT EXISTS editions (
            edition_id TEXT PRIMARY KEY,
            work_id TEXT NOT NULL,
            edition_key TEXT NOT NULL,
            language TEXT,
            translator TEXT,
            release_type TEXT,
            last_accessed INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_editions_work ON editions(work_id);

        CREATE TABLE IF NOT EXISTS galleries (
            provider_id TEXT NOT NULL,
            native_id TEXT NOT NULL,
            token TEXT NOT NULL DEFAULT '',
            edition_id TEXT NOT NULL,
            work_id TEXT NOT NULL,
            title TEXT NOT NULL,
            title_fingerprint TEXT NOT NULL,
            pages INTEGER,
            confidence REAL NOT NULL DEFAULT 1.0,
            evidence_json TEXT NOT NULL DEFAULT '{}',
            protected INTEGER NOT NULL DEFAULT 0,
            last_accessed INTEGER NOT NULL,
            PRIMARY KEY (provider_id, native_id)
        );
        CREATE INDEX IF NOT EXISTS idx_galleries_work ON galleries(work_id);
        CREATE INDEX IF NOT EXISTS idx_galleries_fp ON galleries(title_fingerprint);

        CREATE TABLE IF NOT EXISTS work_relations (
            from_work_id TEXT NOT NULL,
            to_work_id TEXT NOT NULL,
            relation_type TEXT NOT NULL,
            confidence REAL NOT NULL DEFAULT 1.0,
            manual INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (from_work_id, to_work_id, relation_type)
        );

        CREATE TABLE IF NOT EXISTS gallery_splits (
            provider_a TEXT NOT NULL,
            native_a TEXT NOT NULL,
            provider_b TEXT NOT NULL,
            native_b TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (provider_a, native_a, provider_b, native_b)
        );

        CREATE TABLE IF NOT EXISTS pending_links (
            provider_a TEXT NOT NULL,
            native_a TEXT NOT NULL,
            provider_b TEXT NOT NULL,
            native_b TEXT NOT NULL,
            score REAL NOT NULL,
            evidence_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (provider_a, native_a, provider_b, native_b)
        );
        ",
    )
}

fn ordered_gallery_pair<'a>(
    pa: &'a str,
    na: &'a str,
    pb: &'a str,
    nb: &'a str,
) -> (&'a str, &'a str, &'a str, &'a str) {
    if (pa, na) <= (pb, nb) {
        (pa, na, pb, nb)
    } else {
        (pb, nb, pa, na)
    }
}

impl UgiService {
    pub fn open_dir(dir: PathBuf) -> Self {
        Self::open_dir_with_limit(dir, UGI_SOFT_LIMIT_BYTES)
    }

    pub fn open_dir_with_limit(dir: PathBuf, soft_limit_bytes: u64) -> Self {
        let _ = fs::create_dir_all(&dir);
        let db_path = dir.join("ugi.sqlite");
        let conn = Connection::open(&db_path).unwrap_or_else(|_| Connection::open_in_memory().unwrap());
        let _ = init_schema(&conn);
        Self {
            db_path,
            soft_limit_bytes,
            inner: Mutex::new(UgiInner {
                conn,
                mem_cache: HashMap::new(),
                mem_bytes: 0,
            }),
        }
    }

    /// Actual on-disk size including main `.sqlite`, `-wal`, and `-shm` files.
    pub fn disk_bytes(&self) -> u64 {
        let mut total = 0u64;
        for suffix in ["", "-wal", "-shm"] {
            let p = PathBuf::from(format!("{}{suffix}", self.db_path.display()));
            if let Ok(m) = fs::metadata(p)
                && m.is_file()
            {
                total = total.saturating_add(m.len());
            }
        }
        total
    }

    pub fn soft_limit_bytes(&self) -> u64 {
        self.soft_limit_bytes
    }

    pub fn integrity_check(&self) -> bool {
        let guard = self.inner.lock().unwrap();
        guard
            .conn
            .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
            .map(|s| s.eq_ignore_ascii_case("ok"))
            .unwrap_or(false)
    }

    fn cache_put(inner: &mut UgiInner, provider_id: &str, native_id: &str, work_id: &str) {
        let key = (provider_id.to_owned(), native_id.to_owned());
        let approx = key.0.len() + key.1.len() + work_id.len() + 64;
        if let Some(prev) = inner.mem_cache.remove(&key) {
            inner.mem_bytes = inner.mem_bytes.saturating_sub(prev.approx_bytes);
        }
        while inner.mem_bytes + approx > UGI_MEM_CACHE_LIMIT_BYTES && !inner.mem_cache.is_empty() {
            if let Some(oldest_k) = inner
                .mem_cache
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            {
                if let Some(rm) = inner.mem_cache.remove(&oldest_k) {
                    inner.mem_bytes = inner.mem_bytes.saturating_sub(rm.approx_bytes);
                }
            } else {
                break;
            }
        }
        inner.mem_bytes += approx;
        inner.mem_cache.insert(
            key,
            MemEntry {
                work_id: work_id.to_owned(),
                approx_bytes: approx,
                last_used: now(),
            },
        );
    }

    /// Looks up an existing Work ID for `(provider_id, native_id)` from the in-memory LRU or SQLite.
    pub fn lookup_work_id(&self, provider_id: &str, native_id: &str) -> Option<String> {
        let mut inner = self.inner.lock().unwrap();
        let key = (provider_id.to_owned(), native_id.to_owned());
        if let Some(entry) = inner.mem_cache.get_mut(&key) {
            entry.last_used = now();
            return Some(entry.work_id.clone());
        }
        let found: Option<String> = inner
            .conn
            .query_row(
                "SELECT work_id FROM galleries WHERE provider_id = ?1 AND native_id = ?2",
                params![provider_id, native_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if let Some(ref wid) = found {
            Self::cache_put(&mut inner, provider_id, native_id, wid);
        }
        found
    }

    /// Checks whether two galleries have been explicitly split/unlinked by the user.
    pub fn is_split_pair(&self, pa: &str, na: &str, pb: &str, nb: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        let (p1, n1, p2, n2) = ordered_gallery_pair(pa, na, pb, nb);
        inner
            .conn
            .query_row(
                "SELECT 1 FROM gallery_splits WHERE provider_a=?1 AND native_a=?2 AND provider_b=?3 AND native_b=?4",
                params![p1, n1, p2, n2],
                |_| Ok(true),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(false)
    }

    /// Persists a protected gallery identity (called when referenced by reading history,
    /// favorites, or local downloads). Never evicted during cache cleanup!
    pub fn register_protected_gallery(
        &self,
        utd: &UtdService,
        provider_id: &str,
        native_id: &str,
        token: &str,
        title: &str,
        pages: Option<u32>,
        language: Option<&str>,
    ) -> Result<String> {
        let mut parsed = parse_title(title);
        enrich_with_utd(&mut parsed, utd);
        let ts = now();
        let mut inner = self.inner.lock().unwrap();

        // Check existing exact record first
        if let Ok(Some(existing_wid)) = inner
            .conn
            .query_row(
                "SELECT work_id FROM galleries WHERE provider_id=?1 AND native_id=?2",
                params![provider_id, native_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
        {
            let _ = inner.conn.execute(
                "UPDATE galleries SET protected=1, last_accessed=?1 WHERE provider_id=?2 AND native_id=?3",
                params![ts as i64, provider_id, native_id],
            );
            let _ = inner.conn.execute(
                "UPDATE works SET protected=1, last_accessed=?1 WHERE work_id=?2",
                params![ts as i64, &existing_wid],
            );
            Self::cache_put(&mut inner, provider_id, native_id, &existing_wid);
            return Ok(existing_wid);
        }

        // Attempt blocking match against already persisted works with same core_title_key or author
        let cand_new = MatchCandidateInfo {
            provider_id: provider_id.to_owned(),
            native_id: native_id.to_owned(),
            parsed: parsed.clone(),
            pages,
            language: language.map(ToOwned::to_owned),
            media_fingerprint: None,
        };

        let mut matched_work: Option<(String, f64)> = None;
        if !parsed.core_title_key.is_empty() {
            let mut stmt = inner
                .conn
                .prepare(
                    "SELECT g.provider_id, g.native_id, g.work_id, g.title, g.pages
                     FROM galleries g
                     JOIN works w ON w.work_id = g.work_id
                     WHERE w.core_title_key = ?1
                     LIMIT 16",
                )
                .map_err(|e| error(500, e.to_string()))?;
            let rows: Vec<(String, String, String, String, Option<u32>)> = stmt
                .query_map(params![&parsed.core_title_key], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(|e| error(500, e.to_string()))?
                .flatten()
                .collect();
            for (ep, en, ewid, etitle, epages) in rows {
                let (p1, n1, p2, n2) = ordered_gallery_pair(provider_id, native_id, &ep, &en);
                let is_split: bool = inner
                    .conn
                    .query_row(
                        "SELECT 1 FROM gallery_splits WHERE provider_a=?1 AND native_a=?2 AND provider_b=?3 AND native_b=?4",
                        params![p1, n1, p2, n2],
                        |_| Ok(true),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    .unwrap_or(false);
                if is_split {
                    continue;
                }
                let mut eparsed = parse_title(&etitle);
                enrich_with_utd(&mut eparsed, utd);
                let eval = evaluate_pair(
                    &cand_new,
                    &MatchCandidateInfo {
                        provider_id: ep,
                        native_id: en,
                        parsed: eparsed,
                        pages: epages,
                        language: None,
                        media_fingerprint: None,
                    },
                );
                if eval.decision == MatchDecision::ConfirmedSameWork {
                    matched_work = Some((ewid, eval.score));
                    break;
                }
            }
        }

        let (work_id, conf) = matched_work.unwrap_or_else(|| {
            let wid = stable_hash_id("wk", &format!("{provider_id}:{native_id}:{}", parsed.core_title_key));
            (wid, 1.0)
        });
        let series_id = parsed
            .series_key
            .as_deref()
            .map(|sk| stable_hash_id("sr", sk));
        let ekey = edition_key_for(&parsed, language);
        let edition_id = stable_hash_id("ed", &format!("{work_id}:{ekey}"));

        let tx = inner
            .conn
            .transaction()
            .map_err(|e| error(500, e.to_string()))?;
        if let (Some(sid), Some(sname), Some(skey)) =
            (&series_id, &parsed.series_name, &parsed.series_key)
        {
            let _ = tx.execute(
                "INSERT OR IGNORE INTO series(series_id, canonical_name, series_key, parody_concept_id, last_accessed)
                 VALUES(?1, ?2, ?3, ?4, ?5)",
                params![sid, sname, skey, parsed.parody_concept_ids.first(), ts as i64],
            );
        }
        let _ = tx.execute(
            "INSERT INTO works(work_id, series_id, canonical_title, core_title_key, author_concept_id, circle_concept_id, volume_or_chapter, is_collection, protected, manual_confirmed, last_accessed, created_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, 0, ?9, ?9)
             ON CONFLICT(work_id) DO UPDATE SET protected=1, last_accessed=?9",
            params![
                &work_id,
                series_id.as_deref(),
                if parsed.core_title.is_empty() { title } else { &parsed.core_title },
                &parsed.core_title_key,
                parsed.author_concept_ids.first(),
                parsed.circle_concept_ids.first(),
                parsed.volume_or_chapter.as_deref(),
                parsed.is_collection as i32,
                ts as i64,
            ],
        );
        let _ = tx.execute(
            "INSERT INTO editions(edition_id, work_id, edition_key, language, translator, release_type, last_accessed)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(edition_id) DO UPDATE SET last_accessed=?7",
            params![
                &edition_id,
                &work_id,
                &ekey,
                language.or(parsed.language.as_deref()),
                parsed.translators.first(),
                parsed.release_types.first(),
                ts as i64,
            ],
        );
        let _ = tx.execute(
            "INSERT INTO galleries(provider_id, native_id, token, edition_id, work_id, title, title_fingerprint, pages, confidence, evidence_json, protected, last_accessed)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '{}', 1, ?10)
             ON CONFLICT(provider_id, native_id) DO UPDATE SET work_id=?5, edition_id=?4, protected=1, last_accessed=?10",
            params![
                provider_id,
                native_id,
                token,
                &edition_id,
                &work_id,
                title,
                &parsed.core_title_key,
                pages,
                conf,
                ts as i64,
            ],
        );
        tx.commit().map_err(|e| error(500, e.to_string()))?;
        Self::cache_put(&mut inner, provider_id, native_id, &work_id);
        Ok(work_id)
    }

    /// Aggregates a batch of search candidates into deduplicated `UgiWorkCluster`s.
    ///
    /// - Single-occurrence candidates stay ephemeral in-session (NOT written to disk).
    /// - Multi-gallery confirmed duplicates are persisted on demand (subject to 64 MB soft cap).
    /// - Respects manual split/confirm overrides and avoids transitive chaining errors by
    ///   matching every new candidate directly against each cluster's anchor representative.
    pub fn aggregate_candidates(
        &self,
        utd: &UtdService,
        candidates: &[(GallerySummary, Vec<String>, Option<String>)], // (gallery, canonical_cats, optional media_fp)
    ) -> Vec<UgiWorkCluster> {
        struct WorkingCluster {
            work_id: String,
            series_id: Option<String>,
            anchor: MatchCandidateInfo,
            anchor_summary: GallerySummary,
            editions: HashMap<String, UgiEditionView>,
            sources: Vec<String>,
            languages: Vec<String>,
            contains_work_ids: Vec<String>,
            confirmed_multi: bool,
        }

        let mut clusters: Vec<WorkingCluster> = Vec::new();
        let mut by_work_id: HashMap<String, usize> = HashMap::new();
        // Blocking index: core_title_key / series_key -> cluster indices (avoids O(N^2) scans)
        let mut block_index: HashMap<String, Vec<usize>> = HashMap::new();
        let mut pending_to_save: Vec<(String, String, String, String, f64, String)> = Vec::new();
        let mut confirmed_clusters_to_persist: HashSet<usize> = HashSet::new();

        for (gallery, canon_cats, media_fp) in candidates {
            let mut parsed = parse_title(&gallery.title);
            if parsed.language.is_none()
                && let Some(ref lang) = gallery.language
            {
                parsed.language = Some(lang.to_ascii_lowercase());
            }
            enrich_with_utd(&mut parsed, utd);

            let info = MatchCandidateInfo {
                provider_id: gallery.provider_id.clone(),
                native_id: gallery.gid.clone(),
                parsed: parsed.clone(),
                pages: gallery.pages.map(|p| p as u32),
                language: gallery.language.clone(),
                media_fingerprint: media_fp.clone(),
            };

            let known_wid = self.lookup_work_id(&gallery.provider_id, &gallery.gid);
            let mut chosen_cluster: Option<(usize, f64)> = None;

            if let Some(ref wid) = known_wid
                && let Some(&idx) = by_work_id.get(wid)
            {
                chosen_cluster = Some((idx, 1.0));
            }

            if chosen_cluster.is_none() {
                // Stage 1: Gather candidate clusters via blocking keys
                let mut candidate_indices: Vec<usize> = Vec::new();
                let mut seen_idx = HashSet::new();
                for key in [
                    Some(parsed.core_title_key.as_str()),
                    parsed.series_key.as_deref(),
                    parsed.author_concept_ids.first().map(String::as_str),
                ]
                .into_iter()
                .flatten()
                {
                    if key.len() < 2 {
                        continue;
                    }
                    if let Some(idxs) = block_index.get(key) {
                        for &i in idxs {
                            if seen_idx.insert(i) {
                                candidate_indices.push(i);
                            }
                        }
                    }
                }

                // Stage 2 & 3: Direct anchor evaluation (prevents transitive chain merging!)
                let mut best: Option<(usize, f64)> = None;
                for idx in candidate_indices {
                    let cl = &clusters[idx];
                    if self.is_split_pair(
                        &info.provider_id,
                        &info.native_id,
                        &cl.anchor.provider_id,
                        &cl.anchor.native_id,
                    ) {
                        continue;
                    }
                    let eval = evaluate_pair(&info, &cl.anchor);
                    match eval.decision {
                        MatchDecision::ConfirmedSameWork => {
                            if best.is_none_or(|(_, s)| eval.score > s) {
                                best = Some((idx, eval.score));
                            }
                        }
                        MatchDecision::ContainsRelation => {
                            // Link collection <-> single chapter without merging!
                            let new_wid = known_wid.clone().unwrap_or_else(|| {
                                stable_hash_id(
                                    "wk",
                                    &format!("{}:{}:{}", info.provider_id, info.native_id, info.parsed.core_title_key),
                                )
                            });
                            if cl.anchor.parsed.is_collection && !cl.contains_work_ids.contains(&new_wid) {
                                clusters[idx].contains_work_ids.push(new_wid);
                            }
                        }
                        MatchDecision::PendingConfirmation => {
                            pending_to_save.push((
                                info.provider_id.clone(),
                                info.native_id.clone(),
                                cl.anchor.provider_id.clone(),
                                cl.anchor.native_id.clone(),
                                eval.score,
                                serde_json::to_string(&eval).unwrap_or_else(|_| "{}".into()),
                            ));
                        }
                        MatchDecision::SameSeriesDifferentWork | MatchDecision::Rejected => {}
                    }
                }
                chosen_cluster = best;
            }

            let ekey = edition_key_for(&parsed, gallery.language.as_deref());
            let gref = UgiGalleryRef {
                provider_id: gallery.provider_id.clone(),
                native_id: gallery.gid.clone(),
                token: gallery.token.clone(),
                title: gallery.title.clone(),
                language: gallery.language.clone().or_else(|| parsed.language.clone()),
                category_native: gallery.category.clone(),
                canonical_categories: canon_cats.clone(),
                pages: gallery.pages.map(|p| p as u32),
                rating: gallery.rating,
                thumb: gallery.thumb.clone(),
                confidence: chosen_cluster.map(|(_, s)| s).unwrap_or(1.0),
            };

            if let Some((idx, _)) = chosen_cluster {
                let cl = &mut clusters[idx];
                let edition_id = stable_hash_id("ed", &format!("{}:{ekey}", cl.work_id));
                let ed = cl.editions.entry(ekey).or_insert_with(|| UgiEditionView {
                    edition_id,
                    language: gref.language.clone(),
                    translator: parsed.translators.first().cloned(),
                    release_type: parsed.release_types.first().cloned(),
                    galleries: Vec::new(),
                });
                if !ed
                    .galleries
                    .iter()
                    .any(|g| g.provider_id == gref.provider_id && g.native_id == gref.native_id)
                {
                    ed.galleries.push(gref.clone());
                    cl.confirmed_multi = true;
                    confirmed_clusters_to_persist.insert(idx);
                }
                if !cl.sources.contains(&gallery.provider_id) {
                    cl.sources.push(gallery.provider_id.clone());
                }
                if let Some(ref lang) = gref.language
                    && !cl.languages.contains(lang)
                {
                    cl.languages.push(lang.clone());
                }
                continue;
            }

            // Create new Work cluster
            let work_id = known_wid.unwrap_or_else(|| {
                stable_hash_id(
                    "wk",
                    &format!("{}:{}:{}", gallery.provider_id, gallery.gid, parsed.core_title_key),
                )
            });
            let series_id = parsed
                .series_key
                .as_deref()
                .map(|sk| stable_hash_id("sr", sk));
            let edition_id = stable_hash_id("ed", &format!("{work_id}:{ekey}"));
            let mut editions = HashMap::new();
            editions.insert(
                ekey,
                UgiEditionView {
                    edition_id,
                    language: gref.language.clone(),
                    translator: parsed.translators.first().cloned(),
                    release_type: parsed.release_types.first().cloned(),
                    galleries: vec![gref.clone()],
                },
            );
            let languages = gref.language.into_iter().collect();
            let idx = clusters.len();
            by_work_id.insert(work_id.clone(), idx);
            for key in [
                Some(parsed.core_title_key.clone()),
                parsed.series_key.clone(),
                parsed.author_concept_ids.first().cloned(),
            ]
            .into_iter()
            .flatten()
            {
                if key.len() >= 2 {
                    block_index.entry(key).or_default().push(idx);
                }
            }
            clusters.push(WorkingCluster {
                work_id,
                series_id,
                anchor: info,
                anchor_summary: gallery.clone(),
                editions,
                sources: vec![gallery.provider_id.clone()],
                languages,
                contains_work_ids: Vec::new(),
                confirmed_multi: false,
            });
        }

        // Persist ONLY confirmed multi-gallery clusters & pending candidates (batch transaction)
        if !confirmed_clusters_to_persist.is_empty() || !pending_to_save.is_empty() {
            let ts = now() as i64;
            if let Ok(mut inner) = self.inner.lock() {
                let mut cache_updates: Vec<(String, String, String)> = Vec::new();
                if let Ok(tx) = inner.conn.transaction() {
                    for &idx in &confirmed_clusters_to_persist {
                        let cl = &clusters[idx];
                        let p = &cl.anchor.parsed;
                        if let (Some(sid), Some(sname), Some(skey)) =
                            (&cl.series_id, &p.series_name, &p.series_key)
                        {
                            let _ = tx.execute(
                                "INSERT OR IGNORE INTO series(series_id, canonical_name, series_key, parody_concept_id, last_accessed)
                                 VALUES(?1, ?2, ?3, ?4, ?5)",
                                params![sid, sname, skey, p.parody_concept_ids.first(), ts],
                            );
                        }
                        let _ = tx.execute(
                            "INSERT INTO works(work_id, series_id, canonical_title, core_title_key, author_concept_id, circle_concept_id, volume_or_chapter, is_collection, protected, manual_confirmed, last_accessed, created_at)
                             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 0, ?9, ?9)
                             ON CONFLICT(work_id) DO UPDATE SET last_accessed=?9",
                            params![
                                &cl.work_id,
                                cl.series_id.as_deref(),
                                if p.core_title.is_empty() { &cl.anchor_summary.title } else { &p.core_title },
                                &p.core_title_key,
                                p.author_concept_ids.first(),
                                p.circle_concept_ids.first(),
                                p.volume_or_chapter.as_deref(),
                                p.is_collection as i32,
                                ts,
                            ],
                        );
                        for (ekey, ed) in &cl.editions {
                            let _ = tx.execute(
                                "INSERT INTO editions(edition_id, work_id, edition_key, language, translator, release_type, last_accessed)
                                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
                                 ON CONFLICT(edition_id) DO UPDATE SET last_accessed=?7",
                                params![
                                    &ed.edition_id,
                                    &cl.work_id,
                                    ekey,
                                    ed.language.as_deref(),
                                    ed.translator.as_deref(),
                                    ed.release_type.as_deref(),
                                    ts,
                                ],
                            );
                            for g in &ed.galleries {
                                let _ = tx.execute(
                                    "INSERT INTO galleries(provider_id, native_id, token, edition_id, work_id, title, title_fingerprint, pages, confidence, evidence_json, protected, last_accessed)
                                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '{}', 0, ?10)
                                     ON CONFLICT(provider_id, native_id) DO UPDATE SET last_accessed=?10",
                                    params![
                                        &g.provider_id,
                                        &g.native_id,
                                        &g.token,
                                        &ed.edition_id,
                                        &cl.work_id,
                                        &g.title,
                                        &p.core_title_key,
                                        g.pages,
                                        g.confidence,
                                        ts,
                                    ],
                                );
                                cache_updates.push((
                                    g.provider_id.clone(),
                                    g.native_id.clone(),
                                    cl.work_id.clone(),
                                ));
                            }
                        }
                    }
                    for (pa, na, pb, nb, score, ev_json) in pending_to_save.into_iter().take(32) {
                        let (p1, n1, p2, n2) = ordered_gallery_pair(&pa, &na, &pb, &nb);
                        let _ = tx.execute(
                            "INSERT OR REPLACE INTO pending_links(provider_a, native_a, provider_b, native_b, score, evidence_json, created_at)
                             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                            params![p1, n1, p2, n2, score, ev_json, ts],
                        );
                    }
                    let _ = tx.commit();
                }
                for (pid, nid, wid) in cache_updates {
                    Self::cache_put(&mut inner, &pid, &nid, &wid);
                }
            }
            let _ = self.enforce_soft_limit();
        }

        clusters
            .into_iter()
            .map(|cl| {
                let mut editions: Vec<UgiEditionView> = cl.editions.into_values().collect();
                editions.sort_by(|a, b| a.edition_id.cmp(&b.edition_id));
                UgiWorkCluster {
                    work_id: cl.work_id,
                    series_id: cl.series_id,
                    canonical_title: if cl.anchor.parsed.core_title.is_empty() {
                        cl.anchor_summary.title.clone()
                    } else {
                        cl.anchor.parsed.core_title.clone()
                    },
                    authors: cl.anchor.parsed.artists,
                    circle: cl.anchor.parsed.circle,
                    volume_or_chapter: cl.anchor.parsed.volume_or_chapter,
                    is_collection: cl.anchor.parsed.is_collection,
                    representative: cl.anchor_summary,
                    editions,
                    sources: cl.sources,
                    languages: cl.languages,
                    contains_work_ids: cl.contains_work_ids,
                }
            })
            .collect()
    }

    /// Manually splits a mis-grouped gallery out of its current Work into its own Work,
    /// recording permanent split guards against all sibling galleries so it is never re-merged.
    pub fn split_gallery(&self, provider_id: &str, native_id: &str) -> Result<String> {
        let ts = now() as i64;
        let mut inner = self.inner.lock().unwrap();
        let current: Option<(String, String, String, Option<u32>)> = inner
            .conn
            .query_row(
                "SELECT work_id, token, title, pages FROM galleries WHERE provider_id=?1 AND native_id=?2",
                params![provider_id, native_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|e| error(500, e.to_string()))?;

        let (old_wid, token, title, pages) = current
            .ok_or_else(|| error(404, "UGI 中未找到该作品记录"))?;

        let siblings: Vec<(String, String)> = {
            let mut stmt = inner
                .conn
                .prepare("SELECT provider_id, native_id FROM galleries WHERE work_id=?1")
                .map_err(|e| error(500, e.to_string()))?;
            stmt.query_map(params![&old_wid], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| error(500, e.to_string()))?
                .flatten()
                .filter(|(p, n)| p != provider_id || n != native_id)
                .collect()
        };

        let new_wid = stable_hash_id("wk_split", &format!("{provider_id}:{native_id}:{ts}"));
        let new_eid = stable_hash_id("ed_split", &format!("{new_wid}:default"));
        let parsed = parse_title(&title);

        let tx = inner
            .conn
            .transaction()
            .map_err(|e| error(500, e.to_string()))?;
        for (sp, sn) in &siblings {
            let (p1, n1, p2, n2) = ordered_gallery_pair(provider_id, native_id, sp, sn);
            let _ = tx.execute(
                "INSERT OR REPLACE INTO gallery_splits(provider_a, native_a, provider_b, native_b, created_at)
                 VALUES(?1, ?2, ?3, ?4, ?5)",
                params![p1, n1, p2, n2, ts],
            );
        }
        let _ = tx.execute(
            "INSERT INTO works(work_id, series_id, canonical_title, core_title_key, author_concept_id, circle_concept_id, volume_or_chapter, is_collection, protected, manual_confirmed, last_accessed, created_at)
             VALUES(?1, NULL, ?2, ?3, NULL, NULL, ?4, ?5, 1, 1, ?6, ?6)",
            params![
                &new_wid,
                if parsed.core_title.is_empty() { &title } else { &parsed.core_title },
                &parsed.core_title_key,
                parsed.volume_or_chapter.as_deref(),
                parsed.is_collection as i32,
                ts,
            ],
        );
        let _ = tx.execute(
            "INSERT INTO editions(edition_id, work_id, edition_key, language, translator, release_type, last_accessed)
             VALUES(?1, ?2, 'manual_split', ?3, NULL, NULL, ?4)",
            params![&new_eid, &new_wid, parsed.language.as_deref(), ts],
        );
        let _ = tx.execute(
            "UPDATE galleries SET work_id=?1, edition_id=?2, protected=1, last_accessed=?3 WHERE provider_id=?4 AND native_id=?5",
            params![&new_wid, &new_eid, ts, provider_id, native_id],
        );
        let _ = token;
        let _ = pages;
        tx.commit().map_err(|e| error(500, e.to_string()))?;
        Self::cache_put(&mut inner, provider_id, native_id, &new_wid);
        Ok(new_wid)
    }

    /// Manually confirms two galleries belong to the same Work (removing any split override).
    pub fn confirm_same_work(
        &self,
        pa: &str,
        na: &str,
        pb: &str,
        nb: &str,
    ) -> Result<String> {
        let ts = now() as i64;
        let mut inner = self.inner.lock().unwrap();
        let wid_a: String = inner
            .conn
            .query_row(
                "SELECT work_id FROM galleries WHERE provider_id=?1 AND native_id=?2",
                params![pa, na],
                |r| r.get(0),
            )
            .map_err(|_| error(404, "未找到源作品记录"))?;

        let (p1, n1, p2, n2) = ordered_gallery_pair(pa, na, pb, nb);
        let tx = inner
            .conn
            .transaction()
            .map_err(|e| error(500, e.to_string()))?;
        let _ = tx.execute(
            "DELETE FROM gallery_splits WHERE provider_a=?1 AND native_a=?2 AND provider_b=?3 AND native_b=?4",
            params![p1, n1, p2, n2],
        );
        let _ = tx.execute(
            "DELETE FROM pending_links WHERE provider_a=?1 AND native_a=?2 AND provider_b=?3 AND native_b=?4",
            params![p1, n1, p2, n2],
        );
        let _ = tx.execute(
            "UPDATE galleries SET work_id=?1, protected=1, confidence=1.0, last_accessed=?2 WHERE provider_id=?3 AND native_id=?4",
            params![&wid_a, ts, pb, nb],
        );
        let _ = tx.execute(
            "UPDATE works SET protected=1, manual_confirmed=1, last_accessed=?1 WHERE work_id=?2",
            params![ts, &wid_a],
        );
        tx.commit().map_err(|e| error(500, e.to_string()))?;
        Self::cache_put(&mut inner, pb, nb, &wid_a);
        Ok(wid_a)
    }

    /// Returns detailed UGI statistics including actual disk usage, WAL/SHM size, and protection state.
    pub fn stats(&self) -> UgiStats {
        let disk = self.disk_bytes();
        let inner = self.inner.lock().unwrap();
        let protected_works: u64 = inner
            .conn
            .query_row("SELECT COUNT(*) FROM works WHERE protected = 1", [], |r| r.get(0))
            .unwrap_or(0);
        let temporary_works: u64 = inner
            .conn
            .query_row("SELECT COUNT(*) FROM works WHERE protected = 0", [], |r| r.get(0))
            .unwrap_or(0);
        let total_galleries: u64 = inner
            .conn
            .query_row("SELECT COUNT(*) FROM galleries", [], |r| r.get(0))
            .unwrap_or(0);
        let pending_links: u64 = inner
            .conn
            .query_row("SELECT COUNT(*) FROM pending_links", [], |r| r.get(0))
            .unwrap_or(0);
        let page_size: u64 = inner
            .conn
            .query_row("PRAGMA page_size", [], |r| r.get(0))
            .unwrap_or(4096);
        let page_count: u64 = inner
            .conn
            .query_row("PRAGMA page_count", [], |r| r.get(0))
            .unwrap_or(0);
        let freelist_count: u64 = inner
            .conn
            .query_row("PRAGMA freelist_count", [], |r| r.get(0))
            .unwrap_or(0);
        let freelist_bytes = freelist_count.saturating_mul(page_size);
        let logical_bytes = page_count
            .saturating_sub(freelist_count)
            .saturating_mul(page_size);

        let total_works = (protected_works + temporary_works).max(1);
        let reclaimable_bytes_est = if temporary_works == 0 && pending_links == 0 {
            freelist_bytes.min(disk)
        } else {
            let temp_share = ((logical_bytes as f64) * (temporary_works as f64 / total_works as f64)) as u64;
            temp_share.saturating_add(freelist_bytes).min(disk)
        };
        let protected_over_soft_cap =
            disk > self.soft_limit_bytes && temporary_works == 0 && pending_links == 0;
        let healthy = inner
            .conn
            .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
            .map(|s| s.eq_ignore_ascii_case("ok"))
            .unwrap_or(false);

        UgiStats {
            disk_bytes: disk,
            logical_bytes,
            freelist_bytes,
            soft_limit_bytes: self.soft_limit_bytes,
            mem_cache_bytes: inner.mem_bytes,
            mem_cache_limit_bytes: UGI_MEM_CACHE_LIMIT_BYTES,
            protected_works,
            temporary_works,
            total_galleries,
            pending_links,
            reclaimable_bytes_est,
            protected_over_soft_cap,
            healthy,
        }
    }

    /// Evicts reclaimable UGI data according to Section 26.4 priority while strictly
    /// preserving all protected identity links (history, favorites, downloads, manual overrides).
    pub fn enforce_soft_limit(&self) -> Result<u64> {
        let before = self.disk_bytes();
        if before <= self.soft_limit_bytes {
            return Ok(0);
        }
        let cutoff = now().saturating_sub(PENDING_TTL_MS) as i64;
        {
            let mut inner = self.inner.lock().unwrap();
            let tx = inner
                .conn
                .transaction()
                .map_err(|e| error(500, e.to_string()))?;
            // Priority 1 & 2: Expired / pending unconfirmed links
            let _ = tx.execute("DELETE FROM pending_links WHERE created_at < ?1", params![cutoff]);
            let _ = tx.execute("DELETE FROM pending_links", []);
            // Priority 3: Oldest unreferenced non-protected works (LRU batch)
            let _ = tx.execute(
                "DELETE FROM galleries WHERE protected = 0 AND work_id IN (
                    SELECT work_id FROM works WHERE protected = 0 ORDER BY last_accessed ASC LIMIT 500
                 )",
                [],
            );
            let _ = tx.execute(
                "DELETE FROM editions WHERE work_id NOT IN (SELECT DISTINCT work_id FROM galleries)",
                [],
            );
            let _ = tx.execute(
                "DELETE FROM works WHERE protected = 0 AND work_id NOT IN (SELECT DISTINCT work_id FROM galleries)",
                [],
            );
            let _ = tx.execute(
                "DELETE FROM series WHERE series_id NOT IN (SELECT DISTINCT series_id FROM works WHERE series_id IS NOT NULL)",
                [],
            );
            tx.commit().map_err(|e| error(500, e.to_string()))?;
            // Incremental vacuum + WAL checkpoint (never full VACUUM per search!)
            let _ = inner.conn.execute_batch(
                "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA incremental_vacuum(256);",
            );
            inner.mem_cache.clear();
            inner.mem_bytes = 0;
        }
        let after = self.disk_bytes();
        Ok(before.saturating_sub(after))
    }

    /// Clears all reclaimable UGI temporary data (pending links + non-protected works/galleries),
    /// strictly keeping protected history/favorite/download/manual identities intact.
    pub fn clear_reclaimable(&self) -> Result<UgiStats> {
        {
            let mut inner = self.inner.lock().unwrap();
            let tx = inner
                .conn
                .transaction()
                .map_err(|e| error(500, e.to_string()))?;
            let _ = tx.execute("DELETE FROM pending_links", []);
            let _ = tx.execute("DELETE FROM galleries WHERE protected = 0", []);
            let _ = tx.execute(
                "DELETE FROM editions WHERE work_id NOT IN (SELECT DISTINCT work_id FROM galleries)",
                [],
            );
            let _ = tx.execute(
                "DELETE FROM works WHERE protected = 0 AND work_id NOT IN (SELECT DISTINCT work_id FROM galleries)",
                [],
            );
            let _ = tx.execute(
                "DELETE FROM series WHERE series_id NOT IN (SELECT DISTINCT series_id FROM works WHERE series_id IS NOT NULL)",
                [],
            );
            tx.commit().map_err(|e| error(500, e.to_string()))?;
            let _ = inner.conn.execute_batch(
                "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA incremental_vacuum;",
            );
            inner.mem_cache.clear();
            inner.mem_bytes = 0;
        }
        Ok(self.stats())
    }

    pub fn get_work(&self, work_id: &str) -> Option<serde_json::Value> {
        let inner = self.inner.lock().unwrap();
        let row: Option<(String, Option<String>, String, Option<String>, i32, i32)> = inner
            .conn
            .query_row(
                "SELECT work_id, series_id, canonical_title, volume_or_chapter, is_collection, protected FROM works WHERE work_id=?1",
                params![work_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (wid, sid, title, vol, coll, prot) = row?;
        let mut stmt = inner
            .conn
            .prepare("SELECT provider_id, native_id, token, edition_id, title, pages, confidence, protected FROM galleries WHERE work_id=?1")
            .ok()?;
        let galleries: Vec<serde_json::Value> = stmt
            .query_map(params![&wid], |r| {
                Ok(serde_json::json!({
                    "providerId": r.get::<_, String>(0)?,
                    "nativeId": r.get::<_, String>(1)?,
                    "token": r.get::<_, String>(2)?,
                    "editionId": r.get::<_, String>(3)?,
                    "title": r.get::<_, String>(4)?,
                    "pages": r.get::<_, Option<u32>>(5)?,
                    "confidence": r.get::<_, f64>(6)?,
                    "protected": r.get::<_, i32>(7)? != 0,
                }))
            })
            .ok()?
            .flatten()
            .collect();
        Some(serde_json::json!({
            "workId": wid,
            "seriesId": sid,
            "canonicalTitle": title,
            "volumeOrChapter": vol,
            "isCollection": coll != 0,
            "protected": prot != 0,
            "galleries": galleries,
        }))
    }
}

pub fn ugi_db_path(dir: &Path) -> PathBuf {
    dir.join("ugi.sqlite")
}
