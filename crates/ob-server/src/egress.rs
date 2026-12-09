//! Egress routes, assignments and tunnels: admin handlers plus the domain logic behind them
//! (v0.1.21 feature 4). Route proxy URLs are secrets: JSON carries only a hint, and every
//! error path is sanitized.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures::future::BoxFuture;
use ob_store::{EgressRouteRow, EgressTunnelRow};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Ctx,
    handlers::AdminJson,
    http_error::envelope,
    surface::{ApiError, Surface, last4, lock, now_ms},
};

const EXIT_IP_URL: &str = "https://api64.ipify.org";
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// The last health result for one route.
#[derive(Clone, Debug, Default)]
pub struct RouteHealth {
    /// `ok` | `down` | `unknown`.
    pub status: String,
    pub exit_ip_hint: Option<String>,
    pub handshake_ms: Option<u32>,
    pub checked_at_ms: Option<i64>,
    pub error: Option<String>,
}

impl RouteHealth {
    fn from_result(result: Result<ProbeOutcome, String>) -> Self {
        let checked_at_ms = Some(now_ms());
        match result {
            Ok(outcome) => Self {
                status: "ok".into(),
                exit_ip_hint: Some(mask_ip(&outcome.exit_ip)),
                handshake_ms: Some(outcome.handshake_ms.min(u32::MAX as u64) as u32),
                checked_at_ms,
                error: None,
            },
            Err(error) => Self {
                status: "down".into(),
                exit_ip_hint: None,
                handshake_ms: None,
                checked_at_ms,
                error: Some(error),
            },
        }
    }
}

/// A successful route check. `exit_ip` is the raw address; the JSON keeps only its hint.
#[derive(Clone, Debug)]
pub struct ProbeOutcome {
    pub exit_ip: String,
    pub handshake_ms: u64,
}

/// Runs one route health check. Tests attach a fake so no real exit IP is contacted.
pub trait EgressProbe: Send + Sync {
    fn check<'a>(
        &'a self,
        route: &'a EgressRouteRow,
    ) -> BoxFuture<'a, Result<ProbeOutcome, String>>;
}

/// Real check: fetch the exit IP through the route and time the response headers.
pub struct HttpProbe;

impl EgressProbe for HttpProbe {
    fn check<'a>(
        &'a self,
        route: &'a EgressRouteRow,
    ) -> BoxFuture<'a, Result<ProbeOutcome, String>> {
        Box::pin(async move {
            let started = Instant::now();
            let mut builder = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(PROBE_TIMEOUT)
                .user_agent("onebridge-egress-check/1");
            builder = match (route.kind.as_str(), route.proxy_url.as_deref()) {
                ("direct", _) => builder.no_proxy(),
                (_, Some(url)) => builder.proxy(
                    reqwest::Proxy::all(url)
                        .map_err(|_| "the route's proxy URL is invalid".to_string())?,
                ),
                (_, None) => return Err("the route has no proxy URL".to_string()),
            };
            let client = builder
                .build()
                .map_err(|error| format!("route check client: {}", error.without_url()))?;
            let response = client
                .get(EXIT_IP_URL)
                .send()
                .await
                .map_err(|error| ob_core::http::from_reqwest_error(error).message)?;
            let handshake_ms = started.elapsed().as_millis() as u64;
            if !response.status().is_success() {
                return Err(format!("exit IP check answered HTTP {}", response.status()));
            }
            let exit_ip = response
                .text()
                .await
                .map_err(|error| ob_core::http::from_reqwest_error(error).message)?
                .trim()
                .to_string();
            if exit_ip.is_empty() || exit_ip.len() > 64 {
                return Err("exit IP check returned no address".to_string());
            }
            Ok(ProbeOutcome {
                exit_ip,
                handshake_ms,
            })
        })
    }
}

/// Tunnel runtime, owned by the supervisor process.
#[derive(Clone, Debug, Default)]
pub struct TunnelRuntime {
    /// `off` | `connecting` | `connected` | `error`.
    pub state: String,
    pub since_ms: Option<i64>,
    pub last_drop_ms: Option<i64>,
    pub rtt_ms: Option<u32>,
    pub error: Option<String>,
}

pub trait TunnelController: Send + Sync {
    fn status(&self, id: &str) -> Option<TunnelRuntime>;
    /// Ask the supervisor to reconcile now instead of at its next tick.
    fn poke(&self);
}

// --- Surface methods ----------------------------------------------------------------------

impl Surface {
    pub fn attach_egress_probe(&self, probe: Arc<dyn EgressProbe>) {
        *lock(&self.inner.egress_probe) = Some(probe);
    }

    pub fn attach_tunnel_controller(&self, controller: Arc<dyn TunnelController>) {
        *lock(&self.inner.tunnel_status) = Some(controller);
    }

    fn probe(&self) -> Arc<dyn EgressProbe> {
        lock(&self.inner.egress_probe)
            .clone()
            .unwrap_or_else(|| Arc::new(HttpProbe))
    }

    /// Checks every route; the 60 s loop calls this.
    pub async fn check_all_egress(&self) {
        let routes = match self.inner.store.egress_routes() {
            Ok(routes) => routes,
            Err(error) => {
                tracing::warn!(error = %error, "loading egress routes for the health sweep failed");
                return;
            }
        };
        let probe = self.probe();
        for route in routes {
            let result = tokio::time::timeout(PROBE_TIMEOUT, probe.check(&route))
                .await
                .unwrap_or_else(|_| Err("route check timed out".to_string()));
            lock(&self.inner.egress_health).insert(route.id, RouteHealth::from_result(result));
        }
    }

    pub fn egress_routes_json(&self) -> Result<Value, ApiError> {
        let routes = self.inner.store.egress_routes()?;
        let health = lock(&self.inner.egress_health).clone();
        let mut out = Vec::with_capacity(routes.len());
        for route in &routes {
            out.push(self.route_json(route, health.get(&route.id))?);
        }
        Ok(Value::Array(out))
    }

    fn route_json(
        &self,
        route: &EgressRouteRow,
        health: Option<&RouteHealth>,
    ) -> Result<Value, ApiError> {
        let mut used_by: Vec<Value> = self
            .inner
            .store
            .egress_route_usage(&route.id)?
            .into_iter()
            .map(|usage| json!({"provider": usage.provider, "accounts": usage.accounts}))
            .collect();
        if route.id == "direct" {
            // Unassigned providers implicitly use direct; show that, not an empty list.
            let assignments = self.inner.store.egress_assignments()?;
            let accounts = self.inner.store.list_accounts()?;
            for account in &accounts {
                if assignments
                    .iter()
                    .any(|row| row.provider == account.provider)
                    || used_by
                        .iter()
                        .any(|row| row["provider"] == account.provider.as_str())
                {
                    continue;
                }
                let count = accounts
                    .iter()
                    .filter(|row| row.provider == account.provider && row.egress_route.is_none())
                    .count() as i64;
                used_by.push(json!({"provider": account.provider, "accounts": count}));
            }
        }
        let health = health.cloned().unwrap_or_default();
        let proxy_url_hint = route.proxy_url.as_deref().map(last4);
        Ok(json!({
            "id": route.id,
            "name": route.name,
            "kind": route.kind,
            "source": route.source,
            "status": if health.status.is_empty() { "unknown" } else { health.status.as_str() },
            "exit_ip_hint": health.exit_ip_hint,
            "handshake_ms": health.handshake_ms,
            "checked_at": health.checked_at_ms,
            "error": health.error,
            "proxy_url_hint": proxy_url_hint,
            "used_by": used_by,
        }))
    }

    pub async fn egress_test_route(&self, id: &str) -> Result<Value, ApiError> {
        let route = self.inner.store.egress_route(id)?;
        let probe = self.probe();
        let result = tokio::time::timeout(PROBE_TIMEOUT, probe.check(&route))
            .await
            .unwrap_or_else(|_| Err("route check timed out".to_string()));
        let health = RouteHealth::from_result(result);
        lock(&self.inner.egress_health).insert(route.id.clone(), health.clone());
        self.route_json(&route, Some(&health))
    }

    pub fn create_egress_route(&self, body: Value) -> Result<Value, ApiError> {
        let body: CreateRoute = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid route: {error}")))?;
        let name = body.name.trim().to_string();
        if name.is_empty() {
            return Err(ApiError::invalid("route name must not be empty"));
        }
        let proxy_url = valid_proxy_url(&body.proxy_url)?;
        let route = self
            .inner
            .store
            .create_egress_route(&name, "proxy", Some(&proxy_url))?;
        self.route_json(&route, None)
    }

    pub fn patch_egress_route(&self, id: &str, body: Value) -> Result<Value, ApiError> {
        let body: PatchRoute = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid route: {error}")))?;
        let route = self.inner.store.egress_route(id)?;
        if route.source == "builtin" {
            return Err(ApiError::new(
                409,
                "conflict",
                "the direct route cannot be edited",
            ));
        }
        let name = body.name.map(|name| name.trim().to_string());
        if name.as_deref().is_some_and(str::is_empty) {
            return Err(ApiError::invalid("route name must not be empty"));
        }
        let proxy = match body.proxy_url {
            Some(Some(url)) => {
                if route.kind != "proxy" {
                    return Err(ApiError::invalid("only a proxy route takes a proxy URL"));
                }
                Some(Some(valid_proxy_url(&url)?))
            }
            Some(None) => {
                // No route kind can run without its URL; clearing one would silently send
                // the accounts on it direct.
                return Err(ApiError::invalid("a route needs a proxy URL"));
            }
            None => None,
        };
        self.inner
            .store
            .update_egress_route(id, name.as_deref(), proxy)?;
        // The router snapshot holds the resolved proxy; a URL edit must reach the next
        // request without waiting for an unrelated rebuild.
        self.rebuild()?;
        let route = self.inner.store.egress_route(id)?;
        let health = lock(&self.inner.egress_health).get(id).cloned();
        self.route_json(&route, health.as_ref())
    }

    pub fn delete_egress_route(&self, id: &str) -> Result<(), ApiError> {
        Ok(self.inner.store.delete_egress_route(id)?)
    }

    pub fn egress_assignments_json(&self) -> Result<Value, ApiError> {
        let assignments = self.inner.store.egress_assignments()?;
        let accounts = self.inner.store.list_accounts()?;
        let mut providers: BTreeSet<String> = BTreeSet::new();
        for builtin in &self.inner.builtin {
            providers.insert(builtin.provider.id().to_string());
        }
        for entry in lock(&self.inner.instances).iter() {
            providers.insert(entry.row.id.clone());
        }
        for row in &accounts {
            providers.insert(row.provider.clone());
        }
        for assignment in &assignments {
            providers.insert(assignment.provider.clone());
        }
        let out: Vec<Value> = providers
            .into_iter()
            .map(|provider| {
                let assignment = assignments.iter().find(|row| row.provider == provider);
                let route = assignment.map_or("direct", |row| row.route_id.as_str());
                let source = assignment.map_or("setting", |row| row.source.as_str());
                let overrides: Vec<Value> = accounts
                    .iter()
                    .filter(|row| row.provider == provider && row.egress_route.is_some())
                    .map(|row| {
                        json!({
                            "account_id": row.id.0,
                            "route": row.egress_route,
                        })
                    })
                    .collect();
                json!({
                    "provider": provider,
                    "route": route,
                    "source": source,
                    "overrides": overrides,
                })
            })
            .collect();
        Ok(Value::Array(out))
    }

    /// Mirrors a write to the legacy `egress` settings form into the provider assignment,
    /// so editing or clearing a proxy there takes effect without a restart. An env-owned
    /// assignment wins and is left alone.
    pub fn sync_legacy_egress(
        &self,
        provider: &str,
        proxy_url: Option<&str>,
    ) -> Result<(), ApiError> {
        if self
            .inner
            .store
            .egress_assignments()?
            .iter()
            .any(|row| row.provider == provider && row.source == "env")
        {
            return Ok(());
        }
        match proxy_url {
            Some(url) => {
                let id = self.inner.store.upsert_setting_egress(
                    provider,
                    &format!("{provider} (Settings)"),
                    url,
                )?;
                self.inner
                    .store
                    .set_egress_assignment(provider, &id, "setting")?;
            }
            None => {
                self.inner
                    .store
                    .remove_egress_assignment(provider, "setting")?;
                match self
                    .inner
                    .store
                    .delete_egress_route(&format!("setting:{provider}"))
                {
                    Ok(())
                    | Err(ob_store::StoreError::Conflict(_) | ob_store::StoreError::NotFound(_)) => {
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(())
    }

    pub fn put_egress_assignment(&self, provider: &str, body: Value) -> Result<Value, ApiError> {
        #[derive(Deserialize)]
        struct Body {
            route: String,
        }
        let body: Body = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid assignment: {error}")))?;
        self.inner.store.egress_route(&body.route)?;
        if self
            .inner
            .store
            .egress_assignments()?
            .iter()
            .any(|row| row.provider == provider && row.source == "env")
        {
            return Err(ApiError::new(
                409,
                "conflict",
                "this provider's route is set by the environment",
            ));
        }
        self.inner
            .store
            .set_egress_assignment(provider, &body.route, "setting")?;
        self.rebuild()?;
        let assignments = self.egress_assignments_json()?;
        let row = assignments
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["provider"] == provider))
            .cloned()
            .ok_or_else(|| ApiError::not_found(provider))?;
        Ok(row)
    }

    pub fn egress_tunnels_json(&self) -> Result<Value, ApiError> {
        let controller = lock(&self.inner.tunnel_status).clone();
        let tunnels = self.inner.store.egress_tunnels()?;
        Ok(Value::Array(
            tunnels
                .iter()
                .map(|tunnel| tunnel_json(tunnel, controller.as_ref()))
                .collect(),
        ))
    }

    pub fn put_egress_tunnel(&self, id: &str, body: Value) -> Result<Value, ApiError> {
        if !valid_tunnel_id(id) {
            return Err(ApiError::invalid(
                "tunnel id may only contain letters, digits, `-` and `_`",
            ));
        }
        let body: PutTunnel = serde_json::from_value(body)
            .map_err(|error| ApiError::invalid(format!("invalid tunnel: {error}")))?;
        let existing = self
            .inner
            .store
            .egress_tunnels()?
            .into_iter()
            .find(|tunnel| tunnel.id == id);
        let mode = match &existing {
            Some(row) => row.mode.clone(),
            None => match (body.remote_port, body.local_port) {
                (Some(_), None) => "share".to_string(),
                (None, Some(_)) => "use".to_string(),
                _ => {
                    return Err(ApiError::invalid(
                        "a new tunnel needs exactly one of remote_port (share) or local_port (use)",
                    ));
                }
            },
        };
        let ssh_host = if body.ssh_host.trim().is_empty() {
            existing
                .as_ref()
                .map_or_else(String::new, |row| row.ssh_host.clone())
        } else {
            body.ssh_host
        };
        let mut tunnel = EgressTunnelRow {
            id: id.to_string(),
            mode: mode.clone(),
            enabled: body.enabled,
            ssh_host,
            remote_port: body
                .remote_port
                .or(existing.as_ref().and_then(|row| row.remote_port)),
            local_port: body
                .local_port
                .or(existing.as_ref().and_then(|row| row.local_port)),
            route_id: existing.as_ref().and_then(|row| row.route_id.clone()),
        };
        // A body only moves the port of its own mode; the other side stays as stored.
        if mode == "share" {
            tunnel.local_port = existing.as_ref().and_then(|row| row.local_port);
        } else {
            tunnel.remote_port = existing.as_ref().and_then(|row| row.remote_port);
        }
        if body.enabled {
            if !valid_ssh_host(&tunnel.ssh_host) {
                return Err(ApiError::invalid(
                    "ssh_host must be an ssh alias: no leading `-`, spaces or options",
                ));
            }
            let (port, what) = if mode == "share" {
                (tunnel.remote_port, "remote_port")
            } else {
                (tunnel.local_port, "local_port")
            };
            let Some(port) = port else {
                return Err(ApiError::invalid(format!("{what} is required")));
            };
            if port < 1024 {
                return Err(ApiError::invalid(format!(
                    "{what} must be between 1024 and 65535"
                )));
            }
        }
        if mode == "use"
            && let Some(port) = tunnel.local_port
        {
            tunnel.route_id = Some(self.inner.store.sync_tunnel_route(id, port)?);
        }
        self.inner.store.upsert_egress_tunnel(&tunnel)?;
        // A use tunnel rewrites its route URL; the router must see the new local port.
        self.rebuild()?;
        if let Some(controller) = lock(&self.inner.tunnel_status).clone() {
            controller.poke();
        }
        let tunnel = self
            .inner
            .store
            .egress_tunnels()?
            .into_iter()
            .find(|row| row.id == id)
            .ok_or_else(|| ApiError::not_found(id))?;
        let controller = lock(&self.inner.tunnel_status).clone();
        Ok(tunnel_json(&tunnel, controller.as_ref()))
    }
}

fn tunnel_json(tunnel: &EgressTunnelRow, controller: Option<&Arc<dyn TunnelController>>) -> Value {
    let runtime = controller.and_then(|controller| controller.status(&tunnel.id));
    let state = runtime
        .as_ref()
        .map(|runtime| runtime.state.as_str())
        .filter(|state| !state.is_empty())
        .unwrap_or("off");
    json!({
        "id": tunnel.id,
        "mode": tunnel.mode,
        "enabled": tunnel.enabled,
        "ssh_host": tunnel.ssh_host,
        "remote_port": tunnel.remote_port,
        "local_port": tunnel.local_port,
        "state": state,
        "since": runtime.as_ref().and_then(|runtime| runtime.since_ms),
        "last_drop": runtime.as_ref().and_then(|runtime| runtime.last_drop_ms),
        "rtt_ms": runtime.as_ref().and_then(|runtime| runtime.rtt_ms),
        "error": runtime.as_ref().and_then(|runtime| runtime.error.clone()),
        "route_id": tunnel.route_id,
    })
}

fn valid_proxy_url(url: &str) -> Result<String, ApiError> {
    let url = url.trim();
    let ok = ["http://", "https://", "socks5://", "socks5h://"]
        .iter()
        .any(|prefix| url.len() > prefix.len() && url.starts_with(prefix));
    if ok {
        Ok(url.to_string())
    } else {
        Err(ApiError::invalid(
            "proxy_url must be an http(s) or socks5 URL",
        ))
    }
}

/// An ssh alias from `~/.ssh/config`: never a flag, never an option, never whitespace.
pub fn valid_ssh_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 128
        && !host.starts_with('-')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

fn valid_tunnel_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// Keep the first two octets; enough to tell two exits apart without publishing the address.
fn mask_ip(ip: &str) -> String {
    if let Some((first, rest)) = ip.split_once('.') {
        let second = rest.split('.').next().unwrap_or("x");
        format!("{first}.{second}.x.x")
    } else if let Some((first, rest)) = ip.split_once(':') {
        let second = rest.split(':').next().unwrap_or("x");
        format!("{first}:{second}::x")
    } else {
        "x".to_string()
    }
}

// --- HTTP handlers ------------------------------------------------------------------------

#[derive(Deserialize)]
struct CreateRoute {
    name: String,
    proxy_url: String,
}

#[derive(Deserialize)]
struct PatchRoute {
    #[serde(default)]
    name: Option<String>,
    /// `null` clears a URL (never valid on a proxy route; accepted only to answer 400).
    #[serde(default, deserialize_with = "double_option")]
    proxy_url: Option<Option<String>>,
}

#[derive(Deserialize)]
struct PutTunnel {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    ssh_host: String,
    #[serde(default)]
    remote_port: Option<u16>,
    #[serde(default)]
    local_port: Option<u16>,
}

fn double_option<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

fn ok(value: Value) -> Response {
    Json(value).into_response()
}

fn result(result: Result<Value, ApiError>) -> Response {
    match result {
        Ok(value) => ok(value),
        Err(error) => failure(error),
    }
}

fn created(value: Value) -> Response {
    (StatusCode::CREATED, Json(value)).into_response()
}

fn failure(error: ApiError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let kind = match status.as_u16() {
        401 | 403 => "authentication_error",
        409 => "invalid_request_error",
        status if status >= 500 => "server_error",
        _ => "invalid_request_error",
    };
    envelope(status, &error.message, kind, &error.code)
}

pub(crate) async fn list_routes(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.egress_routes_json())
}

pub(crate) async fn create_route(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    match ctx.surface.create_egress_route(body) {
        Ok(value) => created(value),
        Err(error) => failure(error),
    }
}

pub(crate) async fn patch_route(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.patch_egress_route(&id, body))
}

pub(crate) async fn delete_route(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    match ctx.surface.delete_egress_route(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => failure(error),
    }
}

pub(crate) async fn test_route(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    result(ctx.surface.egress_test_route(&id).await)
}

pub(crate) async fn list_assignments(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.egress_assignments_json())
}

pub(crate) async fn put_assignment(
    State(ctx): State<Ctx>,
    Path(provider): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.put_egress_assignment(&provider, body))
}

pub(crate) async fn list_tunnels(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.egress_tunnels_json())
}

pub(crate) async fn put_tunnel(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.put_egress_tunnel(&id, body))
}
