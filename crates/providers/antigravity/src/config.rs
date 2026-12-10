//! Wire identity and endpoints of the Antigravity direct path (PRD §5.6.1).
//!
//! Version, `cl` and platform are configuration, not code: Google moves them (PRD §11), and
//! the three must describe the same client. `os_type`/`arch` in the User-Agent and the
//! `platform` enum in `lcaMetadata` are derived from one pair, because 9router-go pinned the UA
//! to `windows/amd64` while sending the host OS — the one identity inconsistency the PRD says
//! not to copy.

use ob_core::http::HttpOpts;

/// Public OAuth client id of the Antigravity desktop app (the same id ships in 9router-go).
/// The matching client secret comes from `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET` at run
/// time, or else from `BUILT_IN_CLIENT_SECRET`; no secret-shaped literal lives in the
/// repository. Without either, login and refresh fail with `oauth_client_secret_missing`
/// before any network call.
pub const PUBLIC_CLIENT_ID: &str =
    "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com";

/// The client secret the release build embeds from its CI secret
/// (`ONEBRIDGE_BUILD_ANTIGRAVITY_CLIENT_SECRET`, `.github/workflows/release.yml`), so a release
/// binary logs in with no setup (owner 2026-12-10: like FreePi). Empty in a local build.
pub const BUILT_IN_CLIENT_SECRET: &str =
    match option_env!("ONEBRIDGE_BUILD_ANTIGRAVITY_CLIENT_SECRET") {
        Some(secret) => secret,
        None => "",
    };

/// Scopes of the Antigravity CLI login.
pub const SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/cloud-platform",
    "https://www.googleapis.com/auth/userinfo.email",
    "https://www.googleapis.com/auth/userinfo.profile",
    "https://www.googleapis.com/auth/cclog",
    "https://www.googleapis.com/auth/experimentsandconfigs",
];

#[derive(Clone, Debug)]
pub struct AntigravityConfig {
    /// Chat host. Streams live on `daily-cloudcode-pa`.
    pub chat_base: String,
    /// Onboarding (`loadCodeAssist`/`onboardUser`) and discovery stay on the prod host; the
    /// daily host rejects them.
    pub prod_base: String,
    pub oauth_authorization_url: String,
    pub oauth_token_url: String,
    pub client_id: String,
    pub client_secret: String,
    /// CLI version; the UA and `X-Client-Version` must carry it.
    pub version: String,
    /// `cl` build identifier captured from the CLI. Load-bearing for the UA only.
    pub cl: String,
    /// Client OS and arch. Both the UA and `lcaMetadata.platform` derive from these.
    pub os_type: String,
    pub arch: String,
    /// Egress the provider must use: `direct`, or a proxy URL (`socks5h://…`). Empty means the
    /// provider does not start (PRD §5.6.1 safeguard 5).
    pub egress: Option<String>,
    /// `direct` is allowed on the Mac instance, or where the operator set
    /// `ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT`.
    pub allow_direct: bool,
    /// Delay between the two `onboardUser` attempts (12 s in 9router-go); tests use 0.
    pub onboard_delay_ms: u64,
    /// Minimum interval between quota refreshes for the same account. Five minutes since the
    /// round 6 ban-risk pass (was 30 s, PRD §5.6.1); a 0 % bucket still expires at its reset.
    pub quota_cache_ttl: std::time::Duration,
    /// Browser command to open the consent page. `None` discovers Chrome and launches it
    /// `--guest`; tests set one that does nothing.
    pub browser_command: Option<String>,
    pub http: HttpOpts,
}

impl Default for AntigravityConfig {
    fn default() -> Self {
        Self {
            chat_base: "https://daily-cloudcode-pa.googleapis.com".to_string(),
            prod_base: "https://cloudcode-pa.googleapis.com".to_string(),
            oauth_authorization_url: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            oauth_token_url: "https://oauth2.googleapis.com/token".to_string(),
            client_id: PUBLIC_CLIENT_ID.to_string(),
            client_secret: BUILT_IN_CLIENT_SECRET.trim().to_string(),
            version: "1.5.9".to_string(),
            cl: "1021519450".to_string(),
            os_type: "linux".to_string(),
            arch: "amd64".to_string(),
            egress: None,
            allow_direct: false,
            onboard_delay_ms: 12_000,
            quota_cache_ttl: std::time::Duration::from_secs(5 * 60),
            browser_command: None,
            // A thinking model holds its headers until its first token, so this bounds a dead
            // connection, not generation (9router-go: 2 min). The router's adaptive first-byte
            // budget (2 x p95, at most 60 s) still cuts a slow attempt sooner once measured.
            http: HttpOpts {
                header_timeout: std::time::Duration::from_secs(120),
                pool_idle_timeout: std::time::Duration::from_secs(15 * 60),
                ..HttpOpts::default()
            },
        }
    }
}

impl AntigravityConfig {
    /// Reads the owner-facing environment. `ONEBRIDGE_EGRESS_ANTIGRAVITY` is the provider
    /// egress; the OAuth client id defaults to the public CLI id; the client secret comes from
    /// `ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET`, else the release build's built-in one.
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub(crate) fn from_lookup<F>(get: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut config = Self::default();
        if let Some(egress) = get("ONEBRIDGE_EGRESS_ANTIGRAVITY") {
            let egress = egress.trim().to_string();
            if !egress.is_empty() {
                config.egress = Some(egress);
            }
        }
        if let Some(value) = get("ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_ID")
            && !value.trim().is_empty()
        {
            config.client_id = value.trim().to_string();
        }
        if let Some(value) = get("ONEBRIDGE_ANTIGRAVITY_OAUTH_CLIENT_SECRET")
            && !value.trim().is_empty()
        {
            config.client_secret = value.trim().to_string();
        }
        if let Some(value) = get("ONEBRIDGE_ANTIGRAVITY_VERSION")
            && !value.trim().is_empty()
        {
            config.version = value.trim().to_string();
        }
        if let Some(value) = get("ONEBRIDGE_ANTIGRAVITY_CL")
            && !value.trim().is_empty()
        {
            config.cl = value.trim().to_string();
        }
        if let Some(value) = get("ONEBRIDGE_ANTIGRAVITY_OS")
            && !value.trim().is_empty()
        {
            config.os_type = value.trim().to_string();
        }
        if let Some(value) = get("ONEBRIDGE_ANTIGRAVITY_ARCH")
            && !value.trim().is_empty()
        {
            config.arch = value.trim().to_string();
        }
        config
    }

    /// `antigravity/cli/<version> (aidev_client; os_type=<os>; arch=<arch>; cl=<cl>;
    /// auth_method=consumer)`, the identity of the Antigravity CLI.
    pub fn user_agent(&self) -> String {
        format!(
            "antigravity/cli/{} (aidev_client; os_type={}; arch={}; cl={}; auth_method=consumer)",
            self.version, self.os_type, self.arch, self.cl
        )
    }

    /// Platform enum of `lcaMetadata` for this client OS/arch, mirroring the captured CLI.
    pub fn platform(&self) -> i64 {
        platform_enum(&self.os_type, &self.arch)
    }

    /// `loadCodeAssist`/`onboardUser` metadata.
    pub fn lca_metadata(&self) -> serde_json::Value {
        serde_json::json!({
            "ideType": 9,
            "platform": self.platform(),
            "pluginType": 2,
        })
    }

    /// The provider-wide egress, validated. Empty means the provider must not start.
    pub fn resolved_egress(&self) -> Result<String, String> {
        let egress = self.egress.as_deref().unwrap_or("").trim();
        if egress.is_empty() {
            return Err(
                "ONEBRIDGE_EGRESS_ANTIGRAVITY is required (a proxy URL, or direct)".to_string(),
            );
        }
        if egress == "direct" && !self.allow_direct {
            return Err(
                "direct egress needs the Mac instance or ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT"
                    .to_string(),
            );
        }
        Ok(egress.to_string())
    }
}

fn platform_enum(os: &str, arch: &str) -> i64 {
    match (
        os.to_ascii_lowercase().as_str(),
        arch.to_ascii_lowercase().as_str(),
    ) {
        ("darwin", "arm64") => 2,
        ("darwin", "amd64") | ("darwin", "x86_64") => 1,
        ("linux", "amd64") | ("linux", "x86_64") => 3,
        ("linux", "arm64") => 4,
        ("windows", "amd64") | ("windows", "x86_64") => 5,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round 6 ban-risk pass: an account in use is asked for its quota at most every five
    /// minutes, however often the scheduler asks.
    #[test]
    fn quota_is_fetched_at_most_every_five_minutes() {
        assert_eq!(
            AntigravityConfig::default().quota_cache_ttl,
            std::time::Duration::from_secs(5 * 60)
        );
    }

    /// A thinking model holds its response headers until its first token. 9router-go waits up
    /// to 2 minutes ("a bound against a dead connection, not a generation budget"); 30 s cut
    /// `gemini-4-hydrogen-high` on bbserver (2026-12-10, TTFT up to 24 s on 3K-token prompts)
    /// before the router's adaptive first-byte budget (2 x p95, up to 60 s) could apply.
    #[test]
    fn the_header_timeout_bounds_a_dead_connection_not_a_thinking_model() {
        assert_eq!(
            AntigravityConfig::default().http.header_timeout,
            std::time::Duration::from_secs(120)
        );
    }

    /// Antigravity traffic is bursty: a pool dropped after the shared 5 minutes meant a new
    /// TLS handshake through the egress on the next request. Keep it for 15 minutes.
    #[test]
    fn the_connection_pool_outlives_a_quiet_quarter_hour() {
        assert_eq!(
            AntigravityConfig::default().http.pool_idle_timeout,
            std::time::Duration::from_secs(15 * 60)
        );
    }

    #[test]
    fn from_lookup_reads_cl_and_platform_and_keeps_ua_and_metadata_consistent() {
        let config = AntigravityConfig::from_lookup(|key| match key {
            "ONEBRIDGE_ANTIGRAVITY_VERSION" => Some("2.0.1".to_string()),
            "ONEBRIDGE_ANTIGRAVITY_CL" => Some("999888777".to_string()),
            "ONEBRIDGE_ANTIGRAVITY_OS" => Some("darwin".to_string()),
            "ONEBRIDGE_ANTIGRAVITY_ARCH" => Some("arm64".to_string()),
            _ => None,
        });
        assert_eq!(config.version, "2.0.1");
        assert_eq!(config.cl, "999888777");
        assert_eq!(config.platform(), 2);
        assert!(
            config
                .user_agent()
                .contains("os_type=darwin; arch=arm64; cl=999888777")
        );
        assert_eq!(config.lca_metadata()["platform"], 2);
    }
}
