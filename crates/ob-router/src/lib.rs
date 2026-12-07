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
pub use resolve::{Entry, Target};
pub use router::{AccountFilter, PromptHook, Router};
pub use stream::Routed;
