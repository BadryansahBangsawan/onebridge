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
