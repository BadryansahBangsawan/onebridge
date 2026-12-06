//! The start and stop sequence (PRD §5.12) and the commands that touch the store.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use futures::future::BoxFuture;
use ob_core::{Account, AccountId, ChatError, CredentialSink, EventSink, Kind, Provider, Secret};
use ob_router::RouterConfig;
use ob_server::{
    AppState, CfAccess, EventBus, ServerConfig,
    surface::{Assembly, BuiltinProvider, InstanceFactory, InstanceSpec, SessionReset, Surface},
};
use ob_store::{AccountPatch, AccountRow, ApiKey, MasterKey, MasterKeySource, Scope, Store};
use tokio::{net::TcpListener, sync::watch};

use crate::{
    cli::{AccountsCommand, Cli, KeysCommand},
    config::{Config, SettingsLookup},
    home::Home,
    jobs::{BackupJob, RollupJob},
    schedule::Scheduler,
};

pub const BODY_LIMIT: usize = 8 * 1024 * 1024;
const EVENT_CAPACITY: usize = 1024;
/// Backup and rollup are short local SQLite work; a hung one must still end.
const MAINTENANCE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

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
    let config = Config::load(cli, Some(&StoreSettings(store.clone())))
        .context("start: config (settings)")?;
    serve_with(config, &home, store).await
}

async fn serve_with(config: Config, home: &Home, store: Store) -> Result<()> {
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
    };
    let ready = Arc::new(AtomicBool::new(false));

    // Provider crates are built here, not in ob-server: the HTTP crate only sees the
    // `Provider` trait (PRD §5.4).
    let credential_sink: Arc<dyn CredentialSink> = Arc::new(StoreCredentials {
        store: store.clone(),
    });
    let builtins = build_providers(&config, &store, credential_sink)?;
    let provider_jobs: Vec<Arc<dyn Provider>> = builtins
        .iter()
        .map(|builtin| Arc::clone(&builtin.provider))
        .collect();
    let session_reset: Arc<dyn SessionReset> = Arc::new(FreepiSessionReset {
        base_url: "https://api.freepi.ai".to_string(),
        provider_proxy: config.egress.get("freepi").map(|value| value.value.clone()),
    });
    let surface = Surface::assemble(Assembly {
        store: store.clone(),
        events: Arc::new(events.clone()),
        router_config: RouterConfig::default(),
        providers: builtins,
        enabled: config.providers.value.clone(),
        instance_factory: Some(Arc::new(OpenaiInstances)),
        session_reset: Some(session_reset),
    })
    .await
    .map_err(anyhow::Error::msg)
    .context("start: providers")?;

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
        Arc::new(RollupJob::new(store.clone())),
    );
    for spec in surface.jobs() {
        scheduler.add(spec);
    }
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
    let notifier = tokio::spawn(
        crate::notify::Notifier::new(
            store.clone(),
            events.clone(),
            Arc::new(crate::notify::HttpTelegram::new()),
            Arc::new(crate::notify::SettingsNotificationState::new(store.clone())),
        )
        .run(stop_rx),
    );

    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("start: http bind {bind}"))?;
    let app = ob_server::app(state.clone());
    ready.store(true, Ordering::SeqCst);
    tracing::info!(%bind, providers = ?config.providers.value, "onebridge ready");

    let served = ob_server::serve(listener, app, shutdown_signal()).await;
    let _ = stop_tx.send(true);
    let _ = scheduler.await;
    let _ = notifier.await;
    let closed = store.close();
    served.context("serve: http")?;
    closed.context("stop: store close")?;
    Ok(())
}

// --- provider assembly --------------------------------------------------------------------

fn build_providers(
    config: &Config,
    store: &Store,
    sink: Arc<dyn CredentialSink>,
) -> Result<Vec<BuiltinProvider>> {
    let http_for = |provider: &str| ob_core::http::HttpOpts {
        proxy: config.egress.get(provider).map(|value| value.value.clone()),
        ..ob_core::http::HttpOpts::default()
    };
    let mut builtins: Vec<BuiltinProvider> = Vec::new();

    let freecode = ob_freecode::FreecodeProvider::new(
        ob_freecode::FreecodeConfig {
            http: http_for("freecode"),
            ..ob_freecode::FreecodeConfig::default()
        },
        Arc::clone(&sink),
    );
    builtins.push(BuiltinProvider {
        provider: Arc::new(freecode),
        kind: "freecode".to_string(),
        display: "FreeCode".to_string(),
    });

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

    for provider in &config.providers.value {
        if !matches!(
            provider.as_str(),
            "freecode" | "freepi" | "commandcode" | "openai-compat"
        ) {
            tracing::warn!(
                provider = %provider,
                "provider is not available in this build yet; skipping"
            );
        }
    }
    Ok(builtins)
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

impl SessionReset for FreepiSessionReset {
    fn reset<'a>(
        &'a self,
        account: &'a Account,
    ) -> BoxFuture<'a, std::result::Result<(), ChatError>> {
        Box::pin(async move {
            let opts = ob_core::http::HttpOpts {
                proxy: account
                    .proxy_url
                    .clone()
                    .or_else(|| self.provider_proxy.clone()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use ob_core::Secret;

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
}
