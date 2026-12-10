//! Adding accounts by logging in (PRD §5.6.3). The flow's secrets (`poll_secret`, CDP port,
//! OAuth verifier) stay inside the provider; callers only see an opaque attempt id.

use serde::{Deserialize, Serialize};

use crate::{error::ChatError, secret::Secret};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LoginStart {
    pub label: Option<String>,
    pub group: Option<String>,
    pub proxy_url: Option<String>,
}

/// What the dashboard shows while a login runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LoginFlow {
    /// A local browser window opened on this machine (Gemini, Antigravity).
    Popup,
    /// Open `connect_url` in any browser and confirm `code` (FreePi).
    Url { connect_url: String, code: String },
    /// Open `auth_url` in any browser; after consent the browser lands on a loopback address
    /// that does not load, and the operator pastes that address back (Antigravity on a host
    /// without a display).
    Redirect { auth_url: String },
    /// Device code (FreePi via GitHub).
    DeviceCode {
        verification_uri: String,
        user_code: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoginAttempt {
    pub id: String,
    pub flow: LoginFlow,
    /// Unix milliseconds after which the attempt is abandoned.
    pub expires_at_ms: i64,
}

/// A credential produced by a finished login.
#[derive(Clone, Debug)]
pub struct NewCredential {
    /// Upstream identity used for dedupe: Google email, FreePi user id, …
    pub identity: String,
    pub secret: Secret,
    pub meta: serde_json::Value,
}

#[derive(Debug)]
pub enum LoginState {
    Pending,
    Done(NewCredential),
    Failed(ChatError),
}
