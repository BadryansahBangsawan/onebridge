//! The only module that touches `onebridge.db` (PRD §5.11).
//!
//! One file in WAL mode, one writer thread, a small reader pool. Secrets are sealed with
//! AES-256-GCM per row, with the row's id as associated data; the master key never enters
//! the database. Request logs go through a bounded channel to the writer and are dropped
//! (and counted) when it is full, so a request never waits for disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ob_core::{Account, AccountId, AccountStatus, Caps, Event, Model, Quota, QuotaBucket, Secret};
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

mod db;
mod error;
mod key;
mod writer;

pub use error::StoreError;
use key::Sealer;

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// The 32-byte key that seals credentials. Loaded from the macOS Keychain (service
/// `onebridge`) or from a 0600 file (`ONEBRIDGE_MASTER_KEY_FILE`, systemd `LoadCredential`).
pub struct MasterKey(Secret);

pub enum MasterKeySource<'a> {
    Keychain,
    File(&'a Path),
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
    pub created_at_ms: i64,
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
    pub plan: Option<Option<String>>,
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

/// One catalog row, with the sync state the dashboard shows (PRD §5.6.2).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelRow {
    pub provider: String,
    pub id: String,
    pub display: Option<String>,
    pub context: Option<u32>,
    pub caps: Caps,
    /// `new`, `active` or `gone`.
    pub state: String,
    pub first_seen_at_ms: i64,
    pub last_seen_at_ms: i64,
    pub missed_syncs: u32,
}

/// Result of one catalog sync: models inserted and models that just became `gone`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub added: usize,
    pub removed: usize,
}

/// One alias row (PRD §6.1): a model alias or an old client prefix.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AliasRow {
    /// `model` or `prefix`.
    pub kind: String,
    pub provider: Option<String>,
    pub from: String,
    pub to: String,
}

/// One registered OpenAI-compatible upstream, as the admin API and the assembly see it.
#[derive(Clone, Debug)]
pub struct ProviderInstanceRow {
    pub id: String,
    pub kind: String,
    pub base_url: String,
    /// `bearer`, `header` or `none`.
    pub auth_kind: String,
    pub auth_header: Option<String>,
    pub secret: Option<Secret>,
    pub headers: std::collections::BTreeMap<String, String>,
    /// `fetch` or `static`.
    pub model_source: String,
    /// Upstream ids for `model_source = static`.
    pub models: Vec<String>,
    /// `passthrough` or `strict`.
    pub mode: String,
    pub egress: Option<String>,
    pub rpm: Option<u32>,
    pub concurrency: Option<usize>,
    pub disabled: bool,
    pub display: Option<String>,
}

/// Input to [`Store::upsert_provider_instance`]. `secret` is sealed on write.
#[derive(Clone, Debug)]
pub struct NewProviderInstance {
    pub id: String,
    pub kind: String,
    pub base_url: String,
    pub auth_kind: String,
    pub auth_header: Option<String>,
    pub secret: Option<Secret>,
    pub headers: std::collections::BTreeMap<String, String>,
    pub model_source: String,
    pub models: Vec<String>,
    pub mode: String,
    pub egress: Option<String>,
    pub rpm: Option<u32>,
    pub concurrency: Option<usize>,
    pub disabled: bool,
    pub display: Option<String>,
}

/// Cloneable handle. Cheap to clone; all clones share one writer and one reader pool.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    sealer: Arc<Sealer>,
    writer: Mutex<Option<WriterHandle>>,
    readers: db::ReaderPool,
    dropped: AtomicU64,
}

struct WriterHandle {
    sender: SyncSender<writer::Msg>,
    join: std::thread::JoinHandle<()>,
}

const READER_CONNECTIONS: usize = 3;

impl Store {
    /// Opens (or creates) the database, applies embedded migrations in order, and starts the
    /// writer thread. File mode 0600.
    pub fn open(path: &Path, key: MasterKey) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let mut conn = db::open_connection(path)?;
        db::restrict_file(path)?;
        db::migrate(&mut conn)?;
        db::restrict_db(path)?;

        let sealer = Arc::new(Sealer::new(&key.0)?);
        let (sender, receiver) = std::sync::mpsc::sync_channel(writer::QUEUE_CAPACITY);
        let join = std::thread::Builder::new()
            .name("ob-store-writer".into())
            .spawn(move || writer::run(receiver, conn))?;
        let writer = WriterHandle { sender, join };
        let readers = db::ReaderPool::new(path, READER_CONNECTIONS)?;
        Ok(Self {
            inner: Arc::new(Inner {
                sealer,
                writer: Mutex::new(Some(writer)),
                readers,
                dropped: AtomicU64::new(0),
            }),
        })
    }

    // --- accounts ---------------------------------------------------------------------

    pub fn list_accounts(&self) -> Result<Vec<AccountRow>> {
        let raw = self.query_accounts("")?;
        raw.into_iter()
            .map(|row| row.into_row(&self.inner.sealer))
            .collect()
    }

    /// All enabled accounts with unsealed secrets, for the router snapshot.
    pub fn load_accounts(&self) -> Result<Vec<Account>> {
        let raw = self.query_accounts("WHERE disabled = 0")?;
        raw.into_iter()
            .map(|row| row.into_account(&self.inner.sealer))
            .collect()
    }

    pub fn upsert_account(&self, new: NewAccount) -> Result<AccountId> {
        let sealer = Arc::clone(&self.inner.sealer);
        self.write(move |conn| {
            let existing = if let Some(identity) = new.identity.as_deref() {
                conn.query_row(
                    "SELECT id FROM accounts WHERE provider = ?1 AND identity = ?2",
                    params![new.provider, identity],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            } else {
                conn.query_row(
                    "SELECT id FROM accounts WHERE provider = ?1 AND name = ?2",
                    params![new.provider, new.name],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
            };
            let meta = new.meta.to_string();
            let now = db::now_ms();
            if let Some(existing) = existing {
                let id = AccountId(existing);
                let sealed = sealer.seal(&format!("account:{}", id.0), new.secret.expose())?;
                // A successful re-login clears a health failure (expired, cooling, exhausted…),
                // but the owner's quarantine and pause stay until the owner lifts them
                // (PRD §5.5 and §5.9).
                conn.execute(
                    "UPDATE accounts SET
                        status_reason = CASE WHEN status IN ('quarantined', 'paused')
                            THEN status_reason ELSE NULL END,
                        status = CASE WHEN status IN ('quarantined', 'paused')
                            THEN status ELSE 'active' END,
                        secret = ?1, meta = ?2, identity = COALESCE(?3, identity),
                        label = COALESCE(?4, label), group_name = COALESCE(?5, group_name),
                        plan = COALESCE(?6, plan), proxy_url = COALESCE(?7, proxy_url),
                        updated_at = ?8
                     WHERE id = ?9",
                    params![
                        sealed,
                        meta,
                        new.identity,
                        new.label,
                        new.group,
                        new.plan,
                        new.proxy_url,
                        now,
                        id.0,
                    ],
                )?;
                Ok(id)
            } else {
                let id = AccountId(format!("acc_{}", random_text(12)));
                let sealed = sealer.seal(&format!("account:{}", id.0), new.secret.expose())?;
                conn.execute(
                    "INSERT INTO accounts (
                        id, provider, name, identity, label, group_name, plan, priority, disabled,
                        status, status_reason, proxy_url, secret, meta, last_used_at, created_at,
                        updated_at
                     ) VALUES (
                        ?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, 0, 'active', NULL, ?8, ?9, ?10, NULL,
                        ?11, ?11
                     )",
                    params![
                        id.0,
                        new.provider,
                        new.name,
                        new.identity,
                        new.label,
                        new.group,
                        new.plan,
                        new.proxy_url,
                        sealed,
                        meta,
                        now,
                    ],
                )?;
                Ok(id)
            }
        })
    }

    pub fn update_account(&self, id: &AccountId, patch: AccountPatch) -> Result<()> {
        let id = id.0.clone();
        self.write(move |conn| {
            let mut sets: Vec<&str> = Vec::new();
            let mut values: Vec<Value> = Vec::new();
            if let Some(label) = patch.label {
                sets.push("label = ?");
                values.push(optional_text(label));
            }
            if let Some(group) = patch.group {
                sets.push("group_name = ?");
                values.push(optional_text(group));
            }
            if let Some(priority) = patch.priority {
                sets.push("priority = ?");
                values.push(Value::Integer(i64::from(priority)));
            }
            if let Some(disabled) = patch.disabled {
                sets.push("disabled = ?");
                values.push(Value::Integer(i64::from(disabled)));
            }
            if let Some((status, reason)) = patch.status {
                sets.push("status = ?");
                values.push(Value::Text(status_str(status).into()));
                sets.push("status_reason = ?");
                values.push(optional_text(reason));
            }
            if let Some(proxy_url) = patch.proxy_url {
                sets.push("proxy_url = ?");
                values.push(optional_text(proxy_url));
            }
            if let Some(plan) = patch.plan {
                sets.push("plan = ?");
                values.push(optional_text(plan));
            }
            if let Some(meta_patch) = patch.meta_patch {
                let current: Option<String> = conn
                    .query_row("SELECT meta FROM accounts WHERE id = ?1", [&id], |row| {
                        row.get(0)
                    })
                    .optional()?;
                let current = current.ok_or_else(|| StoreError::NotFound(id.clone()))?;
                let mut meta: serde_json::Value = serde_json::from_str(&current)?;
                merge_patch(&mut meta, meta_patch);
                sets.push("meta = ?");
                values.push(Value::Text(meta.to_string()));
            }
            if sets.is_empty() {
                let exists: Option<i64> = conn
                    .query_row("SELECT 1 FROM accounts WHERE id = ?1", [&id], |row| {
                        row.get(0)
                    })
                    .optional()?;
                return exists
                    .map(|_| ())
                    .ok_or_else(|| StoreError::NotFound(id.clone()));
            }
            sets.push("updated_at = ?");
            values.push(Value::Integer(db::now_ms()));
            values.push(Value::Text(id.clone()));
            let sql = format!("UPDATE accounts SET {} WHERE id = ?", sets.join(", "));
            let changed = conn.execute(&sql, params_from_iter(values.iter()))?;
            if changed == 0 {
                return Err(StoreError::NotFound(id));
            }
            Ok(())
        })
    }

    /// Replaces the sealed secret (token refresh, cookie rotation).
    pub fn save_secret(&self, id: &AccountId, secret: &Secret) -> Result<()> {
        let sealed = self
            .inner
            .sealer
            .seal(&format!("account:{}", id.0), secret.expose())?;
        let id = id.0.clone();
        self.write(move |conn| {
            let changed = conn.execute(
                "UPDATE accounts SET secret = ?1, updated_at = ?2 WHERE id = ?3",
                params![sealed, db::now_ms(), id],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(id));
            }
            Ok(())
        })
    }

    pub fn delete_account(&self, id: &AccountId) -> Result<()> {
        let id = id.0.clone();
        self.write(move |conn| {
            let changed = conn.execute("DELETE FROM accounts WHERE id = ?1", [&id])?;
            if changed == 0 {
                return Err(StoreError::NotFound(id));
            }
            Ok(())
        })
    }

    // --- API keys ---------------------------------------------------------------------

    /// Creates a key and returns it with the plaintext token, shown once (`ob_<random>`).
    pub fn create_api_key(&self, name: &str, scopes: Vec<Scope>) -> Result<(ApiKey, Secret)> {
        let token = format!("ob_{}", random_text(32));
        let hash = Sha256::digest(token.as_bytes()).to_vec();
        let id = format!("key_{}", random_text(12));
        let name = name.to_owned();
        let scopes_json = serde_json::to_string(&scopes)?;
        let now = db::now_ms();
        let key = ApiKey {
            id: id.clone(),
            name: name.clone(),
            scopes: scopes.clone(),
            created_at_ms: now,
            last_used_at_ms: None,
            revoked_at_ms: None,
        };
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO api_keys (id, name, hash, scopes, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, name, hash, scopes_json, now],
            )?;
            Ok(())
        })?;
        Ok((key, Secret::new(token)))
    }

    /// Looks a token up by its SHA-256 hash, compared in constant time. Revoked keys never
    /// match. Updates `last_used_at` in the background.
    pub fn verify_api_key(&self, token: &str) -> Result<Option<ApiKey>> {
        if !token.starts_with("ob_") {
            return Ok(None);
        }
        let digest = Sha256::digest(token.as_bytes());
        let raw = self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name, scopes, created_at, last_used_at, revoked_at, hash
                 FROM api_keys WHERE revoked_at IS NULL",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(RawApiKey {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    scopes: row.get(2)?,
                    created_at: row.get(3)?,
                    last_used_at: row.get(4)?,
                    revoked_at: row.get(5)?,
                    hash: row.get(6)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })?;
        let mut matched: Option<ApiKey> = None;
        for candidate in raw {
            let same: bool = candidate.hash.len() == digest.len()
                && bool::from(candidate.hash.as_slice().ct_eq(digest.as_slice()));
            if same && matched.is_none() {
                matched = Some(candidate.into_key()?);
            }
        }
        if let Some(key) = &matched {
            self.touch_key(&key.id);
        }
        Ok(matched)
    }

    pub fn list_api_keys(&self) -> Result<Vec<ApiKey>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name, scopes, created_at, last_used_at, revoked_at
                 FROM api_keys ORDER BY created_at, id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(RawApiKey {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    scopes: row.get(2)?,
                    created_at: row.get(3)?,
                    last_used_at: row.get(4)?,
                    revoked_at: row.get(5)?,
                    hash: Vec::new(),
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?.into_key()?);
            }
            Ok(out)
        })
    }

    pub fn revoke_api_key(&self, id: &str) -> Result<()> {
        let id = id.to_owned();
        self.write(move |conn| {
            let changed = conn.execute(
                "UPDATE api_keys SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
                params![db::now_ms(), id],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(id));
            }
            Ok(())
        })
    }

    // --- settings ---------------------------------------------------------------------

    pub fn setting(&self, key: &str) -> Result<Option<serde_json::Value>> {
        let value: Option<String> = self.inner.readers.with(|conn| {
            Ok(conn
                .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                    row.get(0)
                })
                .optional()?)
        })?;
        match value {
            Some(value) => Ok(Some(serde_json::from_str(&value)?)),
            None => Ok(None),
        }
    }

    pub fn set_setting(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        let key = key.to_owned();
        let value = value.to_string();
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value,
                    updated_at = excluded.updated_at",
                params![key, value, db::now_ms()],
            )?;
            Ok(())
        })
    }

    /// Sealed setting (Telegram bot token, R2 secret), AAD `setting:<key>`.
    pub fn secret_setting(&self, key: &str) -> Result<Option<Secret>> {
        let sealed: Option<Vec<u8>> = self.inner.readers.with(|conn| {
            Ok(conn
                .query_row("SELECT secret FROM settings WHERE key = ?1", [key], |row| {
                    row.get(0)
                })
                .optional()?)
        })?;
        match sealed {
            Some(sealed) => Ok(Some(
                self.inner.sealer.open(&format!("setting:{key}"), &sealed)?,
            )),
            None => Ok(None),
        }
    }

    pub fn set_secret_setting(&self, key: &str, value: &Secret) -> Result<()> {
        let key = key.to_owned();
        let sealed = self
            .inner
            .sealer
            .seal(&format!("setting:{key}"), value.expose())?;
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO settings (key, secret, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (key) DO UPDATE SET secret = excluded.secret,
                    updated_at = excluded.updated_at",
                params![key, sealed, db::now_ms()],
            )?;
            Ok(())
        })
    }

    // --- logs and events (written by the writer thread) ----------------------------------

    // --- M1 admin: accounts, quota, catalog, aliases, instances ------------------------

    /// One account with its unsealed secret, including a disabled (paused) one. Admin actions
    /// need the secret even when the router would not route to it.
    pub fn load_account(&self, id: &AccountId) -> Result<Account> {
        let id = id.0.clone();
        self.inner.readers.with(|conn| {
            let raw = conn
                .query_row(
                    "SELECT id, provider, name, label, group_name, plan, priority, disabled,
                            status, status_reason, proxy_url, meta, last_used_at, secret, created_at
                     FROM accounts WHERE id = ?1",
                    [&id],
                    RawAccount::from_row,
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound(id.clone()))?;
            raw.into_account(&self.inner.sealer)
        })
    }

    /// Replace an account's quota buckets (PRD §5.11). One transaction, so the dashboard
    /// never sees a half-replaced set.
    pub fn save_quota(&self, id: &AccountId, quota: &Quota) -> Result<()> {
        let id = id.0.clone();
        let buckets = quota.buckets.clone();
        let now = db::now_ms();
        self.write(move |conn| {
            conn.execute("DELETE FROM quota_buckets WHERE account_id = ?1", [&id])?;
            for bucket in &buckets {
                conn.execute(
                    "INSERT INTO quota_buckets
                        (account_id, bucket, \"group\", remaining, total, reset_at, synthetic,
                         fetched_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        id,
                        bucket.bucket,
                        bucket.group.as_deref().unwrap_or(""),
                        bucket.remaining,
                        bucket.total,
                        bucket.reset_at_ms,
                        i64::from(bucket.synthetic),
                        now,
                    ],
                )?;
            }

            Ok(())
        })
    }

    /// Every stored quota bucket, for the router snapshot after a restart or rebuild.
    pub fn quotas(&self) -> Result<Vec<(AccountId, Quota)>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT account_id, bucket, \"group\", remaining, total, reset_at, synthetic
                 FROM quota_buckets",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    AccountId(row.get::<_, String>(0)?),
                    QuotaBucket {
                        bucket: row.get(1)?,
                        group: {
                            let group: String = row.get(2)?;
                            (!group.is_empty()).then_some(group)
                        },
                        remaining: row.get(3)?,
                        total: row.get(4)?,
                        reset_at_ms: row.get(5)?,
                        synthetic: row.get::<_, i64>(6)? != 0,
                    },
                ))
            })?;
            let mut out: Vec<(AccountId, Quota)> = Vec::new();
            for row in rows {
                let (account, bucket) = row?;
                match out.iter_mut().find(|(id, _)| id == &account) {
                    Some((_, quota)) => quota.buckets.push(bucket),
                    None => out.push((
                        account,
                        Quota {
                            buckets: vec![bucket],
                        },
                    )),
                }
            }
            Ok(out)
        })
    }

    /// Upsert one provider's catalog and advance sync state (PRD §5.6.2): a model seen for
    /// the first time is `new`, one present on a later sync becomes `active`, and a model
    /// missing from two syncs in a row becomes `gone` without being deleted.
    pub fn sync_models(&self, provider: &str, models: &[Model]) -> Result<SyncOutcome> {
        let provider = provider.to_string();
        let models = models.to_vec();
        let now = db::now_ms();
        self.write(move |conn| {
            let mut existing: std::collections::HashMap<String, (String, u32)> =
                std::collections::HashMap::new();
            {
                let mut stmt =
                    conn.prepare("SELECT id, state, missed_syncs FROM models WHERE provider = ?1")?;
                let rows = stmt.query_map([&provider], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? as u32,
                    ))
                })?;
                for row in rows {
                    let (id, state, missed) = row?;
                    existing.insert(id, (state, missed));
                }
            }
            let mut outcome = SyncOutcome::default();
            for model in &models {
                let caps = serde_json::to_string(&model.caps)?;
                match existing.get(&model.id) {
                    None => {
                        conn.execute(
                            "INSERT INTO models
                                (provider, id, display, context, caps, state, first_seen_at,
                                 last_seen_at, missed_syncs)
                             VALUES (?1, ?2, ?3, ?4, ?5, 'new', ?6, ?6, 0)",
                            params![provider, model.id, model.display, model.context, caps, now],
                        )?;
                        outcome.added += 1;
                    }
                    Some((state, _)) => {
                        // `gone` that came back is active again; `new` graduates on the next
                        // sync so the dashboard keeps the badge for one interval.
                        let next = if state == "new" || state == "gone" {
                            "active"
                        } else {
                            state.as_str()
                        };
                        conn.execute(
                            "UPDATE models SET display = ?3, context = ?4, caps = ?5, state = ?6,
                                 last_seen_at = ?7, missed_syncs = 0
                             WHERE provider = ?1 AND id = ?2",
                            params![
                                provider,
                                model.id,
                                model.display,
                                model.context,
                                caps,
                                next,
                                now
                            ],
                        )?;
                    }
                }
            }
            for (id, (state, missed)) in existing {
                if models.iter().any(|model| model.id == id) {
                    continue;
                }
                let missed = missed.saturating_add(1);
                let mut next = state.as_str();
                if missed >= 2 && state != "gone" {
                    next = "gone";
                    outcome.removed += 1;
                }
                conn.execute(
                    "UPDATE models SET missed_syncs = ?3, state = ?4
                     WHERE provider = ?1 AND id = ?2",
                    params![provider, id, missed as i64, next],
                )?;
            }

            Ok(outcome)
        })
    }

    pub fn list_models(&self, provider: Option<&str>) -> Result<Vec<ModelRow>> {
        let provider = provider.map(str::to_string);
        self.inner.readers.with(|conn| {
            let sql = if provider.is_some() {
                "SELECT provider, id, display, context, caps, state, first_seen_at, last_seen_at,
                        missed_syncs
                 FROM models WHERE provider = ?1 ORDER BY provider, id"
            } else {
                "SELECT provider, id, display, context, caps, state, first_seen_at, last_seen_at,
                        missed_syncs
                 FROM models ORDER BY provider, id"
            };
            let mut stmt = conn.prepare(sql)?;
            let map = |row: &rusqlite::Row<'_>| -> rusqlite::Result<ModelRow> {
                let caps: String = row.get(4)?;
                Ok(ModelRow {
                    provider: row.get(0)?,
                    id: row.get(1)?,
                    display: row.get(2)?,
                    context: row.get::<_, Option<i64>>(3)?.map(|value| value as u32),
                    caps: serde_json::from_str(&caps).unwrap_or_default(),
                    state: row.get(5)?,
                    first_seen_at_ms: row.get(6)?,
                    last_seen_at_ms: row.get(7)?,
                    missed_syncs: row.get::<_, i64>(8)? as u32,
                })
            };
            let mut out = Vec::new();
            if let Some(provider) = provider {
                let rows = stmt.query_map([provider], map)?;
                for row in rows {
                    out.push(row?);
                }
            } else {
                let rows = stmt.query_map([], map)?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        })
    }

    /// Catalog as the router publishes it: models that are not `gone`.
    pub fn router_models(&self, provider: &str) -> Result<Vec<Model>> {
        Ok(self
            .list_models(Some(provider))?
            .into_iter()
            .filter(|row| row.state != "gone")
            .map(|row| Model {
                id: row.id,
                display: row.display,
                context: row.context,
                caps: row.caps,
            })
            .collect())
    }

    pub fn aliases(&self) -> Result<Vec<AliasRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT kind, provider, \"from\", \"to\" FROM aliases
                 ORDER BY kind, COALESCE(provider, ''), \"from\"",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(AliasRow {
                    kind: row.get(0)?,
                    provider: row.get(1)?,
                    from: row.get(2)?,
                    to: row.get(3)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn provider_instances(&self) -> Result<Vec<ProviderInstanceRow>> {
        let sealer = &self.inner.sealer;
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, kind, base_url, auth_kind, auth_header, secret, headers, model_source,
                        models, mode, egress, rpm, concurrency, disabled, display
                 FROM provider_instances ORDER BY id",
            )?;
            let rows = stmt.query_map([], |row| {
                let id: String = row.get(0)?;
                let secret: Option<Vec<u8>> = row.get(5)?;
                let headers: String = row.get(6)?;
                let models: String = row.get(8)?;
                Ok(ProviderInstanceRow {
                    id: id.clone(),
                    kind: row.get(1)?,
                    base_url: row.get(2)?,
                    auth_kind: row.get(3)?,
                    auth_header: row.get(4)?,
                    // Unsealing is done below, outside the rusqlite closure.
                    secret: secret.map(|_| Secret::new(Vec::new())),
                    headers: serde_json::from_str(&headers).unwrap_or_default(),
                    model_source: row.get(7)?,
                    models: serde_json::from_str(&models).unwrap_or_default(),
                    mode: row.get(9)?,
                    egress: row.get(10)?,
                    rpm: row.get::<_, Option<i64>>(11)?.map(|value| value as u32),
                    concurrency: row.get::<_, Option<i64>>(12)?.map(|value| value as usize),
                    disabled: row.get::<_, i64>(13)? != 0,
                    display: row.get(14)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                let mut instance = row?;
                if instance.secret.is_some() {
                    let sealed: Vec<u8> = conn.query_row(
                        "SELECT secret FROM provider_instances WHERE id = ?1",
                        [&instance.id],
                        |row| row.get(0),
                    )?;
                    instance.secret =
                        Some(sealer.open(&format!("instance:{}", instance.id), &sealed)?);
                }
                out.push(instance);
            }
            Ok(out)
        })
    }

    pub fn upsert_provider_instance(&self, instance: NewProviderInstance) -> Result<()> {
        let sealer = Arc::clone(&self.inner.sealer);
        self.write(move |conn| {
            let sealed = match &instance.secret {
                Some(secret) => Some(
                    sealer
                        .seal(&format!("instance:{}", instance.id), secret.expose())?
                        .to_vec(),
                ),
                None => None,
            };
            let headers = serde_json::to_string(&instance.headers)?;
            let models = serde_json::to_string(&instance.models)?;
            conn.execute(
                "INSERT INTO provider_instances
                    (id, kind, base_url, auth_kind, auth_header, secret, headers, model_source,
                     models, mode, egress, rpm, concurrency, disabled, display)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(id) DO UPDATE SET
                    kind = excluded.kind,
                    base_url = excluded.base_url,
                    auth_kind = excluded.auth_kind,
                    auth_header = excluded.auth_header,
                    secret = COALESCE(excluded.secret, provider_instances.secret),
                    headers = excluded.headers,
                    model_source = excluded.model_source,
                    models = excluded.models,
                    mode = excluded.mode,
                    egress = excluded.egress,
                    rpm = excluded.rpm,
                    concurrency = excluded.concurrency,
                    disabled = excluded.disabled,
                    display = excluded.display",
                params![
                    instance.id,
                    instance.kind,
                    instance.base_url,
                    instance.auth_kind,
                    instance.auth_header,
                    sealed,
                    headers,
                    instance.model_source,
                    models,
                    instance.mode,
                    instance.egress,
                    instance.rpm.map(i64::from),
                    instance.concurrency.map(|value| value as i64),
                    i64::from(instance.disabled),
                    instance.display,
                ],
            )?;
            Ok(())
        })
    }

    pub fn delete_provider_instance(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        self.write(move |conn| {
            let changed = conn.execute("DELETE FROM provider_instances WHERE id = ?1", [&id])?;
            if changed == 0 {
                return Err(StoreError::NotFound(id));
            }
            Ok(())
        })
    }

    /// Never blocks. Returns `false` and counts a drop when the channel is full.
    pub fn log_request(&self, row: RequestLog) -> bool {
        self.send_log(writer::Msg::Request(row))
    }

    /// Never blocks; same drop rule as `log_request`.
    pub fn append_event(&self, event: Event) -> bool {
        self.send_log(writer::Msg::Event(event))
    }

    pub fn query_requests(&self, filter: &RequestFilter) -> Result<Vec<RequestLog>> {
        let mut clauses: Vec<&str> = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        if let Some(since) = filter.since_ms {
            clauses.push("ts >= ?");
            values.push(Value::Integer(since));
        }
        if let Some(provider) = &filter.provider {
            clauses.push("provider = ?");
            values.push(Value::Text(provider.clone()));
        }
        if let Some(model) = &filter.model {
            clauses.push("model = ?");
            values.push(Value::Text(model.clone()));
        }
        if let Some(status) = filter.status {
            clauses.push("status = ?");
            values.push(Value::Integer(i64::from(status)));
        }
        if let Some(key_id) = &filter.key_id {
            clauses.push("key_id = ?");
            values.push(Value::Text(key_id.clone()));
        }
        if let Some(before) = filter.before_ts_ms {
            clauses.push("ts < ?");
            values.push(Value::Integer(before));
        }
        let mut sql = String::from(
            "SELECT id, ts, key_id, model, served_model, provider, account_id, prompt_id,
                    prompt_version, status, error_code, ttft_ms, duration_ms, tokens_in,
                    tokens_out, tokens_cached, tokens_reasoning, failovers
             FROM requests",
        );
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY ts DESC, id DESC LIMIT ?");
        let limit = if filter.limit == 0 {
            100
        } else {
            filter.limit.min(1000)
        };
        values.push(Value::Integer(i64::from(limit)));
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(values.iter()), raw_request)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn recent_events(&self, limit: u32) -> Result<Vec<Event>> {
        let limit = i64::from(limit.min(1000));
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT ts, level, kind, provider, account_id, request_id, message, data
                 FROM events ORDER BY ts DESC, id DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map([limit], |row| {
                let level: String = row.get(1)?;
                let data: String = row.get(7)?;
                Ok(Event {
                    ts_ms: row.get(0)?,
                    level: writer::level_from_str(&level),
                    kind: row.get(2)?,
                    provider: row.get(3)?,
                    account_id: row.get::<_, Option<String>>(4)?.map(AccountId),
                    request_id: row.get(5)?,
                    message: row.get(6)?,
                    data: serde_json::from_str(&data).unwrap_or(serde_json::Value::Null),
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Rows dropped because the writer channel was full, since start.
    pub fn dropped_writes(&self) -> u64 {
        self.inner.dropped.load(Ordering::Relaxed)
    }

    // --- maintenance --------------------------------------------------------------------

    /// `VACUUM INTO` a temp file, `PRAGMA quick_check`, atomic rename to
    /// `<dir>/onebridge-YYYYMMDD.db` (0600), keep the newest `keep` snapshots.
    pub fn backup(&self, dir: &Path, keep: usize) -> Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let date = db::utc_date(db::now_ms());
        let target = dir.join(format!("onebridge-{date}.db"));
        let temp = dir.join(format!("onebridge-{date}.db.tmp"));
        if temp.exists() {
            fs::remove_file(&temp)?;
        }
        let temp_name = temp.to_string_lossy().into_owned();
        self.inner.readers.with(|conn| {
            conn.execute("VACUUM INTO ?1", [temp_name.as_str()])?;
            Ok(())
        })?;
        let checked = self.check_snapshot(&temp);
        if let Err(err) = checked {
            let _ = fs::remove_file(&temp);
            return Err(err);
        }
        db::restrict_file(&temp)?;
        fs::rename(&temp, &target)?;
        db::restrict_file(&target)?;
        self.prune_backups(dir, keep.max(1))?;
        Ok(target)
    }

    /// Deletes request rows older than the retention and refreshes `usage_daily`.
    pub fn rollup_and_prune(&self, retention_days: u32) -> Result<()> {
        self.rollup_and_prune_at(retention_days, db::now_ms())
    }

    /// [`Self::rollup_and_prune`] with an explicit clock, for tests and repeatable jobs.
    pub fn rollup_and_prune_at(&self, retention_days: u32, now_ms: i64) -> Result<()> {
        let cutoff = now_ms - i64::from(retention_days) * 86_400_000;
        // Only whole UTC days that ended before the cutoff are pruned, so no row is deleted
        // while its day can still receive requests. The boundary day keeps all its rows.
        let prune_before = cutoff - cutoff.rem_euclid(86_400_000);
        // The writer runs every closure inside one transaction, so the rollup, the seal and the
        // delete below commit together or not at all.
        self.write(move |conn| {
            // Open days still hold every row: recompute, replacing any earlier total.
            conn.execute(
                "INSERT INTO usage_daily (
                    day, provider, model, requests, tokens_in, tokens_out, tokens_cached,
                    tokens_reasoning, sealed
                 )
                 SELECT date(ts / 1000, 'unixepoch'), COALESCE(provider, ''), model, COUNT(*),
                        COALESCE(SUM(tokens_in), 0), COALESCE(SUM(tokens_out), 0),
                        COALESCE(SUM(tokens_cached), 0), COALESCE(SUM(tokens_reasoning), 0), 0
                 FROM requests WHERE ts >= ?1
                 GROUP BY 1, 2, 3
                 ON CONFLICT (day, provider, model) DO UPDATE SET
                    requests = excluded.requests, tokens_in = excluded.tokens_in,
                    tokens_out = excluded.tokens_out, tokens_cached = excluded.tokens_cached,
                    tokens_reasoning = excluded.tokens_reasoning, sealed = 0",
                [prune_before],
            )?;
            // Days about to lose their rows merge into usage_daily exactly once. An unsealed
            // day is fully present, so its total replaces; a sealed day can only hold late
            // rows, which are added to the total already stored for it.
            conn.execute(
                "INSERT INTO usage_daily (
                    day, provider, model, requests, tokens_in, tokens_out, tokens_cached,
                    tokens_reasoning, sealed
                 )
                 SELECT date(ts / 1000, 'unixepoch'), COALESCE(provider, ''), model, COUNT(*),
                        COALESCE(SUM(tokens_in), 0), COALESCE(SUM(tokens_out), 0),
                        COALESCE(SUM(tokens_cached), 0), COALESCE(SUM(tokens_reasoning), 0), 1
                 FROM requests WHERE ts < ?1
                 GROUP BY 1, 2, 3
                 ON CONFLICT (day, provider, model) DO UPDATE SET
                    requests = (CASE WHEN sealed = 1 THEN requests ELSE 0 END) + excluded.requests,
                    tokens_in = (CASE WHEN sealed = 1 THEN tokens_in ELSE 0 END)
                        + excluded.tokens_in,
                    tokens_out = (CASE WHEN sealed = 1 THEN tokens_out ELSE 0 END)
                        + excluded.tokens_out,
                    tokens_cached = (CASE WHEN sealed = 1 THEN tokens_cached ELSE 0 END)
                        + excluded.tokens_cached,
                    tokens_reasoning = (CASE WHEN sealed = 1 THEN tokens_reasoning ELSE 0 END)
                        + excluded.tokens_reasoning,
                    sealed = 1",
                [prune_before],
            )?;
            conn.execute("DELETE FROM requests WHERE ts < ?1", [prune_before])?;
            Ok(())
        })
    }

    /// Flushes the writer and closes the database. Called on shutdown.
    pub fn close(self) -> Result<()> {
        let handle = match self.inner.writer.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        if let Some(handle) = handle {
            let (done_tx, done_rx) = std::sync::mpsc::sync_channel(0);
            handle
                .sender
                .send(writer::Msg::Shutdown(done_tx))
                .map_err(|_| StoreError::Conflict("writer is gone".into()))?;
            let _ = done_rx.recv();
            drop(handle.sender);
            handle
                .join
                .join()
                .map_err(|_| StoreError::Conflict("writer thread panicked".into()))?;
        }
        Ok(())
    }

    // --- internals ---------------------------------------------------------------------

    fn sender(&self) -> Result<SyncSender<writer::Msg>> {
        let guard = match self.inner.writer.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .as_ref()
            .map(|handle| handle.sender.clone())
            .ok_or_else(|| StoreError::Conflict("store is closed".into()))
    }

    fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (value_tx, value_rx) = std::sync::mpsc::sync_channel(1);
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
        let op = writer::WriteOp {
            run: Box::new(move |conn| {
                let value = f(conn)?;
                let _ = value_tx.send(value);
                Ok(())
            }),
            done: done_tx,
        };
        self.sender()?
            .send(writer::Msg::Write(op))
            .map_err(|_| StoreError::Conflict("store is closed".into()))?;
        done_rx
            .recv()
            .map_err(|_| StoreError::Conflict("writer is gone".into()))??;
        value_rx
            .recv()
            .map_err(|_| StoreError::Conflict("writer is gone".into()))
    }

    fn send_log(&self, msg: writer::Msg) -> bool {
        let sent = match self.inner.writer.lock() {
            Ok(guard) => match guard.as_ref() {
                Some(handle) => handle.sender.try_send(msg).is_ok(),
                None => false,
            },
            Err(poisoned) => match poisoned.into_inner().as_ref() {
                Some(handle) => handle.sender.try_send(msg).is_ok(),
                None => false,
            },
        };
        if !sent {
            self.inner.dropped.fetch_add(1, Ordering::Relaxed);
        }
        sent
    }

    fn touch_key(&self, id: &str) {
        if let Some(handle) = self
            .inner
            .writer
            .lock()
            .map(|guard| guard.as_ref().map(|handle| handle.sender.clone()))
            .unwrap_or_else(|poisoned| poisoned.into_inner().as_ref().map(|h| h.sender.clone()))
        {
            let _ = handle.try_send(writer::Msg::TouchKey {
                id: id.to_owned(),
                at: db::now_ms(),
            });
        }
    }

    fn query_accounts(&self, where_clause: &str) -> Result<Vec<RawAccount>> {
        let sql = format!(
            "SELECT id, provider, name, label, group_name, plan, priority, disabled, status,
                    status_reason, proxy_url, meta, last_used_at, secret, created_at
             FROM accounts {where_clause} ORDER BY priority DESC, provider, name"
        );
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map([], RawAccount::from_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    fn check_snapshot(&self, path: &Path) -> Result<()> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let result: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if result != "ok" {
            return Err(StoreError::Backup(format!("quick_check: {result}")));
        }
        Ok(())
    }

    fn prune_backups(&self, dir: &Path, keep: usize) -> Result<()> {
        let mut snapshots: Vec<PathBuf> = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with("onebridge-") && name.ends_with(".db") {
                snapshots.push(entry.path());
            }
        }
        snapshots.sort();
        while snapshots.len() > keep {
            let oldest = snapshots.remove(0);
            fs::remove_file(oldest)?;
        }
        Ok(())
    }
}

fn random_text(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::fill(&mut buf[..]);
    URL_SAFE_NO_PAD.encode(buf)
}

fn optional_text(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::Text)
}

fn merge_patch(target: &mut serde_json::Value, patch: serde_json::Value) {
    match (target, patch) {
        (serde_json::Value::Object(target), serde_json::Value::Object(patch)) => {
            for (key, value) in patch {
                if value.is_null() {
                    target.remove(&key);
                } else if let Some(existing) = target.get_mut(&key) {
                    merge_patch(existing, value);
                } else {
                    target.insert(key, value);
                }
            }
        }
        (target, patch) => *target = patch,
    }
}

fn status_str(status: AccountStatus) -> &'static str {
    match status {
        AccountStatus::Active => "active",
        AccountStatus::Cooling => "cooling",
        AccountStatus::Expired => "expired",
        AccountStatus::Exhausted => "exhausted",
        AccountStatus::Degraded => "degraded",
        AccountStatus::Quarantined => "quarantined",
        AccountStatus::Paused => "paused",
        AccountStatus::Unknown => "unknown",
    }
}

fn status_from_str(status: &str) -> AccountStatus {
    match status {
        "active" => AccountStatus::Active,
        "cooling" => AccountStatus::Cooling,
        "expired" => AccountStatus::Expired,
        "exhausted" => AccountStatus::Exhausted,
        "degraded" => AccountStatus::Degraded,
        "quarantined" => AccountStatus::Quarantined,
        "paused" => AccountStatus::Paused,
        _ => AccountStatus::Unknown,
    }
}

struct RawAccount {
    id: String,
    provider: String,
    name: String,
    label: Option<String>,
    group: Option<String>,
    plan: Option<String>,
    priority: i32,
    disabled: bool,
    status: String,
    status_reason: Option<String>,
    proxy_url: Option<String>,
    meta: String,
    last_used_at: Option<i64>,
    secret: Vec<u8>,
    created_at: i64,
}

impl RawAccount {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            provider: row.get(1)?,
            name: row.get(2)?,
            label: row.get(3)?,
            group: row.get(4)?,
            plan: row.get(5)?,
            priority: row.get(6)?,
            disabled: row.get(7)?,
            status: row.get(8)?,
            status_reason: row.get(9)?,
            proxy_url: row.get(10)?,
            meta: row.get(11)?,
            last_used_at: row.get(12)?,
            secret: row.get(13)?,
            created_at: row.get(14)?,
        })
    }

    fn unseal(&self, sealer: &Sealer) -> Result<Secret> {
        sealer.open(&format!("account:{}", self.id), &self.secret)
    }

    fn meta(&self) -> Result<serde_json::Value> {
        Ok(serde_json::from_str(&self.meta)?)
    }

    fn into_row(self, sealer: &Sealer) -> Result<AccountRow> {
        let secret = self.unseal(sealer)?;
        let meta = self.meta()?;
        Ok(AccountRow {
            id: AccountId(self.id),
            provider: self.provider,
            name: self.name,
            label: self.label,
            group: self.group,
            plan: self.plan,
            priority: self.priority,
            disabled: self.disabled,
            status: status_from_str(&self.status),
            status_reason: self.status_reason,
            proxy_url: self.proxy_url,
            meta,
            last_used_at_ms: self.last_used_at,
            created_at_ms: self.created_at,
            secret_last4: secret.last4(),
        })
    }

    fn into_account(self, sealer: &Sealer) -> Result<Account> {
        let secret = self.unseal(sealer)?;
        let meta = self.meta()?;
        Ok(Account {
            id: AccountId(self.id),
            provider: self.provider,
            name: self.name,
            label: self.label,
            group: self.group,
            plan: self.plan,
            priority: self.priority,
            status: status_from_str(&self.status),
            proxy_url: self.proxy_url,
            secret,
            meta,
        })
    }
}

struct RawApiKey {
    id: String,
    name: String,
    scopes: String,
    created_at: i64,
    last_used_at: Option<i64>,
    revoked_at: Option<i64>,
    hash: Vec<u8>,
}

impl RawApiKey {
    fn into_key(self) -> Result<ApiKey> {
        Ok(ApiKey {
            id: self.id,
            name: self.name,
            scopes: serde_json::from_str(&self.scopes)?,
            created_at_ms: self.created_at,
            last_used_at_ms: self.last_used_at,
            revoked_at_ms: self.revoked_at,
        })
    }
}

fn raw_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<RequestLog> {
    Ok(RequestLog {
        id: row.get(0)?,
        ts_ms: row.get(1)?,
        key_id: row.get(2)?,
        model: row.get(3)?,
        served_model: row.get(4)?,
        provider: row.get(5)?,
        account_id: row.get::<_, Option<String>>(6)?.map(AccountId),
        prompt_id: row.get(7)?,
        prompt_version: row.get(8)?,
        status: row.get::<_, i64>(9)? as u16,
        error_code: row.get(10)?,
        ttft_ms: row.get::<_, Option<i64>>(11)?.map(|value| value as u32),
        duration_ms: row.get::<_, i64>(12)? as u32,
        tokens_in: row.get::<_, i64>(13)? as u64,
        tokens_out: row.get::<_, i64>(14)? as u64,
        tokens_cached: row.get::<_, i64>(15)? as u64,
        tokens_reasoning: row.get::<_, i64>(16)? as u64,
        failovers: row.get::<_, i64>(17)? as u8,
    })
}
