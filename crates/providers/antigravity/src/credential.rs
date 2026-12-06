//! The OAuth credential stored in `Account::secret`, and its refresh bookkeeping.

use ob_core::{Account, ChatError, Kind, Secret};
use serde::{Deserialize, Serialize};

/// Refresh this long before expiry (PRD §5.10: antigravity, 10 minutes).
pub const REFRESH_LEAD_MS: i64 = 10 * 60 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Credential {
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
    /// Parses `Account::secret`. A malformed secret is an auth failure, never a panic.
    pub fn from_account(account: &Account) -> Result<Self, ChatError> {
        let text = account.secret.expose_str().ok_or_else(|| {
            ChatError::new(Kind::Auth, "Antigravity credential is not UTF-8 JSON")
        })?;
        let mut credential: Credential = serde_json::from_str(text)
            .map_err(|_| ChatError::new(Kind::Auth, "Antigravity credential is not valid JSON"))?;
        if credential.access_token.trim().is_empty() {
            return Err(ChatError::new(
                Kind::Auth,
                "Antigravity credential has no access token",
            ));
        }
        if credential
            .project_id
            .as_deref()
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            credential.project_id = account
                .meta
                .get("project_id")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .filter(|value| !value.trim().is_empty());
        }
        Ok(credential)
    }

    pub fn secret(&self) -> Result<Secret, ChatError> {
        serde_json::to_vec(self)
            .map(Secret::new)
            .map_err(|error| ChatError::new(Kind::Upstream, error.to_string()))
    }

    /// Parses a credential produced by the login flow.
    pub fn from_secret(secret: &Secret, meta: &serde_json::Value) -> Result<Self, ChatError> {
        let text = secret.expose_str().ok_or_else(|| {
            ChatError::new(Kind::Auth, "Antigravity credential is not UTF-8 JSON")
        })?;
        let mut credential: Credential = serde_json::from_str(text)
            .map_err(|_| ChatError::new(Kind::Auth, "Antigravity credential is not valid JSON"))?;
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

    /// The token is near expiry and a background refresh is due.
    pub fn needs_refresh(&self, now_ms: i64) -> bool {
        self.expires_at_ms > 0 && self.expires_at_ms - REFRESH_LEAD_MS <= now_ms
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
