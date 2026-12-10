//! Connection setup, embedded migrations, file modes and the reader pool.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags};

use crate::Result;

/// Applied in order at open. Never edit an entry once it has shipped; add the next file.
pub(crate) const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_init", include_str!("../migrations/0001_init.sql")),
    (
        "0002_usage_daily_sealed",
        include_str!("../migrations/0002_usage_daily_sealed.sql"),
    ),
    (
        "0003_m1_server",
        include_str!("../migrations/0003_m1_server.sql"),
    ),
    (
        "0004_probe_reports",
        include_str!("../migrations/0004_probe_reports.sql"),
    ),
    ("0005_combos", include_str!("../migrations/0005_combos.sql")),
    (
        "0006_auto_bench",
        include_str!("../migrations/0006_auto_bench.sql"),
    ),
    (
        "0007_routed_model",
        include_str!("../migrations/0007_routed_model.sql"),
    ),
    (
        "0008_combo_step_over",
        include_str!("../migrations/0008_combo_step_over.sql"),
    ),
    (
        "0009_model_health",
        include_str!("../migrations/0009_model_health.sql"),
    ),
    (
        "0010_hide_unchecked_models",
        include_str!("../migrations/0010_hide_unchecked_models.sql"),
    ),
    ("0011_egress", include_str!("../migrations/0011_egress.sql")),
    (
        "0012_remove_freecode",
        include_str!("../migrations/0012_remove_freecode.sql"),
    ),
    (
        "0013_key_model_access",
        include_str!("../migrations/0013_key_model_access.sql"),
    ),
    (
        "0014_drop_orphan_catalog",
        include_str!("../migrations/0014_drop_orphan_catalog.sql"),
    ),
];

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn open_connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
        row.get::<_, String>(0)
    })?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(conn)
}

pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version    TEXT PRIMARY KEY NOT NULL,
            applied_at INTEGER NOT NULL
        )",
    )?;
    let applied: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT version FROM schema_migrations")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut set = HashSet::new();
        for row in rows {
            set.insert(row?);
        }
        set
    };
    for (version, sql) in MIGRATIONS {
        if applied.contains(*version) {
            continue;
        }
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let result = conn
            .execute_batch(sql)
            .and_then(|()| {
                conn.execute(
                    "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
                    rusqlite::params![version, now_ms()],
                )
                .map(|_| ())
            })
            .and_then(|()| conn.execute_batch("COMMIT"));
        if let Err(err) = result {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(err.into());
        }
    }
    Ok(())
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Enforces 0600 on an existing regular file. Missing WAL/SHM sidecars are not an error.
pub(crate) fn restrict_file(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match fs::metadata(path) {
            Ok(meta) if meta.is_file() => {
                if meta.permissions().mode() & 0o777 != 0o600 {
                    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
                }
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

pub(crate) fn restrict_db(path: &Path) -> Result<()> {
    restrict_file(path)?;
    restrict_file(&sidecar(path, "-wal"))?;
    restrict_file(&sidecar(path, "-shm"))?;
    Ok(())
}

/// A few long-lived read connections. Readers never write, so no busy retries are expected.
pub(crate) struct ReaderPool {
    connections: Mutex<Vec<Connection>>,
    available: Condvar,
}

impl ReaderPool {
    pub(crate) fn new(path: &Path, size: usize) -> Result<Self> {
        let mut connections = Vec::with_capacity(size);
        for _ in 0..size {
            connections.push(open_connection(path)?);
        }
        Ok(Self {
            connections: Mutex::new(connections),
            available: Condvar::new(),
        })
    }

    pub(crate) fn with<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = loop {
            let mut guard = match self.connections.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(conn) = guard.pop() {
                break conn;
            }
            drop(match self.available.wait(guard) {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            });
        };
        let out = f(&conn);
        // The connection is returned even when the query failed: the next reader can still use it.
        let mut guard = match self.connections.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.push(conn);
        drop(guard);
        self.available.notify_one();
        out
    }
}

/// `YYYYMMDD` in UTC, used for backup file names.
pub(crate) fn utc_date(now_ms: i64) -> String {
    let days = now_ms.div_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}{month:02}{day:02}")
}

/// Howard Hinnant's `civil_from_days`.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (year + i64::from(month <= 2), month, day)
}
