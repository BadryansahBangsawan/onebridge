//! Model resolution, account selection, admission gates and failover (PRD §5.8, §5.9).
//!
//! `ob-server` calls [`Router::resolve`] once per chat request, then [`Router::chat`] with
//! the resulting [`Target`]. Accounts, quota and catalog arrive as atomic snapshots pushed by
//! `onebridge` from `ob-store`; the router never waits on disk and never locks the account
//! list on the request path.

mod admission;
mod alias;
mod auto;
mod catalog;
mod combo;
mod config;
pub mod forecast;
mod policy;
mod resolve;
mod router;
mod runtime;
mod stream;

pub use alias::{Alias, AliasKind};
pub use auto::{
    AutoProfile, AutoRequirements, ModelStats, ProviderScope, ScoreWeights, score as auto_score,
};
pub use catalog::CatalogEntry;
pub use combo::{Combo, ComboMode};
pub use config::{ProviderPolicy, RouterConfig, Strategy};
pub use forecast::{Sample, eta_exhausted};
pub use policy::{ErrorClass, FailoverPolicy, class_of};
pub use resolve::{Entry, Target};
pub use router::{AccountCooldown, AccountFilter, PromptHook, Router};
pub use stream::Routed;

/// The request id `ob-server` stashes in `ChatRequest.extra` so router events join the
/// request log's timeline (`ob-server` re-exports this name; the value is part of the seam).
pub const REQUEST_ID_EXTRA: &str = "_onebridge_request_id";

/// Marks a health-sweep probe in `ChatRequest.extra` (any value). The router removes it before
/// the provider sees the request; a probe passes every gate like a client request but leaves
/// the account's failing streak and last-use time alone, so it never moves provider health,
/// its alerts or the FreePi ad schedule.
pub const PROBE_EXTRA: &str = "_onebridge_probe";
