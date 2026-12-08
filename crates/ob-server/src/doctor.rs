//! The CLI doctor's checks, shared with `POST /api/admin/doctor` (PRD §5.12).
//!
//! The HTTP route reuses the same backup thresholds and snapshot discovery as
//! `onebridge doctor`; only the start steps that need the home lock are read from the live
//! server instead of re-running them.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const BACKUP_OK_MS: i64 = 26 * 60 * 60 * 1000;
pub const BACKUP_WARN_MS: i64 = 48 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Check {
    pub name: &'static str,
    pub status: Status,
    pub detail: String,
}

impl Check {
    pub fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Ok,
            detail: detail.into(),
        }
    }

    pub fn warn(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Warn,
            detail: detail.into(),
        }
    }

    pub fn fail(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Fail,
            detail: detail.into(),
        }
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// `< 26 h` OK, `26–48 h` WARN, `> 48 h` or no snapshot FAIL.
pub fn backup_age(now_ms: i64, newest_ms: Option<i64>) -> Check {
    let Some(newest) = newest_ms else {
        return Check::fail("backup", "no backup snapshot found");
    };
    let age = now_ms.saturating_sub(newest);
    let hours = age / (60 * 60 * 1000);
    let detail = format_mask(age, hours);
    if age < BACKUP_OK_MS {
        Check::ok("backup", detail)
    } else if age <= BACKUP_WARN_MS {
        Check::warn("backup", detail)
    } else {
        Check::fail("backup", detail)
    }
}

fn format_mask(age_ms: i64, hours: i64) -> String {
    let minutes = (age_ms / 60_000) % 60;
    if hours > 0 {
        format!("last snapshot {hours} h {minutes} min ago")
    } else {
        format!("last snapshot {minutes} min ago")
    }
}

/// Newest `onebridge-*.db` in `dir` with its mtime in unix milliseconds.
pub fn newest_backup(dir: &Path) -> std::io::Result<Option<(PathBuf, i64)>> {
    let mut newest: Option<(PathBuf, i64)> = None;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("onebridge-") || !name.ends_with(".db") {
            continue;
        }
        let modified = entry.metadata()?.modified()?;
        let ms = modified
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        if newest.as_ref().is_none_or(|(_, best)| ms > *best) {
            newest = Some((path, ms));
        }
    }
    Ok(newest)
}
