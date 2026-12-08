//! The freecode device-code login (PRD §5.6.3): start returns the verification
//! URL and user code, a background task polls the token endpoint, and `poll`
//! hands the finished credential to the dashboard. Flow secrets (device code,
//! DPoP key) stay inside this module.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use ob_core::{
    ChatError, Kind,
    login::{LoginAttempt, LoginFlow, LoginStart, LoginState, NewCredential},
    provider::Loginer,
};
use serde_json::{Value, json};

use super::{
    DEVICE_CODE_PATH, FreecodeProvider, RequestSpec, SCOPE, Signed, TOKEN_PATH,
    cred::{Credential, TokenResponse},
    dpop::{self, NonceCache},
    identity, lock, random,
};

const DEFAULT_INTERVAL: Duration = Duration::from_secs(5);
const INTERVAL_BACKOFF: Duration = Duration::from_secs(5);
const DEFAULT_EXPIRY: Duration = Duration::from_secs(15 * 60);
/// One login at a time is the dashboard's rule; this many is already generous.
const MAX_ATTEMPTS: usize = 32;
/// How long a finished attempt stays pollable after its flow expires, so a dashboard
/// that polls late still sees `Done` instead of `unknown_attempt`.
const RETAIN_AFTER_EXPIRY: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(crate) struct Attempts {
    map: Mutex<HashMap<String, Arc<Attempt>>>,
}

impl Attempts {
    fn insert(&self, attempt: Arc<Attempt>) {
        let mut map = lock(&self.map);
        Self::prune(&mut map);
        if map.len() >= MAX_ATTEMPTS
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, attempt)| attempt.expires_at_ms)
                .map(|(id, _)| id.clone())
        {
            map.remove(&oldest);
        }
        map.insert(attempt.id.clone(), attempt);
    }

    fn get(&self, id: &str) -> Option<Arc<Attempt>> {
        let mut map = lock(&self.map);
        Self::prune(&mut map);
        map.get(id).cloned()
    }

    /// Drops attempts whose flow expired long enough ago that no dashboard will poll
    /// them again. Without this, every abandoned login keeps its `NewCredential` (and
    /// its OAuth tokens) resident for the process lifetime.
    fn prune(map: &mut HashMap<String, Arc<Attempt>>) {
        let cutoff = now_ms() - RETAIN_AFTER_EXPIRY.as_millis() as i64;
        map.retain(|_, attempt| attempt.expires_at_ms > cutoff);
    }
}

struct Attempt {
    id: String,
    expires_at_ms: i64,
    cancelled: AtomicBool,
    cancel_notify: tokio::sync::Notify,
    state: Mutex<AttemptState>,
}

enum AttemptState {
    Pending,
    Done(NewCredential),
    Failed(ChatError),
}

impl Attempt {
    fn finish(&self, credential: NewCredential) {
        // `cancel` sets the flag before taking the state lock, so a finish that
        // sees it while holding the lock never overwrites the cancelled state.
        let mut state = lock(&self.state);
        if self.cancelled.load(Ordering::SeqCst) {
            return;
        }
        *state = AttemptState::Done(credential);
    }

    fn fail(&self, error: ChatError) {
        *lock(&self.state) = AttemptState::Failed(error);
    }

    fn state(&self) -> LoginState {
        match &*lock(&self.state) {
            AttemptState::Pending => LoginState::Pending,
            AttemptState::Done(credential) => LoginState::Done(credential.clone()),
            AttemptState::Failed(error) => LoginState::Failed(error.clone()),
        }
    }
}

#[derive(serde::Deserialize)]
struct DeviceCodeResponse {
    #[serde(default)]
    device_code: String,
    #[serde(default)]
    user_code: String,
    #[serde(default)]
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: String,
    #[serde(default)]
    interval: i64,
    #[serde(default)]
    expires_in: i64,
}

#[async_trait]
impl Loginer for FreecodeProvider {
    async fn start(&self, req: LoginStart) -> Result<LoginAttempt, ChatError> {
        let (private_jwk, _public) = dpop::generate_key()?;
        let installation = identity::new_installation();
        let machine = identity::machine_identity().await;
        let headers =
            identity::headers(&self.cfg.client_version, &installation, machine.as_deref());
        let body = json!({
            "client_id": "freecode-cli",
            "scope": SCOPE,
            "resource": self.cfg.api_url,
        })
        .to_string();
        let url = format!("{}{DEVICE_CODE_PATH}", self.cfg.auth_url);
        let response = self
            .send(
                &headers,
                RequestSpec {
                    method: reqwest::Method::POST,
                    url,
                    body: Some(body.into_bytes()),
                    content_type: Some("application/json"),
                },
                Signed {
                    jwk: &private_jwk,
                    token: None,
                    proxy: req.proxy_url.as_deref(),
                },
            )
            .await?;
        let status = response.status().as_u16();
        let body = response
            .bytes_bounded(super::MAX_ERROR_BODY_BYTES, self.cfg.http.idle_timeout)
            .await?;
        if !(200..300).contains(&status) {
            return Err(super::api_error(status, &body, None));
        }
        let issued: DeviceCodeResponse = serde_json::from_slice(&body).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("parse device code response: {error}"),
            )
        })?;
        if issued.device_code.is_empty()
            || issued.user_code.is_empty()
            || issued.verification_uri.is_empty()
        {
            return Err(ChatError::new(
                Kind::Upstream,
                "device code response is incomplete",
            ));
        }
        let interval = if issued.interval > 0 {
            Duration::from_secs(issued.interval as u64)
        } else {
            DEFAULT_INTERVAL
        };
        let expiry = if issued.expires_in > 0 {
            Duration::from_secs(issued.expires_in as u64)
        } else {
            DEFAULT_EXPIRY
        };
        let attempt = Arc::new(Attempt {
            id: random::hex(16),
            expires_at_ms: now_ms() + expiry.as_millis() as i64,
            cancelled: AtomicBool::new(false),
            cancel_notify: tokio::sync::Notify::new(),
            state: Mutex::new(AttemptState::Pending),
        });
        self.attempts.insert(Arc::clone(&attempt));

        let poller = Poller {
            client: self.client(req.proxy_url.as_deref())?,
            header_timeout: self.cfg.http.header_timeout,
            idle_timeout: self.cfg.http.idle_timeout,
            url: format!("{}{TOKEN_PATH}", self.cfg.auth_url),
            device_code: issued.device_code,
            private_jwk,
            interval,
            deadline_ms: attempt.expires_at_ms,
            headers,
            nonces: self.nonces.clone(),
            installation,
            machine,
            auth_url: self.cfg.auth_url.clone(),
            api_url: self.cfg.api_url.clone(),
            version: self.cfg.client_version.clone(),
            attempt: Arc::clone(&attempt),
        };
        tokio::spawn(poller.run());

        Ok(LoginAttempt {
            id: attempt.id.clone(),
            flow: LoginFlow::DeviceCode {
                verification_uri: first_non_empty(
                    &issued.verification_uri_complete,
                    &issued.verification_uri,
                ),
                user_code: issued.user_code,
            },
            expires_at_ms: attempt.expires_at_ms,
        })
    }

    async fn poll(&self, attempt_id: &str) -> LoginState {
        let Some(attempt) = self.attempts.get(attempt_id) else {
            return LoginState::Failed(ChatError::new(Kind::BadRequest, "unknown login attempt"));
        };
        let state = attempt.state();
        if matches!(state, LoginState::Pending) && now_ms() >= attempt.expires_at_ms {
            attempt.cancelled.store(true, Ordering::SeqCst);
            attempt.cancel_notify.notify_waiters();
            attempt.fail(ChatError::new(
                Kind::Auth,
                "device code expired before approval",
            ));
            return LoginState::Failed(ChatError::new(
                Kind::Auth,
                "device code expired before approval",
            ));
        }
        state
    }

    async fn cancel(&self, attempt_id: &str) {
        if let Some(attempt) = self.attempts.get(attempt_id) {
            attempt.cancelled.store(true, Ordering::SeqCst);
            attempt.cancel_notify.notify_waiters();
            attempt.fail(ChatError::new(Kind::BadRequest, "login cancelled"));
        }
    }

    async fn verify(&self, cred: &NewCredential, proxy_url: Option<&str>) -> Result<(), ChatError> {
        let credential = Credential::parse(&cred.secret)?;
        self.verify_credential(&credential, &cred.identity, &cred.meta, proxy_url)
            .await
    }
}

impl FreecodeProvider {
    /// Proves a credential against the cheapest authenticated endpoint this provider
    /// already calls (funded models). Shared by the login flow and
    /// `Provider::check_credential` (PRD §5.6.3).
    pub(crate) async fn verify_credential(
        &self,
        credential: &Credential,
        identity_hint: &str,
        meta: &Value,
        proxy_url: Option<&str>,
    ) -> Result<(), ChatError> {
        let api_url = if credential.api_url.is_empty() {
            self.cfg.api_url.clone()
        } else {
            credential.api_url.clone()
        };
        let installation = identity::installation_from_meta(meta)
            .unwrap_or_else(|| identity::derived_installation(identity_hint));
        let machine = match meta
            .get("machine_identity")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        {
            Some(value) => Some(value.to_string()),
            None => identity::machine_identity().await,
        };
        let headers =
            identity::headers(&self.cfg.client_version, &installation, machine.as_deref());
        let url = format!("{api_url}/api/workspace/funded-models");
        let response = self
            .send(
                &headers,
                RequestSpec {
                    method: reqwest::Method::GET,
                    url,
                    body: None,
                    content_type: None,
                },
                Signed {
                    jwk: &credential.dpop_priv_jwk,
                    token: Some(&credential.access_token),
                    proxy: proxy_url,
                },
            )
            .await?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(());
        }
        let retry_after = super::retry_after(response.headers());
        let body = response
            .bytes_bounded(super::MAX_ERROR_BODY_BYTES, self.cfg.http.idle_timeout)
            .await?;
        let mut error = super::api_error(status, &body, retry_after);
        // This is the one place a bare 401/403 is about the credential itself: no
        // account exists yet, so the kind only decides how the login/probe is
        // reported. Live traffic never expires an account from here.
        if matches!(status, 401 | 403) {
            error.kind = Kind::Auth;
            error.message = format!("freecode rejected the access token: {}", error.message);
        }
        Err(error)
    }
}

/// Everything the polling task needs, owned: the provider itself must stay
/// borrowable by the dashboard while a login is pending.
struct Poller {
    client: reqwest::Client,
    header_timeout: Duration,
    idle_timeout: Duration,
    url: String,
    device_code: String,
    private_jwk: String,
    interval: Duration,
    deadline_ms: i64,
    headers: Vec<(String, String)>,
    nonces: NonceCache,
    installation: String,
    machine: Option<String>,
    auth_url: String,
    api_url: String,
    version: String,
    attempt: Arc<Attempt>,
}

impl Poller {
    async fn run(self) {
        let mut interval = self.interval;
        loop {
            tokio::select! {
                () = tokio::time::sleep(interval) => {}
                () = self.attempt.cancel_notify.notified() => return,
            }
            if self.attempt.cancelled.load(Ordering::SeqCst) {
                return;
            }
            if now_ms() >= self.deadline_ms {
                self.attempt.fail(ChatError::new(
                    Kind::Auth,
                    "device code expired before approval",
                ));
                return;
            }
            let form = format!(
                "grant_type={}&device_code={}&client_id=freecode-cli",
                super::form_encode("urn:ietf:params:oauth:grant-type:device_code"),
                super::form_encode(&self.device_code),
            );
            let outcome = self.post_token(&form).await;
            match outcome {
                Ok((status, body)) => {
                    if (200..300).contains(&status) {
                        match self.finish_login(&body) {
                            Ok(()) => return,
                            Err(error) => {
                                self.attempt.fail(error);
                                return;
                            }
                        }
                    }
                    let api = super::api_error(status, &body, None);
                    match api.code.as_deref() {
                        Some("authorization_pending") | None => continue,
                        Some("slow_down") => {
                            interval += INTERVAL_BACKOFF;
                            continue;
                        }
                        Some("access_denied") => {
                            self.attempt
                                .fail(ChatError::new(Kind::Auth, "login denied in the browser"));
                            return;
                        }
                        Some("expired_token" | "invalid_grant") => {
                            self.attempt.fail(ChatError::new(
                                Kind::Auth,
                                "device code expired before approval",
                            ));
                            return;
                        }
                        _ => {
                            self.attempt.fail(api);
                            return;
                        }
                    }
                }
                Err(error) => {
                    // A transport error is transient: keep polling until the code
                    // expires rather than killing a login the user may complete.
                    tracing::warn!(provider = "freecode", error = %error, "device code poll failed");
                }
            }
        }
    }

    async fn post_token(&self, form: &str) -> Result<(u16, Bytes), ChatError> {
        for attempt in 0..2 {
            let nonce = self.nonces.get(&self.url);
            let proof = dpop::proof(&self.private_jwk, "POST", &self.url, None, nonce.as_deref())?;
            let mut request = self
                .client
                .post(&self.url)
                .header("accept", "application/json")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("dpop", proof)
                .body(form.to_string());
            for (name, value) in &self.headers {
                request = request.header(name, value);
            }
            let request = request.build().map_err(|error| {
                ChatError::new(Kind::Upstream, format!("build login request: {error}"))
            })?;
            let response =
                ob_core::http::send_with_header_timeout(&self.client, request, self.header_timeout)
                    .await?;
            let has_nonce = if let Some(next) = response
                .headers()
                .get("dpop-nonce")
                .and_then(|value| value.to_str().ok())
                .filter(|value| !value.is_empty())
            {
                self.nonces.set(&self.url, next);
                true
            } else {
                false
            };
            let status = response.status().as_u16();
            let body =
                super::read_body_bounded(response, super::MAX_ERROR_BODY_BYTES, self.idle_timeout)
                    .await?;
            if status == 400
                && attempt == 0
                && has_nonce
                && String::from_utf8_lossy(&body).contains("use_dpop_nonce")
            {
                continue;
            }
            return Ok((status, body));
        }
        Err(ChatError::new(
            Kind::Auth,
            "upstream kept rejecting the DPoP nonce",
        ))
    }

    fn finish_login(&self, body: &[u8]) -> Result<(), ChatError> {
        let payload: TokenResponse = serde_json::from_slice(body).map_err(|error| {
            ChatError::new(Kind::Upstream, format!("parse token response: {error}"))
        })?;
        if payload.access_token.is_empty()
            || payload
                .refresh_token
                .as_deref()
                .unwrap_or_default()
                .is_empty()
        {
            return Err(ChatError::new(
                Kind::Upstream,
                "token response is missing access_token or refresh_token",
            ));
        }
        let mut credential = Credential {
            client_id: super::cred::default_client_id(),
            dpop_priv_jwk: self.private_jwk.clone(),
            access_token: String::new(),
            refresh_token: String::new(),
            id_token: String::new(),
            expires_at: String::new(),
            api_url: self.api_url.clone(),
            auth_url: self.auth_url.clone(),
        };
        credential.apply_token(&payload);
        let identity = payload
            .id_token
            .as_deref()
            .and_then(identity_from_id_token)
            .unwrap_or_else(|| format!("freecode:{}", self.installation));
        let mut meta = json!({
            "client_id": credential.client_id,
            "installation": self.installation,
            "auth_url": self.auth_url,
            "api_url": self.api_url,
            "version": self.version,
            "identity": identity,
        });
        // A failed probe is never stored; the next process just probes again.
        if let Some(machine) = &self.machine {
            meta["machine_identity"] = Value::String(machine.clone());
        }
        self.attempt.finish(NewCredential {
            identity,
            secret: credential.to_secret()?,
            meta,
        });
        Ok(())
    }
}

/// `sub` or `email` from the id token payload, for account dedupe. The token is
/// not verified here: it came straight from the auth server over TLS and is only
/// used as a display/lookup label.
fn identity_from_id_token(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let raw = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: Value = serde_json::from_slice(&raw).ok()?;
    claims
        .get("email")
        .and_then(Value::as_str)
        .or_else(|| claims.get("sub").and_then(Value::as_str))
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn first_non_empty(first: &str, second: &str) -> String {
    if first.is_empty() {
        second.to_string()
    } else {
        first.to_string()
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn identity_comes_from_the_id_token_claims() {
        let payload = URL_SAFE_NO_PAD.encode(br#"{"sub":"user-1","email":"a@example.com"}"#);
        let token = format!("header.{payload}.signature");
        assert_eq!(
            identity_from_id_token(&token).as_deref(),
            Some("a@example.com")
        );
        let payload = URL_SAFE_NO_PAD.encode(br#"{"sub":"user-1"}"#);
        let token = format!("header.{payload}.signature");
        assert_eq!(identity_from_id_token(&token).as_deref(), Some("user-1"));
        assert!(identity_from_id_token("garbage").is_none());
    }

    fn attempt(id: &str, expires_at_ms: i64) -> Arc<Attempt> {
        Arc::new(Attempt {
            id: id.to_string(),
            expires_at_ms,
            cancelled: AtomicBool::new(false),
            cancel_notify: tokio::sync::Notify::new(),
            state: Mutex::new(AttemptState::Pending),
        })
    }

    #[test]
    fn a_cancelled_attempt_is_not_overwritten_by_a_late_finish() {
        let cancelled = attempt("cancelled", now_ms() + 60_000);
        cancelled.cancelled.store(true, Ordering::SeqCst);
        cancelled.fail(ChatError::new(Kind::BadRequest, "login cancelled"));
        cancelled.finish(NewCredential {
            identity: "user".into(),
            secret: ob_core::Secret::new(b"{}".to_vec()),
            meta: json!({}),
        });
        assert!(
            matches!(cancelled.state(), LoginState::Failed(_)),
            "a late token response must not resurrect a cancelled login"
        );

        let live = attempt("live", now_ms() + 60_000);
        live.finish(NewCredential {
            identity: "user".into(),
            secret: ob_core::Secret::new(b"{}".to_vec()),
            meta: json!({}),
        });
        assert!(matches!(live.state(), LoginState::Done(_)));
    }

    #[test]
    fn finished_attempts_do_not_accumulate_forever() {
        let attempts = Attempts::default();
        let stale = now_ms() - RETAIN_AFTER_EXPIRY.as_millis() as i64 - 1;
        attempts.insert(attempt("stale", stale));
        attempts.insert(attempt("live", now_ms() + 60_000));
        assert!(
            attempts.get("stale").is_none(),
            "expired attempts are evicted"
        );
        assert!(attempts.get("live").is_some());

        let now = now_ms();
        for index in 0..(MAX_ATTEMPTS * 2) {
            attempts.insert(attempt(&format!("a{index}"), now + index as i64));
        }
        assert!(lock(&attempts.map).len() <= MAX_ATTEMPTS);
    }
}
