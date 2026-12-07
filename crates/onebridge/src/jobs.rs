//! Built-in background jobs (PRD §5.10): nightly rollup and backup.

use std::path::PathBuf;

use async_trait::async_trait;
use ob_core::{ChatError, Job, Kind};
use ob_store::Store;

fn local_error(what: &str, message: impl std::fmt::Display) -> ChatError {
    ChatError::new(Kind::Upstream, format!("{what}: {message}"))
}

pub struct BackupJob {
    store: Store,
    dir: PathBuf,
    keep: usize,
}

impl BackupJob {
    pub fn new(store: Store, dir: PathBuf) -> Self {
        Self {
            store,
            dir,
            keep: 7,
        }
    }
}

#[async_trait]
impl Job for BackupJob {
    async fn run(&self) -> Result<(), ChatError> {
        let store = self.store.clone();
        let dir = self.dir.clone();
        let keep = self.keep;
        let path = tokio::task::spawn_blocking(move || store.backup(&dir, keep))
            .await
            .map_err(|e| local_error("backup task", e))?
            .map_err(|e| local_error("backup", e))?;
        tracing::info!(path = %path.display(), "backup written");
        // Off-site copy when the dashboard configured R2; a failure fails the job so the
        // scheduler's `job.failed` reaches Telegram as `backup:failed`.
        if let Some(settings) = crate::r2::R2Settings::from_store(&self.store) {
            crate::r2::upload(&settings, &path)
                .await
                .map_err(|error| local_error("r2 upload", error))?;
        }
        Ok(())
    }
}

pub struct RollupJob {
    store: Store,
    utc_offset_minutes: i32,
}

impl RollupJob {
    pub fn new(store: Store, utc_offset_minutes: i32) -> Self {
        Self {
            store,
            utc_offset_minutes,
        }
    }
}

#[async_trait]
impl Job for RollupJob {
    async fn run(&self) -> Result<(), ChatError> {
        let store = self.store.clone();
        let utc_offset_minutes = self.utc_offset_minutes;
        tokio::task::spawn_blocking(move || {
            // The dashboard stores both windows under `retention`; older builds only had
            // `retention_days` for requests. Events have their own window (PRD §5.10).
            let retention = store.setting("retention").map_err(|e| e.to_string())?;
            let days = retention
                .as_ref()
                .and_then(|value| value.get("days"))
                .and_then(|v| v.as_u64())
                .or_else(|| {
                    store
                        .setting("retention_days")
                        .ok()
                        .flatten()
                        .and_then(|v| v.as_u64())
                })
                .unwrap_or(14) as u32;
            let events_days = retention
                .as_ref()
                .and_then(|value| value.get("events_days"))
                .and_then(|v| v.as_u64())
                .unwrap_or(14) as u32;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis() as i64)
                .unwrap_or(0);
            store
                .rollup_and_prune_in(days, now, utc_offset_minutes)
                .map_err(|e| e.to_string())?;
            store
                .prune_events(now - i64::from(events_days) * 86_400_000)
                .map_err(|e| e.to_string())?;
            Ok::<(), String>(())
        })
        .await
        .map_err(|e| local_error("rollup task", e))?
        .map_err(|e| local_error("rollup", e))?;
        Ok(())
    }
}

pub struct FreelaneProbeJob {
    provider: std::sync::Arc<ob_freelane::FreelaneProvider>,
    store: Store,
}

impl FreelaneProbeJob {
    pub fn new(provider: std::sync::Arc<ob_freelane::FreelaneProvider>, store: Store) -> Self {
        Self { provider, store }
    }
}

#[async_trait]
impl Job for FreelaneProbeJob {
    async fn run(&self) -> Result<(), ChatError> {
        // The owner's switch is read every run, so flipping it in Settings works without a
        // restart (the probe schedule itself stays the job runner's).
        let enabled = self
            .store
            .setting("provider.free.settings")
            .ok()
            .flatten()
            .and_then(|value| value.get("probe_enabled").and_then(|v| v.as_bool()))
            .unwrap_or(false);
        self.provider.set_probe_enabled(enabled);
        if !enabled {
            return Ok(());
        }
        let reports = self.provider.probe_all().await?;
        let rows: Vec<ob_store::ProbeReportRow> = reports
            .iter()
            .map(|report| ob_store::ProbeReportRow {
                provider: "free".to_string(),
                model: report.model.clone(),
                state: match report.state {
                    ob_freelane::ProbeState::Available => "available",
                    ob_freelane::ProbeState::Unavailable => "unavailable",
                    ob_freelane::ProbeState::Unknown => "unknown",
                }
                .to_string(),
                detail: report.detail.clone(),
                checked_at_ms: report.checked_at_ms,
            })
            .collect();
        self.store
            .save_probe_reports("free", &rows)
            .map_err(|error| local_error("saving probe reports", error))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ob_store::{MasterKey, MasterKeySource};

    use super::*;

    fn open_store(dir: &std::path::Path) -> Store {
        let key =
            MasterKey::load_or_create(MasterKeySource::File(&dir.join("master.key"))).unwrap();
        Store::open(&dir.join("onebridge.db"), key).unwrap()
    }

    #[tokio::test]
    async fn backup_job_writes_a_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        let backups = dir.path().join("backups");
        std::fs::create_dir_all(&backups).unwrap();

        BackupJob::new(store.clone(), backups.clone())
            .run()
            .await
            .unwrap();

        let snapshots: Vec<_> = std::fs::read_dir(&backups)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("onebridge-"))
            .collect();
        assert_eq!(snapshots.len(), 1);
        store.close().unwrap();
    }

    #[tokio::test]
    async fn rollup_job_runs_on_an_empty_database() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        RollupJob::new(store.clone(), 0).run().await.unwrap();
        store.close().unwrap();
    }
}
