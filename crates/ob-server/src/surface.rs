//! Assembly of the runtime the HTTP handlers call (PRD §5.8, §5.9, §5.12).
//!
//! `onebridge` builds the provider crates and hands them in; everything else lives here:
//! the live router (rebuilt when the provider set or a gate changes), the store-backed account
//! and catalog views, login attempts, and the background sync jobs. HTTP handlers only do
//! auth and JSON; this module owns the domain decisions.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use arc_swap::ArcSwap;
use async_trait::async_trait;
use futures::{StreamExt, future::BoxFuture};
use ob_core::{
    Account, AccountId, AccountStatus, ChatError, ChatEvent, ChatRequest, Event, EventSink, Job,
    JobSpec, Kind, Level, Model, Provider, Quota, Role, Secret, Usage,
};
use ob_router::{AccountFilter, Router, RouterConfig, Strategy, Target};
use ob_store::{
    AccountPatch, AccountRow, NewAccount, NewProviderInstance, PeerRow, ProviderInstanceRow,
    RequestFilter, Store, StoreError, SystemPromptRow,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use tracing::warn;

use crate::EventBus;

const LOGIN_INTERVAL_MS: u64 = 2000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const CATALOG_SYNC_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const QUOTA_SYNC_EVERY: Duration = Duration::from_secs(60);

/// One provider the binary built from config. `kind` is the crate family (`freecode`,
/// `freepi`, `commandcode`, …); the id may differ for openai-compat instances, but built-ins
/// always use their kind.
pub struct BuiltinProvider {
    pub provider: Arc<dyn Provider>,
    pub kind: String,
    pub display: String,
}

/// What the binary hands to [`assemble`].
pub struct Assembly {
    pub store: Store,
    pub events: Arc<EventBus>,
    pub router_config: RouterConfig,
    pub providers: Vec<BuiltinProvider>,
    /// Built-in provider ids this machine serves (`ONEBRIDGE_PROVIDERS`).
    pub enabled: Vec<String>,
    /// Builds an `openai-compat` instance from its stored spec. `None` disables instances.
    pub instance_factory: Option<Arc<dyn InstanceFactory>>,
    /// Paste/import readers per built-in provider (`gemini`, `antigravity`).
    pub importers: BTreeMap<String, Arc<dyn AccountImporter>>,
    /// Provider-specific owner action (FreePi session reset). `None` answers `unsupported`.
    pub session_reset: Option<Arc<dyn SessionReset>>,
    /// Telegram delivery; `None` keeps the test endpoint a shape-only no-op.
    pub notifier: Option<Arc<dyn Notifier>>,
}

/// The fields of one `provider_instances` row that the provider factory needs.
#[derive(Clone, Debug)]
pub struct InstanceSpec {
    pub id: String,
    pub base_url: String,
    /// `bearer`, `header` or `none`.
    pub auth_kind: String,
    pub auth_header: Option<String>,
    pub secret: Option<Secret>,
    pub headers: BTreeMap<String, String>,
    /// `fetch` or `static`.
    pub model_source: String,
    pub models: Vec<String>,
    /// `passthrough` or `strict`.
    pub mode: String,
    pub egress: Option<String>,
}

/// Built by `onebridge`; the server never imports the `openai-compat` crate.
pub trait InstanceFactory: Send + Sync {
    fn build(&self, spec: &InstanceSpec) -> Result<Arc<dyn Provider>, ChatError>;
}

/// A pasted credential a provider crate knows how to read (Gemini cookies, an Antigravity
/// refresh token). The server keeps the format knowledge in `onebridge` (PRD §5.4).
pub trait AccountImporter: Send + Sync {
    fn inspect(&self, provider: &str, secret: &Secret) -> Result<ImportedAccount, ChatError>;
}

/// What an [`AccountImporter`] learned from a pasted secret before any network call.
#[derive(Clone, Debug, Default)]
pub struct ImportedAccount {
    /// Upstream identity for the `(provider, identity)` uniqueness key.
    pub identity: Option<String>,
    /// Public facts the dashboard may show (email, project id, plan).
    pub meta: Value,
    /// A name to use when the owner pasted a secret without one.
    pub name: Option<String>,
}

/// Owner actions that are provider-specific and not part of the `Provider` trait.
pub trait SessionReset: Send + Sync {
    fn reset<'a>(&'a self, account: &'a Account) -> BoxFuture<'a, Result<(), ChatError>>;
}

/// Telegram delivery. The M3 notify worker plugs in here; without one the test endpoint is a
/// no-op so the dashboard shape works before the worker lands.
pub trait Notifier: Send + Sync {
    fn send<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), String>>;
}

struct NoNotifier;

impl Notifier for NoNotifier {
    fn send<'a>(&'a self, _text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

/// An API failure with its HTTP status and envelope code (PRD §6).
#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
    pub code: String,
}

impl ApiError {
    pub fn new(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            code: code.to_string(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(400, "invalid_request", message)
    }

    pub fn not_found(what: impl std::fmt::Display) -> Self {
        Self::new(404, "not_found", format!("not found: {what}"))
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(400, "unsupported", message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(500, "internal_error", message)
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotFound(what) => Self::not_found(what),
            other => {
                tracing::error!(error = %other, "store request failed");
                Self::internal("internal server error")
            }
        }
    }
}

impl From<ChatError> for ApiError {
    fn from(error: ChatError) -> Self {
        let status = error.http_status();
        Self::new(status, &error.envelope_code(), error.message)
    }
}

/// What the v1 handlers may do with a request, derived from the API key scopes (PRD §8).
#[derive(Clone, Debug)]
pub struct Principal {
    pub key_id: String,
    pub filter: AccountFilter,
}

/// One login attempt tracked by the server; the provider's secrets stay inside the provider.
pub struct LoginEntry {
    pub provider: String,
    pub state: String,
    pub account_id: Option<String>,
    pub error: Option<(String, String)>,
    pub expires_at_ms: i64,
    pub interval_ms: u64,
    pub label: Option<String>,
    pub group: Option<String>,
    pub proxy_url: Option<String>,
}

struct InstanceEntry {
    row: ProviderInstanceRow,
    provider: Arc<dyn Provider>,
}

struct Inner {
    store: Store,
    events: Arc<EventBus>,
    base_config: RouterConfig,
    builtin: Vec<BuiltinProvider>,
    enabled: Mutex<HashSet<String>>,
    instances: Mutex<Vec<InstanceEntry>>,
    factory: Option<Arc<dyn InstanceFactory>>,
    importers: BTreeMap<String, Arc<dyn AccountImporter>>,
    reset_hook: Option<Arc<dyn SessionReset>>,
    notifier: Arc<dyn Notifier>,
    router: ArcSwap<Router>,
    logins: Mutex<HashMap<String, LoginEntry>>,
    sync_lock: AsyncMutex<()>,
    /// Every provider id in the last successful rebuild.
    live: Mutex<HashSet<String>>,
}

/// Cloneable handle shared by every handler.
#[derive(Clone)]
pub struct Surface {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Surface")
            .field("store", &"Store")
            .field("router", &"Router")
            .finish()
    }
}

impl Surface {
    /// Builds the router, loads accounts/quota/catalog, and runs the first syncs. A provider
    /// that fails its first sync does not stop the daemon; the error becomes an event.
    pub async fn assemble(assembly: Assembly) -> Result<Self, String> {
        let enabled: HashSet<String> = assembly.enabled.into_iter().collect();
        let instances = load_instances(&assembly.store, assembly.instance_factory.as_ref());
        let surface = Self {
            inner: Arc::new(Inner {
                store: assembly.store,
                events: assembly.events,
                base_config: assembly.router_config,
                builtin: assembly.providers,
                enabled: Mutex::new(enabled),
                instances: Mutex::new(instances),
                factory: assembly.instance_factory,
                importers: assembly.importers,
                reset_hook: assembly.session_reset,
                notifier: assembly.notifier.unwrap_or_else(|| Arc::new(NoNotifier)),
                router: ArcSwap::from_pointee(empty_router()),
                logins: Mutex::new(HashMap::new()),
                sync_lock: AsyncMutex::new(()),
                live: Mutex::new(HashSet::new()),
            }),
        };
        surface.rebuild().map_err(|error| error.message)?;
        // Start-time syncs (PRD §5.6.2, §5.10). Per-provider failures are events, not a
        // failed start.
        let _ = surface.sync_catalog(None).await;
        surface.sync_quotas().await;
        Ok(surface)
    }

    /// A surface with no providers, for tests that only exercise M0 routes.
    pub fn for_test(store: Store, events: Arc<EventBus>, config: RouterConfig) -> Self {
        let surface = Self {
            inner: Arc::new(Inner {
                store,
                events,
                base_config: config,
                builtin: Vec::new(),
                enabled: Mutex::new(HashSet::new()),
                instances: Mutex::new(Vec::new()),
                factory: None,
                importers: BTreeMap::new(),
                reset_hook: None,
                notifier: Arc::new(NoNotifier),
                router: ArcSwap::from_pointee(empty_router()),
                logins: Mutex::new(HashMap::new()),
                sync_lock: AsyncMutex::new(()),
                live: Mutex::new(HashSet::new()),
            }),
        };
        let _ = surface.rebuild();
        surface
    }

    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    pub fn router(&self) -> Arc<Router> {
        self.inner.router.load_full()
    }

    /// Provider ids registered in the live router.
    pub fn live_providers(&self) -> HashSet<String> {
        lock(&self.inner.live).clone()
    }

    // -------------------------------------------------------------------------------------
    // Router rebuild and snapshots
    // -------------------------------------------------------------------------------------

    fn rebuild(&self) -> Result<(), ApiError> {
        let mut config = self.inner.base_config.clone();

        let enabled = lock(&self.inner.enabled);
        let mut providers: Vec<Arc<dyn Provider>> = Vec::new();
        for builtin in &self.inner.builtin {
            let on = match self
                .inner
                .store
                .setting(&format!("provider.{}.enabled", builtin.provider.id()))?
            {
                Some(Value::Bool(value)) => value,
                _ => enabled.contains(builtin.provider.id()),
            };
            if on {
                providers.push(Arc::new(TrackingProvider {
                    inner: Arc::clone(&builtin.provider),
                    events: Arc::clone(&self.inner.events),
                }));
            }
        }
        let mut live = HashSet::new();
        for builtin in &self.inner.builtin {
            if providers
                .iter()
                .any(|provider| provider.id() == builtin.provider.id())
            {
                live.insert(builtin.provider.id().to_string());
            }
        }
        for entry in lock(&self.inner.instances).iter() {
            if !entry.row.disabled {
                live.insert(entry.provider.id().to_string());
                providers.push(Arc::new(TrackingProvider {
                    inner: Arc::clone(&entry.provider),
                    events: Arc::clone(&self.inner.events),
                }));
                if let Some(rpm) = entry.row.rpm
                    && let Some(concurrency) = entry.row.concurrency
                {
                    let mut policy = config.policy_for(entry.provider.id());
                    policy.rpm = Some(rpm);
                    policy.concurrency = concurrency.max(1);
                    policy.passthrough = entry.row.mode != "strict";
                    config
                        .providers
                        .insert(entry.provider.id().to_string(), policy);
                } else if let Some(rpm) = entry.row.rpm {
                    let mut policy = config.policy_for(entry.provider.id());
                    policy.rpm = Some(rpm);
                    policy.passthrough = entry.row.mode != "strict";
                    config
                        .providers
                        .insert(entry.provider.id().to_string(), policy);
                } else if let Some(concurrency) = entry.row.concurrency {
                    let mut policy = config.policy_for(entry.provider.id());
                    policy.concurrency = concurrency.max(1);
                    policy.passthrough = entry.row.mode != "strict";
                    config
                        .providers
                        .insert(entry.provider.id().to_string(), policy);
                } else if entry.row.mode == "strict" {
                    let mut policy = config.policy_for(entry.provider.id());
                    policy.passthrough = false;
                    config
                        .providers
                        .insert(entry.provider.id().to_string(), policy);
                }
            }
        }
        // Settings overrides last, for built-ins and instances alike.
        for id in &live {
            let mut policy = config.policy_for(id);
            if let Some(Value::String(strategy)) = self
                .inner
                .store
                .setting(&format!("provider.{id}.strategy"))?
                && let Some(strategy) = parse_strategy(&strategy)
            {
                policy.strategy = strategy;
            }
            if let Some(Value::Object(gates)) =
                self.inner.store.setting(&format!("provider.{id}.gates"))?
            {
                apply_gates(&mut policy, &gates);
            }
            if let Some(Value::String(mode)) =
                self.inner.store.setting(&format!("provider.{id}.mode"))?
                && mode == "strict"
            {
                policy.passthrough = false;
            }
            config.providers.insert(id.clone(), policy);
        }
        drop(enabled);

        let router = Router::new(
            config,
            providers,
            self.inner.events.clone() as Arc<dyn EventSink>,
            None,
        );
        let accounts = self.inner.store.load_accounts()?;
        router.set_accounts(accounts);
        for id in &live {
            router.set_catalog(id, self.inner.store.router_models(id)?);
        }
        for (account, quota) in self.inner.store.quotas()? {
            router.set_quota(&account, quota);
        }
        self.push_router_data(&router)?;
        self.inner.router.store(Arc::new(router));
        *lock(&self.inner.live) = live;
        Ok(())
    }

    /// Aliases, combos and `gone` models live in the store; the router gets the whole
    /// snapshot at start and after every change (PRD §5.9, §5.6.2).
    fn push_router_data(&self, router: &Router) -> Result<(), ApiError> {
        let mut aliases = Vec::new();
        for row in self.inner.store.aliases()? {
            match row.kind.as_str() {
                "prefix" => aliases.push(ob_router::Alias {
                    from: row.from,
                    to: row.to,
                    kind: ob_router::AliasKind::Prefix,
                }),
                "model" => {
                    let to = if row.to.contains('/') {
                        row.to
                    } else if let Some(provider) = row.provider {
                        format!("{provider}/{}", row.to)
                    } else {
                        continue;
                    };
                    aliases.push(ob_router::Alias {
                        from: row.from,
                        to,
                        kind: ob_router::AliasKind::Model,
                    });
                }
                _ => {}
            }
        }
        router.set_aliases(aliases);
        let combos = self
            .inner
            .store
            .combos()?
            .into_iter()
            .map(|row| ob_router::Combo {
                name: row.name,
                mode: if row.mode == "round-robin" {
                    ob_router::ComboMode::RoundRobin
                } else {
                    ob_router::ComboMode::Fallback
                },
                stickiness: row.stickiness.max(1),
                steps: row.steps,
            })
            .collect();
        router.set_combos(combos);
        router.set_gone_models(self.gone_models()?);
        crate::auto::push_into_router(&self.inner.store, router)?;
        Ok(())
    }

    /// Re-pushes the store snapshot after a combo/alias/catalog change, without rebuilding
    /// accounts, providers or quota.
    pub fn refresh_router_data(&self) -> Result<(), ApiError> {
        self.push_router_data(&self.router())
    }

    fn gone_models(&self) -> Result<Vec<(String, String)>, ApiError> {
        Ok(self
            .inner
            .store
            .list_models(None)?
            .into_iter()
            .filter(|row| row.state == "gone")
            .map(|row| (row.provider, row.id))
            .collect())
    }

    fn refresh_gone_models(&self) -> Result<(), ApiError> {
        self.router().set_gone_models(self.gone_models()?);
        Ok(())
    }

    fn provider(&self, id: &str) -> Option<Arc<dyn Provider>> {
        if let Some(builtin) = self
            .inner
            .builtin
            .iter()
            .find(|builtin| builtin.provider.id() == id)
        {
            return Some(Arc::clone(&builtin.provider));
        }
        lock(&self.inner.instances)
            .iter()
            .find(|entry| entry.provider.id() == id)
            .map(|entry| Arc::clone(&entry.provider))
    }

    fn provider_known(&self, id: &str) -> bool {
        self.inner
            .builtin
            .iter()
            .any(|builtin| builtin.provider.id() == id)
            || lock(&self.inner.instances)
                .iter()
                .any(|entry| entry.provider.id() == id)
    }

    // -------------------------------------------------------------------------------------
    // v1 authentication
    // -------------------------------------------------------------------------------------

    /// Resolves an API key to a routing filter (PRD §8). Admin keys are not client keys.
    pub fn principal(&self, token: &str) -> Result<Principal, ApiError> {
        let key = self
            .inner
            .store
            .verify_api_key(token)
            .map_err(|_| ApiError::new(500, "internal_error", "internal server error"))?
            .ok_or_else(|| {
                ApiError::new(401, "invalid_api_key", "the API key is missing or wrong")
            })?;
        let mut groups: Vec<String> = Vec::new();
        let mut accounts: Vec<AccountId> = Vec::new();
        let mut pool = false;
        for scope in &key.scopes {
            match scope {
                ob_store::Scope::Pool => pool = true,
                ob_store::Scope::Group(group) => groups.push(group.clone()),
                ob_store::Scope::Account(account) => accounts.push(account.clone()),
                ob_store::Scope::Mcp | ob_store::Scope::McpAdmin => {}
            }
        }
        let filter = if pool {
            AccountFilter::Any
        } else if groups.len() == 1 && accounts.is_empty() {
            AccountFilter::Group(groups.remove(0))
        } else if accounts.len() == 1 && groups.is_empty() {
            AccountFilter::Account(accounts.remove(0))
        } else {
            return Err(ApiError::new(
                400,
                "scope_denied",
                "this API key has no single routable scope",
            ));
        };
        Ok(Principal {
            key_id: key.id,
            filter,
        })
    }

    // -------------------------------------------------------------------------------------
    // Admin: providers
    // -------------------------------------------------------------------------------------

    pub fn providers_json(&self) -> Result<Value, ApiError> {
        let accounts = self.inner.store.list_accounts()?;
        let models = self.inner.store.list_models(None)?;
        let mut out = Vec::new();
        for builtin in &self.inner.builtin {
            out.push(self.builtin_provider_json(builtin, &accounts, &models)?);
        }
        for row in self.inner.store.provider_instances()? {
            out.push(self.instance_provider_json(&row, &accounts, &models));
        }
        Ok(Value::Array(out))
    }

    fn builtin_provider_json(
        &self,
        builtin: &BuiltinProvider,
        accounts: &[AccountRow],
        models: &[ob_store::ModelRow],
    ) -> Result<Value, ApiError> {
        let id = builtin.provider.id().to_string();
        let enabled = match self
            .inner
            .store
            .setting(&format!("provider.{id}.enabled"))?
        {
            Some(Value::Bool(value)) => value,
            _ => lock(&self.inner.enabled).contains(&id),
        };
        let display = match self
            .inner
            .store
            .setting(&format!("provider.{id}.display"))?
        {
            Some(Value::String(value)) => value,
            _ => builtin.display.clone(),
        };
        Ok(self.provider_json(
            &id,
            &builtin.kind,
            &display,
            enabled,
            false,
            accounts,
            models,
        ))
    }

    fn instance_provider_json(
        &self,
        row: &ProviderInstanceRow,
        accounts: &[AccountRow],
        models: &[ob_store::ModelRow],
    ) -> Value {
        self.provider_json(
            &row.id,
            "openai-compat",
            row.display.as_deref().unwrap_or(&row.id),
            !row.disabled,
            true,
            accounts,
            models,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one JSON builder shared by built-ins and instances"
    )]
    fn provider_json(
        &self,
        id: &str,
        kind: &str,
        display: &str,
        enabled: bool,
        removable: bool,
        accounts: &[AccountRow],
        models: &[ob_store::ModelRow],
    ) -> Value {
        let mine: Vec<&AccountRow> = accounts.iter().filter(|row| row.provider == id).collect();
        let total = mine.len();
        let ready = mine
            .iter()
            .filter(|row| !row.disabled && row.status == AccountStatus::Active)
            .count();
        let health = provider_health(enabled, ready, &mine);
        let policy = self.policy_for(id);
        let mut settings = self
            .inner
            .store
            .setting(&format!("provider.{id}.settings"))
            .ok()
            .flatten()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        if id == "freepi" && settings.get("auto_ad").is_none() {
            // The provider crate's default, shown before the owner changes it.
            settings["auto_ad"] = json!(true);
        }
        let model_count = models
            .iter()
            .filter(|row| row.provider == id && row.state != "gone")
            .count();
        json!({
            "id": id,
            "kind": kind,
            "display": display,
            "enabled": enabled,
            "health": health,
            "accounts_ready": ready,
            "accounts_total": total,
            "models": model_count,
            "endpoint": format!("/p/{id}/v1"),
            "strategy": strategy_name(policy.strategy),
            "gates": {
                "rpm": policy.rpm,
                "concurrency": policy.concurrency,
                "queue_wait_ms": policy.queue_wait.as_millis() as u64,
                "min_interval_ms": policy.min_interval.as_millis() as u64,
            },
            "settings": settings,
            "removable": removable,
        })
    }

    fn policy_for(&self, id: &str) -> ob_router::ProviderPolicy {
        let base = self.inner.base_config.policy_for(id);
        let router = self.router();
        // The live router's config is private; the stored settings are the source of truth
        // for the dashboard. Re-read them here so a patch shows immediately.
        let mut policy = base;
        if let Ok(Some(Value::String(strategy))) =
            self.inner.store.setting(&format!("provider.{id}.strategy"))
            && let Some(strategy) = parse_strategy(&strategy)
        {
            policy.strategy = strategy;
        }
        if let Ok(Some(Value::Object(gates))) =
            self.inner.store.setting(&format!("provider.{id}.gates"))
        {
            apply_gates(&mut policy, &gates);
        }
        if let Some(entry) = lock(&self.inner.instances)
            .iter()
            .find(|entry| entry.provider.id() == id)
        {
            if let Some(rpm) = entry.row.rpm {
                policy.rpm = Some(rpm);
            }
            if let Some(concurrency) = entry.row.concurrency {
                policy.concurrency = concurrency.max(1);
            }
        }
        let _ = router;
        policy
    }

    pub async fn add_provider(&self, body: Value) -> Result<Value, ApiError> {
        let body: AddProvider = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid provider: {error}")))?;
        let id = body.id.trim().to_string();
        if id.is_empty() || id.contains('/') {
            return Err(ApiError::invalid(
                "id must be non-empty and must not contain '/'",
            ));
        }
        if self.provider_known(&id) {
            return Err(ApiError::invalid(format!(
                "provider id `{id}` is already in use"
            )));
        }
        let auth = match body.auth.as_deref().unwrap_or("none") {
            "bearer" => "bearer",
            "header" => "header",
            "none" => "none",
            other => {
                return Err(ApiError::invalid(format!(
                    "auth must be bearer, header or none, not `{other}`"
                )));
            }
        };
        if auth != "none" && body.secret.is_none() {
            return Err(ApiError::invalid("secret is required for this auth kind"));
        }
        if auth == "header" && body.auth_header.as_deref().unwrap_or("").is_empty() {
            return Err(ApiError::invalid("auth_header is required for header auth"));
        }
        let base_url = body.base_url.trim().trim_end_matches('/').to_string();
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            return Err(ApiError::invalid("base_url must be an http(s) URL"));
        }
        let model_source = match body.model_source.as_deref().unwrap_or("fetch") {
            "fetch" => "fetch",
            "static" => "static",
            other => {
                return Err(ApiError::invalid(format!(
                    "model_source must be fetch or static, not `{other}`"
                )));
            }
        };
        if model_source == "static" && body.models.as_deref().unwrap_or(&[]).is_empty() {
            return Err(ApiError::invalid(
                "models are required for model_source static",
            ));
        }
        let models: Vec<String> = body
            .models
            .unwrap_or_default()
            .into_iter()
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty())
            .collect();
        let secret = body.secret.map(Secret::new);
        let spec = InstanceSpec {
            id: id.clone(),
            base_url: base_url.clone(),
            auth_kind: auth.to_string(),
            auth_header: body.auth_header.clone(),
            secret: secret.clone(),
            headers: body.headers.clone().unwrap_or_default(),
            model_source: model_source.to_string(),
            models: models.clone(),
            mode: "passthrough".to_string(),
            egress: None,
        };
        let factory =
            self.inner.factory.as_ref().ok_or_else(|| {
                ApiError::invalid("openai-compat providers are not available here")
            })?;
        let provider = factory.build(&spec)?;
        let row = NewProviderInstance {
            id: id.clone(),
            kind: "openai-compat".to_string(),
            base_url,
            auth_kind: auth.to_string(),
            auth_header: spec.auth_header.clone(),
            secret,
            headers: spec.headers.clone(),
            model_source: model_source.to_string(),
            models: models.clone(),
            mode: "passthrough".to_string(),
            egress: None,
            rpm: None,
            concurrency: None,
            disabled: false,
            display: body.display.clone(),
        };
        self.inner.store.upsert_provider_instance(row)?;
        let stored = self
            .inner
            .store
            .provider_instances()?
            .into_iter()
            .find(|stored| stored.id == id)
            .ok_or_else(|| ApiError::internal("instance vanished after save"))?;
        if model_source == "static" {
            let models: Vec<Model> = models
                .iter()
                .map(|model| Model {
                    id: model.clone(),
                    display: None,
                    context: None,
                    caps: Default::default(),
                })
                .collect();
            self.inner.store.sync_models(&id, &models)?;
        }
        lock(&self.inner.instances).push(InstanceEntry {
            row: stored.clone(),
            provider,
        });
        self.rebuild()?;
        let _ = self.sync_catalog(Some(&id)).await;
        let accounts = self.inner.store.list_accounts()?;
        let models = self.inner.store.list_models(Some(&id))?;
        Ok(self.instance_provider_json(&stored, &accounts, &models))
    }

    pub async fn patch_provider(&self, id: &str, body: Value) -> Result<Value, ApiError> {
        let body: PatchProvider = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid patch: {error}")))?;
        if let Some(enabled) = body.enabled {
            self.inner
                .store
                .set_setting(&format!("provider.{id}.enabled"), &json!(enabled))?;
        }
        if let Some(strategy) = &body.strategy {
            if parse_strategy(strategy).is_none() {
                return Err(ApiError::invalid(
                    "strategy must be rotate, lru, priority or fill-first",
                ));
            }
            self.inner
                .store
                .set_setting(&format!("provider.{id}.strategy"), &json!(strategy))?;
        }
        if let Some(gates) = &body.gates {
            if !gates.is_object() {
                return Err(ApiError::invalid("gates must be an object"));
            }
            self.inner
                .store
                .set_setting(&format!("provider.{id}.gates"), gates)?;
        }
        if let Some(settings) = &body.settings {
            if !settings.is_object() {
                return Err(ApiError::invalid("settings must be an object"));
            }
            self.inner
                .store
                .set_setting(&format!("provider.{id}.settings"), settings)?;
        }
        if let Some(display) = &body.display {
            self.inner
                .store
                .set_setting(&format!("provider.{id}.display"), &json!(display))?;
        }
        // Instance-only fields live in its row.
        let mut instances = lock(&self.inner.instances);
        if let Some(index) = instances.iter().position(|entry| entry.provider.id() == id) {
            let mut row = instances[index].row.clone();
            if let Some(enabled) = body.enabled {
                row.disabled = !enabled;
            }
            if let Some(display) = &body.display {
                row.display = Some(display.clone());
            }
            if let Some(strategy) = &body.strategy {
                self.inner
                    .store
                    .set_setting(&format!("provider.{id}.strategy"), &json!(strategy))?;
            }
            let stored = NewProviderInstance {
                id: row.id.clone(),
                kind: row.kind.clone(),
                base_url: row.base_url.clone(),
                auth_kind: row.auth_kind.clone(),
                auth_header: row.auth_header.clone(),
                secret: None,
                headers: row.headers.clone(),
                model_source: row.model_source.clone(),
                models: row.models.clone(),
                mode: row.mode.clone(),
                egress: row.egress.clone(),
                rpm: body
                    .gates
                    .as_ref()
                    .and_then(|gates| gates.get("rpm"))
                    .and_then(Value::as_u64)
                    .map(|value| value as u32)
                    .or(row.rpm),
                concurrency: body
                    .gates
                    .as_ref()
                    .and_then(|gates| gates.get("concurrency"))
                    .and_then(Value::as_u64)
                    .map(|value| value as usize)
                    .or(row.concurrency),
                disabled: row.disabled,
                display: row.display.clone(),
            };
            self.inner.store.upsert_provider_instance(stored)?;
            row.rpm = body
                .gates
                .as_ref()
                .and_then(|gates| gates.get("rpm"))
                .and_then(Value::as_u64)
                .map(|value| value as u32)
                .or(row.rpm);
            row.concurrency = body
                .gates
                .as_ref()
                .and_then(|gates| gates.get("concurrency"))
                .and_then(Value::as_u64)
                .map(|value| value as usize)
                .or(row.concurrency);
            if let Some(factory) = self.inner.factory.as_ref()
                && let Ok(provider) = factory.build(&spec_from_row(&row, None))
            {
                instances[index] = InstanceEntry { row, provider };
            }
        } else if !self.provider_known(id) {
            return Err(ApiError::not_found(id));
        }
        drop(instances);
        self.rebuild()?;
        let object = self
            .providers_json()?
            .as_array()
            .and_then(|providers| {
                providers
                    .iter()
                    .find(|provider| provider["id"] == id)
                    .cloned()
            })
            .ok_or_else(|| ApiError::not_found(id))?;
        self.emit(
            Level::Info,
            "provider.health",
            Some(id),
            None,
            format!(
                "provider {id} is {}",
                object["health"].as_str().unwrap_or("unknown")
            ),
            json!({"id": id, "health": object["health"]}),
        );
        Ok(object)
    }

    pub fn delete_provider(&self, id: &str) -> Result<(), ApiError> {
        let removable = lock(&self.inner.instances)
            .iter()
            .any(|entry| entry.provider.id() == id);
        if !removable {
            return Err(ApiError::new(
                400,
                "not_removable",
                "built-in providers cannot be deleted; disable it instead",
            ));
        }
        self.inner.store.delete_provider_instance(id)?;
        lock(&self.inner.instances).retain(|entry| entry.provider.id() != id);
        self.rebuild()?;
        Ok(())
    }

    // -------------------------------------------------------------------------------------
    // Admin: accounts
    // -------------------------------------------------------------------------------------

    pub fn accounts_json(&self, query: &AccountQuery) -> Result<Value, ApiError> {
        let rows = self.inner.store.list_accounts()?;
        let quotas: HashMap<AccountId, Quota> = self.inner.store.quotas()?.into_iter().collect();
        let needle = query.q.as_deref().unwrap_or("").to_ascii_lowercase();
        let mut out = Vec::new();
        for row in rows {
            if let Some(provider) = &query.provider
                && &row.provider != provider
            {
                continue;
            }
            if let Some(status) = &query.status {
                let current = status_name(row.status);
                if current != status {
                    continue;
                }
            }
            if !needle.is_empty() {
                let haystack = format!(
                    "{} {} {} {}",
                    row.name,
                    row.label.clone().unwrap_or_default(),
                    row.group.clone().unwrap_or_default(),
                    row.provider
                )
                .to_ascii_lowercase();
                if !haystack.contains(&needle) {
                    continue;
                }
            }
            out.push(account_json(&row, quotas.get(&row.id)));
        }
        Ok(Value::Array(out))
    }

    pub async fn add_account(&self, body: Value) -> Result<Value, ApiError> {
        let body: AddAccount = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid account: {error}")))?;
        let provider_id = body.provider.trim().to_string();
        let provider = self
            .provider(&provider_id)
            .ok_or_else(|| ApiError::invalid(format!("unknown provider `{provider_id}`")))?;
        let is_commandcode = provider_id == "commandcode";
        let is_instance = lock(&self.inner.instances)
            .iter()
            .any(|entry| entry.provider.id() == provider_id);
        let importer = self
            .inner
            .importers
            .get(&provider_id)
            .filter(|_| !is_commandcode && !is_instance)
            .cloned();
        if !is_commandcode && !is_instance && importer.is_none() {
            return Err(ApiError::unsupported(
                "this provider adds accounts through its login flow",
            ));
        }
        let secret = Secret::new(body.secret.into_bytes());
        if secret.expose().is_empty() {
            return Err(ApiError::invalid("secret is required"));
        }
        let imported = match &importer {
            Some(importer) => importer.inspect(&provider_id, &secret).map_err(|error| {
                ApiError::new(
                    400,
                    "credential_rejected",
                    format!("the credential was rejected: {error}"),
                )
            })?,
            None => ImportedAccount::default(),
        };
        let name = {
            let typed = body.name.trim();
            if !typed.is_empty() {
                typed.to_string()
            } else {
                imported
                    .name
                    .clone()
                    .or_else(|| imported.identity.clone())
                    .ok_or_else(|| ApiError::invalid("name is required"))?
            }
        };
        let account = Account {
            id: AccountId("pending".to_string()),
            provider: provider_id.clone(),
            name,
            label: body.label.clone(),
            group: body.group.clone(),
            plan: body.plan.clone(),
            priority: body.priority.unwrap_or(0),
            status: AccountStatus::Active,
            proxy_url: body.proxy_url.clone(),
            secret: secret.clone(),
            meta: imported.meta.clone(),
        };
        // Antigravity onboarding can wait on two 12 s attempts; pasted credentials get a
        // longer window than a probe.
        let verify_timeout = if importer.is_some() {
            Duration::from_secs(60)
        } else {
            PROBE_TIMEOUT
        };
        let verified = tokio::time::timeout(verify_timeout, provider.models(&account))
            .await
            .map_err(|_| {
                ApiError::new(
                    400,
                    "credential_rejected",
                    "the upstream did not answer in time",
                )
            })?;
        if let Err(error) = verified {
            return Err(ApiError::new(
                400,
                "credential_rejected",
                format!("the credential was rejected: {error}"),
            ));
        }
        let id = self.inner.store.upsert_account(NewAccount {
            provider: provider_id.clone(),
            name: account.name.clone(),
            identity: imported.identity.clone(),
            label: body.label,
            group: body.group,
            plan: body.plan,
            proxy_url: body.proxy_url,
            secret,
            meta: imported.meta,
        })?;
        if let Some(priority) = body.priority {
            self.inner.store.update_account(
                &id,
                AccountPatch {
                    priority: Some(priority),
                    ..AccountPatch::default()
                },
            )?;
        }
        self.rebuild()?;
        let _ = self.sync_catalog(Some(&provider_id)).await;
        let row = self
            .inner
            .store
            .list_accounts()?
            .into_iter()
            .find(|row| row.id == id)
            .ok_or_else(|| ApiError::not_found(&id.0))?;
        Ok(account_json(&row, None))
    }

    pub fn patch_account(&self, id: &str, body: Value) -> Result<Value, ApiError> {
        let body: PatchAccount = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid patch: {error}")))?;
        let mut patch = AccountPatch {
            label: body.label.map(Some),
            group: body.group.map(Some),
            priority: body.priority,
            plan: body.plan.map(Some),
            proxy_url: body.proxy_url.map(Some),
            ..AccountPatch::default()
        };
        if let Some(status) = body.status.as_deref() {
            match status {
                "paused" => {
                    patch.disabled = Some(true);
                    patch.status = Some((AccountStatus::Paused, None));
                }
                "active" => {
                    patch.disabled = Some(false);
                    patch.status = Some((AccountStatus::Active, None));
                }
                other => {
                    return Err(ApiError::invalid(format!(
                        "status must be paused or active, not `{other}`"
                    )));
                }
            }
        }
        let account_id = AccountId(id.to_string());
        self.inner.store.update_account(&account_id, patch)?;
        self.rebuild()?;
        let row = self
            .inner
            .store
            .list_accounts()?
            .into_iter()
            .find(|row| row.id.0 == id)
            .ok_or_else(|| ApiError::not_found(id))?;
        Ok(account_json(&row, None))
    }

    pub fn delete_account(&self, id: &str) -> Result<(), ApiError> {
        self.inner
            .store
            .delete_account(&AccountId(id.to_string()))?;
        self.rebuild()?;
        Ok(())
    }

    pub async fn probe_account(&self, id: &str) -> Result<Value, ApiError> {
        let account_id = AccountId(id.to_string());
        let account = self.inner.store.load_account(&account_id)?;
        let provider = self
            .provider(&account.provider)
            .ok_or_else(|| ApiError::invalid(format!("unknown provider `{}`", account.provider)))?;
        let quota = tokio::time::timeout(PROBE_TIMEOUT, provider.quota(&account))
            .await
            .map_err(|_| ApiError::new(504, "upstream_timeout", "the upstream did not answer"))??;
        self.inner.store.save_quota(&account_id, &quota)?;
        self.router().set_quota(&account_id, quota);
        if let Ok(Ok(models)) = tokio::time::timeout(PROBE_TIMEOUT, provider.models(&account)).await
        {
            let outcome = self.inner.store.sync_models(&account.provider, &models)?;
            let catalog = self.inner.store.router_models(&account.provider)?;
            self.router().set_catalog(&account.provider, catalog);
            self.refresh_gone_models()?;
            if outcome.added > 0 || outcome.removed > 0 {
                self.emit(
                    Level::Info,
                    "catalog.changed",
                    Some(&account.provider),
                    None,
                    format!(
                        "catalog for {}: {} new, {} gone",
                        account.provider, outcome.added, outcome.removed
                    ),
                    json!({
                        "provider": account.provider,
                        "added": outcome.added,
                        "removed": outcome.removed,
                    }),
                );
            }
        }
        let quotas: HashMap<AccountId, Quota> = self.inner.store.quotas()?.into_iter().collect();
        let row = self
            .inner
            .store
            .list_accounts()?
            .into_iter()
            .find(|row| row.id == account_id)
            .ok_or_else(|| ApiError::not_found(id))?;
        Ok(account_json(&row, quotas.get(&account_id)))
    }

    pub async fn reset_session(&self, id: &str) -> Result<(), ApiError> {
        let account = self.inner.store.load_account(&AccountId(id.to_string()))?;
        if account.provider != "freepi" {
            return Err(ApiError::unsupported(
                "session reset is only available for FreePi accounts",
            ));
        }
        let hook = self
            .inner
            .reset_hook
            .as_ref()
            .ok_or_else(|| ApiError::unsupported("session reset is not available here"))?;
        hook.reset(&account).await?;
        Ok(())
    }

    // -------------------------------------------------------------------------------------
    // Admin: login flows (PRD §5.6.3)
    // -------------------------------------------------------------------------------------

    pub async fn start_login(&self, body: Value) -> Result<Value, ApiError> {
        let body: StartLogin = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid login: {error}")))?;
        let provider_id = body.provider.trim().to_string();
        let provider = self
            .provider(&provider_id)
            .ok_or_else(|| ApiError::invalid(format!("unknown provider `{provider_id}`")))?;
        let loginer = provider
            .login()
            .ok_or_else(|| ApiError::unsupported("this provider has no login flow"))?;
        let attempt = loginer
            .start(ob_core::login::LoginStart {
                label: body.label.clone(),
                group: body.group.clone(),
                proxy_url: body.proxy_url.clone(),
            })
            .await?;
        let (flow, user_code, verification_url, confirm_code, connect_url) = match &attempt.flow {
            ob_core::login::LoginFlow::DeviceCode {
                verification_uri,
                user_code,
            } => (
                "device_code",
                Some(user_code.clone()),
                Some(verification_uri.clone()),
                None,
                None,
            ),
            ob_core::login::LoginFlow::Url { connect_url, code } => (
                "connect_url",
                None,
                None,
                Some(code.clone()),
                Some(connect_url.clone()),
            ),
            ob_core::login::LoginFlow::Popup => {
                loginer.cancel(&attempt.id).await;
                return Err(ApiError::unsupported(
                    "browser login arrives with the Gemini and Antigravity providers",
                ));
            }
        };
        {
            let mut logins = lock(&self.inner.logins);
            logins.insert(
                attempt.id.clone(),
                LoginEntry {
                    provider: provider_id.clone(),
                    state: "pending".to_string(),
                    account_id: None,
                    error: None,
                    expires_at_ms: attempt.expires_at_ms,
                    interval_ms: LOGIN_INTERVAL_MS,
                    label: body.label.clone(),
                    group: body.group.clone(),
                    proxy_url: body.proxy_url.clone(),
                },
            );
        }
        let surface = self.clone();
        let login_id = attempt.id.clone();
        tokio::spawn(async move {
            surface.poll_login(provider, login_id, provider_id).await;
        });
        self.emit(
            Level::Info,
            "login.state",
            Some(&body.provider),
            None,
            format!("login {} started", attempt.id),
            json!({"id": attempt.id, "state": "pending"}),
        );
        Ok(json!({
            "id": attempt.id,
            "provider": body.provider,
            "flow": flow,
            "user_code": user_code,
            "verification_url": verification_url,
            "confirm_code": confirm_code,
            "connect_url": connect_url,
            "expires_at_ms": attempt.expires_at_ms,
            "interval_ms": LOGIN_INTERVAL_MS,
        }))
    }

    async fn poll_login(&self, provider: Arc<dyn Provider>, id: String, provider_id: String) {
        loop {
            let (state, expires_at, interval) = {
                let logins = lock(&self.inner.logins);
                let Some(entry) = logins.get(&id) else {
                    return;
                };
                (entry.state.clone(), entry.expires_at_ms, entry.interval_ms)
            };
            if state != "pending" {
                return;
            }
            if now_ms() >= expires_at {
                self.finish_login(&id, "expired", None, None);
                return;
            }
            tokio::time::sleep(Duration::from_millis(interval)).await;
            let Some(loginer) = provider.login() else {
                self.finish_login(
                    &id,
                    "failed",
                    None,
                    Some((
                        "unsupported".into(),
                        "this provider has no login flow".into(),
                    )),
                );
                return;
            };
            match loginer.poll(&id).await {
                ob_core::login::LoginState::Pending => continue,
                ob_core::login::LoginState::Failed(error) => {
                    self.finish_login(
                        &id,
                        "failed",
                        None,
                        Some((error.envelope_code(), error.message)),
                    );
                    return;
                }
                ob_core::login::LoginState::Done(credential) => {
                    let proxy = lock(&self.inner.logins)
                        .get(&id)
                        .and_then(|entry| entry.proxy_url.clone());
                    if let Err(error) = loginer.verify(&credential, proxy.as_deref()).await {
                        self.finish_login(
                            &id,
                            "failed",
                            None,
                            Some((error.envelope_code(), error.message)),
                        );
                        return;
                    }
                    let (label, group) = {
                        let logins = lock(&self.inner.logins);
                        let Some(entry) = logins.get(&id) else {
                            return;
                        };
                        (entry.label.clone(), entry.group.clone())
                    };
                    let name = label
                        .clone()
                        .filter(|label| !label.trim().is_empty())
                        .unwrap_or_else(|| credential.identity.clone());
                    let account = NewAccount {
                        provider: provider_id.clone(),
                        name,
                        identity: Some(credential.identity),
                        label,
                        group,
                        plan: credential
                            .meta
                            .get("plan")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        proxy_url: proxy,
                        secret: credential.secret,
                        meta: credential.meta,
                    };
                    match self.inner.store.upsert_account(account) {
                        Ok(account_id) => {
                            if let Err(error) = self.rebuild() {
                                warn!(error = %error.message, "router rebuild after login failed");
                            }
                            let _ = self.sync_catalog(Some(&provider_id)).await;
                            self.finish_login(&id, "done", Some(account_id.0), None);
                        }
                        Err(error) => {
                            self.finish_login(
                                &id,
                                "failed",
                                None,
                                Some(("internal_error".into(), error.to_string())),
                            );
                        }
                    }
                    return;
                }
            }
        }
    }

    fn finish_login(
        &self,
        id: &str,
        state: &str,
        account_id: Option<String>,
        error: Option<(String, String)>,
    ) {
        let provider = {
            let mut logins = lock(&self.inner.logins);
            let Some(entry) = logins.get_mut(id) else {
                return;
            };
            entry.state = state.to_string();
            entry.account_id.clone_from(&account_id);
            entry.error = error.clone();
            entry.provider.clone()
        };
        self.emit(
            if state == "failed" || state == "expired" {
                Level::Warn
            } else {
                Level::Info
            },
            "login.state",
            Some(&provider),
            account_id.as_deref().map(|id| AccountId(id.to_string())),
            if let Some((_, message)) = &error {
                format!("login {id} {state}: {message}")
            } else {
                format!("login {id} {state}")
            },
            json!({
                "id": id,
                "state": state,
                "account_id": account_id,
            }),
        );
    }

    pub fn login_status(&self, id: &str) -> Result<Value, ApiError> {
        let expired = {
            let logins = lock(&self.inner.logins);
            let entry = logins.get(id).ok_or_else(|| ApiError::not_found(id))?;
            entry.state == "pending" && now_ms() >= entry.expires_at_ms
        };
        if expired {
            self.finish_login(id, "expired", None, None);
        }
        let logins = lock(&self.inner.logins);
        let entry = logins.get(id).ok_or_else(|| ApiError::not_found(id))?;
        let mut out = json!({"id": id, "state": entry.state});
        if let Some(account_id) = &entry.account_id {
            out["account_id"] = json!(account_id);
        }
        if let Some((code, message)) = &entry.error {
            out["error"] = json!({"code": code, "message": message});
        }
        Ok(out)
    }

    pub async fn cancel_login(&self, id: &str) -> Result<(), ApiError> {
        let provider_id = {
            let logins = lock(&self.inner.logins);
            logins
                .get(id)
                .map(|entry| entry.provider.clone())
                .ok_or_else(|| ApiError::not_found(id))?
        };
        if let Some(provider) = self.provider(&provider_id)
            && let Some(loginer) = provider.login()
        {
            loginer.cancel(id).await;
        }
        self.finish_login(id, "cancelled", None, None);
        Ok(())
    }

    // -------------------------------------------------------------------------------------
    // Admin: models, tests, syncs
    // -------------------------------------------------------------------------------------

    pub fn models_json(&self, provider: Option<&str>) -> Result<Value, ApiError> {
        let rows = self.inner.store.list_models(provider)?;
        let out: Vec<Value> = rows
            .into_iter()
            .map(|row| {
                let caps = caps_json(&row.caps);
                json!({
                    "id": format!("{}/{}", row.provider, row.id),
                    "provider": row.provider,
                    "upstream_id": row.id,
                    "display": row.display,
                    "context": row.context,
                    "caps": caps,
                    "status": model_status(&row),
                    "new": row.state == "new",
                    "gone": row.state == "gone",
                    "last_seen_ms": row.last_seen_at_ms,
                })
            })
            .collect();
        Ok(Value::Array(out))
    }

    /// Sync one provider or every live one. Returns `{added, removed, total}` (PRD §5.6.2).
    pub async fn sync_models(&self, provider: Option<&str>) -> Result<Value, ApiError> {
        if let Some(provider) = provider
            && !self.provider_known(provider)
        {
            return Err(ApiError::not_found(provider));
        }
        let _guard = self.inner.sync_lock.lock().await;
        let targets: Vec<String> = match provider {
            Some(provider) => vec![provider.to_string()],
            None => self.live_providers().into_iter().collect(),
        };
        let mut added = 0usize;
        let mut removed = 0usize;
        for id in targets {
            let Some(provider) = self.provider(&id) else {
                continue;
            };
            if let Some(models) = self.fetch_catalog(&id, &provider).await {
                let outcome = self.inner.store.sync_models(&id, &models)?;
                added += outcome.added;
                removed += outcome.removed;
                let catalog = self.inner.store.router_models(&id)?;
                self.router().set_catalog(&id, catalog);
                self.refresh_gone_models()?;
                if outcome.added > 0 || outcome.removed > 0 {
                    self.emit(
                        Level::Info,
                        "catalog.changed",
                        Some(&id),
                        None,
                        format!(
                            "catalog for {id}: {} new, {} gone",
                            outcome.added, outcome.removed
                        ),
                        json!({"provider": id, "added": outcome.added, "removed": outcome.removed}),
                    );
                }
            }
        }
        let total = self.inner.store.list_models(provider)?.len();
        Ok(json!({"added": added, "removed": removed, "total": total}))
    }

    async fn fetch_catalog(&self, id: &str, provider: &Arc<dyn Provider>) -> Option<Vec<Model>> {
        let accounts: Vec<Account> = self
            .inner
            .store
            .load_accounts()
            .unwrap_or_default()
            .into_iter()
            .filter(|account| account.provider == id)
            .collect();
        let accounts = if accounts.is_empty() {
            provider.shared_account().into_iter().collect()
        } else {
            accounts
        };
        if accounts.is_empty() {
            // A static instance answers without an account only through its own provider;
            // `models()` still needs one, so skip rather than marking the catalog gone.
            return None;
        }
        let mut merged: BTreeMap<String, Model> = BTreeMap::new();
        let mut answered = false;
        for account in accounts {
            match tokio::time::timeout(PROBE_TIMEOUT, provider.models(&account)).await {
                Ok(Ok(models)) => {
                    answered = true;
                    for model in models {
                        merged.entry(model.id.clone()).or_insert(model);
                    }
                }
                Ok(Err(error)) => {
                    warn!(provider = id, error = %error, "catalog sync failed for an account");
                }
                Err(_) => warn!(provider = id, "catalog sync timed out for an account"),
            }
        }
        answered.then(|| merged.into_values().collect())
    }

    async fn sync_catalog(&self, provider: Option<&str>) -> Result<Value, ApiError> {
        self.sync_models(provider).await
    }

    /// Refresh every live account's quota (PRD §5.10). Failures stay in the logs; a provider
    /// being down must not block the others.
    pub async fn sync_quotas(&self) {
        let accounts = self.inner.store.load_accounts().unwrap_or_default();
        let live = self.live_providers();
        for account in accounts {
            if !live.contains(&account.provider) {
                continue;
            }
            let Some(provider) = self.provider(&account.provider) else {
                continue;
            };
            if let Ok(Ok(quota)) =
                tokio::time::timeout(PROBE_TIMEOUT, provider.quota(&account)).await
            {
                if let Err(error) = self.inner.store.save_quota(&account.id, &quota) {
                    warn!(error = %error, "saving quota failed");
                    continue;
                }
                self.router().set_quota(&account.id, quota);
            }
        }
    }

    // -------------------------------------------------------------------------------------
    // Admin: requests, usage, overview (.briefs/m3-observe-contract.md)
    // -------------------------------------------------------------------------------------

    pub fn admin_requests(&self, query: &RequestQuery) -> Result<Value, ApiError> {
        let limit = query.limit.unwrap_or(100).clamp(1, 500);
        let mut filter = RequestFilter {
            since_ms: query.since_ms,
            until_ms: query.until_ms,
            provider: query.provider.clone(),
            model: query.model.clone(),
            account_id: query.account_id.clone(),
            status_text: query.status.clone(),
            q: query.q.clone(),
            key_id: query.key_id.clone(),
            limit,
            ..RequestFilter::default()
        };
        if let Some(cursor) = &query.cursor {
            let (ts, id) = parse_cursor(cursor)
                .ok_or_else(|| ApiError::invalid("cursor is not a OneBridge cursor"))?;
            filter.before_ts_ms = Some(ts);
            filter.before_id = Some(id);
        }
        let rows = self.inner.store.query_requests(&filter)?;
        let accounts = self.account_names();
        let keys = self.key_names();
        let items: Vec<Value> = rows
            .iter()
            .map(|row| request_row_json(row, &keys, &accounts))
            .collect();
        let next_cursor = if rows.len() == limit as usize {
            rows.last().map(|row| format!("{}:{}", row.ts_ms, row.id))
        } else {
            None
        };
        Ok(json!({"items": items, "next_cursor": next_cursor}))
    }

    pub fn admin_request(&self, id: &str) -> Result<Value, ApiError> {
        let row = self
            .inner
            .store
            .request_by_id(id)?
            .ok_or_else(|| ApiError::not_found(id))?;
        let accounts = self.account_names();
        let keys = self.key_names();
        let mut value = request_row_json(&row, &keys, &accounts);
        let timeline: Vec<Value> = self
            .inner
            .store
            .events_for_request(id)?
            .into_iter()
            .filter_map(|event| {
                let kind = match event.kind.as_str() {
                    "request.attempt" => "attempt",
                    "request.failover" => "failover",
                    "request.commit" => "commit",
                    "request.error" => "error",
                    "request.done" => "done",
                    _ => return None,
                };
                let account = event.account_id.as_ref().map(|id| id.0.clone());
                json!({
                    "ts_ms": event.ts_ms,
                    "kind": kind,
                    "provider": event.provider,
                    "account_id": account,
                    "account_name": account.as_ref().and_then(|id| accounts.get(id)).cloned(),
                    "message": event.message,
                    "code": event.data.get("code").cloned(),
                })
                .into()
            })
            .collect();
        value["timeline"] = Value::Array(timeline);
        Ok(value)
    }

    pub fn usage_json(&self, days: u32, provider: Option<&str>) -> Result<Value, ApiError> {
        let now = now_ms();
        let since = now.saturating_sub(i64::from(days) * 86_400_000);
        let models = self.inner.store.usage_models(since, now, provider)?;
        let mut ttft: std::collections::HashMap<(String, String), Vec<u32>> =
            std::collections::HashMap::new();
        for (model_provider, model, value) in self.inner.store.usage_ttft(since, now, provider)? {
            ttft.entry((model_provider, model)).or_default().push(value);
        }
        let mut totals_requests = 0i64;
        let mut totals_errors = 0i64;
        let mut tokens_in = 0i64;
        let mut tokens_out = 0i64;
        let mut tokens_cached = 0i64;
        let mut tokens_reasoning = 0i64;
        let mut all_ttft = Vec::new();
        let mut by_provider: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        let mut by_model = Vec::new();
        for row in &models {
            totals_requests += row.requests;
            totals_errors += row.errors;
            tokens_in += row.tokens_in;
            tokens_out += row.tokens_out;
            tokens_cached += row.tokens_cached;
            tokens_reasoning += row.tokens_reasoning;
            by_provider.entry(row.provider.clone()).or_default().0 += row.requests;
            by_provider.entry(row.provider.clone()).or_default().1 +=
                row.tokens_in + row.tokens_out;
            let mut samples = ttft
                .get(&(row.provider.clone(), row.model.clone()))
                .cloned()
                .unwrap_or_default();
            all_ttft.extend(samples.iter().copied());
            let p50 = percentile_50(&mut samples);
            let success = if row.requests > 0 {
                (row.requests - row.errors) as f64 / row.requests as f64
            } else {
                0.0
            };
            let seconds = row.duration_ms as f64 / 1000.0;
            by_model.push(json!({
                "model": row.model,
                "provider": row.provider,
                "requests": row.requests,
                "tokens": row.tokens_in + row.tokens_out,
                "success_rate": success,
                "ttft_p50_ms": p50,
                "tokens_per_s": (seconds > 0.0).then(|| row.tokens_out as f64 / seconds),
            }));
        }
        let error_rate = if totals_requests > 0 {
            totals_errors as f64 / totals_requests as f64
        } else {
            0.0
        };
        let daily: Vec<Value> = self
            .inner
            .store
            .usage_days(days, provider)?
            .into_iter()
            .map(|day| {
                json!({
                    "day": day.day,
                    "requests": day.requests,
                    "tokens_in": day.tokens_in,
                    "tokens_out": day.tokens_out,
                    "tokens_cached": day.tokens_cached,
                    "tokens_reasoning": day.tokens_reasoning,
                })
            })
            .collect();
        Ok(json!({
            "totals": {
                "requests": totals_requests,
                "tokens_in": tokens_in,
                "tokens_out": tokens_out,
                "tokens_cached": tokens_cached,
                "tokens_reasoning": tokens_reasoning,
                "error_rate": error_rate,
                "ttft_p50_ms": percentile_50(&mut all_ttft),
            },
            "daily": daily,
            "by_provider": by_provider
                .into_iter()
                .map(|(provider, (requests, tokens))| {
                    json!({"provider": provider, "requests": requests, "tokens": tokens})
                })
                .collect::<Vec<_>>(),
            "by_model": by_model,
        }))
    }

    pub fn overview_json(&self) -> Result<Value, ApiError> {
        let now = now_ms();
        let today_start = now - now.rem_euclid(86_400_000);
        let today_models = self.inner.store.usage_models(today_start, now, None)?;
        let requests: i64 = today_models.iter().map(|row| row.requests).sum();
        let errors: i64 = today_models.iter().map(|row| row.errors).sum();
        let tokens: i64 = today_models
            .iter()
            .map(|row| row.tokens_in + row.tokens_out)
            .sum();
        let mut ttft: Vec<u32> = self
            .inner
            .store
            .usage_ttft(today_start, now, None)?
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        let error_rate = if requests > 0 {
            errors as f64 / requests as f64
        } else {
            0.0
        };
        let minute_now = (now / 60_000) * 60_000;
        let observed: std::collections::HashMap<i64, (i64, i64)> = self
            .inner
            .store
            .requests_per_minute(minute_now - 59 * 60_000)?
            .into_iter()
            .map(|(minute, requests, errors)| (minute, (requests, errors)))
            .collect();
        let per_minute: Vec<Value> = (0..60)
            .map(|index| {
                let minute = minute_now - (59 - index) * 60_000;
                let (requests, errors) = observed.get(&minute).copied().unwrap_or((0, 0));
                json!({"minute_ms": minute, "requests": requests, "errors": errors})
            })
            .collect();
        let providers: Vec<Value> = self
            .providers_json()?
            .as_array()
            .map(|providers| {
                providers
                    .iter()
                    .map(|provider| {
                        json!({
                            "id": provider["id"],
                            "display": provider["display"],
                            "health": provider["health"],
                            "accounts_ready": provider["accounts_ready"],
                            "accounts_total": provider["accounts_total"],
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let accounts = self.account_names();
        let events = self.inner.store.recent_events(200)?;
        let mut attention = Vec::new();
        for event in &events {
            let kind = match event.kind.as_str() {
                "account.status" => match event.data.get("to").and_then(Value::as_str) {
                    Some("expired") | Some("quarantined") => "account_expired",
                    _ => continue,
                },
                "quota.low" => "quota_low",
                "provider.health" => {
                    if event.data.get("health").and_then(Value::as_str) != Some("down") {
                        continue;
                    }
                    "provider_down"
                }
                "backup.failed" | "backup_failed" => "backup_failed",
                "cookie.rotate_failed" => "cookie_rotate_failed",
                _ => continue,
            };
            let account_id = event.account_id.as_ref().map(|id| id.0.clone());
            attention.push(json!({
                "kind": kind,
                "provider": event.provider,
                "account_id": account_id,
                "account_name": account_id.as_ref().and_then(|id| accounts.get(id)).cloned(),
                "message": event.message,
                "ts_ms": event.ts_ms,
            }));
            if attention.len() == 20 {
                break;
            }
        }
        let activity: Vec<Value> = self
            .inner
            .store
            .recent_events(20)?
            .into_iter()
            .map(|event| {
                json!({
                    "ts_ms": event.ts_ms,
                    "level": level_name(event.level),
                    "kind": event.kind,
                    "provider": event.provider,
                    "message": event.message,
                })
            })
            .collect();
        Ok(json!({
            "today": {
                "requests": requests,
                "tokens": tokens,
                "error_rate": error_rate,
                "ttft_p50_ms": percentile_50(&mut ttft),
            },
            "per_minute": per_minute,
            "providers": providers,
            "attention": attention,
            "activity": activity,
        }))
    }

    fn account_names(&self) -> HashMap<String, String> {
        self.inner
            .store
            .list_accounts()
            .unwrap_or_default()
            .into_iter()
            .map(|row| (row.id.0, row.name))
            .collect()
    }

    fn key_names(&self) -> HashMap<String, String> {
        self.inner
            .store
            .list_api_keys()
            .unwrap_or_default()
            .into_iter()
            .map(|key| (key.id, key.name))
            .collect()
    }

    // -------------------------------------------------------------------------------------
    // Admin: combos, aliases, system prompts, settings sections, peers (.briefs/m3-manage-contract.md)
    // -------------------------------------------------------------------------------------

    pub fn combos_json(&self) -> Result<Value, ApiError> {
        let gone: HashSet<(String, String)> = self.gone_models()?.into_iter().collect();
        let out: Vec<Value> = self
            .inner
            .store
            .combos()?
            .into_iter()
            .map(|row| combo_json(&row, &gone, self.router().as_ref()))
            .collect();
        Ok(Value::Array(out))
    }

    pub fn put_combo(&self, name: &str, body: Value) -> Result<Value, ApiError> {
        let name = name.trim();
        if !valid_combo_name(name) {
            return Err(ApiError::invalid(
                "combo names are 1-48 chars of [a-z0-9][a-z0-9._-]*",
            ));
        }
        let body: ComboBody = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid combo: {error}")))?;
        let mode = match body.mode.as_str() {
            "fallback" => "fallback",
            "round-robin" => "round-robin",
            other => {
                return Err(ApiError::invalid(format!(
                    "mode must be fallback or round-robin, not `{other}`"
                )));
            }
        };
        if body.steps.is_empty() {
            return Err(ApiError::invalid("a combo needs at least one step"));
        }
        if !body.force.unwrap_or(false) {
            let catalog: HashSet<String> = self
                .router()
                .catalog()
                .into_iter()
                .map(|entry| entry.public_id)
                .collect();
            let combos: HashSet<String> = self
                .inner
                .store
                .combos()?
                .into_iter()
                .map(|row| format!("combo:{}", row.name))
                .collect();
            let unknown: Vec<&String> = body
                .steps
                .iter()
                .filter(|step| !catalog.contains(*step) && !combos.contains(*step))
                .collect();
            if !unknown.is_empty() {
                return Err(ApiError::new(
                    400,
                    "unknown_model",
                    format!(
                        "not in the catalog: {}",
                        unknown
                            .iter()
                            .map(|step| step.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
        }
        let steps: Vec<String> = body
            .steps
            .iter()
            .map(|step| step.trim().to_string())
            .filter(|step| !step.is_empty())
            .collect();
        self.inner
            .store
            .upsert_combo(name, mode, body.stickiness.unwrap_or(1), &steps)?;
        self.refresh_router_data()?;
        let row = self
            .inner
            .store
            .combos()?
            .into_iter()
            .find(|row| row.name == name)
            .ok_or_else(|| ApiError::internal("combo vanished after save"))?;
        let gone: HashSet<(String, String)> = self.gone_models()?.into_iter().collect();
        Ok(combo_json(&row, &gone, self.router().as_ref()))
    }

    pub fn delete_combo(&self, name: &str) -> Result<(), ApiError> {
        if !self.inner.store.delete_combo(name)? {
            return Err(ApiError::not_found(name));
        }
        self.refresh_router_data()?;
        Ok(())
    }

    pub fn aliases_json(&self) -> Result<Value, ApiError> {
        let out: Vec<Value> = self
            .inner
            .store
            .aliases()?
            .into_iter()
            .map(alias_json)
            .collect();
        Ok(Value::Array(out))
    }

    pub fn add_alias(&self, body: Value) -> Result<Value, ApiError> {
        let body: AliasBody = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid alias: {error}")))?;
        let kind = match body.kind.as_str() {
            "model" => "model",
            "prefix" => "prefix",
            other => {
                return Err(ApiError::invalid(format!(
                    "kind must be model or prefix, not `{other}`"
                )));
            }
        };
        let from = body.from.trim().to_string();
        let to = body.to.trim().to_string();
        if from.is_empty() || to.is_empty() {
            return Err(ApiError::invalid("from and to are required"));
        }
        if kind == "model" && !to.contains('/') && body.provider.is_none() {
            return Err(ApiError::invalid(
                "a model alias needs `provider` or a to of provider/model",
            ));
        }
        let id = self
            .inner
            .store
            .add_alias(kind, body.provider.as_deref(), &from, &to)
            .map_err(|error| match error {
                StoreError::Conflict(from) => ApiError::new(
                    409,
                    "alias_exists",
                    format!("alias `{from}` already exists"),
                ),
                other => other.into(),
            })?;
        self.refresh_router_data()?;
        let row = self
            .inner
            .store
            .alias_by_id(id)?
            .ok_or_else(|| ApiError::internal("alias vanished after save"))?;
        Ok(alias_json(row))
    }

    pub fn delete_alias(&self, id: i64) -> Result<(), ApiError> {
        let row = self
            .inner
            .store
            .alias_by_id(id)?
            .ok_or_else(|| ApiError::not_found(id))?;
        if row.source == "seed" {
            return Err(ApiError::new(
                400,
                "seed_alias",
                "seed aliases are built in; delete a user alias instead",
            ));
        }
        self.inner.store.delete_alias(id)?;
        self.refresh_router_data()?;
        Ok(())
    }

    pub fn system_prompts_json(
        &self,
        target_kind: Option<&str>,
        target: Option<&str>,
    ) -> Result<Value, ApiError> {
        let out: Vec<Value> = self
            .inner
            .store
            .list_system_prompts(target_kind, target)?
            .into_iter()
            .map(prompt_json)
            .collect();
        Ok(Value::Array(out))
    }

    pub fn put_system_prompt(&self, id: Option<&str>, body: Value) -> Result<Value, ApiError> {
        let body: PromptBody = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid system prompt: {error}")))?;
        if !matches!(
            body.target_kind.as_str(),
            "model" | "combo" | "auto" | "provider"
        ) {
            return Err(ApiError::invalid(
                "target_kind must be model, combo, auto or provider",
            ));
        }
        if !matches!(body.mode.as_str(), "prepend" | "append" | "replace") {
            return Err(ApiError::invalid("mode must be prepend, append or replace"));
        }
        if body.target.trim().is_empty() {
            return Err(ApiError::invalid("target is required"));
        }
        if body.text.len() > 32 * 1024 {
            return Err(ApiError::invalid("prompt text is limited to 32 KiB"));
        }
        let enabled = body.enabled.unwrap_or(true);
        let existing = match id {
            Some(id) => Some(
                self.inner
                    .store
                    .system_prompt(id)?
                    .ok_or_else(|| ApiError::not_found(id))?,
            ),
            None => None,
        };
        let row = SystemPromptRow {
            id: existing
                .as_ref()
                .map(|row| row.id.clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            target_kind: body.target_kind,
            target: body.target,
            mode: body.mode,
            text: body.text,
            enabled,
            version: 1,
            updated_at_ms: 0,
        };
        let stored = match existing {
            None => {
                self.inner.store.insert_system_prompt(&row)?;
                self.inner
                    .store
                    .system_prompt(&row.id)?
                    .ok_or_else(|| ApiError::internal("prompt vanished after save"))?
            }
            Some(_) => {
                let (version, updated_at) = self.inner.store.update_system_prompt(&row)?;
                SystemPromptRow {
                    version,
                    updated_at_ms: updated_at,
                    ..row
                }
            }
        };
        Ok(prompt_json(stored))
    }

    pub fn delete_system_prompt(&self, id: &str) -> Result<(), ApiError> {
        if !self.inner.store.delete_system_prompt(id)? {
            return Err(ApiError::not_found(id));
        }
        Ok(())
    }

    /// Typed settings sections (retention/egress/telegram/r2/agy). `None` means the key is not
    /// one of these and the generic key/value route handles it.
    pub fn settings_section(&self, key: &str) -> Option<Result<Value, ApiError>> {
        if !matches!(
            key,
            "retention" | "egress" | "telegram" | "r2" | "agy" | "bench"
        ) {
            return None;
        }
        Some(self.settings_section_value(key))
    }

    fn settings_section_value(&self, key: &str) -> Result<Value, ApiError> {
        match key {
            "retention" => {
                let stored = self
                    .inner
                    .store
                    .setting("retention")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| json!({}));
                Ok(json!({
                    "request_days": stored.get("request_days").cloned().unwrap_or(json!(14)),
                    "events_days": stored.get("events_days").cloned().unwrap_or(json!(14)),
                    "backup_keep": stored.get("backup_keep").cloned().unwrap_or(json!(7)),
                }))
            }
            "bench" => {
                let stored = self
                    .inner
                    .store
                    .setting("bench")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| json!({}));
                Ok(json!({
                    "nightly_budget": stored.get("nightly_budget").cloned().unwrap_or_else(|| json!({})),
                    "hour": stored.get("hour").cloned().unwrap_or_else(|| json!("02:00")),
                }))
            }
            "egress" => {
                let stored = self
                    .inner
                    .store
                    .setting("egress")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| json!({}));
                let mut out = serde_json::Map::new();
                if let Value::Object(map) = stored {
                    for (provider, value) in map {
                        let url = value.get("proxy_url").and_then(Value::as_str).unwrap_or("");
                        out.insert(
                            provider,
                            json!({
                                "proxy_url_set": !url.is_empty(),
                                "proxy_url_hint": (!url.is_empty()).then(|| last4(url)),
                            }),
                        );
                    }
                }
                Ok(Value::Object(out))
            }
            "telegram" => {
                let stored = self
                    .inner
                    .store
                    .setting("telegram")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| json!({}));
                let token = self.inner.store.secret_setting("telegram.bot_token")?;
                let hint = token.as_ref().and_then(secret_hint);
                Ok(json!({
                    "enabled": stored.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                    "chat_id": stored.get("chat_id").cloned().unwrap_or(json!("")),
                    "bot_token_set": token.is_some(),
                    "bot_token_hint": hint,
                }))
            }
            "r2" => {
                let stored = self
                    .inner
                    .store
                    .setting("r2")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| json!({}));
                let secret = self.inner.store.secret_setting("r2.secret_access_key")?;
                let mut out = stored;
                out["secret_set"] = json!(secret.is_some());
                Ok(out)
            }
            "agy" => {
                let stored = self
                    .inner
                    .store
                    .setting("agy")
                    .ok()
                    .flatten()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                Ok(json!({
                    "reserve_percent": stored.get("reserve_percent").cloned().unwrap_or(json!(5.0)),
                }))
            }
            _ => Err(ApiError::internal("unknown settings section")),
        }
    }

    pub fn put_settings_section(&self, key: &str, body: Value) -> Option<Result<(), ApiError>> {
        if !matches!(
            key,
            "retention" | "egress" | "telegram" | "r2" | "agy" | "bench"
        ) {
            return None;
        }
        Some(self.put_settings_section_value(key, body))
    }

    fn put_settings_section_value(&self, key: &str, body: Value) -> Result<(), ApiError> {
        match key {
            "bench" => {
                let hour = body.get("hour").and_then(Value::as_str).unwrap_or("02:00");
                let valid_hour = hour
                    .split_once(':')
                    .map(|(h, m)| {
                        h.parse::<u8>().is_ok_and(|h| h < 24)
                            && m.len() == 2
                            && m.parse::<u8>().is_ok_and(|m| m < 60)
                    })
                    .unwrap_or(false);
                if !valid_hour {
                    return Err(ApiError::invalid("hour must be HH:MM"));
                }
                let mut budgets = serde_json::Map::new();
                match body.get("nightly_budget") {
                    Some(Value::Object(map)) => {
                        for (provider, value) in map {
                            let Some(budget) = value.as_u64() else {
                                return Err(ApiError::invalid(format!(
                                    "nightly_budget for `{provider}` must be a whole number"
                                )));
                            };
                            budgets.insert(provider.clone(), json!(budget));
                        }
                    }
                    None | Some(Value::Null) => {}
                    Some(_) => return Err(ApiError::invalid("nightly_budget must be an object")),
                }
                self.inner
                    .store
                    .set_setting("bench", &json!({"nightly_budget": budgets, "hour": hour}))?;
                Ok(())
            }
            "retention" => {
                let request_days = body.get("request_days").and_then(Value::as_u64);
                let events_days = body.get("events_days").and_then(Value::as_u64);
                let backup_keep = body.get("backup_keep").and_then(Value::as_u64);
                if let Some(days) = request_days
                    && !(1..=365).contains(&days)
                {
                    return Err(ApiError::invalid("request_days must be 1..365"));
                }
                if let Some(days) = events_days
                    && !(1..=365).contains(&days)
                {
                    return Err(ApiError::invalid("events_days must be 1..365"));
                }
                if let Some(keep) = backup_keep
                    && !(1..=60).contains(&keep)
                {
                    return Err(ApiError::invalid("backup_keep must be 1..60"));
                }
                let mut stored = self
                    .inner
                    .store
                    .setting("retention")
                    .ok()
                    .flatten()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                for (field, value) in [
                    ("request_days", request_days),
                    ("events_days", events_days),
                    ("backup_keep", backup_keep),
                ] {
                    if let Some(value) = value {
                        stored[field] = json!(value);
                    }
                }
                self.inner.store.set_setting("retention", &stored)?;
                if let Some(days) = request_days {
                    // The rollup job reads the flat key.
                    self.inner
                        .store
                        .set_setting("retention_days", &json!(days))?;
                }
                Ok(())
            }
            "egress" => {
                let Value::Object(input) = body else {
                    return Err(ApiError::invalid("egress must be an object"));
                };
                let mut stored = self
                    .inner
                    .store
                    .setting("egress")
                    .ok()
                    .flatten()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                for (provider, value) in input {
                    match value.get("proxy_url") {
                        Some(Value::Null) => {
                            stored[&provider] = Value::Null;
                        }
                        Some(Value::String(url)) => {
                            let url = url.trim();
                            if !(url.starts_with("http://")
                                || url.starts_with("https://")
                                || url.starts_with("socks5://")
                                || url.starts_with("socks5h://"))
                            {
                                return Err(ApiError::invalid(format!(
                                    "proxy_url for `{provider}` must be an http(s) or socks5 URL"
                                )));
                            }
                            stored[&provider] = json!({"proxy_url": url});
                        }
                        _ => {
                            return Err(ApiError::invalid(format!(
                                "proxy_url for `{provider}` must be a string or null"
                            )));
                        }
                    }
                }
                self.inner.store.set_setting("egress", &stored)?;
                Ok(())
            }
            "telegram" => {
                let mut stored = self
                    .inner
                    .store
                    .setting("telegram")
                    .ok()
                    .flatten()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                if let Some(enabled) = body.get("enabled") {
                    let Some(enabled) = enabled.as_bool() else {
                        return Err(ApiError::invalid("enabled must be a bool"));
                    };
                    stored["enabled"] = json!(enabled);
                }
                if let Some(chat_id) = body.get("chat_id") {
                    let Some(chat_id) = chat_id.as_str() else {
                        return Err(ApiError::invalid("chat_id must be a string"));
                    };
                    stored["chat_id"] = json!(chat_id.trim());
                }
                if let Some(token) = body.get("bot_token").and_then(Value::as_str) {
                    if token.trim().is_empty() {
                        return Err(ApiError::invalid("bot_token must not be empty"));
                    }
                    self.inner.store.set_secret_setting(
                        "telegram.bot_token",
                        &Secret::new(token.trim().as_bytes().to_vec()),
                    )?;
                }
                self.inner.store.set_setting("telegram", &stored)?;
                Ok(())
            }
            "r2" => {
                let mut stored = self
                    .inner
                    .store
                    .setting("r2")
                    .ok()
                    .flatten()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                for field in [
                    "enabled",
                    "account_id",
                    "bucket",
                    "access_key_id",
                    "prefix",
                    "keep_days",
                ] {
                    if let Some(value) = body.get(field) {
                        stored[field] = value.clone();
                    }
                }
                if let Some(secret) = body.get("secret_access_key").and_then(Value::as_str) {
                    self.inner.store.set_secret_setting(
                        "r2.secret_access_key",
                        &Secret::new(secret.trim().as_bytes().to_vec()),
                    )?;
                }
                self.inner.store.set_setting("r2", &stored)?;
                Ok(())
            }
            "agy" => {
                let Some(value) = body.get("reserve_percent") else {
                    return Err(ApiError::invalid("reserve_percent is required"));
                };
                let Some(value) = value.as_f64() else {
                    return Err(ApiError::invalid("reserve_percent must be a number"));
                };
                if !(0.0..=50.0).contains(&value) {
                    return Err(ApiError::invalid("reserve_percent must be 0..50"));
                }
                self.inner
                    .store
                    .set_setting("agy", &json!({"reserve_percent": value}))?;
                Ok(())
            }
            _ => Err(ApiError::internal("unknown settings section")),
        }
    }

    pub async fn telegram_test(&self) -> Value {
        let stored = self
            .inner
            .store
            .setting("telegram")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        if stored.get("enabled").and_then(Value::as_bool) != Some(true) {
            return json!({"ok": false, "error": "telegram is disabled"});
        }
        if stored
            .get("chat_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            return json!({"ok": false, "error": "chat_id is not set"});
        }
        if self
            .inner
            .store
            .secret_setting("telegram.bot_token")
            .ok()
            .flatten()
            .is_none()
        {
            return json!({"ok": false, "error": "bot_token is not set"});
        }
        match self
            .inner
            .notifier
            .send("<b>OneBridge</b> test notification")
            .await
        {
            Ok(()) => json!({"ok": true}),
            Err(error) => json!({"ok": false, "error": error}),
        }
    }

    pub fn peers_json(&self) -> Result<Value, ApiError> {
        let out: Vec<Value> = self
            .inner
            .store
            .peers()?
            .into_iter()
            .map(peer_json)
            .collect();
        Ok(Value::Array(out))
    }

    pub fn add_peer(&self, body: Value) -> Result<Value, ApiError> {
        let body: PeerBody = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid peer: {error}")))?;
        let name = body.name.trim().to_string();
        let url = body.url.trim().trim_end_matches('/').to_string();
        if name.is_empty() {
            return Err(ApiError::invalid("name is required"));
        }
        if !peer_url_allowed(&url) {
            return Err(ApiError::invalid(
                "peer URLs must be https, or http on a loopback address",
            ));
        }
        let admin_key = Secret::new(body.admin_key.trim().as_bytes().to_vec());
        if admin_key.expose().is_empty() {
            return Err(ApiError::invalid("admin_key is required"));
        }
        let cf_client_id = body
            .cf_client_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .map(|value| Secret::new(value.trim().as_bytes().to_vec()));
        let cf_client_secret = body
            .cf_client_secret
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .map(|value| Secret::new(value.trim().as_bytes().to_vec()));
        let id = uuid::Uuid::new_v4().to_string();
        self.inner.store.upsert_peer(
            &id,
            &name,
            &url,
            Some(&admin_key),
            cf_client_id.as_ref(),
            cf_client_secret.as_ref(),
        )?;
        let peer = self
            .inner
            .store
            .peer(&id)?
            .ok_or_else(|| ApiError::internal("peer vanished after save"))?;
        Ok(peer_json(peer))
    }

    pub fn delete_peer(&self, id: &str) -> Result<(), ApiError> {
        if !self.inner.store.delete_peer(id)? {
            return Err(ApiError::not_found(id));
        }
        Ok(())
    }

    pub async fn test_peer(&self, id: &str) -> Result<Value, ApiError> {
        let peer = self
            .inner
            .store
            .peer(id)?
            .ok_or_else(|| ApiError::not_found(id))?;
        let Some(admin_key) = &peer.admin_key else {
            return Ok(json!({"ok": false, "error": "the peer has no admin key"}));
        };
        let key = admin_key.expose_str().unwrap_or_default().to_string();
        let url = format!("{}/health", peer.url);
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                return Ok(json!({"ok": false, "error": error.to_string()}));
            }
        };
        let started = Instant::now();
        match client.get(&url).bearer_auth(key).send().await {
            Ok(response) if response.status().is_success() => {
                let latency_ms = started.elapsed().as_millis() as u64;
                let _ = self.inner.store.set_peer_status(id, "ok", Some(now_ms()));
                Ok(json!({"ok": true, "latency_ms": latency_ms}))
            }
            Ok(response) => {
                let _ = self.inner.store.set_peer_status(id, "down", Some(now_ms()));
                Ok(json!({
                    "ok": false,
                    "latency_ms": started.elapsed().as_millis() as u64,
                    "error": format!("peer answered {}", response.status()),
                }))
            }
            Err(error) => {
                let _ = self.inner.store.set_peer_status(id, "down", Some(now_ms()));
                Ok(json!({"ok": false, "error": error.to_string()}))
            }
        }
    }

    /// `GET /api/admin/system` (manage contract): version, uptime, database, doctor checks.
    pub fn system_json(&self) -> Value {
        let path = self.inner.store.db_path();
        let home = path
            .parent()
            .map(|parent| parent.display().to_string())
            .unwrap_or_default();
        let backups = path.parent().map(|parent| parent.join("backups"));
        let last_backup = backups.and_then(|dir| newest_file_ms(&dir));
        let backup_ok = last_backup.is_some_and(|ms| now_ms() - ms < 26 * 3_600_000);
        let live = self.live_providers().len();
        let size = self.inner.store.db_size_bytes();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "home": home,
            "db_size_bytes": size,
            "last_backup_ms": last_backup,
            "doctor": [
                {
                    "check": "database",
                    "ok": size > 0,
                    "detail": format!("{} bytes at {}", size, path.display()),
                },
                {
                    "check": "backups",
                    "ok": backup_ok,
                    "detail": match last_backup {
                        Some(ms) => format!("last backup {ms}"),
                        None => "no backup yet".to_string(),
                    },
                },
                {
                    "check": "providers",
                    "ok": live > 0,
                    "detail": format!("{live} provider(s) live"),
                },
            ],
        })
    }

    // -------------------------------------------------------------------------------------
    // System prompts (PRD §5.16)
    // -------------------------------------------------------------------------------------

    /// Picks the prompt for this request: model, then combo/auto, then provider (PRD §5.16).
    /// Returns the row and the rendered text.
    pub fn resolve_prompt(
        &self,
        requested: &str,
        target: &Target,
    ) -> Result<Option<(SystemPromptRow, String)>, ApiError> {
        let prompts = self.inner.store.list_system_prompts(None, None)?;
        let enabled = |row: &&SystemPromptRow| row.enabled;
        let pick = |kind: &str, name: &str| {
            prompts
                .iter()
                .find(|row| row.target_kind == kind && row.target == name)
                .filter(enabled)
        };
        let found = if target.provider == "combo" {
            pick("combo", &target.model)
        } else if requested.starts_with("auto/") || target.provider == "auto" {
            pick("auto", requested)
                .or_else(|| pick("auto", &target.model))
                .or_else(|| pick("provider", &target.provider))
        } else {
            let canonical = format!("{}/{}", target.provider, target.model);
            pick("model", &canonical)
                .or_else(|| pick("model", &target.model))
                .or_else(|| pick("provider", &target.provider))
        };
        let Some(row) = found else {
            return Ok(None);
        };
        let text = render_prompt(&row.text, &target.model, &target.provider);
        Ok(Some((row.clone(), text)))
    }

    /// Applies [`resolve_prompt`] to the request messages and returns `(prompt_id, version)`.
    pub fn apply_prompt(
        &self,
        request: &mut ChatRequest,
        requested: &str,
        target: &Target,
    ) -> Result<Option<(String, i64)>, ApiError> {
        let Some((row, text)) = self.resolve_prompt(requested, target)? else {
            return Ok(None);
        };
        apply_prompt_text(&mut request.messages, &row.mode, &text);
        Ok(Some((row.id, row.version)))
    }

    pub async fn test_model(&self, model: &str) -> Value {
        let entry = ob_router::Entry::V1;
        let model = model.trim().to_string();
        let target = match self.router().resolve(entry, &model) {
            Ok(target) => target,
            Err(error) => return test_error(&model, 0, &error),
        };
        self.test_target(&model, target).await
    }

    pub async fn test_provider(&self, id: &str, model: Option<&str>) -> Value {
        if !self.provider_known(id) {
            return json!({
                "ok": false,
                "model": Value::Null,
                "latency_ms": 0,
                "error": {"code": "not_found", "message": format!("not found: {id}")},
            });
        }
        let model = match model.map(str::to_string) {
            Some(model) if !model.trim().is_empty() => model
                .trim()
                .trim_start_matches(&format!("{id}/"))
                .to_string(),
            _ => match self.inner.store.router_models(id) {
                Ok(models) if !models.is_empty() => models[0].id.clone(),
                _ => {
                    return json!({
                        "ok": false,
                        "model": Value::Null,
                        "latency_ms": 0,
                        "error": {"code": "invalid_request", "message": "no model to test"},
                    });
                }
            },
        };
        let target = Target {
            provider: id.to_string(),
            model: model.clone(),
        };
        self.test_target(&model, target).await
    }

    async fn test_target(&self, model: &str, target: Target) -> Value {
        let request = ChatRequest {
            model: target.model.clone(),
            messages: vec![ob_core::Message {
                role: Role::User,
                content: json!("ping"),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            }],
            tools: None,
            tool_choice: None,
            max_tokens: Some(16),
            temperature: None,
            top_p: None,
            stop: None,
            response_format: None,
            reasoning_effort: None,
            extra: serde_json::Map::new(),
            allow_model_fallback: true,
            conversation_key: Some(format!("admin-test:{model}")),
        };
        let started = Instant::now();
        let routed = match self
            .router()
            .chat(&target, &AccountFilter::Any, request)
            .await
        {
            Ok(routed) => routed,
            Err(error) => return test_error(model, started.elapsed().as_millis() as u64, &error),
        };
        let ttft_ms = started.elapsed().as_millis() as u64;
        let account_id = routed.account.0;
        let mut stream = routed.stream;
        let mut sample = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, stream.next()).await {
                Ok(Some(Ok(ChatEvent::Delta(text)))) => {
                    sample.push_str(&text);
                    if sample.len() >= 200 {
                        break;
                    }
                }
                Ok(Some(Ok(ChatEvent::Done(_)))) | Ok(None) => break,
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(error))) => {
                    return test_error(model, started.elapsed().as_millis() as u64, &error);
                }
                Err(_) => break,
            }
        }
        sample.truncate(200);
        json!({
            "ok": true,
            "model": model,
            "account_id": account_id,
            "ttft_ms": ttft_ms,
            "latency_ms": started.elapsed().as_millis() as u64,
            "sample": sample,
        })
    }

    // -------------------------------------------------------------------------------------
    // Jobs
    // -------------------------------------------------------------------------------------

    /// Background sync jobs for the onebridge scheduler (PRD §5.10).
    pub fn jobs(&self) -> Vec<JobSpec> {
        vec![
            JobSpec {
                name: "catalog_sync",
                every: CATALOG_SYNC_EVERY,
                timeout: Duration::from_secs(10 * 60),
                job: Arc::new(CatalogSyncJob {
                    surface: self.clone(),
                }),
            },
            JobSpec {
                name: "quota_sync",
                every: QUOTA_SYNC_EVERY,
                timeout: Duration::from_secs(2 * 60),
                job: Arc::new(QuotaSyncJob {
                    surface: self.clone(),
                }),
            },
        ]
    }

    /// Publishes a named event (persisted + live) for background work that has no handler.
    pub fn publish_event(&self, kind: &str, message: String, data: Value) {
        self.emit(Level::Info, kind, None, None, message, data);
    }

    fn emit(
        &self,
        level: Level,
        kind: &str,
        provider: Option<&str>,
        account_id: Option<AccountId>,
        message: String,
        data: Value,
    ) {
        self.inner.events.emit(Event {
            ts_ms: now_ms(),
            level,
            kind: kind.to_string(),
            provider: provider.map(str::to_string),
            account_id,
            request_id: None,
            message,
            data,
        });
    }
}

struct CatalogSyncJob {
    surface: Surface,
}

#[async_trait]
impl Job for CatalogSyncJob {
    async fn run(&self) -> Result<(), ChatError> {
        self.surface
            .sync_catalog(None)
            .await
            .map(|_| ())
            .map_err(|error| ChatError::new(Kind::Upstream, error.message))
    }
}

struct QuotaSyncJob {
    surface: Surface,
}

#[async_trait]
impl Job for QuotaSyncJob {
    async fn run(&self) -> Result<(), ChatError> {
        self.surface.sync_quotas().await;
        Ok(())
    }
}

// --- helpers ------------------------------------------------------------------------------

fn empty_router() -> Router {
    Router::new(
        RouterConfig::default(),
        Vec::new(),
        Arc::new(NoEvents),
        None,
    )
}

struct NoEvents;
impl EventSink for NoEvents {
    fn emit(&self, _event: Event) {}
}

fn load_instances(store: &Store, factory: Option<&Arc<dyn InstanceFactory>>) -> Vec<InstanceEntry> {
    let Some(factory) = factory else {
        return Vec::new();
    };
    let rows = match store.provider_instances() {
        Ok(rows) => rows,
        Err(error) => {
            warn!(error = %error, "loading provider instances failed");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for row in rows {
        match factory.build(&spec_from_row(&row, None)) {
            Ok(provider) => out.push(InstanceEntry { row, provider }),
            Err(error) => warn!(
                instance = %row.id,
                error = %error,
                "stored openai-compat instance could not be built"
            ),
        }
    }
    out
}

fn spec_from_row(row: &ProviderInstanceRow, secret: Option<Secret>) -> InstanceSpec {
    InstanceSpec {
        id: row.id.clone(),
        base_url: row.base_url.clone(),
        auth_kind: row.auth_kind.clone(),
        auth_header: row.auth_header.clone(),
        secret: secret.or_else(|| row.secret.clone()),
        headers: row.headers.clone(),
        model_source: row.model_source.clone(),
        models: row.models.clone(),
        mode: row.mode.clone(),
        egress: row.egress.clone(),
    }
}

#[derive(Default, Deserialize)]
struct AddProvider {
    id: String,
    #[serde(default)]
    display: Option<String>,
    base_url: String,
    #[serde(default)]
    auth: Option<String>,
    #[serde(default)]
    auth_header: Option<String>,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    model_source: Option<String>,
    #[serde(default)]
    models: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
struct PatchProvider {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    strategy: Option<String>,
    #[serde(default)]
    gates: Option<Value>,
    #[serde(default)]
    settings: Option<Value>,
    #[serde(default)]
    display: Option<String>,
}

#[derive(Default, Deserialize)]
struct AddAccount {
    provider: String,
    name: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    plan: Option<String>,
    #[serde(default)]
    priority: Option<i32>,
    #[serde(default)]
    proxy_url: Option<String>,
}

#[derive(Default, Deserialize)]
struct PatchAccount {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    priority: Option<i32>,
    #[serde(default)]
    plan: Option<String>,
    #[serde(default)]
    proxy_url: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Default, Deserialize)]
struct StartLogin {
    provider: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    proxy_url: Option<String>,
}

/// Query parameters of `GET /api/admin/accounts`.
#[derive(Default, Deserialize)]
pub struct AccountQuery {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
}

pub fn account_json(row: &AccountRow, quota: Option<&Quota>) -> Value {
    let details = public_details(&row.meta);
    let buckets: Vec<Value> = quota
        .map(|quota| {
            quota
                .buckets
                .iter()
                .map(|bucket| {
                    json!({
                        "bucket": bucket.bucket,
                        "group": bucket.group,
                        "remaining": bucket.remaining,
                        "total": bucket.total,
                        "reset_at_ms": bucket.reset_at_ms,
                        "synthetic": bucket.synthetic,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "id": row.id.0,
        "provider": row.provider,
        "name": row.name,
        "label": row.label,
        "group": row.group,
        "plan": row.plan,
        "priority": row.priority,
        "status": status_name(row.status),
        "status_reason": row.status_reason,
        "quota": buckets,
        "details": details,
        "proxy_url_set": row.proxy_url.is_some(),
        "secret_hint": row.secret_last4,
        "last_used_ms": row.last_used_at_ms,
        "created_at_ms": row.created_at_ms,
    })
}

/// Only facts a dashboard card shows. Session ids, cookies and tokens never leave the store.
fn public_details(meta: &Value) -> Value {
    const PUBLIC: [&str; 8] = [
        "handle",
        "email",
        "tier",
        "credits",
        "in_flight",
        "token_expires_ms",
        "auto_ad",
        "plan",
    ];
    let mut out = serde_json::Map::new();
    if let Value::Object(map) = meta {
        for key in PUBLIC {
            if let Some(value) = map.get(key) {
                out.insert(key.to_string(), value.clone());
            }
        }
    }
    Value::Object(out)
}

pub fn caps_json(caps: &ob_core::Caps) -> Value {
    use ob_core::Cap;
    if caps.tools == Cap::Unknown
        && caps.vision == Cap::Unknown
        && caps.reasoning == Cap::Unknown
        && caps.flags.is_empty()
    {
        return Value::Null;
    }
    let mut value = json!({
        "tools": caps.tools,
        "vision": caps.vision,
        "reasoning": caps.reasoning,
    });
    for (key, flag) in &caps.flags {
        value[key] = flag.clone();
    }
    value
}

fn model_status(row: &ob_store::ModelRow) -> &'static str {
    if row.state == "gone" { "down" } else { "ok" }
}

fn provider_health(enabled: bool, ready: usize, accounts: &[&AccountRow]) -> &'static str {
    if !enabled {
        return "down";
    }
    if accounts.is_empty() {
        return "idle";
    }
    if ready == 0 {
        return "down";
    }
    let limited = accounts.iter().any(|row| {
        matches!(
            row.status,
            AccountStatus::Cooling | AccountStatus::Exhausted | AccountStatus::Degraded
        )
    });
    if limited { "limited" } else { "healthy" }
}

fn status_name(status: AccountStatus) -> &'static str {
    match status {
        AccountStatus::Active => "active",
        AccountStatus::Cooling => "cooling",
        AccountStatus::Expired => "expired",
        AccountStatus::Exhausted => "exhausted",
        AccountStatus::Degraded => "degraded",
        AccountStatus::Quarantined => "quarantined",
        AccountStatus::Paused => "paused",
        AccountStatus::Unknown => "unknown",
    }
}

fn strategy_name(strategy: Strategy) -> &'static str {
    match strategy {
        Strategy::Rotate => "rotate",
        Strategy::Lru => "lru",
        Strategy::FillFirst => "fill-first",
        Strategy::Priority => "priority",
        Strategy::Sticky => "sticky",
    }
}

fn parse_strategy(value: &str) -> Option<Strategy> {
    match value {
        "rotate" => Some(Strategy::Rotate),
        "lru" => Some(Strategy::Lru),
        "priority" => Some(Strategy::Priority),
        "fill-first" => Some(Strategy::FillFirst),
        "sticky" => Some(Strategy::Sticky),
        _ => None,
    }
}

fn apply_gates(policy: &mut ob_router::ProviderPolicy, gates: &serde_json::Map<String, Value>) {
    if let Some(rpm) = gates.get("rpm") {
        policy.rpm = match rpm {
            Value::Null => None,
            Value::Number(number) => number.as_u64().map(|value| value as u32),
            _ => policy.rpm,
        };
    }
    if let Some(concurrency) = gates.get("concurrency").and_then(Value::as_u64) {
        policy.concurrency = concurrency.max(1) as usize;
    }
    if let Some(wait) = gates.get("queue_wait_ms").and_then(Value::as_u64) {
        policy.queue_wait = Duration::from_millis(wait);
    }
    if let Some(interval) = gates.get("min_interval_ms").and_then(Value::as_u64) {
        policy.min_interval = Duration::from_millis(interval);
    }
    if let Some(max_queue) = gates.get("max_queue").and_then(Value::as_u64) {
        policy.max_queue = max_queue.max(1) as usize;
    }
}

/// The request id the server stashes in `ChatRequest.extra` for the tracking wrapper.
pub const REQUEST_ID_EXTRA: &str = "_onebridge_request_id";

/// Wraps every router provider so each account attempt and pre-commit failure becomes an
/// `events` row with the request id, which the Logs timeline reads (PRD §5.9, observe
/// contract). The shared key is removed before the provider sees the request.
struct TrackingProvider {
    inner: Arc<dyn Provider>,
    events: Arc<EventBus>,
}

#[async_trait]
impl Provider for TrackingProvider {
    fn id(&self) -> &str {
        self.inner.id()
    }

    async fn models(&self, account: &Account) -> Result<Vec<ob_core::Model>, ChatError> {
        self.inner.models(account).await
    }

    async fn chat(
        &self,
        account: &Account,
        mut request: ChatRequest,
    ) -> Result<ob_core::EventStream, ChatError> {
        let request_id = request
            .extra
            .remove(REQUEST_ID_EXTRA)
            .and_then(|value| value.as_str().map(str::to_string));
        let model = request.model.clone();
        if let Some(id) = &request_id {
            self.events.emit(Event {
                ts_ms: now_ms(),
                level: Level::Info,
                kind: "request.attempt".to_string(),
                provider: Some(account.provider.clone()),
                account_id: Some(account.id.clone()),
                request_id: Some(id.clone()),
                message: format!(
                    "attempt on {} ({}/{})",
                    account.name, account.provider, model
                ),
                data: json!({"model": model}),
            });
        }
        match self.inner.chat(account, request).await {
            Ok(stream) => Ok(stream),
            Err(error) => {
                if let Some(id) = &request_id {
                    self.events.emit(Event {
                        ts_ms: now_ms(),
                        level: Level::Warn,
                        kind: "request.failover".to_string(),
                        provider: Some(account.provider.clone()),
                        account_id: Some(account.id.clone()),
                        request_id: Some(id.clone()),
                        message: format!("attempt on {} failed: {}", account.name, error.message),
                        data: json!({"code": error.envelope_code(), "model": model}),
                    });
                }
                Err(error)
            }
        }
    }

    async fn quota(&self, account: &Account) -> Result<ob_core::Quota, ChatError> {
        self.inner.quota(account).await
    }

    fn responder(&self) -> Option<&dyn ob_core::provider::Responder> {
        self.inner.responder()
    }

    fn media(&self) -> Option<&dyn ob_core::provider::MediaMaker> {
        self.inner.media()
    }

    fn login(&self) -> Option<&dyn ob_core::provider::Loginer> {
        self.inner.login()
    }

    fn jobs(&self) -> Vec<JobSpec> {
        self.inner.jobs()
    }

    fn shared_account(&self) -> Option<Account> {
        self.inner.shared_account()
    }
}

fn test_error(model: &str, latency_ms: u64, error: &ChatError) -> Value {
    json!({
        "ok": false,
        "model": model,
        "latency_ms": latency_ms,
        "error": {"code": error.envelope_code(), "message": error.message},
    })
}

// --- M3 admin helpers ---------------------------------------------------------------------

/// Query of `GET /api/admin/requests` (observe contract).
#[derive(Default, Deserialize)]
pub struct RequestQuery {
    #[serde(default)]
    pub since_ms: Option<i64>,
    #[serde(default)]
    pub until_ms: Option<i64>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub key_id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Deserialize)]
struct ComboBody {
    mode: String,
    #[serde(default)]
    stickiness: Option<u32>,
    steps: Vec<String>,
    #[serde(default)]
    force: Option<bool>,
}

#[derive(Deserialize)]
struct AliasBody {
    kind: String,
    #[serde(default)]
    provider: Option<String>,
    from: String,
    to: String,
}

#[derive(Deserialize)]
struct PromptBody {
    target_kind: String,
    target: String,
    mode: String,
    text: String,
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct PeerBody {
    name: String,
    url: String,
    admin_key: String,
    #[serde(default)]
    cf_client_id: Option<String>,
    #[serde(default)]
    cf_client_secret: Option<String>,
}

/// One `requests` row as the dashboard sees it (observe contract).
pub(crate) fn request_row_json(
    row: &ob_store::RequestLog,
    keys: &HashMap<String, String>,
    accounts: &HashMap<String, String>,
) -> Value {
    let account_id = row.account_id.as_ref().map(|id| id.0.clone());
    json!({
        "id": row.id,
        "ts_ms": row.ts_ms,
        "key_id": row.key_id,
        "key_name": row.key_id.as_ref().and_then(|id| keys.get(id)).cloned(),
        "model": row.model,
        "served_model": row.served_model,
        "provider": row.provider,
        "account_id": account_id,
        "account_name": account_id.as_ref().and_then(|id| accounts.get(id)).cloned(),
        "status": if row.status == 200 { "ok" } else { "error" },
        "error_code": row.error_code,
        "ttft_ms": row.ttft_ms,
        "duration_ms": row.duration_ms,
        "tokens": {
            "in": row.tokens_in,
            "out": row.tokens_out,
            "cached": row.tokens_cached,
            "reasoning": row.tokens_reasoning,
        },
        "failovers": row.failovers,
    })
}

fn parse_cursor(cursor: &str) -> Option<(i64, String)> {
    let (ts, id) = cursor.split_once(':')?;
    Some((ts.parse().ok()?, id.to_string()))
}

/// Lower median of the samples; `None` when nothing was measured.
fn percentile_50(samples: &mut [u32]) -> Option<u32> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    Some(samples[(samples.len() - 1) / 2])
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::Info => "info",
        Level::Warn => "warn",
        Level::Error => "error",
    }
}

/// `{{date}}`, `{{model}}` and `{{provider}}` are the only variables (PRD §5.16).
fn render_prompt(text: &str, model: &str, provider: &str) -> String {
    text.replace("{{date}}", &utc_date())
        .replace("{{model}}", model)
        .replace("{{provider}}", provider)
}

fn apply_prompt_text(messages: &mut Vec<ob_core::Message>, mode: &str, text: &str) {
    let system_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == Role::System)
        .map(|(index, _)| index)
        .collect();
    let prompt = ob_core::Message {
        role: Role::System,
        content: json!(text),
        name: None,
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: None,
    };
    match mode {
        "replace" => {
            messages.retain(|message| message.role != Role::System);
            messages.insert(0, prompt);
        }
        "append" => {
            let at = system_indices.last().map(|index| index + 1).unwrap_or(0);
            messages.insert(at, prompt);
        }
        // `prepend` is the default: the owner's prompt goes before the client's.
        _ => {
            let at = system_indices.first().copied().unwrap_or(0);
            messages.insert(at, prompt);
        }
    }
}

/// `YYYY-MM-DD` in UTC without a date crate (the observed contract uses timestamps, not zones).
fn utc_date() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() / 86_400)
        .unwrap_or(0) as i64;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn valid_combo_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=48).contains(&bytes.len())
        && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9')
        && bytes
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
}

fn combo_json(
    row: &ob_store::ComboRow,
    gone_models: &HashSet<(String, String)>,
    router: &Router,
) -> Value {
    let steps: Vec<Value> = row
        .steps
        .iter()
        .map(|step| {
            let gone = router
                .resolve(ob_router::Entry::V1, step)
                .ok()
                .is_some_and(|target| gone_models.contains(&(target.provider, target.model)));
            json!({"model": step, "gone": gone})
        })
        .collect();
    json!({
        "name": row.name,
        "mode": row.mode,
        "stickiness": row.stickiness,
        "steps": steps,
        "updated_at_ms": row.updated_at_ms,
    })
}

fn alias_json(row: ob_store::AliasRow) -> Value {
    json!({
        "id": row.id.to_string(),
        "kind": row.kind,
        "provider": row.provider,
        "from": row.from,
        "to": row.to,
        "source": row.source,
    })
}

fn prompt_json(row: SystemPromptRow) -> Value {
    json!({
        "id": row.id,
        "target_kind": row.target_kind,
        "target": row.target,
        "mode": row.mode,
        "text": row.text,
        "enabled": row.enabled,
        "version": row.version,
        "updated_at_ms": row.updated_at_ms,
    })
}

fn peer_json(peer: PeerRow) -> Value {
    json!({
        "id": peer.id,
        "name": peer.name,
        "url": peer.url,
        "admin_key_hint": peer.admin_key_hint,
        "cf_client_id_set": peer.cf_client_id.is_some(),
        "status": peer.status,
        "last_seen_ms": peer.last_seen_ms,
    })
}

/// Peer URLs: always reject link-local targets (SSRF), and plain http only on loopback or a
/// private network (PRD §7). A peer on the owner's LAN is expected.
pub(crate) fn peer_url_allowed(url: &str) -> bool {
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => return false,
    };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let ip = host.parse::<std::net::IpAddr>().ok();
    if let Some(ip) = ip
        && is_link_local(ip)
    {
        return false;
    }
    if scheme == "https" {
        return true;
    }
    match host {
        "localhost" => true,
        _ => ip.is_some_and(|ip| ip.is_loopback() || is_private(ip)),
    }
}

fn is_link_local(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => ip.is_link_local(),
        std::net::IpAddr::V6(ip) => (ip.segments()[0] & 0xffc0) == 0xfe80,
    }
}

fn is_private(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => ip.is_private(),
        std::net::IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

fn secret_hint(secret: &Secret) -> Option<String> {
    let text = secret.expose_str()?;
    Some(last4(text))
}

fn last4(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(4)..].iter().collect()
}

fn newest_file_ms(dir: &std::path::Path) -> Option<i64> {
    let mut newest = None;
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("onebridge-") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let Ok(since) = modified.duration_since(std::time::UNIX_EPOCH) else {
            continue;
        };
        let ms = since.as_millis() as i64;
        newest = Some(newest.map_or(ms, |current: i64| current.max(ms)));
    }
    newest
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Helpers used by the OpenAI surface when aggregating a non-stream answer.
pub struct Collected {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<Value>,
    pub usage: Usage,
    pub finish: ob_core::FinishReason,
    pub served_model: Option<String>,
}

impl Collected {
    pub fn new() -> Self {
        Self {
            content: String::new(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            usage: Usage::default(),
            finish: ob_core::FinishReason::Stop,
            served_model: None,
        }
    }

    pub fn push(&mut self, event: ChatEvent) {
        match event {
            ChatEvent::Start { served_model } => self.served_model = Some(served_model),
            ChatEvent::Reasoning(text) => self.reasoning.push_str(&text),
            ChatEvent::Delta(text) => self.content.push_str(&text),
            ChatEvent::ToolCall {
                index,
                id,
                name,
                arguments,
            } => {
                let index = index as usize;
                while self.tool_calls.len() <= index {
                    self.tool_calls.push(json!({
                        "id": Value::Null,
                        "type": "function",
                        "function": {"name": "", "arguments": ""}
                    }));
                }
                let call = &mut self.tool_calls[index];
                if let Some(id) = id {
                    call["id"] = json!(id);
                }
                if let Some(name) = name {
                    call["function"]["name"] = json!(name);
                }
                let current = call["function"]["arguments"].as_str().unwrap_or("");
                call["function"]["arguments"] = json!(format!("{current}{arguments}"));
            }
            ChatEvent::Usage(usage) => self.usage = usage,
            ChatEvent::Done(reason) => self.finish = reason,
        }
    }

    pub fn finish_reason(&self) -> &'static str {
        match self.finish {
            ob_core::FinishReason::Stop => "stop",
            ob_core::FinishReason::Length => "length",
            ob_core::FinishReason::ToolCalls => "tool_calls",
            ob_core::FinishReason::ContentFilter => "content_filter",
        }
    }

    pub fn tool_calls_json(&self) -> Value {
        Value::Array(
            self.tool_calls
                .iter()
                .filter_map(|call| {
                    let id = call.get("id").and_then(Value::as_str)?;
                    Some(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": call["function"]["name"],
                            "arguments": call["function"]["arguments"],
                        },
                    }))
                })
                .collect(),
        )
    }
}

impl Default for Collected {
    fn default() -> Self {
        Self::new()
    }
}

/// Serialises an account status event for the SSE bus (contract shape).
pub fn account_status_payload(event: &Event) -> Value {
    json!({
        "account_id": event.account_id.as_ref().map(|id| id.0.clone()),
        "provider": event.provider,
        "status": event.data.get("to"),
        "status_reason": event.data.get("reason"),
    })
}

/// Parses the account status the router emitted (`{"from":…,"to":…,"reason":…}`).
pub fn emitted_status(event: &Event) -> Option<(AccountStatus, Option<String>)> {
    let status: AccountStatus = serde_json::from_value(event.data.get("to")?.clone()).ok()?;
    let reason = event
        .data
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some((status, reason))
}
