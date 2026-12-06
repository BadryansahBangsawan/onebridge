//! The HTTP surface of OneBridge (PRD §6).
//!
//! M0 serves `/health`, `/readyz`, admin auth (admin key → session cookie), `/api/admin/stream`
//! (SSE of events), `/api/admin/capabilities`, `/api/admin/settings`, `/api/admin/keys`, and
//! the embedded dashboard at `/ui`. `/v1`, `/p/*` and `/mcp` arrive with the router (M1, M2).

use std::{net::SocketAddr, sync::Arc};

use ob_core::{Event, EventSink, Secret};
use ob_store::Store;
use tokio::net::TcpListener;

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
    _inner: Arc<()>,
}

impl EventBus {
    pub fn new(store: Store, capacity: usize) -> Self {
        let _ = (store, capacity);
        todo!("ob-server piece")
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        todo!("ob-server piece")
    }
}

impl EventSink for EventBus {
    fn emit(&self, event: Event) {
        let _ = event;
        todo!("ob-server piece")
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

/// Builds the axum app with all middleware (request id, body limit, panic catch, auth).
pub fn app(state: AppState) -> axum::Router {
    let _ = state;
    todo!("ob-server piece")
}

/// Serves `app` until `shutdown` resolves, then lets running streams finish for up to 30 s.
pub async fn serve(
    listener: TcpListener,
    app: axum::Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let _ = (listener, app, shutdown);
    todo!("ob-server piece")
}
