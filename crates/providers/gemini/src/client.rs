//! The `wreq` client: gsb's Chrome 150 fingerprint and a per-account egress (PRD §5.3).
//!
//! `wreq` is used only here: Google's anti-automation checks look at the TLS and HTTP/2
//! signature, which `reqwest` (rustls) cannot reproduce. The profile mirrors
//! `internal/transport/client.go:80` (bogdanfinn/tls-client `Chrome_150_PSK`) as closely as
//! `wreq` exposes it: TLS 1.2/1.3, Chrome cipher and signature order, ALPN h2, ALPS, GREASE,
//! ECH GREASE, and Chrome's HTTP/2 pseudo-header order `:method :authority :scheme :path`.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::Stream;
use ob_core::{ChatError, Kind};
use wreq::{
    Client, Emulation, Proxy,
    header::{ACCEPT_LANGUAGE, HeaderMap, HeaderValue},
    http2::{Http2Options, PseudoId, PseudoOrder},
    tls::{AlpnProtocol, TlsOptions, TlsVersion},
};

/// Identity sent on every request. Values follow gsb's defaults for a Linux Chrome 150.
pub const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.0.0 Safari/537.36";
pub const SEC_CH_UA: &str = r#""Google Chrome";v="150", "Chromium";v="150", "Not?A_Brand";v="24""#;
pub const SEC_CH_UA_FULL_VERSION_LIST: &str =
    r#""Google Chrome";v="150.0.0.0", "Chromium";v="150.0.0.0", "Not?A_Brand";v="24.0.0.0""#;
pub const ACCEPT_LANGUAGE_VALUE: &str = "en-US,en;q=0.9";
pub const SEC_CH_UA_PLATFORM: &str = r#""Linux""#;
pub const SEC_CH_UA_ARCH: &str = r#""x86""#;
pub const SEC_CH_UA_BITNESS: &str = r#""64""#;
pub const SEC_CH_UA_PLATFORM_VERSION: &str = r#""6.12.0""#;

/// Chrome's HTTP header order for CORS requests (gsb `applyOrderedChromeHeaders`).
pub const CORS_HEADER_ORDER: [&str; 35] = [
    "sec-ch-ua",
    "x-same-domain",
    "sec-ch-ua-mobile",
    "sec-ch-ua-full-version-list",
    "sec-ch-ua-arch",
    "sec-ch-ua-platform-version",
    "sec-ch-ua-model",
    "sec-ch-ua-bitness",
    "sec-ch-ua-wow64",
    "user-agent",
    "content-type",
    "content-length",
    "x-goog-ext-525001261-jspb",
    "x-goog-ext-525005358-jspb",
    "x-goog-ext-73010989-jspb",
    "x-goog-ext-73010990-jspb",
    "x-tenant-id",
    "push-id",
    "x-client-pctx",
    "authorization",
    "sec-ch-ua-platform",
    "accept",
    "origin",
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-dest",
    "referer",
    "accept-encoding",
    "accept-language",
    "cookie",
    "priority",
    // Kept after the Chrome list so an optional header never reorders the fingerprint.
    "upgrade-insecure-requests",
    "sec-fetch-user",
    "x-goog-upload-command",
    "x-goog-upload-protocol",
];

fn browser_emulation() -> Emulation {
    let tls = TlsOptions::builder()
        .curves_list("X25519:P-256:P-384")
        .cipher_list(
            "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256:TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256:\
             TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384:TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384:\
             TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256:\
             TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
        )
        .sigalgs_list(
            "ecdsa_secp256r1_sha256:rsa_pss_rsae_sha256:rsa_pkcs1_sha256:\
             ecdsa_secp384r1_sha384:rsa_pss_rsae_sha384:rsa_pkcs1_sha384:\
             rsa_pss_rsae_sha512:rsa_pkcs1_sha512",
        )
        .alpn_protocols([AlpnProtocol::HTTP2, AlpnProtocol::HTTP1])
        .min_tls_version(TlsVersion::TLS_1_2)
        .max_tls_version(TlsVersion::TLS_1_3)
        .session_ticket(true)
        .grease_enabled(true)
        .enable_ech_grease(true)
        .enable_ocsp_stapling(true)
        .build();

    let http2 = Http2Options::builder()
        .initial_stream_id(1)
        .initial_window_size(6_291_456)
        .initial_connection_window_size(15_663_105)
        .header_table_size(65_536)
        .max_header_list_size(262_144)
        .headers_pseudo_order(
            PseudoOrder::builder()
                .extend([
                    PseudoId::Method,
                    PseudoId::Authority,
                    PseudoId::Scheme,
                    PseudoId::Path,
                ])
                .build(),
        )
        .build();

    let mut headers = HeaderMap::new();
    headers.insert(
        wreq::header::USER_AGENT,
        HeaderValue::from_static(USER_AGENT),
    );
    headers.insert(
        ACCEPT_LANGUAGE,
        HeaderValue::from_static(ACCEPT_LANGUAGE_VALUE),
    );
    headers.insert(
        wreq::header::ACCEPT_ENCODING,
        HeaderValue::from_static("gzip, deflate, br, zstd"),
    );

    let mut orig = wreq::header::OrigHeaderMap::new();
    for name in CORS_HEADER_ORDER {
        orig.insert(name);
    }

    Emulation::builder()
        .tls_options(tls)
        .http2_options(http2)
        .headers(headers)
        .orig_headers(orig)
        .build(Default::default())
}

/// One `wreq` client per egress. Clients keep connections warm (PRD §5.9.1), so rebuilding
/// one on every request would pay TCP + TLS again and change the fingerprint timing.
#[derive(Clone)]
pub struct Clients {
    inner: Arc<ClientsInner>,
}

struct ClientsInner {
    map: Mutex<HashMap<Option<String>, Client>>,
}

impl Clients {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ClientsInner {
                map: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Returns the pooled client for `proxy_url`, building it on first use. An invalid proxy
    /// URL is a configuration error, never a silent direct connection.
    pub fn get(&self, proxy_url: Option<&str>) -> Result<Client, ChatError> {
        let key = proxy_url.map(str::to_string);
        if let Some(client) = self
            .inner
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return Ok(client.clone());
        }
        let client = build_client(proxy_url)?;
        self.inner
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, client.clone());
        Ok(client)
    }
}

impl Default for Clients {
    fn default() -> Self {
        Self::new()
    }
}

fn build_client(proxy_url: Option<&str>) -> Result<Client, ChatError> {
    let pool_idle = Duration::from_secs(90);
    let mut builder = Client::builder()
        .emulation(browser_emulation())
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(pool_idle)
        .pool_max_idle_per_host(8);
    builder = match proxy_url {
        Some(url) => {
            let proxy = Proxy::all(url).map_err(|error| {
                ChatError::new(
                    Kind::Upstream,
                    format!("gemini account proxy_url is invalid: {error}"),
                )
                .with_code("invalid_proxy")
            })?;
            builder.proxy(proxy)
        }
        // A system proxy would silently route a browser session through an egress the
        // account was not bound to.
        None => builder.no_proxy(),
    };
    builder.build().map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("gemini client could not be built: {error}"),
        )
        .with_code("client_build_error")
    })
}

/// Reads a response body as a byte stream, mapped to `ChatError`.
pub fn body_stream(
    response: wreq::Response,
    idle: Duration,
) -> impl Stream<Item = Result<bytes::Bytes, ChatError>> + Send {
    use futures::TryStreamExt;
    let stream = response
        .bytes_stream()
        .map_err(|error| ChatError::new(Kind::Upstream, error.to_string()));
    ob_core::http::with_idle_timeout(stream, idle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clients_are_reused_per_egress_and_reject_a_bad_proxy() {
        let clients = Clients::new();
        clients.get(None).expect("direct client");
        clients.get(None).expect("cached client");
        match clients.get(Some("not a url")) {
            Ok(_) => panic!("an invalid proxy URL must not fall back to a direct client"),
            Err(error) => {
                assert_eq!(error.kind, Kind::Upstream);
                assert_eq!(error.code.as_deref(), Some("invalid_proxy"));
            }
        }
    }
}
