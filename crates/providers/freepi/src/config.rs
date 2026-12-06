//! Provider configuration and the per-account client identity sent to `/ads/*`.

use std::time::Duration;

use ob_core::http::HttpOpts;
use serde_json::Value;

/// The Node-style fingerprint FreePi's ad endpoints expect. Kept per account in
/// `accounts.meta.client`, so two accounts can present different identities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientIdentity {
    /// Node's `process.platform`, e.g. `darwin`.
    pub os: String,
    /// Node's `process.arch`, e.g. `arm64`.
    pub arch: String,
    /// IANA timezone, e.g. `Asia/Jayapura`.
    pub timezone: String,
    /// BCP-47 locale, e.g. `en-US`.
    pub locale: String,
}

impl Default for ClientIdentity {
    fn default() -> Self {
        Self {
            os: "darwin".to_string(),
            arch: "arm64".to_string(),
            timezone: "UTC".to_string(),
            locale: "en-US".to_string(),
        }
    }
}

impl ClientIdentity {
    /// The configured defaults, overridden by `meta.client.{os,arch,timezone,locale}`.
    pub(crate) fn for_account(defaults: &Self, meta: &Value) -> Self {
        let read = |field: &str| {
            meta.get("client")
                .and_then(|client| client.get(field))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        };
        Self {
            os: read("os").unwrap_or(defaults.os.as_str()).to_string(),
            arch: read("arch").unwrap_or(defaults.arch.as_str()).to_string(),
            timezone: read("timezone")
                .unwrap_or(defaults.timezone.as_str())
                .to_string(),
            locale: read("locale")
                .unwrap_or(defaults.locale.as_str())
                .to_string(),
        }
    }
}

/// Everything the provider needs that is not per account.
#[derive(Clone)]
pub struct FreepiConfig {
    /// API root, without a trailing slash. Defaults to `https://api.freepi.ai`.
    pub base_url: String,
    /// `consent_version` sent when a Sign in with GitHub attempt starts.
    pub consent_version: String,
    /// Provider-wide auto-ad toggle (Settings). An account's `meta.auto_ad` can turn it off.
    pub auto_ad: bool,
    /// Requests allowed in flight per account. `0` disables the gate.
    pub max_inflight: usize,
    /// How long a request waits for its account's gate before getting a 429.
    pub queue_wait: Duration,
    /// Minimum gap between two successful ad impressions for one account.
    pub ad_throttle: Duration,
    /// How long a fetched `client-version` value is served before a background refresh.
    pub client_version_ttl: Duration,
    /// `x-client-version` when no version has ever been fetched.
    pub fallback_client_version: String,
    /// Default client identity for accounts without `meta.client`.
    pub identity: ClientIdentity,
    /// Hosts an ad `imp_url` may point at before the provider follows it. The URL is
    /// upstream-controlled and fetched server-side, so this is an allowlist, not a hint.
    pub pixel_hosts: Vec<String>,
    /// Per-phase timeouts and the provider-level proxy. Account `proxy_url` overrides proxy.
    pub http: HttpOpts,
}

impl Default for FreepiConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.freepi.ai".to_string(),
            consent_version: "4".to_string(),
            auto_ad: true,
            max_inflight: 1,
            queue_wait: Duration::from_secs(30),
            ad_throttle: Duration::from_secs(10),
            client_version_ttl: Duration::from_secs(60),
            fallback_client_version: "0.6.28".to_string(),
            identity: ClientIdentity::default(),
            pixel_hosts: vec!["trygravity.ai".to_string(), "trygravity.com".to_string()],
            http: HttpOpts::default(),
        }
    }
}

impl std::fmt::Debug for FreepiConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `HttpOpts`' Debug prints the proxy URL, which may carry credentials. The public
        // config must never leak that through a log line.
        formatter
            .debug_struct("FreepiConfig")
            .field("base_url", &self.base_url)
            .field("consent_version", &self.consent_version)
            .field("auto_ad", &self.auto_ad)
            .field("max_inflight", &self.max_inflight)
            .field("queue_wait", &self.queue_wait)
            .field("ad_throttle", &self.ad_throttle)
            .field("client_version_ttl", &self.client_version_ttl)
            .field("fallback_client_version", &self.fallback_client_version)
            .field("identity", &self.identity)
            .field("pixel_hosts", &self.pixel_hosts)
            .field("connect_timeout", &self.http.connect_timeout)
            .field("header_timeout", &self.http.header_timeout)
            .field("idle_timeout", &self.http.idle_timeout)
            .field("proxy", &self.http.proxy.is_some())
            .finish()
    }
}
