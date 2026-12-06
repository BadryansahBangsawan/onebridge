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
    AccountPatch, AccountRow, NewAccount, NewProviderInstance, ProviderInstanceRow, Store,
    StoreError,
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
    /// Provider-specific owner action (FreePi session reset). `None` answers `unsupported`.
    pub session_reset: Option<Arc<dyn SessionReset>>,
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

/// Owner actions that are provider-specific and not part of the `Provider` trait.
pub trait SessionReset: Send + Sync {
    fn reset<'a>(&'a self, account: &'a Account) -> BoxFuture<'a, Result<(), ChatError>>;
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
    reset_hook: Option<Arc<dyn SessionReset>>,
    router: ArcSwap<Router>,
    logins: Mutex<HashMap<String, LoginEntry>>,
    aliases: Mutex<AliasIndex>,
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
                reset_hook: assembly.session_reset,
                router: ArcSwap::from_pointee(empty_router()),
                logins: Mutex::new(HashMap::new()),
                aliases: Mutex::new(AliasIndex::default()),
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
                reset_hook: None,
                router: ArcSwap::from_pointee(empty_router()),
                logins: Mutex::new(HashMap::new()),
                aliases: Mutex::new(AliasIndex::default()),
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
        let aliases = AliasIndex::load(&self.inner.store)?;
        let mut config = self.inner.base_config.clone();
        if !aliases.prefixes.is_empty() {
            config.prefixes = aliases.prefixes.clone();
        }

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
                providers.push(Arc::clone(&builtin.provider));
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
                providers.push(Arc::clone(&entry.provider));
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
        self.inner.router.store(Arc::new(router));
        *lock(&self.inner.live) = live;
        *lock(&self.inner.aliases) = aliases;
        Ok(())
    }

    /// Applies a stored model alias (`gemini/gemini-auto` → `gemini/…adapts-to-your-needs`).
    pub fn apply_model_alias(&self, target: &mut Target) {
        let aliases = lock(&self.inner.aliases);
        if let Some(to) = aliases
            .models
            .get(&target.provider)
            .and_then(|models| models.get(&target.model))
        {
            target.model = to.clone();
        }
    }

    /// Expands a bare `/v1` model alias (`gemini-auto`) when exactly one provider claims it.
    pub fn bare_model_alias(&self, model: &str) -> Option<(String, String)> {
        lock(&self.inner.aliases).bare.get(model).cloned()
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
        if !is_commandcode && !is_instance {
            return Err(ApiError::unsupported(
                "this provider adds accounts through its login flow",
            ));
        }
        if body.name.trim().is_empty() {
            return Err(ApiError::invalid("name is required"));
        }
        let secret = Secret::new(body.secret.into_bytes());
        if secret.expose().is_empty() {
            return Err(ApiError::invalid("secret is required"));
        }
        let account = Account {
            id: AccountId("pending".to_string()),
            provider: provider_id.clone(),
            name: body.name.trim().to_string(),
            label: body.label.clone(),
            group: body.group.clone(),
            plan: body.plan.clone(),
            priority: body.priority.unwrap_or(0),
            status: AccountStatus::Active,
            proxy_url: body.proxy_url.clone(),
            secret: secret.clone(),
            meta: json!({}),
        };
        let verified = tokio::time::timeout(PROBE_TIMEOUT, provider.models(&account))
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
            identity: None,
            label: body.label,
            group: body.group,
            plan: body.plan,
            proxy_url: body.proxy_url,
            secret,
            meta: json!({}),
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

    pub async fn test_model(&self, model: &str) -> Value {
        let entry = ob_router::Entry::V1;
        let mut model = model.trim().to_string();
        if !model.contains('/')
            && let Some((provider, to)) = self.bare_model_alias(&model)
        {
            model = format!("{provider}/{to}");
        }
        let mut target = match self.router().resolve(entry, &model) {
            Ok(target) => target,
            Err(error) => return test_error(&model, 0, &error),
        };
        self.apply_model_alias(&mut target);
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

#[derive(Default)]
struct AliasIndex {
    prefixes: BTreeMap<String, String>,
    models: HashMap<String, HashMap<String, String>>,
    bare: HashMap<String, (String, String)>,
}

impl AliasIndex {
    fn load(store: &Store) -> Result<Self, ApiError> {
        let mut index = Self::default();
        let mut bare_counts: HashMap<String, usize> = HashMap::new();
        for alias in store.aliases()? {
            match alias.kind.as_str() {
                "prefix" => {
                    index.prefixes.insert(alias.from, alias.to);
                }
                "model" => {
                    if let Some(provider) = &alias.provider {
                        index
                            .models
                            .entry(provider.clone())
                            .or_default()
                            .insert(alias.from.clone(), alias.to.clone());
                        *bare_counts.entry(alias.from.clone()).or_default() += 1;
                        index.bare.insert(alias.from, (provider.clone(), alias.to));
                    }
                }
                _ => {}
            }
        }
        // A bare alias is only usable when one provider owns it.
        index
            .bare
            .retain(|name, _| bare_counts.get(name) == Some(&1));
        Ok(index)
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
