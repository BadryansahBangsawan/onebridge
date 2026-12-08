//! Sign in with GitHub (PRD §5.6.3): `POST /auth/connect/start` + `POST /auth/connect/poll`,
//! with the GitHub device-code flow as the fallback when `connect/start` is unavailable.
//!
//! `poll_secret` stays in this module's memory; the dashboard only ever sees the opaque
//! attempt id, the confirmation code, and the `https://` connect URL.

use std::{
    collections::HashMap,
    sync::Mutex as StdMutex,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use base64::{
    Engine as _,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use ob_core::{
    ChatError, Kind, Secret,
    http::send_with_header_timeout,
    login::{LoginAttempt, LoginFlow, LoginStart, LoginState, NewCredential},
    provider::Loginer,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{chat::read_limited, error, provider::FreepiProvider};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TTL_MS: i64 = 30 * 60 * 1000;
const DEVICE_TTL_MS: i64 = 15 * 60 * 1000;

#[derive(Default)]
pub(crate) struct LoginStore {
    attempts: StdMutex<HashMap<String, Attempt>>,
    active: StdMutex<Option<String>>,
    start_lock: tokio::sync::Mutex<()>,
    poll_lock: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
struct Attempt {
    kind: AttemptKind,
    expires: Instant,
    expires_at_ms: i64,
    proxy: Option<String>,
    result: Option<NewCredential>,
}

#[derive(Clone)]
enum AttemptKind {
    Connect {
        poll_secret: String,
        /// `connect/start` issues a session id and `connect/poll` requires it next to the
        /// poll secret (live check 2026-12-07: the secret alone answers 400 "invalid body").
        session_id: String,
    },
    Device {
        session_id: String,
        consent_sent: bool,
    },
}

struct Started {
    kind: AttemptKind,
    flow: LoginFlow,
    ttl_ms: i64,
}

enum PollOutcome {
    Pending { consent_sent: bool },
    Token(String),
    Failed(ChatError),
}

#[async_trait]
impl Loginer for FreepiProvider {
    async fn start(&self, request: LoginStart) -> Result<LoginAttempt, ChatError> {
        let _start_guard = self.inner.login.start_lock.lock().await;
        let client = self.inner.client_for_proxy(request.proxy_url.as_deref())?;
        let now = Instant::now();
        let active_id = {
            let mut attempts = self
                .inner
                .login
                .attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            attempts.retain(|_, attempt| attempt.expires > now);
            let mut active = self
                .inner
                .login
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match active.as_ref() {
                Some(id) if attempts.contains_key(id) => Some(id.clone()),
                Some(_) => {
                    *active = None;
                    None
                }
                None => None,
            }
        };
        if active_id.is_some() {
            return Err(ChatError::new(
                Kind::BadRequest,
                "another FreePi login is already running",
            )
            .with_code("login_in_progress")
            .with_status(409));
        }

        let started = match self.connect_start(&client).await {
            Ok(started) => started,
            Err(connect_error) => match self.device_start(&client).await {
                Ok(started) => started,
                Err(_) => return Err(connect_error),
            },
        };

        let id = Uuid::new_v4().to_string();
        let expires_at_ms = error::now_ms() + started.ttl_ms;
        self.inner
            .login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                id.clone(),
                Attempt {
                    kind: started.kind,
                    expires: now + Duration::from_millis(started.ttl_ms.max(0) as u64),
                    expires_at_ms,
                    proxy: request.proxy_url,
                    result: None,
                },
            );
        *self
            .inner
            .login
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(id.clone());

        Ok(LoginAttempt {
            id,
            flow: started.flow,
            expires_at_ms,
        })
    }

    async fn poll(&self, attempt_id: &str) -> LoginState {
        let _single_poll = self.inner.login.poll_lock.lock().await;
        let attempt = self
            .inner
            .login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(attempt_id)
            .cloned();
        let Some(mut attempt) = attempt else {
            return LoginState::Failed(
                ChatError::new(Kind::Auth, "unknown FreePi login attempt")
                    .with_code("unknown_attempt"),
            );
        };
        if attempt.expires_at_ms <= error::now_ms() {
            self.remove(attempt_id);
            return LoginState::Failed(
                ChatError::new(Kind::Auth, "FreePi login attempt expired")
                    .with_code("login_expired"),
            );
        }
        if let Some(result) = attempt.result.clone() {
            return LoginState::Done(result);
        }
        let client = match self.inner.client_for_proxy(attempt.proxy.as_deref()) {
            Ok(client) => client,
            Err(error) => {
                self.remove(attempt_id);
                return LoginState::Failed(error);
            }
        };

        let outcome = match &attempt.kind {
            AttemptKind::Connect {
                poll_secret,
                session_id,
            } => self.poll_connect(&client, poll_secret, session_id).await,
            AttemptKind::Device {
                session_id,
                consent_sent,
            } => self.poll_device(&client, session_id, *consent_sent).await,
        };

        match outcome {
            PollOutcome::Pending { consent_sent } => {
                if let AttemptKind::Device {
                    consent_sent: stored,
                    ..
                } = &mut attempt.kind
                {
                    *stored = consent_sent;
                }
                self.put_back(attempt_id, attempt);
                LoginState::Pending
            }
            PollOutcome::Token(token) => match self.finish_login(&client, &token).await {
                Ok(credential) => {
                    attempt.result = Some(credential.clone());
                    self.put_back(attempt_id, attempt);
                    self.clear_active(attempt_id);
                    LoginState::Done(credential)
                }
                Err(error) => {
                    self.remove(attempt_id);
                    LoginState::Failed(error)
                }
            },
            PollOutcome::Failed(error) => {
                self.remove(attempt_id);
                LoginState::Failed(error)
            }
        }
    }

    async fn cancel(&self, attempt_id: &str) {
        self.remove(attempt_id);
    }

    async fn verify(
        &self,
        credential: &NewCredential,
        proxy_url: Option<&str>,
    ) -> Result<(), ChatError> {
        let token = credential
            .secret
            .expose_str()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                ChatError::new(Kind::Auth, "FreePi credential has no token")
                    .with_code("missing_token")
            })?;
        self.verify_token(token, proxy_url).await
    }
}

impl FreepiProvider {
    /// The `/me` check shared by the login flow and `Provider::check_credential`
    /// (PRD §5.6.3): a 2xx answer with `ok != false` proves the token, 401/403 rejects it.
    pub(crate) async fn verify_token(
        &self,
        token: &str,
        proxy_url: Option<&str>,
    ) -> Result<(), ChatError> {
        let client = self.inner.client_for_proxy(proxy_url)?;
        let (status, raw) = get_json(
            &client,
            &self.inner.cfg.base_url,
            "/me",
            Some(token),
            self.login_timeout(),
            self.inner.cfg.http.idle_timeout,
        )
        .await?;
        if status == 401 || status == 403 {
            return Err(
                ChatError::new(Kind::Auth, "FreePi token was rejected by /me")
                    .with_code("verify_failed")
                    .with_status(status),
            );
        }
        if !(200..300).contains(&status) {
            let headers = reqwest::header::HeaderMap::new();
            return Err(error::map_upstream(status, &headers, &raw, error::now_ms()));
        }
        let value: Value = serde_json::from_slice(&raw).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("freepi /me returned malformed JSON: {error}"),
            )
            .with_code("malformed_response")
        })?;
        if value.get("ok") == Some(&Value::Bool(false)) {
            return Err(
                ChatError::new(Kind::Auth, "FreePi token is not valid").with_code("verify_failed")
            );
        }
        Ok(())
    }

    fn login_timeout(&self) -> Duration {
        self.inner.cfg.http.header_timeout.min(LOGIN_TIMEOUT)
    }

    async fn connect_start(&self, client: &reqwest::Client) -> Result<Started, ChatError> {
        let payload = json!({ "consent_version": self.inner.cfg.consent_version });
        let (status, raw) = post_json(
            client,
            &self.inner.cfg.base_url,
            "/auth/connect/start",
            &payload,
            self.login_timeout(),
            self.inner.cfg.http.idle_timeout,
        )
        .await?;
        if !(200..300).contains(&status) {
            return Err(ChatError::new(
                Kind::Upstream,
                format!("freepi connect/start returned HTTP {status}"),
            )
            .with_status(status)
            .with_code("connect_start_failed"));
        }
        let value: Value = serde_json::from_slice(&raw).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("freepi connect/start returned malformed JSON: {error}"),
            )
            .with_code("connect_start_failed")
        })?;
        let poll_secret = string_field(&value, &["poll_secret", "secret", "poll_token"])
            .ok_or_else(|| missing("connect/start did not return a poll secret"))?;
        let session_id = string_field(&value, &["session_id"])
            .ok_or_else(|| missing("connect/start did not return a session id"))?;
        let confirm_code = string_field(&value, &["confirm_code", "user_code", "code"])
            .ok_or_else(|| missing("connect/start did not return a confirmation code"))?;
        let connect_url =
            string_field(&value, &["connect_url", "url", "verification_uri_complete"])
                .ok_or_else(|| missing("connect/start did not return a connect URL"))?;
        if !is_https(&connect_url) {
            return Err(missing("connect/start returned a non-https connect URL"));
        }
        let ttl_ms = value
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|seconds| *seconds > 0)
            .map(|seconds| seconds.saturating_mul(1000))
            .unwrap_or(CONNECT_TTL_MS)
            .min(CONNECT_TTL_MS);
        Ok(Started {
            kind: AttemptKind::Connect {
                poll_secret,
                session_id,
            },
            flow: LoginFlow::Url {
                connect_url,
                code: confirm_code,
            },
            ttl_ms,
        })
    }

    async fn device_start(&self, client: &reqwest::Client) -> Result<Started, ChatError> {
        let (status, raw) = post_json(
            client,
            &self.inner.cfg.base_url,
            "/auth/github/device",
            &json!({}),
            self.login_timeout(),
            self.inner.cfg.http.idle_timeout,
        )
        .await?;
        if !(200..300).contains(&status) {
            return Err(ChatError::new(
                Kind::Upstream,
                format!("freepi github/device returned HTTP {status}"),
            )
            .with_status(status)
            .with_code("device_start_failed"));
        }
        let value: Value = serde_json::from_slice(&raw).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("freepi github/device returned malformed JSON: {error}"),
            )
            .with_code("device_start_failed")
        })?;
        let session_id = string_field(&value, &["session_id"])
            .ok_or_else(|| missing("github/device did not return a session id"))?;
        let user_code = string_field(&value, &["user_code"])
            .ok_or_else(|| missing("github/device did not return a user code"))?;
        let verification_uri = string_field(&value, &["verification_uri"])
            .ok_or_else(|| missing("github/device did not return a verification URI"))?;
        if !is_https(&verification_uri) {
            return Err(missing(
                "github/device returned a non-https verification URI",
            ));
        }
        let ttl_ms = value
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|seconds| *seconds > 0)
            .map(|seconds| seconds.saturating_mul(1000))
            .unwrap_or(DEVICE_TTL_MS)
            .min(DEVICE_TTL_MS);
        Ok(Started {
            kind: AttemptKind::Device {
                session_id,
                consent_sent: false,
            },
            flow: LoginFlow::DeviceCode {
                verification_uri,
                user_code,
            },
            ttl_ms,
        })
    }

    async fn poll_connect(
        &self,
        client: &reqwest::Client,
        poll_secret: &str,
        session_id: &str,
    ) -> PollOutcome {
        let payload = json!({
            "poll_secret": poll_secret,
            "session_id": session_id,
        });
        let (status, raw) = match post_json(
            client,
            &self.inner.cfg.base_url,
            "/auth/connect/poll",
            &payload,
            self.login_timeout(),
            self.inner.cfg.http.idle_timeout,
        )
        .await
        {
            Ok(result) => result,
            // A transient login endpoint failure must not throw away the attempt.
            Err(_) => {
                return PollOutcome::Pending {
                    consent_sent: false,
                };
            }
        };
        poll_token_response(status, &raw).await
    }

    async fn poll_device(
        &self,
        client: &reqwest::Client,
        session_id: &str,
        consent_sent: bool,
    ) -> PollOutcome {
        let mut consent_sent = consent_sent;
        if !consent_sent {
            let payload = json!({
                "session_id": session_id,
                "consent_version": self.inner.cfg.consent_version,
            });
            match post_json(
                client,
                &self.inner.cfg.base_url,
                "/auth/consent",
                &payload,
                self.login_timeout(),
                self.inner.cfg.http.idle_timeout,
            )
            .await
            {
                Ok((status, _)) if (200..300).contains(&status) => consent_sent = true,
                Ok((status, raw)) if (400..500).contains(&status) => {
                    return PollOutcome::Failed(error::map_upstream(
                        status,
                        &reqwest::header::HeaderMap::new(),
                        &raw,
                        error::now_ms(),
                    ));
                }
                _ => {
                    return PollOutcome::Pending { consent_sent };
                }
            }
        }

        let payload = json!({ "session_id": session_id });
        let (status, raw) = match post_json(
            client,
            &self.inner.cfg.base_url,
            "/auth/token",
            &payload,
            self.login_timeout(),
            self.inner.cfg.http.idle_timeout,
        )
        .await
        {
            Ok(result) => result,
            Err(_) => {
                return PollOutcome::Pending { consent_sent };
            }
        };
        match poll_token_response(status, &raw).await {
            PollOutcome::Pending { .. } => PollOutcome::Pending { consent_sent },
            other => other,
        }
    }

    async fn finish_login(
        &self,
        client: &reqwest::Client,
        token: &str,
    ) -> Result<NewCredential, ChatError> {
        let claims = jwt_claims(token);
        let mut identity = claims.sub.clone();

        // Best effort: `/me` validates the fresh token and can supply the identity when the
        // JWT has no `sub`; `/me/stats` fills the tier and credit fields the account card and
        // credit-only model filter use.
        if let Ok((status, raw)) = get_json(
            client,
            &self.inner.cfg.base_url,
            "/me",
            Some(token),
            self.login_timeout(),
            self.inner.cfg.http.idle_timeout,
        )
        .await
        {
            if status == 401 || status == 403 {
                return Err(
                    ChatError::new(Kind::Auth, "the new FreePi token was rejected by /me")
                        .with_code("verify_failed")
                        .with_status(status),
                );
            }
            if (200..300).contains(&status)
                && let Ok(value) = serde_json::from_slice::<Value>(&raw)
            {
                if value.get("ok") == Some(&Value::Bool(false)) {
                    return Err(
                        ChatError::new(Kind::Auth, "the new FreePi token is not valid")
                            .with_code("verify_failed"),
                    );
                }
                if identity.is_none() {
                    identity =
                        string_field(&value, &["user_id", "sub", "email", "handle", "login"]);
                }
            }
        }

        let stats = match get_json(
            client,
            &self.inner.cfg.base_url,
            "/me/stats",
            Some(token),
            self.login_timeout(),
            self.inner.cfg.http.idle_timeout,
        )
        .await
        {
            Ok((status, raw)) if (200..300).contains(&status) => {
                serde_json::from_slice::<Value>(&raw).ok()
            }
            _ => None,
        };

        let Some(identity) = identity else {
            return Err(ChatError::new(
                Kind::Upstream,
                "the FreePi login token carried no user identity",
            )
            .with_code("missing_identity"));
        };

        let mut meta = json!({
            "user_id": identity,
            "consent_version": self.inner.cfg.consent_version,
            "session_id": Uuid::new_v4().to_string(),
            "auto_ad": true,
            "ad_context": "user_message",
        });
        if let Some(expires_at_ms) = claims.expires_at_ms {
            meta["token_expires_at"] = json!(expires_at_ms);
        }
        if let Some(stats) = stats {
            for field in ["tier", "lane", "refill_at"] {
                if let Some(value) = stats.get(field).and_then(Value::as_str) {
                    meta[field] = json!(value);
                }
            }
            for field in [
                "credit_credits",
                "remaining_credits_today",
                "allowance_credits",
            ] {
                if let Some(value) = stats.get(field).filter(|value| value.is_number()) {
                    meta[field] = value.clone();
                }
            }
        }

        Ok(NewCredential {
            identity,
            secret: Secret::new(token.as_bytes().to_vec()),
            meta,
        })
    }

    fn put_back(&self, attempt_id: &str, attempt: Attempt) {
        self.inner
            .login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(attempt_id.to_string(), attempt);
    }

    fn remove(&self, attempt_id: &str) {
        self.inner
            .login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(attempt_id);
        self.clear_active(attempt_id);
    }

    fn clear_active(&self, attempt_id: &str) {
        let mut active = self
            .inner
            .login
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if active.as_deref() == Some(attempt_id) {
            *active = None;
        }
    }
}

async fn poll_token_response(status: u16, raw: &[u8]) -> PollOutcome {
    // Transient upstream errors (including HTML 502/503 or plain-text 429) must not
    // abort an in-progress login attempt.
    if status == 429 || (500..600).contains(&status) {
        return PollOutcome::Pending {
            consent_sent: false,
        };
    }
    if status == 404 || status == 410 {
        return PollOutcome::Failed(
            ChatError::new(Kind::Auth, "FreePi login attempt expired upstream")
                .with_code("login_expired")
                .with_status(status),
        );
    }
    let value: Value = match serde_json::from_slice(raw) {
        Ok(value) => value,
        Err(error) => {
            if status == 403 {
                return PollOutcome::Failed(
                    ChatError::new(Kind::BadRequest, "FreePi login consent was not recorded")
                        .with_code("consent_required")
                        .with_status(status),
                );
            }
            return PollOutcome::Failed(
                ChatError::new(
                    Kind::Upstream,
                    format!("FreePi login poll returned malformed JSON: {error}"),
                )
                .with_code("malformed_response"),
            );
        }
    };
    if let Some(token) = string_field(&value, &["token"]) {
        return PollOutcome::Token(token);
    }
    let code = value
        .get("code")
        .or_else(|| value.pointer("/error/code"))
        .or_else(|| value.get("error"))
        .or_else(|| value.get("status"))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    if status == 403 || code.as_deref() == Some("consent_required") {
        return PollOutcome::Failed(
            ChatError::new(Kind::BadRequest, "FreePi login consent was not recorded")
                .with_code("consent_required")
                .with_status(status),
        );
    }
    if matches!(
        code.as_deref(),
        Some("authorization_pending" | "slow_down" | "pending")
    ) || status == 200
        || status == 202
    {
        return PollOutcome::Pending {
            consent_sent: false,
        };
    }
    if code.as_deref() == Some("expired_token") {
        return PollOutcome::Failed(
            ChatError::new(Kind::Auth, "FreePi login attempt expired upstream")
                .with_code("login_expired")
                .with_status(status),
        );
    }
    if code.as_deref() == Some("access_denied") {
        return PollOutcome::Failed(
            ChatError::new(Kind::Auth, "FreePi login was denied")
                .with_code("access_denied")
                .with_status(status),
        );
    }
    PollOutcome::Failed(error::map_upstream(
        status,
        &reqwest::header::HeaderMap::new(),
        raw,
        error::now_ms(),
    ))
}

async fn post_json(
    client: &reqwest::Client,
    base_url: &str,
    path: &str,
    payload: &Value,
    timeout: Duration,
    idle: Duration,
) -> Result<(u16, Vec<u8>), ChatError> {
    let request = client
        .post(format!("{}{path}", base_url.trim_end_matches('/')))
        .header("content-type", "application/json")
        .json(payload)
        .build()
        .map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("could not build the FreePi login request: {error}"),
            )
        })?;
    let response = send_with_header_timeout(client, request, timeout).await?;
    let status = response.status().as_u16();
    let raw = read_limited(response, 256 * 1024, idle).await?;
    Ok((status, raw))
}

async fn get_json(
    client: &reqwest::Client,
    base_url: &str,
    path: &str,
    bearer: Option<&str>,
    timeout: Duration,
    idle: Duration,
) -> Result<(u16, Vec<u8>), ChatError> {
    let mut builder = client.get(format!("{}{path}", base_url.trim_end_matches('/')));
    if let Some(token) = bearer {
        builder = builder.bearer_auth(token);
    }
    let request = builder.build().map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("could not build the FreePi request: {error}"),
        )
    })?;
    let response = send_with_header_timeout(client, request, timeout).await?;
    let status = response.status().as_u16();
    let raw = read_limited(response, 256 * 1024, idle).await?;
    Ok((status, raw))
}

fn string_field(value: &Value, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        value
            .get(*name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

fn is_https(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| url.scheme() == "https")
}

fn missing(message: &str) -> ChatError {
    ChatError::new(Kind::Upstream, message.to_string()).with_code("login_malformed")
}

#[derive(Default)]
struct Claims {
    sub: Option<String>,
    expires_at_ms: Option<i64>,
}

/// Reads `sub`/`exp` from the JWT payload without verifying it (PRD §5, M0 note). The token
/// is only stored, never trusted for a security decision here.
fn jwt_claims(token: &str) -> Claims {
    let Some(payload) = token.split('.').nth(1) else {
        return Claims::default();
    };
    let Ok(bytes) = URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| URL_SAFE.decode(payload))
    else {
        return Claims::default();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Claims::default();
    };
    Claims {
        sub: string_field(&value, &["sub"]),
        expires_at_ms: value
            .get("exp")
            .and_then(Value::as_i64)
            .map(|seconds| seconds.saturating_mul(1000)),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    #[test]
    fn jwt_claims_are_read_without_verification() {
        let payload = URL_SAFE_NO_PAD.encode(r#"{"sub":"user_1","exp":1767225600}"#);
        let token = format!("header.{payload}.signature");
        let claims = jwt_claims(&token);
        assert_eq!(claims.sub.as_deref(), Some("user_1"));
        assert_eq!(claims.expires_at_ms, Some(1_767_225_600_000));
        assert!(jwt_claims("not-a-jwt").sub.is_none());
    }

    #[test]
    fn only_https_urls_reach_the_dashboard() {
        assert!(is_https("https://freepi.ai/connect/abc"));
        assert!(!is_https("http://freepi.ai/connect/abc"));
        assert!(!is_https("javascript:alert(1)"));
    }
}
