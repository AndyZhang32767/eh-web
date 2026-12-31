//! Separate `exposure.sqlite` store for display impressions and dynamic time-decay.
//!
//! - Strictly separated from reading history (`history.json`) and UTD (`utd.sqlite`).
//! - Impressions are recorded ONLY when a Work is actually rendered/shown to the user
//!   (never when recalled in the background).
//! - Time-decay penalty recovers smoothly over time:
//!     `PenaltyFactor = 1 - alpha * exp(-days / tau)` (default `tau = 30.0` days).
//! - Supports disabling and clearing personalized exposure records.

use crate::{Result, error, now};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

pub const DEFAULT_TAU_DAYS: f64 = 30.0;
pub const DEFAULT_ALPHA: f64 = 0.35;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExposureRecord {
    pub work_id: String,
    pub impression_count: u64,
    pub last_exposed_at: u64,
    pub last_read_at: Option<u64>,
}

pub struct ExposureService {
    db_path: PathBuf,
    conn: Mutex<Connection>,
}

fn init_exposure_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "
        PRAGMA auto_vacuum = INCREMENTAL;
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;

        CREATE TABLE IF NOT EXISTS exposures (
            user_scope TEXT NOT NULL,
            work_id TEXT NOT NULL,
            impression_count INTEGER NOT NULL DEFAULT 0,
            last_exposed_at INTEGER NOT NULL,
            last_read_at INTEGER,
            PRIMARY KEY (user_scope, work_id)
        );
        CREATE INDEX IF NOT EXISTS idx_exposures_time ON exposures(user_scope, last_exposed_at);
        ",
    )
}

impl ExposureService {
    pub fn open_dir(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&dir);
        let db_path = dir.join("exposure.sqlite");
        let conn = Connection::open(&db_path).unwrap_or_else(|_| Connection::open_in_memory().unwrap());
        let _ = init_exposure_schema(&conn);
        Self {
            db_path,
            conn: Mutex::new(conn),
        }
    }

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

    /// Records displayed impressions for a batch of Work IDs (only called when actually shown!).
    pub fn record_impressions(&self, user_scope: &str, work_ids: &[String]) -> Result<usize> {
        if work_ids.is_empty() {
            return Ok(0);
        }
        let ts = now() as i64;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(|e| error(500, e.to_string()))?;
        let mut count = 0usize;
        for wid in work_ids.iter().take(100) {
            let clean = wid.trim();
            if clean.is_empty() {
                continue;
            }
            let _ = tx.execute(
                "INSERT INTO exposures(user_scope, work_id, impression_count, last_exposed_at, last_read_at)
                 VALUES(?1, ?2, 1, ?3, NULL)
                 ON CONFLICT(user_scope, work_id) DO UPDATE SET
                   impression_count = impression_count + 1,
                   last_exposed_at = ?3",
                params![user_scope, clean, ts],
            );
            count += 1;
        }
        tx.commit().map_err(|e| error(500, e.to_string()))?;
        Ok(count)
    }

    /// Records a read timestamp for a Work ID (inherits across UGI-confirmed editions without
    /// touching any gallery's per-edition reading progress!).
    pub fn record_read(&self, user_scope: &str, work_id: &str, read_time_ms: u64) {
        if work_id.trim().is_empty() {
            return;
        }
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO exposures(user_scope, work_id, impression_count, last_exposed_at, last_read_at)
             VALUES(?1, ?2, 0, ?3, ?3)
             ON CONFLICT(user_scope, work_id) DO UPDATE SET
               last_read_at = MAX(COALESCE(last_read_at, 0), ?3)",
            params![user_scope, work_id.trim(), read_time_ms as i64],
        );
    }

    pub fn get(&self, user_scope: &str, work_id: &str) -> Option<ExposureRecord> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT work_id, impression_count, last_exposed_at, last_read_at FROM exposures WHERE user_scope=?1 AND work_id=?2",
            params![user_scope, work_id],
            |r| {
                Ok(ExposureRecord {
                    work_id: r.get(0)?,
                    impression_count: r.get::<_, i64>(1)?.max(0) as u64,
                    last_exposed_at: r.get::<_, i64>(2)?.max(0) as u64,
                    last_read_at: r.get::<_, Option<i64>>(3)?.map(|v| v.max(0) as u64),
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn clear(&self, user_scope: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        match user_scope {
            Some(scope) => {
                conn.execute("DELETE FROM exposures WHERE user_scope = ?1", params![scope])
                    .map_err(|e| error(500, e.to_string()))?;
            }
            None => {
                conn.execute("DELETE FROM exposures", [])
                    .map_err(|e| error(500, e.to_string()))?;
            }
        }
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA incremental_vacuum;");
        Ok(())
    }

    pub fn count(&self, user_scope: &str) -> u64 {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM exposures WHERE user_scope=?1",
            params![user_scope],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64
    }
}

/// Computes the time-decaying exposure/read penalty factor:
///
/// `PenaltyFactor = 1 - alpha * exp(-days / tau)`
///
/// - When `days == 0` (just exposed/read), factor is `1 - alpha` (strongest temporary demotion).
/// - As `days` grows relative to `tau` (default 30 days), factor recovers smoothly toward `1.0`.
/// - Multiple recent impressions amplify `alpha` modestly while staying bounded inside `[0.25, 1.0]`.
pub fn decay_penalty_factor(
    now_ms: u64,
    last_exposed_ms: Option<u64>,
    last_read_ms: Option<u64>,
    impression_count: u64,
    alpha: f64,
    tau_days: f64,
) -> f64 {
    let tau = tau_days.max(1.0);
    let base_alpha = alpha.clamp(0.0, 0.75);
    let mut factor = 1.0;

    if let Some(exp_ms) = last_exposed_ms
        && exp_ms > 0
        && impression_count > 0
    {
        let days = now_ms.saturating_sub(exp_ms) as f64 / 86_400_000.0;
        let freq_boost = (1.0 + 0.15 * ((impression_count.saturating_sub(1)) as f64).min(5.0)).min(1.6);
        let eff_alpha = (base_alpha * 0.7 * freq_boost).min(0.65);
        factor *= 1.0 - eff_alpha * (-days / tau).exp();
    }

    if let Some(read_ms) = last_read_ms
        && read_ms > 0
    {
        let days = now_ms.saturating_sub(read_ms) as f64 / 86_400_000.0;
        let read_alpha = (base_alpha * 1.1).min(0.75);
        factor *= 1.0 - read_alpha * (-days / tau).exp();
    }

    factor.clamp(0.25, 1.0)
}
