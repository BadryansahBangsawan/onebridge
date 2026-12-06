//! The only module that touches `onebridge.db` (PRD §5.11).
//!
//! One file in WAL mode, one writer thread, a small reader pool. Secrets are sealed with
//! AES-256-GCM per row, with the row's id as associated data; the master key never enters
//! the database. Request logs go through a bounded channel to the writer and are dropped
//! (and counted) when it is full, so a request never waits for disk.

use std::path::{Path, PathBuf};

use ob_core::{Account, AccountId, AccountStatus, Event, Secret};
use serde::{Deserialize, Serialize};

mod error;
pub use error::StoreError;

pub type Result<T> = std::result::Result<T, StoreError>;

/// The 32-byte key that seals credentials. Loaded from the macOS Keychain (service
/// `onebridge`) or from a 0600 file (`ONEBRIDGE_MASTER_KEY_FILE`, systemd `LoadCredential`).
#[expect(dead_code, reason = "read by the ob-store implementation")]
pub struct MasterKey(Secret);

pub enum MasterKeySource<'a> {
    Keychain,
    File(&'a Path),
}

impl MasterKey {
    /// Loads the key, creating and saving a new random one when none exists yet.
    pub fn load_or_create(source: MasterKeySource<'_>) -> Result<Self> {
        let _ = source;
        todo!("ob-store piece")
    }

    /// Writes the key to a new 0600 file (`onebridge key export`). Refuses to overwrite.
    pub fn export(&self, path: &Path) -> Result<()> {
        let _ = path;
        todo!("ob-store piece")
    }
}

/// An account as stored, without its secret.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountRow {
    pub id: AccountId,
    pub provider: String,
    pub name: String,
    pub label: Option<String>,
    pub group: Option<String>,
    pub plan: Option<String>,
    pub priority: i32,
    pub disabled: bool,
    pub status: AccountStatus,
    pub status_reason: Option<String>,
    pub proxy_url: Option<String>,
    pub meta: serde_json::Value,
    pub last_used_at_ms: Option<i64>,
    /// Last four characters of the secret, for display.
    pub secret_last4: String,
}

/// Input to [`Store::upsert_account`]. Dedupe key: `(provider, identity)` when `identity` is
/// set, else `(provider, name)`. A re-login updates the existing row.
#[derive(Clone, Debug)]
pub struct NewAccount {
    pub provider: String,
    pub name: String,
    pub identity: Option<String>,
    pub label: Option<String>,
    pub group: Option<String>,
    pub plan: Option<String>,
    pub proxy_url: Option<String>,
    pub secret: Secret,
    pub meta: serde_json::Value,
}

/// Patch of owner-editable fields. `None` leaves a field unchanged.
#[derive(Clone, Debug, Default)]
pub struct AccountPatch {
    pub label: Option<Option<String>>,
    pub group: Option<Option<String>>,
    pub priority: Option<i32>,
    pub disabled: Option<bool>,
    pub status: Option<(AccountStatus, Option<String>)>,
    pub proxy_url: Option<Option<String>>,
    /// Merged into `meta` (JSON merge patch).
    pub meta_patch: Option<serde_json::Value>,
}

/// API key scopes (PRD §8). Admin is not a scope: it is the admin key only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "ref")]
pub enum Scope {
    Pool,
    Group(String),
    Account(AccountId),
    Mcp,
    McpAdmin,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    pub scopes: Vec<Scope>,
    pub created_at_ms: i64,
    pub last_used_at_ms: Option<i64>,
    pub revoked_at_ms: Option<i64>,
}

/// One row of the request log: metadata only, never prompt text.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RequestLog {
    pub id: String,
    pub ts_ms: i64,
    pub key_id: Option<String>,
    pub model: String,
    pub served_model: Option<String>,
    pub provider: Option<String>,
    pub account_id: Option<AccountId>,
    pub prompt_id: Option<String>,
    pub prompt_version: Option<i64>,
    pub status: u16,
    pub error_code: Option<String>,
    pub ttft_ms: Option<u32>,
    pub duration_ms: u32,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub tokens_cached: u64,
    pub tokens_reasoning: u64,
    pub failovers: u8,
}

#[derive(Clone, Debug, Default)]
pub struct RequestFilter {
    pub since_ms: Option<i64>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub status: Option<u16>,
    pub key_id: Option<String>,
    /// Keyset pagination: rows older than this id's timestamp.
    pub before_ts_ms: Option<i64>,
    pub limit: u32,
}

/// Cloneable handle. Cheap to clone; all clones share one writer and one reader pool.
#[derive(Clone)]
pub struct Store {
    _inner: std::sync::Arc<()>,
}

impl Store {
    /// Opens (or creates) the database, applies embedded migrations in order, and starts the
    /// writer thread. File mode 0600.
    pub fn open(path: &Path, key: MasterKey) -> Result<Self> {
        let _ = (path, key);
        todo!("ob-store piece")
    }

    // --- accounts ---------------------------------------------------------------------

    pub fn list_accounts(&self) -> Result<Vec<AccountRow>> {
        todo!("ob-store piece")
    }

    /// All enabled accounts with unsealed secrets, for the router snapshot.
    pub fn load_accounts(&self) -> Result<Vec<Account>> {
        todo!("ob-store piece")
    }

    pub fn upsert_account(&self, new: NewAccount) -> Result<AccountId> {
        let _ = new;
        todo!("ob-store piece")
    }

    pub fn update_account(&self, id: &AccountId, patch: AccountPatch) -> Result<()> {
        let _ = (id, patch);
        todo!("ob-store piece")
    }

    /// Replaces the sealed secret (token refresh, cookie rotation).
    pub fn save_secret(&self, id: &AccountId, secret: &Secret) -> Result<()> {
        let _ = (id, secret);
        todo!("ob-store piece")
    }

    pub fn delete_account(&self, id: &AccountId) -> Result<()> {
        let _ = id;
        todo!("ob-store piece")
    }

    // --- API keys ---------------------------------------------------------------------

    /// Creates a key and returns it with the plaintext token, shown once (`ob_<random>`).
    pub fn create_api_key(&self, name: &str, scopes: Vec<Scope>) -> Result<(ApiKey, Secret)> {
        let _ = (name, scopes);
        todo!("ob-store piece")
    }

    /// Looks a token up by its SHA-256 hash, compared in constant time. Revoked keys never
    /// match. Updates `last_used_at` in the background.
    pub fn verify_api_key(&self, token: &str) -> Result<Option<ApiKey>> {
        let _ = token;
        todo!("ob-store piece")
    }

    pub fn list_api_keys(&self) -> Result<Vec<ApiKey>> {
        todo!("ob-store piece")
    }

    pub fn revoke_api_key(&self, id: &str) -> Result<()> {
        let _ = id;
        todo!("ob-store piece")
    }

    // --- settings ---------------------------------------------------------------------

    pub fn setting(&self, key: &str) -> Result<Option<serde_json::Value>> {
        let _ = key;
        todo!("ob-store piece")
    }

    pub fn set_setting(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        let _ = (key, value);
        todo!("ob-store piece")
    }

    /// Sealed setting (Telegram bot token, R2 secret), AAD `setting:<key>`.
    pub fn secret_setting(&self, key: &str) -> Result<Option<Secret>> {
        let _ = key;
        todo!("ob-store piece")
    }

    pub fn set_secret_setting(&self, key: &str, value: &Secret) -> Result<()> {
        let _ = (key, value);
        todo!("ob-store piece")
    }

    // --- logs and events (written by the writer thread) ----------------------------------

    /// Never blocks. Returns `false` and counts a drop when the channel is full.
    pub fn log_request(&self, row: RequestLog) -> bool {
        let _ = row;
        todo!("ob-store piece")
    }

    /// Never blocks; same drop rule as `log_request`.
    pub fn append_event(&self, event: Event) -> bool {
        let _ = event;
        todo!("ob-store piece")
    }

    pub fn query_requests(&self, filter: &RequestFilter) -> Result<Vec<RequestLog>> {
        let _ = filter;
        todo!("ob-store piece")
    }

    pub fn recent_events(&self, limit: u32) -> Result<Vec<Event>> {
        let _ = limit;
        todo!("ob-store piece")
    }

    /// Rows dropped because the writer channel was full, since start.
    pub fn dropped_writes(&self) -> u64 {
        todo!("ob-store piece")
    }

    // --- maintenance --------------------------------------------------------------------

    /// `VACUUM INTO` a temp file, `PRAGMA quick_check`, atomic rename to
    /// `<dir>/onebridge-YYYYMMDD.db` (0600), keep the newest `keep` snapshots.
    pub fn backup(&self, dir: &Path, keep: usize) -> Result<PathBuf> {
        let _ = (dir, keep);
        todo!("ob-store piece")
    }

    /// Deletes request rows older than the retention and refreshes `usage_daily`.
    pub fn rollup_and_prune(&self, retention_days: u32) -> Result<()> {
        let _ = retention_days;
        todo!("ob-store piece")
    }

    /// Flushes the writer and closes the database. Called on shutdown.
    pub fn close(self) -> Result<()> {
        todo!("ob-store piece")
    }
}
