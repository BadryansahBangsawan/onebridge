//! `onebridge doctor`: the start sequence without opening the port (PRD §5.12).

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use ob_store::Store;

use crate::{cli::Cli, config::Config, home::Home, serve::key_source};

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
            Status::Ok => "OK",
            Status::Warn => "WARN",
            Status::Fail => "FAIL",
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
    fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Ok,
            detail: detail.into(),
        }
    }
    fn warn(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Warn,
            detail: detail.into(),
        }
    }
    fn fail(name: &'static str, detail: impl Into<String>) -> Self {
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
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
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

/// Runs the start steps without binding the port.
pub fn run(config: &Config) -> Vec<Check> {
    let mut checks = vec![match config.bind_addr() {
        Ok(bind) => Check::ok(
            "config",
            format!(
                "bind {bind} ({}), {} provider(s), {}, {} locked value(s), {} egress override(s), {}",
                if config.is_loopback() {
                    "loopback"
                } else {
                    "public"
                },
                config.providers.value.len(),
                config.tz.value,
                config.locked().len(),
                config.egress.len(),
                if config.r2.is_configured() {
                    "R2 backups configured"
                } else {
                    "R2 backups off"
                }
            ),
        ),
        Err(e) => Check::fail("config", e.to_string()),
    }];

    let home = match Home::ensure(&config.home.value) {
        Ok(home) => {
            checks.push(Check::ok("home", home.path().display().to_string()));
            home
        }
        Err(e) => {
            checks.push(Check::fail("home", format!("{e:#}")));
            return checks;
        }
    };

    let _lock = match home.lock() {
        Ok(lock) => {
            checks.push(Check::ok("lock", "single daemon"));
            Some(lock)
        }
        Err(e) => {
            // A running daemon answers the other checks fine; starting would not.
            checks.push(Check::fail("lock", format!("{e:#}")));
            None
        }
    };

    let source = key_source(config, &home);
    let loaded_key = match source.load_or_create() {
        Ok(key) => {
            checks.push(Check::ok("master key", source.describe()));
            Some(key)
        }
        Err(e) => {
            checks.push(Check::fail("master key", format!("{e:#}")));
            None
        }
    };

    if let Some(key) = loaded_key {
        match Store::open(&home.db(), key) {
            Ok(store) => {
                checks.push(Check::ok("store", home.db().display().to_string()));
                match newest_backup(&home.backups()) {
                    Ok(found) => {
                        checks.push(backup_age(now_ms(), found.map(|(_, ms)| ms)));
                    }
                    Err(e) => checks.push(Check::fail("backup", format!("{e}"))),
                }
                if let Err(e) = store.close() {
                    checks.push(Check::fail("store close", format!("{e}")));
                }
            }
            Err(e) => checks.push(Check::fail("store", format!("{e}"))),
        }
    }

    checks
}

pub fn run_cli(cli: &Cli) -> Result<()> {
    let config = Config::load(cli, None)?;
    let checks = run(&config);
    for check in &checks {
        println!(
            "{:<4} {:<14} {}",
            check.status.label(),
            check.name,
            check.detail
        );
    }
    let failures = checks.iter().filter(|c| c.status == Status::Fail).count();
    if failures > 0 {
        bail!("doctor found {failures} failing check(s)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 60 * 60 * 1000;

    #[test]
    fn backup_age_thresholds_follow_the_spec() {
        let now = 10_000 * HOUR;
        assert_eq!(backup_age(now, Some(now - 25 * HOUR)).status, Status::Ok);
        assert_eq!(backup_age(now, Some(now - 26 * HOUR)).status, Status::Warn);
        assert_eq!(backup_age(now, Some(now - 47 * HOUR)).status, Status::Warn);
        assert_eq!(backup_age(now, Some(now - 48 * HOUR)).status, Status::Warn);
        assert_eq!(
            backup_age(now, Some(now - 48 * HOUR - 1)).status,
            Status::Fail
        );
        assert_eq!(backup_age(now, None).status, Status::Fail);
    }

    #[test]
    fn newest_backup_picks_the_latest_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("onebridge-20261201.db");
        let new = dir.path().join("onebridge-20261206.db");
        let unrelated = dir.path().join("notes.txt");
        for path in [&old, &new, &unrelated] {
            std::fs::write(path, b"x").unwrap();
        }
        set_mtime(&old, 1_000);
        set_mtime(&new, 2_000);

        let (path, ms) = newest_backup(dir.path()).unwrap().unwrap();
        assert_eq!(path, new);
        assert_eq!(ms, 2_000_000);
    }

    #[test]
    fn missing_backup_folder_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("absent");
        assert_eq!(newest_backup(&missing).unwrap(), None);
    }

    fn set_mtime(path: &Path, secs: u64) {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let time = UNIX_EPOCH + std::time::Duration::from_secs(secs);
        file.set_times(std::fs::FileTimes::new().set_modified(time))
            .unwrap();
    }
}
