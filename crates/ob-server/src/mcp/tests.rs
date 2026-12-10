//! HTTP tests for the MCP endpoint run the real axum router over `oneshot`, so auth,
//! middleware and JSON-RPC framing are the production ones. No network, no live state.

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode, header},
};
use ob_core::{AccountStatus, Caps, EventSink, Model, Quota, QuotaBucket, Secret};
use ob_router::RouterConfig;
use ob_store::{MasterKey, MasterKeySource, NewAccount, RequestFilter, RequestLog, Scope, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

use super::*;
use crate::{Ctx, ServerConfig, build, surface::Surface};

struct Harness {
    _dir: TempDir,
    store: Store,
    surface: Surface,
    app: Router,
    token: String,
    key_id: String,
}

fn harness(scopes: Vec<Scope>) -> Harness {
    let dir = tempfile::tempdir().expect("tempdir");
    let key = MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key")))
        .expect("master key");
    let store = Store::open(&dir.path().join("onebridge.db"), key).expect("store");
    let events = crate::EventBus::new(store.clone(), 64);
    let surface = Surface::for_test(store.clone(), Arc::new(events), RouterConfig::default());
    let config = ServerConfig {
        bind: "127.0.0.1:0".parse().expect("bind"),
        admin_key: None,
        cf_access: None,
        body_limit: 8 * 1024 * 1024,
        browser_login: false,
        host_name: "test-host".to_string(),
        public_api: false,
    };
    let ctx = Ctx::for_test(config, store.clone(), surface.clone());
    let app = build(ctx);
    let (api_key, secret) = store.create_api_key("mcp-test", scopes).expect("api key");
    Harness {
        _dir: dir,
        store,
        surface,
        app,
        token: secret.expose_str().expect("token text").to_string(),
        key_id: api_key.id,
    }
}

async fn rpc(harness: &Harness, body: Value) -> (StatusCode, Value) {
    rpc_with(harness, &harness.token, body, &[]).await
}

async fn rpc_with(
    harness: &Harness,
    token: &str,
    body: Value,
    extra: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, "localhost")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    for (name, value) in extra {
        request = request.header(*name, *value);
    }
    let response = harness
        .app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).expect("request"))
        .await
        .expect("router");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("body");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json")
    };
    (status, value)
}

fn call(id: u64, name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
}

fn list(id: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/list", "params": {}})
}

fn result(value: &Value) -> &Value {
    value.get("result").expect("a JSON-RPC result")
}

fn tool_names(value: &Value) -> Vec<String> {
    result(value)
        .get("tools")
        .and_then(Value::as_array)
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .map(str::to_string)
        .collect()
}

fn structured(value: &Value) -> &Value {
    let result = result(value);
    result
        .get("structuredContent")
        .or_else(|| result.get("structured_content"))
        .expect("structuredContent")
}

fn text(value: &Value) -> String {
    result(value)["content"][0]["text"]
        .as_str()
        .expect("text content")
        .to_string()
}

fn is_error(value: &Value) -> bool {
    result(value)["isError"].as_bool().unwrap_or(false)
        || result(value)["is_error"].as_bool().unwrap_or(false)
}

fn add_account(store: &Store, name: &str, label: Option<&str>) -> String {
    store
        .upsert_account(NewAccount {
            provider: "freepi".to_string(),
            name: name.to_string(),
            identity: None,
            label: label.map(str::to_string),
            group: None,
            plan: None,
            proxy_url: None,
            secret: Secret::new(b"session".to_vec()),
            meta: json!({}),
        })
        .expect("account")
        .0
}

fn request_log(id: &str, model: &str, status: u16, ttft_ms: u32) -> RequestLog {
    RequestLog {
        id: id.to_string(),
        ts_ms: crate::surface::now_ms(),
        key_id: Some("key-1".to_string()),
        model: model.to_string(),
        served_model: Some(model.rsplit('/').next().unwrap_or(model).to_string()),
        routed_model: None,
        provider: Some("freepi".to_string()),
        account_id: None,
        prompt_id: None,
        prompt_version: None,
        status,
        error_code: None,
        ttft_ms: Some(ttft_ms),
        duration_ms: 500,
        tokens_in: 10,
        tokens_out: 20,
        tokens_cached: 2,
        tokens_reasoning: 1,
        failovers: 0,
    }
}

/// `log_request` is fire-and-forget; a queued write behind it flushes the writer queue.
fn flush(store: &Store) {
    store
        .set_setting("test.flush", &json!(true))
        .expect("flush");
}

#[tokio::test]
async fn initialize_handshake_then_tool_list() {
    let harness = harness(vec![Scope::Mcp]);
    let (status, value) = rpc(
        &harness,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test-client", "version": "1"}
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let result = result(&value);
    assert_eq!(result["serverInfo"]["name"], "onebridge");
    assert!(result["capabilities"]["tools"].is_object(), "{value}");

    let (status, value) = rpc(&harness, list(2)).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!tool_names(&value).is_empty());
}

#[tokio::test]
async fn read_key_sees_read_tools_only() {
    let harness = harness(vec![Scope::Mcp]);
    let (status, value) = rpc(&harness, list(1)).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let names = tool_names(&value);
    for expected in ["status", "quota", "models", "logs", "usage", "test_model"] {
        assert!(
            names.contains(&expected.to_string()),
            "{expected}: {names:?}"
        );
    }
    for hidden in [
        "account_action",
        "catalog_sync",
        "combo_upsert",
        "bench_run",
    ] {
        assert!(
            !names.contains(&hidden.to_string()),
            "{hidden} leaked into a read key: {names:?}"
        );
    }
}

#[tokio::test]
async fn admin_key_sees_mutating_tools() {
    let harness = harness(vec![Scope::Mcp, Scope::McpAdmin]);
    let (status, value) = rpc(&harness, list(1)).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let names = tool_names(&value);
    for expected in [
        "account_action",
        "catalog_sync",
        "combo_upsert",
        "bench_run",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "{expected}: {names:?}"
        );
    }
}

#[tokio::test]
async fn key_without_mcp_scope_is_forbidden() {
    let harness = harness(vec![Scope::Pool]);
    let (status, value) = rpc(&harness, list(1)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{value}");
    assert_eq!(value["error"]["code"], "scope_denied");
}

#[tokio::test]
async fn missing_key_is_unauthorized_and_query_keys_are_refused() {
    let harness = harness(vec![Scope::Mcp]);
    let (status, value) = rpc_with(&harness, "", list(1), &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{value}");
    assert_eq!(value["error"]["code"], "invalid_api_key");

    let request = Request::builder()
        .method("POST")
        .uri(format!("/mcp?key={}", harness.token))
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(list(1).to_string()))
        .expect("request");
    let response = harness.app.clone().oneshot(request).await.expect("router");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn tunnel_requests_are_not_a_route() {
    let harness = harness(vec![Scope::Mcp]);
    let (status, value) = rpc_with(&harness, &harness.token, list(1), &[("cf-ray", "abc")]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{value}");
}

#[tokio::test]
async fn calls_are_rate_limited_per_key() {
    let harness = harness(vec![Scope::Mcp]);
    for id in 0..60 {
        let (status, value) = rpc(&harness, list(id)).await;
        assert_eq!(status, StatusCode::OK, "call {id}: {value}");
    }
    let (status, value) = rpc(&harness, list(61)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{value}");
    assert_eq!(value["error"]["code"], "rate_limited");
}

#[tokio::test]
async fn status_reports_accounts_and_providers() {
    let harness = harness(vec![Scope::Mcp]);
    add_account(&harness.store, "primary", Some("team"));
    let (status, value) = rpc(&harness, call(2, "status", json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    let providers = structured(&value)["providers"]
        .as_array()
        .expect("providers");
    assert!(
        providers.iter().any(|provider| {
            provider["provider"] == "freepi" && provider["accounts"]["active"] == 1
        }),
        "{value}"
    );
}

#[tokio::test]
async fn quota_reports_buckets_and_reserve() {
    let harness = harness(vec![Scope::Mcp]);
    let id = add_account(&harness.store, "primary", None);
    harness
        .store
        .save_quota(
            &ob_core::AccountId(id.clone()),
            &Quota {
                buckets: vec![QuotaBucket {
                    bucket: "5h".to_string(),
                    group: None,
                    remaining: 0.08,
                    total: None,
                    reset_at_ms: Some(crate::surface::now_ms() + 3_600_000),
                    synthetic: false,
                }],
            },
        )
        .expect("quota");
    let (status, value) = rpc(&harness, call(3, "quota", json!({"account": id}))).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let accounts = structured(&value)["accounts"].as_array().expect("accounts");
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["buckets"][0]["bucket"], "5h");
    assert_eq!(accounts[0]["buckets"][0]["below_reserve"], true);
}

#[tokio::test]
async fn models_search_with_ttft_and_success_rate() {
    let harness = harness(vec![Scope::Mcp]);
    harness
        .store
        .sync_models(
            "freepi",
            &[Model {
                id: "glm-4.6".to_string(),
                display: Some("GLM 4.6".to_string()),
                context: Some(200_000),
                caps: Caps {
                    tools: ob_core::Cap::Yes,
                    vision: ob_core::Cap::No,
                    reasoning: ob_core::Cap::Unknown,
                    flags: Default::default(),
                },
            }],
        )
        .expect("catalog");
    // The tool lists only models that passed the health sweep.
    harness
        .store
        .record_model_health(
            "freepi",
            "glm-4.6",
            ob_store::ModelHealth::Pass,
            crate::surface::now_ms(),
        )
        .expect("health");
    assert!(
        harness
            .store
            .log_request(request_log("r-1", "freepi/glm-4.6", 200, 120))
    );
    assert!(
        harness
            .store
            .log_request(request_log("r-2", "freepi/glm-4.6", 502, 200))
    );
    flush(&harness.store);
    let (status, value) = rpc(
        &harness,
        call(4, "models", json!({"query": "glm", "capability": "tools"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let models = structured(&value)["models"].as_array().expect("models");
    assert_eq!(models.len(), 1, "{value}");
    assert_eq!(models[0]["id"], "freepi/glm-4.6");
    assert_eq!(models[0]["state"], "new");
    assert_eq!(models[0]["ttft_p50_ms"], 120);
    assert_eq!(models[0]["requests_24h"], 2);
    assert!(text(&value).contains("ttft"));
}

#[tokio::test]
async fn logs_and_usage_read_metadata_only() {
    let harness = harness(vec![Scope::Mcp]);
    assert!(
        harness
            .store
            .log_request(request_log("r-1", "freepi/glm-4.6", 200, 120))
    );
    flush(&harness.store);
    let (status, value) = rpc(&harness, call(5, "logs", json!({"since": "1h"}))).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let requests = structured(&value)["requests"].as_array().expect("requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], "freepi/glm-4.6");
    assert!(requests[0].get("prompt").is_none());

    let (status, value) = rpc(&harness, call(6, "usage", json!({"period": "24h"}))).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(structured(&value)["requests"], 1);
    assert_eq!(structured(&value)["tokens_out"], 20);
}

#[tokio::test]
async fn rate_limiter_window_survives_the_tool_path() {
    // `test_model` is stricter than the global call limiter and must refuse the 11th call
    // without reaching a provider at all (there is none configured in this test).
    let harness = harness(vec![Scope::Mcp]);
    for id in 0..10 {
        let (status, value) = rpc(
            &harness,
            call(10 + id, "test_model", json!({"model": "freepi/missing"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "call {id}: {value}");
        assert!(is_error(&value), "no provider means a tool error: {value}");
    }
    let (status, value) = rpc(
        &harness,
        call(30, "test_model", json!({"model": "freepi/missing"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(is_error(&value));
    assert!(text(&value).contains("limited to 10"), "{value}");
}

#[tokio::test]
async fn account_action_pauses_and_writes_an_audit_event() {
    let harness = harness(vec![Scope::Mcp, Scope::McpAdmin]);
    let id = add_account(&harness.store, "primary", None);
    let (status, value) = rpc(
        &harness,
        call(
            7,
            "account_action",
            json!({"action": "pause", "account": id}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    let row = harness
        .store
        .list_accounts()
        .expect("accounts")
        .into_iter()
        .find(|row| row.id.0 == id)
        .expect("account");
    assert!(row.disabled);

    flush(&harness.store);
    let event = harness
        .store
        .recent_events(10)
        .expect("events")
        .into_iter()
        .find(|event| event.kind == "mcp.account_action")
        .expect("audit event");
    assert_eq!(event.data["key_id"], harness.key_id);
    assert_eq!(event.data["arguments"]["action"], "pause");
}

#[tokio::test]
async fn catalog_sync_is_audited() {
    let harness = harness(vec![Scope::Mcp, Scope::McpAdmin]);
    let (status, value) = rpc(&harness, call(8, "catalog_sync", json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    flush(&harness.store);
    let event = harness
        .store
        .recent_events(10)
        .expect("events")
        .into_iter()
        .find(|event| event.kind == "mcp.catalog_sync")
        .expect("audit event");
    assert_eq!(event.data["key_id"], harness.key_id);
}

#[tokio::test]
async fn combo_upsert_refuses_unknown_steps_unless_forced() {
    let harness = harness(vec![Scope::Mcp, Scope::McpAdmin]);
    let (status, value) = rpc(
        &harness,
        call(
            9,
            "combo_upsert",
            json!({"name": "fast", "steps": ["nope/model"]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(is_error(&value), "{value}");
    assert!(text(&value).contains("not in the catalog"), "{value}");

    let (status, value) = rpc(
        &harness,
        call(
            10,
            "combo_upsert",
            json!({"name": "fast", "steps": ["nope/model"], "mode": "round-robin", "stickiness": 3, "force": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    assert_eq!(structured(&value)["name"], "fast");
    let saved = harness.store.combos().expect("combos");
    assert_eq!(saved[0].name, "fast");
    assert_eq!(saved[0].mode, "round-robin");
    assert!(
        harness
            .surface
            .router()
            .catalog()
            .iter()
            .any(|entry| entry.public_id == "combo:fast"),
        "the live router must see the new combo"
    );
}

// --- peer forwarding (M6) ----------------------------------------------------------------

type Seen = Arc<std::sync::Mutex<Vec<String>>>;

fn note(seen: &Seen, headers: &HeaderMap) {
    let key = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    seen.lock().expect("seen").push(key);
}

async fn peer_overview(
    axum::extract::State(seen): axum::extract::State<Seen>,
    headers: HeaderMap,
) -> axum::Json<Value> {
    note(&seen, &headers);
    axum::Json(json!({
        "today": {"requests": 4, "tokens": 1000, "error_rate": 0.0, "ttft_p50_ms": 120},
        "per_minute": [],
        "providers": [
            {"id": "freepi", "display": "FreePi", "health": "healthy",
             "accounts_ready": 1, "accounts_total": 1},
            {"id": "gemini", "display": "Gemini", "health": "down",
             "accounts_ready": 0, "accounts_total": 1}
        ],
        "attention": [{
            "kind": "quota_low", "provider": "freepi", "account_id": "acc-1",
            "account_name": "dewi", "message": "5h below reserve", "ts_ms": 1
        }],
        "activity": []
    }))
}

async fn peer_accounts(
    axum::extract::State(seen): axum::extract::State<Seen>,
    headers: HeaderMap,
) -> axum::Json<Value> {
    note(&seen, &headers);
    axum::Json(json!([
        {
            "id": "acc-1", "provider": "freepi", "name": "dewi", "label": "team",
            "plan": "free", "status": "active",
            "quota": [{
                "bucket": "5h", "group": null, "remaining": 0.05, "total": null,
                "reset_at_ms": null, "synthetic": false
            }]
        },
        {
            "id": "acc-2", "provider": "gemini", "name": "other", "label": null,
            "plan": null, "status": "cooling", "quota": []
        }
    ]))
}

async fn peer_models(
    axum::extract::State(seen): axum::extract::State<Seen>,
    headers: HeaderMap,
) -> axum::Json<Value> {
    note(&seen, &headers);
    axum::Json(json!([
        {
            "id": "freepi/glm-4.6", "provider": "freepi", "upstream_id": "glm-4.6",
            "display": "GLM 4.6", "context": 200000,
            "caps": {"tools": true, "vision": false, "reasoning": "unknown"},
            "status": "ok", "new": true, "gone": false, "last_seen_ms": 1
        },
        {
            "id": "gemini/g2", "provider": "gemini", "upstream_id": "g2",
            "display": "G2", "context": 1000,
            "caps": {"tools": false, "vision": true, "reasoning": "no"},
            "status": "ok", "new": false, "gone": false, "last_seen_ms": 1
        }
    ]))
}

async fn peer_requests(
    axum::extract::State(seen): axum::extract::State<Seen>,
    headers: HeaderMap,
) -> axum::Json<Value> {
    note(&seen, &headers);
    axum::Json(json!({
        "items": [
            {
                "id": "r-1", "ts_ms": 1, "key_id": "key-1", "key_name": "cli",
                "model": "freepi/glm-4.6", "served_model": "glm-4.6",
                "provider": "freepi", "account_id": "acc-1", "account_name": "dewi",
                "status": "ok", "error_code": null, "ttft_ms": 120, "duration_ms": 500,
                "tokens": {"in": 10, "out": 20, "cached": 2, "reasoning": 1},
                "failovers": 0
            },
            {
                "id": "r-2", "ts_ms": 2, "key_id": "key-1", "key_name": "cli",
                "model": "freepi/glm-4.6", "served_model": "glm-4.6",
                "provider": "freepi", "account_id": null, "account_name": null,
                "status": "error", "error_code": "rate_limited", "ttft_ms": null,
                "duration_ms": 20,
                "tokens": {"in": 10, "out": 20, "cached": 2, "reasoning": 1},
                "failovers": 1
            }
        ],
        "next_cursor": null
    }))
}

async fn peer_usage(
    axum::extract::State(seen): axum::extract::State<Seen>,
    headers: HeaderMap,
) -> axum::Json<Value> {
    note(&seen, &headers);
    axum::Json(json!({
        "totals": {
            "requests": 3, "tokens_in": 30, "tokens_out": 60, "tokens_cached": 3,
            "tokens_reasoning": 1, "error_rate": 0.0, "ttft_p50_ms": 100
        },
        "daily": [],
        "by_provider": [{"provider": "freepi", "requests": 3, "tokens": 90}],
        "by_model": [{
            "model": "glm-4.6", "provider": "freepi", "requests": 3, "tokens": 90,
            "success_rate": 1.0, "ttft_p50_ms": 100, "tokens_per_s": 10.0
        }]
    }))
}

async fn fake_peer() -> (String, Seen) {
    let seen: Seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/api/admin/overview", axum::routing::get(peer_overview))
        .route("/api/admin/accounts", axum::routing::get(peer_accounts))
        .route("/api/admin/models", axum::routing::get(peer_models))
        .route("/api/admin/requests", axum::routing::get(peer_requests))
        .route("/api/admin/usage", axum::routing::get(peer_usage))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), seen)
}

fn add_peer(store: &Store, id: &str, url: &str, last_seen_ms: Option<i64>) {
    store
        .upsert_peer(
            id,
            "fake peer",
            url,
            Some(&Secret::new(b"peer-secret".to_vec())),
            None,
            None,
        )
        .expect("peer");
    if let Some(last_seen_ms) = last_seen_ms {
        store
            .set_peer_status(id, "down", Some(last_seen_ms))
            .expect("peer status");
    }
}

#[tokio::test]
async fn peer_argument_forwards_read_tools_to_the_peer_admin_api() {
    let harness = harness(vec![Scope::Mcp]);
    let (url, seen) = fake_peer().await;
    let peer_id = format!("peer-{}", uuid::Uuid::new_v4());
    add_peer(&harness.store, &peer_id, &url, None);

    let (status, value) = rpc(
        &harness,
        call(
            201,
            "status",
            json!({"peer": peer_id, "provider": "freepi"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    let providers = structured(&value)["providers"]
        .as_array()
        .expect("providers");
    assert_eq!(providers.len(), 1, "{value}");
    assert_eq!(providers[0]["provider"], "freepi");
    assert_eq!(
        structured(&value)["peer"]["endpoint"],
        "GET /api/admin/overview"
    );

    let (status, value) = rpc(
        &harness,
        call(202, "quota", json!({"peer": peer_id, "label": "team"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    let accounts = structured(&value)["accounts"].as_array().expect("accounts");
    assert_eq!(accounts.len(), 1, "{value}");
    assert_eq!(accounts[0]["buckets"][0]["bucket"], "5h");
    assert_eq!(accounts[0]["buckets"][0]["below_reserve"], true);
    assert_eq!(
        structured(&value)["peer"]["endpoint"],
        "GET /api/admin/accounts"
    );

    let (status, value) = rpc(
        &harness,
        call(203, "models", json!({"peer": peer_id, "query": "glm"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    let models = structured(&value)["models"].as_array().expect("models");
    assert_eq!(models.len(), 1, "{value}");
    assert_eq!(models[0]["id"], "freepi/glm-4.6");
    assert_eq!(models[0]["state"], "new");
    assert_eq!(
        structured(&value)["peer"]["endpoint"],
        "GET /api/admin/models"
    );

    let (status, value) = rpc(
        &harness,
        call(204, "logs", json!({"peer": peer_id, "since": "1h"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    let requests = structured(&value)["requests"].as_array().expect("requests");
    assert_eq!(requests.len(), 2, "{value}");
    assert!(requests[0].get("prompt").is_none());
    assert_eq!(requests[0]["provider"], "freepi");

    let (status, value) = rpc(
        &harness,
        call(205, "usage", json!({"peer": peer_id, "period": "24h"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    assert_eq!(structured(&value)["requests"], 2);
    assert_eq!(structured(&value)["tokens_in"], 20);
    assert_eq!(structured(&value)["tokens_out"], 40);
    let endpoint = structured(&value)["peer"]["endpoint"]
        .as_str()
        .expect("endpoint");
    assert!(
        endpoint.starts_with("GET /api/admin/requests?since_ms="),
        "{endpoint}"
    );
    assert!(endpoint.contains("limit=500"), "{endpoint}");

    let keys = seen.lock().expect("seen").clone();
    assert!(keys.len() >= 5, "{keys:?}");
    assert!(
        keys.iter().all(|key| key == "Bearer peer-secret"),
        "{keys:?}"
    );
}

#[tokio::test]
async fn peer_usage_week_uses_the_peer_usage_endpoint() {
    let harness = harness(vec![Scope::Mcp]);
    let (url, _seen) = fake_peer().await;
    let peer_id = format!("peer-{}", uuid::Uuid::new_v4());
    add_peer(&harness.store, &peer_id, &url, None);
    let (status, value) = rpc(
        &harness,
        call(206, "usage", json!({"peer": peer_id, "period": "7d"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    assert_eq!(structured(&value)["requests"], 3);
    assert_eq!(structured(&value)["tokens_in"], 30);
    assert_eq!(structured(&value)["groups"][0]["model"], "glm-4.6");
    assert_eq!(
        structured(&value)["peer"]["endpoint"],
        "GET /api/admin/usage?days=7"
    );
}

#[tokio::test]
async fn peer_argument_with_an_unknown_id_is_a_tool_error() {
    let harness = harness(vec![Scope::Mcp]);
    let (status, value) = rpc(&harness, call(210, "status", json!({"peer": "nope"}))).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(is_error(&value), "{value}");
    assert_eq!(text(&value), "unknown peer");
}

#[tokio::test]
async fn peer_down_names_the_peer_and_last_seen_time() {
    let harness = harness(vec![Scope::Mcp]);
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = closed.local_addr().expect("addr");
    drop(closed);
    let peer_id = format!("dead-{}", uuid::Uuid::new_v4());
    let last_seen = crate::surface::now_ms() - 12 * 60 * 1_000;
    add_peer(
        &harness.store,
        &peer_id,
        &format!("http://{addr}"),
        Some(last_seen),
    );

    for id in 211..214 {
        let (status, value) = rpc(
            &harness,
            call(id, "quota", json!({"peer": peer_id.clone()})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert!(is_error(&value), "{value}");
        let message = text(&value);
        assert!(message.contains(&peer_id), "{message}");
        assert!(message.contains("last seen"), "{message}");
    }

    let (status, value) = rpc(&harness, call(214, "quota", json!({"peer": peer_id}))).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(is_error(&value), "{value}");
    assert!(text(&value).contains("circuit open"), "{value}");
    assert!(text(&value).contains("last seen"), "{value}");
}

// --- optional tool providers -------------------------------------------------------------

#[derive(Clone)]
struct FakeMedia;

impl MediaProvider for FakeMedia {
    fn tools(&self) -> Vec<Tool> {
        vec![tool(
            "web_search",
            "fake search",
            json!({"q": {"type": "string"}}),
            read_annotations(true),
        )]
    }

    fn call(&self, tool: String, _arguments: JsonObject) -> BoxFuture<'static, MediaResult> {
        Box::pin(async move {
            Ok(super::result(
                json!({"tool": tool, "url": "/v1/media/1"}),
                vec![format!("{tool} ok")],
            ))
        })
    }
}

#[derive(Clone)]
struct FakeAgy;

impl AgyAdmin for FakeAgy {
    fn status(&self) -> BoxFuture<'static, Result<Value, String>> {
        Box::pin(async move { Ok(json!({"summary": "two profiles", "profiles": ["a", "b"]})) })
    }

    fn use_target(
        &self,
        target: Option<String>,
        _force: bool,
    ) -> BoxFuture<'static, Result<Value, String>> {
        Box::pin(async move { Ok(json!({"target": target})) })
    }
}

struct Silent;

impl EventSink for Silent {
    fn emit(&self, _event: Event) {}
}

fn direct_server(
    store: &Store,
    surface: &Surface,
    admin: bool,
    media: Option<Arc<dyn MediaProvider>>,
    agy: Option<Arc<dyn AgyAdmin>>,
) -> McpServer {
    McpServer {
        key: McpKey {
            id: "direct-key".to_string(),
            admin,
        },
        store: store.clone(),
        surface: surface.clone(),
        events: Arc::new(Silent),
        media,
        agy,
        peers: None,
        combos: Some(Arc::new(TableComboStore::new(store.clone()))),
    }
}

#[test]
fn media_and_agy_tools_exist_only_when_installed() {
    let harness = harness(vec![Scope::Mcp]);
    let plain = direct_server(&harness.store, &harness.surface, false, None, None);
    let names: Vec<String> = plain
        .tools()
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect();
    assert!(!names.iter().any(|name| name == "web_search"));
    assert!(!names.iter().any(|name| name == "agy_status"));

    let equipped = direct_server(
        &harness.store,
        &harness.surface,
        false,
        Some(Arc::new(FakeMedia)),
        Some(Arc::new(FakeAgy)),
    );
    let names: Vec<String> = equipped
        .tools()
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect();
    assert!(names.iter().any(|name| name == "web_search"));
    assert!(names.iter().any(|name| name == "agy_status"));
    assert!(!names.iter().any(|name| name == "agy_use"), "read key");
}

#[tokio::test]
async fn media_web_search_runs_through_the_handler() {
    let harness = harness(vec![Scope::Mcp]);
    let server = direct_server(
        &harness.store,
        &harness.surface,
        false,
        Some(Arc::new(FakeMedia)),
        None,
    );
    let value = server
        .dispatch("web_search", &serde_json::Map::new())
        .await
        .expect("media call");
    assert_eq!(
        value.structured_content.expect("structured")["url"],
        "/v1/media/1"
    );
}

#[test]
fn result_text_is_capped_at_one_hundred_lines() {
    let lines: Vec<String> = (0..150).map(|line| format!("line {line}")).collect();
    let value = super::result(json!({"ok": true}), lines);
    let text = value.content[0].as_text().expect("text").text.clone();
    assert_eq!(text.lines().count(), 101);
    assert!(text.contains("truncated at 100 lines"));
}

#[test]
fn only_one_call_window_exhausts_at_sixty() {
    let mut window = Window::default();
    for _ in 0..CALLS_PER_MINUTE {
        window.allow(CALLS_PER_MINUTE).expect("under the limit");
    }
    let wait = window.allow(CALLS_PER_MINUTE).expect_err("over the limit");
    assert!(wait <= Duration::from_secs(60));
}

#[test]
fn account_status_names_are_stable() {
    assert_eq!(status_name(AccountStatus::Cooling), "cooling");
    assert_eq!(status_name(AccountStatus::Quarantined), "quarantined");
}

#[test]
fn since_shorthand_parses_and_rejects_nonsense() {
    assert_eq!(parse_since("30m").expect("minutes"), 30 * 60 * 1_000);
    assert_eq!(parse_since("7d").expect("days"), 7 * DAY_MS);
    assert!(parse_since("yesterday").is_err());
}

#[test]
fn audit_arguments_never_carry_secrets() {
    let args = json!({"bot_token": "123:abc", "password": "x", "model": "a/b"});
    let redacted = redact(args.as_object().expect("object"));
    assert_eq!(redacted["bot_token"], "[redacted]");
    assert_eq!(redacted["password"], "[redacted]");
    assert_eq!(redacted["model"], "a/b");
}

// Keep imports honest: these are only used through the types above.
#[allow(dead_code)]
fn _uses(store: &Store) -> bool {
    store
        .query_requests(&RequestFilter {
            limit: 1,
            ..Default::default()
        })
        .is_ok()
}

// --- bench_run (M6) ----------------------------------------------------------------------

fn add_catalog_model(store: &Store, provider: &str, id: &str) {
    store
        .sync_models(
            provider,
            &[Model {
                id: id.to_string(),
                display: None,
                context: Some(1_000),
                caps: Caps {
                    tools: ob_core::Cap::Yes,
                    vision: ob_core::Cap::No,
                    reasoning: ob_core::Cap::Unknown,
                    flags: Default::default(),
                },
            }],
        )
        .expect("catalog");
}

#[tokio::test]
async fn bench_run_queues_through_the_admin_path_and_reports_scores() {
    let harness = harness(vec![Scope::Mcp, Scope::McpAdmin]);
    add_catalog_model(&harness.store, "freepi", "glm-4.6");
    let (status, value) = rpc(
        &harness,
        call(
            101,
            "bench_run",
            json!({"model": "freepi/glm-4.6", "wait": true}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    assert_eq!(structured(&value)["queued"], 1);
    assert_eq!(structured(&value)["finished"], true);
    assert_eq!(structured(&value)["runs"][0]["model"], "glm-4.6");
    assert_eq!(structured(&value)["runs"][0]["provider"], "freepi");
    assert!(structured(&value)["runs"][0]["score_total"].is_i64());

    flush(&harness.store);
    let event = harness
        .store
        .recent_events(10)
        .expect("events")
        .into_iter()
        .find(|event| event.kind == "mcp.bench_run")
        .expect("audit event");
    assert_eq!(event.data["key_id"], harness.key_id);
    assert_eq!(event.data["arguments"]["model"], "freepi/glm-4.6");
}

#[tokio::test]
async fn bench_run_without_wait_returns_the_queue_count() {
    let harness = harness(vec![Scope::Mcp, Scope::McpAdmin]);
    add_catalog_model(&harness.store, "freepi", "glm-4.6");
    let (status, value) = rpc(
        &harness,
        call(102, "bench_run", json!({"provider": "freepi"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(!is_error(&value), "{value}");
    assert_eq!(structured(&value)["queued"], 1);
    assert_eq!(structured(&value)["finished"], false);
    assert!(
        structured(&value)["runs"]
            .as_array()
            .expect("runs")
            .is_empty()
    );
}

#[tokio::test]
async fn bench_run_refuses_an_unknown_model() {
    let harness = harness(vec![Scope::Mcp, Scope::McpAdmin]);
    let (status, value) = rpc(
        &harness,
        call(103, "bench_run", json!({"model": "nope/model"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(is_error(&value), "{value}");
    assert!(text(&value).contains("unknown model"), "{value}");
}
