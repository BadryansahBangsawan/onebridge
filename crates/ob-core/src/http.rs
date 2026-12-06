//! The HTTP client every `reqwest` provider uses, and header redaction for logs.

use std::time::Duration;

/// Per-phase timeouts (PRD §5.9). First-byte is adaptive and enforced by the router.
#[derive(Clone, Debug)]
pub struct HttpOpts {
    /// `socks5h://…`, `http://…`, or `None` for direct.
    pub proxy: Option<String>,
    pub connect_timeout: Duration,
    /// Time to response headers.
    pub header_timeout: Duration,
    /// Longest silence while reading a body.
    pub idle_timeout: Duration,
    pub user_agent: Option<String>,
}

impl Default for HttpOpts {
    fn default() -> Self {
        Self {
            proxy: None,
            connect_timeout: Duration::from_secs(10),
            header_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(120),
            user_agent: None,
        }
    }
}

/// Builds a pooled client (HTTP/2 when the server offers it, keep-alive, TCP_NODELAY).
/// Fails when the proxy URL is invalid; never falls back to a direct connection.
pub fn client(opts: &HttpOpts) -> Result<reqwest::Client, reqwest::Error> {
    let _ = opts;
    todo!("ob-core piece: build reqwest client from HttpOpts")
}

/// Header names whose values never reach logs or fixtures.
pub const SECRET_HEADERS: &[&str] = &[
    "authorization",
    "cookie",
    "set-cookie",
    "dpop",
    "x-api-key",
    "proxy-authorization",
    "cf-access-client-secret",
];

/// Returns `value` unchanged for safe headers and `"[redacted]"` for secret ones.
pub fn redact_header<'a>(name: &str, value: &'a str) -> &'a str {
    if SECRET_HEADERS.iter().any(|h| name.eq_ignore_ascii_case(h)) {
        "[redacted]"
    } else {
        value
    }
}
