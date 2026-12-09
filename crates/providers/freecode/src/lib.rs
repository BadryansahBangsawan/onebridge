//! freecode provider: device-code OAuth, DPoP ES256, Anthropic ⇄ OpenAI
//! translation (PRD §5.6, §5.6.1).
//!
//! Everything upstream-specific lives behind [`ob_core::Provider`]: the token
//! lifecycle, the signed requests, the model catalogue and the two stream
//! formats. The router never sees a DPoP proof or an Anthropic block.

mod catalog;
mod cred;
mod dpop;
mod identity;
mod login;
mod translate;

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use futures::stream::{self, Stream, StreamExt};
use ob_core::{
    Account, AccountId, ChatError, ChatEvent, ChatRequest, CredentialSink, EventStream, Kind,
    Model, Provider, Quota,
};
use reqwest::{Client, Response};
use serde_json::Value;

use catalog::Catalog;
use cred::{Credential, TokenResponse, unix_now};
use dpop::NonceCache;

pub use catalog::{LEGACY_MODEL_ID, LEGACY_MODEL_UPSTREAM};
pub use cred::Credential as FreecodeCredential;

const DEFAULT_VERSION: &str = "0.1.0-rc.1944";
const DEFAULT_AUTH_URL: &str = "https://auth.freecode.sh";
const DEFAULT_API_URL: &str = "https://api.freecode.sh";
const DEVICE_CODE_PATH: &str = "/api/auth/device/code";
const TOKEN_PATH: &str = "/api/auth/oauth2/token";
const MESSAGES_PATH: &str = "/api/workspace/inference/v1/messages";
const MODELS_PATH: &str = "/api/workspace/funded-models";
const SCOPE: &str = "openid profile email offline_access freecode:inference";
/// Bounds buffered upstream responses (matching `freecode-bridge`'s `maxUpstreamResponseBytes`).
pub(crate) const MAX_BUFFERED_BODY_BYTES: usize = 8 << 20;
/// Bounds error and nonce-challenge bodies so a broken upstream cannot exhaust memory.
pub(crate) const MAX_ERROR_BODY_BYTES: usize = 1 << 20;

/// Provider configuration. Timeouts and the optional default egress come from
/// the app; the per-account `proxy_url` wins over `http.proxy`.
#[derive(Clone, Debug)]
pub struct FreecodeConfig {
    pub auth_url: String,
    pub api_url: String,
    pub http: ob_core::http::HttpOpts,
    pub client_version: String,
}

impl Default for FreecodeConfig {
    fn default() -> Self {
        Self {
            auth_url: DEFAULT_AUTH_URL.to_string(),
            api_url: DEFAULT_API_URL.to_string(),
            http: ob_core::http::HttpOpts::default(),
            client_version: DEFAULT_VERSION.to_string(),
        }
    }
}

impl FreecodeConfig {
    fn trimmed(mut self) -> Self {
        self.auth_url = self.auth_url.trim_end_matches('/').to_string();
        self.api_url = self.api_url.trim_end_matches('/').to_string();
        self
    }
}

/// How many rotated-out refresh tokens a gate remembers. A stale router snapshot is
/// always only one or two rotations behind, so a short history is enough.
const RETIRED_REFRESH_TOKENS: usize = 8;

/// One account's token state. The credential lives here between requests so a
/// rotated refresh token is never spent twice by two concurrent requests.
struct Gate {
    credential: std::sync::RwLock<Credential>,
    refresh: tokio::sync::Mutex<()>,
    /// Refresh tokens this gate already rotated away from. A router snapshot carrying
    /// one of them is stale after a refresh, not a new login, and must not replace the
    /// gate. Taken before the credential lock, as `store` does.
    retired: Mutex<VecDeque<String>>,
}

impl Gate {
    fn new(credential: Credential) -> Self {
        Self {
            credential: std::sync::RwLock::new(credential),
            refresh: tokio::sync::Mutex::new(()),
            retired: Mutex::new(VecDeque::new()),
        }
    }

    fn current(&self) -> Credential {
        read(&self.credential).clone()
    }

    /// Whether `refresh_token` is this gate's current or an already rotated one.
    fn knows(&self, refresh_token: &str) -> bool {
        let retired = lock(&self.retired);
        self.current().refresh_token == refresh_token
            || retired.iter().any(|token| token == refresh_token)
    }

    fn store(&self, credential: Credential) {
        let mut retired = lock(&self.retired);
        if let Ok(mut current) = self.credential.write() {
            if current.refresh_token != credential.refresh_token {
                retired.push_back(current.refresh_token.clone());
                while retired.len() > RETIRED_REFRESH_TOKENS {
                    retired.pop_front();
                }
            }
            *current = credential;
        }
    }
}

/// The DPoP binding of one upstream call. OAuth exchanges carry no token.
pub(crate) struct Signed<'a> {
    pub(crate) jwk: &'a str,
    pub(crate) token: Option<&'a str>,
    pub(crate) proxy: Option<&'a str>,
}

/// Response returned by [`FreecodeProvider::send`]. Usually a live streaming
/// [`reqwest::Response`], or already buffered when a `400` + `dpop-nonce` body
/// had to be inspected and turned out not to be a `use_dpop_nonce` challenge.
pub(crate) enum UpstreamResponse {
    Stream(Response),
    Buffered {
        status: reqwest::StatusCode,
        headers: reqwest::header::HeaderMap,
        body: bytes::Bytes,
    },
}

impl UpstreamResponse {
    pub(crate) fn status(&self) -> reqwest::StatusCode {
        match self {
            Self::Stream(response) => response.status(),
            Self::Buffered { status, .. } => *status,
        }
    }

    pub(crate) fn headers(&self) -> &reqwest::header::HeaderMap {
        match self {
            Self::Stream(response) => response.headers(),
            Self::Buffered { headers, .. } => headers,
        }
    }

    pub(crate) async fn bytes_bounded(
        self,
        limit: usize,
        idle: Duration,
    ) -> Result<bytes::Bytes, ChatError> {
        match self {
            Self::Stream(response) => read_body_bounded(response, limit, idle).await,
            Self::Buffered { body, .. } => {
                if body.len() > limit {
                    Ok(body.slice(..limit))
                } else {
                    Ok(body)
                }
            }
        }
    }

    fn into_response(self) -> Option<Response> {
        match self {
            Self::Stream(response) => Some(response),
            Self::Buffered { .. } => None,
        }
    }
}

/// Reads at most `limit` bytes from `response`, failing when the upstream stays
/// silent for longer than `idle`. The caller may hold a refresh lock or a router
/// permit, so a stalled body must never wait forever.
pub(crate) async fn read_body_bounded(
    response: Response,
    limit: usize,
    idle: Duration,
) -> Result<bytes::Bytes, ChatError> {
    let mut stream = Box::pin(ob_core::http::with_idle_timeout(
        response.bytes_stream(),
        idle,
    ));
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        let remaining = limit.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= limit {
            break;
        }
    }
    Ok(bytes::Bytes::from(buf))
}

/// Method, target and body of one upstream call, separate from its auth so a
/// 401 retry can reuse it unchanged.
#[derive(Clone)]
pub(crate) struct RequestSpec {
    pub(crate) method: reqwest::Method,
    pub(crate) url: String,
    pub(crate) body: Option<Vec<u8>>,
    pub(crate) content_type: Option<&'static str>,
}

pub struct FreecodeProvider {
    cfg: FreecodeConfig,
    sink: Arc<dyn CredentialSink>,
    clients: Mutex<HashMap<String, Client>>,
    gates: Mutex<HashMap<AccountId, Arc<Gate>>>,
    nonces: NonceCache,
    catalog: Catalog,
    attempts: Arc<login::Attempts>,
}

impl FreecodeProvider {
    pub fn new(cfg: FreecodeConfig, sink: Arc<dyn CredentialSink>) -> Self {
        Self {
            cfg: cfg.trimmed(),
            sink,
            clients: Mutex::new(HashMap::new()),
            gates: Mutex::new(HashMap::new()),
            nonces: NonceCache::new(),
            catalog: Catalog::new(),
            attempts: Arc::new(login::Attempts::default()),
        }
    }

    /// The account's gate, reseeded when the stored credential was replaced
    /// (a re-login or an import) so a stale token is never reused. A snapshot still
    /// carrying a rotated-out refresh token is stale, not a replacement: the gate is
    /// newer than the router snapshot that has not been swapped yet.
    fn gate(&self, acc: &Account) -> Result<Arc<Gate>, ChatError> {
        let credential = Credential::parse(&acc.secret)?;
        let mut gates = lock(&self.gates);
        if let Some(gate) = gates.get(&acc.id)
            && gate.knows(&credential.refresh_token)
        {
            return Ok(Arc::clone(gate));
        }
        let gate = Arc::new(Gate::new(credential));
        gates.insert(acc.id.clone(), Arc::clone(&gate));
        Ok(gate)
    }

    fn client(&self, proxy: Option<&str>) -> Result<Client, ChatError> {
        // `direct` clears the provider-wide proxy; a missing value still uses it.
        let proxy = if proxy == Some("direct") {
            None
        } else {
            proxy
                .map(str::to_string)
                .or_else(|| self.cfg.http.proxy.clone())
        };
        let key = ob_core::http::cache_key(proxy.as_deref());
        if let Some(client) = lock(&self.clients).get(&key) {
            return Ok(client.clone());
        }
        let mut opts = self.cfg.http.clone();
        opts.proxy = proxy;
        let client = ob_core::http::client(&opts)
            .map_err(|error| ChatError::new(Kind::Upstream, format!("http client: {error}")))?;
        let mut clients = lock(&self.clients);
        ob_core::http::prune_stale_clients(&mut clients);
        clients.insert(key, client.clone());
        Ok(client)
    }

    async fn headers(&self, acc: &Account) -> Vec<(String, String)> {
        let installation = identity::installation_from_meta(&acc.meta)
            .unwrap_or_else(|| identity::derived_installation(&acc.id.0));
        let machine = match acc
            .meta
            .get("machine_identity")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        {
            Some(value) => Some(value.to_string()),
            None => identity::machine_identity().await,
        };
        identity::headers(&self.cfg.client_version, &installation, machine.as_deref())
    }

    /// Sends one DPoP-signed request, retrying once when the server challenges
    /// the proof with a fresh nonce (either `400` + `dpop-nonce` with
    /// `use_dpop_nonce` in the body, or RFC 9449 `401` + `dpop-nonce` with
    /// `use_dpop_nonce` in `www-authenticate`). Non-nonce responses are handed
    /// back intact so callers retain status, headers and body.
    async fn send(
        &self,
        headers: &[(String, String)],
        spec: RequestSpec,
        signed: Signed<'_>,
    ) -> Result<UpstreamResponse, ChatError> {
        let client = self.client(signed.proxy)?;
        let mut last_nonce_status: Option<u16> = None;
        for _attempt in 0..2 {
            let nonce = self.nonces.get(&spec.url);
            let proof = dpop::proof(
                signed.jwk,
                spec.method.as_str(),
                &spec.url,
                signed.token,
                nonce.as_deref(),
            )?;
            let mut request = client
                .request(spec.method.clone(), &spec.url)
                .header("accept", "application/json")
                .header("dpop", proof);
            if let Some(content_type) = spec.content_type {
                request = request.header("content-type", content_type);
            }
            if let Some(token) = signed.token {
                request = request.header("authorization", format!("DPoP {token}"));
            }
            for (name, value) in headers {
                request = request.header(name, value);
            }
            if let Some(body) = spec.body.clone() {
                request = request.body(body);
            }
            let request = request.build().map_err(|error| {
                ChatError::new(Kind::Upstream, format!("build upstream request: {error}"))
            })?;
            let response = ob_core::http::send_with_header_timeout(
                &client,
                request,
                self.cfg.http.header_timeout,
            )
            .await?;
            let has_nonce = if let Some(next) = response
                .headers()
                .get("dpop-nonce")
                .and_then(|value| value.to_str().ok())
                .filter(|value| !value.is_empty())
            {
                self.nonces.set(&spec.url, next);
                true
            } else {
                false
            };
            if has_nonce {
                let status = response.status();
                if status == reqwest::StatusCode::UNAUTHORIZED {
                    let is_nonce_challenge = response
                        .headers()
                        .get_all(reqwest::header::WWW_AUTHENTICATE)
                        .iter()
                        .filter_map(|value| value.to_str().ok())
                        .any(|value| value.contains("use_dpop_nonce"));
                    if is_nonce_challenge {
                        last_nonce_status = Some(status.as_u16());
                        drop(response);
                        continue;
                    }
                } else if status == reqwest::StatusCode::BAD_REQUEST {
                    let headers = response.headers().clone();
                    let body = read_body_bounded(
                        response,
                        MAX_ERROR_BODY_BYTES,
                        self.cfg.http.idle_timeout,
                    )
                    .await?;
                    if String::from_utf8_lossy(&body).contains("use_dpop_nonce") {
                        last_nonce_status = Some(status.as_u16());
                        continue;
                    }
                    return Ok(UpstreamResponse::Buffered {
                        status,
                        headers,
                        body,
                    });
                }
            }
            return Ok(UpstreamResponse::Stream(response));
        }
        let mut error = ChatError::new(Kind::Upstream, "upstream kept rejecting the DPoP nonce")
            .with_code("use_dpop_nonce");
        if let Some(status) = last_nonce_status {
            error = error.with_status(status);
        }
        Err(error)
    }

    /// Authenticated call with the single reactive 401 refresh. The refresh is
    /// keyed on the rejected access token, so concurrent 401s share one exchange.
    async fn send_authenticated(
        &self,
        acc: &Account,
        gate: &Gate,
        spec: RequestSpec,
        extra: &[(&str, String)],
    ) -> Result<UpstreamResponse, ChatError> {
        let credential = self.access(acc, gate).await?;
        let headers = self.merged_headers(acc, extra).await;
        let response = self
            .send(
                &headers,
                spec.clone(),
                Signed {
                    jwk: &credential.dpop_priv_jwk,
                    token: Some(&credential.access_token),
                    proxy: acc.proxy_url.as_deref(),
                },
            )
            .await?;
        if response.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        drop(response);
        let credential = self
            .refresh(acc, gate, Some(&credential.access_token))
            .await?;
        self.send(
            &headers,
            spec,
            Signed {
                jwk: &credential.dpop_priv_jwk,
                token: Some(&credential.access_token),
                proxy: acc.proxy_url.as_deref(),
            },
        )
        .await
    }

    async fn merged_headers(
        &self,
        acc: &Account,
        extra: &[(&str, String)],
    ) -> Vec<(String, String)> {
        let mut headers = self.headers(acc).await;
        headers.extend(
            extra
                .iter()
                .map(|(name, value)| (name.to_string(), value.clone())),
        );
        headers
    }

    async fn access(&self, acc: &Account, gate: &Gate) -> Result<Credential, ChatError> {
        let credential = gate.current();
        if credential.is_fresh(unix_now()) {
            return Ok(credential);
        }
        self.refresh(acc, gate, None).await
    }

    /// Single-flight refresh. With `rejected`, a credential whose access token
    /// already changed means another request refreshed first and this one reuses
    /// it instead of spending the rotated refresh token again.
    async fn refresh(
        &self,
        acc: &Account,
        gate: &Gate,
        rejected: Option<&str>,
    ) -> Result<Credential, ChatError> {
        let _guard = gate.refresh.lock().await;
        let current = gate.current();
        if let Some(rejected) = rejected {
            if current.access_token != rejected {
                return Ok(current);
            }
        } else if current.is_fresh(unix_now()) {
            return Ok(current);
        }

        let form = format!(
            "grant_type=refresh_token&refresh_token={}&client_id={}",
            form_encode(&current.refresh_token),
            form_encode(&current.client_id),
        );
        let auth_url = self.auth_url(Some(&current));
        let api_url = self.api_url(Some(&current));
        let url = format!("{auth_url}{TOKEN_PATH}");
        let headers = self.headers(acc).await;
        let response = self
            .send(
                &headers,
                RequestSpec {
                    method: reqwest::Method::POST,
                    url,
                    body: Some(form.into_bytes()),
                    content_type: Some("application/x-www-form-urlencoded"),
                },
                Signed {
                    jwk: &current.dpop_priv_jwk,
                    token: None,
                    proxy: acc.proxy_url.as_deref(),
                },
            )
            .await?;
        let status = response.status().as_u16();
        let retry_after = retry_after(response.headers());
        let body = response
            .bytes_bounded(MAX_ERROR_BODY_BYTES, self.cfg.http.idle_timeout)
            .await?;
        if !(200..300).contains(&status) {
            let mut error = api_error(status, &body, retry_after);
            if matches!(
                error.code.as_deref(),
                Some("invalid_grant" | "access_denied" | "device_revoked")
            ) {
                error.kind = Kind::Auth;
                error.message = format!(
                    "freecode rejected the stored refresh token, log in again: {}",
                    error.message
                );
            }
            tracing::warn!(
                provider = "freecode",
                status,
                code = error.code.as_deref().unwrap_or_default(),
                error = %ob_core::error::redact_message(&error.message, 300),
                "freecode refresh was rejected"
            );
            return Err(error);
        }
        let payload: TokenResponse = serde_json::from_slice(&body).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("parse freecode token response: {error}"),
            )
        })?;
        if payload.access_token.is_empty() {
            return Err(ChatError::new(
                Kind::Upstream,
                "freecode token response is missing access_token",
            ));
        }
        let mut refreshed = current;
        refreshed.apply_token(&payload);
        refreshed.api_url = api_url;
        refreshed.auth_url = auth_url;
        gate.store(refreshed.clone());
        // The rotated refresh token must reach the store or the next process
        // start spends a dead token and needs a manual login.
        self.sink
            .save(&acc.id, refreshed.to_secret()?, None)
            .await
            .map_err(|error| {
                ChatError::new(
                    Kind::Upstream,
                    format!(
                        "could not persist the refreshed freecode token: {}",
                        error.message
                    ),
                )
            })?;
        Ok(refreshed)
    }

    fn api_url(&self, credential: Option<&Credential>) -> String {
        credential
            .map(|credential| credential.api_url.as_str())
            .filter(|url| !url.is_empty())
            .map(|url| url.trim_end_matches('/').to_string())
            .unwrap_or_else(|| self.cfg.api_url.clone())
    }

    fn auth_url(&self, credential: Option<&Credential>) -> String {
        credential
            .map(|credential| credential.auth_url.as_str())
            .filter(|url| !url.is_empty())
            .map(|url| url.trim_end_matches('/').to_string())
            .unwrap_or_else(|| self.cfg.auth_url.clone())
    }

    /// Fetches `/api/workspace/funded-models` with reactive 401 refresh and
    /// single retry (matching the old bridge's `Upstream.fetchModelList`).
    async fn fetch_models(&self, acc: &Account) -> Result<Vec<Model>, ChatError> {
        let gate = self.gate(acc)?;
        let credential = self.access(acc, &gate).await?;
        let url = format!("{}{MODELS_PATH}", self.api_url(Some(&credential)));
        let response = self
            .send_authenticated(
                acc,
                &gate,
                RequestSpec {
                    method: reqwest::Method::GET,
                    url,
                    body: None,
                    content_type: None,
                },
                &[],
            )
            .await?;
        let status = response.status().as_u16();
        let retry_after = retry_after(response.headers());
        let body = response
            .bytes_bounded(MAX_BUFFERED_BODY_BYTES, self.cfg.http.idle_timeout)
            .await?;
        if !(200..300).contains(&status) {
            return Err(api_error(status, &body, retry_after));
        }
        catalog::parse_models(&body)
    }

    /// Upstream model list. A failing refresh never empties the catalogue: the
    /// last good list (or the builtin) keeps serving (PRD §5.6.2).
    async fn refresh_models(&self, acc: &Account) -> Result<(), ChatError> {
        let _guard = self.catalog.refresh_guard().await;
        if self.catalog.fresh().is_some() {
            return Ok(());
        }
        let models = self.fetch_models(acc).await?;
        self.catalog.store(models);
        Ok(())
    }

    fn stream_events(&self, response: Response, requested_model: String) -> EventStream {
        let bytes = Box::pin(ob_core::http::with_idle_timeout(
            response.bytes_stream(),
            self.cfg.http.idle_timeout,
        ));
        let sse = ob_core::sse::from_bytes(bytes);
        let state = StreamState {
            sse: Box::pin(sse),
            translator: translate::StreamTranslator::new(),
            ready: VecDeque::new(),
            started: false,
            ended: false,
            requested_model,
        };
        Box::pin(stream::unfold(state, |mut state| async move {
            if !state.started {
                state.started = true;
                return Some((
                    Ok(ChatEvent::Start {
                        served_model: state.requested_model.clone(),
                    }),
                    state,
                ));
            }
            loop {
                if let Some(event) = state.ready.pop_front() {
                    return Some((event, state));
                }
                if state.ended {
                    return None;
                }
                match state.sse.next().await {
                    Some(Ok(ob_core::sse::SseEvent::Data(payload))) => {
                        let value: Value = match serde_json::from_str(&payload) {
                            Ok(value) => value,
                            Err(_) => continue,
                        };
                        match state.translator.handle(&value) {
                            Ok(events) => state.ready.extend(events.into_iter().map(Ok)),
                            Err(error) => {
                                state.ended = true;
                                return Some((Err(error), state));
                            }
                        }
                    }
                    Some(Ok(ob_core::sse::SseEvent::Done)) | None => {
                        state.ended = true;
                        state
                            .ready
                            .extend(state.translator.finish().into_iter().map(Ok));
                    }
                    Some(Err(error)) => {
                        state.ended = true;
                        return Some((Err(error), state));
                    }
                }
            }
        }))
    }
}

struct StreamState {
    sse: std::pin::Pin<Box<dyn Stream<Item = Result<ob_core::sse::SseEvent, ChatError>> + Send>>,
    translator: translate::StreamTranslator,
    ready: VecDeque<Result<ChatEvent, ChatError>>,
    started: bool,
    ended: bool,
    requested_model: String,
}

#[async_trait]
impl Provider for FreecodeProvider {
    fn id(&self) -> &str {
        "freecode"
    }

    async fn models(&self, acc: &Account) -> Result<Vec<Model>, ChatError> {
        if self.catalog.fresh().is_none()
            && let Err(error) = self.refresh_models(acc).await
        {
            tracing::warn!(
                provider = "freecode",
                error = %error,
                "freecode model list refresh failed; serving the last good catalogue"
            );
        }
        Ok(self.catalog.snapshot())
    }

    /// Live authenticated model fetch for `probe_account` so a broken or revoked
    /// credential surfaces its real error instead of hiding behind the cache.
    async fn catalog(&self, acc: &Account) -> Result<Vec<Model>, ChatError> {
        let models = self.fetch_models(acc).await?;
        self.catalog.store(models);
        Ok(self.catalog.snapshot())
    }

    async fn rotate_credential(&self, acc: &Account) -> Result<(), ChatError> {
        let gate = self.gate(acc)?;
        let current = gate.current();
        self.refresh(acc, &gate, Some(&current.access_token))
            .await
            .map(|_| ())
    }

    fn retain_accounts(&self, live: &[Account]) {
        let mut gates = lock(&self.gates);
        gates.retain(|id, _| live.iter().any(|acc| &acc.id == id));
    }

    async fn check_credential(&self, acc: &Account) -> Result<(), ChatError> {
        let credential = crate::cred::Credential::parse(&acc.secret)?;
        self.verify_credential(&credential, &acc.id.0, &acc.meta, acc.proxy_url.as_deref())
            .await
    }

    async fn chat(&self, acc: &Account, req: ChatRequest) -> Result<EventStream, ChatError> {
        let upstream_model = self.catalog.upstream_model(&req.model);
        let body = serde_json::to_vec(&translate::anthropic_request(&req, &upstream_model)?)
            .map_err(|error| ChatError::new(Kind::Upstream, format!("encode request: {error}")))?;
        let gate = self.gate(acc)?;
        let credential = self.access(acc, &gate).await?;
        let url = format!("{}{MESSAGES_PATH}", self.api_url(Some(&credential)));
        let extra = [
            ("x-freecode-conversation", random::hex(16)),
            (
                "x-freecode-conversation-created-at",
                cred::rfc3339_millis_from_unix_ms(cred::unix_now_ms()),
            ),
        ];
        let response = self
            .send_authenticated(
                acc,
                &gate,
                RequestSpec {
                    method: reqwest::Method::POST,
                    url,
                    body: Some(body),
                    content_type: Some("application/json"),
                },
                &extra,
            )
            .await?;
        let status = response.status().as_u16();
        let upstream_request_id = response
            .headers()
            .get("x-freecode-request-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        if !(200..300).contains(&status) {
            let retry_after = retry_after(response.headers());
            let body = response
                .bytes_bounded(MAX_ERROR_BODY_BYTES, self.cfg.http.idle_timeout)
                .await?;
            let error = api_error(status, &body, retry_after);
            tracing::warn!(
                provider = "freecode",
                status,
                code = error.code.as_deref().unwrap_or_default(),
                upstream_request_id = upstream_request_id.as_deref().unwrap_or_default(),
                error = %ob_core::error::redact_message(&error.message, 300),
                "freecode rejected the messages request"
            );
            // The provider trait has no header channel; the upstream id rides in
            // the message so a client can still quote it.
            return Err(match upstream_request_id {
                Some(id) => ChatError {
                    message: format!("{} (upstream request {id})", error.message),
                    ..error
                },
                None => error,
            });
        }
        if let Some(request_id) = upstream_request_id.as_deref() {
            // `Provider` has no per-request header channel; the id is logged so a
            // support ticket can quote it. The router's own request id is what the
            // client sees as `X-OneBridge-Request-Id`.
            tracing::debug!(
                provider = "freecode",
                upstream_request_id = request_id,
                "freecode accepted the request"
            );
        }
        let response = response.into_response().ok_or_else(|| {
            ChatError::new(
                Kind::Upstream,
                "unexpected buffered response on streaming chat",
            )
        })?;
        Ok(self.stream_events(response, req.model))
    }

    async fn quota(&self, _acc: &Account) -> Result<Quota, ChatError> {
        // freecode exposes no quota endpoint; the catalogue is the only account
        // surface it has. Reported as unknown rather than guessed.
        Ok(Quota::default())
    }

    fn login(&self) -> Option<&dyn ob_core::provider::Loginer> {
        Some(self)
    }
}

/// Upstream error body in either the OAuth (`{error,error_description}`) or the
/// Anthropic (`{type:"error",error:{type,message}}`) shape.
///
/// A bare API answer is never `Kind::Auth`: the router turns that kind into a
/// permanent `expired` account, and only a refresh grant the auth server
/// rejects (`invalid_grant`/`access_denied`/`device_revoked`, mapped in
/// [`FreecodeProvider::refresh`]) proves the stored credential is dead. A 401
/// or 403 here cools the account down instead, matching `freecode-bridge`,
/// which never discards credentials on an API error, except a refusal that says
/// the device was signed out. The upstream code and status are kept for diagnosis.
fn api_error(status: u16, body: &[u8], retry_after: Option<Duration>) -> ChatError {
    let parsed: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let nested = parsed.get("error").and_then(Value::as_object);
    let code = nested
        .and_then(|error| error.get("type").or_else(|| error.get("code")))
        .and_then(Value::as_str)
        .or_else(|| parsed.get("error").and_then(Value::as_str))
        .map(str::to_string);
    let message = nested
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .or_else(|| parsed.get("error_description").and_then(Value::as_str))
        .map(str::to_string)
        .or_else(|| {
            let text = String::from_utf8_lossy(body).trim().to_string();
            (!text.is_empty()).then_some(text)
        })
        .unwrap_or_else(|| status_text(status).to_string());

    // The one refusal that says in words the credential is dead (live Mac 2026-12-08): only a
    // new sign-in helps, so it expires the account instead of cooling it.
    if matches!(status, 401 | 403) && message.to_ascii_lowercase().contains("signed out") {
        return ChatError::new(Kind::Auth, message)
            .with_status(status)
            .with_code("device_signed_out");
    }
    let kind = match code.as_deref() {
        Some("overloaded_error") => Kind::Capacity,
        Some("rate_limit_error") => Kind::RateLimit,
        Some("insufficient_quota" | "billing_error") => Kind::Quota,
        Some("invalid_request_error") => Kind::BadRequest,
        _ => status_kind(status),
    };
    let mut error = ChatError::new(kind, message)
        .with_status(status)
        .with_code(code.unwrap_or_else(|| status_code(status).to_string()));
    if let Some(retry_after) = retry_after {
        error = error.with_retry_after(retry_after);
    }
    error
}

fn status_kind(status: u16) -> Kind {
    match status {
        // Not `Kind::Auth`: a refused request is an upstream failure until the
        // refresh grant itself says the credential is dead.
        401 | 403 => Kind::Upstream,
        402 => Kind::Quota,
        429 => Kind::RateLimit,
        500..=599 => Kind::Upstream,
        400..=499 => Kind::BadRequest,
        _ => Kind::Upstream,
    }
}

fn status_code(status: u16) -> &'static str {
    match status {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        529 => "overloaded_error",
        _ if status >= 500 => "api_error",
        _ => "invalid_request_error",
    }
}

fn status_text(status: u16) -> &'static str {
    match status {
        400 => "bad request",
        401 => "unauthorized",
        402 => "payment required",
        403 => "forbidden",
        404 => "not found",
        429 => "rate limited",
        529 => "overloaded",
        _ if status >= 500 => "upstream error",
        _ => "upstream request failed",
    }
}

fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// Percent-encodes a form value, keeping only RFC 3986's unreserved characters.
fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn read<T>(lock: &std::sync::RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) mod random {
    /// `2n` lowercase hex characters from the OS RNG.
    pub fn hex(n: usize) -> String {
        let mut bytes = vec![0u8; n];
        rand::fill(&mut bytes[..]);
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
