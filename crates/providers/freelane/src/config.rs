//! Endpoints and tuning for the free lane.

use std::{path::PathBuf, time::Duration};

use ob_core::http::HttpOpts;

use crate::eac::{EacCredential, open_seal_dir};

/// Provider configuration. The URL fields exist so tests can point the provider at a
/// loopback upstream; production uses the defaults and optional `ONEBRIDGE_FREE_*` env vars.
#[derive(Clone)]
pub struct FreelaneConfig {
    /// Full OpenCode chat endpoint.
    pub opencode_chat_url: String,
    /// Kilo gateway root; `/chat/completions` and `/models` are appended.
    pub kilo_base: String,
    /// Optional co-paid EAC lane credential (worker HMAC mode or direct bearer mode).
    pub eac: Option<EacCredential>,
    /// Optional path to OFM's `eac-user.json` authorization file for EAC worker requests.
    pub eac_user_file: Option<PathBuf>,
    /// Whether to pin OFM's private Caddy root CA on the EAC HTTP client (default true).
    pub eac_pin_root_ca: bool,
    /// User-Agent for OpenCode requests. Anything containing `deepseek-harness` is rewritten
    /// before it is sent (the upstream rejects that token, PRD §5.6.1).
    pub user_agent: String,
    /// Probe schedule is the job runner's; this is the owner's opt-in switch (default off).
    pub probe_enabled: bool,
    /// Connect/header timeouts plus the body idle timeout used as the stream timeout.
    pub http: HttpOpts,
}

impl Default for FreelaneConfig {
    fn default() -> Self {
        Self {
            opencode_chat_url: "https://opencode.ai/inference/v1/chat/completions".to_string(),
            kilo_base: "https://api.kilo.ai/api/gateway".to_string(),
            eac: None,
            eac_user_file: None,
            eac_pin_root_ca: true,
            user_agent: "opencode/latest/2.0.26/cli".to_string(),
            probe_enabled: false,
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
            .field("eac", &self.eac)
            .field("eac_user_file", &self.eac_user_file.is_some())
            .field("eac_pin_root_ca", &self.eac_pin_root_ca)
            .field("user_agent", &self.user_agent)
            .field("probe_enabled", &self.probe_enabled)
            .field("connect_timeout", &self.http.connect_timeout)
            .field("header_timeout", &self.http.header_timeout)
            .field("idle_timeout", &self.http.idle_timeout)
            .field("proxy", &self.http.proxy.is_some())
            .finish()
    }
}

impl FreelaneConfig {
    /// Builds configuration from `ONEBRIDGE_FREE_*` environment variables, falling back to
    /// defaults. No secrets are hard-coded in the binary.
    pub fn from_env() -> Self {
        let mut config = Self::default();
        if let Some(url) = env_non_empty("ONEBRIDGE_FREE_OPENCODE_URL") {
            config.opencode_chat_url = url;
        }
        if let Some(base) = env_non_empty("ONEBRIDGE_FREE_KILO_BASE") {
            config.kilo_base = base;
        }
        if let Some(user_file) = env_non_empty("ONEBRIDGE_FREE_EAC_USER_FILE") {
            config.eac_user_file = Some(PathBuf::from(user_file));
        }
        let user_token = env_non_empty("ONEBRIDGE_FREE_EAC_USER_TOKEN");
        if let Some(base) = env_non_empty("ONEBRIDGE_FREE_EAC_BASE") {
            let clean = base.trim_end_matches('/').to_string();
            if let Some(signing_secret) = env_non_empty("ONEBRIDGE_FREE_EAC_SIGNING_SECRET") {
                config.eac = Some(EacCredential::Worker {
                    base: clean,
                    signing_secret,
                    user_token,
                });
            } else if let Some(api_key) = env_non_empty("ONEBRIDGE_FREE_EAC_API_KEY") {
                config.eac = Some(EacCredential::Direct {
                    base: clean,
                    api_key,
                });
            }
        } else if let Some(seal_dir) = env_non_empty("ONEBRIDGE_FREE_EAC_SEAL_DIR")
            && let Some(mut cred) = open_seal_dir(std::path::Path::new(&seal_dir))
        {
            if let EacCredential::Worker {
                user_token: slot, ..
            } = &mut cred
            {
                *slot = user_token;
            }
            config.eac = Some(cred);
        }
        config
    }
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

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}
