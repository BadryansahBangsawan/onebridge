//! Command Code end-to-end (owner: "seharusnya command code via auth by api key").
//!
//! Drives the real `CommandcodeProvider` against a fake upstream through the same admin and
//! `/p/commandcode/v1` routes the dashboard uses: a pasted key is checked, the catalog seeds
//! the account's model set, `/p/commandcode/v1/models` lists it, and a chat reaches the
//! upstream with the old bridge's exact headers. No network, no real key.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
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
    /// Where the fake browser command writes the sign-in URL it was asked to open.
    url_file: PathBuf,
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

fn provider(upstream: &FakeUpstream, url_file: &Path) -> Arc<CommandcodeProvider> {
    Arc::new(
        CommandcodeProvider::new(CommandcodeConfig {
            generate_url: format!("{}{GENERATE_PATH}", upstream.base_url()),
            catalog_url: format!("{}{CATALOG_PATH}", upstream.base_url()),
            check_url: format!("{}{CHECK_PATH}", upstream.base_url()),
            browser_command: Some(format!(
                "sh -c 'printf \"%s\" \"$1\" > \"{}\"' _",
                url_file.display()
            )),
            ..CommandcodeConfig::default()
        })
        .expect("provider"),
    )
}

async fn harness(upstream: &FakeUpstream) -> Harness {
    harness_with(upstream, true).await
}

/// A harness whose host has (or lacks) a browser for sign-in.
async fn harness_with(upstream: &FakeUpstream, browser_login: bool) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let url_file = dir.path().join("login-url.txt");
    let provider = provider(upstream, &url_file);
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
        live_catalog_ttl: ob_server::surface::LIVE_CATALOG_TTL,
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
        browser_login,
        host_name: "test-host".to_string(),
        public_api: false,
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
        url_file,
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
    let harness = harness(&upstream).await;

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
    let harness = harness(&upstream).await;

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

// --- Login with Command Code (v0.1.21 feature 1) ------------------------------------------

const LOGIN_KEY: &str = "user_login_key_first_0001";
const LOGIN_KEY_2: &str = "user_login_key_second_0002";
const BAD_KEY: &str = "user_login_key_revoked_0003";

fn login_fixtures() -> Vec<Fixture> {
    vec![
        // A revoked key answers 401 before body validation; a good key reaches it (400).
        Fixture::new("POST", CHECK_PATH, 401)
            .request_header("authorization", format!("Bearer {BAD_KEY}"))
            .chunk(r#"{"error":{"message":"invalid api key"}}"#, 0),
        Fixture::new("POST", CHECK_PATH, 400).chunk(
            r#"{"error":{"code":"invalid_request","message":"messages is required"}}"#,
            0,
        ),
        Fixture::new("GET", CATALOG_PATH, 200).chunk(CATALOG, 0),
    ]
}

/// Captures every tracing line the server writes while the test runs on this thread.
#[derive(Clone, Default)]
struct LogBuffer(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogBuffer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

fn capture_logs() -> (LogBuffer, tracing::subscriber::DefaultGuard) {
    let buffer = LogBuffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    (buffer, tracing::subscriber::set_default(subscriber))
}

fn param(url: &str, name: &str) -> String {
    let query = url.split_once('?').unwrap().1;
    let raw = query
        .split('&')
        .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
        .unwrap();
    raw.replace("%3A", ":").replace("%2F", "/")
}

/// Waits for the fake browser command to receive the sign-in URL.
async fn wait_for_auth_url(harness: &Harness) -> String {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&harness.url_file)
            && !text.is_empty()
        {
            return text;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the sign-in URL never reached the browser command");
}

/// Starts a local sign-in from a dashboard with a browser, posts the callback form Command
/// Code's page sends to the loopback listener, and waits for the attempt to end. Returns the
/// final status body.
async fn sign_in(harness: &Harness, callback_query: impl Fn(&str) -> String) -> Value {
    sign_in_with(harness, json!({"provider": "commandcode"}), callback_query).await
}

/// [`sign_in`] with extra start fields (`account_id` for a re-login, `label`).
async fn sign_in_with(
    harness: &Harness,
    start: Value,
    callback_query: impl Fn(&str) -> String,
) -> Value {
    let _ = std::fs::remove_file(&harness.url_file);
    let (status, started) = send(
        &harness.router,
        authorized(
            json_request(Method::POST, "/api/admin/login/start", &start),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["flow"], "popup", "{started}");
    assert!(started["auth_url"].is_null(), "{started}");
    let id = started["id"].as_str().unwrap().to_string();
    let auth_url = wait_for_auth_url(harness).await;
    assert!(
        auth_url.starts_with("https://commandcode.ai/studio/auth/cli?"),
        "{auth_url}"
    );
    let callback = param(&auth_url, "callback");
    let state = param(&auth_url, "state");
    let form = format!("state={state}&{}", callback_query(&state));
    let response = reqwest::Client::new()
        .post(&callback)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .expect("the loopback callback answers");
    let status = response.status();
    let cache_control = response
        .headers()
        .get("cache-control")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let page = response.text().await.unwrap();
    assert_eq!(status.as_u16(), 200, "{status} {page}");
    assert_eq!(cache_control, "no-store", "{page}");
    assert!(!page.contains("user_login_key"), "{page}");
    for _ in 0..200 {
        let (_, state) = send(
            &harness.router,
            authorized(
                request(Method::GET, &format!("/api/admin/login/{id}")),
                ADMIN_KEY,
            ),
        )
        .await;
        if state["state"] != "pending" {
            return state;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the login never finished");
}

async fn commandcode_accounts(harness: &Harness) -> Vec<Value> {
    let (status, accounts) = send(
        &harness.router,
        authorized(
            request(Method::GET, "/api/admin/accounts?provider=commandcode"),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{accounts}");
    accounts.as_array().unwrap().clone()
}

const GO_PLAN_REFUSAL: &str = r#"{"success":false,"error":{"code":"upgrade_required","status":403,"message":"The $1 Go plan can only be used in the Command Code harness. Upgrade to GOAT or above to use the API."}}"#;

#[tokio::test]
async fn a_go_plan_key_is_refused_with_a_plan_explanation_and_stores_nothing() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", CHECK_PATH, 403)
            .header("content-type", "application/json")
            .chunk(GO_PLAN_REFUSAL, 0),
    ])
    .await
    .unwrap();
    let harness = harness(&upstream).await;

    let (status, body) = send(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/api/admin/accounts",
                &json!({"provider": "commandcode", "name": "go", "secret": "user_go_key"}),
            ),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "plan_not_supported", "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("GOAT plan or above")),
        "{body}"
    );
    assert!(commandcode_accounts(&harness).await.is_empty());
}

#[tokio::test]
async fn a_plan_refusal_leaves_the_account_expired_and_never_calls_it_again() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", CHECK_PATH, 400).chunk(r#"{"error":{"code":"invalid_request"}}"#, 0),
        Fixture::new("GET", CATALOG_PATH, 200).chunk(CATALOG, 0),
        Fixture::new("GET", CATALOG_PATH, 200).chunk(CATALOG, 0),
        Fixture::new("POST", CHECK_PATH, 400).chunk(r#"{"error":{"code":"invalid_request"}}"#, 0),
        Fixture::new("GET", CATALOG_PATH, 200).chunk(CATALOG, 0),
        Fixture::new("GET", CATALOG_PATH, 200).chunk(CATALOG, 0),
        Fixture::new("POST", GENERATE_PATH, 403)
            .header("content-type", "application/json")
            .chunk(GO_PLAN_REFUSAL, 0),
        Fixture::new("POST", GENERATE_PATH, 200)
            .header("content-type", "application/x-ndjson")
            .chunk(TEXT, 0),
        Fixture::new("POST", GENERATE_PATH, 200)
            .header("content-type", "application/x-ndjson")
            .chunk(TEXT, 0),
    ])
    .await
    .unwrap();
    let harness = harness(&upstream).await;

    let go = paste_key(&harness, "go", "user_go_key").await;
    let goat = paste_key(&harness, "goat", "user_goat_key").await;
    // The Go account is tried first, like the `go` preset.
    let (status, body) = send(
        &harness.router,
        authorized(
            json_request(
                Method::PATCH,
                &format!("/api/admin/accounts/{go}"),
                &json!({"priority": 7}),
            ),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &harness.router,
        authorized(
            json_request(
                Method::PATCH,
                &format!("/api/admin/accounts/{goat}"),
                &json!({"priority": 0}),
            ),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let chat = || {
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
        )
    };
    // The first request tries the Go key, takes the plan refusal, and the other account
    // answers it.
    let (status, body) = send(&harness.router, chat()).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The next request goes straight to the other account: the refused one is not called.
    let (status, body) = send(&harness.router, chat()).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let keys: Vec<String> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path == GENERATE_PATH)
        .filter_map(|request| request.headers.get("authorization").cloned())
        .collect();
    assert_eq!(
        keys,
        vec![
            "Bearer user_go_key".to_string(),
            "Bearer user_goat_key".to_string(),
            "Bearer user_goat_key".to_string(),
        ],
        "the refused account must not be called again"
    );

    let accounts = commandcode_accounts(&harness).await;
    let refused = accounts
        .iter()
        .find(|account| account["id"] == go.as_str())
        .expect("the refused account is kept for its owner");
    assert_eq!(refused["status"], "expired", "{refused}");
    assert!(
        refused["status_reason"]
            .as_str()
            .is_some_and(|reason| reason == "plan_not_supported"),
        "{refused}"
    );
}

#[tokio::test]
async fn capabilities_list_commandcode_only_on_a_host_with_a_browser() {
    let upstream = FakeUpstream::start(Vec::new()).await.unwrap();
    let headless = harness_with(&upstream, false).await;
    let (status, caps) = send(
        &headless.router,
        authorized(request(Method::GET, "/api/admin/capabilities"), ADMIN_KEY),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{caps}");
    let providers: Vec<&str> = caps["login_providers"]
        .as_array()
        .expect("login_providers")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!providers.contains(&"commandcode"), "{caps}");

    // Starting it there is refused with a clear reason instead of a sign-in that cannot finish.
    let (status, refused) = send(
        &headless.router,
        authorized(
            json_request(
                Method::POST,
                "/api/admin/login/start",
                &json!({"provider": "commandcode"}),
            ),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(
        refused["error"]["code"], "browser_login_unavailable",
        "{refused}"
    );

    let browser = harness(&upstream).await;
    let (status, caps) = send(
        &browser.router,
        authorized(request(Method::GET, "/api/admin/capabilities"), ADMIN_KEY),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{caps}");
    let providers: Vec<&str> = caps["login_providers"]
        .as_array()
        .expect("login_providers")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(providers.contains(&"commandcode"), "{caps}");
}

#[tokio::test]
async fn a_command_code_sign_in_has_no_paste_back_address_to_complete() {
    let upstream = FakeUpstream::start(Vec::new()).await.unwrap();
    let harness = harness(&upstream).await;
    let _ = std::fs::remove_file(&harness.url_file);
    let (status, started) = send(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/api/admin/login/start",
                &json!({"provider": "commandcode"}),
            ),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let id = started["id"].as_str().unwrap().to_string();
    let (status, refused) = send(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                &format!("/api/admin/login/{id}/complete"),
                &json!({"redirect_url": "http://127.0.0.1:1/callback?state=x&apiKey=user_x"}),
            ),
            ADMIN_KEY,
        ),
    )
    .await;
    assert!(!status.is_success(), "{status} {refused}");
    assert_eq!(refused["error"]["code"], "unsupported", "{refused}");
    let (status, _) = send(
        &harness.router,
        authorized(
            request(Method::DELETE, &format!("/api/admin/login/{id}")),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn a_command_code_login_is_verified_saved_and_a_second_login_of_the_same_user_replaces_the_key()
 {
    let upstream = FakeUpstream::start(login_fixtures()).await.unwrap();
    let harness = harness(&upstream).await;
    let (logs, _guard) = capture_logs();

    let done = sign_in(&harness, |_| {
        format!("apiKey={LOGIN_KEY}&userId=u_42&userName=badry&keyName=onebridge")
    })
    .await;
    assert_eq!(done["state"], "done", "{done}");
    let account_id = done["account_id"].as_str().unwrap().to_string();
    let accounts = commandcode_accounts(&harness).await;
    assert_eq!(accounts.len(), 1, "{accounts:?}");
    assert_eq!(accounts[0]["id"], account_id.as_str());
    // The key was checked with Command Code before it was saved.
    let checked: Vec<String> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path == CHECK_PATH)
        .filter_map(|request| request.headers.get("authorization").cloned())
        .collect();
    assert_eq!(checked, vec![format!("Bearer {LOGIN_KEY}")]);
    // Saved sealed, usable, with the catalog as its first model set.
    let saved = harness
        .store
        .load_account(&ob_core::AccountId(account_id.clone()))
        .unwrap();
    assert_eq!(saved.secret.expose(), LOGIN_KEY.as_bytes());
    assert_eq!(saved.meta["models"].as_array().map(Vec::len), Some(2));

    // The owner narrows the model set, then signs in again as the same Command Code user.
    let (status, patched) = send(
        &harness.router,
        authorized(
            json_request(
                Method::PATCH,
                &format!("/api/admin/accounts/{account_id}"),
                &json!({"models": ["deepseek/deepseek-v4-flash"]}),
            ),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    let again = sign_in(&harness, |_| {
        format!("apiKey={LOGIN_KEY_2}&userId=u_42&userName=badry&keyName=onebridge-2")
    })
    .await;
    assert_eq!(again["state"], "done", "{again}");
    assert_eq!(again["account_id"], account_id.as_str(), "same account");
    let accounts = commandcode_accounts(&harness).await;
    assert_eq!(accounts.len(), 1, "no duplicate row: {accounts:?}");
    let saved = harness
        .store
        .load_account(&ob_core::AccountId(account_id.clone()))
        .unwrap();
    assert_eq!(
        saved.secret.expose(),
        LOGIN_KEY_2.as_bytes(),
        "key replaced"
    );
    assert_eq!(
        saved.meta["models"],
        json!(["deepseek/deepseek-v4-flash"]),
        "the owner's model selection survives a re-login"
    );

    // Neither key nor callback address reaches a log line or an event.
    let events = harness
        .store
        .events_of_kind_since("login.state", 0, 100)
        .unwrap();
    assert!(!events.is_empty());
    let events = format!("{events:?}");
    let logs = logs.text();
    assert!(
        logs.contains("login"),
        "the capture must see the login's log lines: {logs}"
    );
    for text in [&events, &logs] {
        assert!(!text.contains(LOGIN_KEY), "{text}");
        assert!(!text.contains(LOGIN_KEY_2), "{text}");
        assert!(!text.contains("apiKey"), "{text}");
    }
}

#[tokio::test]
async fn a_login_whose_key_fails_the_check_saves_nothing_and_leaks_nothing() {
    let upstream = FakeUpstream::start(login_fixtures()).await.unwrap();
    let harness = harness(&upstream).await;
    let (logs, _guard) = capture_logs();

    let failed = sign_in(&harness, |_| format!("apiKey={BAD_KEY}&userId=u_7")).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(failed["error"]["code"], "credential_rejected", "{failed}");
    assert!(!failed.to_string().contains(BAD_KEY), "{failed}");
    assert!(commandcode_accounts(&harness).await.is_empty());
    let events = format!(
        "{:?}",
        harness
            .store
            .events_of_kind_since("login.state", 0, 100)
            .unwrap()
    );
    assert!(!events.contains(BAD_KEY), "{events}");
    assert!(!logs.text().contains(BAD_KEY), "{}", logs.text());
}

#[tokio::test]
async fn a_denied_command_code_login_ends_failed_without_an_account() {
    let upstream = FakeUpstream::start(login_fixtures()).await.unwrap();
    let harness = harness(&upstream).await;
    let denied = sign_in(&harness, |_| {
        "error=access_denied&error_description=The%20user%20said%20no".to_string()
    })
    .await;
    assert_eq!(denied["state"], "failed", "{denied}");
    assert_eq!(denied["error"]["code"], "login_denied", "{denied}");
    assert!(commandcode_accounts(&harness).await.is_empty());
    assert!(
        upstream.requests().is_empty(),
        "a denied sign-in calls nothing"
    );
}

async fn paste_key(harness: &Harness, name: &str, secret: &str) -> String {
    let (status, account) = send(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/api/admin/accounts",
                &json!({"provider": "commandcode", "name": name, "secret": secret}),
            ),
            ADMIN_KEY,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{account}");
    account["id"].as_str().unwrap().to_string()
}

/// Review finding 1: signing in again on an account that was added by pasting the old
/// bridge's JSON credential (models with an alias, plan) swaps only the key. Before the fix
/// the bare key replaced the JSON, the account lost its models and every chat answered
/// "model is not enabled for this account". The account had no stored Command Code user, so
/// the login binds the signed-in user and says so in the finished state.
#[tokio::test]
async fn a_re_login_of_a_pasted_json_account_keeps_models_and_plan_and_binds_the_user() {
    let mut fixtures = login_fixtures();
    fixtures.push(
        Fixture::new("POST", GENERATE_PATH, 200)
            .header("content-type", "application/x-ndjson")
            .chunk(TEXT, 0),
    );
    let upstream = FakeUpstream::start(fixtures).await.unwrap();
    let harness = harness(&upstream).await;
    let pasted = json!({
        "api_key": "user_pasted_json_key_0009",
        "plan": "pro",
        "models": [{"name": "deepseek/deepseek-v4-flash", "alias": "flash"}],
    });
    let account_id = paste_key(&harness, "cc", &pasted.to_string()).await;

    let done = sign_in_with(
        &harness,
        json!({"provider": "commandcode", "account_id": account_id}),
        |_| format!("apiKey={LOGIN_KEY}&userId=u_42&userName=badry"),
    )
    .await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["account_id"], account_id.as_str(), "{done}");
    assert_eq!(done["identity"], "u_42", "{done}");
    assert_eq!(done["identity_bound"], true, "{done}");
    assert!(!done.to_string().contains(LOGIN_KEY), "{done}");
    assert_eq!(commandcode_accounts(&harness).await.len(), 1);

    let saved = harness
        .store
        .load_account(&ob_core::AccountId(account_id.clone()))
        .unwrap();
    let secret: Value = serde_json::from_slice(saved.secret.expose()).expect("still JSON");
    assert_eq!(secret["api_key"], LOGIN_KEY);
    assert_eq!(secret["plan"], "pro");
    assert_eq!(secret["models"], pasted["models"]);

    // A chat through the alias still works, with the new key.
    let (status, body) = send(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/p/commandcode/v1/chat/completions",
                &json!({
                    "model": "flash",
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
        Some(format!("Bearer {LOGIN_KEY}").as_str())
    );
    let envelope: Value = serde_json::from_slice(&recorded.body).unwrap();
    assert_eq!(envelope["params"]["model"], "deepseek/deepseek-v4-flash");

    // Now bound: another Command Code user may not take this account over.
    let other = sign_in_with(
        &harness,
        json!({"provider": "commandcode", "account_id": account_id}),
        |_| format!("apiKey={LOGIN_KEY_2}&userId=u_99"),
    )
    .await;
    assert_eq!(other["state"], "failed", "{other}");
    assert_eq!(other["error"]["code"], "identity_mismatch", "{other}");
}

/// A re-login of a pasted bare key (no models stored anywhere) seeds the catalog like a
/// fresh paste, so the account can serve.
#[tokio::test]
async fn a_re_login_of_a_pasted_bare_key_seeds_the_catalog() {
    let upstream = FakeUpstream::start(login_fixtures()).await.unwrap();
    let harness = harness(&upstream).await;
    let account_id = paste_key(&harness, "cc", "user_pasted_bare_key_0010").await;
    // Simulate an account saved before model seeding existed: no models anywhere.
    harness
        .store
        .replace_account_credential(
            &ob_core::AccountId(account_id.clone()),
            &Secret::new(b"user_pasted_bare_key_0010".to_vec()),
            &json!({}),
            None,
        )
        .unwrap();
    let done = sign_in_with(
        &harness,
        json!({"provider": "commandcode", "account_id": account_id}),
        |_| format!("apiKey={LOGIN_KEY}&userId=u_42"),
    )
    .await;
    assert_eq!(done["state"], "done", "{done}");
    let saved = harness
        .store
        .load_account(&ob_core::AccountId(account_id))
        .unwrap();
    assert_eq!(saved.secret.expose(), LOGIN_KEY.as_bytes());
    assert_eq!(saved.meta["models"].as_array().map(Vec::len), Some(2));
}

/// A re-login of an unbound account must not attach a user that another account already
/// holds (the store keeps one row per Command Code user).
#[tokio::test]
async fn a_re_login_as_a_user_another_account_holds_is_refused() {
    let upstream = FakeUpstream::start(login_fixtures()).await.unwrap();
    let harness = harness(&upstream).await;
    let first = sign_in(&harness, |_| format!("apiKey={LOGIN_KEY}&userId=u_42")).await;
    assert_eq!(first["state"], "done", "{first}");
    let pasted = paste_key(&harness, "cc", "user_pasted_bare_key_0011").await;
    let taken = sign_in_with(
        &harness,
        json!({"provider": "commandcode", "account_id": pasted}),
        |_| format!("apiKey={LOGIN_KEY_2}&userId=u_42"),
    )
    .await;
    assert_eq!(taken["state"], "failed", "{taken}");
    assert_eq!(taken["error"]["code"], "identity_in_use", "{taken}");
    let saved = harness
        .store
        .load_account(&ob_core::AccountId(pasted))
        .unwrap();
    assert_eq!(
        saved.secret.expose(),
        b"user_pasted_bare_key_0011",
        "unchanged"
    );
}

/// Review finding 3: a first login whose label is the name of a key pasted earlier ends
/// with a clear code and no second row, not a generic internal_error.
#[tokio::test]
async fn a_first_login_named_like_a_pasted_account_fails_clearly_without_a_duplicate() {
    let upstream = FakeUpstream::start(login_fixtures()).await.unwrap();
    let harness = harness(&upstream).await;
    let pasted = paste_key(&harness, "cc", "user_pasted_bare_key_0012").await;
    let clash = sign_in_with(
        &harness,
        json!({"provider": "commandcode", "label": "cc"}),
        |_| format!("apiKey={LOGIN_KEY}&userId=u_42"),
    )
    .await;
    assert_eq!(clash["state"], "failed", "{clash}");
    assert_eq!(clash["error"]["code"], "account_name_taken", "{clash}");
    assert!(
        clash["error"]["message"]
            .as_str()
            .unwrap()
            .contains("sign in again from that account"),
        "{clash}"
    );
    let accounts = commandcode_accounts(&harness).await;
    assert_eq!(accounts.len(), 1, "{accounts:?}");
    assert_eq!(accounts[0]["id"], pasted.as_str());
}
