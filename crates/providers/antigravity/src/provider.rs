//! The Antigravity provider: direct Cloud Code path behind `ob_core::Provider` (PRD §5.6).

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use futures::StreamExt;
use ob_core::{
    Account, AccountId, AccountLease, AccountStatus, ChatError, ChatRequest, CredentialSink,
    EventStream, Job, JobSpec, Kind, Model, Provider, Quota,
    http::{self, HttpOpts},
};
use serde_json::Value;

use crate::{
    breaker::LaneBreaker,
    config::AntigravityConfig,
    credential::{self, Credential},
    error, login, oauth, onboarding, stream, translate,
};

/// Block a model for this long after a real 404 (PRD §5.6.1; 9router 6 h).
const MODEL_MISS_TTL_MS: i64 = 6 * 60 * 60 * 1000;
/// An empty onboarding answer is cached for this long (9router `projectNoCacheTTL`).
const PROJECT_MISS_TTL_MS: i64 = 10 * 60 * 1000;

/// The background token refresh runs this often and renews a token with less than
/// `REFRESH_JOB_LEAD_MS` left, ahead of the 10-minute request lead, so no request refreshes
/// inline and waits for the credential save.
const REFRESH_JOB_EVERY: Duration = Duration::from_secs(5 * 60);
const REFRESH_JOB_LEAD_MS: i64 = 15 * 60 * 1000;

/// Maximum entries kept in a rotation chain's lineage sets (index 0 stays pinned to the
/// original stored snapshot so long-lived stale snapshots never replay revoked tokens).
const MAX_LINEAGE_TOKENS: usize = 64;

#[derive(Clone)]
struct CachedRefresh {
    /// Non-empty access tokens this rotation chain has already superseded.
    superseded_access_tokens: Vec<String>,
    /// Non-empty refresh tokens this rotation chain has already superseded.
    superseded_refresh_tokens: Vec<String>,
    credential: Credential,
}

impl CachedRefresh {
    fn matches_snapshot(&self, cred: &Credential) -> bool {
        let access = cred.access_token.trim();
        if !access.is_empty()
            && (self.credential.access_token == access
                || self
                    .superseded_access_tokens
                    .iter()
                    .any(|tok| tok == access))
        {
            return true;
        }
        if let Some(refresh) = cred
            .refresh_token
            .as_deref()
            .map(str::trim)
            .filter(|tok| !tok.is_empty())
            && (self.credential.refresh_token.as_deref() == Some(refresh)
                || self
                    .superseded_refresh_tokens
                    .iter()
                    .any(|tok| tok == refresh))
        {
            return true;
        }
        false
    }

    fn supersedes(&self, cred: &Credential, rejected_token: Option<&str>) -> bool {
        if let Some(tok) = rejected_token.map(str::trim).filter(|tok| !tok.is_empty())
            && self.superseded_access_tokens.iter().any(|old| old == tok)
        {
            return true;
        }
        self.matches_snapshot(cred)
    }
}

fn push_lineage(list: &mut Vec<String>, token: &str) {
    let token = token.trim();
    if token.is_empty() || list.iter().any(|existing| existing == token) {
        return;
    }
    if list.len() >= MAX_LINEAGE_TOKENS && list.len() > 1 {
        // Keep index 0 (oldest snapshot token) and evict the oldest intermediate hop.
        list.remove(1);
    }
    list.push(token.to_string());
}

pub struct AntigravityProvider {
    pub(crate) config: AntigravityConfig,
    clients: Mutex<HashMap<String, reqwest::Client>>,
    sink: Option<Arc<dyn CredentialSink>>,
    lease: Option<Arc<dyn AccountLease>>,
    /// Lane-wide pause after a ban signal (round 6); refuses every call until resumed.
    pub(crate) breaker: Arc<LaneBreaker>,
    refresh_locks: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    project_locks: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    /// Last credential obtained by a refresh, keyed by account and tagged with the access token
    /// it superseded so concurrent stale snapshots (including concurrent 401s) share one POST.
    refreshed: Mutex<HashMap<AccountId, CachedRefresh>>,
    project_cache: Mutex<HashMap<AccountId, (String, Instant, bool)>>,
    quota_cache: Mutex<HashMap<AccountId, (Quota, Instant)>>,
    model_misses: Mutex<HashMap<(AccountId, String), i64>>,
    /// Model ids each account's last catalog listed: these go upstream as they are, ahead of
    /// the static alias table (live 2026-12-09: `gemini-3-flash` was rewritten to a 404 id).
    catalogs: Mutex<HashMap<AccountId, HashSet<String>>>,
    pub(crate) login: login::LoginStore,
    /// The routed accounts (`retain_accounts`), for the background token refresh.
    live: Mutex<Vec<Account>>,
    /// Set by [`AntigravityProvider::into_shared`]; the scheduler's jobs hold the provider
    /// through it. Empty for a provider that was never shared, which then has no jobs.
    this: Weak<AntigravityProvider>,
}

impl AntigravityProvider {
    /// Fails when egress is not configured (the provider must not start), when `direct` was
    /// chosen off the Mac, or when the proxy URL is invalid.
    pub fn new(config: AntigravityConfig) -> Result<Self, ChatError> {
        let egress = config.resolved_egress().map_err(|message| {
            ChatError::new(Kind::BadRequest, message).with_code("egress_required")
        })?;
        let provider = Self {
            config,
            clients: Mutex::new(HashMap::new()),
            sink: None,
            lease: None,
            breaker: Arc::new(LaneBreaker::default()),
            refresh_locks: Mutex::new(HashMap::new()),
            project_locks: Mutex::new(HashMap::new()),
            refreshed: Mutex::new(HashMap::new()),
            project_cache: Mutex::new(HashMap::new()),
            quota_cache: Mutex::new(HashMap::new()),
            model_misses: Mutex::new(HashMap::new()),
            catalogs: Mutex::new(HashMap::new()),
            login: Default::default(),
            live: Mutex::new(Vec::new()),
            this: Weak::new(),
        };
        // Building the provider client now proves the egress URL is valid.
        provider.client_for_proxy(Some(&egress))?;
        Ok(provider)
    }

    pub fn with_credential_sink(mut self, sink: Arc<dyn CredentialSink>) -> Self {
        self.sink = Some(sink);
        self
    }

    /// Accounts leased by the `agy` CLI are never used or refreshed here (PRD §5.7).
    pub fn with_lease(mut self, lease: Arc<dyn AccountLease>) -> Self {
        self.lease = Some(lease);
        self
    }

    /// The lane breaker shared with the binary, which persists and announces a pause.
    pub fn with_breaker(mut self, breaker: Arc<LaneBreaker>) -> Self {
        self.breaker = breaker;
        self
    }

    pub fn config(&self) -> &AntigravityConfig {
        &self.config
    }

    /// The provider as the server holds it. Its scheduled jobs (`Provider::jobs`) need this
    /// shared handle; build the provider with the `with_*` calls first.
    pub fn into_shared(self) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            this: this.clone(),
            ..self
        })
    }

    /// Checked immediately before every upstream call: the lane is open and the account is
    /// not leased to the agy CLI. A lease or a pause that starts while a call is waiting for a
    /// lock, a refresh or onboarding stops it before the next RPC.
    fn gate(&self, account: &Account) -> Result<(), ChatError> {
        self.breaker.check()?;
        if self.is_leased(account) {
            return Err(leased_error());
        }
        Ok(())
    }

    /// Trips the lane breaker when a call ends in a ban signal.
    fn watch<T>(&self, account: &Account, result: Result<T, ChatError>) -> Result<T, ChatError> {
        if let Err(error) = &result {
            self.breaker.observe(&account.id, error);
        }
        result
    }

    /// Trips the lane breaker on a ban signal that arrives as an in-stream error frame.
    fn watch_stream(&self, account: &Account, stream: EventStream) -> EventStream {
        let breaker = Arc::clone(&self.breaker);
        let id = account.id.clone();
        Box::pin(stream.inspect(move |item| {
            if let Err(error) = item {
                breaker.observe(&id, error);
            }
        }))
    }

    fn is_leased(&self, account: &Account) -> bool {
        account.meta.get("linked_to_agy").and_then(Value::as_bool) == Some(true)
            || self
                .lease
                .as_ref()
                .is_some_and(|lease| lease.is_leased(&account.id))
    }

    pub(crate) fn client_for(
        &self,
        account_proxy: Option<&str>,
    ) -> Result<reqwest::Client, ChatError> {
        self.client_for_proxy(account_proxy)
    }

    /// Account `proxy_url` wins over the provider egress. A proxy failure is a transport error,
    /// never a fallback to the bbserver IP (PRD §5.6.1 safeguard 5).
    fn client_for_proxy(&self, account_proxy: Option<&str>) -> Result<reqwest::Client, ChatError> {
        let chosen = account_proxy
            .map(str::trim)
            .filter(|proxy| !proxy.is_empty())
            .map(str::to_string)
            .or_else(|| self.config.egress.clone())
            .unwrap_or_default();
        if chosen.is_empty() {
            return Err(
                ChatError::new(Kind::BadRequest, "Antigravity egress is not configured")
                    .with_code("egress_required"),
            );
        }
        if chosen == "direct" && !self.config.allow_direct {
            return Err(ChatError::new(
                Kind::BadRequest,
                "Antigravity direct egress needs the Mac instance or ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT",
            )
            .with_code("egress_required"));
        }
        let key = format!(
            "{}:{}",
            http::connection_epoch(),
            if chosen == "direct" {
                ""
            } else {
                chosen.as_str()
            }
        );
        if let Some(client) = self
            .clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&key)
        {
            return Ok(client.clone());
        }
        let opts = HttpOpts {
            proxy: (chosen != "direct").then_some(chosen),
            user_agent: Some(self.config.user_agent()),
            ..self.config.http.clone()
        };
        let client = http::client(&opts).map_err(|_| {
            // A bad egress URL belongs to one account (or the provider's proxy): it is a
            // transport failure for that route, so the router may try a healthy sibling
            // account instead of answering the client with 400.
            ChatError::new(Kind::Upstream, "Antigravity egress proxy URL is invalid")
                .with_code("egress_invalid")
        })?;
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        http::prune_stale_clients(&mut clients);
        clients.insert(key, client.clone());
        Ok(client)
    }

    /// Renews every routed account's token that has less than `REFRESH_JOB_LEAD_MS` left.
    /// Leased and paused accounts are left alone, as is everything while the lane is paused.
    async fn refresh_due_tokens(&self) {
        let accounts = self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for account in accounts {
            // Re-read per account: a lease or pause can land while an earlier refresh runs.
            let still_routed = self
                .live
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .any(|live| live.id == account.id);
            if !still_routed
                || account.status == AccountStatus::Paused
                || self.is_leased(&account)
                || self.breaker.check().is_err()
            {
                continue;
            }
            let Ok(stored) = Credential::from_account(&account) else {
                continue;
            };
            // The newest token this provider holds for the stored snapshot.
            let current = self
                .refreshed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&account.id)
                .filter(|cached| cached.matches_snapshot(&stored))
                .map(|cached| cached.credential.clone())
                .unwrap_or(stored);
            let due = current.access_token.trim().is_empty()
                || (current.expires_at_ms > 0
                    && current.expires_at_ms - REFRESH_JOB_LEAD_MS <= credential::now_ms());
            if !due || !current.can_refresh() {
                continue;
            }
            let Ok(client) = self.client_for(account.proxy_url.as_deref()) else {
                continue;
            };
            // Still inside the request lead's margin, so `refresh` would hand the cached token
            // back; naming it as the one to replace forces the POST, as a manual rotation does.
            let replace = current.access_token.clone();
            let result = self
                .refresh(&account, &current, &client, Some(&replace))
                .await;
            let _ = self.watch(&account, result);
        }
    }

    fn account_lock(&self, id: &AccountId) -> Arc<tokio::sync::Mutex<()>> {
        self.refresh_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(id.clone())
            .or_default()
            .clone()
    }

    fn project_lock(&self, id: &AccountId) -> Arc<tokio::sync::Mutex<()>> {
        self.project_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(id.clone())
            .or_default()
            .clone()
    }

    fn cached_project(&self, id: &AccountId) -> Option<Result<String, ChatError>> {
        let (cached, at, missing) = self
            .project_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(id)
            .cloned()?;
        if missing {
            let fresh = (at.elapsed().as_millis() as i64) < PROJECT_MISS_TTL_MS;
            if fresh {
                return Some(Err(missing_project_error()));
            }
            return None;
        }
        Some(Ok(cached))
    }

    /// Single-flight refresh: one POST per account, saved through the credential sink.
    /// When `rejected_token` is `Some`, a cached credential is only reused if it already
    /// replaced that exact token; otherwise the latest known refresh token is used to rotate.
    async fn refresh(
        &self,
        account: &Account,
        current: &Credential,
        client: &reqwest::Client,
        rejected_token: Option<&str>,
    ) -> Result<Credential, ChatError> {
        let lock = self.account_lock(&account.id);
        let _guard = lock.lock().await;
        self.gate(account)?;
        let now = credential::now_ms();
        let is_pending = is_pending(&account.id);

        let cached = if is_pending {
            None
        } else {
            self.refreshed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&account.id)
                .cloned()
        };

        if let Some(entry) = &cached {
            let supersedes_caller = entry.supersedes(current, rejected_token);
            let still_fresh = !entry.credential.needs_refresh(now);
            let not_rejected =
                rejected_token.is_none_or(|tok| entry.credential.access_token != tok);
            if supersedes_caller && still_fresh && not_rejected {
                return Ok(entry.credential.clone());
            }
        }

        // If a previous refresh rotated the refresh_token and that newer access_token (or an
        // earlier snapshot from the same lineage) is now what needs refreshing, use the cached
        // credential so we never replay an already-rotated refresh token.
        let same_lineage = cached.as_ref().is_some_and(|entry| {
            rejected_token.is_some_and(|tok| {
                let tok = tok.trim();
                !tok.is_empty()
                    && (entry.credential.access_token == tok
                        || entry.superseded_access_tokens.iter().any(|old| old == tok))
            }) || entry.matches_snapshot(current)
        });
        let source = if same_lineage {
            cached
                .as_ref()
                .map(|entry| entry.credential.clone())
                .unwrap_or_else(|| current.clone())
        } else {
            current.clone()
        };

        let mut fresh = oauth::refresh(client, &self.config, &source).await?;
        if !is_pending {
            if fresh
                .project_id
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
                && let Some(Ok(cached_proj)) = self.cached_project(&account.id)
            {
                fresh.project_id = Some(cached_proj);
            }
            let (mut superseded_access_tokens, mut superseded_refresh_tokens) = if same_lineage {
                cached
                    .map(|entry| {
                        (
                            entry.superseded_access_tokens,
                            entry.superseded_refresh_tokens,
                        )
                    })
                    .unwrap_or_default()
            } else {
                (Vec::new(), Vec::new())
            };
            if source.access_token != fresh.access_token {
                push_lineage(&mut superseded_access_tokens, &source.access_token);
            }
            if current.access_token != fresh.access_token {
                push_lineage(&mut superseded_access_tokens, &current.access_token);
            }
            if let Some(tok) = rejected_token
                && tok != fresh.access_token
            {
                push_lineage(&mut superseded_access_tokens, tok);
            }
            if let Some(ref_tok) = source.refresh_token.as_deref() {
                push_lineage(&mut superseded_refresh_tokens, ref_tok);
            }
            if let Some(ref_tok) = current.refresh_token.as_deref() {
                push_lineage(&mut superseded_refresh_tokens, ref_tok);
            }
            self.refreshed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(
                    account.id.clone(),
                    CachedRefresh {
                        superseded_access_tokens,
                        superseded_refresh_tokens,
                        credential: fresh.clone(),
                    },
                );
            if let Some(sink) = &self.sink {
                let meta = Value::Object(
                    [
                        ("project_id", fresh.project_id.clone()),
                        ("email", fresh.email.clone()),
                    ]
                    .into_iter()
                    .filter_map(|(key, value)| {
                        value.map(|value| (key.to_string(), Value::String(value)))
                    })
                    .collect(),
                );
                let secret = fresh.secret()?;
                // A failed save must not fail the request: the token in hand is valid; the next
                // request refreshes from the old pair if it is still on disk.
                let _ = sink.save(&account.id, secret, Some(meta)).await;
            }
        }
        Ok(fresh)
    }

    async fn access_token(
        &self,
        account: &Account,
        credential: &Credential,
        client: &reqwest::Client,
        rejected_token: Option<&str>,
    ) -> Result<String, ChatError> {
        let force = rejected_token.is_some();
        if force || credential.needs_refresh(credential::now_ms()) {
            if credential.can_refresh() {
                return Ok(self
                    .refresh(account, credential, client, rejected_token)
                    .await?
                    .access_token);
            }
            if force {
                return Err(ChatError::new(
                    Kind::Auth,
                    "Antigravity access token expired and has no refresh token",
                )
                .with_code("refresh_token_missing"));
            }
        }
        Ok(credential.access_token.clone())
    }

    /// The credential a request should use now: reuses a fresh cached rotation for the same
    /// snapshot, or refreshes an expired snapshot before project lookup so onboarding and chat
    /// carry the same new token.
    async fn fresh_credential(
        &self,
        account: &Account,
        client: &reqwest::Client,
    ) -> Result<Credential, ChatError> {
        let credential = Credential::from_account(account)?;
        let now = credential::now_ms();
        let cached = if !is_pending(&account.id) {
            self.refreshed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&account.id)
                .cloned()
        } else {
            None
        };
        if let Some(cached) = cached
            && cached.matches_snapshot(&credential)
        {
            if !cached.credential.needs_refresh(now) {
                return Ok(cached.credential);
            }
            if cached.credential.can_refresh() {
                return self
                    .refresh(account, &cached.credential, client, None)
                    .await;
            }
        }
        if credential.needs_refresh(now) && credential.can_refresh() {
            self.refresh(account, &credential, client, None).await
        } else {
            Ok(credential)
        }
    }

    async fn project_with_refresh(
        &self,
        account: &Account,
        credential: &mut Credential,
        client: &reqwest::Client,
    ) -> Result<String, ChatError> {
        let project = match self.project(account, credential, client).await {
            Ok(project) => project,
            Err(error) if error.upstream_status == Some(401) && credential.can_refresh() => {
                let rejected = credential.access_token.clone();
                *credential = self
                    .refresh(account, credential, client, Some(&rejected))
                    .await?;
                self.project(account, credential, client).await?
            }
            Err(error) => return Err(error),
        };
        credential.project_id = Some(project.clone());
        Ok(project)
    }

    async fn fetch_available_with_refresh(
        &self,
        account: &Account,
        credential: &mut Credential,
        client: &reqwest::Client,
        project: &str,
        include_weekly_fallback: bool,
    ) -> Result<crate::catalog::Available, ChatError> {
        self.gate(account)?;
        match crate::catalog::fetch_available(
            client,
            &self.config,
            &credential.access_token,
            project,
            include_weekly_fallback,
        )
        .await
        {
            Ok(available) => Ok(available),
            Err(error) if error.upstream_status == Some(401) && credential.can_refresh() => {
                let rejected = credential.access_token.clone();
                *credential = self
                    .refresh(account, credential, client, Some(&rejected))
                    .await?;
                self.gate(account)?;
                crate::catalog::fetch_available(
                    client,
                    &self.config,
                    &credential.access_token,
                    project,
                    include_weekly_fallback,
                )
                .await
            }
            Err(error) => Err(error),
        }
    }

    /// Project id from meta, or `loadCodeAssist`/`onboardUser` (single-flight per account).
    /// An empty answer is cached for 10 minutes so retries do not hammer Google's onboarding RPCs.
    async fn project(
        &self,
        account: &Account,
        credential: &Credential,
        client: &reqwest::Client,
    ) -> Result<String, ChatError> {
        if let Some(project) = credential
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|project| !project.is_empty())
        {
            return Ok(project.to_string());
        }
        let is_pending = is_pending(&account.id);
        if !is_pending && let Some(hit) = self.cached_project(&account.id) {
            return hit;
        }
        let lock = (!is_pending).then(|| self.project_lock(&account.id));
        let _guard = match &lock {
            Some(lock) => Some(lock.lock().await),
            None => None,
        };
        if !is_pending && let Some(hit) = self.cached_project(&account.id) {
            return hit;
        }
        self.gate(account)?;
        let outcome = onboarding::fetch_project(
            client,
            &self.config,
            &credential.access_token,
            None,
            self.config.onboard_delay_ms,
            &|| self.gate(account),
        )
        .await?;
        let now = Instant::now();
        if outcome.missing {
            if !is_pending {
                self.project_cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(account.id.clone(), (String::new(), now, true));
            }
            return Err(missing_project_error());
        }
        if !is_pending {
            self.project_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(account.id.clone(), (outcome.project_id.clone(), now, false));
            if let Some(entry) = self
                .refreshed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get_mut(&account.id)
            {
                entry.credential.project_id = Some(outcome.project_id.clone());
            }
            if let Some(sink) = &self.sink {
                let mut updated = credential.clone();
                updated.project_id = Some(outcome.project_id.clone());
                let mut meta = serde_json::Map::new();
                meta.insert(
                    "project_id".to_string(),
                    Value::String(outcome.project_id.clone()),
                );
                if let Some(email) = updated.email.clone() {
                    meta.insert("email".to_string(), Value::String(email));
                }
                if let Ok(secret) = updated.secret() {
                    let _ = sink
                        .save(&account.id, secret, Some(Value::Object(meta)))
                        .await;
                }
            }
        }
        Ok(outcome.project_id)
    }

    fn blocked(&self, account: &Account, model: &str) -> bool {
        let now = credential::now_ms();
        let misses = self
            .model_misses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        misses
            .get(&(account.id.clone(), model.to_string()))
            .is_some_and(|until| *until > now)
    }

    fn block_model(&self, account: &Account, model: &str) {
        self.model_misses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                (account.id.clone(), model.to_string()),
                credential::now_ms() + MODEL_MISS_TTL_MS,
            );
    }

    /// The upstream id for `requested`: as it is when this account's catalog lists it, else
    /// the static alias and reasoning-tier rules.
    fn upstream_model(&self, account: &Account, requested: &str, effort: Option<&str>) -> String {
        let key = requested.trim().to_ascii_lowercase();
        let listed = self
            .catalogs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&account.id)
            .is_some_and(|ids| ids.contains(&key));
        if listed {
            return key;
        }
        translate::upstream_model(requested, effort)
    }

    fn chat_url(&self) -> String {
        format!(
            "{}/v1internal:streamGenerateContent?alt=sse",
            self.config.chat_base
        )
    }

    fn request_headers(
        &self,
        request: reqwest::RequestBuilder,
        token: &str,
    ) -> reqwest::RequestBuilder {
        request
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::USER_AGENT, self.config.user_agent())
            .header("X-Client-Name", "antigravity")
            .header("X-Client-Version", &self.config.version)
            .header(reqwest::header::ACCEPT, "text/event-stream")
    }

    /// Sends one chat body and returns the 200 response, applying the two upstream retries:
    /// thought signature (replace then strip) and a reactive token refresh on 401. A 429 of
    /// any shape is never resent: the router honours its reset (round 6 ban-risk pass).
    async fn send_chat(
        &self,
        account: &Account,
        credential: &Credential,
        client: &reqwest::Client,
        body: &Value,
    ) -> Result<reqwest::Response, ChatError> {
        let mut token = self.access_token(account, credential, client, None).await?;
        let mut current = body.clone();
        let mut refreshed = false;
        let mut signature_retried = false;
        loop {
            self.gate(account)?;
            let request = self
                .request_headers(client.post(self.chat_url()).json(&current), &token)
                .build()
                .map_err(http::from_reqwest_error)?;
            let response =
                http::send_with_header_timeout(client, request, self.config.http.header_timeout)
                    .await?;
            let status = response.status().as_u16();
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok())
                .map(std::time::Duration::from_secs);
            if status == 200 {
                return Ok(response);
            }
            let bytes = tokio::time::timeout(self.config.http.idle_timeout, response.bytes())
                .await
                .map_err(|_| ChatError::new(Kind::Upstream, "Antigravity error body timed out"))?
                .map_err(http::from_reqwest_error)?;
            let bytes = bytes.slice(..bytes.len().min(64 * 1024));

            if status == 401 && !refreshed && credential.can_refresh() {
                refreshed = true;
                let rejected = token.clone();
                token = self
                    .access_token(account, credential, client, Some(&rejected))
                    .await?;
                continue;
            }
            if error::is_thought_signature_error(status, &bytes) && !signature_retried {
                signature_retried = true;
                let replaced = translate::replace_thought_signatures(&current);
                self.gate(account)?;
                let request = self
                    .request_headers(client.post(self.chat_url()).json(&replaced), &token)
                    .build()
                    .map_err(http::from_reqwest_error)?;
                let retry = http::send_with_header_timeout(
                    client,
                    request,
                    self.config.http.header_timeout,
                )
                .await?;
                let retry_status = retry.status().as_u16();
                let retry_header_after = retry
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .map(std::time::Duration::from_secs);
                if retry_status == 200 {
                    return Ok(retry);
                }
                let diag = tokio::time::timeout(self.config.http.idle_timeout, retry.bytes())
                    .await
                    .map_err(|_| {
                        ChatError::new(Kind::Upstream, "Antigravity error body timed out")
                    })?
                    .map_err(http::from_reqwest_error)?;
                let diag = diag.slice(..diag.len().min(64 * 1024));
                if retry_status == 400 && error::mentions_thought_signature(&diag) {
                    current = translate::strip_thought_signatures(&replaced);
                    continue;
                }
                let mut mapped = error::from_upstream(retry_status, &diag);
                if mapped.retry_after.is_none() {
                    mapped.retry_after = retry_header_after;
                }
                return Err(mapped);
            }
            let mut mapped = error::from_upstream(status, &bytes);
            if mapped.retry_after.is_none() {
                mapped.retry_after = retry_after;
            }
            return Err(mapped);
        }
    }
}

#[async_trait]
impl Provider for AntigravityProvider {
    fn id(&self) -> &str {
        "antigravity"
    }

    async fn models(&self, account: &Account) -> Result<Vec<Model>, ChatError> {
        let result = async {
            self.gate(account)?;
            let client = self.client_for(account.proxy_url.as_deref())?;
            let mut credential = self.fresh_credential(account, &client).await?;
            let project = self
                .project_with_refresh(account, &mut credential, &client)
                .await?;
            let available = self
                .fetch_available_with_refresh(account, &mut credential, &client, &project, false)
                .await?;
            if !is_pending(&account.id)
                && !self.config.quota_cache_ttl.is_zero()
                && !available.quota.is_empty()
            {
                self.quota_cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(
                        account.id.clone(),
                        (
                            Quota {
                                buckets: available.quota,
                            },
                            Instant::now(),
                        ),
                    );
            }
            if !is_pending(&account.id) {
                self.catalogs
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(
                        account.id.clone(),
                        available
                            .models
                            .iter()
                            .map(|model| model.id.clone())
                            .collect(),
                    );
            }
            Ok(available
                .models
                .into_iter()
                .filter(|model| !self.blocked(account, &model.id))
                .collect())
        }
        .await;
        self.watch(account, result)
    }

    async fn chat(&self, account: &Account, req: ChatRequest) -> Result<EventStream, ChatError> {
        let result: Result<EventStream, ChatError> = async {
            self.gate(account)?;
            let client = self.client_for(account.proxy_url.as_deref())?;
            let mut credential = self.fresh_credential(account, &client).await?;
            let project = self
                .project_with_refresh(account, &mut credential, &client)
                .await?;
            let upstream_model =
                self.upstream_model(account, &req.model, req.reasoning_effort.as_deref());
            if self.blocked(account, &upstream_model) {
                return Err(ChatError::new(
                    Kind::BadRequest,
                    format!("Antigravity does not serve {upstream_model} for this account"),
                )
                .with_code("model_not_found")
                .with_status(404));
            }
            let built = translate::build(&req, &upstream_model, &project, credential::now_ms());
            // Always the streaming RPC, also for a non-stream client (the server collects the
            // stream): `generateContent` sends nothing until the whole answer exists, so a long
            // answer ran into the router's first-byte budget and was cut.
            let response = match self
                .send_chat(account, &credential, &client, &built.body)
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    if error.kind == Kind::BadRequest
                        && error.code.as_deref() == Some("model_not_found")
                    {
                        self.block_model(account, &upstream_model);
                    }
                    return Err(error);
                }
            };
            let raw = Box::pin(
                response
                    .bytes_stream()
                    .map(|chunk| chunk.map_err(http::from_reqwest_error)),
            );
            let bytes = http::with_idle_timeout(raw, self.config.http.idle_timeout);
            let pumped: EventStream =
                Box::pin(stream::pump(bytes, upstream_model, built.tool_names));
            Ok(pumped)
        }
        .await;
        self.watch(account, result)
            .map(|stream| self.watch_stream(account, stream))
    }

    async fn quota(&self, account: &Account) -> Result<Quota, ChatError> {
        let result = async {
            self.gate(account)?;
            let is_pending = is_pending(&account.id);
            if !is_pending && !self.config.quota_cache_ttl.is_zero() {
                let cached = self
                    .quota_cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&account.id)
                    .cloned();
                if let Some((quota, fetched_at)) = cached
                    && fetched_at.elapsed() < self.config.quota_cache_ttl
                    && !quota_reset_passed(&quota, credential::now_ms())
                {
                    return Ok(quota);
                }
            }
            let client = self.client_for(account.proxy_url.as_deref())?;
            let mut credential = self.fresh_credential(account, &client).await?;
            let project = self
                .project_with_refresh(account, &mut credential, &client)
                .await?;
            let available = self
                .fetch_available_with_refresh(account, &mut credential, &client, &project, true)
                .await?;
            let quota = crate::catalog::quota_from(available);
            if !is_pending && !self.config.quota_cache_ttl.is_zero() {
                self.quota_cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(account.id.clone(), (quota.clone(), Instant::now()));
            }
            Ok(quota)
        }
        .await;
        self.watch(account, result)
    }

    async fn rotate_credential(&self, account: &Account) -> Result<(), ChatError> {
        let result = async {
            self.gate(account)?;
            let client = self.client_for(account.proxy_url.as_deref())?;
            let current = self.fresh_credential(account, &client).await?;
            let rejected = current.access_token.clone();
            self.refresh(account, &current, &client, Some(&rejected))
                .await
                .map(|_| ())
        }
        .await;
        self.watch(account, result)
    }

    fn retain_accounts(&self, live: &[Account]) {
        *self
            .live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = live.to_vec();
        let live: HashSet<AccountId> = live.iter().map(|acc| acc.id.clone()).collect();
        self.refresh_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|id, _| live.contains(id));
        self.project_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|id, _| live.contains(id));
        self.refreshed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|id, _| live.contains(id));
        self.project_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|id, _| live.contains(id));
        self.quota_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|id, _| live.contains(id));
        self.model_misses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|(id, _), _| live.contains(id));
        self.catalogs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|id, _| live.contains(id));
    }

    fn login(&self) -> Option<&dyn ob_core::provider::Loginer> {
        Some(self)
    }

    fn jobs(&self) -> Vec<JobSpec> {
        if self.this.strong_count() == 0 {
            return Vec::new();
        }
        vec![JobSpec {
            name: "antigravity_token_refresh",
            every: REFRESH_JOB_EVERY,
            timeout: Duration::from_secs(120),
            job: Arc::new(RefreshJob {
                provider: self.this.clone(),
            }),
        }]
    }
}

/// The scheduler's handle on the background token refresh.
struct RefreshJob {
    provider: Weak<AntigravityProvider>,
}

#[async_trait]
impl Job for RefreshJob {
    async fn run(&self) -> Result<(), ChatError> {
        if let Some(provider) = self.provider.upgrade() {
            provider.refresh_due_tokens().await;
        }
        Ok(())
    }
}

/// The server verifies a credential under a temporary `pending-<uuid>` id before any account
/// row exists: nothing is cached or saved for it.
fn is_pending(id: &AccountId) -> bool {
    id.0 == "pending" || id.0.starts_with("pending-")
}

fn quota_reset_passed(quota: &Quota, now_ms: i64) -> bool {
    quota.buckets.iter().any(|bucket| {
        bucket.remaining <= 0.0 && bucket.reset_at_ms.is_some_and(|reset| reset <= now_ms)
    })
}

fn leased_error() -> ChatError {
    ChatError::new(
        Kind::Capacity,
        "Antigravity account is leased by the agy CLI",
    )
    .with_code("account_leased")
}

fn missing_project_error() -> ChatError {
    ChatError::new(
        Kind::Auth,
        "Antigravity account has no project; sign in once with the Antigravity CLI",
    )
    .with_code("project_missing")
}
