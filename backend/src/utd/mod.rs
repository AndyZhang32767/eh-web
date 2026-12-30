//! Native Rust SQLite client and lifecycle manager for the Universal Tag Database (UTD).
//!
//! - Uses bundled SQLite (`rusqlite`) with zero Python or external runtime dependencies.
//! - Queries UTD's unified `concept`, `alias`, and `native` (`eh` / `nh` / `ht` / `jm`) tables offline,
//!   including `reviewed`, `translation`, `source`, `semantic`, and `projected` evidence kinds.
//! - Downloads `manifest.json` + `utd.sqlite` from UTD GitHub Releases with streaming disk write,
//!   SHA-256 verification, `PRAGMA integrity_check`, atomic file swap, and rollback on failure.

use crate::{Result, error, now, read, save};
use futures_util::StreamExt;
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use unicode_normalization::UnicodeNormalization;

pub const UTD_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/AndyZhang32767/utd/releases/latest";
pub const UTD_LATEST_DOWNLOAD_BASE: &str =
    "https://github.com/AndyZhang32767/utd/releases/latest/download";
const MAX_MANIFEST_BYTES: usize = 512 * 1024;
const MAX_SQLITE_BYTES: usize = 256 * 1024 * 1024;

const FLAT_NS: &[&str] = &["female", "male", "other", "mixed", "location", "cosplayer"];

/// OpenCC Traditional-to-Simplified single-character folding table (matches UTD's `TSCharacters.txt`).
/// Stored deflate-compressed at build time (~22 KB vs ~104 KB raw) and inflated lazily on first use.
fn ts_fold_map() -> &'static HashMap<char, char> {
    static MAP: OnceLock<HashMap<char, char>> = OnceLock::new();
    MAP.get_or_init(|| {
        const PACKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ts_characters.bin"));
        let bytes = miniz_oxide::inflate::decompress_to_vec(PACKED)
            .expect("compressed ts_characters table");
        let raw = String::from_utf8(bytes).expect("utf-8 ts_characters table");
        let mut map = HashMap::with_capacity(5120);
        for line in raw.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('\t') {
                if let (Some(kc), Some(vc)) = (
                    k.chars().next(),
                    v.split_whitespace().next().and_then(|s| s.chars().next()),
                ) {
                    map.insert(kc, vc);
                }
            }
        }
        map
    })
}

/// NFKC + lowercase + collapsed ASCII whitespace normalization matching `utd.py:norm()`.
pub fn norm(s: &str) -> String {
    s.nfkc()
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Traditional-to-Simplified character folding matching `utd.py:fold()`.
pub fn fold(s: &str) -> String {
    let table = ts_fold_map();
    norm(s)
        .chars()
        .map(|c| table.get(&c).copied().unwrap_or(c))
        .collect()
}

pub fn normalize_namespace(ns: &str, _source: &str) -> String {
    let n = norm(ns);
    match n.as_str() {
        "language" | "l" | "lang" | "语言" | "語言" => "language".into(),
        "artist" | "a" | "author" | "作者" => "artist".into(),
        "parody" | "p" | "series" | "原作" | "works" => "parody".into(),
        "character" | "c" | "char" | "角色" | "actors" => "character".into(),
        "group" | "g" | "circle" | "社团" | "社團" => "group".into(),
        "cosplayer" | "cos" => "cosplayer".into(),
        "location" | "loc" | "地点" | "地點" => "location".into(),
        "female" | "f" | "女性" => "female".into(),
        "male" | "m" | "男性" => "male".into(),
        "mixed" | "x" => "mixed".into(),
        "other" | "o" | "misc" | "others" => "other".into(),
        "reclass" | "r" => "reclass".into(),
        "tag" | "tags" | "标签" | "標籤" => "tag".into(),
        _ => n,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvidenceKind {
    Reviewed,
    Translation,
    Source,
    Semantic,
    Projected,
    Candidate,
}

impl EvidenceKind {
    pub fn from_db(s: &str) -> Self {
        match s {
            "reviewed" => Self::Reviewed,
            "translation" => Self::Translation,
            "source" => Self::Source,
            "semantic" => Self::Semantic,
            "projected" => Self::Projected,
            _ => Self::Candidate,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reviewed => "reviewed",
            Self::Translation => "translation",
            Self::Source => "source",
            Self::Semantic => "semantic",
            Self::Projected => "projected",
            Self::Candidate => "candidate",
        }
    }

    pub fn priority(self) -> u8 {
        match self {
            Self::Reviewed => 0,
            Self::Translation => 1,
            Self::Source => 2,
            Self::Semantic => 3,
            Self::Projected => 4,
            Self::Candidate => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    Exact,
    Variant,
    Ambiguous,
    JmOnly,
    Unsupported,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTarget {
    pub namespace: String,
    pub name: String,
    pub kind: EvidenceKind,
    pub lossy: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JmEntry {
    pub namespace: String,
    pub name: String,
    pub translations: Vec<String>,
    pub sources: Vec<String>,
    pub ids: Vec<String>,
    pub kinds: Vec<EvidenceKind>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UtdConcept {
    pub id: String,
    pub namespace: String,
    pub en: String,
    pub cn: Option<String>,
    pub tw: Option<String>,
    pub ja: Option<String>,
    pub targets: Vec<NativeTarget>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UtdResolution {
    pub input: String,
    pub status: MatchKind,
    pub match_mode: Option<String>,
    pub concepts: Vec<UtdConcept>,
    pub jm_entries: Vec<JmEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FuzzyTerm {
    pub term: String,
    pub language: String,
    pub kind: EvidenceKind,
    pub namespace: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UtdMeta {
    pub version: String,
    pub release_tag: Option<String>,
    pub updated_at: u64,
    pub concepts: usize,
    #[serde(default)]
    pub native_terms: usize,
    #[serde(default)]
    pub native_counts: HashMap<String, usize>,
    pub sha256: String,
    pub source_url: Option<String>,
}

struct UtdState {
    conn: Option<Connection>,
    meta: Option<UtdMeta>,
    resolve_cache: HashMap<(String, String, String), UtdResolution>,
}

pub struct UtdService {
    dir: PathBuf,
    state: Mutex<UtdState>,
    update_lock: tokio::sync::Mutex<()>,
}

impl UtdService {
    pub fn open_dir(dir: PathBuf) -> Self {
        let svc = Self {
            dir,
            state: Mutex::new(UtdState {
                conn: None,
                meta: None,
                resolve_cache: HashMap::new(),
            }),
            update_lock: tokio::sync::Mutex::new(()),
        };
        let _ = svc.reload_from_disk();
        svc
    }

    pub fn db_path(&self) -> PathBuf {
        self.dir.join("utd.sqlite")
    }

    pub fn meta_path(&self) -> PathBuf {
        self.dir.join("utd_manifest.json")
    }

    pub fn is_loaded(&self) -> bool {
        self.state.lock().unwrap().conn.is_some()
    }

    pub fn meta(&self) -> Option<UtdMeta> {
        self.state.lock().unwrap().meta.clone()
    }

    pub fn status_json(&self) -> Value {
        let guard = self.state.lock().unwrap();
        let loaded = guard.conn.is_some();
        match &guard.meta {
            Some(m) => json!({
                "loaded": loaded,
                "source": "utd",
                "version": m.version,
                "releaseTag": m.release_tag,
                "updatedAt": m.updated_at,
                "count": m.concepts,
                "concepts": m.concepts,
                "nativeTerms": m.native_terms,
                "nativeCounts": m.native_counts,
                "sha256": m.sha256,
                "revision": m.version,
            }),
            None => json!({
                "loaded": loaded,
                "source": "utd",
                "version": null,
                "releaseTag": null,
                "updatedAt": null,
                "count": 0,
                "concepts": 0,
                "nativeTerms": 0,
                "nativeCounts": {},
                "sha256": null,
                "revision": null,
            }),
        }
    }

    /// Loads or reloads `utd.sqlite` from disk (verifying required tables).
    pub fn reload_from_disk(&self) -> Result<bool> {
        let path = self.db_path();
        if !path.is_file() {
            let mut guard = self.state.lock().unwrap();
            guard.conn = None;
            guard.meta = None;
            guard.resolve_cache.clear();
            return Ok(false);
        }
        let conn = open_and_verify_sqlite(&path, false)?;
        let concepts = count_table(&conn, "concept").unwrap_or(0);
        let (native_terms, native_counts) = count_native_sites(&conn).unwrap_or_default();
        let mut meta = read(&self.meta_path(), Value::Null)
            .ok()
            .and_then(|v| serde_json::from_value::<UtdMeta>(v).ok())
            .unwrap_or_else(|| UtdMeta {
                version: "local".into(),
                release_tag: None,
                updated_at: now(),
                concepts,
                native_terms,
                native_counts: native_counts.clone(),
                sha256: String::new(),
                source_url: None,
            });
        meta.concepts = concepts;
        meta.native_terms = native_terms;
        meta.native_counts = native_counts;

        let mut guard = self.state.lock().unwrap();
        guard.conn = Some(conn);
        guard.meta = Some(meta);
        guard.resolve_cache.clear();
        Ok(true)
    }

    /// Checks whether a newer UTD version is available at `manifest_base_url` (or GitHub Releases).
    pub async fn check_remote_version(
        &self,
        client: &reqwest::Client,
        base_url_override: Option<&str>,
    ) -> Result<Value> {
        let (release_tag, manifest_url, _sqlite_url) =
            resolve_release_urls(client, base_url_override).await?;
        let manifest = fetch_manifest(client, &manifest_url).await?;
        let remote_version = manifest["version"].as_str().unwrap_or("").to_owned();
        let remote_sha = manifest["files"]["utd.sqlite"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase();
        let remote_concepts = manifest["concepts"].as_u64().unwrap_or(0);
        let local_meta = self.meta();
        let update_available = match &local_meta {
            None => true,
            Some(m) => {
                m.version != remote_version
                    || (!remote_sha.is_empty() && !m.sha256.is_empty() && m.sha256 != remote_sha)
            }
        };
        Ok(json!({
            "localVersion": local_meta.as_ref().map(|m| &m.version),
            "remoteVersion": remote_version,
            "releaseTag": release_tag,
            "remoteConcepts": remote_concepts,
            "remoteSha256": remote_sha,
            "updateAvailable": update_available,
        }))
    }

    /// Downloads `manifest.json` + `utd.sqlite`, verifies SHA-256 and SQLite integrity,
    /// atomically replaces the active DB, and rolls back automatically on any error.
    pub async fn download_and_install(
        &self,
        client: &reqwest::Client,
        base_url_override: Option<&str>,
    ) -> Result<Value> {
        let _guard = self
            .update_lock
            .try_lock()
            .map_err(|_| error(409, "UTD 词库正在更新，请稍后重试"))?;
        fs::create_dir_all(&self.dir)?;

        let (release_tag, manifest_url, sqlite_url) =
            resolve_release_urls(client, base_url_override).await?;
        let manifest = fetch_manifest(client, &manifest_url).await?;
        let expected_sha = manifest["files"]["utd.sqlite"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if expected_sha.len() != 64 {
            return Err(error(502, "UTD manifest.json 缺少有效的 utd.sqlite SHA-256 校验值"));
        }
        let version = manifest["version"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("unknown")
            .to_owned();

        // Stream utd.sqlite to an isolated staging file while hashing.
        let stage_path = self
            .dir
            .join(format!(".utd-stage-{}.sqlite", uuid::Uuid::new_v4().simple()));
        let download_res = stream_download_and_hash(client, &sqlite_url, &stage_path).await;
        let actual_sha = match download_res {
            Ok(sha) => sha,
            Err(e) => {
                let _ = fs::remove_file(&stage_path);
                return Err(e);
            }
        };

        if actual_sha != expected_sha {
            let _ = fs::remove_file(&stage_path);
            return Err(error(
                502,
                format!(
                    "UTD 数据库 SHA-256 校验失败（期望 {}，实际 {}）",
                    &expected_sha[..12],
                    &actual_sha[..12]
                ),
            ));
        }

        // Verify SQLite integrity & schema on the staging file BEFORE touching live DB.
        let (concepts, native_terms, native_counts) = match open_and_verify_sqlite(&stage_path, true)
        {
            Ok(conn) => {
                let c = count_table(&conn, "concept").unwrap_or(0);
                let (nt, nc) = count_native_sites(&conn).unwrap_or_default();
                drop(conn);
                if c == 0 {
                    let _ = fs::remove_file(&stage_path);
                    return Err(error(502, "UTD 数据库概念表为空，已拒绝替换"));
                }
                (c, nt, nc)
            }
            Err(e) => {
                let _ = fs::remove_file(&stage_path);
                return Err(e);
            }
        };

        let meta = UtdMeta {
            version,
            release_tag: Some(release_tag),
            updated_at: now(),
            concepts,
            native_terms,
            native_counts,
            sha256: actual_sha,
            source_url: Some(sqlite_url),
        };

        self.install_verified_staging(&stage_path, meta)?;
        Ok(self.status_json())
    }

    /// Atomically swaps a verified staging SQLite file into `utd.sqlite` with `.bak` rollback.
    pub fn install_verified_staging(&self, stage_path: &Path, meta: UtdMeta) -> Result<()> {
        let live_path = self.db_path();
        let bak_path = self.dir.join("utd.sqlite.bak");

        // Close active SQLite handle so Windows allows atomic rename/replacement.
        let mut guard = self.state.lock().unwrap();
        let prev_meta = guard.meta.take();
        guard.conn = None;

        let had_live = live_path.is_file();
        if had_live {
            let _ = fs::remove_file(&bak_path);
            if let Err(e) = fs::rename(&live_path, &bak_path) {
                // Reopen previous DB on failure
                if let Ok(conn) = open_and_verify_sqlite(&live_path, false) {
                    guard.conn = Some(conn);
                    guard.meta = prev_meta;
                }
                let _ = fs::remove_file(stage_path);
                return Err(error(500, format!("备份旧版 UTD 数据库失败：{e}")));
            }
        }

        let swap_result = (|| -> Result<Connection> {
            fs::rename(stage_path, &live_path)
                .map_err(|e| error(500, format!("替换 UTD 数据库失败：{e}")))?;
            let conn = open_and_verify_sqlite(&live_path, false)?;
            save(&self.meta_path(), &serde_json::to_value(&meta).unwrap())?;
            Ok(conn)
        })();

        match swap_result {
            Ok(conn) => {
                let _ = fs::remove_file(&bak_path);
                guard.conn = Some(conn);
                guard.meta = Some(meta);
                guard.resolve_cache.clear();
                Ok(())
            }
            Err(e) => {
                // Rollback to previous working database!
                let _ = fs::remove_file(&live_path);
                let _ = fs::remove_file(stage_path);
                if had_live && bak_path.is_file() {
                    let _ = fs::rename(&bak_path, &live_path);
                    if let Ok(conn) = open_and_verify_sqlite(&live_path, false) {
                        guard.conn = Some(conn);
                        guard.meta = prev_meta;
                    }
                }
                Err(e)
            }
        }
    }

    // ---------- Query APIs ----------

    /// Resolves any multilingual tag/alias/native label into UTD concepts and target mappings.
    pub fn resolve(&self, source_site: &str, target_site: &str, text: &str) -> UtdResolution {
        let src = if source_site == "ex" { "eh" } else { source_site };
        let dst = if target_site == "ex" { "eh" } else { target_site };
        let trimmed = text.trim();
        let (raw_ns, raw_val) = match trimmed.split_once(':') {
            Some((n, v)) if !n.is_empty() && !n.contains('"') => (n, v),
            _ => ("", trimmed),
        };
        let ns = if raw_ns.is_empty() {
            String::new()
        } else {
            normalize_namespace(raw_ns, src)
        };
        let value = raw_val
            .trim()
            .trim_matches('"')
            .trim_end_matches('$')
            .trim()
            .to_owned();
        if value.is_empty() {
            return UtdResolution {
                input: text.to_owned(),
                status: MatchKind::Unknown,
                match_mode: None,
                concepts: Vec::new(),
                jm_entries: Vec::new(),
            };
        }

        let cache_key = (
            src.to_owned(),
            dst.to_owned(),
            trimmed.to_ascii_lowercase(),
        );
        let mut guard = self.state.lock().unwrap();
        if let Some(hit) = guard.resolve_cache.get(&cache_key) {
            return hit.clone();
        }
        let Some(conn) = guard.conn.as_ref() else {
            return UtdResolution {
                input: text.to_owned(),
                status: MatchKind::Unknown,
                match_mode: None,
                concepts: Vec::new(),
                jm_entries: Vec::new(),
            };
        };

        let norm_val = norm(&value);
        let folded_val = fold(&value);

        let filter_ns = |ids: BTreeSet<String>| -> BTreeSet<String> {
            if ns.is_empty() {
                return ids;
            }
            ids.into_iter()
                .filter(|uid| {
                    let c_ns = uid.split(':').next().unwrap_or("");
                    if ns == "tag" {
                        FLAT_NS.contains(&c_ns)
                            && !(src == "ht" && matches!(c_ns, "male" | "female"))
                    } else {
                        c_ns == ns
                    }
                })
                .collect()
        };

        let mut matches: BTreeSet<String> = BTreeSet::new();
        let mut mode = "exact";

        // 1. Direct native lookup when source is known (works with or without explicit namespace,
        //    so bare native spellings like JM tags resolve directly through `native`).
        if src != "auto" {
            if !ns.is_empty() {
                matches = query_ids(
                    conn,
                    "SELECT DISTINCT id FROM native WHERE site = ?1 AND ns = ?2 AND (name = ?3 OR lower(name) = ?4)",
                    params![src, &ns, &value, &norm_val],
                );
            } else {
                matches = query_ids(
                    conn,
                    "SELECT DISTINCT id FROM native WHERE site = ?1 AND (name = ?2 OR lower(name) = ?3)",
                    params![src, &value, &norm_val],
                );
            }
        }

        // 2. Direct concept ID lookup (e.g., `female:big breasts` or `artist:foo`)
        if matches.is_empty() && !ns.is_empty() {
            let cid = format!("{ns}:{norm_val}");
            matches = query_ids(conn, "SELECT id FROM concept WHERE id = ?1", params![&cid]);
        }

        // 3. Exact alias.term match
        if matches.is_empty() {
            let found = query_ids(
                conn,
                "SELECT DISTINCT id FROM alias WHERE term = ?1",
                params![&norm_val],
            );
            matches = filter_ns(found);
        }

        // 4. Folded Simplified/Traditional variant match (alias.folded)
        if matches.is_empty() {
            let found = query_ids(
                conn,
                "SELECT DISTINCT id FROM alias WHERE folded = ?1",
                params![&folded_val],
            );
            matches = filter_ns(found);
            if !matches.is_empty() {
                mode = "variant";
            }
        }

        // 5. Fallback cross-site native lookup when `source == "auto"` (catches observed native
        //    spellings such as JM tags/authors that exist in `native` without an exact alias row).
        if matches.is_empty() && src == "auto" {
            let found = if !ns.is_empty() {
                query_ids(
                    conn,
                    "SELECT DISTINCT id FROM native WHERE ns = ?1 AND (name = ?2 OR lower(name) = ?3)",
                    params![&ns, &value, &norm_val],
                )
            } else {
                query_ids(
                    conn,
                    "SELECT DISTINCT id FROM native WHERE name = ?1 OR lower(name) = ?2",
                    params![&value, &norm_val],
                )
            };
            matches = filter_ns(found);
        }

        // 6. Build concepts + target mappings uniformly from `native` (preserving evidence kinds & lossy flags)
        let mut concepts = Vec::with_capacity(matches.len());
        for uid in &matches {
            if let Some(concept) = load_concept_with_targets(conn, uid, dst) {
                concepts.push(concept);
            }
        }

        let status = if matches.is_empty() {
            MatchKind::Unknown
        } else if matches.len() > 1 {
            MatchKind::Ambiguous
        } else if concepts.first().is_some_and(|c| c.targets.is_empty()) {
            MatchKind::Unsupported
        } else if mode == "variant" {
            MatchKind::Variant
        } else {
            MatchKind::Exact
        };

        let result = UtdResolution {
            input: text.to_owned(),
            status,
            match_mode: (!matches.is_empty()).then(|| mode.to_owned()),
            concepts,
            jm_entries: Vec::new(),
        };
        if guard.resolve_cache.len() >= 4096 {
            guard.resolve_cache.clear();
        }
        guard.resolve_cache.insert(cache_key, result.clone());
        result
    }

    /// Extracts prioritized, deduplicated keyword search terms for `fuzzy` mode.
    ///
    /// Priority order:
    /// 1. Bound site native terms (`reviewed` > `translation` > `projected` from `jm_term` / `native`).
    /// 2. Namespace-aware multilingual labels (default policy or plugin-provided overrides):
    ///    - `female` / `male` / `other`: `zh-CN`
    ///    - `artist`: `ja` (falling back to `en` original key)
    ///    - `character` / `parody`: `zh-CN` & `zh-TW`
    /// 3. Additional concept labels / original tag as `candidate` fallback.
    pub fn extract_fuzzy_terms(
        &self,
        res: &UtdResolution,
        lang_prefs: &HashMap<String, Vec<String>>,
        max_terms: usize,
    ) -> Vec<FuzzyTerm> {
        let cap = max_terms.clamp(1, 16);
        let mut out: Vec<FuzzyTerm> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        let mut push_term = |out: &mut Vec<FuzzyTerm>, term: &str, language: &str, kind: EvidenceKind, ns: &str| {
            let cleaned = sanitize_fuzzy_term(term);
            let trimmed = cleaned.trim();
            if trimmed.is_empty() || out.len() >= cap {
                return;
            }
            let key = norm(trimmed);
            if seen.insert(key) {
                out.push(FuzzyTerm {
                    term: trimmed.to_owned(),
                    language: language.to_owned(),
                    kind,
                    namespace: ns.to_owned(),
                });
            }
        };

        // 1. Bound JM native entries first (reviewed / translation before projected)
        let mut jm_ranked: Vec<(&JmEntry, EvidenceKind)> = res
            .jm_entries
            .iter()
            .map(|e| {
                let best = e
                    .kinds
                    .iter()
                    .copied()
                    .min_by_key(|k| k.priority())
                    .unwrap_or(EvidenceKind::Projected);
                (e, best)
            })
            .collect();
        jm_ranked.sort_by_key(|(_, k)| k.priority());
        for (entry, kind) in jm_ranked {
            push_term(&mut out, &entry.name, "native", kind, &entry.namespace);
        }

        // 2. Also inspect concept targets (if already resolved against a native site like `jm`)
        for c in &res.concepts {
            let mut targets = c.targets.clone();
            targets.sort_by_key(|t| t.kind.priority());
            for t in targets {
                if t.kind != EvidenceKind::Candidate {
                    push_term(&mut out, &t.name, "native", t.kind, &c.namespace);
                }
            }
        }

        // 3. Namespace-aware multilingual terms from resolved concepts
        for c in &res.concepts {
            let mut matched_for_concept = c.targets.iter().any(|t| t.kind != EvidenceKind::Candidate)
                || res.jm_entries.iter().any(|e| e.ids.contains(&c.id));
            let langs = preferred_languages_for_namespace(&c.namespace, lang_prefs);
            for lang in langs {
                match lang.as_str() {
                    "zh-CN" | "cn" => {
                        if let Some(ref cn) = c.cn {
                            matched_for_concept = true;
                            push_term(&mut out, cn, "zh-CN", EvidenceKind::Translation, &c.namespace);
                        }
                    }
                    "zh-TW" | "tw" => {
                        if let Some(ref tw) = c.tw {
                            matched_for_concept = true;
                            push_term(&mut out, tw, "zh-TW", EvidenceKind::Translation, &c.namespace);
                        }
                    }
                    "ja" | "jp" => {
                        if let Some(ref ja) = c.ja {
                            matched_for_concept = true;
                            push_term(&mut out, ja, "ja", EvidenceKind::Projected, &c.namespace);
                        }
                    }
                    "en" => {
                        matched_for_concept = true;
                        push_term(&mut out, &c.en, "en", EvidenceKind::Source, &c.namespace);
                    }
                    _ => {}
                }
            }
            // Fallback: original English key as candidate ONLY when this concept produced
            // no bound native term and no preferred-language label at all.
            if !matched_for_concept && !c.en.is_empty() {
                push_term(&mut out, &c.en, "en", EvidenceKind::Candidate, &c.namespace);
            }
        }

        out
    }

    /// Fast indexed autocomplete suggestions across EN, zh-CN, zh-TW, and JA aliases.
    pub fn suggest(&self, query: &str, ui_lang: &str, limit: usize) -> Vec<Value> {
        let guard = self.state.lock().unwrap();
        let Some(conn) = guard.conn.as_ref() else {
            return Vec::new();
        };
        let cleaned = query.replace('"', "");
        let cleaned = cleaned.trim().trim_end_matches('$').trim();
        if cleaned.is_empty() || cleaned.encode_utf16().count() > 200 {
            return Vec::new();
        }
        let (raw_ns, raw_val) = match cleaned.split_once(':') {
            Some((n, v)) if !n.is_empty() => (normalize_namespace(n, "auto"), v),
            _ => (String::new(), cleaned),
        };
        let folded_q = fold(raw_val);
        let norm_q = norm(raw_val);
        if folded_q.is_empty() {
            return Vec::new();
        }

        let like_prefix = format!("{folded_q}%");
        let like_contains = format!("%{folded_q}%");
        let cap = limit.clamp(1, 24);
        let mut seen = HashSet::new();
        let mut results = Vec::new();

        let sql_exact = "SELECT DISTINCT c.id, c.ns, c.en, c.cn, c.tw
             FROM alias a JOIN concept c ON c.id = a.id
             WHERE (a.term = ?1 OR a.folded = ?2)
               AND (?3 = '' OR c.ns = ?3)
             LIMIT ?4";
        let sql_prefix = "SELECT DISTINCT c.id, c.ns, c.en, c.cn, c.tw
             FROM alias a JOIN concept c ON c.id = a.id
             WHERE a.folded LIKE ?1
               AND (?2 = '' OR c.ns = ?2)
             LIMIT ?3";
        let sql_contains = "SELECT DISTINCT c.id, c.ns, c.en, c.cn, c.tw
             FROM alias a JOIN concept c ON c.id = a.id
             WHERE a.folded LIKE ?1
               AND (?2 = '' OR c.ns = ?2)
             LIMIT ?3";

        let mut collect_rows = |results: &mut Vec<Value>, rows: Vec<(String, String, String, Option<String>, Option<String>)>| {
            for (id, ns, en, cn, tw) in rows {
                if results.len() >= cap || !seen.insert(id.clone()) {
                    continue;
                }
                let display = pick_display_label(ui_lang, &en, cn.as_deref(), tw.as_deref());
                let query_str = if en.contains(' ') {
                    format!("{ns}:\"{en}$\"")
                } else {
                    format!("{id}$")
                };
                results.push(json!({
                    "key": id,
                    "conceptId": id,
                    "translation": display,
                    "query": query_str,
                }));
            }
        };

        if let Ok(mut stmt) = conn.prepare(sql_exact) {
            if let Ok(iter) = stmt.query_map(params![&norm_q, &folded_q, &raw_ns, cap as i64], row_concept_tuple) {
                collect_rows(&mut results, iter.flatten().collect());
            }
        }
        if results.len() < cap {
            if let Ok(mut stmt) = conn.prepare(sql_prefix) {
                if let Ok(iter) = stmt.query_map(params![&like_prefix, &raw_ns, (cap * 2) as i64], row_concept_tuple) {
                    collect_rows(&mut results, iter.flatten().collect());
                }
            }
        }
        if results.len() < cap && folded_q.chars().count() >= 2 {
            if let Ok(mut stmt) = conn.prepare(sql_contains) {
                if let Ok(iter) = stmt.query_map(params![&like_contains, &raw_ns, (cap * 2) as i64], row_concept_tuple) {
                    collect_rows(&mut results, iter.flatten().collect());
                }
            }
        }

        results
    }

    /// Translates a tag `(ns, name)` into the requested UI language (`zh-CN`, `zh-TW`, `en`).
    pub fn translate_tag(&self, site: &str, ns: &str, name: &str, ui_lang: &str) -> Option<String> {
        let guard = self.state.lock().unwrap();
        let conn = guard.conn.as_ref()?;
        let norm_name = norm(name);
        let norm_ns = normalize_namespace(ns, site);

        // 1. Direct concept lookup by `ns:name`
        if !norm_ns.is_empty() && norm_ns != "tag" {
            let cid = format!("{norm_ns}:{norm_name}");
            if let Ok((en, cn, tw)) = conn.query_row(
                "SELECT en, cn, tw FROM concept WHERE id = ?1",
                params![&cid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)),
            ) {
                let label = pick_display_label(ui_lang, &en, cn.as_deref(), tw.as_deref());
                if !label.is_empty() && label != en {
                    return Some(label);
                }
            }
        }

        // 2. Native reverse lookup for sites with flattened namespaces (NH `tag`, HT `tag`, JM `tag`, etc.)
        let site_key = if site == "ex" { "eh" } else { site };
        if let Ok((en, cn, tw)) = conn.query_row(
            "SELECT c.en, c.cn, c.tw FROM native n JOIN concept c ON c.id = n.id
             WHERE n.site = ?1 AND n.ns = ?2 AND lower(n.name) = ?3
             ORDER BY CASE n.kind WHEN 'reviewed' THEN 0 WHEN 'translation' THEN 1 WHEN 'source' THEN 2 WHEN 'semantic' THEN 3 WHEN 'projected' THEN 4 ELSE 5 END
             LIMIT 1",
            params![site_key, &norm_ns, &norm_name],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)),
        ) {
            let label = pick_display_label(ui_lang, &en, cn.as_deref(), tw.as_deref());
            if !label.is_empty() {
                return Some(label);
            }
        }

        None
    }

    /// Looks up the first matching canonical EH namespace for an untyped tag name.
    pub fn find_untyped_tag_namespace(&self, name: &str) -> Option<String> {
        let guard = self.state.lock().unwrap();
        let conn = guard.conn.as_ref()?;
        let norm_name = norm(name);
        conn.query_row(
            "SELECT ns FROM concept
             WHERE lower(en) = ?1
               AND ns IN ('female','male','mixed','other','cosplayer','location')
             ORDER BY CASE ns WHEN 'female' THEN 0 WHEN 'male' THEN 1 WHEN 'mixed' THEN 2 WHEN 'other' THEN 3 WHEN 'cosplayer' THEN 4 ELSE 5 END
             LIMIT 1",
            params![&norm_name],
            |r| r.get::<_, String>(0),
        )
        .ok()
    }

    /// Generic plugin-facing lookup: resolves a batch of EH-format tokens against `utd.sqlite`'s
    /// `native` table for the caller's declared site key (`shortName.to_lowercase()` / `id`).
    /// Keeps all target-site syntax formatting, operator logic, and fallback rules inside each plugin.
    pub fn resolve_eh_terms_for_site(&self, target_site: &str, terms: &[String]) -> Value {
        let target = target_site.trim().to_ascii_lowercase();
        let loaded = self.is_loaded();
        let mut results = Vec::with_capacity(terms.len());
        for raw in terms {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut rest = trimmed;
            let mut operator = "and";
            let mut weak = false;
            loop {
                if let Some(r) = rest.strip_prefix('~') {
                    operator = "or";
                    rest = r;
                } else if let Some(r) = rest.strip_prefix('-') {
                    operator = "exclude";
                    rest = r;
                } else if let Some(r) = rest.strip_prefix('+') {
                    rest = r;
                } else {
                    break;
                }
            }
            if let Some(r) = rest.strip_prefix("weak:") {
                weak = true;
                rest = r;
            }
            let exact = rest.ends_with('$');
            let stripped = rest.replace('"', "");
            let stripped = stripped.trim().trim_end_matches('$').trim();
            let (ns_opt, value) = match stripped.split_once(':') {
                Some((ns, val)) if !ns.trim().is_empty() && !val.trim().is_empty() => {
                    (Some(normalize_namespace(ns, "eh")), val.trim().to_owned())
                }
                _ => (None, stripped.to_owned()),
            };
            let lookup_input = match &ns_opt {
                Some(ns) => format!("{ns}:{value}"),
                None => value.clone(),
            };
            let source_hint = if ns_opt.is_some() { "eh" } else { "auto" };
            let res = if loaded && !target.is_empty() && !value.is_empty() {
                self.resolve(source_hint, &target, &lookup_input)
            } else {
                UtdResolution {
                    input: lookup_input.clone(),
                    status: MatchKind::Unknown,
                    match_mode: None,
                    concepts: Vec::new(),
                    jm_entries: Vec::new(),
                }
            };
            let mut concept_ids = Vec::new();
            let mut targets = Vec::new();
            let mut seen_targets = HashSet::new();
            let mut first_en: Option<String> = None;
            let mut first_cn: Option<String> = None;
            let mut first_tw: Option<String> = None;
            for c in &res.concepts {
                concept_ids.push(c.id.clone());
                if first_en.is_none() && !c.en.is_empty() {
                    first_en = Some(c.en.clone());
                }
                if first_cn.is_none() && c.cn.as_deref().is_some_and(|s| !s.is_empty()) {
                    first_cn = c.cn.clone();
                }
                if first_tw.is_none() && c.tw.as_deref().is_some_and(|s| !s.is_empty()) {
                    first_tw = c.tw.clone();
                }
                for t in &c.targets {
                    let key = (t.namespace.to_lowercase(), t.name.to_lowercase());
                    if seen_targets.insert(key) {
                        targets.push(json!({
                            "ns": t.namespace,
                            "name": t.name,
                            "evidence": t.kind.as_str(),
                            "priority": t.kind.priority(),
                        }));
                    }
                }
            }
            results.push(json!({
                "raw": trimmed,
                "operator": operator,
                "weak": weak,
                "ns": ns_opt,
                "name": value,
                "exact": exact,
                "matched": !res.concepts.is_empty(),
                "status": res.status,
                "conceptIds": concept_ids,
                "en": first_en,
                "cn": first_cn,
                "tw": first_tw,
                "targets": targets,
            }));
        }
        Value::Array(results)
    }

    /// Tokenizes a canonical EH query string and resolves each token against `native(site = target_site)`.
    pub fn resolve_eh_query_for_site(&self, target_site: &str, eh_query: &str) -> Value {
        let terms: Vec<String> = crate::token_regex()
            .find_iter(eh_query)
            .map(|m| m.as_str().to_owned())
            .collect();
        self.resolve_eh_terms_for_site(target_site, &terms)
    }
}

/// Strips emoji, variation selectors, ZWJ, tabs/control characters, and ASCII/CJK/fullwidth
/// punctuation from tag translations (e.g. `精灵🧝‍♀️`, `眼镜👓`, `黑丝（过膝）\t🖤！`)
/// so fuzzy site search (such as JM `+<TRANSLATION>`) never fails on decorative symbols!
pub fn sanitize_fuzzy_term(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for c in raw.chars() {
        let cp = c as u32;
        // Skip tabs, newlines, and other control chars
        if c == '\t' || c.is_control() {
            continue;
        }
        // Skip ZWJ, variation selectors, combining enclosing keycap, and emoji/symbol blocks
        if matches!(
            cp,
            0x200D
                | 0xFE0E..=0xFE0F
                | 0x20E3
                | 0x2300..=0x23FF
                | 0x2600..=0x27BF
                | 0x2B00..=0x2BFF
                | 0x1F000..=0x1FAFF
        ) {
            continue;
        }
        // Skip ASCII, Latin-1 symbol/punctuation, General Punctuation, CJK & fullwidth punctuation
        if c.is_ascii_punctuation()
            || matches!(
                cp,
                0x00A1..=0x00BF
                    | 0x2000..=0x206F
                    | 0x3000..=0x303F
                    | 0xFE10..=0xFE1F
                    | 0xFE30..=0xFE6F
                    | 0xFF01..=0xFF0F
                    | 0xFF1A..=0xFF20
                    | 0xFF3B..=0xFF40
                    | 0xFF5B..=0xFF65
            )
        {
            continue;
        }
        if c.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        out.push(c);
        prev_space = false;
    }
    out.trim().to_owned()
}

pub fn default_fuzzy_language_prefs(ns: &str) -> Vec<String> {
    match ns {
        "female" | "male" | "other" | "mixed" | "location" | "cosplayer" => {
            vec!["zh-CN".into()]
        }
        "artist" => vec!["ja".into(), "en".into()],
        "character" | "parody" => vec!["zh-CN".into(), "zh-TW".into()],
        "language" => vec!["zh-CN".into(), "en".into()],
        _ => vec!["zh-CN".into(), "zh-TW".into(), "en".into()],
    }
}

fn preferred_languages_for_namespace(
    ns: &str,
    overrides: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    if let Some(custom) = overrides.get(ns)
        && !custom.is_empty()
    {
        return custom.clone();
    }
    default_fuzzy_language_prefs(ns)
}

fn pick_display_label(ui_lang: &str, en: &str, cn: Option<&str>, tw: Option<&str>) -> String {
    match ui_lang {
        "en" => en.to_owned(),
        "zh-TW" => tw
            .filter(|s| !s.is_empty())
            .or_else(|| cn.filter(|s| !s.is_empty()))
            .unwrap_or(en)
            .to_owned(),
        _ => cn
            .filter(|s| !s.is_empty())
            .or_else(|| tw.filter(|s| !s.is_empty()))
            .unwrap_or(en)
            .to_owned(),
    }
}

fn row_concept_tuple(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, Option<String>, Option<String>)> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
    ))
}

fn query_ids<P: rusqlite::Params>(conn: &Connection, sql: &str, params: P) -> BTreeSet<String> {
    let Ok(mut stmt) = conn.prepare(sql) else {
        return BTreeSet::new();
    };
    let Ok(rows) = stmt.query_map(params, |r| r.get::<_, String>(0)) else {
        return BTreeSet::new();
    };
    rows.flatten().collect()
}

fn load_concept_with_targets(
    conn: &Connection,
    uid: &str,
    target_site: &str,
) -> Option<UtdConcept> {
    let (ns, en, cn, tw): (String, String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT ns, en, cn, tw FROM concept WHERE id = ?1",
            params![uid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .ok()?;

    // Look up Japanese alias if present (e.g. EhPanda ja.json entries stored in `alias`).
    let ja: Option<String> = conn
        .query_row(
            "SELECT original FROM alias WHERE id = ?1 AND source LIKE '%ja%' LIMIT 1",
            params![uid],
            |r| r.get::<_, String>(0),
        )
        .ok();

    let mut targets = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT ns, name, kind FROM native WHERE site = ?1 AND id = ?2
         ORDER BY CASE kind WHEN 'reviewed' THEN 0 WHEN 'translation' THEN 1 WHEN 'source' THEN 2 WHEN 'semantic' THEN 3 WHEN 'projected' THEN 4 ELSE 5 END, ns, name",
    ) {
        if let Ok(rows) = stmt.query_map(params![target_site, uid], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for (t_ns, t_name, t_kind) in rows.flatten() {
                let distinct_ids: i64 = conn
                    .query_row(
                        "SELECT count(DISTINCT id) FROM native WHERE site = ?1 AND ns = ?2 AND name = ?3",
                        params![target_site, &t_ns, &t_name],
                        |r| r.get(0),
                    )
                    .unwrap_or(1);
                targets.push(NativeTarget {
                    namespace: t_ns,
                    name: t_name,
                    kind: EvidenceKind::from_db(&t_kind),
                    lossy: distinct_ids > 1,
                });
            }
        }
    }

    Some(UtdConcept {
        id: uid.to_owned(),
        namespace: ns,
        en,
        cn,
        tw,
        ja,
        targets,
    })
}

fn table_exists(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![table],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        > 0
}

fn open_and_verify_sqlite(path: &Path, full_integrity: bool) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| error(502, format!("无法打开 UTD SQLite 数据库：{e}")))?;

    if full_integrity {
        let check: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(|e| error(502, format!("UTD 数据库完整性检查失败：{e}")))?;
        if check != "ok" {
            return Err(error(502, format!("UTD 数据库损坏：{check}")));
        }
    }

    // Unified core tables required by UTD (`concept`, `alias`, `native` covering eh/nh/ht/jm).
    for table in ["concept", "alias", "native"] {
        if !table_exists(&conn, table) {
            return Err(error(502, format!("UTD 数据库缺少必要数据表：{table}")));
        }
    }

    Ok(conn)
}

fn count_table(conn: &Connection, table: &str) -> rusqlite::Result<usize> {
    let count: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
    Ok(count.max(0) as usize)
}

fn count_native_sites(conn: &Connection) -> rusqlite::Result<(usize, HashMap<String, usize>)> {
    let mut stmt = conn.prepare(
        "SELECT site, COUNT(*) FROM (SELECT DISTINCT site, ns, name FROM native) GROUP BY site",
    )?;
    let mut map = HashMap::new();
    let mut total = 0usize;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    for row in rows.flatten() {
        let count = row.1.max(0) as usize;
        total += count;
        map.insert(row.0, count);
    }
    Ok((total, map))
}

async fn resolve_release_urls(
    client: &reqwest::Client,
    base_url_override: Option<&str>,
) -> Result<(String, String, String)> {
    if let Some(base) = base_url_override.filter(|s| !s.trim().is_empty()) {
        let trimmed = base.trim_end_matches('/');
        return Ok((
            "custom".into(),
            format!("{trimmed}/manifest.json"),
            format!("{trimmed}/utd.sqlite"),
        ));
    }
    if let Ok(env_base) = std::env::var("EH_UTD_BASE_URL")
        && !env_base.trim().is_empty()
    {
        let trimmed = env_base.trim_end_matches('/');
        return Ok((
            "custom".into(),
            format!("{trimmed}/manifest.json"),
            format!("{trimmed}/utd.sqlite"),
        ));
    }

    // Try GitHub Releases API first to get exact tag name & asset URLs; fall back to /latest/download.
    if let Ok(resp) = client
        .get(UTD_LATEST_RELEASE_API)
        .header("User-Agent", concat!("EH-Web/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        && resp.status().is_success()
        && let Ok(doc) = resp.json::<Value>().await
    {
        let tag = doc["tag_name"].as_str().unwrap_or("latest").to_owned();
        let mut manifest_url = None;
        let mut sqlite_url = None;
        for asset in doc["assets"].as_array().into_iter().flatten() {
            match asset["name"].as_str() {
                Some("manifest.json") => {
                    manifest_url = asset["browser_download_url"].as_str().map(ToOwned::to_owned);
                }
                Some("utd.sqlite") => {
                    sqlite_url = asset["browser_download_url"].as_str().map(ToOwned::to_owned);
                }
                _ => {}
            }
        }
        if let (Some(m), Some(s)) = (manifest_url, sqlite_url) {
            return Ok((tag, m, s));
        }
    }

    Ok((
        "latest".into(),
        format!("{UTD_LATEST_DOWNLOAD_BASE}/manifest.json"),
        format!("{UTD_LATEST_DOWNLOAD_BASE}/utd.sqlite"),
    ))
}

async fn fetch_manifest(client: &reqwest::Client, url: &str) -> Result<Value> {
    let reply = client
        .get(url)
        .header("User-Agent", concat!("EH-Web/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await?;
    if !reply.status().is_success() {
        return Err(error(
            reply.status().as_u16(),
            format!("获取 UTD manifest.json 失败：HTTP {}", reply.status()),
        ));
    }
    let bytes = crate::providers::eh::client::bounded(reply, MAX_MANIFEST_BYTES).await?;
    serde_json::from_slice(&bytes)
        .map_err(|e| error(502, format!("解析 UTD manifest.json 失败：{e}")))
}

async fn stream_download_and_hash(
    client: &reqwest::Client,
    url: &str,
    dst: &Path,
) -> Result<String> {
    let reply = client
        .get(url)
        .header("User-Agent", concat!("EH-Web/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(300))
        .send()
        .await?;
    if !reply.status().is_success() {
        return Err(error(
            reply.status().as_u16(),
            format!("下载 UTD utd.sqlite 失败：HTTP {}", reply.status()),
        ));
    }
    let mut file = fs::File::create(dst)?;
    let mut hasher = Sha256::new();
    let mut total = 0usize;
    let mut stream = reply.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let data = chunk?;
        total += data.len();
        if total > MAX_SQLITE_BYTES {
            return Err(error(502, "UTD 数据库体积超出允许上限"));
        }
        hasher.update(&data);
        file.write_all(&data)?;
    }
    file.flush()?;
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_native_only_utd(dir: &Path) -> UtdService {
        let db_path = dir.join("utd.sqlite");
        let conn = Connection::open(&db_path).expect("create test utd.sqlite");
        conn.execute_batch(
            "CREATE TABLE concept(id TEXT PRIMARY KEY, ns TEXT, en TEXT, cn TEXT, tw TEXT);
             CREATE TABLE alias(term TEXT, folded TEXT, id TEXT, source TEXT, original TEXT);
             CREATE TABLE native(site TEXT, ns TEXT, name TEXT, id TEXT, kind TEXT);
             CREATE INDEX lookup ON alias(term);
             CREATE INDEX simplified ON alias(folded);
             CREATE INDEX reverse_map ON native(site, ns, name);
             CREATE INDEX forward_map ON native(id, site);

             INSERT INTO concept VALUES ('parody:ryuuou no oshigoto', 'parody', 'ryuuou no oshigoto', '龙王的工作！', '龍王的工作！');
             INSERT INTO alias VALUES ('龙王的工作!', '龙王的工作!', 'parody:ryuuou no oshigoto', 'cn', '龙王的工作！');
             INSERT INTO native VALUES ('eh', 'parody', 'ryuuou no oshigoto', 'parody:ryuuou no oshigoto', 'source');
             INSERT INTO native VALUES ('site_a', 'parody', '龙王的工作', 'parody:ryuuou no oshigoto', 'translation');
             INSERT INTO native VALUES ('site_a', 'parody', '龍王的工作', 'parody:ryuuou no oshigoto', 'semantic');

             INSERT INTO concept VALUES ('female:big breasts', 'female', 'big breasts', '巨乳', '巨乳');
             INSERT INTO alias VALUES ('巨乳', '巨乳', 'female:big breasts', 'cn', '巨乳');
             INSERT INTO native VALUES ('eh', 'female', 'big breasts', 'female:big breasts', 'source');
             INSERT INTO native VALUES ('site_a', 'tag', '巨乳', 'female:big breasts', 'translation');

             INSERT INTO concept VALUES ('female:elf', 'female', 'elf', '精灵🧝‍♀️！', '精靈🧝‍♀️！');
             INSERT INTO alias VALUES ('elf', 'elf', 'female:elf', 'en', 'elf');
             INSERT INTO native VALUES ('eh', 'female', 'elf', 'female:elf', 'source');",
        )
        .expect("seed native-only UTD");
        drop(conn);
        UtdService::open_dir(dir.to_path_buf())
    }

    #[test]
    fn generic_native_table_supports_plugin_bridge_resolution_and_reverse_lookup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let utd = build_native_only_utd(dir.path());
        assert!(utd.is_loaded());
        let meta = utd.meta().unwrap();
        assert_eq!(meta.native_counts.get("site_a").copied(), Some(3));
        assert_eq!(meta.native_counts.get("eh").copied(), Some(3));
        assert_eq!(meta.native_terms, 6);

        // 1. Generic host lookup by plugin's declared shortName resolves EH query to native rows & translations
        let resolved = utd.resolve_eh_query_for_site(
            "site_a",
            r#"parody:"ryuuou no oshigoto$" female:"big breasts$" female:elf$"#,
        );
        let arr = resolved.as_array().unwrap();
        assert_eq!(arr.len(), 3);
        let parody_targets: Vec<&str> = arr[0]["targets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(parody_targets, vec!["龙王的工作", "龍王的工作"]);
        assert_eq!(arr[1]["targets"][0]["name"], "巨乳");
        // Unmapped concept still returns cn/tw translations so plugin applies its own fallback rule
        assert!(arr[2]["targets"].as_array().unwrap().is_empty());
        assert_eq!(arr[2]["cn"], "精灵🧝‍♀️！");

        // 2. Reverse lookup of bare native spelling back to EH concept
        let rev = utd.resolve("site_a", "eh", "龍王的工作");
        assert_eq!(rev.status, MatchKind::Exact);
        assert_eq!(rev.concepts[0].id, "parody:ryuuou no oshigoto");

        // 3. Untyped tag namespace resolution uses generic concept table
        assert_eq!(
            utd.find_untyped_tag_namespace("big breasts").as_deref(),
            Some("female")
        );
    }
}
