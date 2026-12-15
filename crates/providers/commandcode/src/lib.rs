//! Command Code provider: `alpha/generate`, NDJSON events, catalog, plan (PRD §5.6).
//!
//! The upstream API key lives in `Account::secret`; plan, priority and the account's selected
//! models are parsed from the credential JSON or the account row. A request for a model the
//! account has not selected is rejected with `400 invalid_request` before any network call,
//! allowlist first even in passthrough mode (PRD §5.6.1).

mod catalog;
mod credential;
mod login;
mod request;
mod stream;

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use ob_core::http::{self, HttpOpts};
use ob_core::{
    Account, ChatError, ChatEvent, ChatRequest, EventStream, Kind, Model, Provider, Quota,
};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap};
use serde_json::Value;

/// Upper bound on non-2xx error bodies so a noisy upstream cannot stall or OOM a worker.
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

pub use catalog::CATALOG_PATH;

/// The OpenAI-compatible endpoint. An empty body is rejected for any key before a
/// completion runs, but a bad key answers 401, so it is a free credential check.
pub const CHECK_PATH: &str = "/provider/v1/chat/completions";
pub use credential::plan_priority;
pub use credential::{Credential, CredentialModel, MAX_PRIORITY_OVERRIDE, MIN_PRIORITY_OVERRIDE};
pub use request::{Built, utc_date};

/// Upstream endpoints and client identity. The CLI version is data, not code: upstream moves it
/// (PRD §11), so a config value can follow without a rebuild.
#[derive(Clone, Debug)]
pub struct CommandcodeConfig {
    pub generate_url: String,
    pub catalog_url: String,
    pub check_url: String,
    pub cli_version: String,
    /// Sent as `config.environment` in the generate envelope (`<os>-<arch>`).
    pub environment: String,
    pub http: HttpOpts,
    /// The CLI sign-in page (`studio/auth/cli`); the callback, state and `mode=redirect`
    /// are appended.
    pub auth_url: String,
    /// First loopback port for the sign-in callback; the local flow tries upward from here
    /// like the CLI. `0` lets the OS pick (tests).
    pub callback_port: u16,
    /// A sign-in attempt is abandoned after this long.
    pub login_ttl: Duration,
    /// Shell command that opens the sign-in URL instead of the default browser (tests).
    pub browser_command: Option<String>,
}

impl Default for CommandcodeConfig {
    fn default() -> Self {
        Self {
            generate_url: "https://api.commandcode.ai/alpha/generate".to_string(),
            catalog_url: "https://api.commandcode.ai/provider/v1/models".to_string(),
            check_url: format!("https://api.commandcode.ai{CHECK_PATH}"),
            cli_version: "1.26.0".to_string(),
            environment: default_environment(),
            http: HttpOpts::default(),
            auth_url: "https://commandcode.ai/studio/auth/cli".to_string(),
            callback_port: 5959,
            login_ttl: Duration::from_secs(5 * 60),
            browser_command: None,
        }
    }
}

pub struct CommandcodeProvider {
    config: CommandcodeConfig,
    default_client: reqwest::Client,
    /// One pooled client per `proxy_url`. A configured egress never falls back to
    /// direct (PRD §13 decision 1).
    clients: Mutex<HashMap<String, reqwest::Client>>,
    login: login::LoginStore,
}

impl CommandcodeProvider {
    pub fn new(config: CommandcodeConfig) -> Result<Self, ChatError> {
        let default_client = http::client(&config.http).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("invalid CommandCode client config: {error}"),
            )
        })?;
        Ok(Self {
            config,
            default_client,
            clients: Mutex::new(HashMap::new()),
            login: login::LoginStore::default(),
        })
    }

    fn client(&self, proxy: Option<&str>) -> Result<reqwest::Client, ChatError> {
        let Some(account_proxy) = proxy else {
            return Ok(self.default_client.clone());
        };
        let proxy = http::proxy_from_account(Some(account_proxy));
        let key = http::cache_key(proxy);
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(client) = clients.get(&key) {
            return Ok(client.clone());
        }
        let options = HttpOpts {
            proxy: proxy.map(str::to_string),
            ..self.config.http.clone()
        };
        let client = http::client(&options).map_err(|_| {
            // The proxy URL can carry credentials; never put it in an error or a log line.
            ChatError::new(Kind::Upstream, "CommandCode proxy URL is invalid")
                .with_code("bad_proxy")
        })?;
        http::prune_stale_clients(&mut clients);
        clients.insert(key, client.clone());
        Ok(client)
    }

    /// The account's parsed credential. `chat` and `models` both start here.
    pub fn credential(account: &Account) -> Result<Credential, ChatError> {
        Credential::from_account(account)
    }

    async fn fetch_catalog(
        &self,
        api_key: &[u8],
        proxy: Option<&str>,
    ) -> Result<Vec<Model>, ChatError> {
        let client = self.client(proxy)?;
        let request = client
            .get(&self.config.catalog_url)
            .header(ACCEPT, "application/json")
            .header(AUTHORIZATION, bearer(api_key))
            .build()
            .map_err(http::from_reqwest_error)?;
        let response =
            http::send_with_header_timeout(&client, request, self.config.http.header_timeout)
                .await?;
        let status = response.status();
        if !status.is_success() {
            let headers = response.headers().clone();
            let body = read_error_body(response, self.config.http.idle_timeout).await;
            return Err(upstream_error(status.as_u16(), &headers, &body, api_key));
        }
        let body = tokio::time::timeout(self.config.http.idle_timeout, response.text())
            .await
            .map_err(|_| ChatError::new(Kind::Upstream, "CommandCode catalog body timed out"))?
            .map_err(http::from_reqwest_error)?;
        catalog::parse_models(body.as_bytes())
    }
}

#[async_trait::async_trait]
impl Provider for CommandcodeProvider {
    fn id(&self) -> &str {
        "commandcode"
    }

    /// The full upstream catalog, regardless of the models selected on the account. A plain
    /// key pasted from the dashboard has no selection yet, so this is how that selection
    /// starts (PRD §5.6.2). The catalog endpoint itself is public, so it proves nothing
    /// about the key; [`check_credential`](Provider::check_credential) does that.
    async fn catalog(&self, account: &Account) -> Result<Vec<Model>, ChatError> {
        let credential = Credential::from_account(account)?;
        self.fetch_catalog(credential.api_key(), account.proxy_url.as_deref())
            .await
    }

    async fn check_credential(&self, account: &Account) -> Result<(), ChatError> {
        let credential = Credential::from_account(account)?;
        let client = self.client(account.proxy_url.as_deref())?;
        let request = client
            .post(&self.config.check_url)
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, bearer(credential.api_key()))
            .header("x-cli-environment", "production")
            .header("x-command-code-version", &self.config.cli_version)
            .body("{}")
            .build()
            .map_err(http::from_reqwest_error)?;
        let response =
            http::send_with_header_timeout(&client, request, self.config.http.header_timeout)
                .await?;
        let status = response.status().as_u16();
        match status {
            // An invalid key never reaches body validation; a valid key fails on the empty
            // body with 400/422 (or a quota check with 429), which proves it was accepted.
            401 | 403 | 500..=599 => {
                let headers = response.headers().clone();
                let body = read_error_body(response, self.config.http.idle_timeout).await;
                Err(upstream_error(
                    status,
                    &headers,
                    &body,
                    credential.api_key(),
                ))
            }
            _ => Ok(()),
        }
    }

    fn static_catalog(&self) -> Option<Vec<Model>> {
        // The catalog endpoint is public; this is the old bridge's bundled snapshot, so the
        // provider and `/p/commandcode/v1/models` answer before the first key is added.
        catalog::snapshot_models()
    }

    async fn models(&self, account: &Account) -> Result<Vec<Model>, ChatError> {
        let credential = Credential::from_account(account)?;
        if credential.models.is_empty() {
            return Ok(Vec::new());
        }
        // Live catalog only enriches context length; every live failure keeps the selected
        // models visible, as the old bridge does (`models.go:handleModelForAuth`).
        let live = self
            .fetch_catalog(credential.api_key(), account.proxy_url.as_deref())
            .await
            .ok();
        Ok(credential
            .models
            .iter()
            .map(|selected| {
                let id = selected
                    .alias
                    .clone()
                    .unwrap_or_else(|| selected.name.clone());
                let mut flags = serde_json::Map::new();
                if selected.alias.is_some() {
                    flags.insert(
                        "upstream_model".into(),
                        serde_json::Value::String(selected.name.clone()),
                    );
                }
                Model {
                    display: Some(id.clone()),
                    id,
                    context: live.as_ref().and_then(|models| {
                        models
                            .iter()
                            .find(|model| model.id == selected.name)
                            .and_then(|model| model.context)
                    }),
                    caps: ob_core::Caps {
                        flags,
                        ..ob_core::Caps::default()
                    },
                }
            })
            .collect())
    }

    async fn chat(&self, account: &Account, req: ChatRequest) -> Result<EventStream, ChatError> {
        let credential = Credential::from_account(account)?;
        let upstream_model = credential.resolve_model(&req.model).ok_or_else(|| {
            ChatError::new(Kind::BadRequest, "model is not enabled for this account")
                .with_code("invalid_request")
                .with_status(400)
        })?;
        let built = request::build(
            &req,
            &upstream_model,
            SystemTime::now(),
            &uuid::Uuid::new_v4().to_string(),
            &self.config.environment,
        )?;

        let body = serde_json::to_vec(&built.body)
            .map_err(|error| ChatError::new(Kind::Upstream, error.to_string()))?;
        let client = self.client(account.proxy_url.as_deref())?;
        let upstream_request = client
            .post(&self.config.generate_url)
            .header(AUTHORIZATION, bearer(credential.api_key()))
            .header(CONTENT_TYPE, "application/json")
            .header("X-Cli-Environment", "production")
            .header("X-Command-Code-Version", &self.config.cli_version)
            .header("X-Session-Id", uuid::Uuid::new_v4().to_string())
            .body(body)
            .build()
            .map_err(http::from_reqwest_error)?;
        let response = http::send_with_header_timeout(
            &client,
            upstream_request,
            self.config.http.header_timeout,
        )
        .await?;
        let status = response.status();
        if !status.is_success() {
            let headers = response.headers().clone();
            let body = read_error_body(response, self.config.http.idle_timeout).await;
            return Err(upstream_error(
                status.as_u16(),
                &headers,
                &body,
                credential.api_key(),
            ));
        }

        let raw = Box::pin(
            response
                .bytes_stream()
                .map(|chunk| chunk.map_err(http::from_reqwest_error)),
        );
        let bytes = http::with_idle_timeout(raw, self.config.http.idle_timeout);
        Ok(pump(
            bytes,
            stream::Decoder::with_api_key(credential.api_key()),
            upstream_model,
        ))
    }

    async fn quota(&self, _account: &Account) -> Result<Quota, ChatError> {
        // The old bridge exposes no quota endpoint; Command Code's `alpha/whoami` limits are not
        // needed by M1. An empty quota means "unknown" and the router never fails over for it.
        Ok(Quota::default())
    }

    fn account_supports_model(&self, account: &Account, model: &str) -> bool {
        // Only filter accounts with a valid credential; an unparseable credential stays
        // selectable so `chat` surfaces its auth/routing error instead of "model not enabled".
        match Credential::from_account(account) {
            Ok(credential) => credential.resolve_model(model).is_some(),
            Err(_) => true,
        }
    }

    fn relogin_secret(&self, old: &ob_core::Secret, new: &ob_core::Secret) -> ob_core::Secret {
        ob_core::Secret::new(credential::with_new_key(old.expose(), new.expose()))
    }

    fn login(&self) -> Option<&dyn ob_core::provider::Loginer> {
        Some(self)
    }

    fn account_priority(&self, account: &Account) -> i32 {
        Credential::from_account(account)
            .map(|credential| credential.priority)
            .unwrap_or(account.priority)
    }
}

/// Splits the upstream body into NDJSON events as bytes arrive.
struct Pump<S> {
    bytes: S,
    decoder: stream::Decoder,
    pending: VecDeque<Result<ChatEvent, ChatError>>,
    done: bool,
}

fn pump<S>(bytes: S, decoder: stream::Decoder, served_model: String) -> EventStream
where
    S: Stream<Item = Result<Bytes, ChatError>> + Send + Unpin + 'static,
{
    let mut pending = VecDeque::new();
    pending.push_back(Ok(ChatEvent::Start { served_model }));
    let state = Pump {
        bytes,
        decoder,
        pending,
        done: false,
    };
    Box::pin(futures::stream::unfold(state, |mut state| async move {
        loop {
            if let Some(event) = state.pending.pop_front() {
                if event.is_err() {
                    state.done = true;
                }
                return Some((event, state));
            }
            if state.done {
                return None;
            }
            match state.bytes.next().await {
                Some(Ok(chunk)) => state.pending.extend(state.decoder.feed(&chunk)),
                Some(Err(error)) => {
                    state.pending.push_back(Err(error));
                    state.done = true;
                }
                None => {
                    state.pending.extend(state.decoder.finish());
                    state.done = true;
                }
            }
        }
    }))
}

fn bearer(api_key: &[u8]) -> String {
    format!("Bearer {}", String::from_utf8_lossy(api_key))
}

/// Status mapping of the old bridge (`commandcode.go:upstreamStatusError`), plus `Kind` so the
/// router knows whether another account may help.
fn status_error(status: u16) -> ChatError {
    let error = match status {
        400 | 422 => ChatError::new(Kind::BadRequest, "CommandCode rejected the request")
            .with_code("invalid_request"),
        401 => ChatError::new(Kind::Auth, "CommandCode rejected the credential")
            .with_code("invalid_credentials"),
        402 => ChatError::new(Kind::Quota, "CommandCode account has insufficient credits")
            .with_code("insufficient_credits"),
        403 => ChatError::new(Kind::Upstream, "CommandCode rejected the request")
            .with_code("upstream_forbidden"),
        429 => ChatError::new(Kind::RateLimit, "CommandCode rate limit exceeded")
            .with_code("upstream_rate_limited"),
        _ => ChatError::new(
            Kind::Upstream,
            format!("CommandCode returned HTTP {status}"),
        )
        .with_code("upstream_error"),
    };
    error.with_status(status)
}

/// Reads at most [`MAX_ERROR_BODY_BYTES`] within `timeout`. Failure or truncation never hides
/// the upstream HTTP status.
async fn read_error_body(mut response: reqwest::Response, timeout: Duration) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = tokio::time::timeout(timeout, async {
        while let Ok(Some(chunk)) = response.chunk().await {
            let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(out.len());
            if remaining == 0 {
                break;
            }
            let take = chunk.len().min(remaining);
            out.extend_from_slice(&chunk[..take]);
            if out.len() >= MAX_ERROR_BODY_BYTES {
                break;
            }
        }
    })
    .await;
    out
}

/// The upstream refusal with its own reason appended, so the request row explains a 400/403
/// ("insufficient credits", "MODEL_NOT_IN_PLAN") instead of a bare code. Credit exhaustion
/// classifies as `Kind::Quota` (`insufficient_credits`) so `ob-router` cools down only
/// `(account, model)` — keeping `:free` models active — and fails over to another account.
/// The key is stripped if upstream ever echoes it.
fn upstream_error(status: u16, headers: &HeaderMap, body: &[u8], api_key: &[u8]) -> ChatError {
    let code = upstream_code(body);
    let message = upstream_message(body);
    let plan_refusal = is_go_plan_refusal(status, code.as_deref(), message.as_deref());
    let mut error = if plan_refusal {
        // The key is fine; the plan is not. `Kind::Auth` takes the account out of rotation
        // until the key is replaced or re-tested, and the next request goes to another
        // account without calling this one again.
        ChatError::new(
            Kind::Auth,
            "This Command Code plan works only inside Command Code. OneBridge needs the GOAT plan or above.",
        )
        .with_code("plan_not_supported")
        .with_status(status)
    } else if status != 401 && is_insufficient_credits(code.as_deref(), message.as_deref()) {
        ChatError::new(Kind::Quota, "CommandCode account has insufficient credits")
            .with_code("insufficient_credits")
            .with_status(status)
    } else {
        status_error(status)
    };
    if let Some(message) = message.filter(|_| !plan_refusal) {
        error.message = format!("{}: {}", error.message, redact(&message, api_key));
    }
    if let Some(delay) = retry_after(headers, body) {
        error = error.with_retry_after(delay);
    }
    error
}

/// The Go plan may be used only inside Command Code: 403 `upgrade_required` whose message
/// names that plan. Any other `upgrade_required` (an out-of-date client) is not a plan
/// problem and keeps its upstream message.
pub(crate) fn is_go_plan_refusal(status: u16, code: Option<&str>, message: Option<&str>) -> bool {
    if status != 403 {
        return false;
    }
    if !code.is_some_and(|code| code.trim().eq_ignore_ascii_case("upgrade_required")) {
        return false;
    }
    message.is_some_and(|message| {
        message
            .to_ascii_lowercase()
            .contains("go plan can only be used in the command code")
    })
}

pub(crate) fn is_insufficient_credits(code: Option<&str>, message: Option<&str>) -> bool {
    if let Some(code) = code {
        let lowered = code.trim().to_ascii_lowercase();
        if matches!(
            lowered.as_str(),
            "insufficient_credits" | "credit_limit_exceeded" | "out_of_credits"
        ) {
            return true;
        }
    }
    if let Some(message) = message {
        let lowered = message.to_ascii_lowercase();
        if lowered.contains("insufficient credits")
            || lowered.contains("insufficient_credits")
            || lowered.contains("out of credits")
        {
            return true;
        }
    }
    false
}

fn upstream_code(body: &[u8]) -> Option<String> {
    let value = serde_json::from_slice::<Value>(body).ok()?;
    value
        .pointer("/error/code")
        .or_else(|| value.get("code"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .map(str::to_string)
}

fn retry_after(headers: &HeaderMap, body: &[u8]) -> Option<Duration> {
    if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
    {
        return Some(Duration::from_millis(ms));
    }
    if let Some(secs) = headers
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
    {
        return Some(Duration::from_secs(secs));
    }
    let value = serde_json::from_slice::<Value>(body).ok()?;
    for pointer in [
        "/error/retry_after_seconds",
        "/error/retry_after",
        "/error/retryAfter",
        "/retry_after_seconds",
        "/retry_after",
        "/retryAfter",
    ] {
        if let Some(secs) = value
            .pointer(pointer)
            .and_then(Value::as_u64)
            .filter(|secs| *secs > 0)
        {
            return Some(Duration::from_secs(secs));
        }
    }
    None
}

fn upstream_message(body: &[u8]) -> Option<String> {
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| value.get("error").and_then(Value::as_str))
                .or_else(|| value.get("message").and_then(Value::as_str))
                .map(str::to_string)
        })
        .or_else(|| {
            let text = String::from_utf8_lossy(body).trim().to_string();
            (!text.is_empty()).then_some(text)
        })?;
    let message = message.trim();
    (!message.is_empty()).then(|| message.chars().take(500).collect())
}

pub(crate) fn redact(message: &str, api_key: &[u8]) -> String {
    let key = String::from_utf8_lossy(api_key);
    if key.is_empty() {
        return message.to_string();
    }
    message.replace(key.as_ref(), "<redacted>")
}

fn default_environment() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "windows",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    };
    format!("{os}-{arch}")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn status_mapping_keeps_retry_meaning() {
        assert_eq!(status_error(401).kind, Kind::Auth);
        assert_eq!(status_error(403).kind, Kind::Upstream);
        assert_eq!(status_error(429).kind, Kind::RateLimit);
        assert_eq!(status_error(500).kind, Kind::Upstream);
        assert_eq!(status_error(500).upstream_status, Some(500));
        assert!(!status_error(401).message.contains("user_"));
    }

    #[test]
    fn environment_is_go_style() {
        let environment = default_environment();
        assert!(
            environment.starts_with("darwin-") || environment.starts_with("linux-"),
            "{environment}"
        );
        assert!(!environment.contains("aarch64"));
    }

    #[test]
    fn config_defaults_match_the_old_bridge() {
        let config = CommandcodeConfig::default();
        assert_eq!(config.cli_version, "1.26.0");
        assert_eq!(
            config.generate_url,
            "https://api.commandcode.ai/alpha/generate"
        );
        assert_eq!(
            config.catalog_url,
            "https://api.commandcode.ai/provider/v1/models"
        );
    }
}
