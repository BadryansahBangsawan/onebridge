//! The Antigravity provider: direct Cloud Code path behind `ob_core::Provider` (PRD §5.6).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};

use async_trait::async_trait;
use futures::StreamExt;
use ob_core::{
    Account, AccountId, AccountLease, ChatError, ChatEvent, ChatRequest, CredentialSink,
    EventStream, Kind, Model, Provider, Quota,
    http::{self, HttpOpts},
};
use serde_json::Value;

use crate::{
    config::AntigravityConfig,
    credential::{self, Credential},
    error, login, oauth, onboarding, stream, translate,
};

/// Block a model for this long after a real 404 (PRD §5.6.1; 9router 6 h).
const MODEL_MISS_TTL_MS: i64 = 6 * 60 * 60 * 1000;
/// An empty onboarding answer is cached for this long (9router `projectNoCacheTTL`).
const PROJECT_MISS_TTL_MS: i64 = 10 * 60 * 1000;

pub struct AntigravityProvider {
    pub(crate) config: AntigravityConfig,
    clients: Mutex<HashMap<String, reqwest::Client>>,
    sink: Option<Arc<dyn CredentialSink>>,
    lease: Option<Arc<dyn AccountLease>>,
    refresh_locks: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    /// Last credential obtained by a refresh, so a second request holding the same stale
    /// account snapshot reuses it instead of POSTing the same refresh token again.
    refreshed: Mutex<HashMap<AccountId, Credential>>,
    project_cache: Mutex<HashMap<AccountId, (String, Instant, bool)>>,
    model_misses: Mutex<HashMap<(AccountId, String), i64>>,
    pub(crate) login: login::LoginStore,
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
            refresh_locks: Mutex::new(HashMap::new()),
            refreshed: Mutex::new(HashMap::new()),
            project_cache: Mutex::new(HashMap::new()),
            model_misses: Mutex::new(HashMap::new()),
            login: Default::default(),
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

    pub fn config(&self) -> &AntigravityConfig {
        &self.config
    }

    fn is_leased(&self, account: &Account) -> bool {
        self.lease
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
                "Antigravity direct egress is only allowed on the Mac",
            )
            .with_code("egress_required"));
        }
        let key = if chosen == "direct" {
            String::new()
        } else {
            chosen.clone()
        };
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
        self.clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key, client.clone());
        Ok(client)
    }

    fn account_lock(&self, id: &AccountId) -> Arc<tokio::sync::Mutex<()>> {
        self.refresh_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(id.clone())
            .or_default()
            .clone()
    }

    /// Single-flight refresh: one POST per account, saved through the credential sink.
    async fn refresh(
        &self,
        account: &Account,
        current: &Credential,
        client: &reqwest::Client,
        force: bool,
    ) -> Result<Credential, ChatError> {
        let lock = self.account_lock(&account.id);
        let _guard = lock.lock().await;
        // A request that waited on the lock holds the same stale snapshot; the refresh it
        // was about to repeat already happened. A forced refresh (reactive 401) must not
        // hand back the token upstream just rejected.
        if !force
            && let Some(cached) = self
                .refreshed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&account.id)
                .cloned()
            && cached.access_token != current.access_token
            && !cached.needs_refresh(credential::now_ms())
        {
            return Ok(cached);
        }
        let fresh = match oauth::refresh(client, &self.config, current).await {
            Ok(fresh) => fresh,
            Err(error) => return Err(error),
        };
        self.refreshed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(account.id.clone(), fresh.clone());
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
        Ok(fresh)
    }

    async fn access_token(
        &self,
        account: &Account,
        credential: &Credential,
        client: &reqwest::Client,
        force: bool,
    ) -> Result<String, ChatError> {
        if force || credential.needs_refresh(credential::now_ms()) {
            if credential.can_refresh() {
                return Ok(self
                    .refresh(account, credential, client, force)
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

    /// The credential a request should use now: an expired snapshot is refreshed before the
    /// project lookup, so the onboarding RPC and the chat request carry the same new token.
    async fn fresh_credential(
        &self,
        account: &Account,
        client: &reqwest::Client,
    ) -> Result<Credential, ChatError> {
        let credential = Credential::from_account(account)?;
        if credential.needs_refresh(credential::now_ms()) && credential.can_refresh() {
            self.refresh(account, &credential, client, false).await
        } else {
            Ok(credential)
        }
    }

    /// Project id from meta, or `loadCodeAssist`/`onboardUser`. An empty answer is cached for
    /// 10 minutes so retries do not hammer Google's onboarding RPCs.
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
        let now = Instant::now();
        if let Some((cached, at, missing)) = self
            .project_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&account.id)
            .cloned()
        {
            let fresh = (at.elapsed().as_millis() as i64) < PROJECT_MISS_TTL_MS;
            if missing && fresh {
                return Err(missing_project_error());
            }
            if !missing {
                return Ok(cached);
            }
        }
        let outcome = onboarding::fetch_project(
            client,
            &self.config,
            &credential.access_token,
            None,
            self.config.onboard_delay_ms,
        )
        .await?;
        if outcome.missing {
            self.project_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(account.id.clone(), (String::new(), now, true));
            return Err(missing_project_error());
        }
        self.project_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(account.id.clone(), (outcome.project_id.clone(), now, false));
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

    fn chat_url(&self, stream: bool) -> String {
        if stream {
            format!(
                "{}/v1internal:streamGenerateContent?alt=sse",
                self.config.chat_base
            )
        } else {
            format!("{}/v1internal:generateContent", self.config.chat_base)
        }
    }

    fn request_headers(
        &self,
        request: reqwest::RequestBuilder,
        token: &str,
        stream: bool,
    ) -> reqwest::RequestBuilder {
        request
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::USER_AGENT, self.config.user_agent())
            .header("X-Client-Name", "antigravity")
            .header("X-Client-Version", &self.config.version)
            .header(
                reqwest::header::ACCEPT,
                if stream {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            )
    }

    /// Sends one chat body and returns the 200 response, applying the three upstream retries:
    /// bare 429 (fold the system instruction), thought signature (replace then strip), and a
    /// reactive token refresh on 401.
    async fn send_chat(
        &self,
        account: &Account,
        credential: &Credential,
        client: &reqwest::Client,
        body: &Value,
        stream: bool,
    ) -> Result<reqwest::Response, ChatError> {
        let mut token = self
            .access_token(account, credential, client, false)
            .await?;
        let mut current = body.clone();
        let mut refreshed = false;
        let mut folded = false;
        let mut signature_retried = false;
        loop {
            let request = self
                .request_headers(
                    client.post(self.chat_url(stream)).json(&current),
                    &token,
                    stream,
                )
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
                token = self.access_token(account, credential, client, true).await?;
                continue;
            }
            if error::is_bare_resource_exhausted(status, &bytes)
                && !folded
                && let Some(folded_body) = translate::fold_system_instruction(&current)
            {
                folded = true;
                current = folded_body;
                continue;
            }
            if error::is_thought_signature_error(status, &bytes) && !signature_retried {
                signature_retried = true;
                let replaced = translate::replace_thought_signatures(&current);
                let request = self
                    .request_headers(
                        client.post(self.chat_url(stream)).json(&replaced),
                        &token,
                        stream,
                    )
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
        if self.is_leased(account) {
            return Err(leased_error());
        }
        let client = self.client_for(account.proxy_url.as_deref())?;
        let credential = self.fresh_credential(account, &client).await?;
        let token = credential.access_token.clone();
        let project = self.project(account, &credential, &client).await?;
        let available =
            crate::catalog::fetch_available(&client, &self.config, &token, &project).await?;
        Ok(available
            .models
            .into_iter()
            .filter(|model| !self.blocked(account, &model.id))
            .collect())
    }

    async fn chat(&self, account: &Account, req: ChatRequest) -> Result<EventStream, ChatError> {
        if self.is_leased(account) {
            return Err(leased_error());
        }
        let client = self.client_for(account.proxy_url.as_deref())?;
        let credential = self.fresh_credential(account, &client).await?;
        let project = self.project(account, &credential, &client).await?;
        let upstream_model = translate::upstream_model(&req.model, req.reasoning_effort.as_deref());
        if self.blocked(account, &upstream_model) {
            return Err(ChatError::new(
                Kind::BadRequest,
                format!("Antigravity does not serve {upstream_model} for this account"),
            )
            .with_code("model_not_found")
            .with_status(404));
        }
        let built = translate::build(&req, &upstream_model, &project, credential::now_ms());
        let wants_stream = req
            .extra
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let response = match self
            .send_chat(account, &credential, &client, &built.body, wants_stream)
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

        if wants_stream {
            let raw = Box::pin(
                response
                    .bytes_stream()
                    .map(|chunk| chunk.map_err(http::from_reqwest_error)),
            );
            let bytes = http::with_idle_timeout(raw, self.config.http.idle_timeout);
            return Ok(Box::pin(stream::pump(
                bytes,
                upstream_model,
                built.tool_names,
            )));
        }

        let text = tokio::time::timeout(self.config.http.idle_timeout, response.text())
            .await
            .map_err(|_| ChatError::new(Kind::Upstream, "Antigravity answer body timed out"))?
            .map_err(http::from_reqwest_error)?;
        let mut value: Value = serde_json::from_str(&text)
            .map_err(|_| ChatError::new(Kind::Upstream, "Antigravity answer is not JSON"))?;
        if let Some(inner) = value.get("response").cloned() {
            value = inner;
        }
        if value.get("error").is_some() {
            let status = value
                .pointer("/error/code")
                .and_then(Value::as_u64)
                .unwrap_or(500) as u16;
            return Err(error::from_upstream(status, text.as_bytes()));
        }
        let mut events = vec![ChatEvent::Start {
            served_model: upstream_model,
        }];
        events.extend(stream::events_from_response(&value, &built.tool_names));
        if !events
            .iter()
            .any(|event| matches!(event, ChatEvent::Done(_)))
        {
            return Err(ChatError::new(
                Kind::Upstream,
                "Antigravity answered without a candidate",
            ));
        }
        Ok(stream::from_events(events))
    }

    async fn quota(&self, account: &Account) -> Result<Quota, ChatError> {
        if self.is_leased(account) {
            return Err(leased_error());
        }
        let client = self.client_for(account.proxy_url.as_deref())?;
        let credential = self.fresh_credential(account, &client).await?;
        let token = credential.access_token.clone();
        let project = self.project(account, &credential, &client).await?;
        let available =
            crate::catalog::fetch_available(&client, &self.config, &token, &project).await?;
        Ok(crate::catalog::quota_from(available))
    }

    fn login(&self) -> Option<&dyn ob_core::provider::Loginer> {
        Some(self)
    }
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
