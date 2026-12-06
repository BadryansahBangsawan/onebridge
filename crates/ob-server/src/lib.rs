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
    routing::{any, delete, get, post},
};
use ob_core::{Event, EventSink, Secret};
use ob_store::Store;
use tokio::{net::TcpListener, sync::broadcast};
use tower_http::{
    catch_panic::CatchPanicLayer,
    limit::RequestBodyLimitLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, RequestId, SetRequestIdLayer},
    trace::{DefaultOnFailure, DefaultOnResponse, TraceLayer},
};
use tracing::Level;

use crate::http_error::envelope;

mod auth;
mod handlers;
mod http_error;
mod jwt;
mod ui;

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
}

/// In-process event bus: every event goes to SSE subscribers and to the store.
/// `emit` never blocks; slow SSE subscribers lose old events, not the server.
#[derive(Clone)]
pub struct EventBus {
    store: Store,
    tx: broadcast::Sender<Event>,
}

impl EventBus {
    pub fn new(store: Store, capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self { store, tx }
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.tx.subscribe()
    }
}

impl EventSink for EventBus {
    fn emit(&self, event: Event) {
        // `append_event` is fire-and-forget by contract; its result only says whether the row
        // fit the writer queue, never whether the live subscribers got it.
        let _ = self.store.append_event(event.clone());
        // `Err` means nobody is subscribed right now, which is normal.
        let _ = self.tx.send(event);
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
}

impl Ctx {
    #[cfg(test)]
    pub(crate) fn for_test(config: ServerConfig, store: Store) -> Self {
        let jwt = jwt::Validator::new(config.cf_access.as_ref());
        Self {
            events: EventBus::new(store.clone(), 64),
            store,
            ready: Arc::new(AtomicBool::new(true)),
            config: Arc::new(config),
            sessions: auth::Sessions::new(),
            limiter: auth::RateLimiter::new(),
            jwt,
        }
    }
}

/// Builds the axum app with all middleware (request id, body limit, panic catch, auth).
pub fn app(state: AppState) -> Router {
    let config = state.config;
    let ctx = Ctx {
        store: state.store,
        events: state.events,
        ready: state.ready,
        jwt: jwt::Validator::new(config.cf_access.as_ref()),
        config,
        sessions: auth::Sessions::new(),
        limiter: auth::RateLimiter::new(),
    };
    build(ctx)
}

fn build(ctx: Ctx) -> Router {
    let admin_private = Router::new()
        .route("/api/admin/capabilities", get(handlers::capabilities))
        .route(
            "/api/admin/settings/{key}",
            get(handlers::get_setting).put(handlers::put_setting),
        )
        .route(
            "/api/admin/keys",
            get(handlers::list_keys).post(handlers::create_key),
        )
        .route("/api/admin/keys/{id}", delete(handlers::revoke_key))
        .route("/api/admin/stream", get(handlers::stream))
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

    let routes = Router::new()
        .route("/health", get(handlers::health))
        .route("/readyz", get(handlers::readyz))
        .route("/ui", get(ui::serve))
        .route("/ui/", get(ui::serve))
        .route("/ui/{*path}", get(ui::serve))
        .route("/v1/{*rest}", any(handlers::not_found))
        .route("/p/{*rest}", any(handlers::not_found))
        .route("/mcp", any(handlers::not_found))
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
    let admin = req.uri().path().starts_with("/api/admin/");
    let response = next.run(req).await;
    if admin && response.status() == StatusCode::PAYLOAD_TOO_LARGE {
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
