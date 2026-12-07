//! The OAuth credential stored in `Account::secret`, and its refresh bookkeeping.

use ob_core::{Account, ChatError, Kind, Secret};
use serde::{Deserialize, Serialize};

/// Refresh this long before expiry (PRD §5.10: antigravity, 10 minutes).
pub const REFRESH_LEAD_MS: i64 = 10 * 60 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Credential {
    #[serde(default)]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix milliseconds.
    #[serde(default)]
    pub expires_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

impl Credential {
    /// Parses `Account::secret`. Accepts both the flat OneBridge JSON shape and the nested
    /// `agy` / `agy-profiler` token blob (`{"token":{"access_token","refresh_token","expiry"}}`).
    /// A malformed secret is an auth failure, never a panic.
    pub fn from_account(account: &Account) -> Result<Self, ChatError> {
        let credential = Self::from_secret(&account.secret, &account.meta)?;
        if credential.access_token.trim().is_empty() && !credential.can_refresh() {
            return Err(ChatError::new(
                Kind::Auth,
                "Antigravity credential has no access token or refresh token",
            ));
        }
        Ok(credential)
    }

    pub fn secret(&self) -> Result<Secret, ChatError> {
        serde_json::to_vec(self)
            .map(Secret::new)
            .map_err(|error| ChatError::new(Kind::Upstream, error.to_string()))
    }

    /// Parses a credential produced by the login flow or exported from `agy` / `agy-profiler`.
    pub fn from_secret(secret: &Secret, meta: &serde_json::Value) -> Result<Self, ChatError> {
        let text = secret.expose_str().ok_or_else(|| {
            ChatError::new(Kind::Auth, "Antigravity credential is not UTF-8 JSON")
        })?;
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|_| ChatError::new(Kind::Auth, "Antigravity credential is not valid JSON"))?;
        let mut credential = if let Some(token) = value.get("token").and_then(|v| v.as_object()) {
            let access_token = token
                .get("access_token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let refresh_token = token
                .get("refresh_token")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let expires_at_ms = token
                .get("expiry")
                .and_then(|v| v.as_str())
                .and_then(crate::time::rfc3339_ms)
                .or_else(|| token.get("expires_at_ms").and_then(|v| v.as_i64()))
                .unwrap_or(0);
            let email = value
                .get("email")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let project_id = value
                .get("project_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            Credential {
                access_token,
                refresh_token,
                expires_at_ms,
                email,
                project_id,
            }
        } else {
            serde_json::from_value(value).map_err(|_| {
                ChatError::new(Kind::Auth, "Antigravity credential is not valid JSON")
            })?
        };
        if credential.email.as_deref().unwrap_or("").trim().is_empty() {
            credential.email = meta
                .get("email")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .filter(|value| !value.trim().is_empty());
        }
        if credential
            .project_id
            .as_deref()
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            credential.project_id = meta
                .get("project_id")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .filter(|value| !value.trim().is_empty());
        }
        Ok(credential)
    }

    /// The token is empty or near expiry and a refresh is due.
    pub fn needs_refresh(&self, now_ms: i64) -> bool {
        self.access_token.trim().is_empty()
            || (self.expires_at_ms > 0 && self.expires_at_ms - REFRESH_LEAD_MS <= now_ms)
    }

    pub fn can_refresh(&self) -> bool {
        self.refresh_token
            .as_deref()
            .is_some_and(|token| !token.trim().is_empty())
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}
