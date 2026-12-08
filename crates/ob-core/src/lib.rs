//! Shared vocabulary of OneBridge.
//!
//! Every provider crate and `ob-router` depend on this crate only. Nothing here knows about
//! SQLite, HTTP routes, or the dashboard; those are reached through the sink traits in
//! [`sink`], which the `onebridge` binary implements when it assembles the app.

pub mod account;
pub mod chat;
pub mod error;
pub mod http;
pub mod login;
pub mod model;
pub mod provider;
pub mod secret;
pub mod sink;
pub mod sse;
pub mod stages;

#[cfg(feature = "testkit")]
pub mod testkit;

pub use account::{Account, AccountId, AccountStatus, Quota, QuotaBucket};
pub use chat::{ChatEvent, ChatRequest, FinishReason, Message, Role, Usage};
pub use error::{ChatError, Kind};
pub use model::{Cap, Caps, Model};
pub use provider::{EventStream, Job, JobSpec, Provider};
pub use secret::Secret;
pub use sink::{AccountLease, CredentialSink, Event, EventSink, Level};
