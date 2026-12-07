//! Free lane provider (id `free`): OpenCode and Kilo free pools, opt-in probe (PRD §5.6).
//!
//! No login and no secret: [`ob_core::Provider::shared_account`] returns the one account
//! every request uses. Combo chains, stickiness and cooldowns are the router's job.

mod catalog;
mod chat;
mod config;
mod eac;
mod error;
mod opencode;
mod provider;
mod stream;

pub use config::FreelaneConfig;
pub use eac::{
    EacCredential, EacSignature, SealedShardRow, open_seal_dir, open_seal_from, open_seal_with,
    sign_eac_request,
};
pub use provider::{FreelaneProvider, ProbeReport, ProbeState};
