//! Universal Gallery Index (UGI) — lightweight, on-demand SQLite identity index.
//!
//! Strictly separated from UTD (`utd.sqlite`). Maintains the 4-level entity hierarchy:
//!   Series -> Work -> Edition -> Gallery (`(provider_id, native_id)`)
//!
//! Dual parallel matching channels:
//! - Text/metadata channel (`title_parser` + `identity`)
//! - Independent CPU cover image channel (`fingerprint`: 176 B SHA256 + pHash + dHash + 4x4 block pHash
//!   + on-demand ORB + RANSAC geometric verification with configurable 75% match threshold)
//!
//! Conflict & stability guarantees:
//! - Deterministic First Match Wins based on monotonic `scan_seq` (never async completion order).
//! - No transitive merging of already-existing Works.
//! - Explicit volume/chapter/collection conflicts prevent merging even if cover similarity >= 75%.
//! - Shares global cache capacity under proportional soft quotas (12% target for UGI + fingerprints;
//!   no fixed 64 MB cap). Protected identity records are NEVER evicted during cache cleanup.

pub mod fingerprint;
pub mod identity;
pub mod title_parser;

use crate::gallery_index::fingerprint::{
    BasicCoverFingerprint, CoverMatchEvidence, DEFAULT_COVER_MATCH_THRESHOLD,
    FINGERPRINT_ALGO_VERSION, OrbFeatureCache, compare_basic_fingerprints, compare_covers_with_orb,
    extract_basic_from_gray, standardize_cover_bytes,
};
use crate::gallery_index::identity::{
    MatchCandidateInfo, MatchDecision, evaluate_pair, has_page_count_conflict,
};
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
use std::sync::atomic::{AtomicU64, Ordering};

pub const UGI_MEM_CACHE_LIMIT_BYTES: usize = 4 * 1024 * 1024;
const PENDING_TTL_MS: u64 = 7 * 24 * 3600 * 1000;

/// Checks whether two parsed titles carry an explicit chapter, volume, range, or collection conflict
/// that MUST prevent merging even when cover image similarity is >= 75% (Section 3).
pub fn has_chapter_or_volume_conflict(a: &ParsedTitle, b: &ParsedTitle) -> bool {
    if a.is_collection != b.is_collection {
        return true;
    }
    if a.volume_or_chapter != b.volume_or_chapter
        && (a.volume_or_chapter.is_some() || b.volume_or_chapter.is_some())
    {
        return true;
    }
    if let (Some(ra), Some(rb)) = (a.chapter_range, b.chapter_range)
        && ra != rb
    {
        return true;
    }
    false
}

/// Deterministic 16-byte hex key for cover URLs (shared with `cache::cover_key`).
pub fn cover_url_key(url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.trim().as_bytes());
    hex::encode(&hasher.finalize()[..16])
}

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
    pub mem_cache_bytes: usize,
    pub mem_cache_limit_bytes: usize,
    pub protected_works: u64,
    pub temporary_works: u64,
    pub total_galleries: u64,
    pub pending_links: u64,
    pub fingerprint_count: u64,
    pub reclaimable_bytes_est: u64,
    pub healthy: bool,
}

#[derive(Clone, Debug)]
pub struct CoverScanInput {
    pub scan_order: u64,
    pub provider_id: String,
    pub native_id: String,
    pub token: String,
    pub title: String,
    pub pages: Option<u32>,
    pub language: Option<String>,
    pub cover_url: Option<String>,
    pub cover_bytes: Option<Vec<u8>>,
    pub protected: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverMatchOutcome {
    pub work_id: String,
    pub scan_seq: u64,
    pub matched_existing: bool,
    pub reused_cached_fingerprint: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<CoverMatchEvidence>,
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
    match_threshold: Mutex<f64>,
    next_scan_seq: AtomicU64,
    orb_cache: OrbFeatureCache,
    match_commit_lock: Mutex<()>,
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
            scan_seq INTEGER NOT NULL DEFAULT 0,
            anchor_provider_id TEXT,
            anchor_native_id TEXT,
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

        CREATE TABLE IF NOT EXISTS gallery_fingerprints (
            provider_id TEXT NOT NULL,
            native_id TEXT NOT NULL,
            cover_url_key TEXT NOT NULL DEFAULT '',
            sha256 TEXT NOT NULL,
            feature_blob BLOB NOT NULL,
            valid_block_mask INTEGER NOT NULL,
            algo_version INTEGER NOT NULL,
            width INTEGER NOT NULL DEFAULT 0,
            height INTEGER NOT NULL DEFAULT 0,
            protected INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            last_accessed INTEGER NOT NULL,
            PRIMARY KEY (provider_id, native_id)
        );
        CREATE INDEX IF NOT EXISTS idx_gfp_sha256 ON gallery_fingerprints(sha256);
        CREATE INDEX IF NOT EXISTS idx_gfp_url_key ON gallery_fingerprints(cover_url_key);
        CREATE INDEX IF NOT EXISTS idx_gfp_algo ON gallery_fingerprints(algo_version);

        CREATE TABLE IF NOT EXISTS cover_url_fingerprints (
            url_key TEXT PRIMARY KEY,
            sha256 TEXT NOT NULL,
            feature_blob BLOB NOT NULL,
            valid_block_mask INTEGER NOT NULL,
            algo_version INTEGER NOT NULL,
            width INTEGER NOT NULL DEFAULT 0,
            height INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            last_accessed INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_cfp_sha256 ON cover_url_fingerprints(sha256);
        CREATE INDEX IF NOT EXISTS idx_cfp_algo ON cover_url_fingerprints(algo_version);

        CREATE TABLE IF NOT EXISTS work_anchor_fingerprints (
            work_id TEXT PRIMARY KEY,
            anchor_provider_id TEXT NOT NULL,
            anchor_native_id TEXT NOT NULL,
            anchor_cover_url_key TEXT NOT NULL DEFAULT '',
            sha256 TEXT NOT NULL,
            feature_blob BLOB NOT NULL,
            valid_block_mask INTEGER NOT NULL,
            algo_version INTEGER NOT NULL,
            width INTEGER NOT NULL DEFAULT 0,
            height INTEGER NOT NULL DEFAULT 0,
            match_hits INTEGER NOT NULL DEFAULT 0,
            protected INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            last_accessed INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_waf_sha256 ON work_anchor_fingerprints(sha256);
        CREATE INDEX IF NOT EXISTS idx_waf_algo ON work_anchor_fingerprints(algo_version);
        ",
    )?;
    // Upgrade existing pre-scan_seq databases seamlessly
    let _ = conn.execute(
        "ALTER TABLE works ADD COLUMN scan_seq INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let _ = conn.execute("ALTER TABLE works ADD COLUMN anchor_provider_id TEXT", []);
    let _ = conn.execute("ALTER TABLE works ADD COLUMN anchor_native_id TEXT", []);
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_works_scan_seq ON works(scan_seq)",
        [],
    );
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    Ok(())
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
        let _ = fs::create_dir_all(&dir);
        let db_path = dir.join("ugi.sqlite");
        let conn = Connection::open(&db_path).unwrap_or_else(|_| Connection::open_in_memory().unwrap());
        let _ = init_schema(&conn);
        let max_seq: u64 = conn
            .query_row("SELECT COALESCE(MAX(scan_seq), 0) FROM works", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0)
            .max(0) as u64;
        Self {
            db_path,
            match_threshold: Mutex::new(DEFAULT_COVER_MATCH_THRESHOLD),
            next_scan_seq: AtomicU64::new(max_seq + 1),
            orb_cache: OrbFeatureCache::new(),
            match_commit_lock: Mutex::new(()),
            inner: Mutex::new(UgiInner {
                conn,
                mem_cache: HashMap::new(),
                mem_bytes: 0,
            }),
        }
    }

    pub fn cover_match_threshold(&self) -> f64 {
        *self.match_threshold.lock().unwrap()
    }

    pub fn set_cover_match_threshold(&self, threshold: f64) {
        *self.match_threshold.lock().unwrap() = threshold.clamp(0.50, 0.99);
    }

    fn alloc_scan_seq(&self) -> u64 {
        self.next_scan_seq.fetch_add(1, Ordering::AcqRel)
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
        let new_scan_seq = self.alloc_scan_seq() as i64;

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
            "INSERT INTO works(work_id, series_id, canonical_title, core_title_key, author_concept_id, circle_concept_id, volume_or_chapter, is_collection, protected, manual_confirmed, scan_seq, anchor_provider_id, anchor_native_id, last_accessed, created_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, 0, ?9, ?10, ?11, ?12, ?12)
             ON CONFLICT(work_id) DO UPDATE SET protected=1, last_accessed=?12",
            params![
                &work_id,
                series_id.as_deref(),
                if parsed.core_title.is_empty() { title } else { &parsed.core_title },
                &parsed.core_title_key,
                parsed.author_concept_ids.first(),
                parsed.circle_concept_ids.first(),
                parsed.volume_or_chapter.as_deref(),
                parsed.is_collection as i32,
                new_scan_seq,
                provider_id,
                native_id,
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
        let _ = tx.execute(
            "UPDATE work_anchor_fingerprints SET protected=1, last_accessed=?1 WHERE work_id=?2",
            params![ts as i64, &work_id],
        );
        let _ = tx.execute(
            "UPDATE gallery_fingerprints SET protected=1, last_accessed=?1 WHERE provider_id=?2 AND native_id=?3",
            params![ts as i64, provider_id, native_id],
        );
        tx.commit().map_err(|e| error(500, e.to_string()))?;
        Self::cache_put(&mut inner, provider_id, native_id, &work_id);
        Ok(work_id)
    }

    // =========================================================================
    // Cover Image Fingerprinting, Fixed Anchor Storage & First Match Wins
    // =========================================================================

    /// Extracts (or reuses cached) 176-byte basic cover fingerprint for a cover URL.
    /// Safe to invoke asynchronously from cover cache writes without blocking search or rendering.
    pub fn cache_cover_url_fingerprint(
        &self,
        url: &str,
        cover_bytes: &[u8],
    ) -> Option<(BasicCoverFingerprint, bool)> {
        let ukey = cover_url_key(url);
        // Fast path: reuse existing fingerprint of current algorithm version (no recompute!)
        if let Some(existing) = self.get_cover_url_fingerprint(url) {
            return Some((existing, true));
        }

        // Check if identical SHA256 already exists under another URL or gallery (zero decode!)
        let mut hasher = Sha256::new();
        hasher.update(cover_bytes);
        let sha_bytes = hasher.finalize();
        let sha_hex = hex::encode(sha_bytes);
        let ts = now() as i64;

        if let Some(reused) = self.lookup_fingerprint_by_sha256(&sha_hex) {
            let raw = reused.to_raw_bytes();
            let inner = self.inner.lock().unwrap();
            let _ = inner.conn.execute(
                "INSERT OR REPLACE INTO cover_url_fingerprints
                 (url_key, sha256, feature_blob, valid_block_mask, algo_version, width, height, created_at, last_accessed)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![
                    &ukey,
                    &sha_hex,
                    &raw[..],
                    reused.valid_block_mask as i64,
                    reused.algo_version as i64,
                    reused.width as i64,
                    reused.height as i64,
                    ts,
                ],
            );
            return Some((reused, true));
        }

        let (canon, width, height) = fingerprint::standardize_with_samples(cover_bytes, Some(&sha_bytes))?;
        let mut sha_arr = [0u8; 32];
        sha_arr.copy_from_slice(&sha_bytes);
        let fp = extract_basic_from_gray(sha_arr, &canon, width, height);
        let raw = fp.to_raw_bytes();

        let inner = self.inner.lock().unwrap();
        let _ = inner.conn.execute(
            "INSERT OR REPLACE INTO cover_url_fingerprints
             (url_key, sha256, feature_blob, valid_block_mask, algo_version, width, height, created_at, last_accessed)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                &ukey,
                &sha_hex,
                &raw[..],
                fp.valid_block_mask as i64,
                fp.algo_version as i64,
                fp.width as i64,
                fp.height as i64,
                ts,
            ],
        );
        Some((fp, false))
    }

    pub fn get_cover_url_fingerprint(&self, url: &str) -> Option<BasicCoverFingerprint> {
        let ukey = cover_url_key(url);
        let inner = self.inner.lock().unwrap();
        let row: Option<(Vec<u8>, i64, i64, i64, i64)> = inner
            .conn
            .query_row(
                "SELECT feature_blob, valid_block_mask, algo_version, width, height
                 FROM cover_url_fingerprints WHERE url_key = ?1 AND algo_version = ?2",
                params![&ukey, FINGERPRINT_ALGO_VERSION as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (blob, mask, ver, w, h) = row?;
        BasicCoverFingerprint::from_raw_bytes(&blob, mask as u16, ver as u32, w as u32, h as u32)
    }

    pub fn get_gallery_fingerprint(
        &self,
        provider_id: &str,
        native_id: &str,
    ) -> Option<BasicCoverFingerprint> {
        let inner = self.inner.lock().unwrap();
        let row: Option<(Vec<u8>, i64, i64, i64, i64)> = inner
            .conn
            .query_row(
                "SELECT feature_blob, valid_block_mask, algo_version, width, height
                 FROM gallery_fingerprints
                 WHERE provider_id = ?1 AND native_id = ?2 AND algo_version = ?3",
                params![provider_id, native_id, FINGERPRINT_ALGO_VERSION as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (blob, mask, ver, w, h) = row?;
        BasicCoverFingerprint::from_raw_bytes(&blob, mask as u16, ver as u32, w as u32, h as u32)
    }

    /// Returns the immutable Anchor Fingerprint of a Work (if present and current version).
    pub fn get_work_anchor_fingerprint(&self, work_id: &str) -> Option<BasicCoverFingerprint> {
        let inner = self.inner.lock().unwrap();
        let row: Option<(Vec<u8>, i64, i64, i64, i64)> = inner
            .conn
            .query_row(
                "SELECT feature_blob, valid_block_mask, algo_version, width, height
                 FROM work_anchor_fingerprints
                 WHERE work_id = ?1 AND algo_version = ?2",
                params![work_id, FINGERPRINT_ALGO_VERSION as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (blob, mask, ver, w, h) = row?;
        BasicCoverFingerprint::from_raw_bytes(&blob, mask as u16, ver as u32, w as u32, h as u32)
    }

    pub fn get_work_scan_seq(&self, work_id: &str) -> Option<u64> {
        let inner = self.inner.lock().unwrap();
        inner
            .conn
            .query_row(
                "SELECT scan_seq FROM works WHERE work_id = ?1",
                params![work_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
            .map(|v| v.max(0) as u64)
    }

    fn lookup_fingerprint_by_sha256(&self, sha_hex: &str) -> Option<BasicCoverFingerprint> {
        let inner = self.inner.lock().unwrap();
        for sql in [
            "SELECT feature_blob, valid_block_mask, algo_version, width, height
             FROM gallery_fingerprints WHERE sha256 = ?1 AND algo_version = ?2 LIMIT 1",
            "SELECT feature_blob, valid_block_mask, algo_version, width, height
             FROM cover_url_fingerprints WHERE sha256 = ?1 AND algo_version = ?2 LIMIT 1",
            "SELECT feature_blob, valid_block_mask, algo_version, width, height
             FROM work_anchor_fingerprints WHERE sha256 = ?1 AND algo_version = ?2 LIMIT 1",
        ] {
            let row: Option<(Vec<u8>, i64, i64, i64, i64)> = inner
                .conn
                .query_row(sql, params![sha_hex, FINGERPRINT_ALGO_VERSION as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .optional()
                .ok()
                .flatten();
            if let Some((blob, mask, ver, w, h)) = row
                && let Some(fp) =
                    BasicCoverFingerprint::from_raw_bytes(&blob, mask as u16, ver as u32, w as u32, h as u32)
            {
                return Some(fp);
            }
        }
        None
    }

    /// Resolves a gallery's cover fingerprint from `gallery_fingerprints` or `cover_url_fingerprints`.
    fn resolve_stored_cover_fp(
        &self,
        provider_id: &str,
        native_id: &str,
        thumb_url: Option<&str>,
    ) -> Option<BasicCoverFingerprint> {
        if let Some(fp) = self.get_gallery_fingerprint(provider_id, native_id) {
            return Some(fp);
        }
        if let Some(url) = thumb_url
            && let Some(fp) = self.get_cover_url_fingerprint(url)
        {
            // Associate URL fingerprint with this gallery lazily
            let raw = fp.to_raw_bytes();
            let ts = now() as i64;
            let inner = self.inner.lock().unwrap();
            let _ = inner.conn.execute(
                "INSERT OR IGNORE INTO gallery_fingerprints
                 (provider_id, native_id, cover_url_key, sha256, feature_blob, valid_block_mask, algo_version, width, height, protected, created_at, last_accessed)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?10)",
                params![
                    provider_id,
                    native_id,
                    cover_url_key(url),
                    fp.sha256_hex(),
                    &raw[..],
                    fp.valid_block_mask as i64,
                    fp.algo_version as i64,
                    fp.width as i64,
                    fp.height as i64,
                    ts,
                ],
            );
            return Some(fp);
        }
        None
    }

    /// Matches a gallery by its cover image (independent of title/author/language) against all
    /// existing Works' **fixed Anchor Fingerprints** in deterministic Scan Order (`scan_seq ASC`).
    ///
    /// Guarantees:
    /// - **Fixed Anchor Fingerprint**: Matching a new source NEVER replaces or blends the Work's
    ///   original Anchor Fingerprint; the new source's fingerprint is saved only as auxiliary evidence.
    /// - **Deterministic First Match Wins**: When multiple existing Works match >= threshold (75%),
    ///   assigns to the lowest `scan_seq` Work and NEVER transitively merges existing Works.
    /// - **Chapter/Volume Conflict Guard**: Explicit chapter/volume/collection conflicts block
    ///   merging even when cover similarity >= 75%.
    /// - **Queue Refresh Without Fake Heat**: Only a genuine new-gallery match refreshes the
    ///   Work's Eviction Order (`cache_mgr.record_access` -> MRU head + SLRU promotion) without
    ///   modifying `scan_seq`; re-scanning an already-linked gallery does NOT inflate access weight.
    pub fn match_and_register_cover(
        &self,
        utd: &UtdService,
        input: &CoverScanInput,
        threshold_override: Option<f64>,
        cache_mgr: Option<&crate::cache_manager::GlobalCacheManager>,
        cover_bytes_lookup: Option<&dyn Fn(&str, &str, &str) -> Option<Vec<u8>>>,
    ) -> Result<CoverMatchOutcome> {
        let threshold = threshold_override
            .unwrap_or_else(|| self.cover_match_threshold())
            .clamp(0.50, 0.99);
        let mut parsed = parse_title(&input.title);
        if parsed.language.is_none()
            && let Some(ref lang) = input.language
        {
            parsed.language = Some(lang.to_ascii_lowercase());
        }
        enrich_with_utd(&mut parsed, utd);

        let url_key = input
            .cover_url
            .as_deref()
            .map(cover_url_key)
            .unwrap_or_default();

        // Step 1: Resolve or extract basic 176 B fingerprint (deduplicating redundant computations!)
        let mut reused_cached = false;
        let mut new_gray: Option<image::GrayImage> = None;
        let fp_opt: Option<BasicCoverFingerprint> =
            if let Some(existing) = self.get_gallery_fingerprint(&input.provider_id, &input.native_id) {
                reused_cached = true;
                Some(existing)
            } else if let Some(ref u) = input.cover_url
                && let Some(existing) = self.get_cover_url_fingerprint(u)
            {
                reused_cached = true;
                Some(existing)
            } else if let Some(ref bytes) = input.cover_bytes {
                let mut hasher = Sha256::new();
                hasher.update(bytes);
                let sha = hasher.finalize();
                let sha_hex = hex::encode(sha);
                if let Some(existing) = self.lookup_fingerprint_by_sha256(&sha_hex) {
                    reused_cached = true;
                    Some(existing)
                } else if let Some((gray, w, h)) = standardize_cover_bytes(bytes) {
                    let mut sha_arr = [0u8; 32];
                    sha_arr.copy_from_slice(&sha);
                    let fp = extract_basic_from_gray(sha_arr, &gray, w, h);
                    new_gray = Some(gray);
                    Some(fp)
                } else {
                    None
                }
            } else {
                None
            };

        let ts = now() as i64;
        // Serialize match-and-commit atomically across concurrent threads so parallel scans
        // never create duplicate Works or race on First Match Wins!
        let _commit_guard = self.match_commit_lock.lock().unwrap();

        // Step 2: If this Gallery ALREADY belongs to a confirmed Work, NEVER alter its assignment
        // and NEVER inflate match_hits / queue heat on duplicate re-scans!
        if let Some(existing_wid) = self.lookup_work_id(&input.provider_id, &input.native_id) {
            let existing_seq = self.get_work_scan_seq(&existing_wid).unwrap_or(0);
            if let Some(ref fp) = fp_opt {
                let raw = fp.to_raw_bytes();
                let inner = self.inner.lock().unwrap();
                let _ = inner.conn.execute(
                    "INSERT OR IGNORE INTO gallery_fingerprints
                     (provider_id, native_id, cover_url_key, sha256, feature_blob, valid_block_mask, algo_version, width, height, protected, created_at, last_accessed)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                    params![
                        &input.provider_id,
                        &input.native_id,
                        &url_key,
                        fp.sha256_hex(),
                        &raw[..],
                        fp.valid_block_mask as i64,
                        fp.algo_version as i64,
                        fp.width as i64,
                        fp.height as i64,
                        input.protected as i32,
                        ts,
                    ],
                );
                // Only initialize an anchor if the work has none yet AND this gallery IS its anchor source!
                let anchor_src: Option<(Option<String>, Option<String>)> = inner
                    .conn
                    .query_row(
                        "SELECT anchor_provider_id, anchor_native_id FROM works WHERE work_id = ?1",
                        params![&existing_wid],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .ok()
                    .flatten();
                let is_anchor_source = matches!(
                    anchor_src,
                    Some((Some(ref ap), Some(ref an))) if ap == &input.provider_id && an == &input.native_id
                );
                if is_anchor_source {
                    let _ = inner.conn.execute(
                        "INSERT OR IGNORE INTO work_anchor_fingerprints
                         (work_id, anchor_provider_id, anchor_native_id, anchor_cover_url_key, sha256, feature_blob, valid_block_mask, algo_version, width, height, match_hits, protected, created_at, last_accessed)
                         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, ?12, ?12)",
                        params![
                            &existing_wid,
                            &input.provider_id,
                            &input.native_id,
                            &url_key,
                            fp.sha256_hex(),
                            &raw[..],
                            fp.valid_block_mask as i64,
                            fp.algo_version as i64,
                            fp.width as i64,
                            fp.height as i64,
                            input.protected as i32,
                            ts,
                        ],
                    );
                }
            }
            return Ok(CoverMatchOutcome {
                work_id: existing_wid,
                scan_seq: existing_seq,
                matched_existing: true,
                reused_cached_fingerprint: reused_cached,
                evidence: None,
            });
        }

        // Step 3: Load all existing Works with fixed Anchor Fingerprints in deterministic Scan Order!
        struct AnchorRow {
            work_id: String,
            scan_seq: u64,
            canonical_title: String,
            volume_or_chapter: Option<String>,
            is_collection: bool,
            anchor_provider_id: String,
            anchor_native_id: String,
            anchor_cover_url_key: String,
            anchor_pages: Option<u32>,
            fp: BasicCoverFingerprint,
        }

        let mut matched_anchor: Option<(String, u64, CoverMatchEvidence)> = None;

        if let Some(ref new_fp) = fp_opt {
            let anchors: Vec<AnchorRow> = {
                let inner = self.inner.lock().unwrap();
                let mut stmt = inner
                    .conn
                    .prepare(
                        "SELECT w.work_id, w.scan_seq, w.canonical_title, w.volume_or_chapter, w.is_collection,
                                a.anchor_provider_id, a.anchor_native_id, a.anchor_cover_url_key,
                                a.feature_blob, a.valid_block_mask, a.algo_version, a.width, a.height,
                                g.pages
                         FROM work_anchor_fingerprints a
                         JOIN works w ON w.work_id = a.work_id
                         LEFT JOIN galleries g
                           ON g.provider_id = a.anchor_provider_id AND g.native_id = a.anchor_native_id
                         WHERE a.algo_version = ?1
                         ORDER BY w.scan_seq ASC, w.work_id ASC",
                    )
                    .map_err(|e| error(500, e.to_string()))?;
                stmt.query_map(params![FINGERPRINT_ALGO_VERSION as i64], |r| {
                    let blob: Vec<u8> = r.get(8)?;
                    let mask: i64 = r.get(9)?;
                    let ver: i64 = r.get(10)?;
                    let w: i64 = r.get(11)?;
                    let h: i64 = r.get(12)?;
                    let anchor_pages: Option<u32> = r.get(13)?;
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, i32>(4)? != 0,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        blob,
                        mask,
                        ver,
                        w,
                        h,
                        anchor_pages,
                    ))
                })
                .map_err(|e| error(500, e.to_string()))?
                .flatten()
                .filter_map(
                    |(wid, seq, title, vol, coll, ap, an, auk, blob, mask, ver, w, h, anchor_pages)| {
                        let fp = BasicCoverFingerprint::from_raw_bytes(
                            &blob,
                            mask as u16,
                            ver as u32,
                            w as u32,
                            h as u32,
                        )?;
                        Some(AnchorRow {
                            work_id: wid,
                            scan_seq: seq.max(0) as u64,
                            canonical_title: title,
                            volume_or_chapter: vol,
                            is_collection: coll,
                            anchor_provider_id: ap,
                            anchor_native_id: an,
                            anchor_cover_url_key: auk,
                            anchor_pages,
                            fp,
                        })
                    },
                )
                .collect()
            };

            // Evaluate in strict deterministic `scan_seq ASC` order — FIRST MATCH WINS!
            for row in anchors {
                if self.is_split_pair(
                    &input.provider_id,
                    &input.native_id,
                    &row.anchor_provider_id,
                    &row.anchor_native_id,
                ) {
                    continue;
                }
                // Check explicit chapter/volume/collection conflict BEFORE accepting match!
                let mut anchor_parsed = parse_title(&row.canonical_title);
                if anchor_parsed.volume_or_chapter.is_none() {
                    anchor_parsed.volume_or_chapter = row.volume_or_chapter.clone();
                }
                if row.is_collection {
                    anchor_parsed.is_collection = true;
                }
                if has_chapter_or_volume_conflict(&parsed, &anchor_parsed) {
                    continue;
                }
                // Hard merge guard: if page counts differ by >= 12 pages, forcibly skip and
                // continue searching subsequent works in scan order!
                if has_page_count_conflict(
                    input.pages.or(parsed.pages),
                    row.anchor_pages.or(anchor_parsed.pages),
                ) {
                    continue;
                }

                // Stage 1: Fast 176-byte 4x4 block pHash evaluation
                let mut ev = compare_basic_fingerprints(new_fp, &row.fp, threshold);

                // Stage 2: On-demand CPU ORB + RANSAC geometric verification when needed
                // (e.g., partial crop, watermark, or borderline score) and raw bytes are available!
                if (!ev.matched || ev.similarity < 0.85)
                    && let Some(lookup) = cover_bytes_lookup
                {
                    if new_gray.is_none()
                        && let Some(ref b) = input.cover_bytes
                        && let Some((g, _, _)) = standardize_cover_bytes(b)
                    {
                        new_gray = Some(g);
                    }
                    if let Some(ref ga) = new_gray
                        && let Some(anchor_bytes) = lookup(
                            &row.anchor_provider_id,
                            &row.anchor_native_id,
                            &row.anchor_cover_url_key,
                        )
                        && let Some((gb, _, _)) = standardize_cover_bytes(&anchor_bytes)
                    {
                        ev = compare_covers_with_orb(
                            new_fp,
                            Some(ga),
                            &row.fp,
                            Some(&gb),
                            Some(&self.orb_cache),
                            threshold,
                        );
                    }
                }

                if ev.matched {
                    matched_anchor = Some((row.work_id, row.scan_seq, ev));
                    break; // Deterministic FIRST MATCH WINS — never evaluate/merge other Works!
                }
            }
        }

        // Step 4: Atomic SQLite transaction to persist association (preserving Fixed Anchor!)
        let ekey = edition_key_for(&parsed, input.language.as_deref());
        let (work_id, scan_seq, matched_existing, evidence_opt) = match matched_anchor {
            Some((wid, seq, ev)) => (wid, seq, true, Some(ev)),
            None => {
                let wid = stable_hash_id(
                    "wk",
                    &format!("{}:{}:{}", input.provider_id, input.native_id, parsed.core_title_key),
                );
                let seq = self.alloc_scan_seq();
                (wid, seq, false, None)
            }
        };
        let edition_id = stable_hash_id("ed", &format!("{work_id}:{ekey}"));
        let series_id = parsed.series_key.as_deref().map(|sk| stable_hash_id("sr", sk));
        let ev_json = evidence_opt
            .as_ref()
            .and_then(|e| serde_json::to_string(e).ok())
            .unwrap_or_else(|| "{}".into());
        let conf = evidence_opt.as_ref().map(|e| e.similarity).unwrap_or(1.0);

        {
            let mut inner = self.inner.lock().unwrap();
            let tx = inner
                .conn
                .transaction()
                .map_err(|e| error(500, e.to_string()))?;

            if !matched_existing {
                if let (Some(sid), Some(sname), Some(skey)) =
                    (&series_id, &parsed.series_name, &parsed.series_key)
                {
                    let _ = tx.execute(
                        "INSERT OR IGNORE INTO series(series_id, canonical_name, series_key, parody_concept_id, last_accessed)
                         VALUES(?1, ?2, ?3, ?4, ?5)",
                        params![sid, sname, skey, parsed.parody_concept_ids.first(), ts],
                    );
                }
                let _ = tx.execute(
                    "INSERT INTO works(work_id, series_id, canonical_title, core_title_key, author_concept_id, circle_concept_id, volume_or_chapter, is_collection, protected, manual_confirmed, scan_seq, anchor_provider_id, anchor_native_id, last_accessed, created_at)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11, ?12, ?13, ?13)
                     ON CONFLICT(work_id) DO UPDATE SET last_accessed=?13, protected=MAX(protected, ?9)",
                    params![
                        &work_id,
                        series_id.as_deref(),
                        if parsed.core_title.is_empty() { &input.title } else { &parsed.core_title },
                        &parsed.core_title_key,
                        parsed.author_concept_ids.first(),
                        parsed.circle_concept_ids.first(),
                        parsed.volume_or_chapter.as_deref(),
                        parsed.is_collection as i32,
                        input.protected as i32,
                        scan_seq as i64,
                        &input.provider_id,
                        &input.native_id,
                        ts,
                    ],
                );
                // Persist IMMUTABLE Work Anchor Fingerprint on initial creation only!
                if let Some(ref fp) = fp_opt {
                    let raw = fp.to_raw_bytes();
                    let _ = tx.execute(
                        "INSERT OR IGNORE INTO work_anchor_fingerprints
                         (work_id, anchor_provider_id, anchor_native_id, anchor_cover_url_key, sha256, feature_blob, valid_block_mask, algo_version, width, height, match_hits, protected, created_at, last_accessed)
                         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, ?12, ?12)",
                        params![
                            &work_id,
                            &input.provider_id,
                            &input.native_id,
                            &url_key,
                            fp.sha256_hex(),
                            &raw[..],
                            fp.valid_block_mask as i64,
                            fp.algo_version as i64,
                            fp.width as i64,
                            fp.height as i64,
                            input.protected as i32,
                            ts,
                        ],
                    );
                }
            } else {
                // Match hit: update ONLY Eviction Order (`last_accessed` + `match_hits`),
                // NEVER touch `scan_seq` and NEVER replace `work_anchor_fingerprints` blob!
                let _ = tx.execute(
                    "UPDATE works SET last_accessed = ?1, protected = MAX(protected, ?2) WHERE work_id = ?3",
                    params![ts, input.protected as i32, &work_id],
                );
                let _ = tx.execute(
                    "UPDATE work_anchor_fingerprints
                     SET match_hits = match_hits + 1, last_accessed = ?1, protected = MAX(protected, ?2)
                     WHERE work_id = ?3",
                    params![ts, input.protected as i32, &work_id],
                );
            }

            let _ = tx.execute(
                "INSERT INTO editions(edition_id, work_id, edition_key, language, translator, release_type, last_accessed)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(edition_id) DO UPDATE SET last_accessed=?7",
                params![
                    &edition_id,
                    &work_id,
                    &ekey,
                    input.language.as_deref().or(parsed.language.as_deref()),
                    parsed.translators.first(),
                    parsed.release_types.first(),
                    ts,
                ],
            );
            let _ = tx.execute(
                "INSERT INTO galleries(provider_id, native_id, token, edition_id, work_id, title, title_fingerprint, pages, confidence, evidence_json, protected, last_accessed)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(provider_id, native_id) DO UPDATE SET last_accessed=?12, protected=MAX(protected, ?11)",
                params![
                    &input.provider_id,
                    &input.native_id,
                    &input.token,
                    &edition_id,
                    &work_id,
                    &input.title,
                    &parsed.core_title_key,
                    input.pages,
                    conf,
                    &ev_json,
                    input.protected as i32,
                    ts,
                ],
            );

            // Store new gallery's own fingerprint as auxiliary evidence (never overwrites Work anchor!)
            if let Some(ref fp) = fp_opt {
                let raw = fp.to_raw_bytes();
                let _ = tx.execute(
                    "INSERT OR REPLACE INTO gallery_fingerprints
                     (provider_id, native_id, cover_url_key, sha256, feature_blob, valid_block_mask, algo_version, width, height, protected, created_at, last_accessed)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                    params![
                        &input.provider_id,
                        &input.native_id,
                        &url_key,
                        fp.sha256_hex(),
                        &raw[..],
                        fp.valid_block_mask as i64,
                        fp.algo_version as i64,
                        fp.width as i64,
                        fp.height as i64,
                        input.protected as i32,
                        ts,
                    ],
                );
            }

            tx.commit().map_err(|e| error(500, e.to_string()))?;
            Self::cache_put(&mut inner, &input.provider_id, &input.native_id, &work_id);
        }

        // Step 5: Sync UGI Work entry into GlobalCacheManager's `ugi` Pop Queue (strictly separate
        // from Scan Order!). Match hits refresh the Work to MRU front & may promote Probation -> Protected!
        if let Some(mgr) = cache_mgr {
            let cache_key = crate::cache_manager::ugi_work_cache_key(&work_id);
            if !matched_existing && !input.protected {
                // Estimate per-work UGI storage footprint (work + edition + gallery + 176 B fingerprint)
                mgr.register_write(&cache_key, "ugi", 1024, None, false, None);
            } else if matched_existing {
                // Genuine new-gallery match hit -> refresh Eviction Order to MRU front & count effective access!
                if !mgr.has_entry(&cache_key) && !input.protected {
                    mgr.register_write(&cache_key, "ugi", 1024, None, false, None);
                }
                mgr.record_access(&cache_key, false);
            }
        }

        Ok(CoverMatchOutcome {
            work_id,
            scan_seq,
            matched_existing,
            reused_cached_fingerprint: reused_cached,
            evidence: evidence_opt,
        })
    }

    /// Commits a batch of parallel cover scan tasks in strict deterministic `scan_order ASC`
    /// order so asynchronous network/decode completion timing NEVER changes Work assignments!
    pub fn commit_cover_scan_batch(
        &self,
        utd: &UtdService,
        mut items: Vec<CoverScanInput>,
        threshold_override: Option<f64>,
        cache_mgr: Option<&crate::cache_manager::GlobalCacheManager>,
        cover_bytes_lookup: Option<&dyn Fn(&str, &str, &str) -> Option<Vec<u8>>>,
    ) -> Vec<(String, String, Result<CoverMatchOutcome>)> {
        items.sort_by(|a, b| {
            a.scan_order
                .cmp(&b.scan_order)
                .then_with(|| a.provider_id.cmp(&b.provider_id))
                .then_with(|| a.native_id.cmp(&b.native_id))
        });
        items
            .iter()
            .map(|item| {
                let res = self.match_and_register_cover(
                    utd,
                    item,
                    threshold_override,
                    cache_mgr,
                    cover_bytes_lookup,
                );
                (item.provider_id.clone(), item.native_id.clone(), res)
            })
            .collect()
    }

    /// Controlled rebuild of a Work's Anchor Fingerprint (ONLY allowed on explicit user
    /// correction, algorithm version upgrade, or corrupted anchor blob; rebuilds from the
    /// original anchor source unless explicitly overridden by user action).
    pub fn rebuild_work_anchor(
        &self,
        work_id: &str,
        cover_bytes: &[u8],
        cover_url: Option<&str>,
        user_explicit_override: bool,
        source_provider_id: Option<&str>,
        source_native_id: Option<&str>,
    ) -> Result<BasicCoverFingerprint> {
        let existing_meta: Option<(Option<String>, Option<String>, Option<i64>, Option<usize>)> = {
            let inner = self.inner.lock().unwrap();
            let src: Option<(Option<String>, Option<String>)> = inner
                .conn
                .query_row(
                    "SELECT anchor_provider_id, anchor_native_id FROM works WHERE work_id = ?1",
                    params![work_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| error(500, e.to_string()))?;
            let Some((ap, an)) = src else {
                return Err(error(404, "未找到对应的 UGI 作品"));
            };
            let existing_fp: Option<(i64, Vec<u8>)> = inner
                .conn
                .query_row(
                    "SELECT algo_version, feature_blob FROM work_anchor_fingerprints WHERE work_id = ?1",
                    params![work_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .ok()
                .flatten();
            Some((
                ap,
                an,
                existing_fp.as_ref().map(|x| x.0),
                existing_fp.as_ref().map(|x| x.1.len()),
            ))
        };

        let (ap, an, ver, blob_len) = existing_meta.unwrap();
        let needs_migration_or_repair = ver.is_none_or(|v| v as u32 != FINGERPRINT_ALGO_VERSION)
            || blob_len.is_none_or(|l| l != fingerprint::BASIC_FINGERPRINT_RAW_BYTES);
        if !user_explicit_override && !needs_migration_or_repair {
            return Err(error(409, "锚点指纹已锁定，仅允许用户纠错、算法升级或损坏修复时重建"));
        }
        // When rebuilding an evicted/migrated anchor without user override, enforce original anchor source!
        if !user_explicit_override
            && let (Some(req_p), Some(req_n), Some(orig_p), Some(orig_n)) =
                (source_provider_id, source_native_id, ap.as_deref(), an.as_deref())
            && (req_p != orig_p || req_n != orig_n)
        {
            return Err(error(409, "重建锚点指纹必须使用原始锚点来源，禁止以其他版本封面替代"));
        }

        let mut hasher = Sha256::new();
        hasher.update(cover_bytes);
        let sha = hasher.finalize();
        let (gray, w, h) = standardize_cover_bytes(cover_bytes)
            .ok_or_else(|| error(400, "无法解析封面图像"))?;
        let mut sha_arr = [0u8; 32];
        sha_arr.copy_from_slice(&sha);
        let fp = extract_basic_from_gray(sha_arr, &gray, w, h);
        let raw = fp.to_raw_bytes();
        let ts = now() as i64;
        let final_p = source_provider_id
            .map(ToOwned::to_owned)
            .or(ap)
            .unwrap_or_default();
        let final_n = source_native_id
            .map(ToOwned::to_owned)
            .or(an)
            .unwrap_or_default();
        let ukey = cover_url.map(cover_url_key).unwrap_or_default();

        let inner = self.inner.lock().unwrap();
        let _ = inner.conn.execute(
            "INSERT INTO work_anchor_fingerprints
             (work_id, anchor_provider_id, anchor_native_id, anchor_cover_url_key, sha256, feature_blob, valid_block_mask, algo_version, width, height, match_hits, protected, created_at, last_accessed)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, 1, ?11, ?11)
             ON CONFLICT(work_id) DO UPDATE SET
               anchor_provider_id=?2, anchor_native_id=?3, anchor_cover_url_key=?4,
               sha256=?5, feature_blob=?6, valid_block_mask=?7, algo_version=?8,
               width=?9, height=?10, last_accessed=?11",
            params![
                work_id,
                &final_p,
                &final_n,
                &ukey,
                fp.sha256_hex(),
                &raw[..],
                fp.valid_block_mask as i64,
                fp.algo_version as i64,
                fp.width as i64,
                fp.height as i64,
                ts,
            ],
        );
        if user_explicit_override {
            let _ = inner.conn.execute(
                "UPDATE works SET anchor_provider_id=?1, anchor_native_id=?2, last_accessed=?3 WHERE work_id=?4",
                params![&final_p, &final_n, ts, work_id],
            );
        }
        Ok(fp)
    }

    /// Aggregates a batch of search candidates into deduplicated `UgiWorkCluster`s using
    /// BOTH parallel matching channels:
    /// - Text/metadata channel (`title_parser` + `identity`)
    /// - Independent cover image fingerprint channel (`fingerprint`: 75% threshold, no title required)
    ///
    /// - Single-occurrence candidates stay ephemeral in-session (NOT written to disk).
    /// - Multi-gallery confirmed duplicates are persisted on demand (governed by global proportional
    ///   cache quotas — no fixed 64 MB cap!).
    /// - Uses deterministic First Match Wins and direct anchor comparison (prevents transitive merges).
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
            counts: HashMap<String,u64>,
            anchor_cover_fp: Option<BasicCoverFingerprint>,
            editions: HashMap<String, UgiEditionView>,
            sources: Vec<String>,
            languages: Vec<String>,
            contains_work_ids: Vec<String>,
            confirmed_multi: bool,
        }

        let cover_threshold = self.cover_match_threshold();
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

            let cover_fp = self.resolve_stored_cover_fp(
                &gallery.provider_id,
                &gallery.gid,
                gallery.thumb.as_deref(),
            );

            let info = MatchCandidateInfo {
                provider_id: gallery.provider_id.clone(),
                native_id: gallery.gid.clone(),
                parsed: parsed.clone(),
                pages: gallery.pages.map(|p| p as u32),
                language: gallery.language.clone(),
                media_fingerprint: media_fp.clone().or_else(|| cover_fp.as_ref().map(|f| f.sha256_hex())),
            };

            let known_wid = self.lookup_work_id(&gallery.provider_id, &gallery.gid);
            let mut chosen_cluster: Option<(usize, f64)> = None;

            if let Some(ref wid) = known_wid
                && let Some(&idx) = by_work_id.get(wid)
            {
                chosen_cluster = Some((idx, 1.0));
            }

            if chosen_cluster.is_none() {
                // Channel A (Text/Metadata): Gather candidate clusters via blocking keys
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
                candidate_indices.sort_unstable();

                // Direct anchor evaluation in deterministic order (First Match Wins, zero transitive chain!)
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
                            chosen_cluster = Some((idx, eval.score));
                            break;
                        }
                        MatchDecision::ContainsRelation => {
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
            }

            // Channel B (Independent Cover Image Channel — parallel, does NOT require title match!):
            if chosen_cluster.is_none()
                && let Some(ref new_fp) = cover_fp
            {
                for (idx, cl) in clusters.iter().enumerate() {
                    let Some(ref anchor_fp) = cl.anchor_cover_fp else {
                        continue;
                    };
                    if self.is_split_pair(
                        &info.provider_id,
                        &info.native_id,
                        &cl.anchor.provider_id,
                        &cl.anchor.native_id,
                    ) {
                        continue;
                    }
                    if has_chapter_or_volume_conflict(&info.parsed, &cl.anchor.parsed) {
                        continue;
                    }
                    if has_page_count_conflict(
                        info.pages.or(info.parsed.pages),
                        cl.anchor.pages.or(cl.anchor.parsed.pages),
                    ) {
                        continue;
                    }
                    let ev = compare_basic_fingerprints(new_fp, anchor_fp, cover_threshold);
                    if ev.matched {
                        chosen_cluster = Some((idx, ev.similarity));
                        break; // First Match Wins!
                    }
                }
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
                    // Preserve native statistics lost when projecting summaries to gallery references.
                    let count = match gallery.provider_id.as_str() {
                        "nh" => gallery.favorites,
                        "jm" => gallery.extra.get("likes").and_then(serde_json::Value::as_u64),
                        _ => None,
                    };
                    if let Some(n) = count {
                        cl.counts.entry(gallery.provider_id.clone()).and_modify(|v| *v=(*v).max(n)).or_insert(n);
                    }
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

            // Create new Work cluster with its fixed initial anchor cover fingerprint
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
                counts: HashMap::new(),
                anchor_cover_fp: cover_fp,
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
                        let new_seq = self.alloc_scan_seq() as i64;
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
                            "INSERT INTO works(work_id, series_id, canonical_title, core_title_key, author_concept_id, circle_concept_id, volume_or_chapter, is_collection, protected, manual_confirmed, scan_seq, anchor_provider_id, anchor_native_id, last_accessed, created_at)
                             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 0, ?9, ?10, ?11, ?12, ?12)
                             ON CONFLICT(work_id) DO UPDATE SET last_accessed=?12",
                            params![
                                &cl.work_id,
                                cl.series_id.as_deref(),
                                if p.core_title.is_empty() { &cl.anchor_summary.title } else { &p.core_title },
                                &p.core_title_key,
                                p.author_concept_ids.first(),
                                p.circle_concept_ids.first(),
                                p.volume_or_chapter.as_deref(),
                                p.is_collection as i32,
                                new_seq,
                                &cl.anchor.provider_id,
                                &cl.anchor.native_id,
                                ts,
                            ],
                        );
                        if let Some(ref afp) = cl.anchor_cover_fp {
                            let raw = afp.to_raw_bytes();
                            let ukey = cl
                                .anchor_summary
                                .thumb
                                .as_deref()
                                .map(cover_url_key)
                                .unwrap_or_default();
                            let _ = tx.execute(
                                "INSERT OR IGNORE INTO work_anchor_fingerprints
                                 (work_id, anchor_provider_id, anchor_native_id, anchor_cover_url_key, sha256, feature_blob, valid_block_mask, algo_version, width, height, match_hits, protected, created_at, last_accessed)
                                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, 0, ?11, ?11)",
                                params![
                                    &cl.work_id,
                                    &cl.anchor.provider_id,
                                    &cl.anchor.native_id,
                                    &ukey,
                                    afp.sha256_hex(),
                                    &raw[..],
                                    afp.valid_block_mask as i64,
                                    afp.algo_version as i64,
                                    afp.width as i64,
                                    afp.height as i64,
                                    ts,
                                ],
                            );
                        }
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
        }

        clusters
            .into_iter()
            .map(|mut cl| {
                cl.anchor_summary.extra.remove("editionPopularity");
                if !cl.counts.is_empty() {
                    cl.anchor_summary.extra.insert("editionPopularity".into(),serde_json::json!(cl.counts));
                }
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
        let new_seq = self.alloc_scan_seq() as i64;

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
            "INSERT INTO works(work_id, series_id, canonical_title, core_title_key, author_concept_id, circle_concept_id, volume_or_chapter, is_collection, protected, manual_confirmed, scan_seq, anchor_provider_id, anchor_native_id, last_accessed, created_at)
             VALUES(?1, NULL, ?2, ?3, NULL, NULL, ?4, ?5, 1, 1, ?6, ?7, ?8, ?9, ?9)",
            params![
                &new_wid,
                if parsed.core_title.is_empty() { &title } else { &parsed.core_title },
                &parsed.core_title_key,
                parsed.volume_or_chapter.as_deref(),
                parsed.is_collection as i32,
                new_seq,
                provider_id,
                native_id,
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

    /// Returns detailed UGI statistics including actual disk usage, WAL/SHM size, fingerprint count,
    /// and reclaimable estimate (governed by global proportional cache quotas — no 64 MB cap).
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
        let gfp_cnt: u64 = inner
            .conn
            .query_row("SELECT COUNT(*) FROM gallery_fingerprints", [], |r| r.get(0))
            .unwrap_or(0);
        let cfp_cnt: u64 = inner
            .conn
            .query_row("SELECT COUNT(*) FROM cover_url_fingerprints", [], |r| r.get(0))
            .unwrap_or(0);
        let afp_cnt: u64 = inner
            .conn
            .query_row("SELECT COUNT(*) FROM work_anchor_fingerprints", [], |r| r.get(0))
            .unwrap_or(0);
        let fingerprint_count = gfp_cnt.max(afp_cnt).saturating_add(cfp_cnt);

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

        let total_items = (protected_works + temporary_works + cfp_cnt).max(1);
        let reclaimable_items = temporary_works + pending_links + cfp_cnt;
        let reclaimable_bytes_est = if reclaimable_items == 0 {
            freelist_bytes.min(disk)
        } else {
            let temp_share =
                ((logical_bytes as f64) * (reclaimable_items as f64 / total_items as f64)) as u64;
            temp_share.saturating_add(freelist_bytes).min(disk)
        };
        let healthy = inner
            .conn
            .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
            .map(|s| s.eq_ignore_ascii_case("ok"))
            .unwrap_or(false);

        UgiStats {
            disk_bytes: disk,
            logical_bytes,
            freelist_bytes,
            mem_cache_bytes: inner.mem_bytes,
            mem_cache_limit_bytes: UGI_MEM_CACHE_LIMIT_BYTES,
            protected_works,
            temporary_works,
            total_galleries,
            pending_links,
            fingerprint_count,
            reclaimable_bytes_est,
            healthy,
        }
    }

    /// Evicts a specific temporary UGI Work's cached fingerprint/temporary data when popped out
    /// by `GlobalCacheManager`'s `ugi` Pop Queue.
    ///
    /// Strictly protects works referenced by history, favorites, downloads, or manual overrides;
    /// if a protected work somehow enters eviction, refuses deletion!
    pub fn evict_work_cache_entry(&self, work_id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let protected: Option<i32> = inner
            .conn
            .query_row(
                "SELECT protected FROM works WHERE work_id = ?1",
                params![work_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if protected == Some(1) {
            return false;
        }
        let Ok(tx) = inner.conn.transaction() else {
            return false;
        };
        // Remove evictable anchor fingerprint & temporary work links while preserving any protected galleries
        let _ = tx.execute(
            "DELETE FROM work_anchor_fingerprints WHERE work_id = ?1 AND protected = 0",
            params![work_id],
        );
        let _ = tx.execute(
            "DELETE FROM gallery_fingerprints WHERE protected = 0 AND (provider_id, native_id) IN (
                SELECT provider_id, native_id FROM galleries WHERE work_id = ?1 AND protected = 0
             )",
            params![work_id],
        );
        let _ = tx.execute(
            "DELETE FROM galleries WHERE work_id = ?1 AND protected = 0",
            params![work_id],
        );
        let _ = tx.execute(
            "DELETE FROM editions WHERE work_id = ?1 AND work_id NOT IN (SELECT DISTINCT work_id FROM galleries)",
            params![work_id],
        );
        let _ = tx.execute(
            "DELETE FROM works WHERE work_id = ?1 AND protected = 0 AND work_id NOT IN (SELECT DISTINCT work_id FROM galleries)",
            params![work_id],
        );
        if tx.commit().is_err() {
            return false;
        }
        let _ = inner
            .conn
            .execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA incremental_vacuum(64);");
        inner.mem_cache.retain(|_, v| v.work_id != work_id);
        true
    }

    /// Reclaims a batch of lowest-value temporary UGI data (expired pending links, outdated
    /// fingerprints, unreferenced URL fingerprints, and oldest non-protected works) when invoked
    /// by the Global Pop Out Scheduler under global cache pressure.
    pub fn evict_reclaimable_batch(&self, max_works: usize) -> Result<u64> {
        let before = self.disk_bytes();
        let cutoff = now().saturating_sub(PENDING_TTL_MS) as i64;
        {
            let mut inner = self.inner.lock().unwrap();
            let tx = inner
                .conn
                .transaction()
                .map_err(|e| error(500, e.to_string()))?;
            let _ = tx.execute("DELETE FROM pending_links WHERE created_at < ?1", params![cutoff]);
            let _ = tx.execute("DELETE FROM pending_links", []);
            // Outdated algorithm version fingerprints
            let _ = tx.execute(
                "DELETE FROM cover_url_fingerprints WHERE algo_version != ?1",
                params![FINGERPRINT_ALGO_VERSION as i64],
            );
            let _ = tx.execute(
                "DELETE FROM gallery_fingerprints WHERE protected = 0 AND algo_version != ?1",
                params![FINGERPRINT_ALGO_VERSION as i64],
            );
            // Oldest unreferenced cover URL fingerprints
            let _ = tx.execute(
                "DELETE FROM cover_url_fingerprints WHERE url_key IN (
                    SELECT url_key FROM cover_url_fingerprints ORDER BY last_accessed ASC LIMIT ?1
                 )",
                params![max_works.max(32) as i64],
            );
            // Oldest non-protected works (preserving all protected business identities!)
            let _ = tx.execute(
                "DELETE FROM work_anchor_fingerprints WHERE protected = 0 AND work_id IN (
                    SELECT work_id FROM works WHERE protected = 0 ORDER BY last_accessed ASC LIMIT ?1
                 )",
                params![max_works.max(16) as i64],
            );
            let _ = tx.execute(
                "DELETE FROM galleries WHERE protected = 0 AND work_id IN (
                    SELECT work_id FROM works WHERE protected = 0 ORDER BY last_accessed ASC LIMIT ?1
                 )",
                params![max_works.max(16) as i64],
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
            let _ = inner.conn.execute_batch(
                "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA incremental_vacuum(256);",
            );
            inner.mem_cache.clear();
            inner.mem_bytes = 0;
        }
        let after = self.disk_bytes();
        Ok(before.saturating_sub(after))
    }

    /// Clears all reclaimable UGI temporary data (pending links + non-protected works/galleries/fingerprints),
    /// strictly keeping protected history/favorite/download/manual identities and their Anchor Fingerprints intact.
    pub fn clear_reclaimable(&self) -> Result<UgiStats> {
        {
            let mut inner = self.inner.lock().unwrap();
            let tx = inner
                .conn
                .transaction()
                .map_err(|e| error(500, e.to_string()))?;
            let _ = tx.execute("DELETE FROM pending_links", []);
            let _ = tx.execute("DELETE FROM cover_url_fingerprints", []);
            let _ = tx.execute(
                "DELETE FROM gallery_fingerprints WHERE protected = 0 AND (provider_id, native_id) NOT IN (
                    SELECT provider_id, native_id FROM galleries WHERE protected = 1
                 )",
                [],
            );
            let _ = tx.execute(
                "DELETE FROM work_anchor_fingerprints WHERE protected = 0 AND work_id NOT IN (
                    SELECT work_id FROM works WHERE protected = 1
                 )",
                [],
            );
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
        self.orb_cache.clear();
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
