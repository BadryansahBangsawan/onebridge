//! Peer proxying (PRD §7): the dashboard never fetches another origin; `ob-server` forwards
//! `/api/admin/peers/{id}/*` with the peer's sealed admin key and Cloudflare Access service
//! token.
//!
//! Timeouts, a small circuit breaker and a URL guard keep an unreachable or hostile peer from
//! turning the local dashboard into an open proxy. The key is never logged.

use std::{
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::Response,
};
use futures::StreamExt;
use ob_store::{PeerRow, Store};

use crate::{Ctx, http_error::envelope, surface::peer_url_allowed};

/// Connection attempt limit for every peer call (PRD §7).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Whole-request limit for non-stream calls.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// After this many consecutive failures the breaker stays open for 30 s.
const FAILURE_LIMIT: u32 = 3;
const OPEN_FOR: Duration = Duration::from_secs(30);
/// The peer verifies a forwarded credential from its own egress: up to 60 s per attempt,
/// two attempts and the 1.2 s retry gap, so a login forward is not cut off by the 5 s
/// dashboard-proxy limit.
const IMPORT_TIMEOUT: Duration = Duration::from_secs(180);

/// Why a peer admin call did not produce an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerCallError {
    Unknown,
    NoKey,
    UrlRefused,
    CircuitOpen,
    Unreachable,
    Internal,
}

/// A non-streaming peer answer; the status is passed through so the caller can shape it.
pub(crate) struct PeerAnswer {
    pub(crate) status: u16,
    pub(crate) body: Bytes,
}

#[derive(Default)]
struct Breaker {
    failures: u32,
    open_until: Option<Instant>,
}

fn breakers() -> &'static Mutex<std::collections::HashMap<String, Breaker>> {
    static BREAKERS: LazyLock<Mutex<std::collections::HashMap<String, Breaker>>> =
        LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
    &BREAKERS
}

/// `Err` means the breaker is open; the peer must not be contacted.
fn allow(id: &str) -> Result<(), ()> {
    let mut all = match breakers().lock() {
        Ok(all) => all,
        Err(poisoned) => poisoned.into_inner(),
    };
    let breaker = all.entry(id.to_string()).or_default();
    if let Some(until) = breaker.open_until {
        if Instant::now() < until {
            return Err(());
        }
        breaker.open_until = None;
        breaker.failures = 0;
    }
    Ok(())
}

fn record_success(id: &str) {
    let mut all = match breakers().lock() {
        Ok(all) => all,
        Err(poisoned) => poisoned.into_inner(),
    };
    let breaker = all.entry(id.to_string()).or_default();
    breaker.failures = 0;
    breaker.open_until = None;
}

fn record_failure(id: &str) {
    let mut all = match breakers().lock() {
        Ok(all) => all,
        Err(poisoned) => poisoned.into_inner(),
    };
    let breaker = all.entry(id.to_string()).or_default();
    breaker.failures = breaker.failures.saturating_add(1);
    if breaker.failures >= FAILURE_LIMIT {
        breaker.open_until = Some(Instant::now() + OPEN_FOR);
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Loads a peer and its sealed admin key and applies the URL guard. Shared with the MCP read
/// tools, so a forwarded call cannot bypass a rule the dashboard proxy enforces.
fn peer_target(store: &Store, id: &str) -> Result<(PeerRow, String), PeerCallError> {
    let peer = match store.peer(id) {
        Ok(Some(peer)) => peer,
        Ok(None) => return Err(PeerCallError::Unknown),
        Err(_) => return Err(PeerCallError::Internal),
    };
    let Some(admin_key) = &peer.admin_key else {
        return Err(PeerCallError::NoKey);
    };
    if !peer_url_allowed(&peer.url) {
        return Err(PeerCallError::UrlRefused);
    }
    let key = String::from_utf8_lossy(admin_key.expose())
        .trim()
        .to_string();
    Ok((peer, key))
}

/// The streaming path must allow a long answer; every other call is capped.
fn client(streaming: bool) -> Result<reqwest::Client, PeerCallError> {
    let builder = reqwest::Client::builder().connect_timeout(CONNECT_TIMEOUT);
    if streaming {
        builder.build()
    } else {
        builder.timeout(REQUEST_TIMEOUT).build()
    }
    .map_err(|_| PeerCallError::Internal)
}

/// The only credential that leaves this process is the peer's sealed admin key; Cloudflare
/// Access service headers are added when the peer has them.
fn attach(
    request: reqwest::RequestBuilder,
    peer: &PeerRow,
    admin_key: &str,
) -> reqwest::RequestBuilder {
    let mut request = request.bearer_auth(admin_key);
    if let Some(client_id) = &peer.cf_client_id {
        request = request.header(
            "CF-Access-Client-Id",
            String::from_utf8_lossy(client_id.expose())
                .trim()
                .to_string(),
        );
    }
    if let Some(secret) = &peer.cf_client_secret {
        request = request.header(
            "CF-Access-Client-Secret",
            String::from_utf8_lossy(secret.expose()).trim().to_string(),
        );
    }
    request
}

/// One non-streaming admin call, used by the MCP read tools when `peer` is set. It reuses the
/// dashboard proxy's sealed key, Cloudflare Access headers, connect/request timeouts, circuit
/// breaker and SSRF guard, so both paths age together.
pub(crate) async fn call(
    store: &Store,
    id: &str,
    method: Method,
    rest: &str,
    query: Option<&str>,
    body: Bytes,
) -> Result<PeerAnswer, PeerCallError> {
    call_with_timeout(store, id, method, rest, query, body, REQUEST_TIMEOUT).await
}

/// A forwarded login credential. The peer verifies it against its own egress before saving,
/// which can take longer than a dashboard read (PRD §5.6.3).
pub(crate) async fn import(
    store: &Store,
    id: &str,
    body: Bytes,
) -> Result<PeerAnswer, PeerCallError> {
    call_with_timeout(
        store,
        id,
        Method::POST,
        "accounts/import",
        None,
        body,
        IMPORT_TIMEOUT,
    )
    .await
}

async fn call_with_timeout(
    store: &Store,
    id: &str,
    method: Method,
    rest: &str,
    query: Option<&str>,
    body: Bytes,
    timeout: Duration,
) -> Result<PeerAnswer, PeerCallError> {
    let (peer, key) = peer_target(store, id)?;
    if allow(id).is_err() {
        return Err(PeerCallError::CircuitOpen);
    }
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .build()
        .map_err(|_| PeerCallError::Internal)?;
    let mut target = format!("{}/api/admin/{}", peer.url.trim_end_matches('/'), rest);
    if let Some(query) = query.filter(|query| !query.is_empty()) {
        target.push('?');
        target.push_str(query);
    }
    let verb =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut request = attach(client.request(verb, &target), &peer, &key);
    if !body.is_empty() {
        request = request
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
    }
    let upstream = match request.send().await {
        Ok(response) => response,
        Err(_) => {
            record_failure(id);
            let _ = store.set_peer_status(id, "down", None);
            return Err(PeerCallError::Unreachable);
        }
    };
    let status = upstream.status();
    if status.is_server_error() {
        record_failure(id);
        let _ = store.set_peer_status(id, "down", None);
    } else {
        record_success(id);
        let _ = store.set_peer_status(id, "healthy", Some(now_ms()));
    }
    match upstream.bytes().await {
        Ok(body) => Ok(PeerAnswer {
            status: status.as_u16(),
            body,
        }),
        Err(_) => {
            record_failure(id);
            Err(PeerCallError::Unreachable)
        }
    }
}

pub(crate) async fn proxy(
    State(ctx): State<Ctx>,
    Path((id, rest)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Bytes,
) -> Response {
    let (peer, key) = match peer_target(&ctx.store, &id) {
        Ok(target) => target,
        Err(PeerCallError::Unknown) => {
            return envelope(
                StatusCode::NOT_FOUND,
                "unknown peer",
                "invalid_request_error",
                "not_found",
            );
        }
        Err(PeerCallError::NoKey) => {
            return envelope(
                StatusCode::BAD_REQUEST,
                "the peer has no admin key",
                "invalid_request_error",
                "peer_no_key",
            );
        }
        Err(PeerCallError::UrlRefused) => {
            return envelope(
                StatusCode::BAD_REQUEST,
                "the peer URL is not allowed",
                "invalid_request_error",
                "peer_url_refused",
            );
        }
        Err(_) => {
            return envelope(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal server error",
                "server_error",
                "internal_error",
            );
        }
    };
    if allow(&id).is_err() {
        return envelope(
            StatusCode::SERVICE_UNAVAILABLE,
            "the peer is unreachable; retry later",
            "invalid_request_error",
            "peer_circuit_open",
        );
    }

    let mut target = format!("{}/api/admin/{}", peer.url.trim_end_matches('/'), rest);
    if let Some(query) = uri.query() {
        target.push('?');
        target.push_str(query);
    }
    let streaming = method == Method::GET && rest == "stream";

    let client = match client(streaming) {
        Ok(client) => client,
        Err(_) => {
            return envelope(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal server error",
                "server_error",
                "internal_error",
            );
        }
    };

    let verb =
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut request = attach(client.request(verb, &target), &peer, &key);
    // A small whitelist: the peer must not receive the dashboard's cookie, and the key is
    // the only credential that goes out.
    for name in [
        header::ACCEPT,
        header::CONTENT_TYPE,
        header::ACCEPT_ENCODING,
        header::HeaderName::from_static("last-event-id"),
    ] {
        if let Some(value) = headers.get(&name) {
            request = request.header(name, value);
        }
    }
    if !body.is_empty() {
        request = request.body(body);
    }

    let upstream = match request.send().await {
        Ok(response) => response,
        Err(_) => {
            record_failure(&id);
            let _ = ctx.store.set_peer_status(&id, "down", None);
            return envelope(
                StatusCode::BAD_GATEWAY,
                "the peer did not answer",
                "invalid_request_error",
                "peer_unreachable",
            );
        }
    };
    let status = upstream.status();
    if status.is_server_error() {
        record_failure(&id);
        let _ = ctx.store.set_peer_status(&id, "down", None);
    } else {
        record_success(&id);
        let _ = ctx.store.set_peer_status(&id, "healthy", Some(now_ms()));
    }

    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY));
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder = builder.header(header::CACHE_CONTROL, "no-store");

    if streaming {
        let stream = upstream
            .bytes_stream()
            .map(|chunk| chunk.map_err(|error| std::io::Error::other(error.to_string())));
        return builder.body(Body::from_stream(stream)).unwrap_or_else(|_| {
            envelope(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal server error",
                "server_error",
                "internal_error",
            )
        });
    }

    match upstream.bytes().await {
        Ok(bytes) => builder.body(Body::from(bytes)).unwrap_or_else(|_| {
            envelope(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal server error",
                "server_error",
                "internal_error",
            )
        }),
        Err(_) => {
            record_failure(&id);
            envelope(
                StatusCode::BAD_GATEWAY,
                "the peer answer was cut off",
                "invalid_request_error",
                "peer_unreachable",
            )
        }
    }
}
