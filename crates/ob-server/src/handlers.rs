//! Route handlers for the M0 surface (PRD §6): health, admin session, capabilities,
//! settings, keys and the event stream.

use std::{convert::Infallible, time::Duration};

use axum::{
    Json,
    body::Body,
    extract::{Extension, FromRequest, Path, State},
    http::{HeaderMap, Request, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
};
use futures::StreamExt;
use ob_store::{ApiKey, Scope, StoreError};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio_stream::wrappers::BroadcastStream;

use crate::{
    Ctx,
    auth::{self, AuthMethod},
    http_error::envelope,
};

/// `Json` whose rejections use the OpenAI envelope. Axum's default is plain text, and the
/// dashboard reads `error.code` (PRD §6).
pub(crate) struct AdminJson<T>(pub(crate) T);

impl<T, S> FromRequest<S> for AdminJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request(req: Request<Body>, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(json_rejection(rejection.status())),
        }
    }
}

fn json_rejection(status: StatusCode) -> Response {
    match status {
        StatusCode::PAYLOAD_TOO_LARGE => envelope(
            status,
            "request body too large",
            "invalid_request_error",
            "payload_too_large",
        ),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => envelope(
            status,
            "request body must be application/json",
            "invalid_request_error",
            "unsupported_content_type",
        ),
        _ => envelope(
            StatusCode::BAD_REQUEST,
            "invalid JSON request body",
            "invalid_request_error",
            "invalid_request",
        ),
    }
}

pub(crate) async fn health() -> impl IntoResponse {
    Json(json!({"status": "ok"}))
}

pub(crate) async fn readyz(State(ctx): State<Ctx>) -> Response {
    if ctx.ready.load(std::sync::atomic::Ordering::Relaxed) {
        Json(json!({"status": "ready"})).into_response()
    } else {
        envelope(
            StatusCode::SERVICE_UNAVAILABLE,
            "not ready",
            "server_error",
            "not_ready",
        )
    }
}

/// The endpoint a client should use: the tunnel hostname when `ONEBRIDGE_PUBLIC_API` serves
/// `/v1` there and the dashboard was reached through it, else the bind address.
fn api_base(ctx: &Ctx, headers: &HeaderMap) -> String {
    let public_host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|host| {
            !host.is_empty()
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
        });
    match public_host {
        Some(host) if ctx.config.public_api && auth::has_tunnel_header(headers) => {
            format!("https://{host}/v1")
        }
        _ => format!("http://{}/v1", ctx.config.bind),
    }
}

pub(crate) async fn capabilities(
    State(ctx): State<Ctx>,
    Extension(method): Extension<AuthMethod>,
    headers: HeaderMap,
) -> Response {
    // A window can only be opened on the host itself; a request through the Cloudflare
    // tunnel is remote even when it reaches the Mac (PRD §5.6.3).
    let allow_browser = ctx.config.browser_login && !auth::has_tunnel_header(&headers);
    Json(json!({
        "browser_login": allow_browser,
        "host_name": ctx.config.host_name,
        "version": env!("CARGO_PKG_VERSION"),
        "auth": method.as_str(),
        "api_base": api_base(&ctx, &headers),
        "login_providers": ctx.surface.login_providers(allow_browser),
    }))
    .into_response()
}

pub(crate) async fn not_found() -> Response {
    not_found_response()
}

fn not_found_response() -> Response {
    envelope(
        StatusCode::NOT_FOUND,
        "unknown route",
        "invalid_request_error",
        "not_found",
    )
}

// --- session ------------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct LoginBody {
    #[serde(default)]
    admin_key: Option<String>,
}

pub(crate) async fn login(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    headers: HeaderMap,
    AdminJson(body): AdminJson<LoginBody>,
) -> Response {
    // Direct loopback is already trusted, so the limiter never applies to it; otherwise
    // remote tunnel failures could lock the owner out of the login route (see
    // `auth::require_admin`).
    let loopback = auth::is_direct_loopback(peer, &headers);
    let ip = auth::client_ip(peer, &headers, ctx.config.cf_access.is_some());
    if !loopback && let Some(wait) = ctx.limiter.blocked_for(ip) {
        return crate::http_error::too_many(wait);
    }

    let token = body.admin_key.as_deref().or_else(|| auth::bearer(&headers));
    let key_ok = token.is_some_and(|token| auth::admin_key_matches(&ctx.config, token));

    // Tunnel traffic must present a valid Access assertion before the key is even looked at.
    // Only a presented and wrong credential counts against the budget (PRD §8): a missing
    // assertion, an empty key or no key at all is not a guess at the secret.
    let tunnel = auth::tunnel_check(&ctx, &headers).await;
    if !matches!(tunnel, auth::TunnelCheck::Ok) || !key_ok {
        let wrong_key = token.is_some_and(|token| !token.is_empty()) && !key_ok;
        if !loopback && (wrong_key || matches!(tunnel, auth::TunnelCheck::Invalid)) {
            ctx.limiter.record_failure(ip);
        }
        return crate::http_error::invalid_admin_key();
    }

    let id = ctx.sessions.issue();
    let secure = !auth::is_direct_loopback(peer, &headers);
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, auth::session_cookie(&id, secure));
    response
}

pub(crate) async fn logout(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    headers: HeaderMap,
) -> Response {
    if let Some(id) = auth::session_id(&headers) {
        ctx.sessions.revoke(id);
    }
    let secure = !auth::is_direct_loopback(peer, &headers);
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, auth::clear_cookie(secure));
    response
}

// --- settings -----------------------------------------------------------------------------

/// Environment settings that control security or where the process listens/reads. The generic
/// key/value route has no typed schema yet, so it must never write these in plaintext or let
/// a client flip a fail-closed flag (PRD §5.11, §5.12, §8).
const LOCKED_SETTING_PREFIXES: [&str; 9] = [
    "ONEBRIDGE_ADMIN_KEY",
    "ONEBRIDGE_MASTER_KEY_FILE",
    "ONEBRIDGE_BROWSER_LOGIN",
    "ONEBRIDGE_PUBLIC_API",
    "ONEBRIDGE_ANTIGRAVITY_ALLOW_DIRECT",
    "ONEBRIDGE_CF_ACCESS_",
    "ONEBRIDGE_HOST",
    "ONEBRIDGE_PORT",
    "ONEBRIDGE_HOME",
];

fn check_setting_key(key: &str) -> Result<(), Response> {
    let upper = key.to_ascii_uppercase();
    if LOCKED_SETTING_PREFIXES
        .iter()
        .any(|prefix| upper.starts_with(prefix))
    {
        return Err(envelope(
            StatusCode::BAD_REQUEST,
            "this setting cannot be read or changed through the API",
            "invalid_request_error",
            "setting_not_allowed",
        ));
    }
    Ok(())
}

pub(crate) async fn get_setting(
    State(ctx): State<Ctx>,
    Path(key): Path<String>,
) -> Result<Response, Response> {
    check_setting_key(&key)?;
    if let Some(section) = ctx.surface.settings_section(&key) {
        let value = section.map_err(api_error_response)?;
        return Ok(Json(value).into_response());
    }
    match ctx.store.setting(&key) {
        Ok(Some(value)) => Ok(Json(value).into_response()),
        Ok(None) => Err(not_found_response()),
        Err(error) => Err(store_error(error)),
    }
}

pub(crate) async fn put_setting(
    State(ctx): State<Ctx>,
    Path(key): Path<String>,
    AdminJson(value): AdminJson<Value>,
) -> Result<Response, Response> {
    check_setting_key(&key)?;
    if let Some(section) = ctx.surface.put_settings_section(&key, value.clone()) {
        section.map_err(api_error_response)?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    ctx.store.set_setting(&key, &value).map_err(store_error)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn api_error_response(error: crate::surface::ApiError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    envelope(status, &error.message, "invalid_request_error", &error.code)
}

// --- API keys -----------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct KeyBody {
    name: String,
    #[serde(default)]
    scopes: Vec<Scope>,
    #[serde(default)]
    allowed_models: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeyPatch {
    allowed_models: Vec<String>,
}

fn invalid_models(message: String) -> Response {
    envelope(
        StatusCode::BAD_REQUEST,
        &message,
        "invalid_request_error",
        "invalid_allowed_models",
    )
}

pub(crate) async fn list_keys(State(ctx): State<Ctx>) -> Result<Json<Vec<ApiKey>>, Response> {
    ctx.store.list_api_keys().map(Json).map_err(store_error)
}

/// `group:` and `account:` without a target would authorise nothing (or everything, depending
/// on the matcher), so reject them like `serve::parse_scope` does.
fn scope_ref_present(scope: &Scope) -> bool {
    match scope {
        Scope::Group(group) => !group.trim().is_empty(),
        Scope::Account(account) => !account.0.trim().is_empty(),
        _ => true,
    }
}

pub(crate) async fn create_key(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<KeyBody>,
) -> Result<Response, Response> {
    if body.name.trim().is_empty() || body.scopes.is_empty() {
        return Err(envelope(
            StatusCode::BAD_REQUEST,
            "name and scopes are required",
            "invalid_request_error",
            "invalid_request",
        ));
    }
    if !body.scopes.iter().all(scope_ref_present) {
        return Err(envelope(
            StatusCode::BAD_REQUEST,
            "group and account scopes need a non-empty ref",
            "invalid_request_error",
            "invalid_request",
        ));
    }
    let allowed_models = crate::access::normalize(body.allowed_models).map_err(invalid_models)?;
    let (key, token) = &ctx
        .store
        .create_api_key_with_models(body.name.trim(), body.scopes, allowed_models)
        .map_err(store_error)?;
    // The plaintext token leaves the process exactly once, in this response.
    let token = token
        .expose_str()
        .map(str::to_owned)
        .ok_or_else(|| store_error(StoreError::Seal))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"key": key, "token": token})),
    )
        .into_response())
}

pub(crate) async fn rotate_key(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let (key, token) = ctx.store.rotate_api_key(&id).map_err(store_error)?;
    let token = token
        .expose_str()
        .ok_or_else(|| store_error(StoreError::Seal))?;
    Ok(Json(json!({"key": key, "token": token})))
}

/// Replaces a key's model list (spec `key-model-access.md`); `[]` allows every model again.
pub(crate) async fn patch_key(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    AdminJson(body): AdminJson<KeyPatch>,
) -> Result<Json<ApiKey>, Response> {
    let allowed_models = crate::access::normalize(body.allowed_models).map_err(invalid_models)?;
    ctx.store
        .set_api_key_models(&id, allowed_models)
        .map(Json)
        .map_err(store_error)
}

pub(crate) async fn revoke_key(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
) -> Result<Response, Response> {
    ctx.store.revoke_api_key(&id).map_err(store_error)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// --- event stream -------------------------------------------------------------------------

pub(crate) async fn stream(
    State(ctx): State<Ctx>,
) -> Sse<impl futures::Stream<Item = Result<SseEvent, Infallible>>> {
    let stream = BroadcastStream::new(ctx.events.subscribe())
        .filter_map(|item| async move {
            match item {
                Ok(event) => Some(sse_events(&event)),
                // A lagging subscriber loses old events, never the server (PRD §7).
                Err(_) => None,
            }
        })
        .flat_map(futures::stream::iter)
        .map(Ok);
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}

/// Every event is published twice: the M0 `event` envelope the existing dashboard reads, and
/// the named event (`account.status`, `catalog.changed`, …) the M1 dashboard listens for.
fn sse_events(event: &ob_core::Event) -> Vec<SseEvent> {
    let mut out = Vec::with_capacity(2);
    if let Ok(data) = serde_json::to_string(event) {
        out.push(SseEvent::default().event("event").data(data));
    }
    let payload = if event.kind == "account.status" {
        crate::surface::account_status_payload(event)
    } else {
        event.data.clone()
    };
    if let Ok(data) = serde_json::to_string(&payload) {
        out.push(SseEvent::default().event(event.kind.clone()).data(data));
    }
    out
}

// --- helpers ------------------------------------------------------------------------------

fn store_error(error: StoreError) -> Response {
    match error {
        StoreError::NotFound(what) => envelope(
            StatusCode::NOT_FOUND,
            &format!("not found: {what}"),
            "invalid_request_error",
            "not_found",
        ),
        other => {
            tracing::error!(error = %other, "store request failed");
            envelope(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal server error",
                "server_error",
                "internal_error",
            )
        }
    }
}
