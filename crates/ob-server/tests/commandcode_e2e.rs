//! Command Code end-to-end (owner: "seharusnya command code via auth by api key").
//!
//! Drives the real `CommandcodeProvider` against a fake upstream through the same admin and
//! `/p/commandcode/v1` routes the dashboard uses: a pasted key is checked, the catalog seeds
//! the account's model set, `/p/commandcode/v1/models` lists it, and a chat reaches the
//! upstream with the old bridge's exact headers. No network, no real key.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use ob_commandcode::{CATALOG_PATH, CHECK_PATH, CommandcodeConfig, CommandcodeProvider};
use ob_core::testkit::{FakeUpstream, Fixture};
use ob_core::{Provider, Secret};
use ob_router::RouterConfig;
use ob_server::{AppState, EventBus, ServerConfig, surface::Assembly};
use ob_store::{MasterKey, MasterKeySource, Scope, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const ADMIN_KEY: &str = "admin-test-key";
const GENERATE_PATH: &str = "/alpha/generate";
const TEXT: &str =
    include_str!("../../providers/commandcode/tests/fixtures/commandcode-text.ndjson");
const CATALOG: &str = r#"{"object":"list","data":[
    {"id":"deepseek/deepseek-v4-flash","name":"DeepSeek V4 Flash","context_length":1000000},
    {"id":"commandcode/live-only-model","name":"Live Only Model","context_length":256000}
]}"#;

struct Harness {
    _dir: TempDir,
    router: Router,
    token: String,
    store: Store,
    surface: ob_server::surface::Surface,
}

impl Harness {
    /// Marks every catalog model as having passed the health sweep, the way a sweep would
    /// after a successful probe (PRD §5.6.2), so the client lists can be compared.
    fn pass_health_sweep(&self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        for row in self.store.list_models(None).unwrap() {
            self.store
                .record_model_health(&row.provider, &row.id, ob_store::ModelHealth::Pass, now)
                .unwrap();
        }
        self.surface.refresh_router_data().unwrap();
    }
}

fn provider(upstream: &FakeUpstream) -> Arc<CommandcodeProvider> {
    Arc::new(
        CommandcodeProvider::new(CommandcodeConfig {
            generate_url: format!("{}{GENERATE_PATH}", upstream.base_url()),
            catalog_url: format!("{}{CATALOG_PATH}", upstream.base_url()),
            check_url: format!("{}{CHECK_PATH}", upstream.base_url()),
            ..CommandcodeConfig::default()
        })
        .expect("provider"),
    )
}

async fn harness(provider: Arc<CommandcodeProvider>) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let key =
        MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key"))).unwrap();
    let store = Store::open(&dir.path().join("onebridge.db"), key).unwrap();
    let events = Arc::new(EventBus::new(store.clone(), 256));
    let surface = ob_server::surface::Surface::assemble(Assembly {
        store: store.clone(),
        events,
        router_config: RouterConfig::default(),
        providers: vec![ob_server::surface::BuiltinProvider {
            provider: provider as Arc<dyn Provider>,
            kind: "commandcode".to_string(),
            display: "Command Code".to_string(),
        }],
        enabled: vec!["commandcode".to_string()],
        instance_factory: None,
        importers: BTreeMap::new(),
        session_reset: None,
        notifier: None,
        media: None,
        lease: None,
        importer: None,
        utc_offset_minutes: 0,
        server: ob_server::surface::ServerInfo {
            bind: "127.0.0.1".to_string(),
            port: 20192,
            admin_key_set: true,
            admin_key_origin: "config".to_string(),
            master_key_source: "file".to_string(),
            master_key_file: Some(dir.path().join("master.key").display().to_string()),
            egress_env: Vec::new(),
        },
    })
    .await
    .expect("surface");
    let (_, token) = store.create_api_key("test", vec![Scope::Pool]).unwrap();
    let token = token.expose_str().unwrap().to_string();
    let config = ServerConfig {
        bind: "127.0.0.1:20192".parse().unwrap(),
        admin_key: Some(Secret::new(ADMIN_KEY.as_bytes().to_vec())),
        cf_access: None,
        body_limit: 8 * 1024 * 1024,
        browser_login: false,
        host_name: "test-host".to_string(),
    };
    let app_events = EventBus::new(store.clone(), 64);
    let router = ob_server::app(AppState {
        store: store.clone(),
        events: app_events,
        config: Arc::new(config),
        ready: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        surface: surface.clone(),
    });
    Harness {
        _dir: dir,
        router,
        token,
        store,
        surface,
    }
}

fn request(method: Method, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "127.0.0.1:20192")
        .body(Body::empty())
        .unwrap()
}

fn authorized(mut req: Request<Body>, token: &str) -> Request<Body> {
    req.headers_mut().insert(
        header::AUTHORIZATION,
        header::HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    req
}

fn json_request(method: Method, path: &str, body: &Value) -> Request<Body> {
    let mut req = request(method, path);
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    *req.body_mut() = Body::from(body.to_string());
    req
}

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let response = router.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

fn fixtures() -> Vec<Fixture> {
    vec![
        // `check_credential` sends `{}`; a bad key answers 401 first, a good one reaches
        // body validation. 400 is therefore "the key was accepted".
        Fixture::new("POST", CHECK_PATH, 400).chunk(
            r#"{"error":{"code":"invalid_request","message":"messages is required"}}"#,
            0,
        ),
        Fixture::new("GET", CATALOG_PATH, 200).chunk(CATALOG, 0),
        Fixture::new("GET", CATALOG_PATH, 200).chunk(CATALOG, 0),
        Fixture::new("POST", GENERATE_PATH, 200)
            .header("content-type", "application/x-ndjson")
            .chunk(TEXT, 0),
    ]
}

#[tokio::test]
async fn a_pasted_key_is_verified_seeds_models_and_serves_chat_with_the_old_bridge_headers() {
    let upstream = FakeUpstream::start(fixtures()).await.unwrap();
    let harness = harness(provider(&upstream)).await;

    // The dashboard's Add account dialog posts the key here.
    let (status, account) = send(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/api/admin/accounts",
                &json!({"provider": "commandcode", "name": "cc", "secret": "user_live_key"}),
            ),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{account}");

    // Seeded from the live account catalog, replacing the startup static snapshot on the same
    // sync so snapshot-only ids stop being published immediately.
    let (status, models) = send(
        &harness.router,
        authorized(
            request(Method::GET, "/api/admin/models?provider=commandcode"),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{models}");
    let mut ids: Vec<&str> = models
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["upstream_id"].as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec!["commandcode/live-only-model", "deepseek/deepseek-v4-flash"],
        "admin models must equal the account catalog exactly (no snapshot-only ids): {models}"
    );
    assert!(!ids.contains(&"claude-opus-5"), "{models}");
    assert!(!ids.contains(&"claude-sonnet-5"), "{models}");

    // The provider endpoint the clients use lists the exact same account catalog once the
    // models passed a health check.
    harness.pass_health_sweep();
    let (status, listed) = send(
        &harness.router,
        authorized(
            request(Method::GET, "/p/commandcode/v1/models"),
            &harness.token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let mut ids: Vec<&str> = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec!["commandcode/live-only-model", "deepseek/deepseek-v4-flash"],
        "client models must equal the account catalog exactly (no snapshot-only ids): {listed}"
    );
    assert!(!ids.contains(&"claude-opus-5"), "{listed}");
    assert!(!ids.contains(&"claude-sonnet-5"), "{listed}");

    // A chat routes with the key exactly as `CommandCode-Bridge` sends it.
    let (status, body) = send(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/p/commandcode/v1/chat/completions",
                &json!({
                    "model": "deepseek/deepseek-v4-flash",
                    "stream": true,
                    "messages": [{"role": "user", "content": "hi"}],
                }),
            ),
            &harness.token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let recorded = upstream
        .requests()
        .into_iter()
        .find(|request| request.path == GENERATE_PATH)
        .expect("the chat reached the upstream");
    assert_eq!(
        recorded.headers.get("authorization").map(String::as_str),
        Some("Bearer user_live_key")
    );
    assert_eq!(
        recorded
            .headers
            .get("x-cli-environment")
            .map(String::as_str),
        Some("production")
    );
    assert_eq!(
        recorded
            .headers
            .get("x-command-code-version")
            .map(String::as_str),
        Some("1.26.0")
    );
    let session = recorded
        .headers
        .get("x-session-id")
        .expect("fresh session id");
    assert_eq!(session.len(), 36, "{session}");
    let envelope: Value = serde_json::from_slice(&recorded.body).unwrap();
    assert_eq!(envelope["params"]["model"], "deepseek/deepseek-v4-flash");
    assert_eq!(envelope["params"]["stream"], true);
}

#[tokio::test]
async fn the_catalog_is_on_the_dashboard_before_any_account_exists() {
    // No fixtures: the provider must not call upstream without an account.
    let upstream = FakeUpstream::start(Vec::new()).await.unwrap();
    let harness = harness(provider(&upstream)).await;

    let (status, providers) = send(
        &harness.router,
        authorized(request(Method::GET, "/api/admin/providers"), ADMIN_KEY),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{providers}");
    let card = providers
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "commandcode")
        .expect("commandcode card");
    assert!(
        card["models"].as_u64().unwrap_or(0) > 0,
        "the card must not say 0 models: {card}"
    );

    let (status, listed) = send(
        &harness.router,
        authorized(
            request(Method::GET, "/p/commandcode/v1/models"),
            &harness.token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let ids: Vec<&str> = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    // No account can serve them yet, so no model has passed a health check: the client list
    // stays empty while the dashboard card above already counts the catalog (PRD §5.6.2).
    assert!(ids.is_empty(), "{listed}");
    assert!(
        upstream.requests().is_empty(),
        "a public catalog must not query an account endpoint: {:?}",
        upstream.requests()
    );
}
