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
mod egress;
mod error;
mod key;
mod writer;

pub use egress::{
    EgressAssignmentRow, EgressRouteRow, EgressTunnelRow, EgressUsageRow, MISSING_ROUTE_PROXY,
};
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
    /// Per-account egress route override; `None` uses the provider's assignment.
    pub egress_route: Option<String>,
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
    /// Model patterns this key may call (spec `key-model-access.md`); empty allows every model.
    #[serde(default)]
    pub allowed_models: Vec<String>,
    pub created_at_ms: i64,
    pub last_used_at_ms: Option<i64>,
    pub revoked_at_ms: Option<i64>,
}

/// Stored form of a key's model list that could not be read: a deny entry matching every
/// model, so a damaged row narrows the key to nothing instead of opening it.
pub const DENY_ALL_MODELS: &str = "!*";

/// One row of the request log: metadata only, never prompt text.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RequestLog {
    pub id: String,
    pub ts_ms: i64,
    pub key_id: Option<String>,
    pub model: String,
    pub served_model: Option<String>,
    /// The catalog model id the router chose; `None` when nothing was routed.
    pub routed_model: Option<String>,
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

/// One `(model, key)` pair's use over a window (dashboard v3 A2). A combo "uses" a request
/// when `requests.model` equals the combo name.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ComboUsageRow {
    pub model: String,
    pub key_id: Option<String>,
    pub requests: i64,
    pub failures: i64,
}

#[derive(Clone, Debug, Default)]
pub struct RequestFilter {
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub account_id: Option<String>,
    /// `ok`, `error`, or an error code.
    pub status_text: Option<String>,
    /// Free text over the model and served model.
    pub q: Option<String>,
    /// Exact error code match, for the dashboard filter.
    pub error_code: Option<String>,
    pub status: Option<u16>,
    pub key_id: Option<String>,
    /// Only rows whose request failed over at least once.
    pub failovers_only: bool,
    /// Keyset pagination: rows older than this id's timestamp.
    pub before_ts_ms: Option<i64>,
    /// Keyset tie-break inside one millisecond.
    pub before_id: Option<String>,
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
    /// `new`, `active`, `gone`, or `removed` (the owner removed it; a tombstone no sync undoes).
    pub state: String,
    pub first_seen_at_ms: i64,
    pub last_seen_at_ms: i64,
    pub missed_syncs: u32,
    /// A manual override row exists and wins over the synced columns.
    pub overridden: bool,
    /// `unknown`, `healthy` or `unhealthy`, from the health sweep (migration 0009).
    pub health: String,
    /// Why the last check failed (`gone`, `model_not_found`, an upstream code), if it did.
    pub health_reason: Option<String>,
    pub health_checked_at_ms: Option<i64>,
    /// Failed sweeps in a row.
    pub health_fails: u32,
    /// Shown in the public model lists. The dashboard lists every row either way.
    pub listed: bool,
}

impl ModelRow {
    /// Offered to clients and the router: neither `gone` from the upstream catalog nor
    /// `removed` by the owner.
    pub fn offered(&self) -> bool {
        self.state != "gone" && self.state != "removed"
    }
}

/// One health-sweep verdict for a model (PRD §5.6.2). A model that was not checked (rate
/// limit, quota, no usable account) gets no verdict at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelHealth {
    /// A usable account served it: listed again at once.
    Pass,
    /// A failure that may pass later: hidden after two failed sweeps in a row.
    Fail(String),
    /// The upstream says the model does not exist: hidden at once.
    Hard(String),
}

/// Consecutive failed sweeps that hide a listed model.
pub const HIDE_AFTER_FAILS: u32 = 2;

/// How many of the newest events the latency split reads at most, so a provider filter that
/// matches few rows never walks the whole events table (review fix 5). A rare provider may
/// then show fewer samples than asked for.
pub const TIMED_COMMIT_SCAN: u32 = 20_000;

/// One manual model override (PRD §5.6.2). The presence of the row is what `overridden`
/// reports; a NULL display/context or a null cap value clears that field.
#[derive(Clone, Debug, Default)]
pub struct ModelOverrideRow {
    pub provider: String,
    pub model: String,
    pub display: Option<String>,
    pub context: Option<u32>,
    /// Only the overridden capability keys; a `null` value clears the cap.
    pub caps: serde_json::Map<String, serde_json::Value>,
}

/// Result of one catalog sync: models inserted and models that just became `gone`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub added: usize,
    pub removed: usize,
}

/// Where a catalog sync's model list came from. A bundled static snapshot populates a provider
/// before any account exists, and the first real-account sync replaces its stale rows right away
/// instead of holding them through the 2-missed-syncs grace window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogSource {
    /// Bundled fallback catalog used when a provider has no accounts yet.
    Static,
    /// Authoritative catalog fetched from at least one configured account.
    Account,
}

/// One alias row (PRD §6.1): a model alias or an old client prefix.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AliasRow {
    /// SQLite rowid, the stable id the admin API deletes by.
    pub id: i64,
    /// `model` or `prefix`.
    pub kind: String,
    pub provider: Option<String>,
    pub from: String,
    pub to: String,
    /// `seed` or `user`.
    pub source: String,
}

/// One custom system prompt (PRD §5.16).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemPromptRow {
    pub id: String,
    /// `model`, `combo`, `auto` or `provider`.
    pub target_kind: String,
    pub target: String,
    /// `prepend`, `append` or `replace`.
    pub mode: String,
    pub text: String,
    pub enabled: bool,
    pub version: i64,
    pub updated_at_ms: i64,
}

/// One peer instance (PRD §5.11): secrets stay sealed, only a hint leaves the store.
#[derive(Clone, Debug)]
pub struct PeerRow {
    pub id: String,
    pub name: String,
    pub url: String,
    pub admin_key: Option<Secret>,
    pub admin_key_hint: String,
    pub cf_client_id: Option<Secret>,
    pub cf_client_secret: Option<Secret>,
    pub status: String,
    pub last_seen_ms: Option<i64>,
}

/// One `auto/*` profile (PRD §5.16). Capabilities and weights are JSON so a new field does
/// not need a migration; the server validates them before saving.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutoProfileRow {
    /// `auto/<short>`, the name the dashboard and the router share.
    pub name: String,
    pub required: serde_json::Value,
    pub allow_providers: Vec<String>,
    pub deny_providers: Vec<String>,
    pub weights: serde_json::Value,
    /// Shipped profiles cannot be deleted.
    pub seed: bool,
    pub updated_at_ms: Option<i64>,
}

/// One benchmark run against one model (PRD §5.16).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchRunRow {
    pub id: String,
    /// The upstream model id, bare (the dashboard joins it with `provider`).
    pub model: String,
    pub provider: String,
    pub started_ms: i64,
    pub score_total: i64,
    /// `{tools, json, code, math, format}`, each 0–100.
    pub scores: serde_json::Value,
    pub ttft_ms: Option<i64>,
    pub tokens_per_s: f64,
    pub tokens_used: i64,
}

/// One `requests` row reduced to what auto scoring and the bench scheduler need.
#[derive(Clone, Debug)]
pub struct RequestStatRow {
    pub provider: String,
    pub model: String,
    pub ok: bool,
    pub ttft_ms: Option<u32>,
}

/// Distinct values for the dashboard request filters (last 30 days).
#[derive(Clone, Debug, Default)]
pub struct RequestFacets {
    pub accounts: Vec<(String, String)>,
    pub keys: Vec<String>,
    pub error_codes: Vec<String>,
}

/// Aggregated request counters for the usage and overview pages.
#[derive(Clone, Debug, Default)]
pub struct UsageAggRow {
    pub provider: String,
    pub model: String,
    pub requests: i64,
    pub errors: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub tokens_cached: i64,
    pub tokens_reasoning: i64,
    pub duration_ms: i64,
}

/// One day of the usage heatmap; every day in range is present, zeros included.
#[derive(Clone, Debug, Default)]
pub struct UsageDayRow {
    pub day: String,
    pub requests: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub tokens_cached: i64,
    pub tokens_reasoning: i64,
}

/// One non-null TTFT sample with the key and model it belongs to.
#[derive(Clone, Debug, Default)]
pub struct UsageTtftRow {
    pub key_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub ttft_ms: u32,
}

/// Per key/model counters for the usage performance tables.
#[derive(Clone, Debug, Default)]
pub struct UsagePerfRow {
    pub key_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub requests: i64,
    pub errors: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    /// Sum of `duration_ms - ttft_ms` over rows with a TTFT, for tokens/s.
    pub tok_duration_ms: i64,
}

/// One combo chain (PRD §5.9): the stored form the router and the dashboard share.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComboRow {
    pub name: String,
    /// `fallback` or `round-robin`.
    pub mode: String,
    pub stickiness: u32,
    /// Client-facing model ids in chain order.
    pub steps: Vec<String>,
    /// Contract classes that let the walk continue; JSON array in the row (dashboard v3 A1).
    pub step_over: Vec<String>,
    pub updated_at_ms: Option<i64>,
}

/// The step-over classes a combo gets when none are chosen (dashboard v3 A1): every
/// pre-commit routing class, which is today's behaviour.
pub fn default_step_over() -> Vec<String> {
    ["quota", "rate_limit", "capacity", "server_error"]
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// One free-lane availability probe result (PRD §5.6.1): `available`, `unavailable` or
/// `unknown`, kept so a restart and the dashboard can see why a model was hidden.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProbeReportRow {
    pub provider: String,
    pub model: String,
    pub state: String,
    pub detail: Option<String>,
    pub checked_at_ms: i64,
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

/// A merge request; the store re-reads every row inside one transaction.
#[derive(Clone, Debug)]
pub struct MergeProviders {
    pub id: String,
    pub display: String,
    pub sources: Vec<String>,
}

/// What a merge creates and rewrites; a dry run previews the same shape.
#[derive(Clone, Debug, Default)]
pub struct MergeOutcome {
    pub base_url: String,
    pub accounts: Vec<MergeAccountOutcome>,
    pub aliases: Vec<MergeAliasOutcome>,
    /// Notes for the owner, e.g. a deny that now covers every merged key.
    pub warnings: Vec<String>,
    /// API keys whose `allowed_models` changed.
    pub rewritten_keys: usize,
    /// Combos whose steps changed.
    pub rewritten_combos: usize,
    /// Auto profiles whose provider lists changed.
    pub rewritten_auto_profiles: usize,
    /// Existing aliases retargeted from a source to the target.
    pub rewritten_aliases: usize,
}

#[derive(Clone, Debug)]
pub struct MergeAccountOutcome {
    pub label: String,
    pub from: String,
}

#[derive(Clone, Debug)]
pub struct MergeAliasOutcome {
    pub from: String,
    pub to: String,
}

/// The source rows a merge reads once, in request order, plus their accounts.
struct MergePlan {
    id: String,
    display: String,
    instances: Vec<ProviderInstanceRow>,
    accounts: Vec<MergePlanAccount>,
}

struct MergePlanAccount {
    id: String,
    provider: String,
    name: String,
    label: Option<String>,
}

impl MergePlan {
    fn sources(&self) -> std::collections::HashSet<String> {
        self.instances.iter().map(|row| row.id.clone()).collect()
    }
}

/// Cloneable handle. Cheap to clone; all clones share one writer and one reader pool.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    sealer: Arc<Sealer>,
    /// Kept only so the binary can derive a signing key (media URLs) from the master key.
    master: Secret,
    writer: Mutex<Option<WriterHandle>>,
    readers: db::ReaderPool,
    dropped: AtomicU64,
    path: PathBuf,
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

        let master = key.0.clone();
        let sealer = Arc::new(Sealer::new(&key.0)?);
        let (sender, receiver) = std::sync::mpsc::sync_channel(writer::QUEUE_CAPACITY);
        let join = std::thread::Builder::new()
            .name("ob-store-writer".into())
            .spawn(move || writer::run(receiver, conn))?;
        let writer = WriterHandle { sender, join };
        let readers = db::ReaderPool::new(path, READER_CONNECTIONS)?;
        let store = Self {
            inner: Arc::new(Inner {
                sealer,
                master,
                writer: Mutex::new(Some(writer)),
                readers,
                dropped: AtomicU64::new(0),
                path: path.to_path_buf(),
            }),
        };
        // Settings written by older builds kept egress proxy URLs in plain JSON; seal them
        // once, at the same place every other secret is read (PRD §8).
        store.seal_legacy_egress()?;
        Ok(store)
    }

    /// Moves `egress.<provider>.proxy_url` values from plain settings into sealed settings.
    /// Idempotent: already-sealed rows carry no `proxy_url` string.
    fn seal_legacy_egress(&self) -> Result<()> {
        let Some(serde_json::Value::Object(map)) = self.setting("egress")? else {
            return Ok(());
        };
        let mut clean = map.clone();
        let mut changed = false;
        for (provider, value) in &map {
            let Some(serde_json::Value::String(url)) = value.get("proxy_url") else {
                continue;
            };
            if !url.is_empty() {
                self.set_secret_setting(
                    &format!("egress.{provider}"),
                    &Secret::new(url.as_bytes().to_vec()),
                )?;
            }
            clean.insert(provider.clone(), serde_json::json!({}));
            changed = true;
        }
        if changed {
            self.set_setting("egress", &serde_json::Value::Object(clean))?;
        }
        Ok(())
    }

    /// A 32-byte key derived from the master key for one named purpose (media URL signatures).
    /// The input never leaves the process and nothing derived is written to disk.
    pub fn derive_key(&self, context: &[u8]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(self.inner.master.expose());
        hasher.update([0u8]);
        hasher.update(context);
        hasher.finalize().into()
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
        let mut raw = self.query_accounts("WHERE disabled = 0")?;
        // Resolve each account's effective egress now, so a route or override edit applies to
        // the next request without a restart. `proxy_url` keeps the legacy value when no
        // route or assignment exists.
        let routes = self.egress_routes()?;
        let assignments = self.egress_assignments()?;
        self.resolve_account_egress(&mut raw, &routes, &assignments);
        raw.into_iter()
            .map(|row| row.into_account(&self.inner.sealer))
            .collect()
    }

    /// Whether `name` under `provider` is already used by a different upstream identity.
    /// `POST /api/admin/accounts/import` rejects that instead of overwriting another account
    /// (PRD §5.6.3: dedupe by identity, never another account overwritten).
    pub fn account_name_conflict(
        &self,
        provider: &str,
        name: &str,
        identity: Option<&str>,
    ) -> Result<bool> {
        let provider = provider.to_string();
        let name = name.to_string();
        let identity = identity.map(str::to_string);
        self.write(move |conn| {
            let existing = conn
                .query_row(
                    "SELECT identity FROM accounts WHERE provider = ?1 AND name = ?2",
                    params![provider, name],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?;
            Ok(match existing {
                None => false,
                Some(found) => found != identity,
            })
        })
    }

    pub fn upsert_account(&self, new: NewAccount) -> Result<AccountId> {
        self.upsert_account_with_status(new).map(|(id, _)| id)
    }

    /// Like [`Store::upsert_account`], but reports whether an existing row was updated
    /// (PRD §5.6.3: `POST /api/admin/accounts/import` answers `updated`).
    pub fn upsert_account_with_status(&self, new: NewAccount) -> Result<(AccountId, bool)> {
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
                Ok((id, true))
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
                Ok((id, false))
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

    /// The upstream identity stored with an account, for the re-login check.
    pub fn account_identity(&self, id: &AccountId) -> Result<Option<String>> {
        let id = id.0.clone();
        self.inner.readers.with(|conn| {
            Ok(conn
                .query_row("SELECT identity FROM accounts WHERE id = ?1", [id], |row| {
                    row.get::<_, Option<String>>(0)
                })
                .optional()?
                .flatten())
        })
    }

    /// Re-login: replaces the credential in place, keeps the row and its label/group, and
    /// reactivates an account that had expired. Never creates a second row.
    pub fn replace_account_credential(
        &self,
        id: &AccountId,
        secret: &Secret,
        meta: &serde_json::Value,
        identity: Option<&str>,
    ) -> Result<()> {
        let sealed = self
            .inner
            .sealer
            .seal(&format!("account:{}", id.0), secret.expose())?;
        let id = id.0.clone();
        let meta = meta.to_string();
        let identity = identity.map(str::to_string);
        self.write(move |conn| {
            let changed = conn.execute(
                "UPDATE accounts SET secret = ?1, meta = ?2, identity = COALESCE(?3, identity),
                    status = 'active', status_reason = NULL, updated_at = ?4
                 WHERE id = ?5",
                params![sealed, meta, identity, db::now_ms(), id],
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
        self.create_api_key_with_models(name, scopes, Vec::new())
    }

    /// Creates a key limited to `allowed_models` in the same write, so a key meant to be
    /// limited never exists unlimited.
    pub fn create_api_key_with_models(
        &self,
        name: &str,
        scopes: Vec<Scope>,
        allowed_models: Vec<String>,
    ) -> Result<(ApiKey, Secret)> {
        let token = format!("ob_{}", random_text(32));
        let hash = Sha256::digest(token.as_bytes()).to_vec();
        let id = format!("key_{}", random_text(12));
        let name = name.to_owned();
        let scopes_json = serde_json::to_string(&scopes)?;
        let models_json = serde_json::to_string(&allowed_models)?;
        let now = db::now_ms();
        let key = ApiKey {
            id: id.clone(),
            name: name.clone(),
            scopes: scopes.clone(),
            allowed_models,
            created_at_ms: now,
            last_used_at_ms: None,
            revoked_at_ms: None,
        };
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO api_keys (id, name, hash, scopes, allowed_models, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, name, hash, scopes_json, models_json, now],
            )?;
            Ok(())
        })?;
        Ok((key, Secret::new(token)))
    }

    /// Replaces a live key's token in place, keeping id, name and scopes. The old token stops
    /// matching at once because its hash is overwritten in the same statement.
    pub fn rotate_api_key(&self, id: &str) -> Result<(ApiKey, Secret)> {
        let id = id.to_owned();
        let token = format!("ob_{}", random_text(32));
        let hash = Sha256::digest(token.as_bytes()).to_vec();
        let now = db::now_ms();
        let key = self.write(move |conn| {
            let row: Option<(String, String, String)> = conn
                .query_row(
                    "SELECT name, scopes, allowed_models FROM api_keys
                     WHERE id = ?1 AND revoked_at IS NULL",
                    [&id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((name, scopes_json, models_json)) = row else {
                return Err(StoreError::NotFound(id));
            };
            let scopes: Vec<Scope> = serde_json::from_str(&scopes_json).unwrap_or_default();
            let allowed_models = parse_allowed_models(&models_json);
            conn.execute(
                "UPDATE api_keys SET hash = ?2, created_at = ?3, last_used_at = NULL
                 WHERE id = ?1",
                params![id, hash, now],
            )?;
            Ok(ApiKey {
                id,
                name,
                scopes,
                allowed_models,
                created_at_ms: now,
                last_used_at_ms: None,
                revoked_at_ms: None,
            })
        })?;
        Ok((key, Secret::new(token)))
    }

    /// Replaces a live key's model list (empty allows every model); revoked or unknown keys
    /// are `NotFound`. The caller validates the entries.
    pub fn set_api_key_models(&self, id: &str, allowed_models: Vec<String>) -> Result<ApiKey> {
        let id = id.to_owned();
        let models_json = serde_json::to_string(&allowed_models)?;
        self.write(move |conn| {
            let changed = conn.execute(
                "UPDATE api_keys SET allowed_models = ?2 WHERE id = ?1 AND revoked_at IS NULL",
                params![id, models_json],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(id));
            }
            let raw = conn.query_row(
                "SELECT id, name, scopes, allowed_models, created_at, last_used_at, revoked_at
                 FROM api_keys WHERE id = ?1",
                [&id],
                |row| {
                    Ok(RawApiKey {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        scopes: row.get(2)?,
                        allowed_models: row.get(3)?,
                        created_at: row.get(4)?,
                        last_used_at: row.get(5)?,
                        revoked_at: row.get(6)?,
                        hash: Vec::new(),
                    })
                },
            )?;
            raw.into_key()
        })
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
                "SELECT id, name, scopes, allowed_models, created_at, last_used_at, revoked_at,
                        hash
                 FROM api_keys WHERE revoked_at IS NULL",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(RawApiKey {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    scopes: row.get(2)?,
                    allowed_models: row.get(3)?,
                    created_at: row.get(4)?,
                    last_used_at: row.get(5)?,
                    revoked_at: row.get(6)?,
                    hash: row.get(7)?,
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
                "SELECT id, name, scopes, allowed_models, created_at, last_used_at, revoked_at
                 FROM api_keys ORDER BY created_at, id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(RawApiKey {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    scopes: row.get(2)?,
                    allowed_models: row.get(3)?,
                    created_at: row.get(4)?,
                    last_used_at: row.get(5)?,
                    revoked_at: row.get(6)?,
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

    /// Removes a plain setting (a provider's profile and avatar when the provider goes).
    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.delete_secret_setting(key)
    }

    /// Removes a sealed setting (the dashboard clearing an egress proxy).
    pub fn delete_secret_setting(&self, key: &str) -> Result<()> {
        let key = key.to_owned();
        self.write(move |conn| {
            conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
            Ok(())
        })
    }

    /// Dedupe for a notification: `true` only when this event key may send now, and the call
    /// records the time. One message per key per hour (PRD §5.10), decided in one statement so
    /// two workers cannot both win the same key.
    pub fn notification_claim(&self, event_key: &str, now_ms: i64) -> Result<bool> {
        const WINDOW_MS: i64 = 60 * 60 * 1_000;
        let key = event_key.to_string();
        let cutoff = now_ms.saturating_sub(WINDOW_MS);
        self.write(move |conn| {
            let changed = conn.execute(
                "INSERT INTO notification_state (event_key, last_sent_at) VALUES (?1, ?2)
                 ON CONFLICT(event_key) DO UPDATE SET last_sent_at = excluded.last_sent_at
                 WHERE notification_state.last_sent_at <= ?3",
                params![key, now_ms, cutoff],
            )?;
            Ok(changed > 0)
        })
    }

    // --- logs and events (written by the writer thread) ----------------------------------

    // --- M1 admin: accounts, quota, catalog, aliases, instances ------------------------

    /// One account with its unsealed secret, including a disabled (paused) one. Admin actions
    /// need the secret even when the router would not route to it.
    pub fn load_account(&self, id: &AccountId) -> Result<Account> {
        let id = id.0.clone();
        self.inner
            .readers
            .with(|conn| {
                let raw = conn
                    .query_row(
                        "SELECT id, provider, name, label, group_name, plan, priority, disabled,
                            status, status_reason, proxy_url, egress_route, meta,
                            last_used_at, secret, created_at
                     FROM accounts WHERE id = ?1",
                        [&id],
                        RawAccount::from_row,
                    )
                    .optional()?
                    .ok_or_else(|| StoreError::NotFound(id.clone()))?;
                Ok(vec![raw])
            })?
            .into_iter()
            .map(|mut raw| {
                let routes = self.egress_routes()?;
                let assignments = self.egress_assignments()?;
                self.resolve_account_egress(std::slice::from_mut(&mut raw), &routes, &assignments);
                raw.into_account(&self.inner.sealer)
            })
            .next()
            .unwrap_or_else(|| Err(StoreError::NotFound(id)))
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
        self.sync_models_from_source(provider, models, CatalogSource::Account)
    }

    /// Like [`sync_models`](Self::sync_models), recording whether the snapshot came from a
    /// provider's static fallback or a real account. When an authoritative account sync follows a
    /// static snapshot, rows absent from the account catalog are removed immediately instead of
    /// waiting out the 2-missed-syncs grace window; normal account-to-account syncs keep the
    /// grace window unchanged.
    pub fn sync_models_from_source(
        &self,
        provider: &str,
        models: &[Model],
        source: CatalogSource,
    ) -> Result<SyncOutcome> {
        let provider = provider.to_string();
        let models = models.to_vec();
        let now = db::now_ms();
        self.write(move |conn| {
            let source_key = format!("catalog.{provider}.source");
            let prev_was_static = conn
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    [&source_key],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .is_some_and(|value| value == "\"static\"");
            let replacing_static = prev_was_static && source == CatalogSource::Account;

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
                if replacing_static {
                    conn.execute(
                        "DELETE FROM models WHERE provider = ?1 AND id = ?2",
                        params![provider, id],
                    )?;
                    if state != "gone" {
                        outcome.removed += 1;
                    }
                    continue;
                }
                let missed = missed.saturating_add(1);
                let mut next = state.as_str();
                // A removed model keeps its tombstone; only the miss count moves.
                if missed >= 2 && state != "gone" && state != "removed" {
                    next = "gone";
                    outcome.removed += 1;
                    // The catalog dropped it: a hard answer, hidden at once; it needs a
                    // passing check to be listed again if it ever comes back.
                    conn.execute(
                        "UPDATE models SET health = 'unhealthy', health_reason = 'gone',
                             health_checked_at = ?3, listed = 0
                         WHERE provider = ?1 AND id = ?2",
                        params![provider, id, now],
                    )?;
                }
                conn.execute(
                    "UPDATE models SET missed_syncs = ?3, state = ?4
                     WHERE provider = ?1 AND id = ?2",
                    params![provider, id, missed as i64, next],
                )?;
            }

            match source {
                CatalogSource::Static => {
                    conn.execute(
                        "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
                         ON CONFLICT(key) DO UPDATE
                         SET value = excluded.value, updated_at = excluded.updated_at",
                        params![source_key, "\"static\"", now],
                    )?;
                }
                CatalogSource::Account => {
                    if prev_was_static {
                        conn.execute("DELETE FROM settings WHERE key = ?1", [&source_key])?;
                    }
                }
            }

            Ok(outcome)
        })
    }

    pub fn list_models(&self, provider: Option<&str>) -> Result<Vec<ModelRow>> {
        let provider = provider.map(str::to_string);
        let overrides: std::collections::HashMap<(String, String), ModelOverrideRow> = self
            .model_overrides()?
            .into_iter()
            .map(|row| ((row.provider.clone(), row.model.clone()), row))
            .collect();
        let mut out = self.inner.readers.with(|conn| {
            let sql = if provider.is_some() {
                "SELECT provider, id, display, context, caps, state, first_seen_at, last_seen_at,
                        missed_syncs, health, health_reason, health_checked_at, health_fails,
                        listed
                 FROM models WHERE provider = ?1 ORDER BY provider, id"
            } else {
                "SELECT provider, id, display, context, caps, state, first_seen_at, last_seen_at,
                        missed_syncs, health, health_reason, health_checked_at, health_fails,
                        listed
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
                    overridden: false,
                    health: row.get(9)?,
                    health_reason: row.get(10)?,
                    health_checked_at_ms: row.get(11)?,
                    health_fails: row.get::<_, i64>(12)? as u32,
                    listed: row.get::<_, i64>(13)? != 0,
                })
            };
            let mut out: Vec<ModelRow> = Vec::new();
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
        })?;
        for row in &mut out {
            if let Some(over) = overrides.get(&(row.provider.clone(), row.id.clone())) {
                row.overridden = true;
                row.display = over.display.clone();
                row.context = over.context;
                for (key, value) in &over.caps {
                    let cap = serde_json::from_value::<ob_core::Cap>(value.clone())
                        .unwrap_or(ob_core::Cap::Unknown);
                    match key.as_str() {
                        "tools" => row.caps.tools = cap,
                        "vision" => row.caps.vision = cap,
                        "reasoning" => row.caps.reasoning = cap,
                        _ => {}
                    }
                }
            }
        }
        Ok(out)
    }

    /// Applies one health-sweep verdict (PRD §5.6.2): a pass lists the model, a hard answer
    /// hides it at once, and [`HIDE_AFTER_FAILS`] failed sweeps in a row hide it.
    pub fn record_model_health(
        &self,
        provider: &str,
        model: &str,
        verdict: ModelHealth,
        now_ms: i64,
    ) -> Result<()> {
        let provider = provider.to_string();
        let model = model.to_string();
        self.write(move |conn| {
            match verdict {
                ModelHealth::Pass => conn.execute(
                    "UPDATE models SET health = 'healthy', health_reason = NULL,
                         health_checked_at = ?3, health_fails = 0, listed = 1
                     WHERE provider = ?1 AND id = ?2",
                    params![provider, model, now_ms],
                )?,
                ModelHealth::Fail(reason) => conn.execute(
                    "UPDATE models SET health = 'unhealthy', health_reason = ?3,
                         health_checked_at = ?4, health_fails = health_fails + 1,
                         listed = CASE WHEN health_fails + 1 >= ?5 THEN 0 ELSE listed END
                     WHERE provider = ?1 AND id = ?2",
                    params![provider, model, reason, now_ms, HIDE_AFTER_FAILS],
                )?,
                ModelHealth::Hard(reason) => conn.execute(
                    "UPDATE models SET health = 'unhealthy', health_reason = ?3,
                         health_checked_at = ?4, health_fails = health_fails + 1, listed = 0
                     WHERE provider = ?1 AND id = ?2",
                    params![provider, model, reason, now_ms],
                )?,
            };
            Ok(())
        })
    }

    /// Lists or hides a model that has never been checked (health `unknown`); a model with a
    /// verdict keeps the listing that verdict gave it. For lanes that are never probed
    /// (Antigravity), where the account's catalog is the only evidence before traffic.
    pub fn set_unchecked_model_listed(
        &self,
        provider: &str,
        model: &str,
        listed: bool,
    ) -> Result<()> {
        let provider = provider.to_string();
        let model = model.to_string();
        self.write(move |conn| {
            conn.execute(
                "UPDATE models SET listed = ?3
                 WHERE provider = ?1 AND id = ?2 AND health = 'unknown'",
                params![provider, model, listed],
            )?;
            Ok(())
        })
    }

    /// `(provider, routed catalog id, account id)` of every successful request since
    /// `since_ms`: real traffic is proof of health, so those models need no probe.
    pub fn model_successes_since(
        &self,
        since_ms: i64,
    ) -> Result<Vec<(String, String, Option<String>)>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT provider, COALESCE(routed_model, model), account_id
                 FROM requests
                 WHERE ts >= ?1 AND status = 200 AND provider IS NOT NULL AND provider <> ''",
            )?;
            let rows = stmt.query_map([since_ms], |row| {
                let provider: String = row.get(0)?;
                let model: String = row.get(1)?;
                let model = model
                    .strip_prefix(&format!("{provider}/"))
                    .map(str::to_string)
                    .unwrap_or(model);
                Ok((provider, model, row.get::<_, Option<String>>(2)?))
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Every manual model override.
    pub fn model_overrides(&self) -> Result<Vec<ModelOverrideRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT provider, id, display, context, caps
                 FROM model_overrides ORDER BY provider, id",
            )?;
            let rows = stmt.query_map([], |row| {
                let caps: String = row.get(4)?;
                Ok(ModelOverrideRow {
                    provider: row.get(0)?,
                    model: row.get(1)?,
                    display: row.get(2)?,
                    context: row.get::<_, Option<i64>>(3)?.map(|value| value as u32),
                    caps: serde_json::from_str(&caps).unwrap_or_default(),
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Merges one PATCH into the override row. `display`/`context` at JSON null clear the
    /// field; a null cap value clears that capability. Everything else keeps its prior value.
    pub fn upsert_model_override(
        &self,
        provider: &str,
        model: &str,
        patch: &serde_json::Value,
    ) -> Result<ModelOverrideRow> {
        let provider = provider.to_string();
        let model = model.to_string();
        let patch = patch.clone();
        self.write(move |conn| {
            let existing: Option<(Option<String>, Option<i64>, String)> = conn
                .query_row(
                    "SELECT display, context, caps FROM model_overrides
                     WHERE provider = ?1 AND id = ?2",
                    params![provider, model],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let (mut display, mut context, mut caps) = match existing {
                Some((display, context, caps)) => (
                    display,
                    context.map(|value| value as u32),
                    serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&caps)
                        .unwrap_or_default(),
                ),
                None => (None, None, serde_json::Map::new()),
            };
            if let Some(value) = patch.get("display") {
                display = value.as_str().map(str::to_string);
            }
            if let Some(value) = patch.get("context") {
                context = value.as_u64().map(|value| value as u32);
            }
            if let Some(serde_json::Value::Object(input)) = patch.get("caps") {
                for key in ["tools", "vision", "reasoning"] {
                    if let Some(value) = input.get(key) {
                        caps.insert(key.to_string(), value.clone());
                    }
                }
            }
            conn.execute(
                "INSERT INTO model_overrides (provider, id, display, context, caps)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (provider, id) DO UPDATE SET display = excluded.display,
                    context = excluded.context, caps = excluded.caps",
                params![
                    provider,
                    model,
                    display,
                    context.map(i64::from),
                    serde_json::Value::Object(caps.clone()).to_string(),
                ],
            )?;
            Ok(ModelOverrideRow {
                provider,
                model,
                display,
                context,
                caps,
            })
        })
    }

    /// Removes an override; returns whether a row was deleted.
    pub fn delete_model_override(&self, provider: &str, model: &str) -> Result<bool> {
        let provider = provider.to_string();
        let model = model.to_string();
        self.write(move |conn| {
            Ok(conn.execute(
                "DELETE FROM model_overrides WHERE provider = ?1 AND id = ?2",
                params![provider, model],
            )? > 0)
        })
    }

    /// Removes a model (docs/specs/remove-model.md): state `removed`, unlisted, its override and
    /// every account's selection of it dropped. Returns whether the model exists; removing a
    /// removed model again is a no-op that still returns `true`.
    pub fn remove_model(&self, provider: &str, model: &str) -> Result<bool> {
        let provider = provider.to_string();
        let model = model.to_string();
        self.write(move |conn| {
            let found = conn.execute(
                "UPDATE models SET state = 'removed', listed = 0 WHERE provider = ?1 AND id = ?2",
                params![provider, model],
            )? > 0;
            if found {
                drop_model_links(conn, &provider, &model)?;
            }
            Ok(found)
        })
    }

    /// Removes every `gone` model, of one provider or all. Returns how many were removed.
    pub fn remove_gone_models(&self, provider: Option<&str>) -> Result<usize> {
        let provider = provider.map(str::to_string);
        self.write(move |conn| {
            let gone: Vec<(String, String)> = {
                let mut stmt = conn.prepare(
                    "SELECT provider, id FROM models
                     WHERE state = 'gone' AND (?1 IS NULL OR provider = ?1)",
                )?;
                let rows = stmt.query_map(params![provider], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for (provider, model) in &gone {
                conn.execute(
                    "UPDATE models SET state = 'removed', listed = 0
                     WHERE provider = ?1 AND id = ?2",
                    params![provider, model],
                )?;
                drop_model_links(conn, provider, model)?;
            }
            Ok(gone.len())
        })
    }

    /// Removes several models in one transaction (docs/specs/stable-models.md §4). A model that
    /// does not exist or is already removed is skipped. Returns how many were removed.
    pub fn remove_models(&self, models: &[(String, String)]) -> Result<usize> {
        let models = models.to_vec();
        self.write(move |conn| {
            let mut removed = 0;
            for (provider, model) in &models {
                let changed = conn.execute(
                    "UPDATE models SET state = 'removed', listed = 0
                     WHERE provider = ?1 AND id = ?2 AND state <> 'removed'",
                    params![provider, model],
                )?;
                if changed > 0 {
                    drop_model_links(conn, provider, model)?;
                    removed += 1;
                }
            }
            Ok(removed)
        })
    }

    /// Restores a removed model: `new` (unchecked, so hidden until a health check passes) when
    /// the last catalog sync still offered it, else `gone`. Returns whether it was removed.
    pub fn restore_model(&self, provider: &str, model: &str) -> Result<bool> {
        Ok(self.restore_models(&[(provider.to_string(), model.to_string())])? > 0)
    }

    /// [`Store::restore_model`] for several models in one transaction. A model that is not
    /// removed is skipped. Returns how many were restored.
    pub fn restore_models(&self, models: &[(String, String)]) -> Result<usize> {
        let models = models.to_vec();
        self.write(move |conn| {
            let mut restored = 0;
            for (provider, model) in &models {
                restored += conn.execute(
                    "UPDATE models SET
                         state = CASE WHEN missed_syncs = 0 THEN 'new' ELSE 'gone' END,
                         health = CASE WHEN missed_syncs = 0 THEN 'unknown' ELSE 'unhealthy' END,
                         health_reason = CASE WHEN missed_syncs = 0 THEN NULL ELSE 'gone' END,
                         health_fails = 0, listed = 0
                     WHERE provider = ?1 AND id = ?2 AND state = 'removed'",
                    params![provider, model],
                )?;
            }
            Ok(restored)
        })
    }

    /// Catalog as the router publishes it: models that are neither `gone` nor `removed`.
    pub fn router_models(&self, provider: &str) -> Result<Vec<Model>> {
        Ok(self
            .list_models(Some(provider))?
            .into_iter()
            .filter(ModelRow::offered)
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
                "SELECT rowid, kind, provider, \"from\", \"to\", source FROM aliases
                 ORDER BY kind, COALESCE(provider, ''), \"from\"",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(AliasRow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    provider: row.get(2)?,
                    from: row.get(3)?,
                    to: row.get(4)?,
                    source: row.get(5)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn combos(&self) -> Result<Vec<ComboRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT name, mode, stickiness, steps, step_over, updated_at
                 FROM combos ORDER BY name",
            )?;
            let rows = stmt.query_map([], |row| {
                let steps: String = row.get(3)?;
                let step_over: String = row.get(4)?;
                Ok(ComboRow {
                    name: row.get(0)?,
                    mode: row.get(1)?,
                    stickiness: row.get::<_, i64>(2)?.max(1) as u32,
                    steps: serde_json::from_str(&steps).unwrap_or_default(),
                    step_over: serde_json::from_str(&step_over)
                        .unwrap_or_else(|_| default_step_over()),
                    updated_at_ms: row.get(5)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Insert or update a combo without touching its step-over list: MCP and older callers
    /// keep whatever the row already has (a new row gets the contract default).
    pub fn upsert_combo(
        &self,
        name: &str,
        mode: &str,
        stickiness: u32,
        steps: &[String],
    ) -> Result<()> {
        self.upsert_combo_with_step_over(name, mode, stickiness, steps, None)
    }

    /// `step_over: None` keeps the stored list (contract A1: omitted means unchanged).
    pub fn upsert_combo_with_step_over(
        &self,
        name: &str,
        mode: &str,
        stickiness: u32,
        steps: &[String],
        step_over: Option<&[String]>,
    ) -> Result<()> {
        let name = name.to_string();
        let mode = mode.to_string();
        let stickiness = i64::from(stickiness.max(1));
        let steps = serde_json::to_string(steps)?;
        let step_over = step_over.map(serde_json::to_string).transpose()?;
        let default_json = serde_json::to_string(&default_step_over())?;
        let now = db::now_ms();
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO combos (name, mode, stickiness, steps, step_over, updated_at)
                 VALUES (?1, ?2, ?3, ?4, COALESCE(?5, ?6), ?7)
                 ON CONFLICT(name) DO UPDATE SET
                     mode = excluded.mode,
                     stickiness = excluded.stickiness,
                     steps = excluded.steps,
                     step_over = COALESCE(?5, combos.step_over),
                     updated_at = excluded.updated_at",
                params![name, mode, stickiness, steps, step_over, default_json, now],
            )?;
            Ok(())
        })
    }

    pub fn delete_combo(&self, name: &str) -> Result<bool> {
        let name = name.to_string();
        self.write(move |conn| {
            let changed = conn.execute("DELETE FROM combos WHERE name = ?1", [&name])?;
            Ok(changed > 0)
        })
    }

    // --- M3 admin: aliases, system prompts, peers -------------------------------------

    pub fn add_alias(
        &self,
        kind: &str,
        provider: Option<&str>,
        from: &str,
        to: &str,
    ) -> Result<i64> {
        let kind = kind.to_string();
        let provider = provider.map(str::to_string);
        let from = from.to_string();
        let to = to.to_string();
        self.write(move |conn| {
            let result = conn.execute(
                "INSERT INTO aliases (kind, provider, \"from\", \"to\", source)
                 VALUES (?1, ?2, ?3, ?4, 'user')",
                params![kind, provider, from, to],
            );
            match result {
                Ok(_) => Ok(conn.last_insert_rowid()),
                Err(rusqlite::Error::SqliteFailure(error, _))
                    if error.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    Err(StoreError::Conflict(from))
                }
                Err(error) => Err(error.into()),
            }
        })
    }

    pub fn alias_by_id(&self, id: i64) -> Result<Option<AliasRow>> {
        self.inner.readers.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT rowid, kind, provider, \"from\", \"to\", source
                     FROM aliases WHERE rowid = ?1",
                    [id],
                    |row| {
                        Ok(AliasRow {
                            id: row.get(0)?,
                            kind: row.get(1)?,
                            provider: row.get(2)?,
                            from: row.get(3)?,
                            to: row.get(4)?,
                            source: row.get(5)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    pub fn delete_alias(&self, id: i64) -> Result<bool> {
        self.write(move |conn| {
            let changed = conn.execute("DELETE FROM aliases WHERE rowid = ?1", [id])?;
            Ok(changed > 0)
        })
    }

    pub fn list_system_prompts(
        &self,
        target_kind: Option<&str>,
        target: Option<&str>,
    ) -> Result<Vec<SystemPromptRow>> {
        let mut clauses: Vec<&str> = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        if let Some(kind) = target_kind {
            clauses.push("target_kind = ?");
            values.push(Value::Text(kind.to_string()));
        }
        if let Some(target) = target {
            clauses.push("target = ?");
            values.push(Value::Text(target.to_string()));
        }
        let mut sql = String::from(
            "SELECT id, target_kind, target, mode, text, enabled, version, updated_at
             FROM system_prompts",
        );
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY target_kind, target");
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(values.iter()), system_prompt_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn system_prompt(&self, id: &str) -> Result<Option<SystemPromptRow>> {
        self.inner.readers.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, target_kind, target, mode, text, enabled, version, updated_at
                     FROM system_prompts WHERE id = ?1",
                    [id],
                    system_prompt_row,
                )
                .optional()?)
        })
    }

    pub fn insert_system_prompt(&self, row: &SystemPromptRow) -> Result<()> {
        let row = row.clone();
        let now = db::now_ms();
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO system_prompts
                     (id, target_kind, target, mode, text, enabled, version, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)",
                params![
                    row.id,
                    row.target_kind,
                    row.target,
                    row.mode,
                    row.text,
                    i64::from(row.enabled),
                    now
                ],
            )?;
            Ok(())
        })
    }

    /// Bumps `version` and returns the stored version and update time.
    pub fn update_system_prompt(&self, row: &SystemPromptRow) -> Result<(i64, i64)> {
        let row = row.clone();
        let now = db::now_ms();
        self.write(move |conn| {
            let changed = conn.execute(
                "UPDATE system_prompts
                 SET target_kind = ?2, target = ?3, mode = ?4, text = ?5, enabled = ?6,
                     version = version + 1, updated_at = ?7
                 WHERE id = ?1",
                params![
                    row.id,
                    row.target_kind,
                    row.target,
                    row.mode,
                    row.text,
                    i64::from(row.enabled),
                    now
                ],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound(row.id));
            }
            let version: i64 = conn.query_row(
                "SELECT version FROM system_prompts WHERE id = ?1",
                [&row.id],
                |row| row.get(0),
            )?;
            Ok((version, now))
        })
    }

    pub fn delete_system_prompt(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.write(move |conn| {
            let changed = conn.execute("DELETE FROM system_prompts WHERE id = ?1", [&id])?;
            Ok(changed > 0)
        })
    }

    pub fn peers(&self) -> Result<Vec<PeerRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name, url, admin_key_enc, cf_client_id_enc, cf_client_secret_enc,
                        last_seen_at, status
                 FROM peers ORDER BY name",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                    row.get::<_, Option<Vec<u8>>>(4)?,
                    row.get::<_, Option<Vec<u8>>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, name, url, admin, client, secret, last_seen, status) = row?;
                let open = |field: &str, sealed: Option<Vec<u8>>| -> Result<Option<Secret>> {
                    match sealed {
                        Some(sealed) => Ok(Some(
                            self.inner
                                .sealer
                                .open(&format!("peer:{id}:{field}"), &sealed)?,
                        )),
                        None => Ok(None),
                    }
                };
                let admin_key = open("admin_key", admin)?;
                out.push(PeerRow {
                    admin_key_hint: hint(&admin_key),
                    admin_key,
                    cf_client_id: open("cf_client_id", client)?,
                    cf_client_secret: open("cf_client_secret", secret)?,
                    id,
                    name,
                    url,
                    status,
                    last_seen_ms: last_seen,
                });
            }
            Ok(out)
        })
    }

    pub fn peer(&self, id: &str) -> Result<Option<PeerRow>> {
        Ok(self.peers()?.into_iter().find(|peer| peer.id == id))
    }

    pub fn upsert_peer(
        &self,
        id: &str,
        name: &str,
        url: &str,
        admin_key: Option<&Secret>,
        cf_client_id: Option<&Secret>,
        cf_client_secret: Option<&Secret>,
    ) -> Result<()> {
        let seal = |field: &str, value: Option<&Secret>| -> Result<Option<Vec<u8>>> {
            match value {
                Some(value) => Ok(Some(
                    self.inner
                        .sealer
                        .seal(&format!("peer:{id}:{field}"), value.expose())?,
                )),
                None => Ok(None),
            }
        };
        let admin = seal("admin_key", admin_key)?;
        let client = seal("cf_client_id", cf_client_id)?;
        let secret = seal("cf_client_secret", cf_client_secret)?;
        let id = id.to_string();
        let name = name.to_string();
        let url = url.to_string();
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO peers (id, name, url, admin_key_enc, cf_client_id_enc,
                                    cf_client_secret_enc, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'unknown')
                 ON CONFLICT (id) DO UPDATE SET
                     name = excluded.name,
                     url = excluded.url,
                     admin_key_enc = COALESCE(excluded.admin_key_enc, peers.admin_key_enc),
                     cf_client_id_enc =
                         COALESCE(excluded.cf_client_id_enc, peers.cf_client_id_enc),
                     cf_client_secret_enc =
                         COALESCE(excluded.cf_client_secret_enc, peers.cf_client_secret_enc)",
                params![id, name, url, admin, client, secret],
            )?;
            Ok(())
        })
    }

    pub fn delete_peer(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.write(move |conn| {
            let changed = conn.execute("DELETE FROM peers WHERE id = ?1", [&id])?;
            Ok(changed > 0)
        })
    }

    pub fn set_peer_status(&self, id: &str, status: &str, last_seen_ms: Option<i64>) -> Result<()> {
        let id = id.to_string();
        let status = status.to_string();
        self.write(move |conn| {
            conn.execute(
                "UPDATE peers SET status = ?2, last_seen_at = COALESCE(?3, last_seen_at)
                 WHERE id = ?1",
                params![id, status, last_seen_ms],
            )?;
            Ok(())
        })
    }

    // --- M6 admin: auto profiles and benchmark runs (PRD §5.16) -----------------------

    pub fn auto_profiles(&self) -> Result<Vec<AutoProfileRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT name, caps_required, min_context, providers_allow, providers_deny,
                        weights, seed
                 FROM auto_profiles ORDER BY name",
            )?;
            let rows = stmt.query_map([], auto_profile_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn auto_profile(&self, name: &str) -> Result<Option<AutoProfileRow>> {
        self.inner.readers.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT name, caps_required, min_context, providers_allow, providers_deny,
                            weights, seed
                     FROM auto_profiles WHERE name = ?1",
                    [name],
                    auto_profile_row,
                )
                .optional()?)
        })
    }

    /// Inserts or replaces an owner profile. Seed rows keep their flag and `updated_at` is
    /// bumped on every save.
    pub fn put_auto_profile(&self, row: AutoProfileRow) -> Result<()> {
        let mut required = row.required;
        let min_context = required
            .get("min_context")
            .and_then(serde_json::Value::as_i64)
            .filter(|value| *value > 0);
        if let serde_json::Value::Object(map) = &mut required {
            map.remove("min_context");
        }
        let required = required.to_string();
        let allow = serde_json::to_string(&row.allow_providers)?;
        let deny = serde_json::to_string(&row.deny_providers)?;
        let weights = row.weights.to_string();
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO auto_profiles
                    (name, caps_required, min_context, providers_allow, providers_deny, weights,
                     enabled, seed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 0)
                 ON CONFLICT (name) DO UPDATE SET
                     caps_required = excluded.caps_required,
                     min_context = excluded.min_context,
                     providers_allow = excluded.providers_allow,
                     providers_deny = excluded.providers_deny,
                     weights = excluded.weights",
                params![row.name, required, min_context, allow, deny, weights],
            )?;
            Ok(())
        })
    }

    /// Deletes a profile. `Some(true)` means it exists but is a seed and was kept.
    pub fn delete_auto_profile(&self, name: &str) -> Result<Option<bool>> {
        let name = name.to_string();
        self.write(move |conn| {
            let seed: Option<bool> = conn
                .query_row(
                    "SELECT seed FROM auto_profiles WHERE name = ?1",
                    [&name],
                    |row| row.get::<_, i64>(0).map(|value| value != 0),
                )
                .optional()?;
            let Some(seed) = seed else {
                return Ok(None);
            };
            if seed {
                return Ok(Some(true));
            }
            conn.execute("DELETE FROM auto_profiles WHERE name = ?1", [&name])?;
            Ok(Some(false))
        })
    }

    pub fn bench_runs(&self, model: Option<&str>) -> Result<Vec<BenchRunRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, model, provider, ts, total, scores, ttft_ms, tok_s, tokens
                 FROM bench_runs
                 WHERE (?1 IS NULL OR model = ?1 OR provider || '/' || model = ?1)
                 ORDER BY ts DESC LIMIT 500",
            )?;
            let rows = stmt.query_map([model], bench_run_row)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn insert_bench_run(&self, row: BenchRunRow) -> Result<()> {
        let scores = row.scores.to_string();
        self.write(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO bench_runs
                    (id, model, provider, ts, total, scores, ttft_ms, tok_s, tokens)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    row.id,
                    row.model,
                    row.provider,
                    row.started_ms,
                    row.score_total,
                    scores,
                    row.ttft_ms,
                    row.tokens_per_s,
                    row.tokens_used
                ],
            )?;
            Ok(())
        })
    }

    /// The latest score per provider+model, for `ModelStats.bench_score`.
    pub fn latest_bench_scores(&self) -> Result<Vec<(String, String, f64)>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT b.provider, b.model, b.total
                 FROM bench_runs b
                 WHERE b.ts = (
                     SELECT MAX(ts) FROM bench_runs
                     WHERE provider = b.provider AND model = b.model
                 )",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, f64>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// When a model was last benchmarked, for the seven-day nightly rule.
    pub fn last_bench_ms(&self, provider: &str, model: &str) -> Result<Option<i64>> {
        self.inner.readers.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT MAX(ts) FROM bench_runs WHERE provider = ?1 AND model = ?2",
                    params![provider, model],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .optional()?
                .flatten())
        })
    }

    /// Rows for the 24-hour auto score: success flag and TTFT only.
    pub fn request_stats_since(&self, since_ms: i64) -> Result<Vec<RequestStatRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT provider, COALESCE(routed_model, model), status, ttft_ms
                 FROM requests
                 WHERE ts >= ?1 AND provider IS NOT NULL AND provider <> ''",
            )?;
            let rows = stmt.query_map([since_ms], |row| {
                let provider: String = row.get(0)?;
                let model: String = row.get(1)?;
                // Rows from before `routed_model` hold the client id, often `<provider>/<id>`.
                let model = model
                    .strip_prefix(&format!("{provider}/"))
                    .map(str::to_string)
                    .unwrap_or(model);
                Ok(RequestStatRow {
                    provider,
                    model,
                    ok: row.get::<_, i64>(2)? == 200,
                    ttft_ms: row.get(3)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Total failovers in request rows since `since_ms`, for the overview KPI.
    pub fn failovers_since(&self, since_ms: i64) -> Result<i64> {
        self.inner.readers.with(|conn| {
            Ok(conn.query_row(
                "SELECT COALESCE(SUM(failovers), 0) FROM requests WHERE ts >= ?1",
                [since_ms],
                |row| row.get(0),
            )?)
        })
    }

    // --- M3 admin: request log, events, usage -----------------------------------------

    pub fn request_by_id(&self, id: &str) -> Result<Option<RequestLog>> {
        self.inner.readers.with(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, ts, key_id, model, served_model, provider, account_id, prompt_id,
                            prompt_version, status, error_code, ttft_ms, duration_ms, tokens_in,
                            tokens_out, tokens_cached, tokens_reasoning, failovers
                     FROM requests WHERE id = ?1",
                    [id],
                    raw_request,
                )
                .optional()?)
        })
    }

    /// Request-log use per `(model, key)` since a time, for combo stats (dashboard v3 A2).
    pub fn combo_usage(&self, since_ms: i64) -> Result<Vec<ComboUsageRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT model, key_id, COUNT(*),
                        COALESCE(SUM(CASE WHEN status >= 400 THEN 1 ELSE 0 END), 0)
                 FROM requests WHERE ts >= ?1 GROUP BY model, key_id",
            )?;
            let rows = stmt.query_map([since_ms], |row| {
                Ok(ComboUsageRow {
                    model: row.get(0)?,
                    key_id: row.get(1)?,
                    requests: row.get(2)?,
                    failures: row.get(3)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Events of one kind since a time, newest first (dashboard v3 A2: the combo's last
    /// step-over) and the request timeline (A4).
    pub fn events_of_kind_since(
        &self,
        kind: &str,
        since_ms: i64,
        limit: u32,
    ) -> Result<Vec<Event>> {
        let kind = kind.to_string();
        let limit = i64::from(limit.min(1000));
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT ts, level, kind, provider, account_id, request_id, message, data
                 FROM events WHERE kind = ?1 AND ts >= ?2 ORDER BY ts DESC, id DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![kind, since_ms, limit], |row| {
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

    /// The newest `request.commit` events that carry stage timings (`route_ms`), optionally
    /// for one provider, newest first. Commits without timings (`/v1/responses`) are skipped
    /// in SQL so `limit` counts samples.
    pub fn recent_timed_commits(&self, provider: Option<&str>, limit: u32) -> Result<Vec<Event>> {
        let provider = provider.map(str::to_string);
        let limit = i64::from(limit.min(1000));
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                // The inner scan walks the `events_ts` index backwards (the rowid `id` is part
                // of it) and stops after `TIMED_COMMIT_SCAN` rows.
                "SELECT ts, level, kind, provider, account_id, request_id, message, data
                 FROM (SELECT * FROM events ORDER BY ts DESC, id DESC LIMIT ?3)
                 WHERE kind = 'request.commit' AND data LIKE '%\"route_ms\"%'
                   AND (?1 IS NULL OR provider = ?1)
                 ORDER BY ts DESC, id DESC LIMIT ?2",
            )?;
            let scan = i64::from(TIMED_COMMIT_SCAN);
            let rows = stmt.query_map(params![provider, limit, scan], |row| {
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

    pub fn events_for_request(&self, request_id: &str) -> Result<Vec<Event>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT ts, level, kind, provider, account_id, request_id, message, data
                 FROM events WHERE request_id = ?1 ORDER BY ts, id",
            )?;
            let rows = stmt.query_map([request_id], |row| {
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

    /// Per model counters over a range, from the retained `requests` rows.
    pub fn usage_models(
        &self,
        since_ms: i64,
        until_ms: i64,
        provider: Option<&str>,
        key_id: Option<&str>,
    ) -> Result<Vec<UsageAggRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT COALESCE(provider, ''), model,
                        COUNT(*), SUM(CASE WHEN status = 200 THEN 0 ELSE 1 END),
                        COALESCE(SUM(tokens_in), 0), COALESCE(SUM(tokens_out), 0),
                        COALESCE(SUM(tokens_cached), 0), COALESCE(SUM(tokens_reasoning), 0),
                        COALESCE(SUM(duration_ms), 0)
                 FROM requests
                 WHERE ts >= ?1 AND ts <= ?2 AND (?3 IS NULL OR provider = ?3)
                   AND (?4 IS NULL OR key_id = ?4)
                 GROUP BY provider, model ORDER BY provider, model",
            )?;
            let rows = stmt.query_map(params![since_ms, until_ms, provider, key_id], |row| {
                Ok(UsageAggRow {
                    provider: row.get(0)?,
                    model: row.get(1)?,
                    requests: row.get(2)?,
                    errors: row.get(3)?,
                    tokens_in: row.get(4)?,
                    tokens_out: row.get(5)?,
                    tokens_cached: row.get(6)?,
                    tokens_reasoning: row.get(7)?,
                    duration_ms: row.get(8)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Non-null TTFT samples in a range, for the p50 the dashboard shows.
    pub fn usage_ttft(
        &self,
        since_ms: i64,
        until_ms: i64,
        provider: Option<&str>,
        key_id: Option<&str>,
    ) -> Result<Vec<UsageTtftRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT key_id, COALESCE(provider, ''), model, ttft_ms FROM requests
                 WHERE ts >= ?1 AND ts <= ?2 AND ttft_ms IS NOT NULL
                   AND (?3 IS NULL OR provider = ?3) AND (?4 IS NULL OR key_id = ?4)",
            )?;
            let rows = stmt.query_map(params![since_ms, until_ms, provider, key_id], |row| {
                Ok(UsageTtftRow {
                    key_id: row.get(0)?,
                    provider: row.get(1)?,
                    model: row.get(2)?,
                    ttft_ms: row.get(3)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Per key, provider and model counters for the usage performance tables.
    pub fn usage_perf_rows(
        &self,
        since_ms: i64,
        until_ms: i64,
        provider: Option<&str>,
        key_id: Option<&str>,
    ) -> Result<Vec<UsagePerfRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT key_id, COALESCE(provider, ''), model, COUNT(*),
                        SUM(CASE WHEN status = 200 THEN 0 ELSE 1 END),
                        COALESCE(SUM(tokens_in), 0), COALESCE(SUM(tokens_out), 0),
                        COALESCE(SUM(CASE WHEN ttft_ms IS NOT NULL
                                          THEN MAX(duration_ms - ttft_ms, 0) ELSE 0 END), 0)
                 FROM requests
                 WHERE ts >= ?1 AND ts <= ?2
                   AND (?3 IS NULL OR provider = ?3) AND (?4 IS NULL OR key_id = ?4)
                 GROUP BY key_id, provider, model ORDER BY provider, model",
            )?;
            let rows = stmt.query_map(params![since_ms, until_ms, provider, key_id], |row| {
                Ok(UsagePerfRow {
                    key_id: row.get(0)?,
                    provider: row.get(1)?,
                    model: row.get(2)?,
                    requests: row.get(3)?,
                    errors: row.get(4)?,
                    tokens_in: row.get(5)?,
                    tokens_out: row.get(6)?,
                    tok_duration_ms: row.get(7)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Tokens per day and provider, from the retained request rows (the daily rollup has no
    /// provider dimension, so history older than the request window is not covered here).
    /// Rows with no provider (refused before routing) are skipped, not shown as a blank series.
    pub fn usage_days_by_provider(
        &self,
        days: u32,
        utc_offset_minutes: i32,
        provider: Option<&str>,
        key_id: Option<&str>,
    ) -> Result<Vec<(String, String, i64)>> {
        let offset = format!("{} minutes", utc_offset_minutes);
        let offset_secs = i64::from(utc_offset_minutes) * 60;
        let window = format!("-{} days", days.max(1) - 1);
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT date(ts / 1000 + ?1, 'unixepoch') AS day, provider,
                        COALESCE(SUM(tokens_in + tokens_out), 0)
                 FROM requests
                 WHERE date(ts / 1000 + ?1, 'unixepoch') >= date('now', ?2, ?3)
                   AND COALESCE(provider, '') <> ''
                   AND (?4 IS NULL OR provider = ?4) AND (?5 IS NULL OR key_id = ?5)
                 GROUP BY day, provider ORDER BY day, provider",
            )?;
            let rows = stmt.query_map(
                params![offset_secs, window, offset, provider, key_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Every day from `days` ago to today in UTC, zeros filled from a recursive CTE.
    pub fn usage_days(&self, days: u32, provider: Option<&str>) -> Result<Vec<UsageDayRow>> {
        self.usage_days_at(days, provider, 0)
    }

    /// Every day from `days` ago to today in the configured zone, zeros filled from a
    /// recursive CTE. `utc_offset_minutes` is `ONEBRIDGE_TZ`'s current offset; today and
    /// anything newer than a sealed day come from the live `requests` rows.
    pub fn usage_days_at(
        &self,
        days: u32,
        provider: Option<&str>,
        utc_offset_minutes: i32,
    ) -> Result<Vec<UsageDayRow>> {
        let offset = format!("{} minutes", utc_offset_minutes);
        let offset_secs = i64::from(utc_offset_minutes) * 60;
        let window = format!("-{} days", days.max(1) - 1);
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "WITH RECURSIVE days(d) AS (
                     SELECT date('now', ?1, ?2)
                     UNION ALL
                     SELECT date(d, '+1 day') FROM days WHERE d < date('now', ?2)
                 ),
                 live AS (
                     SELECT day, requests,
                            tokens_in, tokens_out, tokens_cached, tokens_reasoning
                     FROM (
                         SELECT date(ts / 1000 + ?3, 'unixepoch') AS day, COUNT(*) AS requests,
                                SUM(tokens_in) AS tokens_in, SUM(tokens_out) AS tokens_out,
                                SUM(tokens_cached) AS tokens_cached,
                                SUM(tokens_reasoning) AS tokens_reasoning
                         FROM requests
                         WHERE date(ts / 1000 + ?3, 'unixepoch') >= date('now', ?1, ?2)
                           AND (?4 IS NULL OR provider = ?4)
                         GROUP BY day
                     )
                     UNION ALL
                     SELECT day, requests, tokens_in, tokens_out, tokens_cached,
                            tokens_reasoning
                     FROM usage_daily
                     -- Unsealed days still hold every row in `requests`, counted above.
                     WHERE sealed = 1 AND day < date('now', ?2)
                       AND (?4 IS NULL OR provider = ?4)
                 )
                 SELECT days.d, COALESCE(SUM(live.requests), 0),
                        COALESCE(SUM(live.tokens_in), 0), COALESCE(SUM(live.tokens_out), 0),
                        COALESCE(SUM(live.tokens_cached), 0),
                        COALESCE(SUM(live.tokens_reasoning), 0)
                 FROM days LEFT JOIN live ON live.day = days.d
                 GROUP BY days.d ORDER BY days.d",
            )?;
            let rows = stmt.query_map(params![window, offset, offset_secs, provider], |row| {
                Ok(UsageDayRow {
                    day: row.get(0)?,
                    requests: row.get(1)?,
                    tokens_in: row.get(2)?,
                    tokens_out: row.get(3)?,
                    tokens_cached: row.get(4)?,
                    tokens_reasoning: row.get(5)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Distinct filter values seen in the request log since `since_ms`, for the dashboard
    /// filter dropdowns. Accounts carry the provider; keys and codes are bare strings.
    pub fn request_facets(&self, since_ms: i64) -> Result<RequestFacets> {
        self.inner.readers.with(|conn| {
            let mut accounts = Vec::new();
            {
                let mut stmt = conn.prepare(
                    "SELECT DISTINCT account_id, provider FROM requests
                     WHERE ts >= ?1 AND account_id IS NOT NULL AND provider IS NOT NULL
                     ORDER BY account_id",
                )?;
                let rows = stmt.query_map([since_ms], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                for row in rows {
                    accounts.push(row?);
                }
            }
            let mut keys = Vec::new();
            {
                let mut stmt = conn.prepare(
                    "SELECT DISTINCT key_id FROM requests
                     WHERE ts >= ?1 AND key_id IS NOT NULL ORDER BY key_id",
                )?;
                let rows = stmt.query_map([since_ms], |row| row.get::<_, String>(0))?;
                for row in rows {
                    keys.push(row?);
                }
            }
            let mut error_codes = Vec::new();
            {
                let mut stmt = conn.prepare(
                    "SELECT DISTINCT error_code FROM requests
                     WHERE ts >= ?1 AND error_code IS NOT NULL AND error_code <> ''
                     ORDER BY error_code",
                )?;
                let rows = stmt.query_map([since_ms], |row| row.get::<_, String>(0))?;
                for row in rows {
                    error_codes.push(row?);
                }
            }
            Ok(RequestFacets {
                accounts,
                keys,
                error_codes,
            })
        })
    }

    /// Events of one kind since `since_ms`, optionally for one provider.
    pub fn count_events(&self, kind: &str, provider: Option<&str>, since_ms: i64) -> Result<i64> {
        self.inner.readers.with(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM events
                 WHERE kind = ?1 AND ts >= ?2 AND (?3 IS NULL OR provider = ?3)",
                params![kind, since_ms, provider],
                |row| row.get(0),
            )?)
        })
    }

    /// The last `provider.health` event before the window plus every one inside it, ordered,
    /// so the caller can integrate a health timeline. The health value lives in `data`.
    pub fn provider_health_events(
        &self,
        provider: &str,
        since_ms: i64,
        until_ms: i64,
    ) -> Result<Vec<(i64, String)>> {
        self.inner.readers.with(|conn| {
            let mut out = Vec::new();
            let seed: Option<(i64, String)> = conn
                .query_row(
                    "SELECT ts, data FROM events
                     WHERE kind = 'provider.health' AND provider = ?1 AND ts < ?2
                     ORDER BY ts DESC, id DESC LIMIT 1",
                    params![provider, since_ms],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some(seed) = seed {
                out.push(health_event_row(seed));
            }
            let mut stmt = conn.prepare(
                "SELECT ts, data FROM events
                 WHERE kind = 'provider.health' AND provider = ?1
                   AND ts >= ?2 AND ts <= ?3
                 ORDER BY ts, id",
            )?;
            let rows = stmt.query_map(params![provider, since_ms, until_ms], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
            for row in rows {
                out.push(health_event_row(row?));
            }
            Ok(out)
        })
    }

    /// Requests and errors per minute since `since_ms`, for the overview sparkline.
    pub fn requests_per_minute(&self, since_ms: i64) -> Result<Vec<(i64, i64, i64)>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT (ts / 60000) * 60000 AS minute, COUNT(*),
                        SUM(CASE WHEN status = 200 THEN 0 ELSE 1 END)
                 FROM requests WHERE ts >= ?1 GROUP BY minute ORDER BY minute",
            )?;
            let rows = stmt.query_map([since_ms], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn db_path(&self) -> std::path::PathBuf {
        self.inner.path.clone()
    }

    pub fn db_size_bytes(&self) -> u64 {
        std::fs::metadata(&self.inner.path)
            .map(|meta| meta.len())
            .unwrap_or(0)
    }

    pub fn probe_reports(&self, provider: &str) -> Result<Vec<ProbeReportRow>> {
        self.inner.readers.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT provider, model, state, detail, checked_at
                 FROM probe_reports WHERE provider = ?1 ORDER BY model",
            )?;
            let rows = stmt.query_map([provider], |row| {
                Ok(ProbeReportRow {
                    provider: row.get(0)?,
                    model: row.get(1)?,
                    state: row.get(2)?,
                    detail: row.get(3)?,
                    checked_at_ms: row.get(4)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Replaces the reports of one provider with a fresh probe round.
    pub fn save_probe_reports(&self, provider: &str, reports: &[ProbeReportRow]) -> Result<()> {
        let provider = provider.to_string();
        let reports = reports.to_vec();
        self.write(move |conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let result = (|| -> Result<()> {
                conn.execute("DELETE FROM probe_reports WHERE provider = ?1", [&provider])?;
                let mut stmt = conn.prepare(
                    "INSERT INTO probe_reports (provider, model, state, detail, checked_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for report in &reports {
                    stmt.execute(params![
                        report.provider,
                        report.model,
                        report.state,
                        report.detail,
                        report.checked_at_ms,
                    ])?;
                }
                Ok(())
            })();
            match result {
                Ok(()) => {
                    conn.execute_batch("COMMIT")?;
                    Ok(())
                }
                Err(error) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    Err(error)
                }
            }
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
            delete_catalog(conn, &id)?;
            Ok(())
        })
    }

    /// What [`Store::merge_providers`] would write, from the same rows, touching nothing.
    pub fn merge_preview(&self, merge: &MergeProviders) -> Result<MergeOutcome> {
        let instances = self.provider_instances()?;
        let accounts = self.inner.readers.with(read_merge_accounts)?;
        let plan = merge_plan(merge, instances, accounts)?;
        let mut outcome = merge_outcome(&plan);
        let sources = plan.sources();
        self.inner.readers.with(|conn| {
            let counts =
                rewrite_references(conn, &sources, &plan.id, &mut outcome.warnings, false)?;
            outcome.rewritten_keys = counts.0;
            outcome.rewritten_combos = counts.1;
            outcome.rewritten_auto_profiles = counts.2;
            outcome.rewritten_aliases = counts.3;
            Ok(())
        })?;
        Ok(outcome)
    }

    /// Applies a merge in one transaction, re-reading every row it writes inside it: the
    /// sources and their unsealed keys, the accounts it moves, the assignments it migrates and
    /// the references it rewrites.
    pub fn merge_providers(&self, merge: MergeProviders) -> Result<MergeOutcome> {
        let sealer = Arc::clone(&self.inner.sealer);
        self.write(move |conn| {
            let instances = read_merge_instances(conn, &sealer, &merge.sources)?;
            let accounts = read_merge_accounts(conn)?;
            let plan = merge_plan(&merge, instances, accounts)?;
            let target_is_source = merge.sources.iter().any(|id| id == &merge.id);
            let target_exists: Option<String> = conn
                .query_row(
                    "SELECT id FROM provider_instances WHERE id = ?1",
                    [&merge.id],
                    |row| row.get(0),
                )
                .optional()?;
            if target_exists.is_some() && !target_is_source {
                return Err(StoreError::Conflict(format!(
                    "provider id `{}` is already in use",
                    merge.id
                )));
            }
            if !target_is_source {
                let alias: Option<String> = conn
                    .query_row(
                        "SELECT \"to\" FROM aliases WHERE kind = 'prefix' AND \"from\" = ?1",
                        [&merge.id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(to) = alias {
                    return Err(StoreError::Conflict(format!(
                        "`{}` is a prefix alias for `{to}`",
                        merge.id
                    )));
                }
            }
            let mut outcome = merge_outcome(&plan);
            write_target_row(conn, &merge_target_row(&plan))?;
            for id in &merge.sources {
                if id == &merge.id {
                    continue;
                }
                let changed = conn.execute("DELETE FROM provider_instances WHERE id = ?1", [id])?;
                if changed != 1 {
                    return Err(StoreError::Conflict(format!(
                        "provider `{id}` changed during the merge"
                    )));
                }
                delete_catalog(conn, id)?;
            }
            let assignments = merge_assignments(conn, &merge.sources)?;
            let mut taken = account_names(conn, &merge.id)?;
            let now = db::now_ms();
            for (index, instance) in plan.instances.iter().enumerate() {
                let route = assignments.get(&instance.id).map(String::as_str);
                if let Some(secret) = instance
                    .secret
                    .as_ref()
                    .filter(|secret| !secret.expose().is_empty())
                {
                    let account_id = format!("acc_{}", random_text(12));
                    let name = unique_name(&instance_label(instance), &mut taken);
                    let sealed = sealer.seal(&format!("account:{account_id}"), secret.expose())?;
                    conn.execute(
                        "INSERT INTO accounts (
                            id, provider, name, identity, label, group_name, plan, priority,
                            disabled, status, status_reason, proxy_url, egress_route, secret,
                            meta, last_used_at, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, NULL, ?4, NULL, NULL, ?5, 0, 'active', NULL, NULL,
                            ?6, ?7, '{}', NULL, ?8, ?8)",
                        params![
                            account_id,
                            merge.id,
                            name,
                            instance_label(instance),
                            index as i64,
                            route,
                            sealed,
                            now,
                        ],
                    )?;
                }
                for account in plan
                    .accounts
                    .iter()
                    .filter(|account| account.provider == instance.id)
                {
                    if instance.id == merge.id {
                        // Its own accounts keep their name; only fill a missing override.
                        conn.execute(
                            "UPDATE accounts SET egress_route = COALESCE(egress_route, ?1)
                             WHERE id = ?2",
                            params![route, account.id],
                        )?;
                        continue;
                    }
                    let name = unique_name(&account.name, &mut taken);
                    let changed = conn.execute(
                        "UPDATE accounts SET provider = ?1, name = ?2,
                            egress_route = COALESCE(egress_route, ?3), updated_at = ?4
                         WHERE id = ?5 AND provider = ?6",
                        params![merge.id, name, route, now, account.id, instance.id],
                    )?;
                    if changed != 1 {
                        return Err(StoreError::Conflict(format!(
                            "account `{}` changed during the merge",
                            account.name
                        )));
                    }
                }
            }
            for id in &merge.sources {
                conn.execute("DELETE FROM egress_assignments WHERE provider = ?1", [id])?;
            }
            let sources = plan.sources();
            let (keys, combos, profiles, aliases) =
                rewrite_references(conn, &sources, &merge.id, &mut outcome.warnings, true)?;
            outcome.rewritten_keys = keys;
            outcome.rewritten_combos = combos;
            outcome.rewritten_auto_profiles = profiles;
            outcome.rewritten_aliases = aliases;
            for id in &merge.sources {
                if id == &merge.id {
                    continue;
                }
                conn.execute(
                    "INSERT OR IGNORE INTO model_overrides
                        (provider, id, display, context, caps)
                     SELECT ?1, id, display, context, caps FROM model_overrides
                     WHERE provider = ?2",
                    params![merge.id, id],
                )?;
                conn.execute("DELETE FROM model_overrides WHERE provider = ?1", [id])?;
                for key in [
                    format!("provider.{id}.profile"),
                    format!("provider.{id}.avatar_image"),
                ] {
                    conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
                }
                conn.execute(
                    "DELETE FROM aliases WHERE kind = 'prefix' AND \"from\" = ?1",
                    [id],
                )?;
                conn.execute(
                    "INSERT INTO aliases (kind, provider, \"from\", \"to\", source)
                     VALUES ('prefix', NULL, ?1, ?2, 'user')",
                    params![id, merge.id],
                )?;
            }
            let first_id = &plan.instances[0].id;
            for suffix in ["strategy", "gates"] {
                let value: Option<String> = conn
                    .query_row(
                        "SELECT value FROM settings WHERE key = ?1",
                        [format!("provider.{first_id}.{suffix}")],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(value) = value {
                    conn.execute(
                        "INSERT INTO settings (key, value, secret, updated_at)
                         VALUES (?1, ?2, NULL, ?3)
                         ON CONFLICT(key) DO UPDATE SET
                             value = excluded.value, updated_at = excluded.updated_at",
                        params![format!("provider.{}.{suffix}", merge.id), value, now],
                    )?;
                }
            }
            Ok(outcome)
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
        if let Some(until) = filter.until_ms {
            clauses.push("ts <= ?");
            values.push(Value::Integer(until));
        }
        if let Some(provider) = &filter.provider {
            clauses.push("provider = ?");
            values.push(Value::Text(provider.clone()));
        }
        if let Some(model) = &filter.model {
            clauses.push("model = ?");
            values.push(Value::Text(model.clone()));
        }
        if let Some(account) = &filter.account_id {
            clauses.push("account_id = ?");
            values.push(Value::Text(account.clone()));
        }
        if let Some(text) = &filter.status_text {
            match text.as_str() {
                "ok" => clauses.push("status = 200"),
                "error" => clauses.push("status <> 200"),
                code => {
                    clauses.push("(error_code = ? OR CAST(status AS TEXT) = ?)");
                    values.push(Value::Text(code.to_string()));
                    values.push(Value::Text(code.to_string()));
                }
            }
        }
        if let Some(code) = &filter.error_code {
            clauses.push("error_code = ?");
            values.push(Value::Text(code.clone()));
        }
        if let Some(q) = &filter.q
            && !q.trim().is_empty()
        {
            clauses.push("(model LIKE ? OR served_model LIKE ?)");
            let needle = format!("%{}%", q.trim());
            values.push(Value::Text(needle.clone()));
            values.push(Value::Text(needle));
        }
        if let Some(status) = filter.status {
            clauses.push("status = ?");
            values.push(Value::Integer(i64::from(status)));
        }
        if let Some(key_id) = &filter.key_id {
            clauses.push("key_id = ?");
            values.push(Value::Text(key_id.clone()));
        }
        if filter.failovers_only {
            clauses.push("failovers > 0");
        }
        if let Some(before) = filter.before_ts_ms {
            clauses.push("(ts < ? OR (ts = ? AND id < ?))");
            values.push(Value::Integer(before));
            values.push(Value::Integer(before));
            values.push(Value::Text(
                filter.before_id.clone().unwrap_or_else(|| "~".to_string()),
            ));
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
        self.rollup_and_prune_in(retention_days, now_ms, 0)
    }

    /// [`Self::rollup_and_prune_at`] with the configured zone's current UTC offset in
    /// minutes, so sealed `usage_daily` days follow `ONEBRIDGE_TZ` (PRD §5.10).
    pub fn rollup_and_prune_in(
        &self,
        retention_days: u32,
        now_ms: i64,
        utc_offset_minutes: i32,
    ) -> Result<()> {
        let offset_secs = i64::from(utc_offset_minutes) * 60;
        let cutoff = now_ms - i64::from(retention_days) * 86_400_000;
        // Only whole days in the configured zone that ended before the cutoff are pruned, so
        // no row is deleted while its day can still receive requests. The boundary day keeps
        // all its rows.
        let shifted = cutoff + offset_secs * 1_000;
        let prune_before = shifted - shifted.rem_euclid(86_400_000) - offset_secs * 1_000;
        // The writer runs every closure inside one transaction, so the rollup, the seal and the
        // delete below commit together or not at all.
        self.write(move |conn| {
            // Open days still hold every row: recompute, replacing any earlier total.
            conn.execute(
                "INSERT INTO usage_daily (
                    day, provider, model, requests, tokens_in, tokens_out, tokens_cached,
                    tokens_reasoning, sealed
                 )
                 SELECT date(ts / 1000 + ?2, 'unixepoch'), COALESCE(provider, ''), model, COUNT(*),
                        COALESCE(SUM(tokens_in), 0), COALESCE(SUM(tokens_out), 0),
                        COALESCE(SUM(tokens_cached), 0), COALESCE(SUM(tokens_reasoning), 0), 0
                 FROM requests WHERE ts >= ?1
                 GROUP BY 1, 2, 3
                 ON CONFLICT (day, provider, model) DO UPDATE SET
                    requests = excluded.requests, tokens_in = excluded.tokens_in,
                    tokens_out = excluded.tokens_out, tokens_cached = excluded.tokens_cached,
                    tokens_reasoning = excluded.tokens_reasoning, sealed = 0",
                params![prune_before, offset_secs],
            )?;
            // Days about to lose their rows merge into usage_daily exactly once. An unsealed
            // day is fully present, so its total replaces; a sealed day can only hold late
            // rows, which are added to the total already stored for it.
            conn.execute(
                "INSERT INTO usage_daily (
                    day, provider, model, requests, tokens_in, tokens_out, tokens_cached,
                    tokens_reasoning, sealed
                 )
                 SELECT date(ts / 1000 + ?2, 'unixepoch'), COALESCE(provider, ''), model, COUNT(*),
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
                params![prune_before, offset_secs],
            )?;
            conn.execute("DELETE FROM requests WHERE ts < ?1", [prune_before])?;
            Ok(())
        })
    }

    /// Deletes `events` rows older than `cutoff_ms`; returns how many were removed. Runs on
    /// the writer thread so it commits in order with the event rows already queued.
    pub fn prune_events(&self, cutoff_ms: i64) -> Result<usize> {
        self.write(move |conn| Ok(conn.execute("DELETE FROM events WHERE ts < ?1", [cutoff_ms])?))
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
                    status_reason, proxy_url, egress_route, meta, last_used_at, secret,
                    created_at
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

/// The label a merged source shows: its display name, or its id when it has none.
fn instance_label(row: &ProviderInstanceRow) -> String {
    let display = row.display.as_deref().unwrap_or("").trim();
    if display.is_empty() {
        row.id.clone()
    } else {
        display.to_string()
    }
}

/// Validates the request against the rows read in this scope and lines them up in request
/// order. Runs once for the preview and again inside the merge transaction.
fn merge_plan(
    merge: &MergeProviders,
    instances: Vec<ProviderInstanceRow>,
    accounts: Vec<MergePlanAccount>,
) -> Result<MergePlan> {
    if merge.sources.len() < 2 {
        return Err(StoreError::Invalid(
            "a merge needs at least two sources".into(),
        ));
    }
    let mut ordered = Vec::with_capacity(merge.sources.len());
    for id in &merge.sources {
        let row = instances.iter().find(|row| &row.id == id).ok_or_else(|| {
            StoreError::Conflict(format!("provider `{id}` disappeared during the merge"))
        })?;
        if row.kind != "openai-compat" {
            return Err(StoreError::Invalid(format!(
                "provider `{id}` is not an openai-compat provider"
            )));
        }
        ordered.push(row.clone());
    }
    let first = &ordered[0];
    for row in &ordered[1..] {
        if row.base_url.trim_end_matches('/') != first.base_url.trim_end_matches('/') {
            return Err(StoreError::Invalid(format!(
                "providers `{}` and `{}` do not share a base URL",
                first.id, row.id
            )));
        }
        if row.auth_kind != first.auth_kind {
            return Err(StoreError::Invalid(format!(
                "providers `{}` and `{}` do not share an auth kind",
                first.id, row.id
            )));
        }
    }
    Ok(MergePlan {
        id: merge.id.clone(),
        display: merge.display.clone(),
        instances: ordered,
        accounts: accounts
            .into_iter()
            .filter(|account| merge.sources.contains(&account.provider))
            .collect(),
    })
}

fn merge_outcome(plan: &MergePlan) -> MergeOutcome {
    let mut outcome = MergeOutcome {
        base_url: plan.instances[0].base_url.clone(),
        ..MergeOutcome::default()
    };
    for instance in &plan.instances {
        if instance
            .secret
            .as_ref()
            .is_some_and(|secret| !secret.expose().is_empty())
        {
            outcome.accounts.push(MergeAccountOutcome {
                label: instance_label(instance),
                from: instance.id.clone(),
            });
        }
        for account in plan
            .accounts
            .iter()
            .filter(|account| account.provider == instance.id && instance.id != plan.id)
        {
            outcome.accounts.push(MergeAccountOutcome {
                label: account
                    .label
                    .clone()
                    .unwrap_or_else(|| account.name.clone()),
                from: instance.id.clone(),
            });
        }
    }
    outcome.aliases = plan
        .instances
        .iter()
        .filter(|row| row.id != plan.id)
        .map(|row| MergeAliasOutcome {
            from: row.id.clone(),
            to: plan.id.clone(),
        })
        .collect();
    outcome
}

/// The target row: the first source's transport, every source's static models, and no key.
/// The target is enabled unless every source was disabled.
fn merge_target_row(plan: &MergePlan) -> NewProviderInstance {
    let first = &plan.instances[0];
    let mut models: Vec<String> = Vec::new();
    for instance in &plan.instances {
        for model in &instance.models {
            if !models.contains(model) {
                models.push(model.clone());
            }
        }
    }
    NewProviderInstance {
        id: plan.id.clone(),
        kind: "openai-compat".to_string(),
        base_url: first.base_url.clone(),
        auth_kind: first.auth_kind.clone(),
        auth_header: first.auth_header.clone(),
        secret: None,
        headers: first.headers.clone(),
        model_source: first.model_source.clone(),
        models: if first.model_source == "static" {
            models
        } else {
            first.models.clone()
        },
        mode: first.mode.clone(),
        egress: first.egress.clone(),
        rpm: first.rpm,
        concurrency: first.concurrency,
        disabled: plan.instances.iter().all(|row| row.disabled),
        display: Some(plan.display.clone()),
    }
}

fn read_merge_instances(
    conn: &Connection,
    sealer: &Sealer,
    ids: &[String],
) -> Result<Vec<ProviderInstanceRow>> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let row: Option<ProviderInstanceRow> = conn
            .query_row(
                "SELECT id, kind, base_url, auth_kind, auth_header, secret, headers, model_source,
                        models, mode, egress, rpm, concurrency, disabled, display
                 FROM provider_instances WHERE id = ?1",
                [id],
                |row| {
                    let secret: Option<Vec<u8>> = row.get(5)?;
                    Ok(ProviderInstanceRow {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                        base_url: row.get(2)?,
                        auth_kind: row.get(3)?,
                        auth_header: row.get(4)?,
                        // Unsealed below, outside the rusqlite closure.
                        secret: secret.map(|_| Secret::new(Vec::new())),
                        headers: serde_json::from_str(&row.get::<_, String>(6)?)
                            .unwrap_or_default(),
                        model_source: row.get(7)?,
                        models: serde_json::from_str(&row.get::<_, String>(8)?).unwrap_or_default(),
                        mode: row.get(9)?,
                        egress: row.get(10)?,
                        rpm: row.get::<_, Option<i64>>(11)?.map(|value| value as u32),
                        concurrency: row.get::<_, Option<i64>>(12)?.map(|value| value as usize),
                        disabled: row.get::<_, i64>(13)? != 0,
                        display: row.get(14)?,
                    })
                },
            )
            .optional()?;
        let Some(mut row) = row else { continue };
        if row.secret.is_some() {
            let sealed: Vec<u8> = conn.query_row(
                "SELECT secret FROM provider_instances WHERE id = ?1",
                [id],
                |row| row.get(0),
            )?;
            row.secret = Some(sealer.open(&format!("instance:{id}"), &sealed)?);
        }
        out.push(row);
    }
    Ok(out)
}

fn read_merge_accounts(conn: &Connection) -> Result<Vec<MergePlanAccount>> {
    let mut stmt =
        conn.prepare("SELECT id, provider, name, label FROM accounts ORDER BY provider, name")?;
    let rows = stmt.query_map([], |row| {
        Ok(MergePlanAccount {
            id: row.get(0)?,
            provider: row.get(1)?,
            name: row.get(2)?,
            label: row.get(3)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn merge_assignments(
    conn: &Connection,
    ids: &[String],
) -> Result<std::collections::HashMap<String, String>> {
    let mut stmt = conn.prepare("SELECT provider, route_id FROM egress_assignments")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out = std::collections::HashMap::new();
    for row in rows {
        let (provider, route) = row?;
        if ids.contains(&provider) {
            out.insert(provider, route);
        }
    }
    Ok(out)
}

/// Names already in use under `provider`, so a merge never breaks `UNIQUE(provider, name)`.
fn account_names(conn: &Connection, provider: &str) -> Result<std::collections::HashSet<String>> {
    let mut stmt = conn.prepare("SELECT name FROM accounts WHERE provider = ?1")?;
    let rows = stmt.query_map([provider], |row| row.get::<_, String>(0))?;
    let mut names = std::collections::HashSet::new();
    for name in rows {
        names.insert(name?);
    }
    Ok(names)
}

fn unique_name(name: &str, taken: &mut std::collections::HashSet<String>) -> String {
    let base = name.trim();
    let base = if base.is_empty() { "account" } else { base };
    if taken.insert(base.to_string()) {
        return base.to_string();
    }
    let mut index = 2u32;
    loop {
        let candidate = format!("{base} {index}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
        index += 1;
    }
}

fn parse_string_list(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

fn json_list(values: &[String]) -> Result<String> {
    Ok(serde_json::to_string(values)?)
}

/// Rewrites `<source>/<rest>` (case-insensitive, as `access::matches` compares) to
/// `<target>/<rest>`, keeping the rest's spelling. `None` when no source matches.
fn rewritten_prefix(
    value: &str,
    sources: &std::collections::HashSet<String>,
    target: &str,
) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let source = sources.iter().find(|source| {
        lower
            .strip_prefix(&source.to_ascii_lowercase())
            .is_some_and(|tail| tail.starts_with('/'))
    })?;
    let rewritten = format!("{target}{}", &value[source.len()..]);
    // A source equal to the target rewrites to the same value: that is not a change.
    (rewritten != value).then_some(rewritten)
}

/// Like [`rewritten_prefix`], but a leading access deny marker (`!` or `-`) survives and is
/// returned, because a deny now covers every key the merge combined.
fn rewrite_value(
    value: &str,
    sources: &std::collections::HashSet<String>,
    target: &str,
) -> Option<(Option<char>, String)> {
    let marker = value
        .chars()
        .next()
        .filter(|sign| matches!(sign, '!' | '-'));
    let rest = match marker {
        Some(_) => &value[1..],
        None => value,
    };
    let rewritten = rewritten_prefix(rest, sources, target)?;
    let prefix = if marker.is_some() { &value[..1] } else { "" };
    Some((marker, format!("{prefix}{rewritten}")))
}

fn rewrite_prefixes(
    values: &mut [String],
    sources: &std::collections::HashSet<String>,
    target: &str,
) -> bool {
    let mut changed = false;
    for value in values {
        if let Some(new) = rewritten_prefix(value, sources, target) {
            *value = new;
            changed = true;
        }
    }
    changed
}

/// Rewrites provider ids in an auto profile's allow/deny lists; `true` when one changed.
fn rewrite_providers(
    values: &mut [String],
    sources: &std::collections::HashSet<String>,
    target: &str,
) -> bool {
    let mut changed = false;
    for value in values {
        if sources.contains(value) && value != target {
            *value = target.to_string();
            changed = true;
        }
    }
    changed
}

/// Rewrites a key's `allowed_models`; a rewritten deny is reported, since it now denies every
/// key the merge combined.
fn rewrite_key_models(
    name: &str,
    raw: &str,
    sources: &std::collections::HashSet<String>,
    target: &str,
    warnings: &mut Vec<String>,
) -> Option<Vec<String>> {
    let mut models = parse_string_list(raw);
    let mut changed = false;
    for value in &mut models {
        let Some((marker, new)) = rewrite_value(value, sources, target) else {
            continue;
        };
        if marker.is_some() {
            warnings.push(format!(
                "key {name} denied {value}; after the merge it denies {new} (every merged key)"
            ));
        }
        *value = new;
        changed = true;
    }
    changed.then_some(models)
}

/// An existing alias that points at a source (`to`) now points at the target.
fn retarget_alias(
    kind: &str,
    to: &str,
    sources: &std::collections::HashSet<String>,
    target: &str,
) -> Option<String> {
    match kind {
        "prefix" if sources.contains(to) && to != target => Some(target.to_string()),
        "model" => rewritten_prefix(to, sources, target),
        _ => None,
    }
}

/// Writes the target instance row, always clearing any instance key it had before: after a
/// merge every credential lives on an account.
fn write_target_row(conn: &Connection, target: &NewProviderInstance) -> Result<()> {
    let headers = serde_json::to_string(&target.headers)?;
    let models = serde_json::to_string(&target.models)?;
    conn.execute(
        "INSERT INTO provider_instances
            (id, kind, base_url, auth_kind, auth_header, secret, headers, model_source,
             models, mode, egress, rpm, concurrency, disabled, display)
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT(id) DO UPDATE SET
            kind = excluded.kind,
            base_url = excluded.base_url,
            auth_kind = excluded.auth_kind,
            auth_header = excluded.auth_header,
            secret = NULL,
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
            target.id,
            target.kind,
            target.base_url,
            target.auth_kind,
            target.auth_header,
            headers,
            target.model_source,
            models,
            target.mode,
            target.egress,
            target.rpm.map(i64::from),
            target.concurrency.map(|value| value as i64),
            i64::from(target.disabled),
            target.display,
        ],
    )?;
    Ok(())
}

/// Rewrites the stored references that name a source — API keys (deny markers included),
/// combo steps, auto-profile provider lists and aliases that point at one — and returns how
/// many rows of each changed. `write` updates the rows; a preview only counts them.
fn rewrite_references(
    conn: &Connection,
    sources: &std::collections::HashSet<String>,
    target: &str,
    warnings: &mut Vec<String>,
    write: bool,
) -> Result<(usize, usize, usize, usize)> {
    let mut keys = 0;
    let mut rows = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT id, name, allowed_models FROM api_keys")?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in mapped {
            rows.push(row?);
        }
    }
    for (id, name, raw) in rows {
        if let Some(models) = rewrite_key_models(&name, &raw, sources, target, warnings) {
            if write {
                conn.execute(
                    "UPDATE api_keys SET allowed_models = ?2 WHERE id = ?1",
                    params![id, json_list(&models)?],
                )?;
            }
            keys += 1;
        }
    }
    let mut combos = 0;
    let mut rows = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT name, steps FROM combos")?;
        let mapped = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in mapped {
            rows.push(row?);
        }
    }
    for (name, raw) in rows {
        let mut steps = parse_string_list(&raw);
        if rewrite_prefixes(&mut steps, sources, target) {
            if write {
                conn.execute(
                    "UPDATE combos SET steps = ?2 WHERE name = ?1",
                    params![name, json_list(&steps)?],
                )?;
            }
            combos += 1;
        }
    }
    let mut profiles = 0;
    let mut rows = Vec::new();
    {
        let mut stmt =
            conn.prepare("SELECT name, providers_allow, providers_deny FROM auto_profiles")?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in mapped {
            rows.push(row?);
        }
    }
    for (name, allow, deny) in rows {
        let mut allow = parse_string_list(&allow);
        let mut deny = parse_string_list(&deny);
        let allow_changed = rewrite_providers(&mut allow, sources, target);
        let deny_changed = rewrite_providers(&mut deny, sources, target);
        if allow_changed || deny_changed {
            if write {
                conn.execute(
                    "UPDATE auto_profiles SET providers_allow = ?2, providers_deny = ?3
                     WHERE name = ?1",
                    params![name, json_list(&allow)?, json_list(&deny)?],
                )?;
            }
            profiles += 1;
        }
    }
    let mut aliases = 0;
    let mut rows = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT rowid, kind, \"to\" FROM aliases")?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in mapped {
            rows.push(row?);
        }
    }
    for (id, kind, to) in rows {
        let Some(new) = retarget_alias(&kind, &to, sources, target) else {
            continue;
        };
        if write {
            conn.execute(
                "UPDATE aliases SET \"to\" = ?2 WHERE rowid = ?1",
                params![id, new],
            )?;
        }
        aliases += 1;
    }
    Ok((keys, combos, profiles, aliases))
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
    egress_route: Option<String>,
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
            egress_route: row.get(11)?,
            meta: row.get(12)?,
            last_used_at: row.get(13)?,
            secret: row.get(14)?,
            created_at: row.get(15)?,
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
            egress_route: self.egress_route,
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
    allowed_models: String,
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
            allowed_models: parse_allowed_models(&self.allowed_models),
            created_at_ms: self.created_at,
            last_used_at_ms: self.last_used_at,
            revoked_at_ms: self.revoked_at,
        })
    }
}

/// Reads a stored model list; one that is not a JSON array of strings denies every model.
fn parse_allowed_models(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_else(|_| vec![DENY_ALL_MODELS.to_string()])
}

fn health_event_row((ts, data): (i64, String)) -> (i64, String) {
    let health = serde_json::from_str::<serde_json::Value>(&data)
        .ok()
        .and_then(|value| value.get("health")?.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string());
    (ts, health)
}

fn raw_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<RequestLog> {
    Ok(RequestLog {
        id: row.get(0)?,
        ts_ms: row.get(1)?,
        key_id: row.get(2)?,
        model: row.get(3)?,
        served_model: row.get(4)?,
        routed_model: None,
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

fn auto_profile_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AutoProfileRow> {
    let allow: String = row.get(3)?;
    let deny: String = row.get(4)?;
    let mut required: serde_json::Value =
        serde_json::from_str(&row.get::<_, String>(1)?).unwrap_or_default();
    if let serde_json::Value::Object(map) = &mut required {
        map.insert(
            "min_context".to_string(),
            serde_json::json!(row.get::<_, Option<i64>>(2)?),
        );
    }
    Ok(AutoProfileRow {
        name: row.get(0)?,
        required,
        allow_providers: serde_json::from_str(&allow).unwrap_or_default(),
        deny_providers: serde_json::from_str(&deny).unwrap_or_default(),
        weights: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
        seed: row.get::<_, i64>(6)? != 0,
        updated_at_ms: None,
    })
}

fn bench_run_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BenchRunRow> {
    Ok(BenchRunRow {
        id: row.get(0)?,
        model: row.get(1)?,
        provider: row.get(2)?,
        started_ms: row.get(3)?,
        score_total: row.get::<_, f64>(4)? as i64,
        scores: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
        ttft_ms: row.get(6)?,
        tokens_per_s: row.get(7)?,
        tokens_used: row.get(8)?,
    })
}

fn system_prompt_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SystemPromptRow> {
    Ok(SystemPromptRow {
        id: row.get(0)?,
        target_kind: row.get(1)?,
        target: row.get(2)?,
        mode: row.get(3)?,
        text: row.get(4)?,
        enabled: row.get::<_, i64>(5)? != 0,
        version: row.get(6)?,
        updated_at_ms: row.get(7)?,
    })
}

/// Last four characters for a masked secret display.
fn hint(secret: &Option<Secret>) -> String {
    let Some(secret) = secret else {
        return String::new();
    };
    let text = String::from_utf8_lossy(secret.expose());
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(4)..].iter().collect()
}

/// A removed model's override and every account's selection of it.
fn drop_model_links(conn: &Connection, provider: &str, model: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM model_overrides WHERE provider = ?1 AND id = ?2",
        params![provider, model],
    )?;
    conn.execute(
        "DELETE FROM account_models
         WHERE model = ?2 AND account_id IN (SELECT id FROM accounts WHERE provider = ?1)",
        params![provider, model],
    )?;
    Ok(())
}

/// A removed provider's catalog and model probes go with it, so the Models page and `/v1/models`
/// never list a provider that no longer exists. Model overrides stay: they are the user's own.
fn delete_catalog(conn: &Connection, provider: &str) -> Result<()> {
    conn.execute("DELETE FROM models WHERE provider = ?1", [provider])?;
    conn.execute("DELETE FROM probe_reports WHERE provider = ?1", [provider])?;
    Ok(())
}
