//! The `wreq` client: gsb's Chrome 150 fingerprint and a per-account egress (PRD §5.3).
//!
//! `wreq` is used only here: Google's anti-automation checks look at the TLS and HTTP/2
//! signature, which `reqwest` (rustls) cannot reproduce. The profile mirrors
//! `internal/transport/client.go:80` (bogdanfinn/tls-client `Chrome_150_PSK`) as closely as
//! `wreq` exposes it: TLS 1.2/1.3, Chrome cipher and signature order, ALPN h2, ALPS, GREASE,
//! ECH GREASE, and Chrome's HTTP/2 pseudo-header order `:method :authority :scheme :path`.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::Stream;
use ob_core::{ChatError, Kind};
use wreq::{
    Client, Emulation, Proxy,
    header::{ACCEPT_LANGUAGE, HeaderMap, HeaderValue, OrigHeaderMap},
    http2::{Http2Options, PseudoId, PseudoOrder, SettingId, SettingsOrder},
    tls::{AlpnProtocol, AlpsProtocol, KeyShare, TlsOptions, TlsVersion},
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

/// Wire header order for Navigate and Iframe requests (gsb `applyOrderedChromeHeaders`).
pub const NAVIGATE_HEADER_ORDER: [&str; 15] = [
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "sec-ch-ua-platform",
    "upgrade-insecure-requests",
    "user-agent",
    "accept",
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-user",
    "sec-fetch-dest",
    "referer",
    "accept-encoding",
    "accept-language",
    "cookie",
    "priority",
];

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
    "x-goog-upload-command",
    "x-goog-upload-protocol",
    "x-goog-upload-header-content-length",
    "x-goog-upload-offset",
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
];

/// Selects the Chrome header wire order matching gsb's `transport.RequestKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestKind {
    Cors,
    Navigate,
    Iframe,
}

pub fn orig_headers_for(kind: RequestKind) -> OrigHeaderMap {
    let mut orig = OrigHeaderMap::new();
    let order: &[&str] = match kind {
        RequestKind::Cors => &CORS_HEADER_ORDER,
        RequestKind::Navigate | RequestKind::Iframe => &NAVIGATE_HEADER_ORDER,
    };
    for name in order {
        orig.insert(*name);
    }
    orig
}

fn browser_emulation() -> Emulation {
    let tls = TlsOptions::builder()
        .curves_list("X25519MLKEM768:X25519:P-256:P-384")
        .key_shares(&[KeyShare::X25519_MLKEM768, KeyShare::X25519][..])
        .cipher_list(
            "TLS_AES_128_GCM_SHA256:TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:\
             TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256:TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256:\
             TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384:TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384:\
             TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256:\
             TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256:\
             TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA:TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA:\
             TLS_RSA_WITH_AES_128_GCM_SHA256:TLS_RSA_WITH_AES_256_GCM_SHA384:\
             TLS_RSA_WITH_AES_128_CBC_SHA:TLS_RSA_WITH_AES_256_CBC_SHA",
        )
        .sigalgs_list(
            "ecdsa_secp256r1_sha256:rsa_pss_rsae_sha256:rsa_pkcs1_sha256:\
             ecdsa_secp384r1_sha384:rsa_pss_rsae_sha384:rsa_pkcs1_sha384:\
             rsa_pss_rsae_sha512:rsa_pkcs1_sha512",
        )
        .alpn_protocols([AlpnProtocol::HTTP2, AlpnProtocol::HTTP1])
        .alps_protocols([AlpsProtocol::HTTP2])
        .alps_use_new_codepoint(true)
        .min_tls_version(TlsVersion::TLS_1_2)
        .max_tls_version(TlsVersion::TLS_1_3)
        .session_ticket(true)
        .pre_shared_key(true)
        .grease_enabled(true)
        .enable_ech_grease(true)
        .enable_ocsp_stapling(true)
        .enable_signed_cert_timestamps(true)
        .build();

    let http2 = Http2Options::builder()
        .initial_stream_id(1)
        .initial_window_size(6_291_456)
        .initial_connection_window_size(15_663_105)
        .header_table_size(65_536)
        .max_header_list_size(262_144)
        .enable_push(false)
        .settings_order(
            SettingsOrder::builder()
                .extend([
                    SettingId::HeaderTableSize,
                    SettingId::EnablePush,
                    SettingId::InitialWindowSize,
                    SettingId::MaxHeaderListSize,
                ])
                .build(),
        )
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

    Emulation::builder()
        .tls_options(tls)
        .http2_options(http2)
        .headers(headers)
        .orig_headers(orig_headers_for(RequestKind::Cors))
        .build(Default::default())
}

/// One isolated `wreq` client per `(account, proxy_url)`. Keeping each Google account on its
/// own TLS/HTTP2 connection pool mirrors gsb's per-account `StealthClient` so multiple
/// accounts never multiplex different `SID` cookies over the same socket or PSK session.
#[derive(Clone)]
pub struct Clients {
    inner: Arc<ClientsInner>,
}

type ClientKey = (Option<String>, Option<String>, u64);

struct ClientsInner {
    map: Mutex<HashMap<ClientKey, Client>>,
}

impl Clients {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ClientsInner {
                map: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Returns the pooled anonymous client for `proxy_url` (used during login verification
    /// before an account exists).
    pub fn get(&self, proxy_url: Option<&str>) -> Result<Client, ChatError> {
        self.get_keyed(None, proxy_url)
    }

    /// Returns the isolated client for `account_id` on `proxy_url`. If the account's egress
    /// changed, its previous client is dropped so idle sockets on the old egress close.
    pub fn get_for_account(
        &self,
        account_id: &str,
        proxy_url: Option<&str>,
    ) -> Result<Client, ChatError> {
        self.get_keyed(Some(account_id), proxy_url)
    }

    fn get_keyed(
        &self,
        account_id: Option<&str>,
        proxy_url: Option<&str>,
    ) -> Result<Client, ChatError> {
        // The epoch changes when a supervised tunnel reconnects, so the old pool is never
        // reused across a dead tunnel.
        let key: ClientKey = (
            account_id.map(str::to_string),
            proxy_url.map(str::to_string),
            ob_core::http::connection_epoch(),
        );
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
        let mut map = self.inner.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(id) = account_id {
            map.retain(|(existing_id, _, _), _| existing_id.as_deref() != Some(id));
        }
        map.insert(key, client.clone());
        Ok(client)
    }

    /// Drops isolated clients for accounts that are no longer live.
    pub fn retain_accounts(&self, live: &HashSet<String>) {
        self.inner
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(account_id, _, _), _| account_id.as_ref().is_none_or(|id| live.contains(id)));
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.inner
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

impl Default for Clients {
    fn default() -> Self {
        Self::new()
    }
}

fn build_client(proxy_url: Option<&str>) -> Result<Client, ChatError> {
    // Warm connections: keep the idle pool well past a long thinking pause and let TCP
    // keep-alive detect a dead tunnel. `wreq` 0.16 exposes no HTTP/2 ping while idle.
    let mut builder = Client::builder()
        .emulation(browser_emulation())
        .redirect(wreq::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(300))
        .pool_max_idle_per_host(8)
        .tcp_keepalive(Duration::from_secs(30));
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

    #[test]
    fn chrome_150_tls_and_http2_options_match_gsb_profile() {
        let emulation = browser_emulation();
        let tls = emulation.tls_options.expect("tls options");
        assert_eq!(
            tls.curves_list.as_deref(),
            Some("X25519MLKEM768:X25519:P-256:P-384")
        );
        assert!(tls.pre_shared_key, "Chrome_150_PSK enables PSK");
        assert!(
            tls.alps_use_new_codepoint,
            "Chrome 150 uses new ALPS codepoint"
        );
        assert!(tls.alps_protocols.is_some(), "Chrome 150 sends ALPS h2");
        assert!(
            tls.enable_signed_cert_timestamps,
            "Chrome 150 sends SCT extension"
        );
        assert!(
            tls.cipher_list
                .as_deref()
                .unwrap_or_default()
                .contains("TLS_AES_128_GCM_SHA256"),
            "Chrome 150 cipher list includes TLS 1.3 and RSA fallbacks"
        );
        let h2 = emulation.http2_options.expect("http2 options");
        assert_eq!(h2.enable_push, Some(false));
        assert_eq!(h2.initial_window_size, 6_291_456);
        assert_eq!(h2.initial_conn_window_size, 15_663_105);
        assert_eq!(h2.header_table_size, Some(65_536));
        assert_eq!(h2.max_header_list_size, Some(262_144));
        assert!(h2.settings_order.is_some());
    }

    #[test]
    fn clients_isolate_each_account_even_on_the_same_egress() {
        let clients = Clients::new();
        clients.get_for_account("acct-1", None).expect("acct-1");
        clients.get_for_account("acct-2", None).expect("acct-2");
        assert_eq!(
            clients.len(),
            2,
            "two direct accounts must not share one H2 pool"
        );
        clients.get_for_account("acct-1", None).expect("reuse");
        assert_eq!(clients.len(), 2, "same account reuses its client");
        clients
            .get_for_account("acct-1", Some("http://127.0.0.1:8080"))
            .expect("proxy egress");
        assert_eq!(
            clients.len(),
            2,
            "changing egress replaces the old account client"
        );
        let live: HashSet<String> = ["acct-2".to_string()].into_iter().collect();
        clients.retain_accounts(&live);
        assert_eq!(clients.len(), 1, "dropped accounts release their client");
    }

    #[test]
    fn navigate_and_cors_header_orders_match_gsb() {
        assert_eq!(NAVIGATE_HEADER_ORDER[0], "sec-ch-ua");
        assert_eq!(NAVIGATE_HEADER_ORDER[3], "upgrade-insecure-requests");
        assert_eq!(NAVIGATE_HEADER_ORDER[4], "user-agent");
        assert_eq!(NAVIGATE_HEADER_ORDER[14], "priority");
        assert_eq!(CORS_HEADER_ORDER[1], "x-same-domain");
        assert_eq!(CORS_HEADER_ORDER[12], "x-goog-ext-525001261-jspb");
        assert_eq!(CORS_HEADER_ORDER[23], "authorization");
        assert_eq!(CORS_HEADER_ORDER[34], "priority");
    }
}
