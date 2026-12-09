//! `FreepiProvider`: one instance for every FreePi account (PRD §5.6 decision 16).
//!
//! Per-account mutable state is keyed by [`AccountId`] and never crosses accounts: the
//! in-flight gate, the session reset mutex, the ad throttle, and the cached `x-session-id`.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use ob_core::{
    Account, AccountId, ChatError, ChatRequest, CredentialSink, EventStream, JobSpec, Kind, Model,
    Provider, Quota, QuotaBucket,
    http::{HttpOpts, send_with_header_timeout},
    provider::Loginer,
};
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::{
    ads::AdState, config::FreepiConfig, error, login::LoginStore, meta, version::VersionCache,
};

pub(crate) struct ResetState {
    pub(crate) lock: tokio::sync::Mutex<()>,
    pub(crate) last_success: StdMutex<Option<Instant>>,
}

impl Default for ResetState {
    fn default() -> Self {
        Self {
            lock: tokio::sync::Mutex::new(()),
            last_success: StdMutex::new(None),
        }
    }
}

pub(crate) struct Inner {
    pub(crate) cfg: FreepiConfig,
    pub(crate) sink: Arc<dyn CredentialSink>,
    pub(crate) version: Arc<VersionCache>,
    pub(crate) login: LoginStore,
    pub(crate) ads: StdMutex<HashMap<AccountId, AdState>>,
    default_client: reqwest::Client,
    clients: StdMutex<HashMap<String, reqwest::Client>>,
    gates: StdMutex<HashMap<AccountId, (usize, Arc<Semaphore>)>>,
    /// Live copy of `FreepiConfig::auto_ad`; the dashboard may change it at runtime.
    auto_ad: std::sync::atomic::AtomicBool,
    resets: StdMutex<HashMap<AccountId, Arc<ResetState>>>,
    sessions: StdMutex<HashMap<AccountId, String>>,
    /// One lock per account, so a cold `session_id` save for one account never queues another
    /// account's chat behind it.
    session_locks: StdMutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
}

/// The FreePi provider. Cloning is cheap; every clone shares the same state.
#[derive(Clone)]
pub struct FreepiProvider {
    pub(crate) inner: Arc<Inner>,
}

impl FreepiProvider {
    pub fn new(sink: Arc<dyn CredentialSink>, config: FreepiConfig) -> Result<Self, ChatError> {
        let default_client = ob_core::http::client(&config.http).map_err(|error| {
            ChatError::new(
                Kind::BadRequest,
                format!("freepi HTTP client could not be built: {error}"),
            )
            .with_code("bad_http_config")
        })?;
        let version = Arc::new(VersionCache::new(
            default_client.clone(),
            config.base_url.clone(),
            config.client_version_ttl,
            config.fallback_client_version.clone(),
            config.http.header_timeout,
            config.http.idle_timeout,
        ));
        Ok(Self {
            inner: Arc::new(Inner {
                auto_ad: std::sync::atomic::AtomicBool::new(config.auto_ad),
                cfg: config,
                sink,
                version,
                login: LoginStore::default(),
                ads: StdMutex::new(HashMap::new()),
                default_client,
                clients: StdMutex::new(HashMap::new()),
                gates: StdMutex::new(HashMap::new()),
                resets: StdMutex::new(HashMap::new()),
                sessions: StdMutex::new(HashMap::new()),
                session_locks: StdMutex::new(HashMap::new()),
            }),
        })
    }
}

impl Inner {
    /// A pooled client for this account's egress. An invalid proxy never falls back to direct.
    pub(crate) fn client_for(&self, acc: &Account) -> Result<reqwest::Client, ChatError> {
        self.client_for_proxy(acc.proxy_url.as_deref())
    }

    pub(crate) fn client_for_proxy(
        &self,
        proxy: Option<&str>,
    ) -> Result<reqwest::Client, ChatError> {
        let Some(account_proxy) = proxy else {
            return Ok(self.default_client.clone());
        };
        let proxy = ob_core::http::proxy_from_account(Some(account_proxy));
        let key = ob_core::http::cache_key(proxy);
        if let Some(client) = self
            .clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&key)
            .cloned()
        {
            return Ok(client);
        }
        let options = HttpOpts {
            proxy: proxy.map(str::to_string),
            ..self.cfg.http.clone()
        };
        let client = ob_core::http::client(&options).map_err(|_| {
            // The proxy URL can carry credentials; never put it in an error or a log line.
            // A per-account egress failure is the account's, not the client's: the router
            // may fail over to a healthy sibling (PRD §5.5, §5.6.1).
            ChatError::new(Kind::Upstream, "freepi proxy URL is invalid").with_code("bad_proxy")
        })?;
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ob_core::http::prune_stale_clients(&mut clients);
        clients.insert(key, client.clone());
        Ok(client)
    }

    /// The account's stable `x-session-id`. Missing from meta means a new UUID is generated
    /// once and saved through the credential sink; it is never random per request.
    pub(crate) async fn session_id(&self, acc: &Account) -> Result<String, ChatError> {
        if let Some(session) = self.cached_session(acc) {
            return Ok(session);
        }
        let lock = self
            .session_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(acc.id.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let _ensure = lock.lock().await;
        if let Some(session) = self.cached_session(acc) {
            return Ok(session);
        }
        if let Some(session) = meta::session_id(&acc.meta) {
            let session = session.to_string();
            self.remember_session(acc, &session);
            return Ok(session);
        }

        let session = uuid::Uuid::new_v4().to_string();
        self.sink
            .save(
                &acc.id,
                acc.secret.clone(),
                Some(json!({ "session_id": session })),
            )
            .await
            .map_err(|error| {
                ChatError::new(
                    Kind::Upstream,
                    format!("could not persist the freepi session id: {error}"),
                )
                .with_code("session_save_failed")
            })?;
        self.remember_session(acc, &session);
        Ok(session)
    }

    fn cached_session(&self, acc: &Account) -> Option<String> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&acc.id)
            .cloned()
    }

    fn remember_session(&self, acc: &Account, session: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(acc.id.clone(), session.to_string());
    }

    pub(crate) fn effective_auto_ad(&self, acc: &Account) -> bool {
        self.auto_ad() && meta::auto_ad(&acc.meta)
    }

    /// Reports one ad impression for an account outside a chat attempt: the 10-minute ad job
    /// (PRD §5.10). The provider-wide toggle and the per-account switch both apply.
    async fn report_scheduled_ad(&self, acc: &Account) -> bool {
        if !self.effective_auto_ad(acc) {
            return false;
        }
        let turn_id = uuid::Uuid::new_v4().to_string();
        self.report_ad(acc, &turn_id, None).await
    }

    /// The provider-wide ad toggle as currently applied (the dashboard can flip it live).
    fn auto_ad(&self) -> bool {
        self.auto_ad.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Turns ad reporting on or off without rebuilding the provider (PRD §5.10).
    fn set_auto_ad(&self, enabled: bool) {
        self.auto_ad
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// `POST /session/reset`, coalesced: concurrent 409s on one account share one reset.
    pub(crate) async fn reset_session(&self, acc: &Account) -> bool {
        let state = self
            .resets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(acc.id.clone())
            .or_insert_with(|| Arc::new(ResetState::default()))
            .clone();
        let _single_flight = state.lock.lock().await;
        {
            let last = state
                .last_success
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if last.is_some_and(|at| at.elapsed() < Duration::from_secs(5)) {
                return true;
            }
        }

        let Some(token) = acc.secret.expose_str().filter(|token| !token.is_empty()) else {
            return false;
        };
        let Ok(client) = self.client_for(acc) else {
            return false;
        };
        let Ok(request) = client
            .post(format!(
                "{}/session/reset",
                self.cfg.base_url.trim_end_matches('/')
            ))
            .bearer_auth(token)
            .build()
        else {
            return false;
        };
        match send_with_header_timeout(
            &client,
            request,
            Duration::from_secs(5).min(self.cfg.http.header_timeout),
        )
        .await
        {
            Ok(response) if response.status().is_success() => {
                *state
                    .last_success
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Instant::now());
                true
            }
            _ => false,
        }
    }

    fn gate(&self, acc: &Account) -> Option<Arc<Semaphore>> {
        let limit = meta::max_inflight(&acc.meta)
            .unwrap_or(self.cfg.max_inflight)
            .min(1024);
        if limit == 0 {
            return None;
        }
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = gates
            .entry(acc.id.clone())
            .or_insert_with(|| (limit, Arc::new(Semaphore::new(limit))));
        if entry.0 != limit {
            *entry = (limit, Arc::new(Semaphore::new(limit)));
        }
        Some(Arc::clone(&entry.1))
    }

    /// The per-account in-flight gate. A timeout is the PRD's `queue_wait` 429.
    pub(crate) async fn acquire(
        &self,
        acc: &Account,
    ) -> Result<Option<OwnedSemaphorePermit>, ChatError> {
        let Some(gate) = self.gate(acc) else {
            return Ok(None);
        };
        match tokio::time::timeout(self.cfg.queue_wait, gate.acquire_owned()).await {
            Ok(Ok(permit)) => Ok(Some(permit)),
            _ => Err(ChatError::new(
                Kind::RateLimit,
                "another request is still using this FreePi account; the bridge waited and gave up",
            )
            .with_code("queue_wait")
            .with_retry_after(Duration::from_secs(5))),
        }
    }

    pub(crate) async fn quota(&self, acc: &Account) -> Result<Quota, ChatError> {
        let client = self.client_for(acc)?;
        let token = acc
            .secret
            .expose_str()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                ChatError::new(Kind::Auth, "freepi account has no token").with_code("missing_token")
            })?;
        let request = client
            .get(format!(
                "{}/me/stats",
                self.cfg.base_url.trim_end_matches('/')
            ))
            .bearer_auth(token)
            .build()
            .map_err(|error| {
                ChatError::new(
                    Kind::Upstream,
                    format!("could not build the freepi quota request: {error}"),
                )
            })?;
        let response =
            send_with_header_timeout(&client, request, self.cfg.http.header_timeout).await?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        if !response.status().is_success() {
            let raw = crate::chat::read_limited(response, 256 * 1024, self.cfg.http.idle_timeout)
                .await
                .unwrap_or_default();
            return Err(error::map_upstream(status, &headers, &raw, error::now_ms()));
        }
        let raw =
            crate::chat::read_limited(response, 256 * 1024, self.cfg.http.idle_timeout).await?;
        let value: Value = serde_json::from_slice(&raw).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("freepi /me/stats returned malformed JSON: {error}"),
            )
            .with_code("malformed_response")
        })?;
        if let Some(patch) = stats_meta_patch(&value, &acc.meta)
            && let Err(error) = self
                .sink
                .save(&acc.id, acc.secret.clone(), Some(patch))
                .await
        {
            tracing::warn!(
                provider = "freepi",
                account = %acc.id.0,
                "saving freepi quota metadata failed: {error}"
            );
        }
        Ok(quota_from(&value, error::now_ms()))
    }
}

fn stats_meta_patch(stats: &Value, current_meta: &Value) -> Option<Value> {
    let mut patch = serde_json::Map::new();
    for field in ["tier", "lane", "refill_at"] {
        if let Some(value) = stats.get(field).and_then(Value::as_str) {
            let candidate = json!(value);
            if current_meta.get(field) != Some(&candidate) {
                patch.insert(field.to_string(), candidate);
            }
        }
    }
    for field in [
        "credit_credits",
        "remaining_credits_today",
        "allowance_credits",
    ] {
        if let Some(value) = stats.get(field).filter(|value| value.is_number())
            && current_meta.get(field) != Some(value)
        {
            patch.insert(field.to_string(), value.clone());
        }
    }
    (!patch.is_empty()).then_some(Value::Object(patch))
}

fn quota_from(value: &Value, now_ms: i64) -> Quota {
    let mut buckets = Vec::new();
    let number = |field: &str| match value.get(field) {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    };

    if let (Some(spent), Some(cap)) = (number("spent_usd_today"), number("cap_usd_today"))
        && cap > 0.0
    {
        {
            buckets.push(QuotaBucket {
                bucket: "day".to_string(),
                group: None,
                remaining: (1.0 - spent / cap).clamp(0.0, 1.0),
                total: Some(cap),
                reset_at_ms: Some(error::next_utc_midnight_ms(now_ms)),
                synthetic: false,
            });
        }
    }

    let refill_at = value.get("refill_at").and_then(error::parse_timestamp_ms);
    match (
        number("remaining_credits_today"),
        number("allowance_credits"),
    ) {
        (Some(remaining), Some(total)) if total > 0.0 => {
            buckets.push(QuotaBucket {
                bucket: "credits".to_string(),
                group: None,
                remaining: (remaining / total).clamp(0.0, 1.0),
                total: Some(total),
                reset_at_ms: refill_at,
                synthetic: false,
            });
        }
        _ => {
            if let Some(total) = number("credit_credits") {
                buckets.push(QuotaBucket {
                    bucket: "credits".to_string(),
                    group: None,
                    remaining: if total > 0.0 { 1.0 } else { 0.0 },
                    total: Some(total),
                    reset_at_ms: refill_at,
                    synthetic: false,
                });
            }
        }
    }
    Quota { buckets }
}

#[async_trait]
impl Provider for FreepiProvider {
    fn id(&self) -> &str {
        "freepi"
    }

    async fn scheduled_account_task(&self, acc: &Account) -> bool {
        self.inner.report_scheduled_ad(acc).await
    }

    fn apply_settings(&self, settings: &serde_json::Value) {
        if let Some(enabled) = settings.get("auto_ad").and_then(serde_json::Value::as_bool) {
            self.inner.set_auto_ad(enabled);
        }
    }

    async fn models(&self, acc: &Account) -> Result<Vec<Model>, ChatError> {
        let token = acc.secret.expose_str().filter(|token| !token.is_empty());
        let catalog = self.inner.version.ensure(token).await?;
        let credits = meta::has_credits(&acc.meta);
        Ok(catalog
            .models
            .into_iter()
            .filter(|model| credits || !requires_credits(model))
            .collect())
    }

    async fn check_credential(&self, acc: &Account) -> Result<(), ChatError> {
        let token = acc
            .secret
            .expose_str()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                ChatError::new(ob_core::Kind::Auth, "FreePi account has no token")
                    .with_code("missing_token")
            })?;
        self.verify_token(token, acc.proxy_url.as_deref()).await
    }

    async fn chat(&self, acc: &Account, request: ChatRequest) -> Result<EventStream, ChatError> {
        self.inner.start_chat(acc, request).await
    }

    async fn quota(&self, acc: &Account) -> Result<Quota, ChatError> {
        self.inner.quota(acc).await
    }

    fn login(&self) -> Option<&dyn Loginer> {
        Some(self)
    }

    fn jobs(&self) -> Vec<JobSpec> {
        // The reactive ad flow covers the request path. The scheduled "report for recently
        // used accounts" job needs the account list, which lives in the router snapshot.
        Vec::new()
    }
}

fn requires_credits(model: &Model) -> bool {
    model
        .caps
        .flags
        .get("requires_credits")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}
