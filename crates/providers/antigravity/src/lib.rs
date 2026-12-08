//! Antigravity provider: direct Cloud Code path (the 9router-go way) with the agyp safety rules
//! and Login with Google (PRD §5.6, §5.6.1, §5.6.3).
//!
//! Public surface: [`AntigravityProvider`] (`ob_core::Provider` + `Loginer`) built from
//! [`AntigravityConfig`]. Egress is mandatory: a residential proxy URL, or `direct` only on the
//! Mac. `Account::secret` holds the OAuth credential JSON; `meta.project_id` and `meta.email`
//! hold the onboarding results.

mod breaker;
mod catalog;
mod config;
mod credential;
mod error;
mod login;
mod model;
mod oauth;
mod onboarding;
mod provider;
mod signature;
mod stream;
mod time;
mod translate;

pub use breaker::{LaneBreaker, LaneSwitch, LaneTrip, is_lane_stop};
pub use config::{AntigravityConfig, PUBLIC_CLIENT_ID, SCOPES};
pub use credential::Credential;
pub use model::{discoverable, resolve};
pub use oauth::{claims_email, exchange_code};
pub use provider::AntigravityProvider;
pub use signature::DEFAULT as DEFAULT_THINKING_SIGNATURE;
pub use translate::{
    DEFAULT_SYSTEM, NATIVE_TOOL_NAMES, numeric_session_id, replace_thought_signatures,
    strip_thought_signatures, upstream_model, uuid_from_seed,
};

/// The id the router uses for this provider.
pub const PROVIDER_ID: &str = "antigravity";

/// Test-only clock hook so credential fixtures can be built relative to now.
pub fn now_ms_for_tests() -> i64 {
    credential::now_ms()
}
