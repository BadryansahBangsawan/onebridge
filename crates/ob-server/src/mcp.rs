//! MCP server at `/mcp` (PRD §6.2).
//!
//! One Streamable HTTP endpoint served by `rmcp`. A request is authenticated exactly like
//! `/v1` (bearer API key, never through the tunnel), then served by a per-key handler whose
//! tool list depends on the key's scope: `mcp` sees read and open-world tools, `mcp:admin`
//! also sees the mutating ones. Filtering happens in `tools/list`, so a client never sees a
//! tool it may not call.
//!
//! Mutating tools write an `mcp.<tool>` event with the key id and redacted arguments. No
//! tool can read credentials, create or revoke keys, delete accounts or change security
//! settings: those stay in the dashboard.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    response::Response,
};
use futures::future::BoxFuture;
use ob_core::{AccountId, AccountStatus, Event, EventSink, Level};
use ob_store::{RequestFilter, RequestLog, Scope, Store};
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, JsonObject,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
        ToolAnnotations,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        session::local::LocalSessionManager,
        tower::{StreamableHttpServerConfig, StreamableHttpService},
    },
};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

use crate::{Ctx, auth, http_error::envelope, surface::Surface};

/// Global calls per key per minute (PRD §6.2).
const CALLS_PER_MINUTE: u32 = 60;
/// `test_model` uses real quota, so it is stricter than the global limit.
const TEST_MODEL_PER_MINUTE: u32 = 10;
/// One result never prints more than this many lines (PRD §6.2 output limit).
const MAX_LINES: usize = 100;
/// Request-log rows scanned for read tools. More than the dashboard ever shows, small enough
/// to stay inside the response timeout.
const LOG_SCAN_LIMIT: u32 = 5_000;
/// A `bench_run` with `wait` never holds the MCP call longer than this; the run itself keeps
/// going in the background.
const BENCH_WAIT: Duration = Duration::from_secs(120);
const HOUR_MS: i64 = 60 * 60 * 1_000;
const DAY_MS: i64 = 24 * HOUR_MS;

// -----------------------------------------------------------------------------------------
// Optional tool providers (seams for the Gemini media slice and the Mac agy module)
// -----------------------------------------------------------------------------------------

/// Tools that only exist when a provider exposes them (web search, image and video
/// generation). Registered once from the binary before the first request.
pub trait MediaProvider: Send + Sync {
    /// Tool definitions, including their input schemas and MCP annotations.
    fn tools(&self) -> Vec<Tool>;
    /// Runs one of [`MediaProvider::tools`]. The future is `'static` so it can be awaited by
    /// the session handler without borrowing the provider.
    fn call(&self, tool: String, arguments: JsonObject) -> BoxFuture<'static, MediaResult>;
}

pub type MediaResult = Result<CallToolResult, String>;

/// The `agy` CLI on the Mac (ob-agy). Absent on the server, so neither tool is listed there.
pub trait AgyAdmin: Send + Sync {
    fn status(&self) -> BoxFuture<'static, Result<Value, String>>;
    fn use_target(
        &self,
        target: Option<String>,
        force: bool,
    ) -> BoxFuture<'static, Result<Value, String>>;
}

/// Peer instances (Mac ↔ bbserver, PRD §7). The status tool lists what is known; forwarding a
/// read tool to a peer is a later slice, so this seam only reports.
pub trait PeerStatus: Send + Sync {
    fn peers(&self) -> Vec<Value>;
}

/// Everything optional a server instance may add. Installed once, before the first request.
#[derive(Default)]
pub struct Hooks {
    pub media: Option<Arc<dyn MediaProvider>>,
    pub agy: Option<Arc<dyn AgyAdmin>>,
    pub peers: Option<Arc<dyn PeerStatus>>,
    /// Combo storage the dashboard already writes. Without it, `combo_upsert` is hidden:
    /// a second store would let the two surfaces drift apart.
    pub combos: Option<Arc<dyn ComboStore>>,
}

/// The same `combos` rows the dashboard edits; no second source of truth.
pub struct TableComboStore {
    store: Store,
}

impl TableComboStore {
    pub fn new(store: Store) -> Self {
        Self { store }
    }
}

impl ComboStore for TableComboStore {
    fn list(&self) -> Result<Vec<ob_router::Combo>, String> {
        self.store
            .combos()
            .map_err(|error| error.to_string())
            .map(|rows| {
                rows.into_iter()
                    .map(|row| ob_router::Combo {
                        name: row.name,
                        mode: if row.mode == "round-robin" {
                            ob_router::ComboMode::RoundRobin
                        } else {
                            ob_router::ComboMode::Fallback
                        },
                        stickiness: row.stickiness.max(1),
                        steps: row.steps,
                    })
                    .collect()
            })
    }

    fn upsert(&self, combo: ob_router::Combo) -> Result<(), String> {
        let mode = match combo.mode {
            ob_router::ComboMode::RoundRobin => "round-robin",
            ob_router::ComboMode::Fallback => "fallback",
        };
        self.store
            .upsert_combo(&combo.name, mode, combo.stickiness, &combo.steps)
            .map_err(|error| error.to_string())
    }
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Installs the optional tool providers. Later calls are ignored: a server's tool list must
/// not change under a live session.
pub fn install_hooks(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
}

fn hooks() -> Option<&'static Hooks> {
    HOOKS.get()
}

// -----------------------------------------------------------------------------------------
// Per-key rate limit and per-key MCP services
// -----------------------------------------------------------------------------------------

type McpHttp = StreamableHttpService<McpServer, LocalSessionManager>;

#[derive(Default)]
struct Window {
    start: Option<Instant>,
    count: u32,
}

impl Window {
    /// Counts one call; `Err` carries how long the caller should wait.
    fn allow(&mut self, max: u32) -> Result<(), Duration> {
        let window = Duration::from_secs(60);
        let now = Instant::now();
        match self.start {
            Some(start) if now.duration_since(start) < window => {
                if self.count >= max {
                    return Err(window - now.duration_since(start));
                }
                self.count += 1;
                Ok(())
            }
            _ => {
                self.start = Some(now);
                self.count = 1;
                Ok(())
            }
        }
    }
}

#[derive(Default)]
struct Registry {
    calls: Mutex<HashMap<String, Window>>,
    test_model: Mutex<HashMap<String, Window>>,
    services: Mutex<HashMap<String, McpHttp>>,
}

fn registry() -> &'static Registry {
    static REGISTRY: LazyLock<Registry> = LazyLock::new(Registry::default);
    &REGISTRY
}

impl Registry {
    fn check_calls(&self, key_id: &str) -> Result<(), Duration> {
        self.calls
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .entry(key_id.to_string())
            .or_default()
            .allow(CALLS_PER_MINUTE)
    }

    fn check_test_model(&self, key_id: &str) -> Result<(), Duration> {
        self.test_model
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .entry(key_id.to_string())
            .or_default()
            .allow(TEST_MODEL_PER_MINUTE)
    }

    fn service(&self, ctx: &Ctx, key: &McpKey) -> McpHttp {
        let mut services = self
            .services
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        services
            .entry(key.id.clone())
            .or_insert_with(|| build_service(ctx, key))
            .clone()
    }
}

fn build_service(ctx: &Ctx, key: &McpKey) -> McpHttp {
    let optional = hooks();
    let server = McpServer {
        key: key.clone(),
        store: ctx.store.clone(),
        surface: ctx.surface.clone(),
        events: Arc::new(ctx.events.clone()),
        media: optional.and_then(|hooks| hooks.media.clone()),
        agy: optional.and_then(|hooks| hooks.agy.clone()),
        peers: optional.and_then(|hooks| hooks.peers.clone()),
        combos: Some(
            optional
                .and_then(|hooks| hooks.combos.clone())
                .unwrap_or_else(|| Arc::new(TableComboStore::new(ctx.store.clone()))),
        ),
    };
    // SEP-2567: no legacy sessions, so every call is self-contained. The tool list still
    // depends on the key, which is why one service is kept per key.
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts(["localhost", "127.0.0.1", "::1"]);
    StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    )
}

// -----------------------------------------------------------------------------------------
// HTTP entry point
// -----------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct McpKey {
    id: String,
    /// `false` for a key whose only MCP scope is `mcp`.
    admin: bool,
}

/// `POST`/`GET`/`DELETE /mcp`. Auth mirrors `/v1`: a tunnel request is not a route at all, and
/// the key travels in the `Authorization` header.
pub(crate) async fn handle(State(ctx): State<Ctx>, request: Request<Body>) -> Response {
    if auth::has_tunnel_header(request.headers()) {
        return envelope(
            StatusCode::NOT_FOUND,
            "unknown route",
            "invalid_request_error",
            "not_found",
        );
    }
    if request
        .uri()
        .query()
        .is_some_and(|query| query.split('&').any(|pair| pair.starts_with("key=")))
    {
        return envelope(
            StatusCode::UNAUTHORIZED,
            "send the API key in the Authorization header, never in the query",
            "authentication_error",
            "api_key_in_query",
        );
    }
    let key = match authorize(&ctx, request.headers()) {
        Ok(key) => key,
        Err(response) => return response,
    };
    if let Err(wait) = registry().check_calls(&key.id) {
        return rate_limited(wait);
    }
    let service = registry().service(&ctx, &key);
    match service.oneshot(request).await {
        Ok(response) => {
            let (parts, body) = response.into_parts();
            Response::from_parts(parts, Body::new(body))
        }
        // The service error is `Infallible`.
        Err(never) => match never {},
    }
}

fn authorize(ctx: &Ctx, headers: &HeaderMap) -> Result<McpKey, Response> {
    let token = auth::bearer(headers).ok_or_else(|| {
        envelope(
            StatusCode::UNAUTHORIZED,
            "an API key is required",
            "authentication_error",
            "invalid_api_key",
        )
    })?;
    let key = ctx
        .store
        .verify_api_key(token)
        .map_err(|_| {
            envelope(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal server error",
                "server_error",
                "internal_error",
            )
        })?
        .ok_or_else(|| {
            envelope(
                StatusCode::UNAUTHORIZED,
                "the API key is missing or wrong",
                "authentication_error",
                "invalid_api_key",
            )
        })?;
    let admin = key
        .scopes
        .iter()
        .any(|scope| matches!(scope, Scope::McpAdmin));
    let read = admin || key.scopes.iter().any(|scope| matches!(scope, Scope::Mcp));
    if !read {
        return Err(envelope(
            StatusCode::FORBIDDEN,
            "this API key has no MCP scope",
            "permission_error",
            "scope_denied",
        ));
    }
    Ok(McpKey { id: key.id, admin })
}

fn rate_limited(wait: Duration) -> Response {
    let message = format!(
        "rate limited: {} calls per minute per key; retry in {}s",
        CALLS_PER_MINUTE,
        wait.as_secs().max(1)
    );
    let mut response = envelope(
        StatusCode::TOO_MANY_REQUESTS,
        &message,
        "rate_limit_error",
        "rate_limited",
    );
    response.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(wait.as_secs().max(1)),
    );
    response
}

// -----------------------------------------------------------------------------------------
// The per-key MCP handler
// -----------------------------------------------------------------------------------------

#[derive(Clone)]
struct McpServer {
    key: McpKey,
    store: Store,
    surface: Surface,
    events: Arc<dyn EventSink>,
    media: Option<Arc<dyn MediaProvider>>,
    agy: Option<Arc<dyn AgyAdmin>>,
    peers: Option<Arc<dyn PeerStatus>>,
    combos: Option<Arc<dyn ComboStore>>,
}

impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(rmcp::model::Implementation::new(
                "onebridge",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "OneBridge: read status, quota, models, logs and usage; admin keys may also run \
                 test_model, account actions, catalog sync and combo edits. Credentials and key \
                 management never leave the dashboard.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult {
            tools: self.tools(),
            ..Default::default()
        })
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools().into_iter().find(|tool| tool.name == name)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let arguments = request.arguments.unwrap_or_default();
        let name = request.name.to_string();
        tracing::info!(key_id = %self.key.id, tool = %name, "mcp tool call");
        let result = self.dispatch(&name, &arguments).await;
        Ok(match result {
            Ok(result) => result.into(),
            Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]).into(),
        })
    }
}

impl McpServer {
    fn tools(&self) -> Vec<Tool> {
        let mut tools = vec![
            tool(
                "status",
                "Summarise providers, account states, 24-hour errors and peers. Optional \
                 `provider` filter.",
                json!({"provider": {"type": "string", "description": "Provider id, e.g. freepi"}}),
                read_annotations(false),
            ),
            tool(
                "quota",
                "List quota buckets per account with the next reset and accounts under the \
                 reserve. Filters: `provider`, `label`, `account`.",
                json!({
                    "provider": {"type": "string"},
                    "label": {"type": "string"},
                    "account": {"type": "string", "description": "Account id"}
                }),
                read_annotations(false),
            ),
            tool(
                "models",
                "Search the dynamic catalog. Filters: `query`, `provider`, `capability`, `state` \
                 (new, active, gone). Includes TTFT p50 and 24-hour success rate.",
                json!({
                    "query": {"type": "string"},
                    "provider": {"type": "string"},
                    "capability": {"type": "string", "description": "tools, vision, reasoning, or a flag"},
                    "state": {"type": "string", "enum": ["new", "active", "gone"]}
                }),
                read_annotations(false),
            ),
            tool(
                "logs",
                "Request metadata, never prompt text. Filters: `model`, `provider`, `status`, \
                 `key`, `since` (30m, 24h, 7d, 30d).",
                json!({
                    "model": {"type": "string"},
                    "provider": {"type": "string"},
                    "status": {"type": "integer"},
                    "key": {"type": "string", "description": "API key id"},
                    "since": {"type": "string", "description": "30m, 24h, 7d or 30d; default 24h"}
                }),
                read_annotations(false),
            ),
            tool(
                "usage",
                "Tokens and requests per provider, model and key for `period` (24h, 7d or 30d; \
                 default 24h).",
                json!({
                    "period": {"type": "string", "enum": ["24h", "7d", "30d"]},
                    "provider": {"type": "string"},
                    "model": {"type": "string"},
                    "key": {"type": "string"}
                }),
                read_annotations(false),
            ),
            tool(
                "test_model",
                "Send one short prompt to a model (or `combo:name`) and report TTFT, tok/s, the \
                 serving account and a reply excerpt. Uses quota: 10 calls per minute per key.",
                json!({
                    "model": {"type": "string", "description": "provider/model or combo:name"}
                }),
                read_annotations(true),
            ),
        ];
        if self.agy.is_some() {
            tools.push(tool(
                "agy_status",
                "List agy profiles, their quota and the recommended account without switching.",
                json!({}),
                read_annotations(false),
            ));
        }
        if let Some(media) = &self.media {
            tools.extend(media.tools());
        }
        if self.key.admin {
            tools.extend([
                tool(
                    "account_action",
                    "Pause, resume, probe, refresh quota or set priority for one account or every \
                     account with a label. Deleting an account is dashboard-only.",
                    json!({
                        "action": {
                            "type": "string",
                            "enum": ["pause", "resume", "probe", "refresh_quota", "set_priority"]
                        },
                        "account": {"type": "string", "description": "Account id"},
                        "label": {"type": "string", "description": "Every account with this label"},
                        "priority": {"type": "integer", "description": "For set_priority"}
                    }),
                    write_annotations(true),
                ),
                tool(
                    "catalog_sync",
                    "Run the catalog sync for one provider or every live one. Returns the models \
                     that appeared and disappeared.",
                    json!({"provider": {"type": "string"}}),
                    write_annotations(true),
                ),
                tool(
                    "bench_run",
                    "Run the benchmark suite for one model (`provider/model` or a bare id) or \
                     one provider. Returns how many runs were queued; `wait: true` waits up to \
                     120 s for the scores. A manual run does not spend the nightly budget.",
                    json!({
                        "model": {"type": "string"},
                        "provider": {"type": "string"},
                        "wait": {"type": "boolean", "description": "Wait up to 120 s for finished scores"}
                    }),
                    mutating_open_annotations(),
                ),
            ]);
            if self.combos.is_some() {
                tools.push(tool(
                    "combo_upsert",
                    "Create or change a combo chain. Unknown steps are refused unless `force` is \
                     true.",
                    json!({
                        "name": {"type": "string"},
                        "steps": {"type": "array", "items": {"type": "string"}},
                        "mode": {"type": "string", "enum": ["fallback", "round-robin"]},
                        "stickiness": {"type": "integer", "minimum": 1},
                        "force": {"type": "boolean"}
                    }),
                    write_annotations(true),
                ));
            }
            if self.agy.is_some() {
                tools.push(tool(
                    "agy_use",
                    "Switch agy to `target` or to the recommended profile. Refused while agy is \
                     running unless `force`.",
                    json!({
                        "target": {"type": "string"},
                        "force": {"type": "boolean"}
                    }),
                    write_annotations(false),
                ));
            }
        }
        tools
    }

    async fn dispatch(&self, name: &str, args: &JsonObject) -> Result<CallToolResult, String> {
        match name {
            "status" => self.status(args),
            "quota" => self.quota(args),
            "models" => self.models(args),
            "logs" => self.logs(args),
            "usage" => self.usage(args),
            "test_model" => self.test_model(args).await,
            "account_action" if self.key.admin => self.account_action(args).await,
            "catalog_sync" if self.key.admin => self.catalog_sync(args).await,
            "bench_run" if self.key.admin => self.bench_run(args).await,
            "combo_upsert" if self.key.admin => self.combo_upsert(args).await,
            "agy_status" if self.agy.is_some() => self.agy_status().await,
            "agy_use" if self.key.admin && self.agy.is_some() => self.agy_use(args).await,
            other => {
                if let Some(media) = &self.media
                    && media.tools().iter().any(|tool| tool.name == other)
                {
                    return media.call(other.to_string(), args.clone()).await;
                }
                Err(format!(
                    "unknown tool `{other}`; call tools/list to see the tools this key may use"
                ))
            }
        }
    }

    // --- read tools ---------------------------------------------------------------------

    fn status(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let provider_filter = str_arg(args, "provider");
        let accounts = self.store.list_accounts().map_err(db_error)?;
        let mut providers: BTreeMap<String, BTreeMap<&'static str, usize>> = BTreeMap::new();
        for row in &accounts {
            if provider_filter
                .as_deref()
                .is_some_and(|want| row.provider != want)
            {
                continue;
            }
            *providers
                .entry(row.provider.clone())
                .or_default()
                .entry(status_name(row.status))
                .or_default() += 1;
        }
        let provider_rows: Vec<Value> = providers
            .iter()
            .map(|(provider, counts)| {
                let enabled = self
                    .store
                    .setting(&format!("provider.{provider}.enabled"))
                    .ok()
                    .flatten()
                    .and_then(|value| value.as_bool())
                    .unwrap_or(true);
                json!({"provider": provider, "enabled": enabled, "accounts": counts})
            })
            .collect();

        let cutoff = crate::surface::now_ms() - DAY_MS;
        let mut errors: BTreeMap<String, usize> = BTreeMap::new();
        for event in self.store.recent_events(500).unwrap_or_default() {
            if event.ts_ms < cutoff || matches!(event.level, Level::Info) {
                continue;
            }
            if provider_filter
                .as_deref()
                .is_some_and(|want| event.provider.as_deref() != Some(want))
            {
                continue;
            }
            *errors.entry(event.kind).or_default() += 1;
        }
        let error_rows: Vec<Value> = errors
            .iter()
            .map(|(kind, count)| json!({"kind": kind, "count": count}))
            .collect();
        let peers = self
            .peers
            .as_ref()
            .map(|peers| peers.peers())
            .unwrap_or_default();
        let structured = json!({
            "providers": provider_rows,
            "errors_24h": error_rows,
            "peers": peers,
        });

        let mut lines = Vec::new();
        for provider in &provider_rows {
            let name = provider["provider"].as_str().unwrap_or("?");
            let enabled = provider["enabled"].as_bool().unwrap_or(true);
            let counts = provider["accounts"]
                .as_object()
                .map(|map| {
                    map.iter()
                        .map(|(status, count)| format!("{status} {}", count.as_u64().unwrap_or(0)))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            lines.push(format!(
                "{name}{}: {counts}",
                if enabled { "" } else { " (disabled)" }
            ));
        }
        if !error_rows.is_empty() {
            lines.push("errors 24h:".to_string());
            for row in &error_rows {
                lines.push(format!(
                    "  {} × {}",
                    row["count"].as_u64().unwrap_or(0),
                    row["kind"].as_str().unwrap_or("?")
                ));
            }
        }
        if lines.is_empty() {
            lines.push("no providers or accounts match".to_string());
        }
        Ok(result(structured, lines))
    }

    fn quota(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let provider = str_arg(args, "provider");
        let label = str_arg(args, "label");
        let account = str_arg(args, "account");
        let accounts = self.store.list_accounts().map_err(db_error)?;
        let quotas: HashMap<AccountId, ob_core::Quota> =
            self.store.quotas().map_err(db_error)?.into_iter().collect();
        // Fraction under which an account is reported as under reserve; the dashboard uses the
        // same setting.
        let reserve = self
            .store
            .setting("quota.reserve_percent")
            .ok()
            .flatten()
            .and_then(|value| value.as_f64())
            .unwrap_or(10.0)
            / 100.0;

        let mut rows = Vec::new();
        let mut lines = Vec::new();
        for row in &accounts {
            if provider.as_deref().is_some_and(|want| row.provider != want)
                || label
                    .as_deref()
                    .is_some_and(|want| row.label.as_deref() != Some(want))
                || account.as_deref().is_some_and(|want| row.id.0 != want)
            {
                continue;
            }
            let buckets: Vec<Value> = quotas
                .get(&row.id)
                .map(|quota| {
                    quota
                        .buckets
                        .iter()
                        .map(|bucket| {
                            json!({
                                "bucket": bucket.bucket,
                                "group": bucket.group,
                                "remaining": bucket.remaining,
                                "total": bucket.total,
                                "reset_at_ms": bucket.reset_at_ms,
                                "synthetic": bucket.synthetic,
                                "below_reserve": bucket.remaining <= reserve,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            for bucket in &buckets {
                lines.push(format!(
                    "{} ({}) {}: {:.0}% left{}",
                    row.name,
                    row.provider,
                    bucket["bucket"].as_str().unwrap_or("?"),
                    bucket["remaining"].as_f64().unwrap_or(0.0) * 100.0,
                    bucket["reset_at_ms"]
                        .as_i64()
                        .map(|reset| format!(", resets in {}", until(reset)))
                        .unwrap_or_default()
                ));
            }
            rows.push(json!({
                "id": row.id.0,
                "name": row.name,
                "provider": row.provider,
                "label": row.label,
                "status": status_name(row.status),
                "buckets": buckets,
            }));
        }
        if lines.is_empty() {
            lines.push("no quota buckets match; the next quota refresh fills them".to_string());
        }
        Ok(result(json!({"accounts": rows}), lines))
    }

    fn models(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let provider = str_arg(args, "provider");
        let query = str_arg(args, "query").map(|query| query.to_lowercase());
        let capability = str_arg(args, "capability");
        let state = str_arg(args, "state");
        if let Some(state) = &state
            && !matches!(state.as_str(), "new" | "active" | "gone")
        {
            return Err("state must be `new`, `active` or `gone`".to_string());
        }
        let rows = match self.surface.models_json(provider.as_deref()) {
            Ok(Value::Array(rows)) => rows,
            Ok(_) => Vec::new(),
            Err(error) => return Err(error.message),
        };
        let stats = self.model_stats(provider.as_deref(), &query)?;
        let mut out = Vec::new();
        let mut lines = Vec::new();
        for row in rows {
            let id = row["id"].as_str().unwrap_or_default();
            let upstream = row["upstream_id"].as_str().unwrap_or_default();
            let model_state = if row["gone"].as_bool().unwrap_or(false) {
                "gone"
            } else if row["new"].as_bool().unwrap_or(false) {
                "new"
            } else {
                "active"
            };
            if state.as_deref().is_some_and(|want| want != model_state) {
                continue;
            }
            if let Some(query) = &query
                && !id.to_lowercase().contains(query)
                && !upstream.to_lowercase().contains(query)
                && !row["display"]
                    .as_str()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(query)
            {
                continue;
            }
            if let Some(capability) = &capability {
                let caps = &row["caps"][capability];
                if caps.is_null()
                    || caps.as_bool() == Some(false)
                    || caps.as_str().is_some_and(|value| {
                        matches!(value.to_ascii_lowercase().as_str(), "no" | "unknown")
                    })
                {
                    continue;
                }
            }
            let stat = stats.get(id).or_else(|| {
                stats.get(&format!(
                    "{}/{}",
                    row["provider"].as_str().unwrap_or(""),
                    upstream
                ))
            });
            let structured = json!({
                "id": id,
                "provider": row["provider"],
                "upstream_id": upstream,
                "display": row["display"],
                "context": row["context"],
                "caps": row["caps"],
                "state": model_state,
                "ttft_p50_ms": stat.map(|stat| stat.ttft_p50()),
                "success_rate_24h": stat.map(|stat| stat.success_rate()),
                "requests_24h": stat.map(|stat| stat.requests).unwrap_or(0),
            });
            lines.push(format!(
                "{id} [{model_state}]{}",
                stat.map(|stat| {
                    format!(
                        " ttft {}ms, {:.0}% ok, {} req",
                        stat.ttft_p50().unwrap_or(0),
                        stat.success_rate() * 100.0,
                        stat.requests
                    )
                })
                .unwrap_or_default()
            ));
            out.push(structured);
            if out.len() >= MAX_LINES {
                break;
            }
        }
        if lines.is_empty() {
            lines.push("no catalog models match".to_string());
        }
        Ok(result(json!({"models": out}), lines))
    }

    fn logs(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let since = str_arg(args, "since").unwrap_or_else(|| "24h".to_string());
        let filter = RequestFilter {
            since_ms: Some(crate::surface::now_ms() - parse_since(&since)?),
            provider: str_arg(args, "provider"),
            model: str_arg(args, "model"),
            status: int_arg(args, "status").map(|status| status as u16),
            key_id: str_arg(args, "key"),
            limit: MAX_LINES as u32,
            ..Default::default()
        };
        let rows = self.store.query_requests(&filter).map_err(db_error)?;
        let mut out = Vec::new();
        let mut lines = Vec::new();
        for row in rows {
            lines.push(format!(
                "{} {} {} → {} {}{}",
                until_back(row.ts_ms),
                row.provider.as_deref().unwrap_or("?"),
                row.model,
                row.status,
                row.error_code
                    .as_deref()
                    .map(|code| format!("({code}) "))
                    .unwrap_or_default(),
                row.ttft_ms
                    .map(|ttft| format!("ttft {ttft}ms"))
                    .unwrap_or_default()
            ));
            out.push(log_json(&row));
        }
        if lines.is_empty() {
            lines.push("no requests match".to_string());
        }
        Ok(result(json!({"requests": out}), lines))
    }

    fn usage(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let period = str_arg(args, "period").unwrap_or_else(|| "24h".to_string());
        let since = match period.as_str() {
            "24h" => DAY_MS,
            "7d" => 7 * DAY_MS,
            "30d" => 30 * DAY_MS,
            other => return Err(format!("period must be 24h, 7d or 30d, not `{other}`")),
        };
        let filter = RequestFilter {
            since_ms: Some(crate::surface::now_ms() - since),
            provider: str_arg(args, "provider"),
            model: str_arg(args, "model"),
            key_id: str_arg(args, "key"),
            limit: LOG_SCAN_LIMIT,
            ..Default::default()
        };
        let rows = self.store.query_requests(&filter).map_err(db_error)?;
        let mut groups: BTreeMap<(String, String, String), Use> = BTreeMap::new();
        let mut total = Use::default();
        for row in rows {
            total.add(&row);
            groups
                .entry((
                    row.provider
                        .clone()
                        .unwrap_or_else(|| "unknown".to_string()),
                    row.model.clone(),
                    row.key_id.clone().unwrap_or_else(|| "unknown".to_string()),
                ))
                .or_default()
                .add(&row);
        }
        let mut groups_out = Vec::new();
        let mut lines = vec![format!(
            "{period}: {} requests, {} in / {} out tokens",
            total.requests, total.tokens_in, total.tokens_out
        )];
        for ((provider, model, key), use_row) in groups {
            if groups_out.len() >= MAX_LINES {
                break;
            }
            lines.push(format!(
                "{provider}/{model} key={key}: {} req, {} in / {} out",
                use_row.requests, use_row.tokens_in, use_row.tokens_out
            ));
            groups_out.push(json!({
                "provider": provider,
                "model": model,
                "key_id": key,
                "requests": use_row.requests,
                "tokens_in": use_row.tokens_in,
                "tokens_out": use_row.tokens_out,
                "tokens_cached": use_row.tokens_cached,
                "tokens_reasoning": use_row.tokens_reasoning,
            }));
        }
        Ok(result(
            json!({
                "period": period,
                "requests": total.requests,
                "tokens_in": total.tokens_in,
                "tokens_out": total.tokens_out,
                "tokens_cached": total.tokens_cached,
                "tokens_reasoning": total.tokens_reasoning,
                "groups": groups_out,
            }),
            lines,
        ))
    }

    async fn test_model(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let model = str_arg(args, "model")
            .ok_or_else(|| "model is required, e.g. freepi/glm-4.6 or combo:fast".to_string())?;
        if let Err(wait) = registry().check_test_model(&self.key.id) {
            return Err(format!(
                "test_model is limited to {TEST_MODEL_PER_MINUTE} calls per minute per key; \
                 retry in {}s",
                wait.as_secs().max(1)
            ));
        }
        let value = self.surface.test_model(&model).await;
        if value.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err(match value.get("error") {
                Some(Value::String(message)) => message.clone(),
                Some(error) => error
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| error.to_string()),
                None => "test_model failed".to_string(),
            });
        }
        let mut lines = vec![model.clone()];
        if let Some(ttft) = value.get("ttft_ms").and_then(Value::as_u64) {
            lines.push(format!("ttft {ttft} ms"));
        }
        if let Some(tps) = value.get("tok_s").and_then(Value::as_f64) {
            lines.push(format!("{tps:.1} tok/s"));
        }
        if let Some(account) = value
            .get("account")
            .or_else(|| value.get("account_id"))
            .and_then(Value::as_str)
        {
            lines.push(format!("served by {account}"));
        }
        if let Some(reply) = value
            .get("answer")
            .or_else(|| value.get("reply"))
            .or_else(|| value.get("content"))
            .and_then(Value::as_str)
        {
            let reply: String = reply.chars().take(500).collect();
            lines.push(reply);
        }
        Ok(result(value, lines))
    }

    // --- mutating tools -----------------------------------------------------------------

    async fn account_action(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let action = str_arg(args, "action").ok_or_else(|| {
            "action is required: pause, resume, probe, refresh_quota or set_priority".to_string()
        })?;
        let account = str_arg(args, "account");
        let label = str_arg(args, "label");
        if account.is_none() && label.is_none() {
            return Err("pass `account` or `label`".to_string());
        }
        let accounts = self.store.list_accounts().map_err(db_error)?;
        let targets: Vec<String> = accounts
            .iter()
            .filter(|row| {
                account.as_deref().is_some_and(|want| row.id.0 == want)
                    || label
                        .as_deref()
                        .is_some_and(|want| row.label.as_deref() == Some(want))
            })
            .map(|row| row.id.0.clone())
            .collect();
        if targets.is_empty() {
            return Err("no account matches".to_string());
        }
        let priority = int_arg(args, "priority");
        if action == "set_priority" && priority.is_none() {
            return Err("set_priority needs `priority`".to_string());
        }
        let mut out = Vec::new();
        for id in &targets {
            match action.as_str() {
                "pause" => {
                    // The admin contract pauses by status; `disabled` is not patched directly.
                    self.surface
                        .patch_account(id, json!({"status": "paused"}))
                        .map_err(|error| error.message)?;
                    out.push(json!({"id": id, "status": "paused"}));
                }
                "resume" => {
                    self.surface
                        .patch_account(id, json!({"status": "active"}))
                        .map_err(|error| error.message)?;
                    out.push(json!({"id": id, "status": "active"}));
                }
                "probe" | "refresh_quota" => {
                    let value = self
                        .surface
                        .probe_account(id)
                        .await
                        .map_err(|error| error.message)?;
                    out.push(json!({"id": id, "probe": value}));
                }
                "set_priority" => {
                    let value = self
                        .surface
                        .patch_account(id, json!({"priority": priority}))
                        .map_err(|error| error.message)?;
                    out.push(json!({"id": id, "account": value}));
                }
                other => {
                    return Err(format!(
                        "unknown action `{other}`: pause, resume, probe, refresh_quota or set_priority"
                    ));
                }
            }
        }
        self.audit("account_action", args);
        let mut lines = vec![format!("{action}: {} account(s)", out.len())];
        lines.extend(targets.iter().map(|id| format!("  {id}")));
        Ok(result(json!({"action": action, "accounts": out}), lines))
    }

    async fn catalog_sync(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let provider = str_arg(args, "provider");
        let value = self
            .surface
            .sync_models(provider.as_deref())
            .await
            .map_err(|error| error.message)?;
        self.audit("catalog_sync", args);
        let added = value.get("added").and_then(Value::as_u64).unwrap_or(0);
        let removed = value.get("removed").and_then(Value::as_u64).unwrap_or(0);
        let total = value.get("total").and_then(Value::as_u64).unwrap_or(0);
        Ok(result(
            value,
            vec![format!(
                "catalog sync{}: {added} new, {removed} gone, {total} total",
                provider
                    .map(|provider| format!(" ({provider})"))
                    .unwrap_or_default()
            )],
        ))
    }

    async fn bench_run(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let model = str_arg(args, "model");
        let provider = str_arg(args, "provider");
        let wait = bool_arg(args, "wait");
        // Same path as `POST /api/admin/bench/run`: same selection, same one-run-per-provider
        // lock, and a manual run never spends the nightly budget.
        let (queued, handle) =
            crate::bench::queue(&self.surface, model.as_deref(), provider.as_deref())
                .map_err(|error| error.message)?;
        self.audit("bench_run", args);
        let mut runs = Vec::new();
        let mut finished = false;
        if wait
            && queued > 0
            && let Some(handle) = handle
            && let Ok(Ok(rows)) = tokio::time::timeout(BENCH_WAIT, handle).await
        {
            finished = true;
            runs = rows.into_iter().map(crate::bench::run_json).collect();
        }
        // On timeout the runs keep going; the caller can read them from the bench list.
        let mut lines = Vec::new();
        if queued == 0 {
            lines.push("nothing to benchmark: no model matches".to_string());
        } else if wait && finished {
            lines.push(format!("bench finished: {queued} run(s)"));
            for run in &runs {
                lines.push(format!(
                    "{}/{}: {}/100{}",
                    run["provider"].as_str().unwrap_or("?"),
                    run["model"].as_str().unwrap_or("?"),
                    run["score_total"].as_i64().unwrap_or(0),
                    run["ttft_ms"]
                        .as_i64()
                        .map(|ttft| format!(" ttft {ttft}ms"))
                        .unwrap_or_default()
                ));
            }
        } else if wait {
            lines.push(format!(
                "bench queued: {queued} run(s); still running after {}s",
                BENCH_WAIT.as_secs()
            ));
        } else {
            lines.push(format!("bench queued: {queued} run(s)"));
        }
        Ok(result(
            json!({"queued": queued, "finished": finished, "runs": runs}),
            lines,
        ))
    }

    async fn combo_upsert(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let Some(storage) = &self.combos else {
            return Err("combo storage is not available on this instance".to_string());
        };
        let name = str_arg(args, "name").ok_or_else(|| "name is required".to_string())?;
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err("combo names are letters, digits, `-`, `_` and `.`".to_string());
        }
        let steps = match args.get("steps") {
            Some(Value::Array(steps)) => steps
                .iter()
                .map(|step| {
                    step.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "steps must be strings".to_string())
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err("steps is required: an ordered array of model ids".to_string()),
        };
        if steps.is_empty() {
            return Err("a combo needs at least one step".to_string());
        }
        let mode = str_arg(args, "mode").unwrap_or_else(|| "fallback".to_string());
        if !matches!(mode.as_str(), "fallback" | "round-robin") {
            return Err("mode must be `fallback` or `round-robin`".to_string());
        }
        let stickiness = int_arg(args, "stickiness").unwrap_or(1).max(1) as u32;
        let force = bool_arg(args, "force");
        if !force {
            let known: HashSet<String> = self
                .surface
                .router()
                .catalog()
                .into_iter()
                .map(|entry| entry.public_id)
                .collect();
            let combos = storage.list()?;
            let mut unknown: Vec<&str> = Vec::new();
            for step in &steps {
                let is_combo = step
                    .strip_prefix("combo:")
                    .is_some_and(|name| combos.iter().any(|combo| combo.name == name))
                    || step == &format!("combo:{name}");
                if !known.contains(step) && !is_combo {
                    unknown.push(step);
                }
            }
            if !unknown.is_empty() {
                return Err(format!(
                    "not in the catalog: {}; run catalog_sync first or pass force: true",
                    unknown.join(", ")
                ));
            }
        }
        let combo = ob_router::Combo {
            name: name.clone(),
            mode: if mode == "round-robin" {
                ob_router::ComboMode::RoundRobin
            } else {
                ob_router::ComboMode::Fallback
            },
            steps,
            stickiness,
        };
        storage.upsert(combo.clone())?;
        let all = storage.list()?;
        self.surface.router().set_combos(all);
        self.audit("combo_upsert", args);
        Ok(result(
            json!({
                "name": combo.name,
                "mode": mode,
                "steps": combo.steps,
                "stickiness": combo.stickiness,
            }),
            vec![format!(
                "combo:{} saved with {} steps ({mode})",
                combo.name,
                combo.steps.len()
            )],
        ))
    }

    async fn agy_status(&self) -> Result<CallToolResult, String> {
        let Some(agy) = &self.agy else {
            return Err("agy is not available on this instance".to_string());
        };
        let value = agy.status().await?;
        let lines = vec![
            value
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("agy status")
                .to_string(),
        ];
        Ok(result(value, lines))
    }

    async fn agy_use(&self, args: &JsonObject) -> Result<CallToolResult, String> {
        let Some(agy) = &self.agy else {
            return Err("agy is not available on this instance".to_string());
        };
        let target = str_arg(args, "target");
        let value = agy
            .use_target(target.clone(), bool_arg(args, "force"))
            .await?;
        self.audit("agy_use", args);
        let lines = vec![format!(
            "agy switched to {}",
            target.unwrap_or_else(|| "the recommended profile".to_string())
        )];
        Ok(result(value, lines))
    }

    // --- helpers ------------------------------------------------------------------------

    fn audit(&self, tool: &str, args: &JsonObject) {
        self.events.emit(Event {
            ts_ms: crate::surface::now_ms(),
            level: Level::Info,
            kind: format!("mcp.{tool}"),
            provider: None,
            account_id: None,
            request_id: None,
            message: format!("mcp tool {tool} by key {}", self.key.id),
            data: json!({"key_id": self.key.id, "arguments": redact(args)}),
        });
    }

    /// TTFT p50 and success rate over 24 hours, keyed by the client-facing model id.
    fn model_stats(
        &self,
        provider: Option<&str>,
        query: &Option<String>,
    ) -> Result<HashMap<String, ModelStat>, String> {
        let filter = RequestFilter {
            since_ms: Some(crate::surface::now_ms() - DAY_MS),
            provider: provider.map(str::to_string),
            limit: LOG_SCAN_LIMIT,
            ..Default::default()
        };
        let rows = self.store.query_requests(&filter).map_err(db_error)?;
        let mut stats: HashMap<String, ModelStat> = HashMap::new();
        for row in rows {
            if let Some(query) = query
                && !row.model.to_lowercase().contains(query)
                && !row
                    .served_model
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(query)
            {
                continue;
            }
            let served_key = row
                .served_model
                .as_ref()
                .map(|served| format!("{}/{}", row.provider.clone().unwrap_or_default(), served));
            if let Some(served_key) = &served_key {
                stats.entry(served_key.clone()).or_default().add(&row);
            }
            // A request that named a combo or a bare alias is also counted under the id the
            // caller used, so both lookups work without double-counting one request.
            if served_key.as_deref() != Some(row.model.as_str()) {
                stats.entry(row.model.clone()).or_default().add(&row);
            }
        }
        Ok(stats)
    }
}

// -----------------------------------------------------------------------------------------
// Combo storage seam
// -----------------------------------------------------------------------------------------

/// Combo persistence. The binary installs the store-backed adapter, so MCP and the
/// dashboard edit the same `combos` rows.
pub trait ComboStore: Send + Sync {
    fn list(&self) -> Result<Vec<ob_router::Combo>, String>;
    fn upsert(&self, combo: ob_router::Combo) -> Result<(), String>;
}

// -----------------------------------------------------------------------------------------
// Small helpers
// -----------------------------------------------------------------------------------------

#[derive(Default)]
struct Use {
    requests: u64,
    tokens_in: u64,
    tokens_out: u64,
    tokens_cached: u64,
    tokens_reasoning: u64,
}

impl Use {
    fn add(&mut self, row: &RequestLog) {
        self.requests += 1;
        self.tokens_in += row.tokens_in;
        self.tokens_out += row.tokens_out;
        self.tokens_cached += row.tokens_cached;
        self.tokens_reasoning += row.tokens_reasoning;
    }
}

#[derive(Default)]
struct ModelStat {
    requests: u64,
    successes: u64,
    ttfts: Vec<u32>,
}

impl ModelStat {
    fn add(&mut self, row: &RequestLog) {
        self.requests += 1;
        if (200..300).contains(&row.status) {
            self.successes += 1;
        }
        if let Some(ttft) = row.ttft_ms {
            self.ttfts.push(ttft);
        }
    }

    fn success_rate(&self) -> f64 {
        if self.requests == 0 {
            return 0.0;
        }
        self.successes as f64 / self.requests as f64
    }

    fn ttft_p50(&self) -> Option<u32> {
        if self.ttfts.is_empty() {
            return None;
        }
        let mut ttfts = self.ttfts.clone();
        ttfts.sort_unstable();
        // Nearest-rank p50: with two samples the faster one is the median, not the slower.
        ttfts.get((ttfts.len() - 1) / 2).copied()
    }
}

fn tool(
    name: &'static str,
    description: &'static str,
    properties: Value,
    annotations: ToolAnnotations,
) -> Tool {
    let mut schema = Map::new();
    schema.insert("type".to_string(), json!("object"));
    if let Value::Object(properties) = properties {
        schema.insert("properties".to_string(), Value::Object(properties));
    }
    schema.insert("additionalProperties".to_string(), json!(false));
    Tool::new(name, description, schema).with_annotations(annotations)
}

fn read_annotations(open_world: bool) -> ToolAnnotations {
    ToolAnnotations::from_raw(None, Some(true), None, None, Some(open_world))
}

fn write_annotations(idempotent: bool) -> ToolAnnotations {
    ToolAnnotations::from_raw(
        None,
        Some(false),
        Some(false),
        Some(idempotent),
        Some(false),
    )
}

/// A mutating tool that reaches the outside world: `bench_run` spends upstream quota.
fn mutating_open_annotations() -> ToolAnnotations {
    ToolAnnotations::from_raw(None, Some(false), Some(false), Some(false), Some(true))
}

fn result(structured: Value, lines: Vec<String>) -> CallToolResult {
    let truncated = lines.len() > MAX_LINES;
    let mut out: Vec<String> = lines.into_iter().take(MAX_LINES).collect();
    if truncated {
        out.push("… (truncated at 100 lines; narrow the filters)".to_string());
    }
    let mut result = CallToolResult::structured(structured);
    result.content = vec![ContentBlock::text(out.join("\n"))];
    result
}

fn db_error(error: ob_store::StoreError) -> String {
    // Store errors carry SQL and paths, never secrets; the caller still gets a short reason.
    format!("store error: {error}")
}

fn log_json(row: &RequestLog) -> Value {
    json!({
        "id": row.id,
        "ts_ms": row.ts_ms,
        "key_id": row.key_id,
        "model": row.model,
        "served_model": row.served_model,
        "provider": row.provider,
        "account_id": row.account_id,
        "status": row.status,
        "error_code": row.error_code,
        "ttft_ms": row.ttft_ms,
        "duration_ms": row.duration_ms,
        "tokens_in": row.tokens_in,
        "tokens_out": row.tokens_out,
        "failovers": row.failovers,
    })
}

fn str_arg(args: &JsonObject, name: &str) -> Option<String> {
    args.get(name)
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|value| !value.is_empty())
}

fn int_arg(args: &JsonObject, name: &str) -> Option<i64> {
    args.get(name).and_then(Value::as_i64)
}

fn bool_arg(args: &JsonObject, name: &str) -> bool {
    args.get(name).and_then(Value::as_bool).unwrap_or(false)
}

/// Parses the `since` shorthand. A bare number of minutes is accepted too.
fn parse_since(value: &str) -> Result<i64, String> {
    let value = value.trim();
    if let Some(minutes) = value.strip_suffix('m')
        && let Ok(minutes) = minutes.parse::<i64>()
    {
        return Ok(minutes * 60 * 1_000);
    }
    if let Some(hours) = value.strip_suffix('h')
        && let Ok(hours) = hours.parse::<i64>()
    {
        return Ok(hours * HOUR_MS);
    }
    if let Some(days) = value.strip_suffix('d')
        && let Ok(days) = days.parse::<i64>()
    {
        return Ok(days * DAY_MS);
    }
    Err(format!(
        "since must look like 30m, 24h, 7d or 30d, not `{value}`"
    ))
}

fn status_name(status: AccountStatus) -> &'static str {
    match status {
        AccountStatus::Active => "active",
        AccountStatus::Cooling => "cooling",
        AccountStatus::Expired => "expired",
        AccountStatus::Exhausted => "exhausted",
        AccountStatus::Degraded => "degraded",
        AccountStatus::Quarantined => "quarantined",
        AccountStatus::Paused => "paused",
        AccountStatus::Unknown => "unknown",
    }
}

fn until(ts_ms: i64) -> String {
    let left = ts_ms - crate::surface::now_ms();
    if left <= 0 {
        return "now".to_string();
    }
    let minutes = left / 60_000;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 48 {
        return format!("{hours}h");
    }
    format!("{}d", hours / 24)
}

fn until_back(ts_ms: i64) -> String {
    let age = crate::surface::now_ms() - ts_ms;
    let minutes = age / 60_000;
    if minutes < 1 {
        return "now".to_string();
    }
    if minutes < 60 {
        return format!("{minutes}m ago");
    }
    let hours = minutes / 60;
    if hours < 48 {
        return format!("{hours}h ago");
    }
    format!("{}d ago", hours / 24)
}

/// Arguments land in the event log; values that name a secret are replaced outright.
fn redact(args: &JsonObject) -> Value {
    let mut out = Map::new();
    for (key, value) in args {
        let lowered = key.to_lowercase();
        if ["token", "secret", "password", "credential", "cookie"]
            .iter()
            .any(|needle| lowered.contains(needle))
        {
            out.insert(key.clone(), json!("[redacted]"));
        } else {
            out.insert(key.clone(), value.clone());
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests;
