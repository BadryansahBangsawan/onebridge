//! Gemini Web provider: cookie jar and rotation, `StreamGenerate` JSPB, catalog, quota
//! (PRD §5.6).
//!
//! The provider hides everything Google-specific behind [`Provider`]: the 23-cookie session,
//! the two rotation paths, the `/app` XSRF handshake, the batchexecute RPCs and the cumulative
//! JSPB stream. It never selects another account; a downgrade is reported as `Kind::Quota`
//! with code `model_substitution` so the router applies the per-model cooldown.

pub mod bootstrap;
pub mod catalog;
pub mod client;
pub mod config;
pub mod cookies;
pub mod error;
pub mod grounding;
pub mod request;
pub mod rotate;
pub mod session;
pub mod stream;
pub mod time;
pub mod toolbridge;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicI64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use ob_core::{
    Account, AccountId, ChatError, ChatRequest, CredentialSink, Event, EventSink, EventStream, Job,
    JobSpec, Kind, Level, Model, Provider, Quota,
};
use serde_json::json;
use tokio::time::timeout;
use wreq::Client;

pub use config::GeminiConfig;
pub use cookies::{Credential, Jar, Tokens};
pub use request::parse_model_request;

use crate::{
    bootstrap::{bootstrap, expired},
    catalog::{ModelInfo, fetch_models, fetch_quota},
    client::{Clients, USER_AGENT},
    error::classify_http_status,
    grounding::{GroundedAnswer, GroundingSource},
    session::{SessionCache, SessionSaver},
    stream::events,
    toolbridge::Contract,
};

/// Outward dependencies. `onebridge` wires the store and event bus here.
#[derive(Clone, Default)]
pub struct GeminiDeps {
    pub sink: Option<Arc<dyn CredentialSink>>,
    pub events: Option<Arc<dyn EventSink>>,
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
    rotator: rotate::Rotator,
    sessions: Arc<SessionCache>,
    accounts: Mutex<HashMap<AccountId, Arc<AccountState>>>,
}

struct AccountState {
    account: RwLock<Account>,
    credential: RwLock<Credential>,
    tokens: RwLock<Option<Tokens>>,
    tokens_at: Mutex<Option<Instant>>,
    catalog: RwLock<Option<(Instant, Vec<ModelInfo>)>>,
    next_rotate_due: Mutex<Option<Instant>>,
    req_id: AtomicI64,
}

impl AccountState {
    fn new(account: &Account) -> Result<Self, ChatError> {
        let credential = Credential::from_account(account)?;
        credential.jar.require_core()?;
        Ok(Self {
            account: RwLock::new(account.clone()),
            credential: RwLock::new(credential),
            tokens: RwLock::new(None),
            tokens_at: Mutex::new(None),
            catalog: RwLock::new(None),
            next_rotate_due: Mutex::new(None),
            req_id: AtomicI64::new(100_000),
        })
    }

    /// Replaces the account snapshot when the router saved a new secret (re-import, login) or
    /// changed egress. Cached tokens belong to the old jar and are dropped.
    fn sync(&self, account: &Account) -> Result<(), ChatError> {
        let secret_changed = {
            let stored = self.account.read().unwrap_or_else(|e| e.into_inner());
            stored.secret != account.secret || stored.proxy_url != account.proxy_url
        };
        if !secret_changed {
            *self.account.write().unwrap_or_else(|e| e.into_inner()) = account.clone();
            return Ok(());
        }
        let credential = Credential::from_account(account)?;
        credential.jar.require_core()?;
        *self.account.write().unwrap_or_else(|e| e.into_inner()) = account.clone();
        *self.credential.write().unwrap_or_else(|e| e.into_inner()) = credential;
        *self.tokens.write().unwrap_or_else(|e| e.into_inner()) = None;
        *self.tokens_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.catalog.write().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    fn next_req_id(&self) -> i64 {
        self.req_id.fetch_add(1, Ordering::Relaxed) + 1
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
                rotator: rotate::Rotator::new(),
                sessions: Arc::new(SessionCache::new(session_ttl, session_max_entries)),
                accounts: Mutex::new(HashMap::new()),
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
        let state = Arc::new(AccountState::new(account)?);
        accounts.insert(account.id.clone(), Arc::clone(&state));
        Ok(state)
    }

    async fn persist(&self, account: &AccountId, credential: &Credential) {
        let Some(sink) = &self.inner.sink else {
            return;
        };
        if let Err(error) = sink.save(account, credential.to_secret(), None).await {
            emit(
                &self.inner,
                Level::Warn,
                "credential.save_failed",
                account,
                "rotated gemini cookies could not be saved",
                json!({ "error": error.message }),
            );
        }
    }

    /// Bootstrap tokens for the account's client, reusing a token younger than the TTL.
    async fn tokens(
        &self,
        client: &Client,
        account_id: &AccountId,
        state: &AccountState,
    ) -> Result<Tokens, ChatError> {
        {
            let cached = state.tokens.read().unwrap_or_else(|e| e.into_inner());
            let fetched = *state.tokens_at.lock().unwrap_or_else(|e| e.into_inner());
            if let (Some(tokens), Some(fetched)) = (cached.as_ref(), fetched)
                && fetched.elapsed() < self.inner.config.bootstrap_ttl
            {
                return Ok(tokens.clone());
            }
        }
        let (mut jar, auth_user, bl_override) = {
            let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
            (
                credential.jar.clone(),
                credential.auth_user,
                credential.bl_override.clone(),
            )
        };
        let result = bootstrap(
            client,
            &self.inner.config,
            &mut jar,
            auth_user,
            bl_override.as_deref(),
        )
        .await?;
        let snapshot = {
            let mut credential = state.credential.write().unwrap_or_else(|e| e.into_inner());
            credential.jar = jar;
            if credential.email.is_none() {
                credential.email = result.email;
            }
            credential.tokens = Some(result.tokens.clone());
            *state.tokens.write().unwrap_or_else(|e| e.into_inner()) = Some(result.tokens.clone());
            *state.tokens_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            result.cookies_changed.then(|| credential.clone())
        };
        if let Some(snapshot) = snapshot {
            self.persist(account_id, &snapshot).await;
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
            && (fetched.elapsed() < self.inner.config.catalog_ttl || !models.is_empty())
        {
            return Ok(models.clone());
        }
        let catalog = self.fetch_catalog(client, account, state, tokens).await?;
        Ok(catalog)
    }

    async fn fetch_catalog(
        &self,
        client: &Client,
        account: &Account,
        state: &AccountState,
        tokens: &Tokens,
    ) -> Result<Vec<ModelInfo>, ChatError> {
        let (jar, auth_user) = {
            let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
            (credential.jar.clone(), credential.auth_user)
        };
        let models = match fetch_models(client, &self.inner.config, &jar, tokens, auth_user).await {
            Ok(models) => models,
            Err(error) if error.kind == Kind::Auth => {
                // gsb re-bootstraps once on 1016 before giving up.
                self.invalidate_tokens(state);
                let tokens = self.tokens(client, &account.id, state).await?;
                let (jar, auth_user) = {
                    let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
                    (credential.jar.clone(), credential.auth_user)
                };
                fetch_models(client, &self.inner.config, &jar, &tokens, auth_user).await?
            }
            Err(error) => return Err(error),
        };
        *state.catalog.write().unwrap_or_else(|e| e.into_inner()) =
            Some((Instant::now(), models.clone()));
        Ok(models)
    }

    fn client(&self, account: &Account) -> Result<Client, ChatError> {
        self.inner.clients.get(account.proxy_url.as_deref())
    }
}

impl GeminiProvider {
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
        let (mut stream, grounding) = self.send_turn(account, request, true).await?;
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
        let sources = grounding
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        Ok(GroundedAnswer { answer, sources })
    }

    async fn send_turn(
        &self,
        account: &Account,
        req: ChatRequest,
        temporary: bool,
    ) -> Result<(EventStream, Arc<Mutex<Vec<GroundingSource>>>), ChatError> {
        let state = self.state(account)?;
        let contract = Contract::parse(req.tools.as_deref(), req.tool_choice.as_ref())?;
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
                ChatError::new(
                    Kind::Unsupported,
                    format!(
                        "gemini model {clean_model} is not in the live registry; sync the catalog first"
                    ),
                )
                .with_code("model_not_found")
                .with_status(404)
            })?
        };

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
        let think_level = request::thinking_level(
            req.reasoning_effort.as_deref(),
            inline_think.as_deref(),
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
            let snapshot = {
                let mut credential = state.credential.write().unwrap_or_else(|e| e.into_inner());
                if credential
                    .jar
                    .absorb_set_cookie(&set_cookies, SystemTime::now())
                {
                    Some(credential.clone())
                } else {
                    None
                }
            };
            if let Some(snapshot) = snapshot {
                self.persist(&account.id, &snapshot).await;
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
        );
        Ok((stream, grounding_out))
    }
}

#[async_trait]
impl Provider for GeminiProvider {
    fn id(&self) -> &str {
        "gemini"
    }

    async fn models(&self, account: &Account) -> Result<Vec<Model>, ChatError> {
        let state = self.state(account)?;
        let client = self.client(account)?;
        let tokens = self.tokens(&client, &account.id, &state).await?;
        let catalog = self
            .fetch_catalog(&client, account, &state, &tokens)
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
        let before = jar.header();
        let quota =
            match fetch_quota(&client, &self.inner.config, &mut jar, &tokens, auth_user).await {
                Ok(quota) => quota,
                Err(error) if error.kind == Kind::Auth => {
                    self.invalidate_tokens(&state);
                    let tokens = self.tokens(&client, &account.id, &state).await?;
                    let (next_jar, next_auth_user) = {
                        let credential = state.credential.read().unwrap_or_else(|e| e.into_inner());
                        (credential.jar.clone(), credential.auth_user)
                    };
                    jar = next_jar;
                    fetch_quota(
                        &client,
                        &self.inner.config,
                        &mut jar,
                        &tokens,
                        next_auth_user,
                    )
                    .await?
                }
                Err(error) => return Err(error),
            };
        if jar.header() != before {
            let snapshot = {
                let mut credential = state.credential.write().unwrap_or_else(|e| e.into_inner());
                credential.jar = jar;
                credential.clone()
            };
            self.persist(&account.id, &snapshot).await;
        }
        Ok(quota)
    }

    async fn chat(&self, account: &Account, req: ChatRequest) -> Result<EventStream, ChatError> {
        self.send_turn(account, req, false)
            .await
            .map(|(stream, _)| stream)
    }

    fn jobs(&self) -> Vec<JobSpec> {
        vec![JobSpec {
            name: "gemini_cookie_rotate",
            every: rotate::DEFAULT_ROTATE_INTERVAL,
            timeout: Duration::from_secs(120),
            job: Arc::new(RotateJob {
                inner: Arc::clone(&self.inner),
            }),
        }]
    }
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
            let client = match self.inner.clients.get(account.proxy_url.as_deref()) {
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
            let mut credential = state
                .credential
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let before = credential.jar.header();
            let rotation = self
                .inner
                .rotator
                .rotate(
                    &client,
                    &self.inner.config.rotate_post_url,
                    &self.inner.config.rotate_page_url,
                    account.id.0.as_str(),
                    &mut credential.jar,
                    now,
                )
                .await;
            match rotation {
                Ok(rotation) => {
                    *state
                        .next_rotate_due
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(now + rotation.next_interval);
                    let changed = rotation.rotated || credential.jar.header() != before;
                    if changed {
                        *state.credential.write().unwrap_or_else(|e| e.into_inner()) =
                            credential.clone();
                        let sink = self.inner.sink.clone();
                        if let Some(sink) = sink
                            && let Err(error) =
                                sink.save(&account.id, credential.to_secret(), None).await
                        {
                            emit(
                                &self.inner,
                                Level::Warn,
                                "credential.save_failed",
                                &account.id,
                                &error.message,
                                json!({ "code": error.code }),
                            );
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
