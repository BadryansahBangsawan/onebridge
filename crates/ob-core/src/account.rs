//! Accounts and their quota, as the router sees them in its in-memory snapshot.

use serde::{Deserialize, Serialize};

use crate::secret::Secret;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AccountId(pub String);

/// Health of an account (PRD §5.9). `paused` is the owner's switch, the rest is health.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Active,
    Cooling,
    Expired,
    Exhausted,
    Degraded,
    /// Set by `Kind::Banned`; only the owner clears it.
    Quarantined,
    Paused,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub id: AccountId,
    /// Provider id, e.g. `gemini`, `freepi`, `free`, or an `openai-compat` instance id.
    pub provider: String,
    pub name: String,
    pub label: Option<String>,
    pub group: Option<String>,
    pub plan: Option<String>,
    pub priority: i32,
    pub status: AccountStatus,
    pub proxy_url: Option<String>,
    /// Unsealed credential. Lives only in memory.
    pub secret: Secret,
    /// Provider-specific data (identity, session id, client identity, flags). Never secrets.
    pub meta: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaBucket {
    /// `5h`, `week`, `credits`, `hour`, `day`, or `sub:<model>` for synthetic per-model buckets.
    pub bucket: String,
    pub group: Option<String>,
    /// Remaining fraction 0.0–1.0 when only a fraction is known.
    pub remaining: f64,
    pub total: Option<f64>,
    /// Unix milliseconds.
    pub reset_at_ms: Option<i64>,
    pub synthetic: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Quota {
    pub buckets: Vec<QuotaBucket>,
}

impl Quota {
    /// The lowest remaining fraction across buckets, or `None` when nothing is known.
    pub fn lowest(&self) -> Option<f64> {
        self.buckets.iter().map(|b| b.remaining).reduce(f64::min)
    }
}
