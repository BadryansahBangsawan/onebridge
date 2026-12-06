//! Generic OpenAI-compatible provider instances registered from the dashboard (PRD §5.6.2).
//!
//! One upstream is one [`OpenaiCompatProvider`]; [`Registry`] adds, replaces and removes
//! instances at runtime so a registration through the admin API serves the next request
//! without a restart.

mod config;
mod error;
mod provider;
mod registry;
mod stream;
mod url;

pub use config::{AuthKind, InstanceConfig, Mode, ModelSource};
pub use provider::OpenaiCompatProvider;
pub use registry::Registry;
