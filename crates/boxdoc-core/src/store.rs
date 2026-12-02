//! SQLite storage for recorded crashes.
//!
//! The recorder writes and the TUI reads at the same time, so the database
//! runs in WAL mode (readers don't block the writer). Nested data (samples,
//! findings, log lines) is stored as JSON text: it is only ever read back
//! whole, so separate tables would add joins without adding value.
//!
//! The schema version lives in SQLite's `user_version` pragma.

use crate::SCHEMA_VERSION;
use crate::exit::{ExitFacts, ExitReason};
use crate::rules::Finding;
use crate::sample::{Limits, Sample};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("cannot create database file: {0}")]
    Io(#[from] std::io::Error),
    #[error("corrupt record: {0}")]
    Json(#[from] serde_json::Error),
    #[error(
        "database schema v{found} is newer than this boxdoc supports (v{SCHEMA_VERSION}); upgrade boxdoc"
    )]
    TooNew { found: u32 },
}

/// One recorded container death, with its lead-up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crash {
    /// Row id; ignored on insert.
    pub id: i64,
    pub unix_ts_ms: u64,
    pub container_id: String,
    pub name: String,
    pub image: String,
    pub facts: ExitFacts,
    pub reason: ExitReason,
    pub limits: Limits,
    /// Samples from before the death, oldest first.
    pub samples: Vec<Sample>,
    pub findings: Vec<Finding>,
    pub logs: Vec<String>,
}

/// The columns needed for a list view.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CrashSummary {
    pub id: i64,
    pub unix_ts_ms: u64,
    pub name: String,
    pub exit_code: i64,
    pub reason: ExitReason,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open (or create) the database. On Unix the file is created with mode
    /// 0600, because captured log lines can contain secrets.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if !path.exists() {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            opts.open(path)?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, StoreError> {
        let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::TooNew { found: version });
        }
        if version == 0 {
            conn.execute_batch(
                "CREATE TABLE crashes (
                    id           INTEGER PRIMARY KEY,
                    unix_ts_ms   INTEGER NOT NULL,
                    container_id TEXT NOT NULL,
                    name         TEXT NOT NULL,
                    image        TEXT NOT NULL,
                    exit_code    INTEGER NOT NULL,
                    facts        TEXT NOT NULL,
                    reason       TEXT NOT NULL,
                    limits       TEXT NOT NULL,
                    samples      TEXT NOT NULL,
                    findings     TEXT NOT NULL,
                    logs         TEXT NOT NULL
                );
                CREATE INDEX crashes_by_name ON crashes (name, unix_ts_ms);",
            )?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        // Future migrations: `if version < 2 { ALTER TABLE ... }`, then bump user_version.
        Ok(Self { conn })
    }

    pub fn insert(&self, crash: &Crash) -> Result<i64, StoreError> {
        self.conn.execute(
            "INSERT INTO crashes (unix_ts_ms, container_id, name, image, exit_code, facts, reason, limits, samples, findings, logs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                crash.unix_ts_ms as i64,
                crash.container_id,
                crash.name,
                crash.image,
                crash.facts.exit_code,
                serde_json::to_string(&crash.facts)?,
                serde_json::to_string(&crash.reason)?,
                serde_json::to_string(&crash.limits)?,
                serde_json::to_string(&crash.samples)?,
                serde_json::to_string(&crash.findings)?,
                serde_json::to_string(&crash.logs)?,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Newest first.
    pub fn list(&self, limit: usize) -> Result<Vec<CrashSummary>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, unix_ts_ms, name, exit_code, reason FROM crashes ORDER BY unix_ts_ms DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        rows.map(|row| {
            let (id, unix_ts_ms, name, exit_code, reason) = row?;
            Ok(CrashSummary {
                id,
                unix_ts_ms: unix_ts_ms as u64,
                name,
                exit_code,
                reason: serde_json::from_str(&reason)?,
            })
        })
        .collect()
    }

    pub fn get(&self, id: i64) -> Result<Option<Crash>, StoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, unix_ts_ms, container_id, name, image, facts, reason, limits, samples, findings, logs
                 FROM crashes WHERE id = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        [row.get::<_, String>(5)?, row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?],
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            unix_ts_ms,
            container_id,
            name,
            image,
            [facts, reason, limits, samples, findings, logs],
        )) = row
        else {
            return Ok(None);
        };
        Ok(Some(Crash {
            id,
            unix_ts_ms: unix_ts_ms as u64,
            container_id,
            name,
            image,
            facts: serde_json::from_str(&facts)?,
            reason: serde_json::from_str(&reason)?,
            limits: serde_json::from_str(&limits)?,
            samples: serde_json::from_str(&samples)?,
            findings: serde_json::from_str(&findings)?,
            logs: serde_json::from_str(&logs)?,
        }))
    }

    /// How many times a container (by name) died since `since_unix_ms`.
    pub fn deaths_since(&self, name: &str, since_unix_ms: u64) -> Result<usize, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM crashes WHERE name = ?1 AND unix_ts_ms >= ?2",
            params![name, since_unix_ms as i64],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    /// Keep only the newest `keep` crashes per container name. Returns rows deleted.
    pub fn prune(&self, keep: usize) -> Result<usize, StoreError> {
        Ok(self.conn.execute(
            "DELETE FROM crashes WHERE id IN (
                SELECT id FROM (
                    SELECT id, ROW_NUMBER() OVER (PARTITION BY name ORDER BY unix_ts_ms DESC, id DESC) AS rn
                    FROM crashes
                ) WHERE rn > ?1
            )",
            [keep as i64],
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exit::classify;

    pub(crate) fn crash(name: &str, unix_ts_ms: u64, exit_code: i64) -> Crash {
        let facts = ExitFacts { exit_code, oom_killed: exit_code == 137, ..Default::default() };
        Crash {
            id: 0,
            unix_ts_ms,
            container_id: format!("{name}-id"),
            name: name.into(),
            image: "app:1".into(),
            facts,
            reason: classify(facts),
            limits: Limits { memory_bytes: Some(64 << 20), cpus: Some(0.5) },
            samples: vec![Sample { unix_ts_ms, mem_bytes: Some(1), ..Default::default() }],
            findings: vec![],
            logs: vec!["starting".into(), "out of memory".into()],
        }
    }

    #[test]
    fn round_trips_a_crash() {
        let store = Store::open_in_memory().unwrap();
        let id = store.insert(&crash("api", 1000, 137)).unwrap();
        let loaded = store.get(id).unwrap().unwrap();
        assert_eq!(loaded, Crash { id, ..crash("api", 1000, 137) });
        assert_eq!(loaded.reason, ExitReason::OomLimit);
        assert!(store.get(999).unwrap().is_none());
    }

    #[test]
    fn lists_newest_first_and_counts_recent_deaths() {
        let store = Store::open_in_memory().unwrap();
        for (unix_ts_ms, code) in [(1000, 1), (2000, 137), (3000, 1)] {
            store.insert(&crash("api", unix_ts_ms, code)).unwrap();
        }
        store.insert(&crash("db", 2500, 1)).unwrap();
        let list = store.list(10).unwrap();
        assert_eq!(list.iter().map(|crash| crash.unix_ts_ms).collect::<Vec<_>>(), [3000, 2500, 2000, 1000]);
        assert_eq!(store.deaths_since("api", 2000).unwrap(), 2);
    }

    #[test]
    fn prunes_per_container() {
        let store = Store::open_in_memory().unwrap();
        for unix_ts_ms in 1..=5 {
            store.insert(&crash("api", unix_ts_ms, 1)).unwrap();
        }
        store.insert(&crash("db", 1, 1)).unwrap();
        assert_eq!(store.prune(2).unwrap(), 3);
        let remaining: Vec<_> =
            store.list(10).unwrap().into_iter().map(|crash| (crash.name, crash.unix_ts_ms)).collect();
        assert_eq!(remaining, [("api".to_string(), 5), ("api".to_string(), 4), ("db".to_string(), 1)]);
    }

    #[test]
    fn file_database_is_private_and_reopens() {
        let tmp_dir = tempfile::tempdir().unwrap();
        let path = tmp_dir.path().join("nested/boxdoc.db");
        Store::open(&path).unwrap().insert(&crash("api", 1, 1)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(Store::open(&path).unwrap().list(10).unwrap().len(), 1);
    }
}
