//! Admin authentication (PRD §8): loopback trust, admin key, session cookie, rate limit,
//! Cloudflare Access JWT, and the browser-side guards (cross-site, JSON bodies).

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::{ConnectInfo, FromRequestParts, State},
    http::{HeaderMap, Request, StatusCode, header, request::Parts},
    middleware::Next,
    response::Response,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::{Ctx, ServerConfig, http_error};

pub(crate) const SESSION_COOKIE: &str = "ob_session";
const SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);
const SESSION_CAP: usize = 1024;
const FAILURES_PER_WINDOW: u32 = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
const RATE_MAP_CAP: usize = 4096;

/// Headers that prove a request reached the process through Cloudflare. Their presence turns
/// off loopback trust even though `cloudflared` itself connects from 127.0.0.1 (PRD §8).
const TUNNEL_HEADERS: [&str; 4] = [
    "cf-connecting-ip",
    "cf-access-jwt-assertion",
    "cf-ray",
    "x-forwarded-for",
];

/// How the current request was authorised; reported by `/api/admin/capabilities`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthMethod {
    Loopback,
    Session,
    Bearer,
}

impl AuthMethod {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Loopback => "loopback",
            Self::Session => "session",
            Self::Bearer => "bearer",
        }
    }
}

// --- sessions ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub(crate) struct Sessions(Arc<Mutex<HashMap<String, Instant>>>);

impl Sessions {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Creates a fresh 32-byte id and returns it. The cookie holds only the id.
    pub(crate) fn issue(&self) -> String {
        let id = random_id();
        let mut map = self.lock();
        purge_sessions(&mut map);
        if map.len() >= SESSION_CAP {
            // Oldest expiry first; sessions are interchangeable so losing one is harmless.
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, expiry)| **expiry)
                .map(|(id, _)| id.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(id.clone(), Instant::now() + SESSION_TTL);
        id
    }

    pub(crate) fn valid(&self, id: &str) -> bool {
        // Only ids this process issued, and only while unexpired.
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let mut map = self.lock();
        let now = Instant::now();
        match map.get(id) {
            Some(expiry) if *expiry > now => true,
            Some(_) => {
                map.remove(id);
                false
            }
            None => false,
        }
    }

    pub(crate) fn revoke(&self, id: &str) {
        self.lock().remove(id);
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Instant>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn purge_sessions(map: &mut HashMap<String, Instant>) {
    let now = Instant::now();
    map.retain(|_, expiry| *expiry > now);
}

fn random_id() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes[..]);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// --- rate limit -------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct RateLimiter {
    inner: Arc<Mutex<RateInner>>,
}

struct RateInner {
    map: HashMap<IpAddr, Window>,
    cap: usize,
    window: Duration,
    max: u32,
}

#[derive(Clone, Copy)]
struct Window {
    start: Instant,
    failures: u32,
}

impl RateLimiter {
    pub(crate) fn new() -> Self {
        Self::with(FAILURE_WINDOW, FAILURES_PER_WINDOW, RATE_MAP_CAP)
    }

    pub(crate) fn with(window: Duration, max: u32, cap: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RateInner {
                map: HashMap::new(),
                cap: cap.max(1),
                window,
                max: max.max(1),
            })),
        }
    }

    /// How long the client must wait, when it is over the limit.
    pub(crate) fn blocked_for(&self, ip: IpAddr) -> Option<Duration> {
        let mut inner = self.lock();
        let window = inner.window;
        purge_rate_map(&mut inner.map, window);
        let entry = inner.map.get(&ip)?;
        if entry.failures < inner.max {
            return None;
        }
        Some(window.saturating_sub(entry.start.elapsed()))
    }

    pub(crate) fn record_failure(&self, ip: IpAddr) {
        let mut inner = self.lock();
        let window = inner.window;
        purge_rate_map(&mut inner.map, window);
        if !inner.map.contains_key(&ip) && inner.map.len() >= inner.cap {
            // Evict the oldest window so many source IPs cannot grow the map forever.
            if let Some(oldest) = inner
                .map
                .iter()
                .min_by_key(|(_, entry)| entry.start)
                .map(|(ip, _)| *ip)
            {
                inner.map.remove(&oldest);
            }
        }
        let entry = inner.map.entry(ip).or_insert(Window {
            start: Instant::now(),
            failures: 0,
        });
        entry.failures = entry.failures.saturating_add(1);
    }

    fn lock(&self) -> MutexGuard<'_, RateInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn purge_rate_map(map: &mut HashMap<IpAddr, Window>, window: Duration) {
    let now = Instant::now();
    map.retain(|_, entry| now.duration_since(entry.start) < window);
}

// --- request facts ----------------------------------------------------------------------

/// The socket peer. Absent only when the server was not built with connect-info, which
/// `serve` always does; then no request is trusted as loopback.
pub(crate) fn peer_ip(peer: Option<ConnectInfo<SocketAddr>>) -> Option<IpAddr> {
    peer.map(|ConnectInfo(addr)| addr.ip())
}

/// Optional socket peer as an extractor. `app` is public, so a caller may serve it without
/// `into_make_service_with_connect_info`; login and logout must not turn that into a 500.
pub(crate) struct Peer(pub(crate) Option<ConnectInfo<SocketAddr>>);

impl<S> FromRequestParts<S> for Peer
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts.extensions.get::<ConnectInfo<SocketAddr>>().copied(),
        ))
    }
}

/// The real client IP for a rate limit: `Cf-Connecting-IP` when the caller trusts it, else the
/// socket peer. The admin API trusts it only once Cloudflare Access is configured (a direct
/// deployment would let a client spoof the header and dodge the limit); the public API trusts
/// it only from a loopback peer, which is `cloudflared` on this host.
pub(crate) fn client_ip(
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: &HeaderMap,
    trust_forwarded: bool,
) -> IpAddr {
    if trust_forwarded
        && let Some(ip) = headers
            .get("cf-connecting-ip")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .and_then(|value| value.trim().parse().ok())
    {
        return ip;
    }
    peer_ip(peer).unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
}

pub(crate) fn has_tunnel_header(headers: &HeaderMap) -> bool {
    TUNNEL_HEADERS
        .iter()
        .any(|name| headers.contains_key(*name))
}

/// Direct loopback access: loopback peer, no Cloudflare/proxy headers, loopback `Host`.
pub(crate) fn is_direct_loopback(
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: &HeaderMap,
) -> bool {
    let Some(ip) = peer_ip(peer) else {
        return false;
    };
    ip.is_loopback() && !has_tunnel_header(headers) && host_is_loopback(headers)
}

fn host_is_loopback(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let host = host.trim();
    let name = if let Some(rest) = host.strip_prefix('[') {
        // `[::1]` or `[::1]:20140`; nothing else may follow the closing bracket.
        let Some((inner, tail)) = rest.split_once(']') else {
            return false;
        };
        let port = tail.strip_prefix(':');
        if !tail.is_empty()
            && !port
                .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
        inner
    } else {
        match host.rsplit_once(':') {
            // A bare IPv6 host has several colons, so only strip a single port.
            Some((name, port))
                if !name.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) =>
            {
                name
            }
            _ => host,
        }
    };
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok_and(|addr| addr.is_loopback())
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        Some(token.trim())
    } else {
        None
    }
}

/// Constant-time comparison of hashed inputs, so neither content nor length leaks.
pub(crate) fn secret_eq(provided: &[u8], expected: &[u8]) -> bool {
    let provided = Sha256::digest(provided);
    let expected = Sha256::digest(expected);
    provided.ct_eq(&expected).into()
}

pub(crate) fn admin_key_matches(config: &ServerConfig, token: &str) -> bool {
    config
        .admin_key
        .as_ref()
        .is_some_and(|key| secret_eq(token.as_bytes(), key.expose()))
}

pub(crate) fn session_id(headers: &HeaderMap) -> Option<&str> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(cookies) = value.to_str() else {
            continue;
        };
        for part in cookies.split(';') {
            if let Some((name, value)) = part.trim().split_once('=')
                && name == SESSION_COOKIE
            {
                return Some(value);
            }
        }
    }
    None
}

pub(crate) fn session_cookie(id: &str, secure: bool) -> header::HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    header::HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={id}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{secure}",
        SESSION_TTL.as_secs()
    ))
    .unwrap_or_else(|_| header::HeaderValue::from_static("ob_session=; Max-Age=0"))
}

pub(crate) fn clear_cookie(secure: bool) -> header::HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    header::HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{secure}"
    ))
    .unwrap_or_else(|_| header::HeaderValue::from_static("ob_session=; Max-Age=0"))
}

/// Result of validating Cloudflare Access for a request.
pub(crate) enum TunnelCheck {
    /// No assertion was needed, or the one presented was valid.
    Ok,
    /// Tunnel traffic arrived without an assertion: no credential was presented.
    Missing,
    /// An assertion was presented and failed validation.
    Invalid,
}

pub(crate) async fn tunnel_check(ctx: &Ctx, headers: &HeaderMap) -> TunnelCheck {
    if ctx.config.cf_access.is_none() {
        return TunnelCheck::Ok;
    }
    let Some(value) = headers.get("cf-access-jwt-assertion") else {
        return if has_tunnel_header(headers) {
            TunnelCheck::Missing
        } else {
            TunnelCheck::Ok
        };
    };
    let Ok(token) = value.to_str() else {
        return TunnelCheck::Invalid;
    };
    if ctx.jwt.validate(token).await {
        TunnelCheck::Ok
    } else {
        TunnelCheck::Invalid
    }
}

// --- middleware -------------------------------------------------------------------------

/// Browser-side guards for `/api/admin`: refuse cross-site posts and non-JSON bodies (PRD §6).
pub(crate) async fn guard(req: Request<Body>, next: Next) -> Response {
    if req
        .headers()
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("cross-site"))
    {
        return http_error::envelope(
            StatusCode::FORBIDDEN,
            "cross-site requests are not allowed",
            "invalid_request_error",
            "cross_site",
        );
    }

    if is_avatar_upload(&req) {
        // The one raw-body admin route. An image type is not CORS-safelisted, so a
        // cross-origin page still cannot send it without a preflight; the bytes themselves
        // are checked by magic number in the handler.
        if !is_avatar_content_type(req.headers()) {
            return http_error::envelope(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "the avatar must be image/png, image/jpeg or image/webp",
                "invalid_request_error",
                "unsupported_content_type",
            );
        }
    } else if requires_json(&req) && !is_json_content_type(req.headers()) {
        return http_error::envelope(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "request body must be application/json",
            "invalid_request_error",
            "unsupported_content_type",
        );
    }

    next.run(req).await
}

/// `PUT /api/admin/providers/{id}/avatar`.
fn is_avatar_upload(req: &Request<Body>) -> bool {
    req.method() == axum::http::Method::PUT
        && req
            .uri()
            .path()
            .strip_prefix("/api/admin/providers/")
            .and_then(|rest| rest.strip_suffix("/avatar"))
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

fn is_avatar_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| {
            ["image/png", "image/jpeg", "image/webp"]
                .iter()
                .any(|allowed| mime.trim().eq_ignore_ascii_case(allowed))
        })
}

fn requires_json(req: &Request<Body>) -> bool {
    let method = req.method();
    if !matches!(
        *method,
        axum::http::Method::POST | axum::http::Method::PUT | axum::http::Method::PATCH
    ) {
        return false;
    }
    let has_length = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .is_some_and(|length| length > 0);
    let chunked = req.headers().contains_key(header::TRANSFER_ENCODING);
    has_length || chunked
}

fn is_json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
        })
}

pub(crate) async fn require_admin(
    State(ctx): State<Ctx>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().copied();
    let headers = req.headers();

    // Direct loopback is already trusted, so it is never rate-limited: when `cf_access` is
    // unset, tunnel traffic arrives from 127.0.0.1 and shares the loopback bucket, so a
    // remote brute force must not be able to lock the owner out of their own machine.
    if is_direct_loopback(peer, headers) {
        req.extensions_mut().insert(AuthMethod::Loopback);
        return next.run(req).await;
    }

    let ip = client_ip(peer, headers, ctx.config.cf_access.is_some());
    if let Some(wait) = ctx.limiter.blocked_for(ip) {
        return http_error::too_many(wait);
    }

    // A failure counts only when a presented credential failed: an unauthenticated probe
    // (the dashboard asks for capabilities while signed out) or a stale session cookie is
    // not a login attempt. A wrong bearer token or Access assertion is.
    let (method, failed_credential) = match tunnel_check(&ctx, headers).await {
        TunnelCheck::Ok => match bearer(headers) {
            Some(token) if admin_key_matches(&ctx.config, token) => {
                (Some(AuthMethod::Bearer), false)
            }
            Some(_) => (None, true),
            // Session ids are 256-bit and expire after 12 h, so an unknown or expired
            // one is normal (restart, old tab) rather than a guess to throttle.
            None => (
                session_id(headers)
                    .filter(|id| ctx.sessions.valid(id))
                    .map(|_| AuthMethod::Session),
                false,
            ),
        },
        TunnelCheck::Invalid => (None, true),
        TunnelCheck::Missing => (None, false),
    };

    match method {
        Some(method) => {
            req.extensions_mut().insert(method);
            next.run(req).await
        }
        None => {
            if failed_credential {
                ctx.limiter.record_failure(ip);
            }
            http_error::unauthorized()
        }
    }
}
