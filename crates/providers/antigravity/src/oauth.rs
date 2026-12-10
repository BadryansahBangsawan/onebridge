//! Google OAuth for the Antigravity provider: code exchange and single-flight token refresh.
//!
//! Refresh state lives here, not in the router: the provider saves the rotated pair through
//! `CredentialSink`, and parallel refreshes with the same refresh token are what Google answers
//! with `invalid_grant` (PRD §5.7/§5.6.1).

use std::time::Duration;

use base64::{
    Engine as _,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use ob_core::{ChatError, Kind};
use serde_json::Value;

use crate::{config::AntigravityConfig, credential::Credential};

const REFRESH_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn require_client_secret(config: &AntigravityConfig) -> Result<(), ChatError> {
    if config.client_secret.trim().is_empty() {
        return Err(ChatError::new(
            Kind::Auth,
            "Antigravity OAuth client secret is not configured (ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET)",
        )
        .with_code("oauth_client_secret_missing"));
    }
    Ok(())
}

/// Exchanges an authorization code from the loopback callback.
pub async fn exchange_code(
    client: &reqwest::Client,
    config: &AntigravityConfig,
    code: &str,
    redirect_uri: &str,
) -> Result<Credential, ChatError> {
    require_client_secret(config)?;
    let form = [
        ("code", code),
        ("client_id", &config.client_id),
        ("client_secret", &config.client_secret),
        ("redirect_uri", redirect_uri),
        ("grant_type", "authorization_code"),
    ];
    let response = client
        .post(&config.oauth_token_url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(form_body(&form))
        .timeout(REFRESH_TIMEOUT)
        .send()
        .await
        .map_err(ob_core::http::from_reqwest_error)?;
    let status = response.status().as_u16();
    let text = response
        .text()
        .await
        .map_err(ob_core::http::from_reqwest_error)?;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status != 200 {
        let code = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("token_exchange_failed");
        let kind = if status >= 500 {
            Kind::Upstream
        } else {
            Kind::Auth
        };
        return Err(ChatError::new(
            kind,
            format!("Antigravity token exchange failed ({status})"),
        )
        .with_code(code.to_string())
        .with_status(status));
    }
    credential_from_token_response(&value, None)
}

/// Refreshes an access token. Rotated refresh tokens replace the old one.
pub async fn refresh(
    client: &reqwest::Client,
    config: &AntigravityConfig,
    current: &Credential,
) -> Result<Credential, ChatError> {
    require_client_secret(config)?;
    let refresh_token = current
        .refresh_token
        .as_deref()
        .filter(|token| !token.trim().is_empty())
        .ok_or_else(|| {
            ChatError::new(Kind::Auth, "Antigravity credential has no refresh token")
                .with_code("refresh_token_missing")
        })?;
    let form = [
        ("client_id", config.client_id.as_str()),
        ("client_secret", config.client_secret.as_str()),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ];
    let response = client
        .post(&config.oauth_token_url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(form_body(&form))
        .timeout(REFRESH_TIMEOUT)
        .send()
        .await
        .map_err(ob_core::http::from_reqwest_error)?;
    let status = response.status().as_u16();
    let text = response
        .text()
        .await
        .map_err(ob_core::http::from_reqwest_error)?;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status != 200 {
        let code = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("refresh_failed");
        let kind = match code {
            "invalid_grant" | "refresh_token_reused" => Kind::Auth,
            _ if status == 400 || status == 401 => Kind::Auth,
            _ => Kind::Upstream,
        };
        return Err(
            ChatError::new(kind, format!("Antigravity token refresh failed: {code}"))
                .with_code(code.to_string())
                .with_status(status),
        );
    }
    credential_from_token_response(&value, Some(current))
}

fn form_body(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(key, value)| format!("{}={}", urlencode(key), urlencode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn urlencode(value: &str) -> String {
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

fn credential_from_token_response(
    value: &Value,
    previous: Option<&Credential>,
) -> Result<Credential, ChatError> {
    let access_token = value
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            ChatError::new(Kind::Auth, "Antigravity token response has no access token")
        })?;
    let expires_in = value
        .get("expires_in")
        .and_then(Value::as_i64)
        .unwrap_or(3600);
    let refresh_token = value
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| previous.and_then(|credential| credential.refresh_token.clone()));
    let email = value
        .get("id_token")
        .and_then(Value::as_str)
        .and_then(claims_email)
        .or_else(|| previous.and_then(|credential| credential.email.clone()));
    Ok(Credential {
        access_token: access_token.to_string(),
        refresh_token,
        expires_at_ms: crate::credential::now_ms() + expires_in.max(0) * 1000,
        email,
        project_id: previous.and_then(|credential| credential.project_id.clone()),
    })
}

/// The email claim of a Google id_token. The signature is not checked here: the token came
/// straight from Google's token endpoint over TLS, which is the same trust 9router-go uses.
pub fn claims_email(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| URL_SAFE.decode(payload))
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims
        .get("email")
        .and_then(Value::as_str)
        .filter(|email| !email.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    #[tokio::test]
    async fn missing_client_secret_fails_before_any_network_call() {
        // The token URL points at a closed port: reaching the network would be a transport
        // error, not the configuration error asserted here.
        let config = AntigravityConfig {
            oauth_token_url: "http://127.0.0.1:9/token".to_string(),
            // A release build carries a built-in secret; this case is a build without one.
            client_secret: String::new(),
            ..AntigravityConfig::default()
        };
        let client = reqwest::Client::new();
        let current = Credential {
            access_token: "a".to_string(),
            refresh_token: Some("r".to_string()),
            expires_at_ms: 0,
            email: None,
            project_id: None,
        };
        let Err(refreshed) = refresh(&client, &config, &current).await else {
            panic!("refresh must fail without a client secret");
        };
        assert_eq!(
            refreshed.code.as_deref(),
            Some("oauth_client_secret_missing")
        );
        let Err(exchanged) =
            exchange_code(&client, &config, "code", "http://127.0.0.1/callback").await
        else {
            panic!("code exchange must fail without a client secret");
        };
        assert_eq!(
            exchanged.code.as_deref(),
            Some("oauth_client_secret_missing")
        );
    }

    #[tokio::test]
    async fn non_json_oauth_503_preserves_upstream_status() {
        let upstream = ob_core::testkit::FakeUpstream::start(vec![
            ob_core::testkit::Fixture::new("POST", "/token", 503).chunk("<html>busy</html>", 0),
        ])
        .await
        .expect("fake upstream starts");
        let config = AntigravityConfig {
            oauth_token_url: format!("{}/token", upstream.base_url()),
            client_secret: "test-secret".to_string(),
            ..AntigravityConfig::default()
        };
        let client = reqwest::Client::new();
        let current = Credential {
            access_token: "a".to_string(),
            refresh_token: Some("r".to_string()),
            expires_at_ms: 0,
            email: None,
            project_id: None,
        };
        let err = refresh(&client, &config, &current)
            .await
            .expect_err("503 refresh must fail");
        assert_eq!(err.kind, Kind::Upstream);
        assert_eq!(err.upstream_status, Some(503));
    }
}
