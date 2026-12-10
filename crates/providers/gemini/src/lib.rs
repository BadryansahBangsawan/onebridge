//! Gemini Web provider: cookie jar and rotation, `StreamGenerate` JSPB, catalog, quota
//! (PRD §5.6).
//!
//! The provider hides everything Google-specific behind [`Provider`]: the 23-cookie session,
//! the two rotation paths, the `/app` XSRF handshake, the batchexecute RPCs and the cumulative
//! JSPB stream. It never selects another account; a downgrade is reported as `Kind::Quota`
//! with code `model_substitution` so the router applies the per-model cooldown.

pub mod bootstrap;
pub mod canned;
pub mod catalog;
pub mod client;
pub mod config;
pub mod cookies;
pub mod error;
pub mod grounding;
pub mod login;
pub mod media;
pub mod request;
pub mod rotate;
pub mod session;
pub mod stream;
pub mod time;
pub mod toolbridge;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use ob_core::{
    Account, AccountId, ChatError, ChatRequest, CredentialSink, Event, EventSink, EventStream, Job,
    JobSpec, Kind, Level, Model, Provider, Quota, Secret, stages,
};
use serde_json::{Value, json};
use tokio::time::timeout;
use wreq::Client;

pub use config::GeminiConfig;
pub use cookies::{Credential, Jar, Tokens};
pub use request::parse_model_request;

use crate::{
    bootstrap::{BatchRequest, BootstrapRotate, batch_call, bootstrap_with_rotate, expired},
    catalog::{ModelInfo, fetch_models, fetch_quota},
    client::{Clients, USER_AGENT},
    error::classify_http_status,
    grounding::{GroundedAnswer, GroundingSource},
    login::{BrowserLauncher, ChromeLauncher, LOGIN_TIMEOUT},
    media::{GeneratedMedia, MediaStore},
    session::{SessionCache, SessionSaver},
    stream::events,
    toolbridge::Contract,
};

/// Outward dependencies. `onebridge` wires the store and event bus here.
#[derive(Clone, Default)]
pub struct GeminiDeps {
    pub sink: Option<Arc<dyn CredentialSink>>,
    pub events: Option<Arc<dyn EventSink>>,
    /// Server-owned storage for generated image/video bytes. Without it the provider still
    /// returns the bytes through `MediaMaker`; it just cannot register a public URL.
    pub media_store: Option<Arc<dyn MediaStore>>,
    /// Local Chrome launcher for Login with Google. Tests supply a fake; production falls
    /// back to the installed stable Chrome.
    pub browser: Option<Arc<dyn BrowserLauncher>>,
}

/// Handles one stream writes when it closes: grounding for MCP, generated media for
/// MediaMaker, and the continuation the next turn may reuse.
struct TurnOutputs {
    grounding: Arc<Mutex<Vec<GroundingSource>>>,
    media: Arc<Mutex<Vec<GeneratedMedia>>>,
    continuation: Arc<Mutex<session::Continuation>>,
}

/// A provider over one or more Google accounts. Construction never touches the network.
#[derive(Clone)]
pub struct GeminiProvider {
    inner: Arc<Inner>,
}

struct Inner {
    config: GeminiConfig,
    clients: Clients,
    sink: Option<Arc<dyn CredentialSink>>,
    events: Option<Arc<dyn EventSink>>,
    media_store: Option<Arc<dyn MediaStore>>,
    browser: Arc<dyn BrowserLauncher>,
    rotator: rotate::Rotator,
    sessions: Arc<SessionCache>,
    login: Mutex<Option<LoginRuntime>>,
    accounts: Mutex<HashMap<AccountId, Arc<AccountState>>>,
    savers: Mutex<HashMap<AccountId, Arc<SaveSlot>>>,
    /// The accounts the server routes (`Provider::retain_accounts`); `None` until the first
    /// call. Cookie rotation skips every account outside it.
    live: Mutex<Option<HashSet<AccountId>>>,
    /// The routed accounts themselves, so the warm job can prepare one that has no state yet
    /// (after a restart, or one the router has not picked so far).
    live_accounts: Mutex<Vec<Account>>,
    /// `provider.gemini.settings.default_effort` (`low`/`medium`/`high`): the thinking level
    /// when a client sends no effort; `None` keeps the level the model advertises.
    default_effort: RwLock<Option<String>>,
}

struct LoginRuntime {
    id: String,
    expires_at: Instant,
    state: Arc<Mutex<ob_core::login::LoginState>>,
    task: tokio::task::JoinHandle<()>,
    profile: std::path::PathBuf,
}

struct AccountState {
    account: RwLock<Account>,
    credential: RwLock<Credential>,
    tokens: RwLock<Option<Tokens>>,
    tokens_at: Mutex<Option<Instant>>,
    push_id: RwLock<Option<String>>,
    pctx: RwLock<Option<String>>,
    catalog: RwLock<Option<(Instant, Vec<ModelInfo>)>>,
    /// Single-flight gates for the two cold-start round trips: concurrent callers wait for
    /// the first fetch instead of each paying `/app` and `otAQ7b` (gsb `bootMu`).
    tokens_lock: tokio::sync::Mutex<()>,
    catalog_lock: tokio::sync::Mutex<()>,
    next_rotate_due: Mutex<Option<Instant>>,
    req_id: AtomicI64,
    /// Secrets this provider held for the account (the one it was built from and every jar
    /// it handed to the saver), newest last. A router rebuild that brings one of them back is
    /// a stale store copy (a failed or in-flight save), not a new credential.
    known: Mutex<VecDeque<Secret>>,
}

/// How many earlier secrets an account remembers for [`AccountState::sync`].
const KNOWN_SECRETS: usize = 16;

/// The newest jar waiting to be saved for one account. Every writer hands its credential
/// here; one save at a time (`gate`) writes the newest generation, so an older jar can never
/// land after a newer one, and a failed save stays pending until the next attempt.
#[derive(Default)]
struct SaveSlot {
    gate: tokio::sync::Mutex<()>,
    latest: Mutex<Option<(u64, Credential)>>,
    next: AtomicU64,
    saved: AtomicU64,
}

impl SaveSlot {
    fn unsaved(&self) -> bool {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|(generation, _)| *generation > self.saved.load(Ordering::SeqCst))
    }
}

/// `verify_and_upsert` checks a credential under a temporary `pending-<uuid>` id before any
/// account row exists. Nothing is saved for it and its state never counts as a sibling.
fn is_pending(id: &AccountId) -> bool {
    id.0.starts_with("pending-") || id.0 == "pending"
}

/// Hands `credential` to the account's saver as its newest jar. Call it while holding the
/// credential write lock the snapshot came from, so hand-off order is change order.
/// Returns whether a save is due; a verify account (`pending-*`) is never saved.
fn hand_off(
    inner: &Inner,
    state: &AccountState,
    account: &AccountId,
    credential: &Credential,
) -> bool {
    if is_pending(account) || inner.sink.is_none() {
        return false;
    }
    state.remember(credential.to_secret());
    let slot = Arc::clone(
        inner
            .savers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(account.clone())
            .or_default(),
    );
    let mut latest = slot.latest.lock().unwrap_or_else(|e| e.into_inner());
    let generation = slot.next.fetch_add(1, Ordering::SeqCst) + 1;
    *latest = Some((generation, credential.clone()));
    true
}

/// Writes the account's newest unsaved jar. One save per account at a time, and a generation
/// already saved is skipped, so an older jar never lands after a newer one. On success the
/// account snapshot takes the saved secret, which is what the store hands back on the next
/// router rebuild. A failure stays pending for the next attempt.
async fn save_latest(inner: &Inner, account: &AccountId) -> Result<(), ChatError> {
    let Some(sink) = inner.sink.clone() else {
        return Ok(());
    };
    let slot = inner
        .savers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(account)
        .cloned();
    let Some(slot) = slot else {
        return Ok(());
    };
    let _one_at_a_time = slot.gate.lock().await;
    let newest = slot
        .latest
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some((generation, credential)) = newest else {
        return Ok(());
    };
    if generation <= slot.saved.load(Ordering::SeqCst) {
        return Ok(());
    }
    let secret = credential.to_secret();
    match sink.save(account, secret.clone(), None).await {
        Ok(()) => {
            slot.saved.fetch_max(generation, Ordering::SeqCst);
            let state = inner
                .accounts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(account)
                .cloned();
            if let Some(state) = state {
                state
                    .account
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .secret = secret;
            }
            Ok(())
        }
        Err(error) => {
            emit(
                inner,
                Level::Warn,
                "credential.save_failed",
                account,
                "rotated gemini cookies could not be saved",
                json!({ "error": error.message, "code": error.code }),
            );
            Err(error)
        }
    }
}

/// Retries every routed account whose newest jar is not saved yet.
async fn retry_unsaved(inner: &Inner) {
    let slots: Vec<(AccountId, Arc<SaveSlot>)> = inner
        .savers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(id, slot)| (id.clone(), Arc::clone(slot)))
        .collect();
    for (account, slot) in slots {
        if slot.unsaved() && live_now(inner, &account) {
            let _ = save_latest(inner, &account).await;
        }
    }
}

/// The cached `/app` tokens when they are younger than `max_age`.
fn fresh_tokens(state: &AccountState, max_age: Duration) -> Option<Tokens> {
    let cached = state.tokens.read().unwrap_or_else(|e| e.into_inner());
    let fetched = *state.tokens_at.lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(tokens), Some(fetched)) = (cached.as_ref(), fetched)
        && fetched.elapsed() < max_age
    {
        return Some(tokens.clone());
    }
    None
}

/// The long-lived session cookie: a different value means a different sign-in.
fn session_identity(credential: &Credential) -> (Option<String>, Option<String>) {
    let jar = &credential.jar;
    (
        jar.get("__Secure-1PSID")
            .or_else(|| jar.get("SID"))
            .map(str::to_string),
        credential.email.clone(),
    )
}

pub(crate) fn default_initial_req_id() -> i64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    100_000 + nanos.rem_euclid(800_000)
}

impl AccountState {
    fn new(account: &Account, initial_req_id: Option<i64>) -> Result<Self, ChatError> {
        let credential = Credential::from_account(account)?;
        credential.jar.require_core()?;
        let seed = initial_req_id
            .or(credential.last_req_id)
            .unwrap_or_else(default_initial_req_id);
        Ok(Self {
            account: RwLock::new(account.clone()),
            credential: RwLock::new(credential),
            tokens: RwLock::new(None),
            tokens_at: Mutex::new(None),
            push_id: RwLock::new(None),
            pctx: RwLock::new(None),
            catalog: RwLock::new(None),
            tokens_lock: tokio::sync::Mutex::new(()),
            catalog_lock: tokio::sync::Mutex::new(()),
            next_rotate_due: Mutex::new(None),
            req_id: AtomicI64::new(seed),
            known: Mutex::new(VecDeque::from([account.secret.clone()])),
        })
    }

    fn remember(&self, secret: Secret) {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        if known.contains(&secret) {
            return;
        }
        if known.len() >= KNOWN_SECRETS {
            known.pop_front();
        }
        known.push_back(secret);
    }

    /// Takes the router's account snapshot. The live jar is replaced only by a credential this
    /// provider never held (a re-login or import); a secret it held before is the store's
    /// copy of a jar that has since moved on (a save failed or is still in flight). Tokens and
    /// the catalog belong to the session and the egress: they are dropped only when the proxy
    /// or the signed-in session changed.
    fn sync(&self, account: &Account) -> Result<(), ChatError> {
        let (same_secret, proxy_changed, held_secret) = {
            let stored = self.account.read().unwrap_or_else(|e| e.into_inner());
            (
                stored.secret == account.secret,
                stored.proxy_url != account.proxy_url,
                stored.secret.clone(),
            )
        };
        let new_credential = !same_secret
            && !self
                .known
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&account.secret);
        let mut snapshot = account.clone();
        let mut session_changed = false;
        if new_credential {
            let credential = Credential::from_account(account)?;
            credential.jar.require_core()?;
            session_changed = {
                let live = self.credential.read().unwrap_or_else(|e| e.into_inner());
                session_identity(&live) != session_identity(&credential)
            };
            *self.credential.write().unwrap_or_else(|e| e.into_inner()) = credential;
            self.remember(account.secret.clone());
        } else {
            snapshot.secret = held_secret;
        }
        *self.account.write().unwrap_or_else(|e| e.into_inner()) = snapshot;
        if proxy_changed || session_changed {
            *self.tokens.write().unwrap_or_else(|e| e.into_inner()) = None;
            *self.tokens_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *self.catalog.write().unwrap_or_else(|e| e.into_inner()) = None;
        }
        Ok(())
    }

    fn next_req_id(&self) -> i64 {
        self.req_id.fetch_add(100_000, Ordering::Relaxed) + 100_000
    }
}

impl GeminiProvider {
    pub fn new(config: GeminiConfig, deps: GeminiDeps) -> Result<Self, ChatError> {
        let session_ttl = config.session_ttl;
        let session_max_entries = config.session_max_entries;
        let clients = Clients::new();
        // Build the fingerprint once so an invalid TLS profile fails at assembly, not on the
        // first request.
        clients.get(None)?;
        Ok(Self {
            inner: Arc::new(Inner {
                config,
                clients,
                sink: deps.sink,
                events: deps.events,
                media_store: deps.media_store,
                browser: deps.browser.unwrap_or_else(|| Arc::new(ChromeLauncher)),
                rotator: rotate::Rotator::new(),
                login: Mutex::new(None),
                sessions: Arc::new(SessionCache::new(session_ttl, session_max_entries)),
                accounts: Mutex::new(HashMap::new()),
                savers: Mutex::new(HashMap::new()),
                live: Mutex::new(None),
                live_accounts: Mutex::new(Vec::new()),
                default_effort: RwLock::new(None),
            }),
        })
    }

    pub fn config(&self) -> &GeminiConfig {
        &self.inner.config
    }

    fn state(&self, account: &Account) -> Result<Arc<AccountState>, ChatError> {
        let mut accounts = self
            .inner
            .accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(state) = accounts.get(&account.id) {
            state.sync(account)?;
            return Ok(Arc::clone(state));
        }
        let state = Arc::new(AccountState::new(
            account,
            self.inner.config.initial_req_id,
        )?);
        accounts.insert(account.id.clone(), Arc::clone(&state));
        Ok(state)
    }

    /// Saves the account's newest jar in the background: the request path never waits on the
    /// store. A failed save stays pending and the warm job retries it.
    fn save_in_background(&self, account: &AccountId) {
        let inner = Arc::clone(&self.inner);
        let account = account.clone();
        tokio::spawn(async move {
            let _ = save_latest(&inner, &account).await;
        });
    }

    /// Applies what one network call changed in its working copy (`before` -> `after`) to the
    /// live jar and saves the result in the background.
    fn absorb(&self, state: &AccountState, account: &AccountId, before: &Jar, after: &Jar) {
        let save = {
            let mut credential = state.credential.write().unwrap_or_else(|e| e.into_inner());
            credential.jar.apply_delta(before, after)
                && hand_off(&self.inner, state, account, &credential)
        };
        if save {
            self.save_in_background(account);
        }
    }

    /// Bootstrap tokens for the account's client, reusing a token younger than the TTL.
    async fn tokens(
        &self,
        client: &Client,
        account_id: &AccountId,
        state: &AccountState,
    ) -> Result<Tokens, ChatError> {
        self.tokens_within(client, account_id, state, self.inner.config.bootstrap_ttl)
            .await
    }

    /// Bootstrap tokens, reusing a token younger than `max_age` (the TTL for a request, less
    /// for the warm job, which renews ahead of expiry).
    async fn tokens_within(
        &self,
        client: &Client,
        account_id: &AccountId,
        state: &AccountState,
        max_age: Duration,
    ) -> Result<Tokens, ChatError> {
        if let Some(tokens) = fresh_tokens(state, max_age) {
            return Ok(tokens);
        }
        // One `/app` handshake per account at a time: a second cold caller waits for the first
        // instead of repeating the round trip (and a rotation behind the 60 s sentinel gate).
        let _refreshing = state.tokens_lock.lock().await;
        if let Some(tokens) = fresh_tokens(state, max_age) {
            return Ok(tokens);
        }
        let (mut jar, auth_user, bl_override) = {
            let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
            (
                credential.jar.clone(),
                credential.auth_user,
                credential.bl_override.clone(),
            )
        };
        let before = jar.clone();
        let result = bootstrap_with_rotate(
            client,
            &self.inner.config,
            &mut jar,
            auth_user,
            bl_override.as_deref(),
            Some(BootstrapRotate {
                rotator: &self.inner.rotator,
                account_id: account_id.0.as_str(),
            }),
        )
        .await?;
        let save = {
            let mut credential = state.credential.write().unwrap_or_else(|e| e.into_inner());
            // Only `/app`'s own changes: a rotation may have landed on the live jar meanwhile.
            let changed = credential.jar.apply_delta(&before, &jar);
            if credential.email.is_none() {
                credential.email = result.email;
            }
            credential.tokens = Some(result.tokens.clone());
            if result.push_id.is_some() {
                *state.push_id.write().unwrap_or_else(|e| e.into_inner()) = result.push_id;
            }
            if result.pctx.is_some() {
                *state.pctx.write().unwrap_or_else(|e| e.into_inner()) = result.pctx;
            }
            *state.tokens.write().unwrap_or_else(|e| e.into_inner()) = Some(result.tokens.clone());
            *state.tokens_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            changed && hand_off(&self.inner, state, account_id, &credential)
        };
        if save {
            self.save_in_background(account_id);
        }
        Ok(result.tokens)
    }

    fn invalidate_tokens(&self, state: &AccountState) {
        *state.tokens.write().unwrap_or_else(|e| e.into_inner()) = None;
        *state.tokens_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// A fresh catalog, or a stale one while an empty cache waits for its first fetch.
    async fn catalog_for(
        &self,
        client: &Client,
        account: &Account,
        state: &AccountState,
        tokens: &Tokens,
    ) -> Result<Vec<ModelInfo>, ChatError> {
        if let Some((fetched, models)) = state
            .catalog
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            && fetched.elapsed() < self.inner.config.catalog_ttl
            && !models.is_empty()
        {
            return Ok(models.clone());
        }
        let catalog = self
            .fetch_catalog(
                client,
                account,
                state,
                tokens,
                Some(self.inner.config.catalog_ttl),
            )
            .await?;
        Ok(catalog)
    }

    async fn fetch_catalog(
        &self,
        client: &Client,
        account: &Account,
        state: &AccountState,
        tokens: &Tokens,
        // Reuse a cached catalog younger than this, filled while this caller waited for the
        // gate. A forced refresh (`models()`, the dashboard sync) passes `None` and always
        // goes to the upstream.
        reuse_within: Option<Duration>,
    ) -> Result<Vec<ModelInfo>, ChatError> {
        // One catalog RPC per account at a time; a caller that waited re-reads the cache the
        // winner just filled instead of sending a second `otAQ7b`.
        let _fetching = state.catalog_lock.lock().await;
        if let Some(max_age) = reuse_within
            && let Some((fetched, models)) = state
                .catalog
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            && fetched.elapsed() < max_age
            && !models.is_empty()
        {
            return Ok(models.clone());
        }
        let (mut jar, auth_user) = {
            let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
            (credential.jar.clone(), credential.auth_user)
        };
        let mut before = jar.clone();
        let models = match fetch_models(
            client,
            &self.inner.config,
            &mut jar,
            tokens,
            auth_user,
            state.next_req_id(),
        )
        .await
        {
            Ok(models) => models,
            Err(error) if error.kind == Kind::Auth => {
                // gsb re-bootstraps once on 1016 before giving up.
                self.invalidate_tokens(state);
                let tokens = self.tokens(client, &account.id, state).await?;
                let (next_jar, next_auth_user) = {
                    let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
                    (credential.jar.clone(), credential.auth_user)
                };
                before = next_jar.clone();
                jar = next_jar;
                fetch_models(
                    client,
                    &self.inner.config,
                    &mut jar,
                    &tokens,
                    next_auth_user,
                    state.next_req_id(),
                )
                .await?
            }
            Err(error) => return Err(error),
        };
        self.absorb(state, &account.id, &before, &jar);
        *state.catalog.write().unwrap_or_else(|e| e.into_inner()) =
            Some((Instant::now(), models.clone()));
        Ok(models)
    }

    fn client(&self, account: &Account) -> Result<Client, ChatError> {
        self.inner.clients.get_for_account(
            &account.id.0,
            ob_core::http::proxy_from_account(account.proxy_url.as_deref()),
        )
    }
}

impl GeminiProvider {
    /// Rotates this account's cookies now, through the same two paths the scheduled job uses
    /// (PRD §7 account action). Saves the new credential through the sink and updates the
    /// provider's in-memory jar.
    pub async fn rotate_account(&self, account: &Account) -> Result<(), ChatError> {
        let client = self.inner.clients.get_for_account(
            &account.id.0,
            ob_core::http::proxy_from_account(account.proxy_url.as_deref()),
        )?;
        // Rotate the live jar (the store copy may be behind it), on a working copy whose
        // changes are applied back as a delta.
        let state = self.state(account)?;
        let before = state
            .credential
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .jar
            .clone();
        let mut jar = before.clone();
        // A manual click must not be swallowed by the 60 s sentinel gate.
        self.inner.rotator.allow_now(account.id.0.as_str());
        let now = Instant::now();
        let rotation = self
            .inner
            .rotator
            .rotate(
                &client,
                &self.inner.config.rotate_post_url,
                &self.inner.config.rotate_page_url,
                account.id.0.as_str(),
                &mut jar,
                now,
            )
            .await?;
        if let Some(401 | 403) = rotation.status {
            return Err(ChatError::new(
                Kind::Auth,
                "gemini rejected the cookie rotation; sign in again",
            )
            .with_code("upstream_auth_error"));
        }
        if rotation.status == Some(429) {
            return Err(
                ChatError::new(Kind::RateLimit, "gemini throttled the rotation")
                    .with_code("rate_limited")
                    .with_retry_after(rotation.retry_after.unwrap_or(Duration::from_secs(30))),
            );
        }
        let changed = rotation.rotated || jar != before;
        if changed {
            *state
                .next_rotate_due
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(now + rotation.next_interval);
            let save = {
                let mut credential = state.credential.write().unwrap_or_else(|e| e.into_inner());
                credential.jar.apply_delta(&before, &jar);
                hand_off(&self.inner, &state, &account.id, &credential)
            };
            // The owner clicked: wait for the save and report a failure.
            if save {
                save_latest(&self.inner, &account.id)
                    .await
                    .map_err(|error| {
                        ChatError::new(
                            Kind::Upstream,
                            format!("rotated cookies could not be saved: {}", error.message),
                        )
                        .with_code("save_failed")
                    })?;
            }
        }
        Ok(())
    }

    /// Runs a grounded web search as a temporary Gemini chat so the research thread never
    /// lands in the account's conversation list and never enters the continuation cache.
    /// `model` empty means the account's first catalog entry (the router can pass an override).
    pub async fn web_search(
        &self,
        account: &Account,
        query: &str,
        model: &str,
    ) -> Result<GroundedAnswer, ChatError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(ChatError::new(Kind::BadRequest, "query is required")
                .with_code("invalid_request_error")
                .with_status(400));
        }
        let request = ChatRequest {
            model: model.to_string(),
            messages: vec![ob_core::Message {
                role: ob_core::Role::User,
                content: serde_json::Value::String(query.to_string()),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            }],
            tools: None,
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            top_p: None,
            stop: None,
            response_format: None,
            reasoning_effort: None,
            extra: Default::default(),
            allow_model_fallback: false,
            conversation_key: None,
        };
        let (mut stream, outputs) = self.send_turn(account, request, true).await?;
        use futures::StreamExt;
        let mut answer = String::new();
        while let Some(event) = stream.next().await {
            match event? {
                ob_core::ChatEvent::Delta(text) => answer.push_str(&text),
                ob_core::ChatEvent::Reasoning(_) => {}
                ob_core::ChatEvent::Done(_) => break,
                ob_core::ChatEvent::Start { .. }
                | ob_core::ChatEvent::ToolCall { .. }
                | ob_core::ChatEvent::Usage(_) => {}
            }
        }
        if answer.trim().is_empty() {
            return Err(ChatError::new(
                Kind::Upstream,
                "upstream returned no content for the search",
            )
            .with_code("empty_upstream_response")
            .with_status(502));
        }
        let sources = outputs
            .grounding
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        Ok(GroundedAnswer { answer, sources })
    }

    async fn generate_media(
        &self,
        account: &Account,
        kind: ob_core::provider::MediaKind,
        prompt: &str,
        options: serde_json::Value,
    ) -> Result<Vec<ob_core::provider::MediaOutput>, ChatError> {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            return Err(ChatError::new(
                Kind::BadRequest,
                "prompt is required for media generation",
            )
            .with_code("invalid_request_error")
            .with_status(400));
        }
        let is_video = kind == ob_core::provider::MediaKind::Video;
        let aspect = media::resolve_aspect_ratio(
            options
                .get("aspect_ratio")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            options
                .get("size")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )?;
        let format = options
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let duration = options.get("duration").and_then(Value::as_u64).unwrap_or(0);
        let mut qualifiers = Vec::new();
        if let Some(aspect) = &aspect {
            qualifiers.push(format!("aspect ratio {aspect}"));
        }
        if !is_video && format == "gif" {
            qualifiers.push("animated GIF".to_string());
        }
        if is_video && duration > 0 {
            qualifiers.push(format!("{duration} seconds"));
        }
        let suffix = if qualifiers.is_empty() {
            String::new()
        } else {
            format!(" ({})", qualifiers.join(", "))
        };
        let gen_prompt = if is_video {
            format!("Generate a video{suffix}: {prompt}")
        } else {
            format!("Generate an image{suffix}: {prompt}")
        };
        let model = options
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let request = ChatRequest {
            model: model.to_string(),
            messages: vec![ob_core::Message {
                role: ob_core::Role::User,
                content: Value::String(gen_prompt),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            }],
            tools: None,
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            top_p: None,
            stop: None,
            response_format: None,
            reasoning_effort: None,
            extra: Default::default(),
            allow_model_fallback: false,
            conversation_key: None,
        };
        let (mut stream, outputs) = self.send_turn(account, request, true).await?;
        {
            use futures::StreamExt;
            while let Some(event) = stream.next().await {
                event?;
            }
        }
        let mut generated = outputs
            .media
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if generated.is_empty() && is_video && self.inner.config.video_poll_attempts > 0 {
            let cid = outputs
                .continuation
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .cid
                .clone();
            if !cid.is_empty() {
                let state = self.state(account)?;
                let client = self.client(account)?;
                let tokens = self.tokens(&client, &account.id, &state).await?;
                let (mut jar, auth_user) = {
                    let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
                    (credential.jar.clone(), credential.auth_user)
                };
                // gsb polls with `source-path=/app/<cid without c_>` (or the `/u/N` slot).
                let short = cid.strip_prefix("c_").unwrap_or(&cid);
                let source_path = if auth_user > 0 {
                    format!("/u/{auth_user}/app/{short}")
                } else {
                    format!("/app/{short}")
                };
                let payload = serde_json::json!([cid, 10, null, 1, [1], [4], null, 1]).to_string();
                for _ in 0..self.inner.config.video_poll_attempts {
                    tokio::time::sleep(self.inner.config.video_poll_interval).await;
                    let value = match batch_call(
                        &client,
                        &self.inner.config,
                        &mut jar,
                        &tokens,
                        BatchRequest {
                            rpc_id: "hNvQHb",
                            payload: &payload,
                            auth_user,
                            req_id: state.next_req_id(),
                            source_path: Some(&source_path),
                        },
                    )
                    .await
                    {
                        Ok(value) => value,
                        // gsb retries every transient poll failure but stops on an auth or
                        // rate-limit verdict, which cannot recover inside this turn.
                        Err(error) if matches!(error.kind, Kind::Auth | Kind::RateLimit) => {
                            return Err(error);
                        }
                        Err(_) => continue,
                    };
                    generated = media::from_poll_payload(&value);
                    if !generated.is_empty() {
                        break;
                    }
                }
            }
        }
        if generated.is_empty() {
            return Err(ChatError::new(
                Kind::Upstream,
                format!(
                    "upstream did not return generated {}",
                    if is_video { "video" } else { "image" }
                ),
            )
            .with_code("no_media_returned")
            .with_status(502));
        }
        let (jar, _) = {
            let state = self.state(account)?;
            let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
            (credential.jar.clone(), credential.auth_user)
        };
        let mut outputs = Vec::new();
        for item in generated {
            let (raw_url, kind) = match &item {
                GeneratedMedia::Image(image) => {
                    let (url, _, _) = if is_video {
                        (image.url.clone(), "", "")
                    } else {
                        media::format_image_url(&image.url, &format)
                    };
                    (url, ob_core::provider::MediaKind::Image)
                }
                GeneratedMedia::Video(video) => {
                    (video.url.clone(), ob_core::provider::MediaKind::Video)
                }
            };
            let (bytes, mime) =
                media::download_media(&raw_url, &jar, self.inner.config.media_base_url.as_deref())
                    .await?;
            if let Some(store) = &self.inner.media_store {
                store.save(kind, &mime, bytes.clone()).await?;
            }
            outputs.push(ob_core::provider::MediaOutput { mime, bytes });
        }
        Ok(outputs)
    }

    async fn send_turn(
        &self,
        account: &Account,
        req: ChatRequest,
        temporary: bool,
    ) -> Result<(EventStream, TurnOutputs), ChatError> {
        let state = self.state(account)?;
        let contract = Contract::parse(req.tools.as_deref(), req.tool_choice.as_ref())?;
        if req.stop.is_some() {
            return Err(
                ChatError::new(Kind::Unsupported, "gemini Web has no stop-sequence mode")
                    .with_code("unsupported_input")
                    .with_status(400),
            );
        }
        let json_object = json_object_requested(&req)?;
        let client = self.client(account)?;
        let (clean_model, inline_think) = parse_model_request(&req.model);
        let tokens = self.tokens(&client, &account.id, &state).await?;
        let catalog = self.catalog_for(&client, account, &state, &tokens).await?;
        let model = if clean_model.is_empty() {
            catalog.first().cloned().ok_or_else(|| {
                ChatError::new(Kind::Upstream, "gemini catalog is empty")
                    .with_code("model_not_found")
                    .with_status(404)
            })?
        } else {
            catalog
            .iter()
            .find(|model| model.matches(&clean_model))
            .cloned()
            .ok_or_else(|| {
                // Catalogs differ per account (tier-dependent): a miss here says nothing
                // about the next account, so the router fails over without cooling this one.
                ChatError::new(
                    Kind::Conversation,
                    format!(
                        "gemini model {clean_model} is not in the live registry; sync the catalog first"
                    ),
                )
                .with_code("model_not_found")
                .with_status(404)
            })?
        };

        let images = media::extract_images(&req.messages).await?;
        let mut files = Vec::new();
        if !images.is_empty() {
            let (jar, push_id, pctx) = {
                let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
                let push_id = state
                    .push_id
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let pctx = state.pctx.read().unwrap_or_else(|e| e.into_inner()).clone();
                (credential.jar.clone(), push_id, pctx)
            };
            for image in &images {
                files.push(
                    media::upload_image_with_context(
                        &client,
                        &self.inner.config,
                        &jar,
                        image,
                        push_id.as_deref(),
                        pctx.as_deref(),
                    )
                    .await?,
                );
            }
        }

        let mut prompt_start = 0usize;
        let mut metadata = None;
        let mut lookup_key = None;
        if !temporary
            && self.inner.config.session_ttl > std::time::Duration::ZERO
            && let Some((key, continuation)) = self.inner.sessions.find(
                &account.id.0,
                &model.name,
                &req.messages,
                req.tools.as_deref(),
                req.tool_choice.as_ref(),
            )
        {
            prompt_start = continuation.history_len;
            metadata = Some(continuation.metadata());
            lookup_key = Some(key);
        }
        let prompt = request::flatten_prompt_from(
            &req.messages,
            Some(&contract),
            prompt_start,
            prompt_start > 0,
        );
        let configured = self
            .inner
            .default_effort
            .read()
            .ok()
            .and_then(|effort| effort.clone());
        let think_level = request::thinking_level(
            req.reasoning_effort.as_deref(),
            inline_think.as_deref(),
            configured.as_deref(),
            &model,
        );
        let uuid = uuid::Uuid::new_v4().to_string().to_ascii_uppercase();
        let inner = request::inner_request(
            &prompt,
            &model,
            think_level,
            &self.inner.config.locale,
            &uuid,
            metadata,
            temporary,
            &files,
        );
        let body = request::form_body(&tokens.at, &inner);
        let query = request::stream_query(
            &self.inner.config.locale,
            state.next_req_id(),
            {
                let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
                credential.auth_user
            },
            &tokens.bl,
            &tokens.fsid,
        );
        let cookie = {
            let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
            credential.jar.header()
        };
        let model_header = request::model_header(&model, think_level, &tokens.fsid);
        let jspb_uuid = json!([uuid, 1]).to_string();

        let http = client
            .post(format!("{}?{query}", self.inner.config.stream_url()))
            .orig_headers(client::orig_headers_for(client::RequestKind::Cors))
            .header(
                "content-type",
                "application/x-www-form-urlencoded;charset=utf-8",
            )
            .header("x-same-domain", "1")
            .header("x-goog-ext-525001261-jspb", model_header)
            .header("x-goog-ext-525005358-jspb", jspb_uuid)
            .header("x-goog-ext-73010989-jspb", "[0]")
            .header("x-goog-ext-73010990-jspb", "[0,0,0]")
            .header("cookie", cookie)
            .header("user-agent", USER_AGENT)
            .header("accept", "*/*")
            .header("origin", self.inner.config.base_url.clone())
            .header(
                "referer",
                self.inner.config.app_url(
                    state
                        .credential
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .auth_user,
                ),
            )
            .header("sec-ch-ua", client::SEC_CH_UA)
            .header("sec-ch-ua-mobile", "?0")
            .header(
                "sec-ch-ua-full-version-list",
                client::SEC_CH_UA_FULL_VERSION_LIST,
            )
            .header("sec-ch-ua-arch", client::SEC_CH_UA_ARCH)
            .header(
                "sec-ch-ua-platform-version",
                client::SEC_CH_UA_PLATFORM_VERSION,
            )
            .header("sec-ch-ua-model", "\"\"")
            .header("sec-ch-ua-bitness", client::SEC_CH_UA_BITNESS)
            .header("sec-ch-ua-wow64", "?0")
            .header("sec-ch-ua-platform", client::SEC_CH_UA_PLATFORM)
            .header("sec-fetch-site", "same-origin")
            .header("sec-fetch-mode", "cors")
            .header("sec-fetch-dest", "empty")
            .header("accept-language", client::ACCEPT_LANGUAGE_VALUE)
            .header("accept-encoding", "gzip, deflate, br, zstd")
            .header("priority", "u=1, i")
            .body(body);
        stages::mark("prepared_ms");
        let response = match timeout(self.inner.config.header_timeout, http.send()).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                return Err(ChatError::new(
                    Kind::Upstream,
                    format!("gemini StreamGenerate failed: {error}"),
                )
                .with_code("upstream_transport_error"));
            }
            Err(_) => {
                return Err(ChatError::new(
                    Kind::Upstream,
                    "gemini StreamGenerate did not answer before the header timeout",
                )
                .with_code("header_timeout"));
            }
        };
        stages::mark("headers_ms");
        let status = response.status().as_u16();
        if status != 200 {
            let location = response
                .headers()
                .get(wreq::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_string();
            let body = response.text().await.unwrap_or_default();
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && (location
                    .to_ascii_lowercase()
                    .contains("accounts.google.com")
                    || location.to_ascii_lowercase().contains("servicelogin"))
            {
                self.invalidate_tokens(&state);
                return Err(expired(
                    "gemini redirected StreamGenerate to the Google sign-in page",
                ));
            }
            let error = classify_http_status(status, &body);
            if error.kind == Kind::Auth {
                self.invalidate_tokens(&state);
            }
            return Err(error);
        }

        // A stream response can renew the short-lived cookies; save them before returning.
        let set_cookies: Vec<String> = response
            .headers()
            .get_all(wreq::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok().map(str::to_string))
            .collect();
        if !set_cookies.is_empty() {
            let save = {
                let mut credential = state.credential.write().unwrap_or_else(|e| e.into_inner());
                credential
                    .jar
                    .absorb_set_cookie(&set_cookies, SystemTime::now())
                    && hand_off(&self.inner, &state, &account.id, &credential)
            };
            if save {
                self.save_in_background(&account.id);
            }
        }

        let body = client::body_stream(response, self.inner.config.idle_timeout);
        let model_name = model.name.clone();
        let saver = (!temporary).then(|| {
            Arc::new(SessionSaver::new(
                Arc::clone(&self.inner.sessions),
                account.id.0.clone(),
                model_name,
                req.messages.clone(),
                req.tools.clone(),
                req.tool_choice.clone(),
                lookup_key,
            ))
        });
        let grounding_out = Arc::new(Mutex::new(Vec::new()));
        let media_out = Arc::new(Mutex::new(Vec::new()));
        let continuation_out = Arc::new(Mutex::new(session::Continuation::default()));
        let stream = events(
            Box::pin(body),
            model,
            clean_model,
            self.inner.config.no_frame_timeout,
            Some(contract),
            json_object,
            saver,
            Some(Arc::clone(&grounding_out)),
            !temporary,
            Some(Arc::clone(&media_out)),
            Some(Arc::clone(&continuation_out)),
        );
        let state_for_auth = Arc::clone(&state);
        let stream: EventStream = Box::pin(futures::StreamExt::map(stream, move |item| {
            if let Err(ref error) = item
                && error.kind == Kind::Auth
            {
                *state_for_auth
                    .tokens
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                *state_for_auth
                    .tokens_at
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
            item
        }));
        Ok((
            stream,
            TurnOutputs {
                grounding: grounding_out,
                media: media_out,
                continuation: continuation_out,
            },
        ))
    }
}

#[async_trait]
impl Provider for GeminiProvider {
    fn id(&self) -> &str {
        "gemini"
    }

    /// `default_effort`: `low`, `medium` or `high`; anything else restores the advertised level.
    fn apply_settings(&self, settings: &Value) {
        let effort = settings
            .get("default_effort")
            .and_then(Value::as_str)
            .filter(|effort| matches!(*effort, "low" | "medium" | "high"))
            .map(str::to_string);
        if let Ok(mut slot) = self.inner.default_effort.write() {
            *slot = effort;
        }
    }

    async fn rotate_credential(&self, acc: &Account) -> Result<(), ChatError> {
        self.rotate_account(acc).await
    }

    async fn models(&self, account: &Account) -> Result<Vec<Model>, ChatError> {
        let state = self.state(account)?;
        let client = self.client(account)?;
        let tokens = self.tokens(&client, &account.id, &state).await?;
        let catalog = self
            .fetch_catalog(&client, account, &state, &tokens, None)
            .await?;
        Ok(catalog.iter().map(ModelInfo::to_model).collect())
    }

    async fn quota(&self, account: &Account) -> Result<Quota, ChatError> {
        let state = self.state(account)?;
        let client = self.client(account)?;
        let tokens = self.tokens(&client, &account.id, &state).await?;
        let (mut jar, auth_user) = {
            let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
            (credential.jar.clone(), credential.auth_user)
        };
        let mut before = jar.clone();
        let quota = match fetch_quota(
            &client,
            &self.inner.config,
            &mut jar,
            &tokens,
            auth_user,
            &state.req_id,
        )
        .await
        {
            Ok(quota) => quota,
            Err(error) if error.kind == Kind::Auth => {
                self.invalidate_tokens(&state);
                let tokens = self.tokens(&client, &account.id, &state).await?;
                let (next_jar, next_auth_user) = {
                    let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
                    (credential.jar.clone(), credential.auth_user)
                };
                before = next_jar.clone();
                jar = next_jar;
                fetch_quota(
                    &client,
                    &self.inner.config,
                    &mut jar,
                    &tokens,
                    next_auth_user,
                    &state.req_id,
                )
                .await?
            }
            Err(error) => return Err(error),
        };
        self.absorb(&state, &account.id, &before, &jar);
        Ok(quota)
    }

    async fn chat(&self, account: &Account, req: ChatRequest) -> Result<EventStream, ChatError> {
        self.send_turn(account, req, false)
            .await
            .map(|(stream, _outputs)| stream)
    }

    fn media(&self) -> Option<&dyn ob_core::provider::MediaMaker> {
        Some(self)
    }

    fn login(&self) -> Option<&dyn ob_core::provider::Loginer> {
        Some(self)
    }

    /// Catalogs differ per account (tier). An account whose known catalog lacks a model that
    /// a sibling's catalog has cannot serve it, so the router does not queue a request on it
    /// only to get a catalog miss back (v0.1.21: with the siblings cooling, that wait ended in
    /// 429 `account_cooling` after 22.7 s on average on bbserver). Without a known catalog, or
    /// when no account has the model, the account stays a candidate and the upstream answer
    /// (404 `model_not_found`) is unchanged.
    fn account_supports_model(&self, account: &Account, model: &str) -> bool {
        let (wanted, _) = parse_model_request(model);
        if wanted.is_empty() {
            return true;
        }
        let accounts = self
            .inner
            .accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // `None` while the catalog is unknown, else whether it lists the model.
        let lists = |state: &AccountState| -> Option<bool> {
            let catalog = state.catalog.read().unwrap_or_else(|e| e.into_inner());
            let (_, models) = catalog.as_ref().filter(|(_, models)| !models.is_empty())?;
            Some(models.iter().any(|info| info.matches(&wanted)))
        };
        let Some(state) = accounts.get(&account.id) else {
            return true;
        };
        if lists(state) != Some(false) {
            return true;
        }
        !accounts
            .iter()
            .any(|(id, other)| id != &account.id && !is_pending(id) && lists(other) == Some(true))
    }

    /// The jar after verification: `/app` may have rotated `__Secure-1PSIDTS`, and the pasted
    /// one is then already stale. A verify account's state is dropped here so it never counts
    /// as a sibling catalog and its rotation gate is forgotten.
    fn verified_secret(&self, account: &Account) -> Option<Secret> {
        let state = {
            let mut accounts = self
                .inner
                .accounts
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if is_pending(&account.id) {
                accounts.remove(&account.id)
            } else {
                accounts.get(&account.id).cloned()
            }
        }?;
        if is_pending(&account.id) {
            self.inner.rotator.allow_now(&account.id.0);
        }
        let secret = state
            .credential
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .to_secret();
        Some(secret)
    }

    /// A paused, disabled or deleted account must never be rotated: two rotators on one
    /// cookie jar (an imported gsb account while gemini-stealth-bridge still runs) log the
    /// account out.
    fn retain_accounts(&self, live: &[Account]) {
        *self
            .inner
            .live_accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = live.to_vec();
        let live: HashSet<AccountId> = live.iter().map(|acc| acc.id.clone()).collect();
        let live_names: HashSet<String> = live.iter().map(|id| id.0.clone()).collect();
        self.inner.clients.retain_accounts(&live_names);
        self.inner
            .accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, _| live.contains(id));
        // A slot with an unsaved jar stays so a resumed account can still save it.
        self.inner
            .savers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, slot| live.contains(id) || slot.unsaved());
        *self.inner.live.lock().unwrap_or_else(|e| e.into_inner()) = Some(live);
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![
            JobSpec {
                name: "gemini_cookie_rotate",
                every: rotate::DEFAULT_ROTATE_INTERVAL,
                timeout: Duration::from_secs(120),
                job: Arc::new(RotateJob {
                    inner: Arc::clone(&self.inner),
                }),
            },
            JobSpec {
                name: "gemini_warm",
                every: self.inner.config.warm_every,
                timeout: Duration::from_secs(60),
                job: Arc::new(WarmJob {
                    provider: self.clone(),
                }),
            },
        ]
    }
}

#[async_trait]
impl ob_core::provider::MediaMaker for GeminiProvider {
    async fn generate(
        &self,
        account: &Account,
        kind: ob_core::provider::MediaKind,
        prompt: &str,
        options: serde_json::Value,
    ) -> Result<Vec<ob_core::provider::MediaOutput>, ChatError> {
        self.generate_media(account, kind, prompt, options).await
    }
}

#[async_trait]
impl ob_core::provider::Loginer for GeminiProvider {
    fn opens_browser(&self) -> bool {
        true
    }

    async fn start(
        &self,
        req: ob_core::login::LoginStart,
    ) -> Result<ob_core::login::LoginAttempt, ChatError> {
        let mut slot = self.inner.login.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(current) = slot.as_ref() {
            let pending = matches!(
                *current.state.lock().unwrap_or_else(|e| e.into_inner()),
                ob_core::login::LoginState::Pending
            );
            if pending && current.expires_at > Instant::now() {
                return Err(login::busy_error());
            }
        }
        if let Some(previous) = slot.take() {
            previous.task.abort();
            let _ = std::fs::remove_dir_all(&previous.profile);
        }
        let profile = login::temp_profile()?;
        let port = login::free_port()?;
        let id = uuid::Uuid::new_v4().to_string();
        let state = Arc::new(Mutex::new(ob_core::login::LoginState::Pending));
        let provider = self.clone();
        let task_profile = profile.clone();
        let task_state = Arc::clone(&state);
        let task = tokio::spawn(async move {
            run_login(provider, task_profile, port, task_state, req.proxy_url).await;
        });
        let expires_at = Instant::now() + LOGIN_TIMEOUT;
        *slot = Some(LoginRuntime {
            id: id.clone(),
            expires_at,
            state,
            task,
            profile,
        });
        Ok(ob_core::login::LoginAttempt {
            id,
            flow: ob_core::login::LoginFlow::Popup,
            expires_at_ms: unix_ms() + LOGIN_TIMEOUT.as_millis() as i64,
        })
    }

    async fn poll(&self, attempt_id: &str) -> ob_core::login::LoginState {
        let slot = self.inner.login.lock().unwrap_or_else(|e| e.into_inner());
        let Some(runtime) = slot.as_ref().filter(|runtime| runtime.id == attempt_id) else {
            return ob_core::login::LoginState::Failed(login::cancelled_error());
        };
        {
            let mut state = runtime.state.lock().unwrap_or_else(|e| e.into_inner());
            if runtime.expires_at <= Instant::now()
                && matches!(*state, ob_core::login::LoginState::Pending)
            {
                *state = ob_core::login::LoginState::Failed(login::timeout_error());
            }
            match &*state {
                ob_core::login::LoginState::Pending => ob_core::login::LoginState::Pending,
                ob_core::login::LoginState::Done(credential) => {
                    ob_core::login::LoginState::Done(credential.clone())
                }
                ob_core::login::LoginState::Failed(error) => {
                    ob_core::login::LoginState::Failed(error.clone())
                }
            }
        }
    }

    async fn cancel(&self, attempt_id: &str) {
        let mut slot = self.inner.login.lock().unwrap_or_else(|e| e.into_inner());
        let Some(runtime) = slot.take().filter(|runtime| runtime.id == attempt_id) else {
            return;
        };
        *runtime.state.lock().unwrap_or_else(|e| e.into_inner()) =
            ob_core::login::LoginState::Failed(login::cancelled_error());
        runtime.task.abort();
        let _ = std::fs::remove_dir_all(&runtime.profile);
    }

    async fn verify(
        &self,
        cred: &ob_core::login::NewCredential,
        proxy_url: Option<&str>,
    ) -> Result<(), ChatError> {
        let text = cred
            .secret
            .expose_str()
            .ok_or_else(|| ChatError::new(Kind::Auth, "login credential is not UTF-8 text"))?;
        let client = self.inner.clients.get(proxy_url)?;
        login::verify_cookies(&client, &self.inner.config, text)
            .await
            .map(|_| ())
    }
}

async fn run_login(
    provider: GeminiProvider,
    profile: std::path::PathBuf,
    port: u16,
    state: Arc<Mutex<ob_core::login::LoginState>>,
    proxy_url: Option<String>,
) {
    let result = login_loop(&provider, &profile, port, proxy_url.as_deref()).await;
    match result {
        Ok((credential, email, user_agent)) => {
            *state.lock().unwrap_or_else(|error| error.into_inner()) =
                ob_core::login::LoginState::Done(ob_core::login::NewCredential {
                    identity: email.clone(),
                    secret: credential.to_secret(),
                    meta: login::login_metadata(&email, &user_agent),
                });
        }
        Err(error) => {
            *state.lock().unwrap_or_else(|inner| inner.into_inner()) =
                ob_core::login::LoginState::Failed(error);
        }
    }
    let _ = std::fs::remove_dir_all(&profile);
}

async fn login_loop(
    provider: &GeminiProvider,
    profile: &std::path::Path,
    port: u16,
    proxy_url: Option<&str>,
) -> Result<(crate::cookies::Credential, String, String), ChatError> {
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    let mut session = provider.inner.browser.launch(profile, port).await?;
    let outcome = loop {
        if Instant::now() >= deadline {
            break Err(login::timeout_error());
        }
        match session.poll(port).await {
            Ok(Some(cookies)) => break Ok(cookies),
            Ok(None) => {}
            Err(error) => break Err(error),
        }
        if session.exited() {
            break Err(ChatError::new(
                Kind::BadRequest,
                "browser window was closed before Google sign-in completed",
            )
            .with_code("login_window_closed")
            .with_status(409));
        }
        tokio::time::sleep(Duration::from_millis(900)).await;
    };
    session.close().await;
    let cookies = outcome?;
    let client = provider.inner.clients.get(proxy_url)?;
    let (credential, email) =
        login::verify_cookies(&client, &provider.inner.config, &cookies.cookie_header).await?;
    Ok((credential, email, cookies.user_agent))
}

/// The routed set, re-read at the moment of use. Both jobs read it again before each account:
/// an earlier account's multi-second rotation or bootstrap lets a pause land mid-tick, and a
/// paused account's jar may be driving gemini-stealth-bridge (`docs/behavior/gemini.md`,
/// "Paused accounts"). `None` means the server has not published the set yet: touch nothing.
fn live_now(inner: &Inner, id: &AccountId) -> bool {
    inner
        .live
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|live| live.contains(id))
}

/// The scheduler job: rotate every tracked account whose own interval is due.
struct RotateJob {
    inner: Arc<Inner>,
}

#[async_trait]
impl Job for RotateJob {
    async fn run(&self) -> Result<(), ChatError> {
        let accounts: Vec<Arc<AccountState>> = self
            .inner
            .accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        let now = Instant::now();
        for state in accounts {
            let id = state
                .account
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .id
                .clone();
            {
                let due = *state
                    .next_rotate_due
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if due.is_some_and(|due| due > now) {
                    continue;
                }
            }
            let account = state
                .account
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let client = match self
                .inner
                .clients
                .get_for_account(&account.id.0, account.proxy_url.as_deref())
            {
                Ok(client) => client,
                Err(error) => {
                    emit(
                        &self.inner,
                        Level::Warn,
                        "cookie.rotate_failed",
                        &account.id,
                        &error.message,
                        json!({ "code": error.code }),
                    );
                    continue;
                }
            };
            let before = state
                .credential
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .jar
                .clone();
            let mut jar = before.clone();
            // Re-read the routed set here, not once at the top of the run: the previous
            // account's rotation can take seconds and a pause that lands in that window must
            // leave this jar alone (`docs/behavior/gemini.md`, "Paused accounts").
            if !live_now(&self.inner, &id) {
                continue;
            }
            let rotation = self
                .inner
                .rotator
                .rotate(
                    &client,
                    &self.inner.config.rotate_post_url,
                    &self.inner.config.rotate_page_url,
                    account.id.0.as_str(),
                    &mut jar,
                    now,
                )
                .await;
            match rotation {
                Ok(rotation) => {
                    *state
                        .next_rotate_due
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(now + rotation.next_interval);
                    let changed = rotation.rotated || jar != before;
                    if changed {
                        // Only the rotation's own changes: a turn may have renewed a cookie
                        // on the live jar while the rotation was in flight.
                        let save = {
                            let mut credential =
                                state.credential.write().unwrap_or_else(|e| e.into_inner());
                            credential.jar.apply_delta(&before, &jar);
                            hand_off(&self.inner, &state, &account.id, &credential)
                        };
                        if save {
                            // A failure is reported by `save_latest` and retried later.
                            let _ = save_latest(&self.inner, &account.id).await;
                        }
                    }
                    match rotation.status {
                        Some(401 | 403) => {
                            emit(
                                &self.inner,
                                Level::Error,
                                "account.expired",
                                &account.id,
                                "gemini cookie rotation was rejected; sign in again",
                                json!({ "status": rotation.status, "code": "upstream_auth_error" }),
                            );
                            *state
                                .next_rotate_due
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) =
                                Some(now + Duration::from_secs(60 * 60));
                        }
                        Some(429) => emit(
                            &self.inner,
                            Level::Warn,
                            "cookie.rotate_throttled",
                            &account.id,
                            "gemini throttled cookie rotation",
                            json!({ "status": 429, "retry_after_s": rotation.retry_after.map(|d| d.as_secs()) }),
                        ),
                        _ => {}
                    }
                }
                Err(error) => {
                    emit(
                        &self.inner,
                        Level::Warn,
                        "cookie.rotate_failed",
                        &account.id,
                        &error.message,
                        json!({ "code": error.code }),
                    );
                    *state
                        .next_rotate_due
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) =
                        Some(now + Duration::from_secs(5 * 60));
                }
            }
        }
        Ok(())
    }
}

/// The scheduler job that keeps the two cold-start round trips off the chat hot path: the
/// `/app` token (gsb `PrewarmXSRF`) and the `otAQ7b` catalog (gsb refreshes the registry in the
/// background). It visits every routed account, also one with no state yet (after a restart),
/// and renews a token or catalog once its age passes the TTL minus two ticks, so a request
/// never finds either expired (live `prepared_ms` p95 was 568 ms when it waited for expiry).
/// It never sends a turn, and it never fails the whole job: an expired account is the
/// quota/chat path's verdict to report.
struct WarmJob {
    provider: GeminiProvider,
}

#[async_trait]
impl Job for WarmJob {
    async fn run(&self) -> Result<(), ChatError> {
        let inner = &self.provider.inner;
        retry_unsaved(inner).await;
        let lead = inner.config.warm_every.saturating_mul(2);
        let tokens_max_age = inner.config.bootstrap_ttl.saturating_sub(lead);
        let catalog_max_age = inner.config.catalog_ttl.saturating_sub(lead);
        let accounts: Vec<Account> = inner
            .live_accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for account in accounts {
            // Same rule as the rotate job, re-read per account: a pause that lands while an
            // earlier account's `/app` or catalog call is in flight must leave this jar alone
            // (`docs/behavior/gemini.md`, "Paused accounts").
            if !live_now(inner, &account.id) {
                continue;
            }
            let Ok(state) = self.provider.state(&account) else {
                continue;
            };
            let Ok(client) = self.provider.client(&account) else {
                continue;
            };
            let Ok(tokens) = self
                .provider
                .tokens_within(&client, &account.id, &state, tokens_max_age)
                .await
            else {
                continue;
            };
            if !live_now(inner, &account.id) {
                continue;
            }
            let due = state
                .catalog
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_none_or(|(fetched, models)| {
                    fetched.elapsed() >= catalog_max_age || models.is_empty()
                });
            if due {
                // A chat that held `catalog_lock` while this job reached the gate has already
                // filled the cache, so the job must not send a second `otAQ7b`.
                let _ = self
                    .provider
                    .fetch_catalog(&client, &account, &state, &tokens, Some(catalog_max_age))
                    .await;
            }
        }
        Ok(())
    }
}

/// gsb accepts `response_format` `json_object`/`json_schema` and unwraps Gemini's markdown
/// fence; `text.format` is the Responses spelling of the same request.
fn json_object_requested(req: &ChatRequest) -> Result<bool, ChatError> {
    let mut format = req.response_format.as_ref();
    if format.is_none()
        && let Some(text) = req.extra.get("text").and_then(serde_json::Value::as_object)
    {
        format = text.get("format");
    }
    let Some(format) = format else {
        return Ok(false);
    };
    let kind = format
        .as_str()
        .or_else(|| format.get("type").and_then(serde_json::Value::as_str))
        .unwrap_or_default();
    match kind {
        "json_object" | "json_schema" => Ok(true),
        "" => Ok(false),
        other => Err(ChatError::new(
            Kind::Unsupported,
            format!("gemini Web does not support response_format {other:?}"),
        )
        .with_code("unsupported_input")
        .with_status(400)),
    }
}

fn emit(
    inner: &Inner,
    level: Level,
    kind: &str,
    account: &AccountId,
    message: &str,
    data: serde_json::Value,
) {
    if let Some(events) = &inner.events {
        events.emit(Event {
            ts_ms: unix_ms(),
            level,
            kind: kind.to_string(),
            provider: Some("gemini".to_string()),
            account_id: Some(account.clone()),
            request_id: None,
            message: message.to_string(),
            data,
        });
    }
}

fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
pub(crate) mod test_support {
    use ob_core::testkit::Fixture;

    /// Synthetic 23-cookie jar with the canonical names. No value resembles a real token.
    pub fn full_cookie() -> String {
        crate::cookies::ESSENTIAL_NAMES
            .iter()
            .map(|name| format!("{name}=v-{}", name.to_ascii_lowercase()))
            .collect::<Vec<_>>()
            .join("; ")
    }

    pub fn fixture(method: &str, path: &str, status: u16) -> Fixture {
        Fixture::new(method, path, status)
    }
}
