//! Endpoints and tuning for the free lane.

use std::time::Duration;

use ob_core::http::HttpOpts;

/// Provider configuration. The two URL fields exist so tests can point the provider at a
/// loopback upstream; production uses the defaults.
#[derive(Clone)]
pub struct FreelaneConfig {
    /// Full OpenCode chat endpoint.
    pub opencode_chat_url: String,
    /// Kilo gateway root; `/chat/completions` and `/models` are appended.
    pub kilo_base: String,
    /// User-Agent for OpenCode requests. Anything containing `deepseek-harness` is rewritten
    /// before it is sent (the upstream rejects that token, PRD §5.6.1).
    pub user_agent: String,
    /// Probe schedule is the job runner's; this is the owner's opt-in switch (default off).
    pub probe_enabled: bool,
    /// Maximum concurrent OpenCode dispatches (OFM ModelGate / runtime.js serialize = 1).
    /// Kilo is a separate upstream and is not gated by this limit.
    pub opencode_max_concurrency: usize,
    /// Minimum interval between consecutive OpenCode request dispatches (OFM ModelGate gap).
    pub opencode_min_interval: Duration,
    /// Short per-model cooldown applied when an OpenCode burst 429 omits `Retry-After`.
    pub opencode_rate_limit_cooldown: Duration,
    /// Connect/header timeouts plus the body idle timeout used as the stream timeout.
    pub http: HttpOpts,
}

impl Default for FreelaneConfig {
    fn default() -> Self {
        Self {
            opencode_chat_url: "https://opencode.ai/inference/v1/chat/completions".to_string(),
            kilo_base: "https://api.kilo.ai/api/gateway".to_string(),
            user_agent: "opencode/latest/2.0.26/cli".to_string(),
            probe_enabled: false,
            opencode_max_concurrency: 1,
            opencode_min_interval: Duration::from_millis(500),
            opencode_rate_limit_cooldown: Duration::from_secs(15),
            http: HttpOpts {
                connect_timeout: Duration::from_secs(10),
                header_timeout: Duration::from_secs(60),
                idle_timeout: Duration::from_secs(120),
                ..Default::default()
            },
        }
    }
}

impl std::fmt::Debug for FreelaneConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // HttpOpts' Debug prints the proxy URL, which can carry credentials.
        formatter
            .debug_struct("FreelaneConfig")
            .field("opencode_chat_url", &self.opencode_chat_url)
            .field("kilo_base", &self.kilo_base)
            .field("user_agent", &self.user_agent)
            .field("probe_enabled", &self.probe_enabled)
            .field("opencode_max_concurrency", &self.opencode_max_concurrency)
            .field("opencode_min_interval", &self.opencode_min_interval)
            .field(
                "opencode_rate_limit_cooldown",
                &self.opencode_rate_limit_cooldown,
            )
            .field("connect_timeout", &self.http.connect_timeout)
            .field("header_timeout", &self.http.header_timeout)
            .field("idle_timeout", &self.http.idle_timeout)
            .field("proxy", &self.http.proxy.is_some())
            .finish()
    }
}

impl FreelaneConfig {
    /// The OpenCode model listing sits beside the chat endpoint.
    pub(crate) fn opencode_models_url(&self) -> String {
        let base = self
            .opencode_chat_url
            .strip_suffix("/chat/completions")
            .unwrap_or(self.opencode_chat_url.as_str());
        format!("{}/models", base.trim_end_matches('/'))
    }

    pub(crate) fn kilo_url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.kilo_base.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }
}
