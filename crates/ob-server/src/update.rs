//! Self-update from the dashboard (`docs/specs/self-update.md`).
//!
//! One [`Updater`] per process: it checks the latest GitHub release, answers
//! `GET`/`POST /api/admin/update`, and installs a release the way `deploy/deploy.sh` does
//! (download, checksum, `--version`, DB snapshot, `.prev` copy, rename, marker). It never exits
//! the process itself: it resolves [`Updater::restart_requested`] and the binary shuts down
//! gracefully and exits with [`EXIT_CODE`], so the service manager starts the new binary.
//! [`on_start`] and [`Updater::reached_ready`] own the marker and the rollback.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use ob_core::{Event, EventSink, Level};
use ob_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::{Ctx, handlers::AdminJson, http_error::envelope};

/// The exit code that asks the service manager for a restart (`EX_TEMPFAIL`): systemd's
/// `Restart=on-failure` and launchd's `KeepAlive.SuccessfulExit=false` both restart on it.
pub const EXIT_CODE: i32 = 75;
pub const GITHUB_API: &str = "https://api.github.com";
pub const REPO: &str = "BadryansahBangsawan/onebridge";
/// The scheduler runs the check this often.
pub const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// `?refresh=1` forces a check at most this often.
const REFRESH_MIN: Duration = Duration::from_secs(60);
const API_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// A release archive is about 20 MiB; anything far larger is not ours.
const ARCHIVE_MAX_BYTES: u64 = 256 * 1024 * 1024;
const SUMS_MAX_BYTES: u64 = 64 * 1024;
/// Starts of the new version that never reached ready before the old one comes back.
const MAX_ATTEMPTS: u32 = 3;
/// Snapshots kept in `backups/`, like the nightly backup job.
const BACKUPS_KEEP: usize = 7;
const MARKER: &str = "update.json";

// --- versions -----------------------------------------------------------------------------

/// `1.2.3` or `v1.2.3` as numbers; anything else (pre-releases included) is not a version.
fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let raw = raw.trim();
    let raw = raw.strip_prefix('v').unwrap_or(raw);
    let mut parts = raw.split('.').map(|part| {
        (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u64>().ok())
            .flatten()
    });
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// True when `candidate` is a strictly newer release than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

// --- where the binary runs ----------------------------------------------------------------

/// Facts about the running process that decide whether it may replace its own binary.
#[derive(Clone, Debug)]
pub struct Host {
    /// Started by systemd (`INVOCATION_ID`) or launchd (parent pid 1 on macOS).
    pub service_manager: bool,
    /// The release target this binary was built for, when one is published.
    pub target: Option<&'static str>,
    /// `deploy/deploy.sh` target for the fallback command: `bbserver` or `mac`.
    pub deploy_target: &'static str,
}

impl Host {
    pub fn detect() -> Self {
        let invocation_id = std::env::var("INVOCATION_ID").ok();
        let xpc_service_name = std::env::var("XPC_SERVICE_NAME").ok();
        Self {
            service_manager: under_service_manager(
                invocation_id.as_deref(),
                cfg!(target_os = "macos"),
                parent_pid(),
                xpc_service_name.as_deref(),
            ),
            target: published_target(),
            deploy_target: if cfg!(target_os = "macos") {
                "mac"
            } else {
                "bbserver"
            },
        }
    }
}

/// systemd sets `INVOCATION_ID`. On macOS a launchd job has parent pid 1 and its label in
/// `XPC_SERVICE_NAME`; a terminal's `nohup` child is reparented to pid 1 too, but inherits
/// `XPC_SERVICE_NAME=0` (or an `application.*` name from an app), and nothing restarts it.
fn under_service_manager(
    invocation_id: Option<&str>,
    macos: bool,
    parent_pid: u32,
    xpc_service_name: Option<&str>,
) -> bool {
    if invocation_id.is_some_and(|id| !id.is_empty()) {
        return true;
    }
    let launchd_job = xpc_service_name
        .is_some_and(|name| !name.is_empty() && name != "0" && !name.starts_with("application."));
    macos && parent_pid == 1 && launchd_job
}

#[cfg(unix)]
fn parent_pid() -> u32 {
    std::os::unix::process::parent_id()
}

#[cfg(not(unix))]
fn parent_pid() -> u32 {
    0
}

fn published_target() -> Option<&'static str> {
    if cfg!(all(
        target_arch = "x86_64",
        target_os = "linux",
        target_env = "gnu"
    )) {
        Some("x86_64-unknown-linux-gnu")
    } else if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        Some("aarch64-apple-darwin")
    } else {
        None
    }
}

/// Why this process may not install a release, or `None` when it may.
fn unsupported_reason(enabled: bool, host: &Host, binary: &Path) -> Option<String> {
    if !enabled {
        return Some("self-update is turned off (ONEBRIDGE_SELF_UPDATE=false)".to_string());
    }
    if !host.service_manager {
        return Some("OneBridge is not running under systemd or launchd".to_string());
    }
    if host.target.is_none() {
        return Some("no release is published for this platform".to_string());
    }
    if !writable(bin_dir(binary)) {
        return Some("the binary folder is not writable".to_string());
    }
    None
}

/// Creates and deletes a probe file: the only answer that holds under systemd's
/// `ProtectSystem=strict`, where permission bits say yes and the mount says no.
fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".onebridge-write-probe-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

// --- marker and rollback --------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Marker {
    from: String,
    to: String,
    attempts: u32,
    /// Set when the rollback was due and failed, so the next store-backed start reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollback_error: Option<String>,
}

/// What the binary must do after [`on_start`].
#[derive(Debug, PartialEq, Eq)]
pub enum StartAction {
    /// Go on starting.
    Continue,
    /// `onebridge.prev` was copied back over the binary: exit with [`EXIT_CODE`] now.
    RolledBack,
    /// The rollback was due but failed; the marker records why, and the [`Updater`] reports
    /// it as `update.failed` once the store is open.
    RollbackFailed(String),
}

/// Runs first at every start. A binary of the version an update installed counts the start;
/// after [`MAX_ATTEMPTS`] starts that never reached ready it restores `onebridge.prev`.
pub fn on_start(home: &Path, binary: &Path, current: &str) -> io::Result<StartAction> {
    let Some(mut marker) = read_marker(home)? else {
        return Ok(StartAction::Continue);
    };
    if marker.to != current {
        return Ok(StartAction::Continue);
    }
    if marker.attempts >= MAX_ATTEMPTS {
        // Copy, then rename inside the folder: the binary path is never half written, and
        // `.prev` stays for a second try.
        let prev = sibling(binary, ".prev");
        let staged = sibling(binary, ".rollback");
        let restored = std::fs::copy(&prev, &staged).and_then(|_| std::fs::rename(&staged, binary));
        return Ok(match restored {
            Ok(()) => StartAction::RolledBack,
            Err(error) => {
                let _ = std::fs::remove_file(&staged);
                let error = format!(
                    "rollback to {} failed: cannot restore {}: {error}",
                    marker.from,
                    prev.display()
                );
                marker.rollback_error = Some(error.clone());
                write_marker(home, &marker)?;
                StartAction::RollbackFailed(error)
            }
        });
    }
    marker.attempts += 1;
    write_marker(home, &marker)?;
    Ok(StartAction::Continue)
}

fn read_marker(home: &Path) -> io::Result<Option<Marker>> {
    match std::fs::read(home.join(MARKER)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Temp file plus rename, so a crash never leaves half a marker.
fn write_marker(home: &Path, marker: &Marker) -> io::Result<()> {
    let temp = home.join(format!("{MARKER}.tmp"));
    let bytes = serde_json::to_vec(marker).map_err(io::Error::other)?;
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, home.join(MARKER))
}

fn sibling(binary: &Path, suffix: &str) -> PathBuf {
    let name = binary
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "onebridge".to_string());
    binary.with_file_name(format!("{name}{suffix}"))
}

fn bin_dir(binary: &Path) -> &Path {
    binary.parent().unwrap_or_else(|| Path::new("."))
}

// --- updater ------------------------------------------------------------------------------

/// Everything the updater needs from its host; tests point every path and URL at temp dirs.
#[derive(Clone, Debug)]
pub struct UpdaterConfig {
    /// `https://api.github.com`, or a local fake in tests.
    pub api_base: String,
    /// `owner/name` of the GitHub repository.
    pub repo: String,
    /// The running version.
    pub current: String,
    /// The running binary, the file an install replaces.
    pub binary: PathBuf,
    /// `~/.onebridge`: the marker and `backups/` live here.
    pub home: PathBuf,
    /// `ONEBRIDGE_SELF_UPDATE`.
    pub enabled: bool,
    pub host: Host,
}

/// The latest release as the last good check saw it.
#[derive(Clone, Debug)]
struct Release {
    version: String,
    url: String,
    published_at: Option<String>,
    /// `(name, download url)` of every asset.
    assets: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Downloading,
    Restarting,
    Failed,
}

impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Downloading => "downloading",
            Phase::Restarting => "restarting",
            Phase::Failed => "failed",
        }
    }
}

struct Inner {
    latest: Option<Release>,
    checked_at_ms: Option<i64>,
    check_error: Option<String>,
    /// Last check attempt, good or not; `?refresh=1` waits [`REFRESH_MIN`] after it.
    attempted: Option<Instant>,
    /// The version `update.available` was last emitted for, so a 6-hourly check that finds
    /// the same release does not announce it again.
    announced: Option<String>,
    phase: Phase,
    phase_error: Option<String>,
}

/// One per process. See the module docs.
pub struct Updater {
    config: UpdaterConfig,
    store: Store,
    events: Arc<dyn EventSink>,
    http: reqwest::Client,
    inner: Mutex<Inner>,
    restart: watch::Sender<bool>,
}

impl Updater {
    pub fn new(config: UpdaterConfig, store: Store, events: Arc<dyn EventSink>) -> Arc<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .user_agent(format!("onebridge/{}", config.current))
            .build()
            .unwrap_or_default();
        Arc::new(Self {
            config,
            store,
            events,
            http,
            inner: Mutex::new(Inner {
                latest: None,
                checked_at_ms: None,
                check_error: None,
                attempted: None,
                announced: None,
                phase: Phase::Idle,
                phase_error: None,
            }),
            restart: watch::channel(false).0,
        })
        .report_failed_rollback()
    }

    /// A rollback that [`on_start`] could not do leaves this binary running a release that
    /// never reached ready: say so as `update.failed` and in `state_error`, not as a normal start.
    fn report_failed_rollback(self: Arc<Self>) -> Arc<Self> {
        let Ok(Some(marker)) = read_marker(&self.config.home) else {
            return self;
        };
        let Some(error) = marker.rollback_error else {
            return self;
        };
        tracing::error!(to = %marker.to, error = %error, "update rollback failed");
        {
            let mut inner = self.lock();
            inner.phase = Phase::Failed;
            inner.phase_error = Some(error.clone());
        }
        self.emit(
            Level::Error,
            "update.failed",
            format!("OneBridge {} never became ready and {error}", marker.to),
            json!({"to": marker.to, "error": error}),
        );
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Reads the latest release. A failure keeps the last good result and records the error.
    pub async fn check(&self) -> Result<(), String> {
        self.lock().attempted = Some(Instant::now());
        let fetched = self.fetch_latest().await;
        let mut inner = self.lock();
        match fetched {
            Ok(release) => {
                let announce = is_newer(&release.version, &self.config.current)
                    && inner.announced.as_deref() != Some(release.version.as_str());
                if announce {
                    inner.announced = Some(release.version.clone());
                }
                let version = release.version.clone();
                inner.latest = Some(release);
                inner.checked_at_ms = Some(now_ms());
                inner.check_error = None;
                drop(inner);
                if announce {
                    self.emit(
                        Level::Info,
                        "update.available",
                        format!("OneBridge {version} is available"),
                        json!({"to": version}),
                    );
                }
                Ok(())
            }
            Err(error) => {
                tracing::warn!(error = %error, "update check failed");
                inner.check_error = Some(error.clone());
                Err(error)
            }
        }
    }

    /// `?refresh=1`: a check unless one was attempted in the last minute.
    async fn refresh(&self) {
        let due = self
            .lock()
            .attempted
            .is_none_or(|at| at.elapsed() >= REFRESH_MIN);
        if due {
            let _ = self.check().await;
        }
    }

    async fn fetch_latest(&self) -> Result<Release, String> {
        let url = format!(
            "{}/repos/{}/releases/latest",
            self.config.api_base.trim_end_matches('/'),
            self.config.repo
        );
        let response = self
            .http
            .get(&url)
            .header("accept", "application/vnd.github+json")
            .timeout(API_TIMEOUT)
            .send()
            .await
            .map_err(|error| format!("GitHub release check failed: {error}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("GitHub release check answered {status}"));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|error| format!("GitHub release check sent bad JSON: {error}"))?;
        let tag = body["tag_name"].as_str().unwrap_or_default();
        let version = tag.strip_prefix('v').unwrap_or(tag);
        if parse_version(version).is_none() {
            return Err(format!("the latest release tag is not a version: {tag:?}"));
        }
        let assets = body["assets"]
            .as_array()
            .map(|assets| {
                assets
                    .iter()
                    .filter_map(|asset| {
                        Some((
                            asset["name"].as_str()?.to_string(),
                            asset["browser_download_url"].as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Release {
            version: version.to_string(),
            url: body["html_url"].as_str().unwrap_or_default().to_string(),
            published_at: body["published_at"].as_str().map(str::to_string),
            assets,
        })
    }

    fn unsupported(&self) -> Option<String> {
        unsupported_reason(self.config.enabled, &self.config.host, &self.config.binary)
    }

    /// The `GET /api/admin/update` body.
    pub fn status(&self) -> Value {
        let reason = self.unsupported();
        let inner = self.lock();
        let latest = inner.latest.as_ref();
        let tag = latest
            .map(|release| format!(" v{}", release.version))
            .unwrap_or_default();
        json!({
            "current": self.config.current,
            "latest": latest.map(|release| release.version.clone()),
            "has_update": latest.is_some_and(|release| is_newer(&release.version, &self.config.current)),
            "release_url": latest.map(|release| release.url.clone()),
            "published_at": latest.and_then(|release| release.published_at.clone()),
            "checked_at_ms": inner.checked_at_ms,
            "check_error": inner.check_error,
            "install": {
                "supported": reason.is_none(),
                "reason": reason,
                "command": format!("deploy/deploy.sh {}{tag}", self.config.host.deploy_target),
            },
            "state": inner.phase.as_str(),
            "state_error": inner.phase_error,
        })
    }

    /// `POST /api/admin/update`: claims the single install slot and runs the install in the
    /// background. Errors are the 409 codes of the contract.
    fn start(self: &Arc<Self>, version: &str) -> Result<Value, (String, String)> {
        let mut inner = self.lock();
        if matches!(inner.phase, Phase::Downloading | Phase::Restarting) {
            return Err((
                "update_in_progress".into(),
                "an update is already running".into(),
            ));
        }
        if let Some(reason) = self.unsupported() {
            return Err(("self_update_unsupported".into(), reason));
        }
        let release = inner
            .latest
            .clone()
            .filter(|release| {
                release.version == version.trim_start_matches('v')
                    && is_newer(&release.version, &self.config.current)
            })
            .ok_or_else(|| {
                (
                    "update_not_available".to_string(),
                    format!("{version} is not the latest newer release"),
                )
            })?;
        inner.phase = Phase::Downloading;
        inner.phase_error = None;
        drop(inner);
        let to = release.version.clone();
        let updater = Arc::clone(self);
        tokio::spawn(async move { updater.run_install(release).await });
        Ok(json!({"state": "downloading", "to": to}))
    }

    async fn run_install(&self, release: Release) {
        let to = release.version.clone();
        let result = self.install(&release).await;
        let dir = bin_dir(&self.config.binary);
        let _ = tokio::fs::remove_dir_all(dir.join(WORK_DIR)).await;
        match result {
            Ok(()) => {
                tracing::info!(from = %self.config.current, to = %to, "update installed; restarting");
                self.lock().phase = Phase::Restarting;
                let _ = self.restart.send(true);
            }
            Err(error) => {
                let _ = tokio::fs::remove_file(sibling(&self.config.binary, ".new")).await;
                tracing::warn!(to = %to, error = %error, "update failed");
                {
                    let mut inner = self.lock();
                    inner.phase = Phase::Failed;
                    inner.phase_error = Some(error.clone());
                }
                self.emit(
                    Level::Error,
                    "update.failed",
                    format!("updating to {to} failed: {error}"),
                    json!({"to": to, "error": error}),
                );
            }
        }
    }

    /// The steps of `deploy/deploy.sh`, in its order. Nothing touches the running binary until
    /// the archive matched `SHA256SUMS` and the new binary printed the expected version.
    async fn install(&self, release: &Release) -> Result<(), String> {
        let target = self
            .config
            .host
            .target
            .ok_or("no release is published for this platform")?;
        let artifact = format!("onebridge-{target}.tar.gz");
        let asset = |name: &str| {
            release
                .assets
                .iter()
                .find(|(asset, _)| asset == name)
                .map(|(_, url)| url.clone())
                .ok_or_else(|| format!("the release has no {name}"))
        };
        let (archive_url, sums_url) = (asset(&artifact)?, asset("SHA256SUMS")?);

        let binary = &self.config.binary;
        let work = bin_dir(binary).join(WORK_DIR);
        let _ = tokio::fs::remove_dir_all(&work).await;
        tokio::fs::create_dir_all(&work)
            .await
            .map_err(|error| format!("cannot create {}: {error}", work.display()))?;

        let sums = self.download(&sums_url, SUMS_MAX_BYTES).await?;
        let expected = expected_sum(&String::from_utf8_lossy(&sums), &artifact)
            .ok_or_else(|| format!("{artifact} is not listed in SHA256SUMS"))?;
        let archive = self.download(&archive_url, ARCHIVE_MAX_BYTES).await?;
        let actual = hex(&Sha256::digest(&archive));
        if actual != expected {
            return Err(format!("checksum mismatch for {artifact}"));
        }
        let archive_path = work.join(&artifact);
        tokio::fs::write(&archive_path, &archive)
            .await
            .map_err(|error| format!("cannot write the archive: {error}"))?;
        drop(archive);

        let extract = work.join("extract");
        tokio::fs::create_dir_all(&extract)
            .await
            .map_err(|error| format!("cannot create {}: {error}", extract.display()))?;
        let mut tar = tokio::process::Command::new("tar");
        tar.arg("-xzf").arg(&archive_path).arg("-C").arg(&extract);
        let out = run(tar).await.map_err(|error| format!("tar: {error}"))?;
        if !out.status.success() {
            return Err(format!("cannot extract {artifact}"));
        }
        let extracted = extract.join("onebridge");
        // `symlink_metadata`: a symlink named onebridge is refused, never followed.
        let regular =
            std::fs::symlink_metadata(&extracted).is_ok_and(|meta| meta.file_type().is_file());
        if !regular {
            return Err(format!("{artifact} does not contain onebridge"));
        }

        // `onebridge.new` sits next to the binary, so the swap below is one rename.
        let staged = sibling(binary, ".new");
        tokio::fs::rename(&extracted, &staged)
            .await
            .map_err(|error| format!("cannot stage the new binary: {error}"))?;
        make_executable(&staged)?;
        let out = run({
            let mut command = tokio::process::Command::new(&staged);
            command.arg("--version");
            command
        })
        .await
        .map_err(|error| format!("the new binary does not run: {error}"))?;
        let printed = String::from_utf8_lossy(&out.stdout);
        if !out.status.success()
            || printed.split_whitespace().last() != Some(release.version.as_str())
        {
            return Err(format!(
                "the new binary reports {:?}, not {}",
                printed.trim(),
                release.version
            ));
        }

        let store = self.store.clone();
        let backups = self.config.home.join("backups");
        let snapshot = tokio::task::spawn_blocking(move || store.backup(&backups, BACKUPS_KEEP))
            .await
            .map_err(|error| format!("database snapshot: {error}"))?
            .map_err(|error| format!("database snapshot: {error}"))?;
        tracing::info!(path = %snapshot.display(), "database snapshot before the update");

        // Marker first: from here on, any crash leaves a state the next start can roll back.
        // Nothing is ever copied into the binary path; it only changes by one rename.
        let marker = Marker {
            from: self.config.current.clone(),
            to: release.version.clone(),
            attempts: 0,
            rollback_error: None,
        };
        write_marker(&self.config.home, &marker)
            .map_err(|error| format!("cannot write the update marker: {error}"))?;
        let unmark = || {
            let _ = std::fs::remove_file(self.config.home.join(MARKER));
        };
        // `.prev` through a temp file, so a failed copy never truncates the last good `.prev`.
        let prev = sibling(binary, ".prev");
        let prev_temp = sibling(binary, ".prev.tmp");
        if let Err(error) =
            std::fs::copy(binary, &prev_temp).and_then(|_| std::fs::rename(&prev_temp, &prev))
        {
            let _ = std::fs::remove_file(&prev_temp);
            unmark();
            return Err(format!("cannot keep the running binary as .prev: {error}"));
        }
        if let Err(error) = std::fs::rename(&staged, binary) {
            unmark();
            return Err(format!("cannot swap the binary: {error}"));
        }
        Ok(())
    }

    /// Streams `url` into memory, refusing more than `cap` bytes.
    async fn download(&self, url: &str, cap: u64) -> Result<Vec<u8>, String> {
        let response = self
            .http
            .get(url)
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await
            .map_err(|error| format!("download failed: {error}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("download answered {status}"));
        }
        if response.content_length().is_some_and(|length| length > cap) {
            return Err(format!("download is larger than {cap} bytes"));
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| format!("download failed: {error}"))?;
            if body.len() as u64 + chunk.len() as u64 > cap {
                return Err(format!("download is larger than {cap} bytes"));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// Resolves once an install swapped the binary: the caller shuts down gracefully and
    /// exits with [`EXIT_CODE`].
    pub async fn restart_requested(&self) {
        let mut rx = self.restart.subscribe();
        let _ = rx.wait_for(|requested| *requested).await;
    }

    /// True once an install asked for the restart.
    pub fn restart_pending(&self) -> bool {
        *self.restart.borrow()
    }

    /// Called once the server is bound and `/readyz` answers OK: this start counts as good,
    /// so the marker ends and the event says which version won.
    pub fn reached_ready(&self) {
        let marker = match read_marker(&self.config.home) {
            Ok(Some(marker)) => marker,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(error = %error, "reading the update marker failed");
                return;
            }
        };
        if let Err(error) = std::fs::remove_file(self.config.home.join(MARKER)) {
            tracing::warn!(error = %error, "removing the update marker failed");
        }
        let current = &self.config.current;
        if *current == marker.to {
            self.emit(
                Level::Info,
                "update.applied",
                format!("updated OneBridge from {} to {}", marker.from, marker.to),
                json!({"from": marker.from, "to": marker.to}),
            );
        } else if *current == marker.from {
            self.emit(
                Level::Warn,
                "update.rolled_back",
                format!(
                    "OneBridge {} never became ready; rolled back to {}",
                    marker.to, marker.from
                ),
                json!({"from": marker.to, "to": marker.from}),
            );
        }
    }

    /// The 6-hourly check for the scheduler.
    pub fn job(self: &Arc<Self>) -> ob_core::JobSpec {
        ob_core::JobSpec {
            name: "update_check",
            every: CHECK_EVERY,
            timeout: Duration::from_secs(60),
            job: Arc::new(CheckJob(Arc::clone(self))),
        }
    }

    fn emit(&self, level: Level, kind: &str, message: String, data: Value) {
        self.events.emit(Event {
            ts_ms: now_ms(),
            level,
            kind: kind.to_string(),
            provider: None,
            account_id: None,
            request_id: None,
            message,
            data,
        });
    }
}

struct CheckJob(Arc<Updater>);

#[async_trait::async_trait]
impl ob_core::Job for CheckJob {
    async fn run(&self) -> Result<(), ob_core::ChatError> {
        // A GitHub hiccup is kept in `check_error` for the dashboard; it is not a failed job
        // worth an alert.
        let _ = self.0.check().await;
        Ok(())
    }
}

/// Folder next to the binary that holds the download while an install runs.
const WORK_DIR: &str = ".onebridge-update";

/// The hex digest `SHA256SUMS` lists for `artifact` (`<hex>  <name>` or `<hex> *<name>`).
fn expected_sum(sums: &str, artifact: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.trim().split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == artifact).then(|| hash.to_ascii_lowercase())
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn run(mut command: tokio::process::Command) -> Result<std::process::Output, String> {
    command
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null());
    tokio::time::timeout(COMMAND_TIMEOUT, command.output())
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|error| error.to_string())
}

fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("cannot make the new binary executable: {error}"))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

// --- handlers -----------------------------------------------------------------------------

#[derive(Default, Deserialize)]
pub(crate) struct StatusQuery {
    #[serde(default)]
    refresh: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct InstallBody {
    version: String,
}

fn no_updater() -> Response {
    envelope(
        StatusCode::NOT_FOUND,
        "self-update is not available in this process",
        "invalid_request_error",
        "not_found",
    )
}

pub(crate) async fn get_status(
    State(ctx): State<Ctx>,
    Query(query): Query<StatusQuery>,
) -> Response {
    let Some(updater) = ctx.updater else {
        return no_updater();
    };
    if matches!(query.refresh.as_deref(), Some("1" | "true")) {
        updater.refresh().await;
    }
    Json(updater.status()).into_response()
}

pub(crate) async fn post_install(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<InstallBody>,
) -> Response {
    let Some(updater) = ctx.updater else {
        return no_updater();
    };
    match updater.start(&body.version) {
        Ok(value) => (StatusCode::ACCEPTED, Json(value)).into_response(),
        Err((code, message)) => envelope(
            StatusCode::CONFLICT,
            &message,
            "invalid_request_error",
            &code,
        ),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn host(service_manager: bool) -> Host {
        Host {
            service_manager,
            target: Some("x86_64-unknown-linux-gnu"),
            deploy_target: "bbserver",
        }
    }

    #[test]
    fn only_systemd_or_a_real_launchd_job_counts_as_a_service_manager() {
        // systemd, on any OS value.
        assert!(under_service_manager(Some("abc123"), false, 4242, None));
        assert!(!under_service_manager(Some(""), false, 1, None));
        assert!(!under_service_manager(
            None,
            false,
            1,
            Some("dev.onebridge")
        ));
        // launchd: parent pid 1 and a job label.
        assert!(under_service_manager(None, true, 1, Some("dev.onebridge")));
        // A terminal's nohup child, reparented to pid 1.
        assert!(!under_service_manager(None, true, 1, Some("0")));
        assert!(!under_service_manager(None, true, 1, None));
        assert!(!under_service_manager(None, true, 1, Some("")));
        assert!(!under_service_manager(
            None,
            true,
            1,
            Some("application.com.apple.Terminal.1234")
        ));
        // A label but a live parent: started from something else.
        assert!(!under_service_manager(
            None,
            true,
            4242,
            Some("dev.onebridge")
        ));
    }

    #[test]
    fn only_a_strictly_newer_release_counts() {
        assert!(is_newer("0.1.28", "0.1.27"));
        assert!(is_newer("v0.2.0", "0.1.99"));
        assert!(is_newer("1.0.0", "0.10.10"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(!is_newer("0.1.27", "0.1.27"));
        assert!(!is_newer("v0.1.26", "0.1.27"));
        assert!(!is_newer("0.1.28-rc1", "0.1.27"));
        assert!(!is_newer("latest", "0.1.27"));
    }

    #[test]
    fn install_needs_a_service_manager_a_target_a_writable_folder_and_the_switch() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("onebridge");
        std::fs::write(&binary, b"bin").unwrap();

        assert_eq!(unsupported_reason(true, &host(true), &binary), None);
        assert!(
            unsupported_reason(true, &host(false), &binary)
                .unwrap()
                .contains("systemd or launchd")
        );
        assert!(
            unsupported_reason(false, &host(true), &binary)
                .unwrap()
                .contains("ONEBRIDGE_SELF_UPDATE")
        );
        let no_target = Host {
            target: None,
            ..host(true)
        };
        assert!(
            unsupported_reason(true, &no_target, &binary)
                .unwrap()
                .contains("no release")
        );
        let missing = dir.path().join("gone").join("onebridge");
        assert_eq!(
            unsupported_reason(true, &host(true), &missing).as_deref(),
            Some("the binary folder is not writable")
        );
        // The probe file is gone again.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn three_starts_that_never_reach_ready_bring_the_old_binary_back() {
        let home = tempfile::tempdir().unwrap();
        let apps = tempfile::tempdir().unwrap();
        let binary = apps.path().join("onebridge");
        std::fs::write(&binary, b"new").unwrap();
        std::fs::write(sibling(&binary, ".prev"), b"old").unwrap();
        write_marker(
            home.path(),
            &Marker {
                from: "0.1.27".into(),
                to: "0.1.28".into(),
                attempts: 0,
                rollback_error: None,
            },
        )
        .unwrap();

        for attempt in 1..=MAX_ATTEMPTS {
            assert_eq!(
                on_start(home.path(), &binary, "0.1.28").unwrap(),
                StartAction::Continue
            );
            assert_eq!(read_marker(home.path()).unwrap().unwrap().attempts, attempt);
            assert_eq!(std::fs::read(&binary).unwrap(), b"new");
        }
        assert_eq!(
            on_start(home.path(), &binary, "0.1.28").unwrap(),
            StartAction::RolledBack
        );
        assert_eq!(std::fs::read(&binary).unwrap(), b"old");
        // The old binary starts without counting; its ready start ends the marker.
        assert_eq!(
            on_start(home.path(), &binary, "0.1.27").unwrap(),
            StartAction::Continue
        );
        assert_eq!(
            read_marker(home.path()).unwrap().unwrap().attempts,
            MAX_ATTEMPTS
        );
    }

    #[test]
    fn a_start_without_a_marker_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let apps = tempfile::tempdir().unwrap();
        let binary = apps.path().join("onebridge");
        std::fs::write(&binary, b"bin").unwrap();
        assert_eq!(
            on_start(home.path(), &binary, "0.1.27").unwrap(),
            StartAction::Continue
        );
        assert!(!home.path().join(MARKER).exists());
    }
}
