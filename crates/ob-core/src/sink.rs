//! Traits the provider and router crates call outward through. `onebridge` implements them
//! with `ob-store`, `ob-server`'s event bus and `ob-agy` when it assembles the app.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{account::AccountId, error::ChatError, secret::Secret};

/// Persists credentials that changed upstream (token refresh, cookie rotation).
#[async_trait]
pub trait CredentialSink: Send + Sync {
    async fn save(
        &self,
        account: &AccountId,
        secret: Secret,
        meta_patch: Option<serde_json::Value>,
    ) -> Result<(), ChatError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Warn,
    Error,
}

/// Something worth showing on the dashboard or sending to Telegram. Never holds secrets.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub ts_ms: i64,
    pub level: Level,
    /// Dotted kind, e.g. `account.status`, `cookie.rotate_failed`, `mcp.account_action`.
    pub kind: String,
    pub provider: Option<String>,
    pub account_id: Option<AccountId>,
    pub request_id: Option<String>,
    pub message: String,
    #[serde(default)]
    pub data: serde_json::Value,
}

/// Fire-and-forget: emitting never blocks a request and never fails it.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event);
}

/// Accounts temporarily owned by something outside the router (the `agy` CLI on the Mac).
pub trait AccountLease: Send + Sync {
    fn is_leased(&self, account: &AccountId) -> bool;
}
