//! The start and stop sequence (PRD §5.12) and the commands that touch the store.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use futures::future::BoxFuture;
use ob_core::{
    Account, AccountId, AccountLease, ChatError, CredentialSink, EventSink, JobSpec, Kind,
    Provider, Secret,
};
use ob_router::RouterConfig;
use ob_server::{
    AppState, CfAccess, EventBus, ServerConfig,
    surface::{
        AccountImporter, Assembly, BuiltinProvider, ImportedAccount, InstanceFactory, InstanceSpec,
        SessionReset, Surface,
    },
    update,
};
use ob_store::{AccountPatch, AccountRow, ApiKey, MasterKey, MasterKeySource, Scope, Store};
use tokio::{net::TcpListener, sync::watch};

use crate::{
    cli::{AccountsCommand, Cli, KeysCommand},
    config::{Config, SettingsLookup},
    home::Home,
    jobs::{BackupJob, FreelaneProbeJob, RollupJob},
    schedule::Scheduler,
};

pub const BODY_LIMIT: usize = 8 * 1024 * 1024;
const EVENT_CAPACITY: usize = 1024;
/// Backup and rollup are short local SQLite work; a hung one must still end.
const MAINTENANCE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Generated media: 512 MiB on disk, kept for a day (the gsb cache was 128 MiB / 24 h).
const MEDIA_MAX_BYTES: u64 = 512 * 1024 * 1024;
const MEDIA_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// The first release check waits until start-up work is done.
const UPDATE_FIRST_CHECK: Duration = Duration::from_secs(30);

pub enum KeySource {
    Keychain,
    File(PathBuf),
}

impl KeySource {
    pub fn describe(&self) -> String {
        match self {
            KeySource::Keychain => "macOS Keychain (service onebridge)".to_string(),
            KeySource::File(path) => path.display().to_string(),
        }
    }

    pub fn load_or_create(&self) -> ob_store::Result<MasterKey> {
        MasterKey::load_or_create(match self {
            KeySource::Keychain => MasterKeySource::Keychain,
            KeySource::File(path) => MasterKeySource::File(path),
        })
    }
}

pub fn key_source(config: &Config, home: &Home) -> KeySource {
    if let Some(path) = &config.master_key_file.value {
        return KeySource::File(path.clone());
    }
    if cfg!(target_os = "macos") {
        KeySource::Keychain
    } else {
        KeySource::File(home.master_key_file())
    }
}

/// The `settings` table as a config layer. The store body lands with its own piece.
struct StoreSettings(Store);

impl SettingsLookup for StoreSettings {
    fn get(&self, key: &str) -> Option<String> {
        let value = self.0.setting(key).ok()??;
        match value {
            serde_json::Value::String(s) => Some(s),
            serde_json::Value::Bool(b) => Some(b.to_string()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }
}

pub fn open_store(config: &Config) -> Result<Store> {
    let home = Home::ensure(&config.home.value)?;
    let key = key_source(config, &home)
        .load_or_create()
        .context("loading the master key")?;
    Store::open(&home.db(), key).with_context(|| format!("opening {}", home.db().display()))
}

pub async fn run(cli: &Cli) -> Result<()> {
    let config = Config::load(cli, None).context("start: config")?;
    let home = Home::ensure(&config.home.value).context("start: home")?;
    let _lock = home.lock().context("start: lock")?;
    let key = key_source(&config, &home)
        .load_or_create()
        .context("start: master key")?;
    let store = Store::open(&home.db(), key).context("start: store")?;

    // The store may hold dashboard-edited settings that outrank defaults.
    let mut config = Config::load(cli, Some(&StoreSettings(store.clone())))
        .context("start: config (settings)")?;
    apply_stored_egress(&mut config, &store);
    serve_with(config, &home, store).await
}

/// Egress saved in Settings → Egress, for each provider the environment leaves unset: an
/// `ONEBRIDGE_EGRESS_<PROVIDER>` value always wins. Read once at start, like the environment.
fn apply_stored_egress(config: &mut Config, store: &Store) {
    let Ok(Some(serde_json::Value::Object(stored))) = store.setting("egress") else {
        return;
    };
    for provider in stored.keys() {
        if config.egress.contains_key(provider) {
            continue;
        }
        let Ok(Some(secret)) = store.secret_setting(&format!("egress.{provider}")) else {
            continue;
        };
        if let Some(url) = secret.expose_str().filter(|url| !url.is_empty()) {
            config.egress.insert(
                provider.clone(),
                crate::config::Value {
                    value: url.to_string(),
                    origin: crate::config::Origin::Settings,
                },
            );
        }
    }
}

/// Antigravity may leave `direct` from the Mac, whose IP is residential, and anywhere else
/// unless the operator set `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT=false` (default on since
/// 2026-12-10, owner: no setup, like FreePi).
fn antigravity_direct_allowed(config: &Config) -> bool {
    cfg!(target_os = "macos") || config.antigravity_allow_direct.value
}

/// `ONEBRIDGE_EGRESS_ANTIGRAVITY` when set, otherwise `direct` on every host.
fn antigravity_egress(config: &Config) -> String {
    config
        .egress
        .get("antigravity")
        .map_or_else(|| "direct".to_string(), |egress| egress.value.clone())
}

/// Expand-only migration at start: env/config egress rows (read-only), then the legacy
/// `egress` settings and per-account proxies. Idempotent; the old settings and columns stay.
fn prepare_egress(store: &Store, config: &Config) {
    let mut keep: Vec<String> = Vec::new();
    for (provider, value) in &config.egress {
        if value.origin == crate::config::Origin::Settings {
            continue;
        }
        keep.push(provider.clone());
        if let Err(error) = store.sync_env_egress(provider, &value.value) {
            tracing::warn!(provider, error = %error, "syncing an environment egress route failed");
        }
    }
    // An env var that is gone no longer owns its provider: drop the row so the provider
    // falls back to its setting or direct instead of keeping a proxy nobody configured.
    match store.remove_stale_env_egress(&keep) {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "removed stale environment egress rows"),
        Err(error) => tracing::warn!(error = %error, "removing stale environment egress failed"),
    }
    match store.migrate_legacy_egress() {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "migrated legacy egress settings"),
        Err(error) => tracing::warn!(error = %error, "migrating legacy egress failed"),
    }
}

async fn serve_with(config: Config, home: &Home, store: Store) -> Result<()> {
    prepare_egress(&store, &config);
    let bind = config.bind_addr().context("start: http bind")?;
    let events = EventBus::new(store.clone(), EVENT_CAPACITY);
    let cf_access = match (&config.cf_access_aud.value, &config.cf_access_team.value) {
        (Some(aud), Some(team)) => Some(CfAccess {
            aud: aud.clone(),
            team: team.clone(),
        }),
        _ => None,
    };
    let server_config = ServerConfig {
        bind,
        admin_key: config.admin_key.value.clone(),
        cf_access,
        body_limit: BODY_LIMIT,
        browser_login: config.browser_login.value,
        host_name: ob_server::host_name(),
        public_api: config.public_api.value,
    };
    let key_source = key_source(&config, home);
    let server_info = ob_server::surface::ServerInfo {
        bind: server_config.bind.ip().to_string(),
        port: server_config.bind.port(),
        admin_key_set: config.admin_key.value.is_some(),
        admin_key_origin: if config.admin_key.value.is_none() {
            "unset".to_string()
        } else {
            match config.admin_key.origin {
                crate::config::Origin::Cli => "cli",
                crate::config::Origin::Env => "env",
                _ => "config",
            }
            .to_string()
        },
        master_key_source: match &key_source {
            KeySource::Keychain => "keychain",
            KeySource::File(_) => "file",
        }
        .to_string(),
        master_key_file: match &key_source {
            KeySource::File(path) => Some(path.display().to_string()),
            KeySource::Keychain => None,
        },
        egress_env: config
            .egress
            .iter()
            .filter(|(_, value)| value.origin != crate::config::Origin::Settings)
            .map(|(provider, _)| provider.clone())
            .collect(),
    };
    let ready = Arc::new(AtomicBool::new(false));
    let binary = current_binary();
    let updater = update::Updater::new(
        update::UpdaterConfig {
            api_base: update::GITHUB_API.to_string(),
            repo: update::REPO.to_string(),
            current: env!("CARGO_PKG_VERSION").to_string(),
            // Without a known binary path there is nothing to replace.
            enabled: config.self_update.value && binary.is_some(),
            binary: binary.unwrap_or_default(),
            home: home.path().to_path_buf(),
            host: update::Host::detect(),
        },
        store.clone(),
        Arc::new(events.clone()),
    );

    // Provider crates are built here, not in ob-server: the HTTP crate only sees the
    // `Provider` trait (PRD §5.4).
    let credential_sink: Arc<dyn CredentialSink> = Arc::new(StoreCredentials {
        store: store.clone(),
    });
    let event_sink: Arc<dyn EventSink> = Arc::new(events.clone());
    // Generated media lives under the data dir. The signature key is derived from the master
    // key, so a media URL is not a credential and expires within an hour (PRD §6).
    let media = Arc::new(ob_server::media::MediaStore::new(
        home.media(),
        store.derive_key(b"onebridge:media-url"),
        MEDIA_MAX_BYTES,
        MEDIA_TTL,
    ));
    let BuiltProviders {
        builtins,
        extra_jobs,
        gemini,
    } = build_providers(
        &config,
        &store,
        Arc::clone(&credential_sink),
        Arc::clone(&event_sink),
        Arc::new(GeminiMediaStore {
            store: Arc::clone(&media),
        }),
    )?;
    let provider_jobs: Vec<Arc<dyn Provider>> = builtins
        .iter()
        .map(|builtin| Arc::clone(&builtin.provider))
        .collect();
    let mut importers: BTreeMap<String, Arc<dyn AccountImporter>> = BTreeMap::new();
    importers.insert("gemini".to_string(), Arc::new(GeminiImport));
    importers.insert("antigravity".to_string(), Arc::new(AntigravityImport));
    let session_reset: Arc<dyn SessionReset> = Arc::new(FreepiSessionReset {
        base_url: "https://api.freepi.ai".to_string(),
        provider_proxy: config.egress.get("freepi").map(|value| value.value.clone()),
    });
    let lease: Arc<dyn AccountLease> = Arc::new(build_agy_lease(&store));
    // One notifier for the worker and the dashboard's test endpoint, so a test message
    // proves the same token, chat id and retry path as a real alert.
    let notifier = Arc::new(crate::notify::Notifier::new(
        store.clone(),
        events.clone(),
        Arc::new(crate::notify::HttpTelegram::new()),
        Arc::new(crate::notify::StoreNotificationState::new(store.clone())),
    ));
    let utc_offset_minutes = utc_offset_minutes(&config.tz.value, jiff::Timestamp::now());
    let surface = Surface::assemble(Assembly {
        store: store.clone(),
        events: Arc::new(events.clone()),
        router_config: RouterConfig::default(),
        providers: builtins,
        enabled: config.providers.value.clone(),
        instance_factory: Some(Arc::new(OpenaiInstances)),
        importers,
        session_reset: Some(session_reset),
        notifier: Some(Arc::clone(&notifier) as Arc<dyn ob_server::surface::Notifier>),
        media: Some(Arc::clone(&media)),
        lease: Some(lease),
        utc_offset_minutes,
        live_catalog_ttl: ob_server::surface::LIVE_CATALOG_TTL,
        server: server_info,
        importer: Some(Arc::new(crate::import::HttpImporter::for_user(
            store.clone(),
            std::env::vars().collect(),
        ))),
    })
    .await
    .map_err(anyhow::Error::msg)
    .context("start: providers")?;
    // Egress routes are a first-class object now; the supervisor owns every enabled tunnel.
    let supervisor =
        crate::tunnel::Supervisor::new(store.clone(), crate::tunnel::TunnelConfig::default());
    surface.attach_tunnel_controller(supervisor.clone());
    tokio::spawn(Arc::clone(&supervisor).run());
    // Health of every route every 60 s, on top of the explicit Test button.
    {
        let surface = surface.clone();
        tokio::spawn(async move {
            loop {
                surface.check_all_egress().await;
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
    }
    // One install before the first request: the media, agy and peer tools.
    crate::mcp_hooks::install(surface.clone(), Arc::clone(&media), gemini);
    // Score the auto profiles before the first request, not a minute later (PRD §5.16).
    surface.push_auto_stats();
    // The first model health sweep, a minute after start; later ones follow each catalog sync.
    surface.spawn_startup_health_sweep();

    let state = AppState {
        store: store.clone(),
        events: events.clone(),
        config: Arc::new(server_config),
        ready: ready.clone(),
        surface: surface.clone(),
    };

    let sink: Arc<dyn EventSink> = Arc::new(events.clone());
    let mut scheduler = Scheduler::new(sink, &config.tz.value).context("start: jobs")?;
    scheduler.add_daily(
        "backup",
        3,
        15,
        MAINTENANCE_TIMEOUT,
        Arc::new(BackupJob::new(store.clone(), home.backups())),
    );
    scheduler.add_daily(
        "rollup",
        3,
        0,
        MAINTENANCE_TIMEOUT,
        Arc::new(RollupJob::new(store.clone(), utc_offset_minutes)),
    );
    for spec in surface.jobs() {
        scheduler.add(spec);
    }
    // Auto scores every minute; the bench job checks the stored hour and nightly budget.
    scheduler.add(JobSpec {
        name: "auto_stats",
        every: ob_server::auto::STATS_EVERY,
        timeout: Duration::from_secs(30),
        job: Arc::new(ob_server::auto::StatsJob::new(surface.clone())),
    });
    scheduler.add(JobSpec {
        name: "bench_nightly",
        every: ob_server::bench::NIGHTLY_EVERY,
        timeout: Duration::from_secs(60 * 60),
        job: Arc::new(ob_server::bench::NightlyJob::new(surface.clone())),
    });
    for spec in extra_jobs {
        scheduler.add(spec);
    }
    scheduler.add(updater.job());
    for provider in provider_jobs {
        for spec in provider.jobs() {
            scheduler.add(spec);
        }
    }
    let (stop_tx, stop_rx) = watch::channel(false);
    let mut scheduler_stop = stop_rx.clone();
    let scheduler = tokio::spawn(scheduler.run(async move {
        let _ = scheduler_stop.changed().await;
    }));
    let worker = (*notifier).clone();
    let notifier_task = tokio::spawn(worker.run(stop_rx));

    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("start: http bind {bind}"))?;
    let app = ob_server::app_with_updater(state.clone(), Arc::clone(&updater));
    ready.store(true, Ordering::SeqCst);
    tracing::info!(%bind, providers = ?config.providers.value, "onebridge ready");
    updater.reached_ready();
    // The first release check shortly after start; the scheduler repeats it every 6 h.
    {
        let updater = Arc::clone(&updater);
        tokio::spawn(async move {
            tokio::time::sleep(UPDATE_FIRST_CHECK).await;
            let _ = updater.check().await;
        });
    }

    let restart = Arc::clone(&updater);
    let shutdown = async move {
        tokio::select! {
            _ = shutdown_signal() => {}
            _ = restart.restart_requested() => {}
        }
    };
    let served = ob_server::serve(listener, app, shutdown).await;
    let _ = stop_tx.send(true);
    let _ = scheduler.await;
    let _ = notifier_task.await;
    let closed = store.close();
    served.context("serve: http")?;
    closed.context("stop: store close")?;
    if updater.restart_pending() {
        // The new binary is in place; the service manager starts it on this exit code.
        tracing::info!("exiting for the update restart");
        std::process::exit(update::EXIT_CODE);
    }
    Ok(())
}

/// The update start check for `onebridge serve`, run in `main` before clap and config so a
/// release that fails on its flags or config still counts its start
/// (docs/specs/self-update.md §4). Any other command never counts and never rolls back.
pub fn early_start(
    args: &[String],
    env: &BTreeMap<String, String>,
    binary: &Path,
    version: &str,
) -> update::StartAction {
    let Some(home_flag) = serve_home_flag(args) else {
        return update::StartAction::Continue;
    };
    let cli = home_flag
        .map(|home| BTreeMap::from([("ONEBRIDGE_HOME", home)]))
        .unwrap_or_default();
    let Ok(home) = crate::config::home_from(&cli, env) else {
        return update::StartAction::Continue;
    };
    if !home.join("update.json").is_file() {
        return update::StartAction::Continue;
    }
    // The daemon lock, held only for the marker update: a second process never counts while
    // a running daemon holds it, and two starts cannot both read and write the marker.
    let Ok(file) = crate::home::open_private(&home.join(".lock")) else {
        return update::StartAction::Continue;
    };
    let mut lock = fd_lock::RwLock::new(file);
    let Ok(_guard) = lock.try_write() else {
        return update::StartAction::Continue;
    };
    match update::on_start(&home, binary, version) {
        Ok(action) => action,
        Err(error) => {
            eprintln!("onebridge: error: update start check failed: {error}");
            update::StartAction::Continue
        }
    }
}

/// `Some(--home value)` when `args` run `serve`, named or as the default command; `None` for
/// any other command and for `--help`/`--version`. Mirrors the global flags in `cli.rs`.
fn serve_home_flag(args: &[String]) -> Option<Option<String>> {
    const VALUED: &[&str] = &["--host", "--port", "--admin-key", "--tz", "--providers"];
    let mut home = None;
    let mut command: Option<&str> = None;
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-h" | "--help" | "-V" | "--version" => return None,
            "--home" => home = rest.next().cloned(),
            flag if VALUED.contains(&flag) => {
                rest.next();
            }
            flag if flag.starts_with("--home=") => {
                home = Some(flag["--home=".len()..].to_string());
            }
            flag if flag.starts_with('-') => {}
            word => {
                command.get_or_insert(word);
            }
        }
    }
    matches!(command, None | Some("serve")).then_some(home)
}

/// Runs [`early_start`] for this process. `Some(code)` means exit now.
pub fn start_check() -> Option<std::process::ExitCode> {
    let binary = current_binary()?;
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let env: BTreeMap<String, String> = std::env::vars().collect();
    match early_start(&args, &env, &binary, env!("CARGO_PKG_VERSION")) {
        update::StartAction::Continue => None,
        update::StartAction::RolledBack => {
            eprintln!(
                "onebridge: this release never reached ready; restored onebridge.prev, exiting {} for a restart",
                update::EXIT_CODE
            );
            Some(std::process::ExitCode::from(update::EXIT_CODE as u8))
        }
        update::StartAction::RollbackFailed(error) => {
            // Starts anyway: the dashboard shows the error once the store is open.
            eprintln!("onebridge: error: {error}");
            None
        }
    }
}

/// The running binary, symlinks resolved so the swap replaces the real file.
fn current_binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(std::fs::canonicalize(&exe).unwrap_or(exe))
}

// --- provider assembly --------------------------------------------------------------------

fn build_providers(
    config: &Config,
    store: &Store,
    sink: Arc<dyn CredentialSink>,
    events: Arc<dyn EventSink>,
    media: Arc<dyn ob_gemini::media::MediaStore>,
) -> Result<BuiltProviders> {
    let http_for = |provider: &str| ob_core::http::HttpOpts {
        proxy: config.egress.get(provider).map(|value| value.value.clone()),
        ..ob_core::http::HttpOpts::default()
    };
    let mut builtins: Vec<BuiltinProvider> = Vec::new();
    let mut extra_jobs: Vec<JobSpec> = Vec::new();

    let auto_ad = store
        .setting("provider.freepi.settings")
        .ok()
        .flatten()
        .and_then(|value| value.get("auto_ad").and_then(serde_json::Value::as_bool))
        .unwrap_or(true);
    let mut freepi_config = ob_freepi::FreepiConfig {
        http: http_for("freepi"),
        auto_ad,
        ..ob_freepi::FreepiConfig::default()
    };
    freepi_config.identity.timezone = config.tz.value.clone();
    let freepi = ob_freepi::FreepiProvider::new(Arc::clone(&sink), freepi_config)
        .map_err(|error| anyhow::anyhow!("freepi provider: {error}"))?;
    builtins.push(BuiltinProvider {
        provider: Arc::new(freepi),
        kind: "freepi".to_string(),
        display: "FreePi".to_string(),
    });

    let commandcode = ob_commandcode::CommandcodeProvider::new(ob_commandcode::CommandcodeConfig {
        http: http_for("commandcode"),
        ..ob_commandcode::CommandcodeConfig::default()
    })
    .map_err(|error| anyhow::anyhow!("commandcode provider: {error}"))?;
    builtins.push(BuiltinProvider {
        provider: Arc::new(commandcode),
        kind: "commandcode".to_string(),
        display: "Command Code".to_string(),
    });

    let gemini = Arc::new(
        ob_gemini::GeminiProvider::new(
            ob_gemini::GeminiConfig::default(),
            ob_gemini::GeminiDeps {
                sink: Some(Arc::clone(&sink)),
                events: Some(Arc::clone(&events)),
                media_store: Some(media),
                browser: None,
            },
        )
        .map_err(|error| anyhow::anyhow!("gemini provider: {error}"))?,
    );
    // The dashboard's `default_effort` survives a restart (PATCH applies it live).
    if let Some(settings) = store.setting("provider.gemini.settings").ok().flatten() {
        gemini.apply_settings(&settings);
    }
    builtins.push(BuiltinProvider {
        provider: gemini.clone(),
        kind: "gemini".to_string(),
        display: "Gemini".to_string(),
    });

    let probe_enabled = store
        .setting("provider.free.settings")
        .ok()
        .flatten()
        .and_then(|value| {
            value
                .get("probe_enabled")
                .and_then(serde_json::Value::as_bool)
        })
        .unwrap_or(false);
    let freelane = Arc::new(
        ob_freelane::FreelaneProvider::new(ob_freelane::FreelaneConfig {
            probe_enabled,
            http: http_for("free"),
            ..ob_freelane::FreelaneConfig::default()
        })
        .map_err(|error| anyhow::anyhow!("free lane provider: {error}"))?,
    );
    // Probe verdicts survive a restart: a model hidden by the last round stays hidden until
    // a probe passes again (PRD §5.6.1).
    if let Ok(rows) = store.probe_reports("free") {
        freelane.set_probe_reports(
            rows.into_iter()
                .map(|row| ob_freelane::ProbeReport {
                    model: row.model,
                    state: match row.state.as_str() {
                        "available" => ob_freelane::ProbeState::Available,
                        "unavailable" => ob_freelane::ProbeState::Unavailable,
                        _ => ob_freelane::ProbeState::Unknown,
                    },
                    checked_at_ms: row.checked_at_ms,
                    detail: row.detail,
                })
                .collect(),
        );
    }
    extra_jobs.push(JobSpec {
        name: "freelane_probe",
        every: Duration::from_secs(60 * 60),
        timeout: Duration::from_secs(10 * 60),
        job: Arc::new(FreelaneProbeJob::new(Arc::clone(&freelane), store.clone())),
    });
    builtins.push(BuiltinProvider {
        provider: freelane,
        kind: "free".to_string(),
        display: "Free lane".to_string(),
    });

    // Antigravity is in the default provider list and goes `direct` unless an egress is set
    // (owner 2026-12-10: no setup, like FreePi; PRD §5.6.1 safeguard 5 is now the operator's
    // `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT=false`). Build it when listed, and on the Mac build
    // it anyway: adding an account through Login with Google must work even though the lane
    // is off (login ≠ serving inference, PRD §5.6.3). Building it does not enable it; `rebuild`
    // adds a provider to the router only while it is enabled.
    let antigravity_requested = config.providers.value.iter().any(|id| id == "antigravity")
        || config.egress.contains_key("antigravity");
    if antigravity_requested || cfg!(target_os = "macos") {
        let mut antigravity_config = ob_antigravity::AntigravityConfig::from_env();
        antigravity_config.egress = Some(antigravity_egress(config));
        antigravity_config.allow_direct = antigravity_direct_allowed(config);
        // Round 6: a ban signal on one account pauses the lane; the switch persists it,
        // alerts the owner and reads the owner's resume from Settings.
        let switch: Arc<dyn ob_antigravity::LaneSwitch> = Arc::new(StoreLaneSwitch {
            store: store.clone(),
            events: Arc::clone(&events),
        });
        let breaker = Arc::new(ob_antigravity::LaneBreaker::new(
            Some(switch),
            persisted_lane_trip(store),
        ));
        let antigravity = ob_antigravity::AntigravityProvider::new(antigravity_config)
            .map_err(|error| anyhow::anyhow!("antigravity provider: {error}"))?
            .with_credential_sink(Arc::clone(&sink))
            .with_lease(Arc::new(build_agy_lease(store)))
            .with_breaker(breaker);
        builtins.push(BuiltinProvider {
            // Shared, so its background token refresh job can reach it.
            provider: antigravity.into_shared(),
            kind: "antigravity".to_string(),
            display: "Antigravity".to_string(),
        });
    }

    for provider in &config.providers.value {
        if !matches!(
            provider.as_str(),
            "freepi" | "commandcode" | "openai-compat" | "gemini" | "free" | "antigravity"
        ) {
            tracing::warn!(
                provider = %provider,
                "provider is not available in this build yet; skipping"
            );
        }
    }
    Ok(BuiltProviders {
        builtins,
        extra_jobs,
        gemini: Some(gemini),
    })
}

/// Everything `build_providers` hands back: the registered providers, the jobs only they know
/// about, and the concrete Gemini handle the MCP media tools call.
struct BuiltProviders {
    builtins: Vec<BuiltinProvider>,
    extra_jobs: Vec<JobSpec>,
    gemini: Option<Arc<ob_gemini::GeminiProvider>>,
}

/// `openai-compat` instances registered from the dashboard, built without a restart.
struct OpenaiInstances;

impl InstanceFactory for OpenaiInstances {
    fn build(&self, spec: &InstanceSpec) -> std::result::Result<Arc<dyn Provider>, ChatError> {
        use ob_core::Model;
        use ob_openai_compat::{AuthKind, InstanceConfig, Mode, ModelSource};

        let mut config = InstanceConfig::new(&spec.id, &spec.base_url);
        config.auth = match spec.auth_kind.as_str() {
            "bearer" => AuthKind::Bearer,
            "header" => AuthKind::Header,
            _ => AuthKind::None,
        };
        config.auth_header = spec.auth_header.clone();
        config.secret = spec.secret.clone();
        config.headers = spec.headers.clone().into_iter().collect();
        config.egress = spec.egress.clone();
        config.model_source = if spec.model_source == "static" {
            ModelSource::Static(
                spec.models
                    .iter()
                    .map(|id| Model {
                        id: id.clone(),
                        display: None,
                        context: None,
                        caps: Default::default(),
                    })
                    .collect(),
            )
        } else {
            ModelSource::Fetch
        };
        config.mode = if spec.mode == "strict" {
            Mode::Strict
        } else {
            Mode::Passthrough
        };
        let provider = ob_openai_compat::OpenaiCompatProvider::new(config)?;
        Ok(Arc::new(provider))
    }
}

/// Pasted Gemini cookies (a raw `Cookie` header or the gsb credential JSON). The provider
/// crate owns the format; this only reads public identity facts for the account row.
struct GeminiImport;

impl AccountImporter for GeminiImport {
    fn inspect(
        &self,
        provider: &str,
        secret: &Secret,
    ) -> std::result::Result<ImportedAccount, ChatError> {
        if provider != "gemini" {
            return Err(ChatError::new(
                Kind::BadRequest,
                "this importer only reads Gemini credentials",
            ));
        }
        let account = Account {
            id: AccountId("pending".to_string()),
            provider: "gemini".to_string(),
            name: "pending".to_string(),
            label: None,
            group: None,
            plan: None,
            priority: 0,
            status: ob_core::AccountStatus::Active,
            proxy_url: None,
            secret: secret.clone(),
            meta: serde_json::json!({}),
        };
        let credential = ob_gemini::Credential::from_account(&account)?;
        let mut meta = serde_json::json!({});
        if let Some(email) = &credential.email {
            meta["email"] = serde_json::json!(email);
        }
        if credential.auth_user > 0 {
            meta["auth_user"] = serde_json::json!(credential.auth_user);
        }
        Ok(ImportedAccount {
            identity: credential.email.clone(),
            meta,
            name: credential.email,
        })
    }
}

/// Pasted Antigravity refresh-token JSON (the shape `agy` and the login flow write).
struct AntigravityImport;

impl AccountImporter for AntigravityImport {
    fn inspect(
        &self,
        provider: &str,
        secret: &Secret,
    ) -> std::result::Result<ImportedAccount, ChatError> {
        if provider != "antigravity" {
            return Err(ChatError::new(
                Kind::BadRequest,
                "this importer only reads Antigravity credentials",
            ));
        }
        let credential = ob_antigravity::Credential::from_secret(secret, &serde_json::json!({}))?;
        if !credential.can_refresh() {
            return Err(ChatError::new(
                Kind::Auth,
                "the Antigravity credential has no refresh token",
            )
            .with_code("credential_rejected"));
        }
        let mut meta = serde_json::json!({});
        if let Some(email) = &credential.email {
            meta["email"] = serde_json::json!(email);
        }
        if let Some(project) = &credential.project_id {
            meta["project_id"] = serde_json::json!(project);
        }
        let identity = credential
            .email
            .clone()
            .or_else(|| credential.refresh_token.as_deref().map(ob_agy::fingerprint));
        Ok(ImportedAccount {
            identity,
            meta,
            name: credential.email,
        })
    }
}

/// The provider's media bytes go through the server's content-addressed store, so an MCP tool
/// and the HTTP route name the same file without either keeping its own copy.
struct GeminiMediaStore {
    store: Arc<ob_server::media::MediaStore>,
}

#[async_trait::async_trait]
impl ob_gemini::media::MediaStore for GeminiMediaStore {
    async fn save(
        &self,
        kind: ob_core::provider::MediaKind,
        mime: &str,
        bytes: bytes::Bytes,
    ) -> std::result::Result<String, ChatError> {
        let label = match kind {
            ob_core::provider::MediaKind::Image => "image",
            ob_core::provider::MediaKind::Video => "video",
        };
        self.store.save(label, mime, &bytes).map_err(|error| {
            ChatError::new(Kind::Upstream, error.to_string()).with_code("media_not_saved")
        })
    }
}

/// Settings key of the lane on/off switch the dashboard already shows.
const ANTIGRAVITY_ENABLED_KEY: &str = "provider.antigravity.enabled";
/// Settings key of the persisted lane pause: `{account_id, code, at_ms}`, `null` once resumed.
const ANTIGRAVITY_PAUSE_KEY: &str = "antigravity.lane_pause";

/// Persists an Antigravity lane pause and alerts the owner (round 6). The pause turns the
/// lane off in Settings, so the dashboard shows it off and a restart keeps it off; turning the
/// lane back on there is the owner's explicit resume.
struct StoreLaneSwitch {
    store: Store,
    events: Arc<dyn EventSink>,
}

impl ob_antigravity::LaneSwitch for StoreLaneSwitch {
    fn paused(&self, trip: &ob_antigravity::LaneTrip) {
        if let Err(error) = self
            .store
            .set_setting(ANTIGRAVITY_ENABLED_KEY, &serde_json::json!(false))
        {
            tracing::error!(%error, "could not turn the paused antigravity lane off");
        }
        let record = serde_json::json!({
            "account_id": trip.account.0,
            "code": trip.code,
            "at_ms": trip.at_ms,
        });
        if let Err(error) = self.store.set_setting(ANTIGRAVITY_PAUSE_KEY, &record) {
            tracing::error!(%error, "could not persist the antigravity lane pause");
        }
        tracing::error!(code = %trip.code, account = %trip.account.0, "antigravity lane paused");
        self.events.emit(ob_core::Event {
            ts_ms: trip.at_ms,
            level: ob_core::Level::Error,
            kind: "provider.lane_paused".to_string(),
            provider: Some("antigravity".to_string()),
            account_id: Some(trip.account.clone()),
            request_id: None,
            message: format!(
                "antigravity lane paused after {}; turn the lane back on to resume",
                trip.code
            ),
            data: serde_json::json!({"provider": "antigravity", "code": trip.code}),
        });
    }

    fn resumed(&self) -> bool {
        let on = matches!(
            self.store.setting(ANTIGRAVITY_ENABLED_KEY),
            Ok(Some(serde_json::Value::Bool(true)))
        );
        if on {
            let _ = self
                .store
                .set_setting(ANTIGRAVITY_PAUSE_KEY, &serde_json::Value::Null);
        }
        on
    }
}

/// A pause recorded before this start that the owner has not resumed yet.
fn persisted_lane_trip(store: &Store) -> Option<ob_antigravity::LaneTrip> {
    let record = store.setting(ANTIGRAVITY_PAUSE_KEY).ok().flatten()?;
    let code = record.get("code")?.as_str()?.to_string();
    let resumed = matches!(
        store.setting(ANTIGRAVITY_ENABLED_KEY),
        Ok(Some(serde_json::Value::Bool(true)))
    );
    if resumed {
        return None;
    }
    Some(ob_antigravity::LaneTrip {
        account: AccountId(
            record
                .get("account_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        code,
        at_ms: record
            .get("at_ms")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or_default(),
    })
}

/// Accounts the `agy` CLI owns: flagged `linked_to_agy`, or (on the Mac) carrying the refresh
/// token of a saved agy profile. Leased accounts are never used or refreshed (PRD §5.7).
///
/// The set follows agy at run time (round 6): it is rebuilt as soon as agyp rewrites its
/// profile index, and at least every [`LEASE_RESCAN`] for accounts added to the store.
struct AgyLease {
    store: Store,
    vault_dir: Option<PathBuf>,
    state: std::sync::Mutex<LeaseState>,
}

struct LeaseState {
    leased: HashSet<AccountId>,
    index_mtime: Option<std::time::SystemTime>,
    scanned_at: std::time::Instant,
}

/// Longest a store-side change (a new account carrying an agy profile's token) waits before
/// the lease sees it; a change to agy's profile index is seen on the next check.
const LEASE_RESCAN: Duration = Duration::from_secs(5);

impl AgyLease {
    fn index_mtime(&self) -> Option<std::time::SystemTime> {
        let dir = self.vault_dir.as_ref()?;
        std::fs::metadata(dir.join("profiles.json"))
            .and_then(|meta| meta.modified())
            .ok()
    }
}

impl AccountLease for AgyLease {
    fn is_leased(&self, account: &AccountId) -> bool {
        let mtime = self.index_mtime();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if mtime != state.index_mtime || state.scanned_at.elapsed() >= LEASE_RESCAN {
            state.leased = scan_agy_lease(&self.store, self.vault_dir.as_deref());
            state.index_mtime = mtime;
            state.scanned_at = std::time::Instant::now();
        }
        state.leased.contains(account)
    }
}

fn build_agy_lease(store: &Store) -> AgyLease {
    let vault_dir = if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Some(
            std::env::var_os("AGYP_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".agy-profiler")),
        )
    } else {
        None
    };
    build_agy_lease_with(store, vault_dir)
}

fn build_agy_lease_with(store: &Store, vault_dir: Option<PathBuf>) -> AgyLease {
    let lease = AgyLease {
        store: store.clone(),
        vault_dir,
        state: std::sync::Mutex::new(LeaseState {
            leased: HashSet::new(),
            index_mtime: None,
            scanned_at: std::time::Instant::now(),
        }),
    };
    {
        let mut state = lease
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.index_mtime = lease.index_mtime();
        state.leased = scan_agy_lease(store, lease.vault_dir.as_deref());
    }
    lease
}

fn scan_agy_lease(store: &Store, vault_dir: Option<&Path>) -> HashSet<AccountId> {
    let mut fingerprints = HashSet::new();
    if let Some(dir) = vault_dir {
        let vault = ob_agy::Vault::new(dir.to_path_buf(), &ob_agy::keyring::SystemKeyring);
        if let Ok(index) = vault.load_index() {
            for profile in index.profiles {
                if !profile.fingerprint.trim().is_empty() {
                    fingerprints.insert(profile.fingerprint.to_ascii_lowercase());
                }
            }
        }
    }
    let mut leased = HashSet::new();
    for row in store.list_accounts().unwrap_or_default() {
        if row.provider != "antigravity" {
            continue;
        }
        if row
            .meta
            .get("linked_to_agy")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            leased.insert(row.id.clone());
            continue;
        }
        if fingerprints.is_empty() {
            continue;
        }
        let Ok(account) = store.load_account(&row.id) else {
            continue;
        };
        let Ok(credential) =
            ob_antigravity::Credential::from_secret(&account.secret, &account.meta)
        else {
            continue;
        };
        if let Some(token) = credential.refresh_token
            && fingerprints.contains(&ob_agy::fingerprint(&token).to_ascii_lowercase())
        {
            leased.insert(row.id.clone());
        }
    }
    leased
}

/// Persists every credential a provider rotates (PRD §5.5, §8).
struct StoreCredentials {
    store: Store,
}

#[async_trait::async_trait]
impl CredentialSink for StoreCredentials {
    async fn save(
        &self,
        account: &AccountId,
        secret: Secret,
        meta_patch: Option<serde_json::Value>,
    ) -> std::result::Result<(), ChatError> {
        let store = self.store.clone();
        let account = account.clone();
        tokio::task::spawn_blocking(move || {
            store
                .save_secret(&account, &secret)
                .map_err(|error| format!("saving the credential: {error}"))?;
            if let Some(meta_patch) = meta_patch {
                store
                    .update_account(
                        &account,
                        AccountPatch {
                            meta_patch: Some(meta_patch),
                            ..AccountPatch::default()
                        },
                    )
                    .map_err(|error| format!("saving account metadata: {error}"))?;
            }
            Ok::<(), String>(())
        })
        .await
        .map_err(|error| ChatError::new(Kind::Upstream, format!("credential task: {error}")))?
        .map_err(|error| ChatError::new(Kind::Upstream, error).with_code("credential_not_saved"))
    }
}

/// FreePi `/session/reset` (PRD §5.6.1): releases the account's other sessions so the next
/// request can take one of its four slots. The provider keeps its own single-flight reset
/// on a 409; this is the owner-triggered action from the dashboard.
struct FreepiSessionReset {
    base_url: String,
    provider_proxy: Option<String>,
}

impl FreepiSessionReset {
    /// `direct` is the store's sentinel, not a URL: a reset for a direct account must not
    /// hand it to reqwest (which would retry it as `http://direct`) nor fall back to the
    /// provider proxy. Only an explicit proxy or, with no account value, the provider one.
    fn proxy(&self, account: &Account) -> Option<String> {
        match account.proxy_url.as_deref() {
            Some("direct") => None,
            Some(url) if !url.trim().is_empty() => Some(url.trim().to_string()),
            _ => self.provider_proxy.clone(),
        }
    }
}

impl SessionReset for FreepiSessionReset {
    fn reset<'a>(
        &'a self,
        account: &'a Account,
    ) -> BoxFuture<'a, std::result::Result<(), ChatError>> {
        Box::pin(async move {
            let opts = ob_core::http::HttpOpts {
                proxy: self.proxy(account),
                ..ob_core::http::HttpOpts::default()
            };
            let client = ob_core::http::client(&opts).map_err(ob_core::http::from_reqwest_error)?;
            let mut request = client
                .post(format!(
                    "{}/session/reset",
                    self.base_url.trim_end_matches('/')
                ))
                .header(
                    reqwest::header::AUTHORIZATION,
                    format!("Bearer {}", account.secret.expose_str().unwrap_or_default()),
                );
            if let Some(session) = account
                .meta
                .get("session_id")
                .and_then(serde_json::Value::as_str)
            {
                request = request.header("x-session-id", session);
            }
            let response = request
                .send()
                .await
                .map_err(ob_core::http::from_reqwest_error)?;
            if !response.status().is_success() {
                return Err(ChatError::new(
                    Kind::Upstream,
                    format!("FreePi session reset answered {}", response.status()),
                )
                .with_code("reset_failed"));
            }
            Ok(())
        })
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "SIGTERM handler unavailable; waiting for Ctrl-C");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

pub fn export_key(cli: &Cli, file: &Path) -> Result<()> {
    let config = Config::load(cli, None)?;
    let home = Home::ensure(&config.home.value)?;
    if file.exists() {
        bail!("refusing to overwrite {}", file.display());
    }
    key_source(&config, &home)
        .load_or_create()
        .context("loading the master key")?
        .export(file)?;
    println!("master key exported to {} (0600)", file.display());
    Ok(())
}

pub fn keys(cli: &Cli, cmd: KeysCommand) -> Result<()> {
    let config = Config::load(cli, None)?;
    let store = open_store(&config)?;
    match cmd {
        KeysCommand::List => {
            let keys = store.list_api_keys()?;
            if keys.is_empty() {
                println!("no API keys");
                return Ok(());
            }
            println!(
                "{:<36} {:<20} {:<32} {:<24} STATE",
                "ID", "NAME", "SCOPES", "LAST USED"
            );
            for key in keys {
                println!(
                    "{:<36} {:<20} {:<32} {:<24} {}",
                    key.id,
                    key.name,
                    scopes_label(&key),
                    timestamp(key.last_used_at_ms),
                    if key.revoked_at_ms.is_some() {
                        "revoked"
                    } else {
                        "active"
                    }
                );
            }
        }
        KeysCommand::Create { name, scopes } => {
            let scopes = scopes
                .iter()
                .map(|s| parse_scope(s))
                .collect::<Result<Vec<_>>>()?;
            let (key, token) = store.create_api_key(&name, scopes)?;
            let token = token
                .expose_str()
                .context("generated token was not UTF-8")?;
            println!("created API key {} ({})", key.id, key.name);
            println!("token (shown once): {token}");
        }
        KeysCommand::Revoke { id } => {
            store.revoke_api_key(&id)?;
            println!("revoked API key {id}");
        }
    }
    Ok(())
}

pub fn accounts(cli: &Cli, cmd: AccountsCommand) -> Result<()> {
    let config = Config::load(cli, None)?;
    let store = open_store(&config)?;
    match cmd {
        AccountsCommand::List => {
            let accounts = store.list_accounts()?;
            if accounts.is_empty() {
                println!("no accounts");
                return Ok(());
            }
            println!(
                "{:<36} {:<12} {:<22} {:<12} {:<12} {:<10} SECRET",
                "ID", "PROVIDER", "NAME", "PLAN", "STATUS", "PRIORITY"
            );
            for account in accounts {
                print_account(&account);
            }
        }
    }
    Ok(())
}

fn print_account(account: &AccountRow) {
    println!(
        "{:<36} {:<12} {:<22} {:<12} {:<12} {:<10} ****{}",
        account.id.0,
        account.provider,
        account.name,
        account.plan.as_deref().unwrap_or("-"),
        format!("{:?}", account.status).to_ascii_lowercase(),
        account.priority,
        account.secret_last4
    );
}

pub fn parse_scope(s: &str) -> Result<Scope> {
    match s {
        "pool" => Ok(Scope::Pool),
        "mcp" => Ok(Scope::Mcp),
        "mcp:admin" => Ok(Scope::McpAdmin),
        _ => match s.split_once(':') {
            Some(("group", group)) if !group.is_empty() => Ok(Scope::Group(group.to_string())),
            Some(("account", id)) if !id.is_empty() => {
                Ok(Scope::Account(AccountId(id.to_string())))
            }
            _ => bail!("unknown scope {s:?}; use pool, group:<g>, account:<id>, mcp, mcp:admin"),
        },
    }
}

pub fn scopes_label(key: &ApiKey) -> String {
    key.scopes
        .iter()
        .map(|scope| match scope {
            Scope::Pool => "pool".to_string(),
            Scope::Group(g) => format!("group:{g}"),
            Scope::Account(id) => format!("account:{}", id.0),
            Scope::Mcp => "mcp".to_string(),
            Scope::McpAdmin => "mcp:admin".to_string(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn timestamp(ms: Option<i64>) -> String {
    let Some(ms) = ms else {
        return "-".to_string();
    };
    jiff::Timestamp::from_millisecond(ms)
        .map(|t| t.to_string())
        .unwrap_or_else(|_| ms.to_string())
}

/// The zone's UTC offset at `now`, in minutes; 0 for an unknown zone.
fn utc_offset_minutes(zone: &str, now: jiff::Timestamp) -> i32 {
    jiff::tz::TimeZone::get(zone)
        .map(|tz| tz.to_offset(now).seconds() / 60)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ob_core::Secret;

    fn marker(home: &Path, attempts: u32) {
        std::fs::write(
            home.join("update.json"),
            format!(r#"{{"from":"0.1.27","to":"0.1.28","attempts":{attempts}}}"#),
        )
        .unwrap();
    }

    fn attempts(home: &Path) -> u64 {
        let marker: serde_json::Value =
            serde_json::from_slice(&std::fs::read(home.join("update.json")).unwrap()).unwrap();
        marker["attempts"].as_u64().unwrap()
    }

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_string()).collect()
    }

    #[test]
    fn a_serve_start_counts_before_flags_and_config_are_read() {
        let home = tempfile::tempdir().unwrap();
        let apps = tempfile::tempdir().unwrap();
        let binary = apps.path().join("onebridge");
        std::fs::write(&binary, b"new").unwrap();
        std::fs::write(apps.path().join("onebridge.prev"), b"old").unwrap();
        marker(home.path(), 0);
        let h = home.path().to_str().unwrap();
        let env = BTreeMap::new();

        // A flag this release no longer understands: clap fails after the check counted.
        let args = argv(&["onebridge", "serve", "--home", h, "--port", "not-a-port"]);
        assert_eq!(
            early_start(&args, &env, &binary, "0.1.28"),
            update::StartAction::Continue
        );
        assert_eq!(attempts(home.path()), 1);
        assert!(<Cli as clap::Parser>::try_parse_from(&args).is_err());

        // `--home=` and a bare `onebridge` (which serves) count too.
        let home_flag = format!("--home={h}");
        early_start(&argv(&["onebridge", &home_flag]), &env, &binary, "0.1.28");
        assert_eq!(attempts(home.path()), 2);

        // ONEBRIDGE_HOME is the home when no flag names one.
        let env_home = BTreeMap::from([("ONEBRIDGE_HOME".to_string(), h.to_string())]);
        let serve = argv(&["onebridge", "--host", "127.0.0.1", "serve"]);
        early_start(&serve, &env_home, &binary, "0.1.28");
        assert_eq!(attempts(home.path()), 3);
        assert_eq!(
            early_start(&serve, &env_home, &binary, "0.1.28"),
            update::StartAction::RolledBack,
            "the 4th start finds 3 failed starts"
        );
        assert_eq!(std::fs::read(&binary).unwrap(), b"old");
    }

    #[test]
    fn other_commands_never_count_or_roll_back() {
        let home = tempfile::tempdir().unwrap();
        let apps = tempfile::tempdir().unwrap();
        let binary = apps.path().join("onebridge");
        std::fs::write(&binary, b"new").unwrap();
        std::fs::write(apps.path().join("onebridge.prev"), b"old").unwrap();
        marker(home.path(), 3);
        let h = home.path().to_str().unwrap();
        let env = BTreeMap::new();
        for args in [
            vec!["onebridge", "--version", "--home", h],
            vec!["onebridge", "-V", "--home", h],
            vec!["onebridge", "serve", "--help", "--home", h],
            vec!["onebridge", "keys", "list", "--home", h],
            vec!["onebridge", "--home", h, "doctor"],
            vec!["onebridge", "--home", h, "version"],
        ] {
            assert_eq!(
                early_start(&argv(&args), &env, &binary, "0.1.28"),
                update::StartAction::Continue,
                "{args:?}"
            );
            assert_eq!(attempts(home.path()), 3, "{args:?}");
            assert_eq!(std::fs::read(&binary).unwrap(), b"new", "{args:?}");
        }
    }

    #[test]
    fn a_start_while_the_daemon_holds_the_lock_does_not_count() {
        let home = tempfile::tempdir().unwrap();
        let apps = tempfile::tempdir().unwrap();
        let binary = apps.path().join("onebridge");
        std::fs::write(&binary, b"new").unwrap();
        marker(home.path(), 0);
        let running = Home::ensure(home.path()).unwrap();
        let _held = running.lock().unwrap();
        let h = home.path().to_str().unwrap();
        early_start(
            &argv(&["onebridge", "serve", "--home", h]),
            &BTreeMap::new(),
            &binary,
            "0.1.28",
        );
        assert_eq!(attempts(home.path()), 0);
    }

    #[test]
    fn the_zone_offset_is_in_minutes() {
        let now = jiff::Timestamp::now();
        assert_eq!(utc_offset_minutes("Asia/Jayapura", now), 540);
        assert_eq!(utc_offset_minutes("Asia/Kolkata", now), 330);
        assert_eq!(utc_offset_minutes("UTC", now), 0);
        assert_eq!(utc_offset_minutes("Not/AZone", now), 0);
    }

    #[test]
    fn scopes_parse_from_the_cli_spelling() {
        assert_eq!(parse_scope("pool").unwrap(), Scope::Pool);
        assert_eq!(parse_scope("mcp:admin").unwrap(), Scope::McpAdmin);
        assert_eq!(
            parse_scope("group:team-a").unwrap(),
            Scope::Group("team-a".to_string())
        );
        assert_eq!(
            parse_scope("account:abc").unwrap(),
            Scope::Account(AccountId("abc".to_string()))
        );
        assert!(parse_scope("admin").is_err());
        assert!(parse_scope("group:").is_err());
    }

    #[test]
    fn antigravity_goes_direct_unless_the_operator_forbids_it_off_the_mac() {
        let config = |env: &[(&str, &str)]| {
            Config::from_layers(
                &crate::config::Layers {
                    cli: std::collections::BTreeMap::new(),
                    env: env
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                    file: std::collections::BTreeMap::new(),
                    settings: None,
                },
                PathBuf::from("/tmp/home"),
            )
            .unwrap()
        };
        assert!(antigravity_direct_allowed(&config(&[])));
        assert_eq!(
            antigravity_direct_allowed(&config(&[("ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT", "false")])),
            cfg!(target_os = "macos")
        );
    }

    /// Owner request 2026-12-10: a fresh install on any host builds Antigravity with direct
    /// egress and no environment, so its login and lane are there like FreePi's.
    #[test]
    fn a_default_install_builds_antigravity_on_any_host() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(dir.path());
        let config = Config::from_layers(
            &crate::config::Layers {
                cli: std::collections::BTreeMap::new(),
                env: std::collections::BTreeMap::new(),
                file: std::collections::BTreeMap::new(),
                settings: None,
            },
            dir.path().to_path_buf(),
        )
        .unwrap();
        assert_eq!(antigravity_egress(&config), "direct");

        struct NoSink;
        #[async_trait::async_trait]
        impl CredentialSink for NoSink {
            async fn save(
                &self,
                _account: &AccountId,
                _secret: Secret,
                _meta_patch: Option<serde_json::Value>,
            ) -> Result<(), ChatError> {
                Ok(())
            }
        }
        let media_store = Arc::new(ob_server::media::MediaStore::new(
            dir.path().join("media"),
            store.derive_key(b"test:media"),
            1024,
            Duration::from_secs(60),
        ));
        let media: Arc<dyn ob_gemini::media::MediaStore> =
            Arc::new(GeminiMediaStore { store: media_store });
        let events = Arc::new(EventBus::new(store.clone(), 16));
        let built = build_providers(&config, &store, Arc::new(NoSink), events, media).unwrap();
        assert!(
            built
                .builtins
                .iter()
                .any(|builtin| builtin.provider.id() == "antigravity")
        );
    }

    #[test]
    fn an_explicit_master_key_file_wins_over_the_keychain() {
        let mut config = Config::from_layers(
            &crate::config::Layers {
                cli: std::collections::BTreeMap::new(),
                env: std::collections::BTreeMap::new(),
                file: std::collections::BTreeMap::new(),
                settings: None,
            },
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        config.master_key_file.value = Some(PathBuf::from("/run/cred/key"));
        let dir = tempfile::tempdir().unwrap();
        let home = Home::ensure(dir.path()).unwrap();
        match key_source(&config, &home) {
            KeySource::File(path) => assert_eq!(path, Path::new("/run/cred/key")),
            KeySource::Keychain => panic!("explicit file must win"),
        }
    }

    #[test]
    fn the_default_source_is_keychain_only_on_macos() {
        let config = Config::from_layers(
            &crate::config::Layers {
                cli: std::collections::BTreeMap::new(),
                env: std::collections::BTreeMap::new(),
                file: std::collections::BTreeMap::new(),
                settings: None,
            },
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let home = Home::ensure(dir.path()).unwrap();
        let source = key_source(&config, &home);
        if cfg!(target_os = "macos") {
            assert!(matches!(source, KeySource::Keychain));
        } else {
            match source {
                KeySource::File(path) => assert_eq!(path, home.master_key_file()),
                KeySource::Keychain => panic!("only macOS uses the Keychain by default"),
            }
        }
    }

    #[test]
    fn a_secret_is_never_printed() {
        let secret = Secret::new(b"super-secret".to_vec());
        assert_eq!(format!("{secret:?}"), "Secret(12 bytes)");
    }

    #[test]
    fn dashboard_egress_applies_where_the_environment_sets_none() {
        let mut config = Config::from_layers(
            &crate::config::Layers {
                cli: std::collections::BTreeMap::new(),
                env: [(
                    "ONEBRIDGE_EGRESS_ANTIGRAVITY".to_string(),
                    "socks5h://127.0.0.1:20181".to_string(),
                )]
                .into(),
                file: std::collections::BTreeMap::new(),
                settings: None,
            },
            PathBuf::from("/tmp/home"),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(dir.path());
        for (provider, url) in [
            ("antigravity", "http://stored.example:1"),
            ("freepi", "socks5h://127.0.0.1:1080"),
        ] {
            store
                .set_secret_setting(
                    &format!("egress.{provider}"),
                    &Secret::new(url.as_bytes().to_vec()),
                )
                .unwrap();
        }
        store
            .set_setting(
                "egress",
                &serde_json::json!({"antigravity": {}, "freepi": {}}),
            )
            .unwrap();

        apply_stored_egress(&mut config, &store);

        let antigravity = &config.egress["antigravity"];
        assert_eq!(antigravity.value, "socks5h://127.0.0.1:20181");
        assert_eq!(antigravity.origin, crate::config::Origin::Env);
        let freepi = &config.egress["freepi"];
        assert_eq!(freepi.value, "socks5h://127.0.0.1:1080");
        assert_eq!(freepi.origin, crate::config::Origin::Settings);
    }

    fn test_store(dir: &Path) -> Store {
        let key =
            MasterKey::load_or_create(MasterKeySource::File(&dir.join("master.key"))).unwrap();
        Store::open(&dir.join("onebridge.db"), key).unwrap()
    }

    /// Round 6: the lease follows agy at run time. A profile agyp saves after OneBridge
    /// started leases the matching account at once, without a restart.
    #[test]
    fn a_profile_saved_after_start_leases_its_account_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(dir.path());
        let id = store
            .upsert_account(ob_store::NewAccount {
                provider: "antigravity".to_string(),
                name: "pooled".to_string(),
                identity: None,
                label: None,
                group: None,
                plan: None,
                proxy_url: None,
                secret: Secret::new(br#"{"refresh_token":"refresh-late"}"#.to_vec()),
                meta: serde_json::json!({}),
            })
            .unwrap();
        let vault_dir = dir.path().join("agy-profiler");
        let lease = build_agy_lease_with(&store, Some(vault_dir.clone()));
        assert!(!lease.is_leased(&id));

        let keyring = ob_agy::keyring::MemoryKeyring::default();
        ob_agy::Vault::new(vault_dir, &keyring)
            .save_index(&ob_agy::VaultIndex {
                version: 1,
                active: None,
                profiles: vec![ob_agy::ProfileMeta {
                    email: "late@example.com".to_string(),
                    label: None,
                    disabled: None,
                    fingerprint: ob_agy::fingerprint("refresh-late"),
                    added_at: "2026-12-08T00:00:00Z".to_string(),
                    last_used: None,
                }],
            })
            .unwrap();
        assert!(
            lease.is_leased(&id),
            "an account agy now holds must be leased without a restart"
        );
        store.close().unwrap();
    }

    #[test]
    fn linked_antigravity_accounts_are_leased() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(dir.path());
        let id = store
            .upsert_account(ob_store::NewAccount {
                provider: "antigravity".to_string(),
                name: "linked".to_string(),
                identity: None,
                label: None,
                group: None,
                plan: None,
                proxy_url: None,
                secret: Secret::new(br#"{"refresh_token":"refresh-1"}"#.to_vec()),
                meta: serde_json::json!({"linked_to_agy": true}),
            })
            .unwrap();
        let lease = build_agy_lease_with(&store, None);
        assert!(lease.is_leased(&id));
        store.close().unwrap();
    }

    #[derive(Default)]
    struct Recorded(std::sync::Mutex<Vec<ob_core::Event>>);
    impl EventSink for Recorded {
        fn emit(&self, event: ob_core::Event) {
            self.0.lock().unwrap().push(event);
        }
    }

    /// Round 6: a lane pause turns the Antigravity lane off in Settings, announces it once on
    /// the event bus (Telegram reads `provider.lane_paused`), survives a restart, and only the
    /// owner turning the lane back on resumes it.
    #[test]
    fn an_antigravity_lane_pause_is_persisted_announced_and_resumed_only_by_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(dir.path());
        store
            .set_setting("provider.antigravity.enabled", &serde_json::json!(true))
            .unwrap();
        let events = Arc::new(Recorded::default());
        let switch = Arc::new(StoreLaneSwitch {
            store: store.clone(),
            events: events.clone(),
        });
        let breaker = ob_antigravity::LaneBreaker::new(
            Some(switch.clone() as Arc<dyn ob_antigravity::LaneSwitch>),
            persisted_lane_trip(&store),
        );
        assert!(breaker.check().is_ok());
        breaker.observe(
            &AccountId("acc-1".to_string()),
            &ChatError::new(Kind::Banned, "flagged").with_code("TOS_VIOLATION"),
        );
        assert_eq!(
            store.setting("provider.antigravity.enabled").unwrap(),
            Some(serde_json::json!(false))
        );
        {
            let events = events.0.lock().unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].kind, "provider.lane_paused");
            assert_eq!(events[0].data["code"], "TOS_VIOLATION");
        }

        // A restart reads the pause back: the lane stays closed.
        let restarted = ob_antigravity::LaneBreaker::new(
            Some(switch.clone() as Arc<dyn ob_antigravity::LaneSwitch>),
            persisted_lane_trip(&store),
        );
        assert_eq!(
            restarted.check().unwrap_err().code.as_deref(),
            Some("lane_paused")
        );

        // The owner turns the lane back on in the dashboard: both open, the record is gone.
        store
            .set_setting("provider.antigravity.enabled", &serde_json::json!(true))
            .unwrap();
        assert!(restarted.check().is_ok());
        assert!(breaker.check().is_ok());
        assert!(persisted_lane_trip(&store).is_none());
        store.close().unwrap();
    }

    #[test]
    fn antigravity_login_exists_on_the_mac_even_when_the_lane_is_off() {
        // PRD §5.6.3: login is available for every built-in provider on the Mac even when
        // the provider is not in ONEBRIDGE_PROVIDERS (login != serving inference). A Linux
        // host has neither a browser nor the direct egress, so this only applies to macOS.
        if !cfg!(target_os = "macos") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let store = test_store(dir.path());
        let config = Config::from_layers(
            &crate::config::Layers {
                cli: std::collections::BTreeMap::new(),
                // The lane is off: an operator list without antigravity.
                env: std::collections::BTreeMap::from([(
                    "ONEBRIDGE_PROVIDERS".to_string(),
                    "gemini".to_string(),
                )]),
                file: std::collections::BTreeMap::new(),
                settings: None,
            },
            dir.path().to_path_buf(),
        )
        .unwrap();
        assert!(!config.providers.value.iter().any(|id| id == "antigravity"));

        struct NoSink;
        #[async_trait::async_trait]
        impl CredentialSink for NoSink {
            async fn save(
                &self,
                _account: &AccountId,
                _secret: Secret,
                _meta_patch: Option<serde_json::Value>,
            ) -> Result<(), ChatError> {
                Ok(())
            }
        }

        let media_store = Arc::new(ob_server::media::MediaStore::new(
            dir.path().join("media"),
            store.derive_key(b"test:media"),
            1024,
            Duration::from_secs(60),
        ));
        let media: Arc<dyn ob_gemini::media::MediaStore> =
            Arc::new(GeminiMediaStore { store: media_store });
        let events = Arc::new(EventBus::new(store.clone(), 16));
        let built = build_providers(&config, &store, Arc::new(NoSink), events, media).unwrap();
        assert!(
            built
                .builtins
                .iter()
                .any(|builtin| builtin.provider.id() == "antigravity"),
            "the Mac must expose the Antigravity login flow even with the lane off"
        );
    }

    #[test]
    fn pasted_credentials_are_inspected_without_a_network() {
        let gemini = GeminiImport
            .inspect(
                "gemini",
                &Secret::new(
                    br#"{"cookies":"SID=a; __Secure-1PSID=b; SAPISID=c; __Secure-OSID=d","email":"owner@example.com"}"#
                        .to_vec(),
                ),
            )
            .unwrap();
        assert_eq!(gemini.identity.as_deref(), Some("owner@example.com"));
        assert_eq!(gemini.meta["email"], "owner@example.com");

        let antigravity = AntigravityImport
            .inspect(
                "antigravity",
                &Secret::new(
                    br#"{"access_token":"a","refresh_token":"refresh-1","expires_at_ms":0,"email":"owner@example.com"}"#
                        .to_vec(),
                ),
            )
            .unwrap();
        assert_eq!(antigravity.identity.as_deref(), Some("owner@example.com"));
        assert_eq!(antigravity.meta["email"], "owner@example.com");
        assert!(
            AntigravityImport
                .inspect("antigravity", &Secret::new(b"{}".to_vec()))
                .is_err()
        );
    }
}

#[cfg(test)]
mod freepi_reset_tests {
    use super::FreepiSessionReset;
    use ob_core::{Account, AccountId, AccountStatus, Secret};

    fn account(proxy: Option<&str>) -> Account {
        Account {
            id: AccountId("acc_test".to_string()),
            provider: "freepi".to_string(),
            name: "one".to_string(),
            label: None,
            group: None,
            plan: None,
            priority: 0,
            status: AccountStatus::Active,
            proxy_url: proxy.map(str::to_string),
            secret: Secret::new(b"x".to_vec()),
            meta: serde_json::json!({}),
        }
    }

    #[test]
    fn a_direct_account_never_sends_the_sentinel_as_a_proxy() {
        let reset = FreepiSessionReset {
            base_url: "http://127.0.0.1:1".to_string(),
            provider_proxy: Some("http://127.0.0.1:8080".to_string()),
        };
        assert_eq!(
            reset.proxy(&account(Some("direct"))),
            None,
            "direct means no proxy, not the provider's"
        );
        assert_eq!(
            reset.proxy(&account(Some("socks5h://127.0.0.1:1080"))),
            Some("socks5h://127.0.0.1:1080".to_string())
        );
        assert_eq!(
            reset.proxy(&account(None)),
            Some("http://127.0.0.1:8080".to_string())
        );
    }
}
