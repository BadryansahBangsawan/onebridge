//! Port of agyp (agy-profiler) to Rust: profile vault, OS keyring, usage, best/auto switching, isolated login, model drift (PRD §5.7).

pub mod agy;
pub mod args;
pub mod backend;
pub mod browser;
pub mod catalog;
pub mod cli;
pub mod clock;
pub mod commands;
pub mod config;
pub mod error;
pub mod help;
pub mod keyring;
pub mod render;
pub mod stats;
pub mod suggest;
pub mod usage;
pub mod vault;

pub use agy::{AgyBlob, AgyToken, Live};
pub use backend::{Backend, Captured, CliBackend};
pub use cli::{CliEnv, run_cli};
pub use error::{Error, ErrorKind, Result};
pub use usage::{
    ModelQuota, PromptCredits, QuotaBucket, QuotaGroup, Snapshot, parse_agy_usage, usage_score,
};
pub use vault::{ProfileMeta, Vault, VaultIndex, fingerprint};
