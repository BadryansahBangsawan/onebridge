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
        Ok(())
    }
}

pub struct RollupJob {
    store: Store,
}

impl RollupJob {
    pub fn new(store: Store) -> Self {
        Self { store }
    }
}

#[async_trait]
impl Job for RollupJob {
    async fn run(&self) -> Result<(), ChatError> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || {
            let days = store
                .setting("retention_days")
                .map_err(|e| e.to_string())?
                .and_then(|v| v.as_u64())
                .unwrap_or(14) as u32;
            store.rollup_and_prune(days).map_err(|e| e.to_string())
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
        RollupJob::new(store.clone()).run().await.unwrap();
        store.close().unwrap();
    }
}
