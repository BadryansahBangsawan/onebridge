//! Unit tests for the M0 surface. Store-backed routes need the ob-store piece; the tests for
//! auth, loopback trust, rate limiting, JWT, SSE framing, body limit and panic catching run
//! against the router built from a test context instead (no database needed).

use std::{net::SocketAddr, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header},
    routing::get,
};
use futures::StreamExt;
use jsonwebtoken::{Algorithm, EncodingKey, Header as JwtHeader, encode, jwk::JwkSet};
use ob_core::{Event, EventSink, Level, Secret};
use ob_store::{MasterKey, MasterKeySource, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

use crate::{CfAccess, Ctx, ServerConfig, auth::RateLimiter, build};

const ADMIN_KEY: &str = "test-admin-key";
const LOOPBACK: &str = "127.0.0.1:5000";
const REMOTE: &str = "203.0.113.9:5000";

fn config() -> ServerConfig {
    ServerConfig {
        bind: "127.0.0.1:20140".parse().expect("bind"),
        admin_key: Some(Secret::new(ADMIN_KEY.as_bytes().to_vec())),
        cf_access: None,
        body_limit: 8 * 1024 * 1024,
        browser_login: true,
        host_name: "test-host".to_string(),
        public_api: false,
    }
}

/// Opens a throwaway database so every test exercises the real store. The `TempDir` must be
/// kept alive for the whole test; the `Store` closes when the test's context is dropped.
fn open_store() -> (TempDir, Store) {
    let dir = tempfile::tempdir().expect("tempdir");
    let key = MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key")))
        .expect("master key");
    let store = Store::open(&dir.path().join("onebridge.db"), key).expect("store");
    (dir, store)
}

fn ctx(config: ServerConfig) -> (TempDir, Ctx) {
    let (dir, store) = open_store();
    let events = std::sync::Arc::new(crate::EventBus::new(store.clone(), 64));
    let surface = crate::surface::Surface::for_test(
        store.clone(),
        events,
        ob_router::RouterConfig::default(),
    );
    (dir, Ctx::for_test(config, store, surface))
}

fn default_ctx() -> (TempDir, Ctx) {
    ctx(config())
}

fn router() -> (Router, TempDir, Ctx) {
    let (dir, ctx) = default_ctx();
    (build(ctx.clone()), dir, ctx)
}

fn request(method: Method, path: &str, peer: &str) -> Request<Body> {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "127.0.0.1:20140")
        .body(Body::empty())
        .expect("request");
    req.extensions_mut()
        .insert(ConnectInfo(peer.parse::<SocketAddr>().expect("peer")));
    req
}

fn with_header(mut req: Request<Body>, name: &str, value: &str) -> Request<Body> {
    req.headers_mut().insert(
        HeaderName::from_bytes(name.as_bytes()).expect("header name"),
        HeaderValue::from_str(value).expect("header"),
    );
    req
}

fn with_json(mut req: Request<Body>, body: &str) -> Request<Body> {
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    req.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&body.len().to_string()).expect("length"),
    );
    *req.body_mut() = Body::from(body.to_owned());
    req
}

async fn call(router: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = router.clone().oneshot(req).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("body")
        .to_vec();
    (status, headers, body)
}

fn json_body(body: &[u8]) -> Value {
    serde_json::from_slice(body).expect("json body")
}

fn error_code(body: &[u8]) -> String {
    json_body(body)["error"]["code"]
        .as_str()
        .expect("error.code")
        .to_owned()
}

fn cookie_from(headers: &HeaderMap) -> String {
    let raw = headers
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("set-cookie");
    raw.split(';').next().expect("cookie pair").to_owned()
}

#[tokio::test]
async fn health_is_always_ok() {
    let (router, _dir, _) = router();
    let (status, _, body) = call(&router, request(Method::GET, "/health", REMOTE)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&body)["status"], "ok");
}

#[tokio::test]
async fn readyz_follows_the_flag() {
    let (router, _dir, ctx) = router();
    let (status, _, _) = call(&router, request(Method::GET, "/readyz", LOOPBACK)).await;
    assert_eq!(status, StatusCode::OK);

    ctx.ready.store(false, std::sync::atomic::Ordering::Relaxed);
    let (status, _, body) = call(&router, request(Method::GET, "/readyz", LOOPBACK)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error_code(&body), "not_ready");
}

#[tokio::test]
async fn request_id_is_generated_and_echoed() {
    let (router, _dir, _) = router();
    let (_, headers, _) = call(&router, request(Method::GET, "/health", LOOPBACK)).await;
    let generated = headers
        .get("x-onebridge-request-id")
        .and_then(|v| v.to_str().ok())
        .expect("generated id")
        .to_owned();
    assert!(!generated.is_empty());

    let req = with_header(
        request(Method::GET, "/health", LOOPBACK),
        "x-onebridge-request-id",
        "caller-id",
    );
    let (_, headers, _) = call(&router, req).await;
    assert_eq!(
        headers
            .get("x-onebridge-request-id")
            .and_then(|v| v.to_str().ok()),
        Some("caller-id")
    );
}

#[tokio::test]
async fn loopback_is_trusted_only_for_local_host_and_peer() {
    let (router, _dir, _) = router();

    let (status, _, body) = call(
        &router,
        request(Method::GET, "/api/admin/capabilities", LOOPBACK),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = json_body(&body);
    assert_eq!(body["auth"], "loopback");
    assert_eq!(body["browser_login"], true);
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["api_base"], "http://127.0.0.1:20140/v1");

    // Non-loopback socket address is not trusted even with a loopback Host.
    let (status, _, body) = call(
        &router,
        request(Method::GET, "/api/admin/capabilities", REMOTE),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error_code(&body), "unauthorized");

    // A public Host header turns off loopback trust (DNS rebinding).
    let req = with_header(
        request(Method::GET, "/api/admin/capabilities", LOOPBACK),
        "host",
        "onebridge.badry.engineer",
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Any Cloudflare/proxy header turns it off too, even from 127.0.0.1.
    for name in [
        "cf-connecting-ip",
        "cf-ray",
        "cf-access-jwt-assertion",
        "x-forwarded-for",
    ] {
        let req = with_header(
            request(Method::GET, "/api/admin/capabilities", LOOPBACK),
            name,
            "1.2.3.4",
        );
        let (status, _, _) = call(&router, req).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{name} must disable trust"
        );
    }
}

#[tokio::test]
async fn admin_key_and_session_authorise_remote_requests() {
    let (router, _dir, _) = router();

    let req = with_header(
        request(Method::GET, "/api/admin/capabilities", REMOTE),
        "authorization",
        &format!("Bearer {ADMIN_KEY}"),
    );
    let (status, _, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&body)["auth"], "bearer");

    let req = with_header(
        request(Method::GET, "/api/admin/capabilities", REMOTE),
        "authorization",
        "Bearer wrong",
    );
    let (status, _, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error_code(&body), "unauthorized");
}

#[tokio::test]
async fn session_login_sets_a_strict_cookie_and_logout_kills_it() {
    let (router, _dir, _) = router();

    let req = with_json(
        request(Method::POST, "/api/admin/session", REMOTE),
        &format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}"),
    );
    let (status, headers, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let raw = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("cookie");
    assert!(raw.contains("HttpOnly"));
    assert!(raw.contains("SameSite=Strict"));
    assert!(raw.contains("Secure"));
    let cookie = cookie_from(&headers);

    let req = with_header(
        request(Method::GET, "/api/admin/capabilities", REMOTE),
        "cookie",
        &cookie,
    );
    let (status, _, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&body)["auth"], "session");

    let req = with_header(
        request(Method::DELETE, "/api/admin/session", REMOTE),
        "cookie",
        &cookie,
    );
    let (status, headers, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cleared = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("clear cookie");
    assert!(cleared.contains("Max-Age=0"));

    let req = with_header(
        request(Method::GET, "/api/admin/capabilities", REMOTE),
        "cookie",
        &cookie,
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn session_routes_work_without_connect_info() {
    let (router, _dir, _) = router();

    // `app` is public and may be served without `into_make_service_with_connect_info`.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/admin/session")
        .header(header::HOST, "127.0.0.1:20140")
        .body(Body::empty())
        .expect("request");
    let req = with_json(req, &format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}"));
    let (status, headers, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cookie = cookie_from(&headers);

    let req = with_header(
        Request::builder()
            .method(Method::DELETE)
            .uri("/api/admin/session")
            .header(header::HOST, "127.0.0.1:20140")
            .body(Body::empty())
            .expect("request"),
        "cookie",
        &cookie,
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn loopback_login_cookie_has_no_secure_flag() {
    let (router, _dir, _) = router();
    let req = with_json(
        request(Method::POST, "/api/admin/session", LOOPBACK),
        &format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}"),
    );
    let (status, headers, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let raw = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("cookie");
    assert!(!raw.contains("Secure"));
}

#[tokio::test]
async fn wrong_key_gets_invalid_admin_key_on_login() {
    let (router, _dir, _) = router();
    let req = with_json(
        request(Method::POST, "/api/admin/session", REMOTE),
        "{\"admin_key\":\"nope\"}",
    );
    let (status, _, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error_code(&body), "invalid_admin_key");
}

#[tokio::test]
async fn login_without_a_presented_credential_does_not_burn_the_budget() {
    let (router, _dir, _) = router();

    // An omitted or empty admin key presented no guess, so ten of them must not lock the IP.
    for body in ["{}", "{\"admin_key\":\"\"}"] {
        for _ in 0..10 {
            let req = with_json(request(Method::POST, "/api/admin/session", REMOTE), body);
            let (status, _, response) = call(&router, req).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
            assert_eq!(error_code(&response), "invalid_admin_key", "{body}");
        }
    }

    let req = with_json(
        request(Method::POST, "/api/admin/session", REMOTE),
        &format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}"),
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn wrong_admin_key_on_login_still_counts_toward_the_budget() {
    let (router, _dir, _) = router();
    for _ in 0..5 {
        let req = with_json(
            request(Method::POST, "/api/admin/session", REMOTE),
            "{\"admin_key\":\"nope\"}",
        );
        let (status, _, _) = call(&router, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let req = with_json(
        request(Method::POST, "/api/admin/session", REMOTE),
        &format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}"),
    );
    let (status, headers, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error_code(&body), "rate_limited");
    assert!(headers.contains_key(header::RETRY_AFTER));
}

#[tokio::test]
async fn loopback_host_rejects_text_after_the_ipv6_bracket() {
    let (router, _dir, _) = router();

    for host in ["[::1]", "[::1]:20140"] {
        let req = with_header(
            request(Method::GET, "/api/admin/capabilities", LOOPBACK),
            "host",
            host,
        );
        let (status, _, body) = call(&router, req).await;
        assert_eq!(status, StatusCode::OK, "{host}");
        assert_eq!(json_body(&body)["auth"], "loopback", "{host}");
    }

    for host in ["[::1]junk", "[::1]:", "[::1]:port", "[::1]:20140junk"] {
        let req = with_header(
            request(Method::GET, "/api/admin/capabilities", LOOPBACK),
            "host",
            host,
        );
        let (status, _, _) = call(&router, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{host}");
    }
}

#[tokio::test]
async fn api_key_creation_rejects_empty_scope_refs() {
    let (router, _dir, _) = router();

    for body in [
        "{\"name\":\"ci\",\"scopes\":[{\"kind\":\"group\",\"ref\":\"\"}]}",
        "{\"name\":\"ci\",\"scopes\":[{\"kind\":\"account\",\"ref\":\"\"}]}",
    ] {
        let req = with_json(request(Method::POST, "/api/admin/keys", LOOPBACK), body);
        let (status, _, response) = call(&router, req).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(error_code(&response), "invalid_request", "{body}");
    }
}

#[tokio::test]
async fn rate_limit_blocks_after_five_failures() {
    let (router, _dir, _) = router();
    for _ in 0..5 {
        let req = with_header(
            request(Method::GET, "/api/admin/capabilities", REMOTE),
            "authorization",
            "Bearer wrong",
        );
        let (status, _, _) = call(&router, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    // The sixth attempt is refused before the key is checked, even with the right key.
    let req = with_header(
        request(Method::GET, "/api/admin/capabilities", REMOTE),
        "authorization",
        &format!("Bearer {ADMIN_KEY}"),
    );
    let (status, headers, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error_code(&body), "rate_limited");
    let retry: u64 = headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .expect("retry-after")
        .parse()
        .expect("seconds");
    assert!((1..=60).contains(&retry), "{retry}");
}

#[tokio::test]
async fn rate_limit_window_recovers() {
    let limiter = RateLimiter::with(Duration::from_millis(100), 5, 16);
    let (_dir, base) = default_ctx();
    let ctx = Ctx { limiter, ..base };
    let router = build(ctx);

    for _ in 0..5 {
        let req = with_header(
            request(Method::GET, "/api/admin/capabilities", REMOTE),
            "authorization",
            "Bearer wrong",
        );
        let _ = call(&router, req).await;
    }
    let req = with_header(
        request(Method::GET, "/api/admin/capabilities", REMOTE),
        "authorization",
        &format!("Bearer {ADMIN_KEY}"),
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    tokio::time::sleep(Duration::from_millis(150)).await;
    let req = with_header(
        request(Method::GET, "/api/admin/capabilities", REMOTE),
        "authorization",
        &format!("Bearer {ADMIN_KEY}"),
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn unauthenticated_probes_do_not_burn_the_login_budget() {
    let (router, _dir, _) = router();

    // The dashboard asks for capabilities twice per visit while signed out; those probes
    // carry no credential, so they must not count as failed logins.
    for _ in 0..10 {
        let (status, _, _) = call(
            &router,
            request(Method::GET, "/api/admin/capabilities", REMOTE),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let req = with_json(
        request(Method::POST, "/api/admin/session", REMOTE),
        &format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}"),
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn unknown_session_cookie_does_not_burn_the_login_budget() {
    let (router, _dir, _) = router();
    let unknown = format!("ob_session={}", "a".repeat(64));

    // A cookie from before a restart, or older than 12 h, is normal and not a failed login.
    for _ in 0..10 {
        let req = with_header(
            request(Method::GET, "/api/admin/capabilities", REMOTE),
            "cookie",
            &unknown,
        );
        let (status, _, _) = call(&router, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let req = with_json(
        request(Method::POST, "/api/admin/session", REMOTE),
        &format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}"),
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn direct_loopback_is_not_locked_out_by_tunnel_failures() {
    let (router, _dir, _) = router(); // no Cloudflare Access: forwarded IPs are not trusted

    // Tunnel traffic reaches the process from 127.0.0.1, so these failures fill the
    // loopback bucket. A request straight from the owner's browser must stay trusted.
    for _ in 0..5 {
        let req = with_header(
            with_header(
                request(Method::GET, "/api/admin/capabilities", LOOPBACK),
                "cf-connecting-ip",
                "198.51.100.7",
            ),
            "authorization",
            "Bearer wrong",
        );
        let (status, _, _) = call(&router, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let (status, _, body) = call(
        &router,
        request(Method::GET, "/api/admin/capabilities", LOOPBACK),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&body)["auth"], "loopback");

    let req = with_json(
        request(Method::POST, "/api/admin/session", LOOPBACK),
        &format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}"),
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn cross_site_and_non_json_writes_are_refused() {
    let (router, _dir, _) = router();

    let req = with_header(
        request(Method::POST, "/api/admin/session", LOOPBACK),
        "sec-fetch-site",
        "cross-site",
    );
    let (status, _, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(error_code(&body), "cross_site");

    let mut req = request(Method::POST, "/api/admin/session", LOOPBACK);
    req.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    req.headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from_static("2"));
    *req.body_mut() = Body::from("{}");
    let (status, _, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(error_code(&body), "unsupported_content_type");
}

#[tokio::test]
async fn body_limit_is_enforced() {
    let mut config = config();
    config.body_limit = 1024;
    let (_dir, ctx) = ctx(config);
    let router = build(ctx);

    let body = format!("{{\"admin_key\":\"{}\"}}", "x".repeat(2048));
    let req = with_json(request(Method::POST, "/api/admin/session", LOOPBACK), &body);
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn configured_body_limit_applies_to_json_extraction() {
    let mut config = config();
    config.body_limit = 3 * 1024 * 1024;
    let (_dir, ctx) = ctx(config);
    let router = build(ctx);

    // Larger than Axum's 2 MiB `Json` default but inside the configured limit: the extractor
    // must read it and reach the handler, which rejects the (wrong) key with 401.
    let body = format!("{{\"admin_key\":\"{}\"}}", "x".repeat(2_400_000));
    let req = with_json(request(Method::POST, "/api/admin/session", REMOTE), &body);
    let (status, _, response) = call(&router, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error_code(&response), "invalid_admin_key");
}

#[tokio::test]
async fn malformed_json_gets_the_error_envelope() {
    let (router, _dir, _) = router();
    let req = with_json(
        request(Method::POST, "/api/admin/keys", LOOPBACK),
        "{\"name\":",
    );
    let (status, _, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error_code(&body), "invalid_request");
}

#[tokio::test]
async fn oversize_json_gets_the_error_envelope() {
    let mut config = config();
    config.body_limit = 1024;
    let (_dir, ctx) = ctx(config);
    let router = build(ctx);

    let body = format!("{{\"name\":\"{}\",\"scopes\":[]}}", "x".repeat(2048));
    let req = with_json(request(Method::POST, "/api/admin/keys", LOOPBACK), &body);
    let (status, _, response) = call(&router, req).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(error_code(&response), "payload_too_large");
}

#[tokio::test]
async fn panics_become_a_500_envelope() {
    let (_dir, ctx) = default_ctx();
    let router = crate::finish(
        Router::new()
            .route("/panic", get(|| async { panic!("boom") }))
            .with_state(ctx.clone()),
        &ctx,
    );
    let (status, headers, body) = call(&router, request(Method::GET, "/panic", LOOPBACK)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(error_code(&body), "internal_error");
    assert!(headers.contains_key("x-onebridge-request-id"));
}

#[tokio::test]
async fn openai_routes_require_a_key_and_unknown_ones_are_404() {
    let (router, _dir, _) = router();
    for (method, path) in [
        (Method::GET, "/v1/models"),
        (Method::POST, "/v1/chat/completions"),
        (Method::GET, "/p/gemini/v1/models"),
        (Method::POST, "/mcp"),
    ] {
        let (status, _, body) = call(&router, request(method.clone(), path, LOOPBACK)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        assert_eq!(error_code(&body), "invalid_api_key");
    }
    for (method, path) in [
        (Method::GET, "/v1/nope"),
        (Method::GET, "/p/gemini/v1/nope"),
    ] {
        let (status, _, body) = call(&router, request(method.clone(), path, LOOPBACK)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(error_code(&body), "not_found");
    }
}

#[tokio::test]
async fn ui_serves_the_built_dashboard_or_the_unbuilt_note() {
    // The embedder reads `webui/dist` at compile time; `make web` may not have run.
    let built = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("webui/dist/index.html");
    let (router, _dir, _) = router();
    let (status, _, body) = call(&router, request(Method::GET, "/ui", LOOPBACK)).await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8_lossy(&body);
    if built.exists() {
        assert!(
            body.contains("id=\"root\""),
            "expected the built index.html, got: {body}"
        );
    } else {
        assert!(
            body.contains("was not built"),
            "expected the unbuilt note, got: {body}"
        );
    }
}

#[cfg(feature = "webui")]
#[tokio::test]
async fn ui_embeds_the_built_dashboard() {
    // `make web` writes the build before `cargo test` runs; without a build there is nothing
    // to embed and `ui_reports_an_unbuilt_dashboard` covers the note instead.
    let built = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("webui/dist/index.html");
    if !built.exists() {
        return;
    }
    let (router, _dir, _) = router();
    let (status, _, body) = call(&router, request(Method::GET, "/ui/settings", LOOPBACK)).await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8_lossy(&body);
    assert!(
        body.contains("id=\"root\""),
        "expected the built index.html, got: {body}"
    );
}

#[tokio::test]
async fn ui_root_with_trailing_slash_serves_the_dashboard() {
    // Vite builds with base `/ui/`, so `/ui/` is the dashboard's home URL; the `{*path}`
    // wildcard does not match an empty tail.
    let (router, _dir, _) = router();
    let (status, _, _) = call(&router, request(Method::GET, "/ui/", LOOPBACK)).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn stream_frames_events_with_the_event_name() {
    let (_dir, ctx) = default_ctx();
    let router = build(ctx.clone());

    let response = router
        .clone()
        .oneshot(request(Method::GET, "/api/admin/stream", LOOPBACK))
        .await
        .expect("stream response");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );

    ctx.events.emit(Event {
        ts_ms: 7,
        level: Level::Info,
        kind: "test.event".to_owned(),
        provider: None,
        account_id: None,
        request_id: None,
        message: "hello".to_owned(),
        data: json!({"n": 1}),
    });

    let mut body = response.into_body().into_data_stream();
    let chunk = tokio::time::timeout(Duration::from_secs(2), body.next())
        .await
        .expect("event within 2s")
        .expect("stream item")
        .expect("chunk");
    let text = String::from_utf8_lossy(&chunk);
    assert!(text.starts_with("event: event\ndata: "), "{text}");
    let data = text.trim_start_matches("event: event\ndata: ").trim_end();
    let event: Value = serde_json::from_str(data).expect("event json");
    assert_eq!(event["kind"], "test.event");
    assert_eq!(event["data"]["n"], 1);
}

// --- Cloudflare Access JWT -------------------------------------------------------------

const RSA_PRIVATE_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEAp1P8P1u7nIlxEPqzwhKt74yCzjc/gGclcdWUCZjLMv4C7GD5
9HMQe2lIlmmrcfAHzx7/8Huk1AGkBuHft6RxwWDzWTFSdtXvX0fYXS+6XtduEBK/
MIjCGClksJ7W+tPwfUPOC6ZV3+HmtnCemV+Wk3aXAJ7ukFSCJP/aRimGIPqdqWM7
4wwU+1HxwI5iE4FkbiageEmQ+KUYUvFmHrQGupGUUAo2qIQ/dc6Asx4Gf2pfzprO
Zmq2jqIwyX8POjwDBtBfS/giEAuqslVsS/jrjxBbxfbEv96hhzAipMlXkj/PRx3P
B9q+USV6a0lUcIDd6RHtgh14qJv1beA/oSG+RQIDAQABAoIBAGts3QZkQ2e1SZTI
D34qdebUQ+pWx/sMvZp+r0MWCGbdc00E2ZSaBtvkdQi0ILDOlITh9xkSmHjP8NnG
S9XfynSHZNQ/eRz4LmzyeDMjgDiBgJTrJDnpowrWEGHgKE7yoHQbgv4xtPI+WtuI
JBp9pvNXcIyifLDGwKM2a5Ed+ZHTqmtOFeLBt7DX7ZR4A1sC1YfPb5kGEbmeIwra
U0vXlP47mgf1OArtr8qBbTUsDdPgoz7pNbkgBlQe93y7HEjraLnQkH3irTzwMnJF
pofNqS0rfBaxTNJVqldwOOkVvUzuxD7jxNGFw2i+tWq1frTa9oc7wwqMPMBLedJA
8Zw6riUCgYEA1GQ6kkpw7rKACzjBPZhuahjJ4s79AzEdWFESeDmS4CPQJCvgpf+s
SKXvgjdfp9RQSXJv/X0svZH5XzZuOteK45mI6UlDIzlo5YyasvrfBwJi9Dgn/VjQ
g292ngn7DcJGlMVwO/UfBSomS9SshNdBH0b2ITGERcKBqXyFXXjOnncCgYEAya8f
B55v8qF71aAr9mKpl925trQ/Ma6iRI4xRjb7ug0GsFP3PDIEd4glrAGMsN5gz7R3
jF5cmTx9Ip7DKZpiTtW+/iIuMgdSAPjf8wSrB49eZCny2Zv2PpOWQDbom2M4lxH5
lQ+dU33VDxMnc/jP6uoDDq/4IzdXAwwtJeTPjCMCgYEAs6ZbzKXexGiD2foVqg4n
RuLU0V4XsP14Pt3Ea6D3VVO1mQLsMD0E8yY4YsKHzKPPjXCYvaeFkovIjPqzXl43
ArE5l2n6ue6zhYbay41b3Mft/3kIikj3hlVf1enHSyoLHYermWuK44l1fyrTCkIw
uU4Cnq0NnxwZJM1I2Xl3+50CgYBSdYofSFUHA6Uo25r92qryT5I9tAZeXsMzeluF
FLfpAqhocXwVHXIcGQsl/2AxdEpqwaNbPb1oXYXgIL80hE2LY/L53qm6hKmvghG2
P4NZzPFPzKLg+9Y7EYaN7KU/2tppUc0Ud9TgLQNubWtlDCaeKl1jpOi0JU0rDtBq
vNlqtwKBgBEREe5yB/l/JHgFoLltF/AfdeicDUvOD3HadSXrYHEcAZYnZHCqkVC7
4YToBcqMFkOL1LdrbWIeTJNjbHb26m7CfAW0EjqNBLr8HYNER6xzSfRbdpOo8F1v
o9vpARag6+z+VJQdTyaAnOAIgVUqE1s7/8AW36zpXm+Y878Mlil4
-----END RSA PRIVATE KEY-----";

const JWK_N: &str = "p1P8P1u7nIlxEPqzwhKt74yCzjc_gGclcdWUCZjLMv4C7GD59HMQe2lIlmmrcfAHzx7_8Huk1AGkBuHft6RxwWDzWTFSdtXvX0fYXS-6XtduEBK_MIjCGClksJ7W-tPwfUPOC6ZV3-HmtnCemV-Wk3aXAJ7ukFSCJP_aRimGIPqdqWM74wwU-1HxwI5iE4FkbiageEmQ-KUYUvFmHrQGupGUUAo2qIQ_dc6Asx4Gf2pfzprOZmq2jqIwyX8POjwDBtBfS_giEAuqslVsS_jrjxBbxfbEv96hhzAipMlXkj_PRx3PB9q-USV6a0lUcIDd6RHtgh14qJv1beA_oSG-RQ";

fn jwt_ctx() -> Ctx {
    let cf = CfAccess {
        aud: "aud-123".to_owned(),
        team: "team".to_owned(),
    };
    let mut config = config();
    config.cf_access = Some(cf.clone());
    let (_dir, mut ctx) = ctx(config);
    let set: JwkSet = serde_json::from_value(json!({"keys": [{
        "kty": "RSA",
        "kid": "test-kid",
        "use": "sig",
        "alg": "RS256",
        "n": JWK_N,
        "e": "AQAB"
    }]}))
    .expect("jwks");
    ctx.jwt = crate::jwt::Validator::fixed(&cf, set);
    ctx
}

fn access_token(audience: &str, expires_in: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    let claims = json!({
        "aud": audience,
        "iss": "https://team.cloudflareaccess.com",
        "exp": now + expires_in,
        "sub": "owner",
    });
    let mut header = JwtHeader::new(Algorithm::RS256);
    header.kid = Some("test-kid".to_owned());
    encode(
        &header,
        &claims,
        &EncodingKey::from_rsa_pem(RSA_PRIVATE_KEY.as_bytes()).expect("key"),
    )
    .expect("token")
}

fn tunnel_request(token: Option<&str>) -> Request<Body> {
    let mut req = with_header(
        request(Method::GET, "/api/admin/capabilities", REMOTE),
        "cf-connecting-ip",
        "198.51.100.7",
    );
    if let Some(token) = token {
        req = with_header(req, "cf-access-jwt-assertion", token);
    }
    with_header(req, "authorization", &format!("Bearer {ADMIN_KEY}"))
}

#[tokio::test]
async fn cf_access_jwt_gates_tunnel_requests() {
    let ctx = jwt_ctx();
    let router = build(ctx);

    let (status, _, _) = call(&router, tunnel_request(None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = call(
        &router,
        tunnel_request(Some(&access_token("other-aud", 600))),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = call(
        &router,
        tunnel_request(Some(&access_token("aud-123", -120))),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, body) =
        call(&router, tunnel_request(Some(&access_token("aud-123", 600)))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&body)["auth"], "bearer");
}

#[tokio::test]
async fn missing_access_jwt_does_not_burn_the_budget() {
    let router = build(jwt_ctx());

    // A tunneled request without the Access assertion presented no credential at all.
    for _ in 0..10 {
        let (status, _, _) = call(&router, tunnel_request(None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let (status, _, _) = call(&router, tunnel_request(Some(&access_token("aud-123", 600)))).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn invalid_access_jwt_still_counts_toward_the_budget() {
    let router = build(jwt_ctx());

    for _ in 0..5 {
        let (status, _, _) = call(
            &router,
            tunnel_request(Some(&access_token("other-aud", 600))),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let (status, headers, body) =
        call(&router, tunnel_request(Some(&access_token("aud-123", 600)))).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error_code(&body), "rate_limited");
    assert!(headers.contains_key(header::RETRY_AFTER));
}

fn tunnel_login(assertion: Option<&str>, body: &str) -> Request<Body> {
    let req = with_header(
        request(Method::POST, "/api/admin/session", REMOTE),
        "cf-connecting-ip",
        "198.51.100.7",
    );
    let req = match assertion {
        Some(token) => with_header(req, "cf-access-jwt-assertion", token),
        None => req,
    };
    with_json(req, body)
}

#[tokio::test]
async fn login_with_a_missing_access_assertion_does_not_burn_the_budget() {
    let router = build(jwt_ctx());
    let body = format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}");

    // The assertion was never presented, so this is not a guess at a credential.
    for _ in 0..10 {
        let (status, _, response) = call(&router, tunnel_login(None, &body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(error_code(&response), "invalid_admin_key");
    }

    let (status, _, _) = call(
        &router,
        tunnel_login(Some(&access_token("aud-123", 600)), &body),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn login_with_a_bad_access_assertion_counts_toward_the_budget() {
    let router = build(jwt_ctx());
    let body = format!("{{\"admin_key\":\"{ADMIN_KEY}\"}}");

    for _ in 0..5 {
        let (status, _, _) = call(
            &router,
            tunnel_login(Some(&access_token("other-aud", 600)), &body),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    let (status, headers, response) = call(
        &router,
        tunnel_login(Some(&access_token("aud-123", 600)), &body),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error_code(&response), "rate_limited");
    assert!(headers.contains_key(header::RETRY_AFTER));
}

#[tokio::test]
async fn direct_loopback_stays_free_with_cf_access_configured() {
    let router = build(jwt_ctx());
    let (status, _, body) = call(
        &router,
        request(Method::GET, "/api/admin/capabilities", LOOPBACK),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&body)["auth"], "loopback");
}

// --- store-backed routes ----------------------------------------------------------------

#[tokio::test]
async fn settings_roundtrip_through_the_store() {
    let (router, _dir, _) = router();

    let req = with_json(
        request(Method::PUT, "/api/admin/settings/theme", LOOPBACK),
        "{\"mode\":\"dark\"}",
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _, body) = call(
        &router,
        request(Method::GET, "/api/admin/settings/theme", LOOPBACK),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_body(&body), json!({"mode": "dark"}));

    let (status, _, body) = call(
        &router,
        request(Method::GET, "/api/admin/settings/missing", LOOPBACK),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error_code(&body), "not_found");
}

#[tokio::test]
async fn settings_reject_security_and_locked_keys() {
    let (router, _dir, _) = router();

    for key in [
        "ONEBRIDGE_ADMIN_KEY",
        "ONEBRIDGE_MASTER_KEY_FILE",
        "ONEBRIDGE_BROWSER_LOGIN",
        "ONEBRIDGE_PUBLIC_API",
        "ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT",
        "ONEBRIDGE_CF_ACCESS_AUD",
        "ONEBRIDGE_CF_ACCESS_TEAM",
        "ONEBRIDGE_HOST",
        "ONEBRIDGE_PORT",
        "ONEBRIDGE_HOME",
    ] {
        let req = with_json(
            request(Method::PUT, &format!("/api/admin/settings/{key}"), LOOPBACK),
            "{\"value\":true}",
        );
        let (status, _, body) = call(&router, req).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "PUT {key}");
        assert_eq!(error_code(&body), "setting_not_allowed", "PUT {key}");

        let (status, _, body) = call(
            &router,
            request(Method::GET, &format!("/api/admin/settings/{key}"), LOOPBACK),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "GET {key}");
        assert_eq!(error_code(&body), "setting_not_allowed", "GET {key}");
    }
}

#[tokio::test]
async fn api_keys_are_created_listed_and_revoked() {
    let (router, _dir, _) = router();

    let req = with_json(
        request(Method::POST, "/api/admin/keys", LOOPBACK),
        "{\"name\":\"ci\",\"scopes\":[{\"kind\":\"pool\"}]}",
    );
    let (status, _, body) = call(&router, req).await;
    assert_eq!(status, StatusCode::CREATED);
    let body = json_body(&body);
    let token = body["token"].as_str().expect("plaintext token");
    assert!(token.starts_with("ob_"), "{token}");
    let id = body["key"]["id"].as_str().expect("key id").to_owned();
    assert_eq!(body["key"]["name"], "ci");
    assert_eq!(body["key"]["scopes"], json!([{"kind": "pool"}]));

    let (status, _, body) = call(&router, request(Method::GET, "/api/admin/keys", LOOPBACK)).await;
    assert_eq!(status, StatusCode::OK);
    let keys = json_body(&body);
    assert_eq!(keys.as_array().expect("array").len(), 1);
    assert_eq!(keys[0]["id"], id);

    let (status, _, _) = call(
        &router,
        request(Method::DELETE, &format!("/api/admin/keys/{id}"), LOOPBACK),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _, body) = call(
        &router,
        request(Method::DELETE, &format!("/api/admin/keys/{id}"), LOOPBACK),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error_code(&body), "not_found");
}

#[tokio::test]
async fn api_key_creation_validates_name_and_scopes() {
    let (router, _dir, _) = router();

    for body in [
        "{\"name\":\"\",\"scopes\":[{\"kind\":\"pool\"}]}",
        "{\"name\":\"ci\",\"scopes\":[]}",
    ] {
        let req = with_json(request(Method::POST, "/api/admin/keys", LOOPBACK), body);
        let (status, _, response) = call(&router, req).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(error_code(&response), "invalid_request");
    }
}

#[tokio::test]
async fn events_are_persisted_by_the_bus() {
    let (_dir, ctx) = default_ctx();
    ctx.events.emit(Event {
        ts_ms: 11,
        level: Level::Warn,
        kind: "persisted.event".to_owned(),
        provider: Some("gemini".to_owned()),
        account_id: None,
        request_id: None,
        message: "kept".to_owned(),
        data: json!({}),
    });

    // `append_event` goes through the writer thread, so give it a moment.
    for _ in 0..100 {
        let found = ctx
            .store
            .recent_events(10)
            .expect("events")
            .iter()
            .any(|event| event.kind == "persisted.event");
        if found {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("event was not persisted");
}

#[tokio::test]
async fn serve_answers_then_stops_on_shutdown() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let addr = listener.local_addr().expect("addr");
    let (_dir, ctx) = default_ctx();
    let app = build(ctx);

    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(crate::serve(listener, app, async {
        let _ = stop_rx.await;
    }));

    let response = reqwest::get(format!("http://{addr}/health"))
        .await
        .expect("health request");
    assert_eq!(response.status(), 200);

    stop_tx.send(()).expect("shutdown signal");
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server stopped")
        .expect("join")
        .expect("serve result");
}

#[tokio::test]
async fn spoofed_cf_connecting_ip_cannot_dodge_the_rate_limit_off_tunnel() {
    let (router, _dir, _) = router(); // no Cloudflare Access: forwarded IPs are not trusted
    for i in 0..5u8 {
        let req = with_header(
            with_header(
                request(Method::GET, "/api/admin/capabilities", REMOTE),
                "authorization",
                "Bearer wrong",
            ),
            "cf-connecting-ip",
            &format!("198.51.100.{i}"),
        );
        let (status, _, _) = call(&router, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let req = with_header(
        with_header(
            request(Method::GET, "/api/admin/capabilities", REMOTE),
            "authorization",
            &format!("Bearer {ADMIN_KEY}"),
        ),
        "cf-connecting-ip",
        "198.51.100.99",
    );
    let (status, _, _) = call(&router, req).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[test]
fn account_status_events_publish_the_contract_payload() {
    let event = Event {
        ts_ms: 0,
        level: Level::Warn,
        kind: "account.status".to_string(),
        provider: Some("freepi".to_string()),
        account_id: Some(ob_core::AccountId("acc_1".to_string())),
        request_id: None,
        message: "account -> Expired".to_string(),
        data: json!({"from": "active", "to": "expired", "reason": "expired"}),
    };
    let payload = crate::surface::account_status_payload(&event);
    assert_eq!(payload["account_id"], "acc_1");
    assert_eq!(payload["provider"], "freepi");
    assert_eq!(payload["status"], "expired");
    assert_eq!(payload["status_reason"], "expired");
    assert_eq!(
        crate::surface::emitted_status(&event).expect("status").0,
        ob_core::AccountStatus::Expired
    );
}

#[test]
fn failing_ready_accounts_lower_provider_health() {
    let tally = |failing| crate::surface::ProviderTally {
        total: 2,
        ready: 2,
        managed: 2,
        disabled: 0,
        failing,
    };
    assert_eq!(tally(0).health(true), "healthy");
    assert_eq!(tally(1).health(true), "limited");
    assert_eq!(tally(2).health(true), "down");
}

fn wall_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64
}

/// Writes one successful gemini request per TTFT and waits for the log writer to store them.
fn log_ttfts(store: &Store, model: &str, ttfts: &[u32]) {
    let now = wall_ms();
    for (index, ttft) in ttfts.iter().enumerate() {
        assert!(store.log_request(ob_store::RequestLog {
            id: format!("{model}-{index}"),
            ts_ms: now - 1_000,
            model: model.to_string(),
            routed_model: Some(model.to_string()),
            provider: Some("gemini".to_string()),
            status: 200,
            ttft_ms: Some(*ttft),
            ..Default::default()
        }));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while store
        .request_stats_since(now - 60_000)
        .expect("stats")
        .iter()
        .filter(|row| row.model == model)
        .count()
        < ttfts.len()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "request rows were not written"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn p95_of(store: &Store, model: &str) -> Option<f64> {
    crate::auto::stats_from_store(store, wall_ms())
        .expect("stats")
        .into_iter()
        .find(|stat| stat.provider == "gemini" && stat.model == model)
        .expect("a stats row")
        .ttft_p95_ms
}

/// Live 2026-12-08: two carbon answers (4.4 s, 9.4 s) gave an ~18.7 s first-byte budget, and
/// the next normal, slower answer timed out on two accounts. A p95 from fewer than 20 samples
/// is not a measurement: it stays unset so the router keeps its 30 s default.
#[test]
fn a_ttft_p95_needs_twenty_samples() {
    let (_dir, store) = open_store();
    log_ttfts(&store, "few", &[4_400, 9_400]);
    assert_eq!(p95_of(&store, "few"), None, "two samples are not a p95");

    let many: Vec<u32> = (1..=20).map(|i| i * 1_000).collect();
    log_ttfts(&store, "many", &many);
    assert_eq!(p95_of(&store, "many"), Some(19_000.0));
}

#[tokio::test]
async fn the_catalog_sync_and_health_sweep_run_every_two_hours() {
    let (_dir, ctx) = default_ctx();
    let jobs = ctx.surface.jobs();
    let catalog = jobs
        .iter()
        .find(|job| job.name == "catalog_sync")
        .expect("catalog_sync job");
    assert_eq!(catalog.every, Duration::from_secs(2 * 60 * 60));
}
