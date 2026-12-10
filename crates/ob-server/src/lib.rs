//! The HTTP surface of OneBridge (PRD §6).
//!
//! M0 serves `/health`, `/readyz`, admin auth (admin key → session cookie), `/api/admin/stream`
//! (SSE of events), `/api/admin/capabilities`, `/api/admin/settings`, `/api/admin/keys`, and
//! the embedded dashboard at `/ui`. `/v1`, `/p/*` and `/mcp` arrive with the router (M1, M2).

use std::{
    any::Any,
    future::Future,
    io,
    net::SocketAddr,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::DefaultBodyLimit,
    http::{HeaderName, Request, StatusCode},
    middleware,
    response::Response,
    routing::{any, delete, get, post, put},
};
use ob_core::{Event, EventSink, Secret};
use ob_store::{AccountPatch, Store};
use tokio::{net::TcpListener, sync::broadcast};
use tower_http::{
    catch_panic::CatchPanicLayer,
    limit::RequestBodyLimitLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, RequestId, SetRequestIdLayer},
    trace::{DefaultOnFailure, DefaultOnResponse, TraceLayer},
};
use tracing::Level;

use crate::http_error::envelope;
use crate::surface::egress;

pub mod access;
mod admin;
mod auth;
pub mod auto;
pub mod bench;
pub mod doctor;
mod handlers;
pub mod health;
mod http_error;
mod jwt;
mod latency;
pub mod mcp;
pub mod media;
mod openai;
pub mod peers;
mod profile;
pub(crate) mod stable;
pub mod surface;
mod ui;
pub mod update;

const REQUEST_ID_HEADER: &str = "x-onebridge-request-id";
const DEFAULT_BODY_LIMIT: usize = 8 * 1024 * 1024;

/// Cloudflare Access settings for validating `Cf-Access-Jwt-Assertion` (PRD §8).
#[derive(Clone, Debug)]
pub struct CfAccess {
    pub aud: String,
    /// Team name: keys come from `https://<team>.cloudflareaccess.com/cdn-cgi/access/certs`.
    pub team: String,
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub bind: SocketAddr,
    pub admin_key: Option<Secret>,
    pub cf_access: Option<CfAccess>,
    /// Max request body (8 MiB).
    pub body_limit: usize,
    /// True on an instance with a display that can open a browser window (the Mac).
    pub browser_login: bool,
    /// Short label for this host in the dashboard ("mac", "bbserver"), from
    /// `ONEBRIDGE_HOST_NAME` or the OS hostname (PRD §5.6.3).
    pub host_name: String,
    /// `ONEBRIDGE_PUBLIC_API`: `/v1` and `/p/{provider}/v1` also answer requests that came
    /// through the Cloudflare tunnel (API key required; `/mcp` stays loopback-only).
    pub public_api: bool,
}

/// `ONEBRIDGE_HOST_NAME`, else the short OS hostname.
pub fn host_name() -> String {
    let label = std::env::var("ONEBRIDGE_HOST_NAME")
        .ok()
        .or_else(hostname_command)
        .unwrap_or_else(|| "this host".to_string());
    short_host(&label)
}

fn hostname_command() -> Option<String> {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
}

/// A short label: trimmed, without the domain part.
fn short_host(raw: &str) -> String {
    let short = raw.trim().split('.').next().unwrap_or("").trim();
    if short.is_empty() {
        "this host".to_string()
    } else {
        short.to_string()
    }
}

/// Resolves a provider's health for `provider.health` events. The surface installs one so the
/// events use the same rule as `GET /api/admin/providers`; a bare bus has none and falls back
/// to the stored accounts.
pub trait HealthSource: Send + Sync {
    fn health(&self, provider: &str) -> Option<&'static str>;
}

/// In-process event bus: every event goes to SSE subscribers and to the store.
/// `emit` never blocks; slow SSE subscribers lose old events, not the server.
#[derive(Clone)]
pub struct EventBus {
    store: Store,
    tx: broadcast::Sender<Event>,
    /// Providers that serve without an account row (the free lane), so `provider.health`
    /// counts their shared account instead of calling them idle.
    shared: Arc<std::sync::RwLock<std::collections::HashSet<String>>>,
    /// The surface's readiness rule, installed once it exists.
    health: Arc<std::sync::RwLock<Option<Arc<dyn HealthSource>>>>,
}

impl EventBus {
    pub fn new(store: Store, capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self {
            store,
            tx,
            shared: Arc::new(std::sync::RwLock::new(std::collections::HashSet::new())),
            health: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    pub fn mark_shared(&self, provider: &str) {
        self.shared
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .insert(provider.to_string());
    }

    pub fn set_health_source(&self, source: Arc<dyn HealthSource>) {
        *self
            .health
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Some(source);
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.tx.subscribe()
    }

    /// Publishes an event to SSE subscribers without writing an `events` row. The request log
    /// already stores the row; the dashboard's live tail must see it without a second row.
    pub fn publish(&self, event: Event) {
        let _ = self.tx.send(event);
    }
}

impl EventSink for EventBus {
    fn emit(&self, event: Event) {
        // A router status change is persisted before it is published, so the dashboard and
        // the next account snapshot agree with what the router decided (PRD §5.9).
        let mut status_change = false;
        if event.kind == "account.status"
            && let Some(id) = &event.account_id
            && let Some((status, reason)) = surface::emitted_status(&event)
        {
            let patch = AccountPatch {
                status: Some((status, reason)),
                ..AccountPatch::default()
            };
            if let Err(error) = self.store.update_account(id, patch) {
                tracing::warn!(error = %error, "persisting account status failed");
            }
            status_change = true;
        }
        // An account that starts or stops failing changes the provider's health without
        // changing its status; both answer with the same `provider.health` event.
        if (status_change || event.kind == "account.failing")
            && let Some(provider) = &event.provider
        {
            let shared = self
                .shared
                .read()
                .unwrap_or_else(|error| error.into_inner());
            let health = self
                .health
                .read()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()
                .and_then(|source| source.health(provider))
                .unwrap_or_else(|| surface::stored_provider_health(&self.store, &shared, provider));
            let health_event = Event {
                ts_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_millis() as i64)
                    .unwrap_or(0),
                level: tracing_level(health),
                kind: "provider.health".to_string(),
                provider: Some(provider.clone()),
                account_id: None,
                request_id: None,
                message: format!("provider {provider} is {health}"),
                data: serde_json::json!({"id": provider, "health": health}),
            };
            let _ = self.store.append_event(health_event.clone());
            let _ = self.tx.send(health_event);
        }
        // `append_event` is fire-and-forget by contract; its result only says whether the row
        // fit the writer queue, never whether the live subscribers got it.
        let _ = self.store.append_event(event.clone());
        // `Err` means nobody is subscribed right now, which is normal.
        let _ = self.tx.send(event);
    }
}

fn tracing_level(health: &str) -> ob_core::Level {
    if health == "down" {
        ob_core::Level::Warn
    } else {
        ob_core::Level::Info
    }
}

/// Everything handlers need. Built once by the `onebridge` binary.
#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub events: EventBus,
    pub config: Arc<ServerConfig>,
    /// Flipped to true by the binary once the DB is open and the router is built.
    pub ready: Arc<std::sync::atomic::AtomicBool>,
    /// Providers, router and admin operations (PRD §5.8).
    pub surface: surface::Surface,
}

/// Internal router state, assembled once from [`AppState`].
#[derive(Clone)]
pub(crate) struct Ctx {
    pub(crate) store: Store,
    pub(crate) events: EventBus,
    pub(crate) config: Arc<ServerConfig>,
    pub(crate) ready: Arc<AtomicBool>,
    pub(crate) sessions: auth::Sessions,
    pub(crate) limiter: auth::RateLimiter,
    pub(crate) jwt: jwt::Validator,
    pub(crate) surface: surface::Surface,
    pub(crate) started: std::time::Instant,
    /// The dashboard self-update; `None` answers `/api/admin/update` with 404.
    pub(crate) updater: Option<Arc<update::Updater>>,
}

impl Ctx {
    #[cfg(test)]
    pub(crate) fn for_test(config: ServerConfig, store: Store, surface: surface::Surface) -> Self {
        let jwt = jwt::Validator::new(config.cf_access.as_ref());
        Self {
            events: EventBus::new(store.clone(), 64),
            store,
            ready: Arc::new(AtomicBool::new(true)),
            config: Arc::new(config),
            sessions: auth::Sessions::new(),
            limiter: auth::RateLimiter::new(),
            jwt,
            surface,
            started: std::time::Instant::now(),
            updater: None,
        }
    }
}

/// Builds the axum app with all middleware (request id, body limit, panic catch, auth).
pub fn app(state: AppState) -> Router {
    build(ctx(state, None))
}

/// [`app`] with the dashboard self-update (`/api/admin/update`) wired to `updater`.
pub fn app_with_updater(state: AppState, updater: Arc<update::Updater>) -> Router {
    build(ctx(state, Some(updater)))
}

fn ctx(state: AppState, updater: Option<Arc<update::Updater>>) -> Ctx {
    let config = state.config;
    Ctx {
        store: state.store,
        events: state.events,
        ready: state.ready,
        jwt: jwt::Validator::new(config.cf_access.as_ref()),
        config,
        sessions: auth::Sessions::new(),
        limiter: auth::RateLimiter::new(),
        surface: state.surface,
        started: std::time::Instant::now(),
        updater,
    }
}

fn build(ctx: Ctx) -> Router {
    let admin_private = Router::new()
        .route("/api/admin/capabilities", get(handlers::capabilities))
        .route(
            "/api/admin/egress/routes",
            get(egress::list_routes).post(egress::create_route),
        )
        .route(
            "/api/admin/egress/routes/{id}",
            axum::routing::patch(egress::patch_route).delete(egress::delete_route),
        )
        .route(
            "/api/admin/egress/routes/{id}/test",
            post(egress::test_route),
        )
        .route(
            "/api/admin/egress/assignments",
            get(egress::list_assignments),
        )
        .route(
            "/api/admin/egress/assignments/{provider}",
            put(egress::put_assignment),
        )
        .route("/api/admin/egress/tunnels", get(egress::list_tunnels))
        .route("/api/admin/egress/tunnels/{id}", put(egress::put_tunnel))
        .route(
            "/api/admin/settings/{key}",
            get(handlers::get_setting).put(handlers::put_setting),
        )
        .route(
            "/api/admin/keys",
            get(handlers::list_keys).post(handlers::create_key),
        )
        .route(
            "/api/admin/keys/{id}",
            delete(handlers::revoke_key).patch(handlers::patch_key),
        )
        .route("/api/admin/keys/{id}/rotate", post(handlers::rotate_key))
        .route("/api/admin/stream", get(handlers::stream))
        .route(
            "/api/admin/providers",
            get(admin::list_providers).post(admin::add_provider),
        )
        .route("/api/admin/providers/merge", post(admin::merge_providers))
        .route(
            "/api/admin/providers/{id}",
            get(admin::get_provider)
                .patch(admin::patch_provider)
                .delete(admin::delete_provider),
        )
        .route(
            "/api/admin/providers/test-connection",
            post(admin::test_connection),
        )
        .route("/api/admin/providers/{id}/test", post(admin::test_provider))
        .route(
            "/api/admin/providers/{id}/avatar",
            get(admin::get_avatar)
                .put(admin::put_avatar)
                .delete(admin::delete_avatar),
        )
        .route("/api/admin/test-all", post(admin::test_all))
        .route(
            "/api/admin/accounts",
            get(admin::list_accounts).post(admin::add_account),
        )
        .route("/api/admin/accounts/import", post(admin::import_account))
        .route(
            "/api/admin/accounts/{id}",
            axum::routing::patch(admin::patch_account).delete(admin::delete_account),
        )
        .route("/api/admin/accounts/{id}/probe", post(admin::probe_account))
        .route(
            "/api/admin/accounts/{id}/rotate",
            post(admin::rotate_account),
        )
        .route(
            "/api/admin/accounts/{id}/reset-session",
            post(admin::reset_session),
        )
        .route("/api/admin/login/start", post(admin::login_start))
        .route(
            "/api/admin/login/{id}",
            get(admin::login_status).delete(admin::login_cancel),
        )
        .route(
            "/api/admin/login/{id}/complete",
            post(admin::login_complete),
        )
        .route("/api/admin/models", get(admin::list_models))
        .route("/api/admin/models/sync", post(admin::sync_models))
        .route("/api/admin/models/remove", post(admin::remove_models))
        .route("/api/admin/models/restore", post(admin::restore_models))
        .route(
            "/api/admin/models/remove-gone",
            post(admin::remove_gone_models),
        )
        .route(
            "/api/admin/models/{provider}/{model_id}",
            axum::routing::patch(admin::patch_model).delete(admin::remove_model),
        )
        .route(
            "/api/admin/models/{provider}/{model_id}/restore",
            post(admin::restore_model),
        )
        .route(
            "/api/admin/models/{provider}/{model_id}/override",
            axum::routing::delete(admin::delete_model_override),
        )
        .route("/api/admin/models/test", post(admin::test_model))
        .route("/api/admin/requests", get(admin::list_requests))
        .route("/api/admin/requests/facets", get(admin::request_facets))
        .route("/api/admin/requests/{id}", get(admin::request_detail))
        .route("/api/admin/usage", get(admin::usage))
        .route("/api/admin/stats/latency", get(admin::latency))
        .route("/api/admin/overview", get(admin::overview))
        .route("/api/admin/doctor", post(admin::doctor))
        .route("/api/admin/combos", get(admin::list_combos))
        .route(
            "/api/admin/combos/{name}",
            put(admin::put_combo).delete(admin::delete_combo),
        )
        .route(
            "/api/admin/routing/policy",
            get(admin::routing_policy).put(admin::put_routing_policy),
        )
        .route(
            "/api/admin/aliases",
            get(admin::list_aliases).post(admin::create_alias),
        )
        .route("/api/admin/aliases/{id}", delete(admin::delete_alias))
        .route(
            "/api/admin/system-prompts",
            get(admin::list_prompts).post(admin::create_prompt),
        )
        .route(
            "/api/admin/system-prompts/{id}",
            put(admin::update_prompt).delete(admin::delete_prompt),
        )
        .route("/api/admin/system", get(admin::system_info))
        .route(
            "/api/admin/update",
            get(update::get_status).post(update::post_install),
        )
        .route("/api/admin/import/sources", get(admin::import_sources))
        .route("/api/admin/import", post(admin::run_import))
        .route(
            "/api/admin/peers",
            get(admin::list_peers).post(admin::create_peer),
        )
        .route("/api/admin/peers/{id}", delete(admin::delete_peer))
        .route("/api/admin/peers/{id}/test", post(admin::test_peer))
        .route("/api/admin/peers/{id}/{*rest}", any(peers::proxy))
        .route("/api/admin/auto-profiles", get(auto::list))
        .route(
            "/api/admin/auto-profiles/{name}",
            put(auto::put).delete(auto::delete),
        )
        .route("/api/admin/bench", get(bench::list))
        .route("/api/admin/bench/run", post(bench::run))
        .route("/api/admin/telegram/test", post(admin::telegram_test))
        .route(
            "/api/admin/settings/telegram/test",
            post(admin::telegram_test),
        )
        .route_layer(middleware::from_fn_with_state(
            ctx.clone(),
            auth::require_admin,
        ));

    let admin_public = Router::new().route(
        "/api/admin/session",
        post(handlers::login).delete(handlers::logout),
    );

    let admin = admin_private
        .merge(admin_public)
        // CSRF and content-type checks run before auth: they are cheap rejections, not
        // credential attempts, so they never count against the rate limit.
        .layer(middleware::from_fn(auth::guard));

    // The OpenAI surface (PRD §6). `/v1` accepts `<provider>/<model>`; `/p/<provider>/v1`
    // keeps the bare upstream id as 9router sends it.
    let v1 = Router::new()
        .route("/v1/models", get(openai::list_models))
        .route("/v1/chat/completions", post(openai::chat))
        .route("/v1/responses", post(openai::responses))
        .route("/v1/images/generations", post(openai::images))
        .route("/v1/videos/generations", post(openai::videos))
        .route("/v1/media/{id}", get(openai::media))
        .route("/p/{provider}/v1/models", get(openai::provider_models))
        .route(
            "/p/{provider}/v1/chat/completions",
            post(openai::provider_chat),
        )
        .layer(middleware::from_fn(auth::guard));

    let routes = Router::new()
        .route("/health", get(handlers::health))
        .route("/readyz", get(handlers::readyz))
        .route("/ui", get(ui::serve))
        .route("/ui/", get(ui::serve))
        .route("/ui/{*path}", get(ui::serve))
        .merge(v1)
        .route("/v1/{*rest}", any(handlers::not_found))
        .route("/p/{provider}/{*rest}", any(handlers::not_found))
        .route("/mcp", any(mcp::handle))
        .fallback(handlers::not_found)
        .merge(admin)
        .with_state(ctx.clone());

    finish(routes, &ctx)
}

/// Applies the shared middleware stack to a stateless router.
fn finish(routes: Router, ctx: &Ctx) -> Router {
    let limit = match ctx.config.body_limit {
        0 => DEFAULT_BODY_LIMIT,
        n => n,
    };
    routes
        // `Json` reads `DefaultBodyLimit`, not the tower body limit; both must use the
        // configured size or a valid 2–8 MiB body is refused by the extractor.
        .layer(DefaultBodyLimit::max(limit))
        .layer(RequestBodyLimitLayer::new(limit))
        // The tower layer answers 413 as plain text; admin clients parse the envelope.
        .layer(middleware::from_fn(body_limit_envelope))
        .layer(CatchPanicLayer::custom(panic_response))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(make_span)
                .on_response(DefaultOnResponse::new().level(Level::INFO))
                .on_failure(DefaultOnFailure::new().level(Level::ERROR)),
        )
        .layer(PropagateRequestIdLayer::new(request_id_header()))
        .layer(SetRequestIdLayer::new(request_id_header(), MakeRequestUuid))
}

fn request_id_header() -> HeaderName {
    HeaderName::from_static(REQUEST_ID_HEADER)
}

/// The body-limit layer rejects with an empty plain-text 413; `/api/admin/*` answers with the
/// OpenAI envelope like every other route (PRD §6).
async fn body_limit_envelope(req: Request<Body>, next: middleware::Next) -> Response {
    let path = req.uri().path();
    let envelope_route =
        path.starts_with("/api/admin/") || path.starts_with("/v1") || path.starts_with("/p/");
    let response = next.run(req).await;
    if envelope_route && response.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return envelope(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request body too large",
            "invalid_request_error",
            "payload_too_large",
        );
    }
    response
}

fn make_span(req: &Request<Body>) -> tracing::Span {
    let id = req
        .extensions()
        .get::<RequestId>()
        .map(|id| id.header_value().to_str().unwrap_or_default().to_owned())
        .unwrap_or_default();
    tracing::info_span!(
        "request",
        request_id = %id,
        method = %req.method(),
        path = %req.uri().path(),
    )
}

fn panic_response(err: Box<dyn Any + Send + 'static>) -> Response {
    let message = panic_message(err.as_ref());
    tracing::error!(panic = %message, "request handler panicked");
    // The panic text may contain internals; it goes to the log, not to the client.
    envelope(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal server error",
        "server_error",
        "internal_error",
    )
}

fn panic_message(err: &(dyn Any + Send)) -> &str {
    if let Some(s) = err.downcast_ref::<&str>() {
        s
    } else if let Some(s) = err.downcast_ref::<String>() {
        s.as_str()
    } else {
        "non-string panic payload"
    }
}

/// Serves `app` until `shutdown` resolves, then lets running streams finish for up to 30 s.
pub async fn serve(
    listener: TcpListener,
    app: axum::Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let mut server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = stop_rx.await;
        })
        .await
    });

    shutdown.await;
    let _ = stop_tx.send(());

    match tokio::time::timeout(Duration::from_secs(30), &mut server).await {
        Ok(Ok(result)) => result,
        Ok(Err(join_error)) => Err(io::Error::other(join_error)),
        Err(_) => {
            // Streams did not finish inside the drain window; drop them (PRD §5.12).
            server.abort();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;
