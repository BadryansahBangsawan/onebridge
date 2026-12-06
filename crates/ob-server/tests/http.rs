//! End-to-end M1 HTTP tests (PRD §5.8, §6, §10): the real ob-server stack, the real router,
//! the real store, and in-memory providers standing in for the upstreams.
//!
//! No network, no real home, no Keychain: every account and provider is created in a tempdir.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use futures::future::BoxFuture;
use ob_core::{
    Account, AccountStatus, ChatError, ChatEvent, ChatRequest, EventStream, FinishReason, Kind,
    Model, Provider, Quota, Secret, Usage,
    login::{LoginAttempt, LoginFlow, LoginStart, LoginState, NewCredential},
    provider::Loginer,
};
use ob_router::RouterConfig;
use ob_server::{
    AppState, EventBus, ServerConfig,
    surface::{Assembly, BuiltinProvider, InstanceFactory, InstanceSpec, SessionReset, Surface},
};
use ob_store::{MasterKey, MasterKeySource, NewAccount, Scope, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const ADMIN_KEY: &str = "admin-test-key";

// --- the in-memory provider ---------------------------------------------------------------

#[derive(Clone)]
enum Behaviour {
    Events(Vec<ChatEvent>),
    Error(ChatError),
    CommitThenError(ChatEvent, ChatError),
}

#[derive(Clone)]
enum LoginStep {
    Done,
}

struct TestProvider {
    id: String,
    models: Vec<Model>,
    behaviours: Mutex<HashMap<String, Behaviour>>,
    last_request: Mutex<Option<ChatRequest>>,
    login_steps: Mutex<VecDeque<LoginStep>>,
    verify_ok: AtomicBool,
    cancelled: AtomicBool,
    attempts: AtomicUsize,
}

impl TestProvider {
    fn new(id: &str, models: Vec<Model>) -> Self {
        Self {
            id: id.to_string(),
            models,
            behaviours: Mutex::new(HashMap::new()),
            last_request: Mutex::new(None),
            login_steps: Mutex::new(VecDeque::new()),
            verify_ok: AtomicBool::new(true),
            cancelled: AtomicBool::new(false),
            attempts: AtomicUsize::new(0),
        }
    }

    fn with_model(id: &str, model: &str) -> Self {
        Self::new(
            id,
            vec![Model {
                id: model.to_string(),
                display: Some(model.to_string()),
                context: Some(128_000),
                caps: Default::default(),
            }],
        )
    }

    fn behave(&self, account: &str, behaviour: Behaviour) {
        self.behaviours
            .lock()
            .unwrap()
            .insert(account.to_string(), behaviour);
    }

    fn set_login(&self, steps: Vec<LoginStep>, verify_ok: bool) {
        *self.login_steps.lock().unwrap() = steps.into();
        self.verify_ok.store(verify_ok, Ordering::SeqCst);
    }

    fn last_request(&self) -> Option<ChatRequest> {
        self.last_request.lock().unwrap().clone()
    }
}

fn stream_of(events: Vec<Result<ChatEvent, ChatError>>) -> EventStream {
    Box::pin(futures::stream::iter(events))
}

#[async_trait]
impl Provider for TestProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn models(&self, _account: &Account) -> Result<Vec<Model>, ChatError> {
        Ok(self.models.clone())
    }

    async fn chat(
        &self,
        account: &Account,
        request: ChatRequest,
    ) -> Result<EventStream, ChatError> {
        *self.last_request.lock().unwrap() = Some(request.clone());
        let behaviour = self
            .behaviours
            .lock()
            .unwrap()
            .get(&account.name)
            .cloned()
            .unwrap_or_else(|| {
                Behaviour::Events(vec![
                    ChatEvent::Start {
                        served_model: request.model.clone(),
                    },
                    ChatEvent::Delta("hello".to_string()),
                    ChatEvent::Usage(Usage {
                        input: 3,
                        output: 2,
                        cached: 1,
                        reasoning: 0,
                    }),
                    ChatEvent::Done(FinishReason::Stop),
                ])
            });
        match behaviour {
            Behaviour::Events(events) => Ok(stream_of(events.into_iter().map(Ok).collect())),
            Behaviour::Error(error) => Err(error),
            Behaviour::CommitThenError(first, error) => Ok(stream_of(vec![
                Ok(ChatEvent::Start {
                    served_model: request.model.clone(),
                }),
                Ok(first),
                Err(error),
            ])),
        }
    }

    async fn quota(&self, _account: &Account) -> Result<Quota, ChatError> {
        Ok(Quota::default())
    }

    fn login(&self) -> Option<&dyn Loginer> {
        Some(self)
    }
}

#[async_trait]
impl Loginer for TestProvider {
    async fn start(&self, _req: LoginStart) -> Result<LoginAttempt, ChatError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(LoginAttempt {
            id: format!("login-{attempt}"),
            flow: LoginFlow::DeviceCode {
                verification_uri: "https://example.test/device".to_string(),
                user_code: "ABCD-EFGH".to_string(),
            },
            expires_at_ms: now_ms() + 60_000,
        })
    }

    async fn poll(&self, _attempt_id: &str) -> LoginState {
        if self.cancelled.load(Ordering::SeqCst) {
            return LoginState::Pending;
        }
        match self.login_steps.lock().unwrap().pop_front() {
            Some(LoginStep::Done) => LoginState::Done(NewCredential {
                identity: "tester@example.test".to_string(),
                secret: Secret::new("login-secret-5678".as_bytes().to_vec()),
                meta: json!({"handle": "@tester", "plan": "Go"}),
            }),
            None => LoginState::Pending,
        }
    }

    async fn cancel(&self, _attempt_id: &str) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    async fn verify(
        &self,
        _cred: &NewCredential,
        _proxy_url: Option<&str>,
    ) -> Result<(), ChatError> {
        if self.verify_ok.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ChatError::new(Kind::Auth, "the credential was rejected")
                .with_code("credential_rejected"))
        }
    }
}

struct TestFactory;

impl InstanceFactory for TestFactory {
    fn build(&self, spec: &InstanceSpec) -> Result<Arc<dyn Provider>, ChatError> {
        let models: Vec<Model> = spec
            .models
            .iter()
            .map(|id| Model {
                id: id.clone(),
                display: None,
                context: None,
                caps: Default::default(),
            })
            .collect();
        let models = if models.is_empty() {
            vec![Model {
                id: "inst-model".to_string(),
                display: None,
                context: None,
                caps: Default::default(),
            }]
        } else {
            models
        };
        Ok(Arc::new(TestProvider::new(&spec.id, models)))
    }
}

struct OkReset;

impl SessionReset for OkReset {
    fn reset<'a>(&'a self, _account: &'a Account) -> BoxFuture<'a, Result<(), ChatError>> {
        Box::pin(async { Ok(()) })
    }
}

// --- harness ------------------------------------------------------------------------------

struct Harness {
    _dir: TempDir,
    store: Store,
    router: Router,
    provider: Arc<TestProvider>,
    token: String,
}

struct HarnessOptions {
    accounts: Vec<NewAccount>,
    scopes: Vec<Scope>,
    settings: Vec<(&'static str, Value)>,
    extra_providers: Vec<(String, Vec<Model>)>,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            accounts: Vec::new(),
            scopes: vec![Scope::Pool],
            settings: Vec::new(),
            extra_providers: Vec::new(),
        }
    }
}

async fn build_harness(provider: Arc<TestProvider>, options: HarnessOptions) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let key =
        MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key"))).unwrap();
    let store = Store::open(&dir.path().join("onebridge.db"), key).unwrap();
    for (setting, value) in &options.settings {
        store.set_setting(setting, value).unwrap();
    }
    for account in options.accounts {
        store.upsert_account(account).unwrap();
    }
    let events = Arc::new(EventBus::new(store.clone(), 256));
    let id = provider.id().to_string();
    let mut builtins = vec![BuiltinProvider {
        provider: Arc::clone(&provider) as Arc<dyn Provider>,
        kind: id.clone(),
        display: id.clone(),
    }];
    for (extra_id, models) in options.extra_providers {
        builtins.push(BuiltinProvider {
            provider: Arc::new(TestProvider::new(&extra_id, models)),
            kind: extra_id.clone(),
            display: extra_id,
        });
    }
    let surface = Surface::assemble(Assembly {
        store: store.clone(),
        events,
        router_config: RouterConfig::default(),
        providers: builtins,
        enabled: vec![id.clone()],
        instance_factory: Some(Arc::new(TestFactory)),
        session_reset: Some(Arc::new(OkReset)),
    })
    .await
    .expect("surface");
    let (_, token) = store.create_api_key("test", options.scopes).unwrap();
    let token = token.expose_str().unwrap().to_string();
    let config = ServerConfig {
        bind: "127.0.0.1:20140".parse().unwrap(),
        admin_key: Some(Secret::new(ADMIN_KEY.as_bytes().to_vec())),
        cf_access: None,
        body_limit: 8 * 1024 * 1024,
        browser_login: true,
    };
    let app = ob_server::app(AppState {
        store: store.clone(),
        events: EventBus::new(store.clone(), 64),
        config: Arc::new(config),
        ready: Arc::new(AtomicBool::new(true)),
        surface,
    });
    Harness {
        _dir: dir,
        store,
        router: app,
        provider,
        token,
    }
}

fn account(provider: &str, name: &str, _priority: i32, group: Option<&str>) -> NewAccount {
    NewAccount {
        provider: provider.to_string(),
        name: name.to_string(),
        identity: None,
        label: None,
        group: group.map(str::to_string),
        plan: None,
        proxy_url: None,
        secret: Secret::new(format!("secret-{name}").into_bytes()),
        meta: json!({}),
    }
}

fn request(method: Method, path: &str) -> Request<Body> {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "127.0.0.1:20140")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5000".parse::<SocketAddr>().unwrap()));
    req
}

fn json_request(method: Method, path: &str, body: &Value) -> Request<Body> {
    let text = body.to_string();
    let mut req = request(method, path);
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    *req.body_mut() = Body::from(text);
    req
}

fn authorized(mut req: Request<Body>, token: &str) -> Request<Body> {
    req.headers_mut().insert(
        header::AUTHORIZATION,
        header::HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    req
}

async fn call(router: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = router.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    (status, headers, body)
}

async fn chat(harness: &Harness, body: Value) -> (StatusCode, String) {
    let req = authorized(
        json_request(Method::POST, "/v1/chat/completions", &body),
        &harness.token,
    );
    let (status, _, bytes) = call(&harness.router, req).await;
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn chat_body(model: &str, stream: bool, include_usage: bool) -> Value {
    let mut body = json!({
        "model": model,
        "stream": stream,
        "messages": [{"role": "user", "content": "hi"}],
    });
    if include_usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    body
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

// --- tests --------------------------------------------------------------------------------

#[tokio::test]
async fn stream_and_non_stream_answers() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Reasoning("thinking".to_string()),
            ChatEvent::Delta("hel".to_string()),
            ChatEvent::Delta("lo".to_string()),
            ChatEvent::ToolCall {
                index: 0,
                id: Some("call_1".to_string()),
                name: Some("lookup".to_string()),
                arguments: "{\"q\":\"x\"}".to_string(),
            },
            ChatEvent::Usage(Usage {
                input: 5,
                output: 2,
                cached: 1,
                reasoning: 3,
            }),
            ChatEvent::Done(FinishReason::ToolCalls),
        ]),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["model"], "fake/model");
    assert_eq!(value["choices"][0]["message"]["content"], "hello");
    assert_eq!(
        value["choices"][0]["message"]["reasoning_content"],
        "thinking"
    );
    assert_eq!(
        value["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "lookup"
    );
    assert_eq!(value["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(value["usage"]["prompt_tokens"], 5);

    let (status, body) = chat(&harness, chat_body("fake/model", true, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("reasoning_content"), "{body}");
    assert!(body.contains("\"tool_calls\""), "{body}");
    assert!(body.contains("\"finish_reason\":\"tool_calls\""), "{body}");
    assert!(body.contains("data: [DONE]"), "{body}");
    assert!(
        !body.contains("\"usage\""),
        "usage needs include_usage: {body}"
    );

    let (status, body) = chat(&harness, chat_body("fake/model", true, true)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"usage\""), "{body}");

    // One `requests` row per attempt, with the served metadata.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let rows = harness
            .store
            .query_requests(&ob_store::RequestFilter {
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        if !rows.is_empty() {
            let row = &rows[0];
            assert_eq!(row.model, "fake/model");
            assert_eq!(row.provider.as_deref(), Some("fake"));
            assert_eq!(row.status, 200);
            assert_eq!(row.tokens_in, 5);
            break;
        }
        assert!(Instant::now() < deadline, "no request row was written");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn failover_before_commit_then_post_commit_error() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Error(ChatError::new(Kind::Upstream, "a is down").with_code("boom")),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![
                account("fake", "a", 10, None),
                account("fake", "b", 0, None),
            ],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["choices"][0]["message"]["content"], "hello");

    // The first account is marked in the log's failover count.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let rows = harness
            .store
            .query_requests(&ob_store::RequestFilter {
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        if let Some(row) = rows.first() {
            assert_eq!(row.failovers, 1);
            break;
        }
        assert!(Instant::now() < deadline, "no request row was written");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::CommitThenError(
            ChatEvent::Delta("part".to_string()),
            ChatError::new(Kind::Upstream, "connection reset"),
        ),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, body) = chat(&harness, chat_body("fake/model", true, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("\"error\"") && body.contains("data: [DONE]"),
        "{body}"
    );

    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(body.contains("\"code\":\"upstream_error\""), "{body}");
}

#[tokio::test]
async fn strict_unknown_model_is_404_and_scope_denial_is_400() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, Some("team-a"))],
            settings: vec![("provider.fake.mode", json!("strict"))],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, body) = chat(&harness, chat_body("fake/not-in-catalog", false, false)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("model_not_found"), "{body}");

    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, Some("team-b"))],
            scopes: vec![Scope::Group("team-a".to_string())],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("scope_denied"), "{body}");

    // No key and tunnel headers are rejected before the router.
    let req = json_request(
        Method::POST,
        "/v1/chat/completions",
        &chat_body("fake/model", false, false),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(String::from_utf8_lossy(&body).contains("invalid_api_key"));

    let mut req = authorized(
        json_request(
            Method::POST,
            "/v1/chat/completions",
            &chat_body("fake/model", false, false),
        ),
        &harness.token,
    );
    req.headers_mut().insert(
        header::HeaderName::from_static("cf-connecting-ip"),
        header::HeaderValue::from_static("203.0.113.9"),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(String::from_utf8_lossy(&body).contains("not_found"));
}

#[tokio::test]
async fn provider_route_keeps_bare_ids_and_models_are_canonical() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    let req = authorized(request(Method::GET, "/v1/models"), &harness.token);
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["data"][0]["id"], "fake/model");

    let req = authorized(request(Method::GET, "/p/fake/v1/models"), &harness.token);
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["data"][0]["id"], "model");

    let req = authorized(
        json_request(
            Method::POST,
            "/p/fake/v1/chat/completions",
            &chat_body("model", false, false),
        ),
        &harness.token,
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(harness.provider.last_request().unwrap().model, "model");
}

#[tokio::test]
async fn admin_provider_crud_serves_an_instance_without_restart() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    let create = json!({
        "id": "nexa",
        "display": "Nexa",
        "base_url": "https://nexa.example/v1",
        "auth": "bearer",
        "secret": "nexa-secret-1234",
        "model_source": "static",
        "models": ["inst-model"],
    });
    let req = json_request(Method::POST, "/api/admin/providers", &create);
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["id"], "nexa");
    assert_eq!(value["removable"], true);
    assert_eq!(value["endpoint"], "/p/nexa/v1");

    let req = request(Method::GET, "/api/admin/providers");
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(value.as_array().unwrap().iter().any(|p| p["id"] == "nexa"));

    // An account for the instance is verified through the provider, then serves.
    let add = json!({
        "provider": "nexa",
        "name": "nexa-account",
        "secret": "account-secret-9876",
    });
    let req = json_request(Method::POST, "/api/admin/accounts", &add);
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );

    let req = authorized(
        json_request(
            Method::POST,
            "/p/nexa/v1/chat/completions",
            &chat_body("inst-model", false, false),
        ),
        &harness.token,
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let req = request(Method::DELETE, "/api/admin/providers/nexa");
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let req = authorized(request(Method::GET, "/p/nexa/v1/models"), &harness.token);
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(String::from_utf8_lossy(&body).contains("provider_not_available"));

    // Built-in providers are not removable.
    let req = request(Method::DELETE, "/api/admin/providers/fake");
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("not_removable"));

    // Disabling takes it out of the router on the next request; enabling restores it.
    let req = json_request(
        Method::PATCH,
        "/api/admin/providers/fake",
        &json!({"enabled": false}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["enabled"], false);
    let req = authorized(request(Method::GET, "/v1/models"), &harness.token);
    let (_, _, body) = call(&harness.router, req).await;
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(value["data"].as_array().unwrap().is_empty(), "{value}");

    let req = json_request(
        Method::PATCH,
        "/api/admin/providers/fake",
        &json!({"enabled": true}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let req = authorized(request(Method::GET, "/v1/models"), &harness.token);
    let (_, _, body) = call(&harness.router, req).await;
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["data"][0]["id"], "fake/model");
}

#[tokio::test]
async fn admin_login_flow_happy_path_and_failure() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.set_login(vec![LoginStep::Done], true);
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let req = json_request(
        Method::POST,
        "/api/admin/login/start",
        &json!({"provider": "fake", "label": "tester"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let start: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(start["flow"], "device_code");
    assert_eq!(start["user_code"], "ABCD-EFGH");
    let id = start["id"].as_str().unwrap().to_string();

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let req = request(Method::GET, &format!("/api/admin/login/{id}"));
        let (status, _, body) = call(&harness.router, req).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_slice(&body).unwrap();
        if value["state"] == "done" {
            assert!(value["account_id"].is_string());
            break;
        }
        assert_eq!(value["state"], "pending", "{value}");
        assert!(Instant::now() < deadline, "login never finished");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let req = request(Method::GET, "/api/admin/accounts");
    let (_, _, body) = call(&harness.router, req).await;
    let accounts: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(accounts.as_array().unwrap().len(), 1);
    assert_eq!(accounts[0]["name"], "tester");
    assert_eq!(accounts[0]["details"]["handle"], "@tester");

    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.set_login(vec![LoginStep::Done], false);
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let req = json_request(
        Method::POST,
        "/api/admin/login/start",
        &json!({"provider": "fake"}),
    );
    let (_, _, body) = call(&harness.router, req).await;
    let id = serde_json::from_slice::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let req = request(Method::GET, &format!("/api/admin/login/{id}"));
        let (_, _, body) = call(&harness.router, req).await;
        let value: Value = serde_json::from_slice(&body).unwrap();
        if value["state"] == "failed" {
            assert_eq!(value["error"]["code"], "credential_rejected");
            break;
        }
        assert!(Instant::now() < deadline, "login never failed: {value}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let req = request(Method::GET, "/api/admin/accounts");
    let (_, _, body) = call(&harness.router, req).await;
    let accounts: Value = serde_json::from_slice(&body).unwrap();
    assert!(accounts.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn admin_never_returns_secrets() {
    let provider = Arc::new(TestProvider::with_model("commandcode", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let secret = "sk-live-super-secret-1234";
    let req = json_request(
        Method::POST,
        "/api/admin/accounts",
        &json!({
            "provider": "commandcode",
            "name": "cc",
            "secret": secret,
        }),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );

    for path in [
        "/api/admin/accounts",
        "/api/admin/providers",
        "/api/admin/models",
    ] {
        let req = request(Method::GET, path);
        let (status, _, body) = call(&harness.router, req).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let raw = String::from_utf8_lossy(&body);
        assert!(!raw.contains(secret), "{path} leaked the secret: {raw}");
        if path == "/api/admin/accounts" {
            assert!(raw.contains("1234"), "secret_hint is the last four: {raw}");
        }
    }
}

#[tokio::test]
async fn auth_failure_persists_the_account_status() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Error(ChatError::new(Kind::Auth, "token expired").with_code("expired")),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");

    let req = request(Method::GET, "/api/admin/accounts");
    let (_, _, body) = call(&harness.router, req).await;
    let accounts: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(accounts[0]["status"], "expired");
    assert_eq!(accounts[0]["status_reason"], "expired");
}

#[tokio::test]
async fn account_probe_and_patch_work_through_admin() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let accounts: Value = serde_json::from_slice(
        &call(&harness.router, request(Method::GET, "/api/admin/accounts"))
            .await
            .2,
    )
    .unwrap();
    let id = accounts[0]["id"].as_str().unwrap().to_string();

    let req = request(Method::POST, &format!("/api/admin/accounts/{id}/probe"));
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let req = json_request(Method::POST, "/api/admin/providers/fake/test", &json!({}));
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["model"], "model");

    let req = json_request(
        Method::POST,
        "/api/admin/models/test",
        &json!({"model": "fake/model"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["ok"], true, "{value}");

    let req = json_request(Method::POST, "/api/admin/models/sync", &json!({}));
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["total"], 1, "{value}");

    let req = json_request(
        Method::PATCH,
        &format!("/api/admin/accounts/{id}"),
        &json!({"label": "primary", "priority": 3, "status": "paused"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["label"], "primary");
    assert_eq!(value["status"], "paused");
    assert_eq!(value["priority"], 3);

    // Reset session is FreePi-only; this provider is not.
    let req = request(
        Method::POST,
        &format!("/api/admin/accounts/{id}/reset-session"),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("unsupported"));
}

#[tokio::test]
async fn freepi_session_reset_is_accepted() {
    let provider = Arc::new(TestProvider::with_model("freepi", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("freepi", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let accounts: Value = serde_json::from_slice(
        &call(&harness.router, request(Method::GET, "/api/admin/accounts"))
            .await
            .2,
    )
    .unwrap();
    let id = accounts[0]["id"].as_str().unwrap().to_string();
    let req = request(
        Method::POST,
        &format!("/api/admin/accounts/{id}/reset-session"),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&body)
    );
}

// Keep the sync surface honest: statuses and tags the dashboard relies on.
#[test]
fn status_names_match_the_contract() {
    assert_eq!(
        serde_json::to_value(AccountStatus::Quarantined).unwrap(),
        json!("quarantined")
    );
}
