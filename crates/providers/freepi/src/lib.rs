//! FreePi provider: multi-account, client version, ads, session reset, capacity fallback
//! (PRD §5.6).
//!
//! One instance serves every FreePi account. All per-account state (`x-session-id`, ad
//! throttle, in-flight gate, session-reset coalescing) lives inside the provider, keyed by
//! [`ob_core::AccountId`]; the router only picks an account and calls [`ob_core::Provider`].
//!
//! The provider never waits for `GET /client-version` on the request path: it uses the
//! cached value (or `0.6.28`) and refreshes in the background, single-flight, stale while
//! revalidate.

mod ads;
mod chat;
mod config;
mod error;
mod login;
mod meta;
mod provider;
mod version;

pub use config::{ClientIdentity, FreepiConfig};
pub use provider::FreepiProvider;
