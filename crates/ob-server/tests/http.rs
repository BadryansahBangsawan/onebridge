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
    Account, AccountId, AccountLease, AccountStatus, ChatError, ChatEvent, ChatRequest, Event,
    EventSink, EventStream, FinishReason, Kind, Level, Model, Provider, Quota, QuotaBucket, Secret,
    Usage,
    login::{LoginAttempt, LoginFlow, LoginStart, LoginState, NewCredential},
    provider::{Loginer, MediaKind, MediaMaker, MediaOutput},
    testkit::{FakeUpstream, Fixture},
};
use ob_router::RouterConfig;
use ob_server::{
    AppState, EventBus, ServerConfig,
    media::MediaStore,
    surface::{
        AccountImporter, Assembly, BuiltinProvider, ImportRunner, ImportedAccount, InstanceFactory,
        InstanceSpec, Notifier, SessionReset, Surface,
    },
};
use ob_store::{AccountPatch, MasterKey, MasterKeySource, NewAccount, RequestLog, Scope, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const ADMIN_KEY: &str = "admin-test-key";

// --- the in-memory provider ---------------------------------------------------------------

#[derive(Clone)]
enum Behaviour {
    Events(Vec<ChatEvent>),
    /// Events separated by a fixed pause, so generation speed is measurable.
    Paced(Vec<ChatEvent>, Duration),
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
    model_behaviours: Mutex<HashMap<String, Behaviour>>,
    last_request: Mutex<Option<ChatRequest>>,
    login_steps: Mutex<VecDeque<LoginStep>>,
    verify_ok: AtomicBool,
    cancelled: AtomicBool,
    attempts: AtomicUsize,
    /// A provider without accounts (the free lane) serves with this one account.
    shared: Option<Account>,
    last_media: Mutex<Option<(MediaKind, String, Value)>>,
    login_flow: Mutex<LoginFlow>,
    browser_login: AtomicBool,
    /// The browser flow can also finish from a pasted redirect address.
    remote_login: AtomicBool,
    /// Every `(attempt id, pasted text)` passed to `complete`.
    pastes: Mutex<Vec<(String, String)>>,
    fail_poll_after_cancel: AtomicBool,
    catalog_result: Mutex<Option<Result<Vec<Model>, ChatError>>>,
    check_result: Mutex<Option<Result<(), ChatError>>>,
    /// Fail this many `models()` calls first, to exercise import verification and its retry.
    model_failures: AtomicUsize,
    /// What `models()` answers once set: the upstream published a new catalog.
    next_models: Mutex<Option<Vec<Model>>>,
    quota: Mutex<Quota>,
    rotations: AtomicUsize,
    /// The account ids of the last `retain_accounts` call.
    retained: Mutex<Option<Vec<String>>>,
    /// Every `(account name, model)` the router dialled, in order.
    chats: Mutex<Vec<(String, String)>>,
    /// `(call, account name)` for every `models()` and `quota()` call.
    polls: Mutex<Vec<(&'static str, String)>>,
    /// The proxy URL of every account a credential verification saw.
    verifications: Mutex<Vec<Option<String>>>,
}

impl TestProvider {
    fn new(id: &str, models: Vec<Model>) -> Self {
        Self {
            id: id.to_string(),
            models,
            behaviours: Mutex::new(HashMap::new()),
            model_behaviours: Mutex::new(HashMap::new()),
            last_request: Mutex::new(None),
            login_steps: Mutex::new(VecDeque::new()),
            verify_ok: AtomicBool::new(true),
            cancelled: AtomicBool::new(false),
            attempts: AtomicUsize::new(0),
            shared: None,
            last_media: Mutex::new(None),
            login_flow: Mutex::new(LoginFlow::DeviceCode {
                verification_uri: "https://example.test/device".to_string(),
                user_code: "ABCD-EFGH".to_string(),
            }),
            browser_login: AtomicBool::new(false),
            remote_login: AtomicBool::new(false),
            pastes: Mutex::new(Vec::new()),
            fail_poll_after_cancel: AtomicBool::new(false),
            catalog_result: Mutex::new(None),
            check_result: Mutex::new(None),
            model_failures: AtomicUsize::new(0),
            next_models: Mutex::new(None),
            quota: Mutex::new(Quota::default()),
            rotations: AtomicUsize::new(0),
            retained: Mutex::new(None),
            chats: Mutex::new(Vec::new()),
            polls: Mutex::new(Vec::new()),
            verifications: Mutex::new(Vec::new()),
        }
    }

    fn chats(&self) -> Vec<(String, String)> {
        self.chats.lock().unwrap().clone()
    }

    fn verified_proxies(&self) -> Vec<Option<String>> {
        self.verifications.lock().unwrap().clone()
    }

    fn polled(&self, call: &str) -> Vec<String> {
        self.polls
            .lock()
            .unwrap()
            .iter()
            .filter(|(kind, _)| *kind == call)
            .map(|(_, account)| account.clone())
            .collect()
    }

    fn rotations(&self) -> usize {
        self.rotations.load(Ordering::SeqCst)
    }

    fn set_quota(&self, quota: Quota) {
        *self.quota.lock().unwrap() = quota;
    }

    fn set_login_flow(&self, flow: LoginFlow) {
        *self.login_flow.lock().unwrap() = flow;
    }

    fn set_opens_browser(&self, yes: bool) {
        self.browser_login.store(yes, Ordering::SeqCst);
    }

    fn set_remote_login(&self, yes: bool) {
        self.remote_login.store(yes, Ordering::SeqCst);
    }

    fn set_catalog(&self, result: Result<Vec<Model>, ChatError>) {
        *self.catalog_result.lock().unwrap() = Some(result);
    }

    fn set_check(&self, result: Result<(), ChatError>) {
        *self.check_result.lock().unwrap() = Some(result);
    }

    fn fail_poll_after_cancel(&self) {
        self.fail_poll_after_cancel.store(true, Ordering::SeqCst);
    }

    fn fail_models(&self, times: usize) {
        self.model_failures.store(times, Ordering::SeqCst);
    }

    fn with_shared_account(mut self) -> Self {
        self.shared = Some(Account {
            id: ob_core::AccountId(format!("{}-shared", self.id)),
            provider: self.id.clone(),
            name: "shared".to_string(),
            label: None,
            group: None,
            plan: None,
            priority: 0,
            status: AccountStatus::Active,
            proxy_url: None,
            secret: Secret::new(b"shared".to_vec()),
            meta: json!({}),
        });
        self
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

    fn with_models(id: &str, models: &[&str]) -> Self {
        Self::new(
            id,
            models
                .iter()
                .map(|model| Model {
                    id: model.to_string(),
                    display: Some(model.to_string()),
                    context: Some(128_000),
                    caps: Default::default(),
                })
                .collect(),
        )
    }

    fn behave_model(&self, model: &str, behaviour: Behaviour) {
        self.model_behaviours
            .lock()
            .unwrap()
            .insert(model.to_string(), behaviour);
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

    fn last_media(&self) -> Option<(MediaKind, String, Value)> {
        self.last_media.lock().unwrap().clone()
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

    fn retain_accounts(&self, live: &[Account]) {
        *self.retained.lock().unwrap() = Some(live.iter().map(|acc| acc.id.0.clone()).collect());
    }

    async fn rotate_credential(&self, _acc: &Account) -> Result<(), ChatError> {
        if self.id != "fake" {
            return Err(ChatError::new(Kind::Unsupported, "no rotation").with_code("unsupported"));
        }
        self.rotations.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn models(&self, account: &Account) -> Result<Vec<Model>, ChatError> {
        self.polls
            .lock()
            .unwrap()
            .push(("models", account.name.clone()));
        if self.model_failures.load(Ordering::SeqCst) > 0 {
            self.model_failures.fetch_sub(1, Ordering::SeqCst);
            return Err(ChatError::new(Kind::Auth, "the credential was rejected")
                .with_code("credential_rejected"));
        }
        if let Some(models) = self.next_models.lock().unwrap().clone() {
            return Ok(models);
        }
        Ok(self.models.clone())
    }

    async fn catalog(&self, account: &Account) -> Result<Vec<Model>, ChatError> {
        let result = self.catalog_result.lock().unwrap().clone();
        match result {
            Some(result) => result,
            None => self.models(account).await,
        }
    }

    async fn check_credential(&self, account: &Account) -> Result<(), ChatError> {
        self.verifications
            .lock()
            .unwrap()
            .push(account.proxy_url.clone());
        self.check_result.lock().unwrap().clone().unwrap_or(Ok(()))
    }

    fn account_priority(&self, account: &Account) -> i32 {
        if account.priority > 0 {
            account.priority
        } else if self.id == "commandcode" && account.plan.as_deref() == Some("go") {
            7
        } else {
            account.priority
        }
    }

    async fn chat(
        &self,
        account: &Account,
        request: ChatRequest,
    ) -> Result<EventStream, ChatError> {
        *self.last_request.lock().unwrap() = Some(request.clone());
        self.chats
            .lock()
            .unwrap()
            .push((account.name.clone(), request.model.clone()));
        // A provider stage mark, as Gemini sets them; it must reach the commit event.
        ob_core::stages::mark("headers_ms");
        let behaviour = self
            .model_behaviours
            .lock()
            .unwrap()
            .get(&request.model)
            .cloned()
            .or_else(|| self.behaviours.lock().unwrap().get(&account.name).cloned())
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
            Behaviour::Paced(events, gap) => Ok(Box::pin(futures::stream::unfold(
                events.into_iter(),
                move |mut events| async move {
                    let event = events.next()?;
                    tokio::time::sleep(gap).await;
                    Some((Ok(event), events))
                },
            ))),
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

    async fn quota(&self, account: &Account) -> Result<Quota, ChatError> {
        self.polls
            .lock()
            .unwrap()
            .push(("quota", account.name.clone()));
        Ok(self.quota.lock().unwrap().clone())
    }

    fn login(&self) -> Option<&dyn Loginer> {
        Some(self)
    }

    fn shared_account(&self) -> Option<Account> {
        self.shared.clone()
    }

    fn media(&self) -> Option<&dyn MediaMaker> {
        Some(self)
    }
}

#[async_trait]
impl MediaMaker for TestProvider {
    async fn generate(
        &self,
        _account: &Account,
        kind: MediaKind,
        prompt: &str,
        options: Value,
    ) -> Result<Vec<MediaOutput>, ChatError> {
        *self.last_media.lock().unwrap() = Some((kind.clone(), prompt.to_string(), options));
        let (mime, bytes): (&str, &[u8]) = match kind {
            MediaKind::Image => ("image/png", b"PNGDATA"),
            MediaKind::Video => ("video/mp4", b"MP4DATA"),
        };
        Ok(vec![MediaOutput {
            mime: mime.to_string(),
            bytes: axum::body::Bytes::from_static(bytes),
        }])
    }
}

#[async_trait]
impl Loginer for TestProvider {
    fn opens_browser(&self) -> bool {
        self.browser_login.load(Ordering::SeqCst)
    }

    async fn start(&self, _req: LoginStart) -> Result<LoginAttempt, ChatError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(LoginAttempt {
            id: format!("login-{attempt}"),
            flow: self.login_flow.lock().unwrap().clone(),
            expires_at_ms: now_ms() + 60_000,
        })
    }

    fn signs_in_remotely(&self) -> bool {
        self.remote_login.load(Ordering::SeqCst)
    }

    async fn start_remote(&self, _req: LoginStart) -> Result<LoginAttempt, ChatError> {
        Ok(LoginAttempt {
            id: "remote-login".to_string(),
            flow: LoginFlow::Redirect {
                auth_url: "https://accounts.example.test/auth?state=s1".to_string(),
            },
            expires_at_ms: now_ms() + 60_000,
        })
    }

    async fn complete(&self, attempt_id: &str, pasted: &str) -> Result<(), ChatError> {
        if !pasted.contains("state=s1") {
            return Err(ChatError::new(Kind::BadRequest, "wrong sign-in")
                .with_code("login_state_mismatch")
                .with_status(400));
        }
        self.pastes
            .lock()
            .unwrap()
            .push((attempt_id.to_string(), pasted.to_string()));
        self.login_steps.lock().unwrap().push_back(LoginStep::Done);
        Ok(())
    }

    async fn poll(&self, _attempt_id: &str) -> LoginState {
        if self.cancelled.load(Ordering::SeqCst) {
            if self.fail_poll_after_cancel.load(Ordering::SeqCst) {
                // Gemini/Antigravity answer a cancelled attempt with a failure; the
                // dashboard must still read "cancelled".
                return LoginState::Failed(
                    ChatError::new(Kind::Auth, "the login was cancelled")
                        .with_code("login_cancelled"),
                );
            }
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

/// Builds the real OpenAI-compatible provider, so a mock upstream sees real HTTP requests.
struct RealFactory;

impl InstanceFactory for RealFactory {
    fn build(&self, spec: &InstanceSpec) -> Result<Arc<dyn Provider>, ChatError> {
        let model_source = if spec.model_source == "static" {
            ob_openai_compat::ModelSource::Static(
                spec.models
                    .iter()
                    .map(|id| Model {
                        id: id.clone(),
                        display: None,
                        context: None,
                        caps: Default::default(),
                    })
                    .collect(),
            )
        } else {
            ob_openai_compat::ModelSource::Fetch
        };
        let config = ob_openai_compat::InstanceConfig {
            id: spec.id.clone(),
            base_url: spec.base_url.clone(),
            auth: match spec.auth_kind.as_str() {
                "bearer" => ob_openai_compat::AuthKind::Bearer,
                "header" => ob_openai_compat::AuthKind::Header,
                _ => ob_openai_compat::AuthKind::None,
            },
            auth_header: spec.auth_header.clone(),
            secret: spec.secret.clone(),
            headers: spec.headers.clone(),
            model_source,
            mode: if spec.mode == "strict" {
                ob_openai_compat::Mode::Strict
            } else {
                ob_openai_compat::Mode::Passthrough
            },
            egress: spec.egress.clone(),
            user_agent: None,
        };
        Ok(Arc::new(ob_openai_compat::OpenaiCompatProvider::new(
            config,
        )?))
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
    /// The bus the router and the surface emit on (not the app's SSE bus).
    events: Arc<EventBus>,
    token: String,
    surface: Surface,
}

#[derive(Default)]
struct RecordingNotifier {
    sent: Mutex<Vec<String>>,
}

impl Notifier for RecordingNotifier {
    fn send<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.sent.lock().unwrap().push(text.to_string());
            Ok(())
        })
    }
}

#[derive(Default)]
struct FakeImport {
    ran: Mutex<Vec<(Option<Vec<String>>, bool)>>,
}

#[async_trait]
impl ImportRunner for FakeImport {
    async fn sources(&self) -> Result<Value, String> {
        Ok(json!({"sources": [
            {"id": "gsb", "path": "/tmp/gsb", "found": true, "accounts": 2},
            {"id": "freepi", "path": "/tmp/freepi", "found": false, "accounts": 0},
        ]}))
    }

    async fn run(&self, sources: Option<Vec<String>>, activate: bool) -> Result<Value, String> {
        self.ran.lock().unwrap().push((sources, activate));
        Ok(json!({
            "imported": [{"provider": "gemini", "name": "owner@example.test", "updated": false}],
            "skipped": [{"source": "agy", "reason": "no profiles"}],
        }))
    }
}

#[derive(Default)]
struct FakeLease {
    leased: Mutex<Option<AccountId>>,
}

impl AccountLease for FakeLease {
    fn is_leased(&self, account: &AccountId) -> bool {
        self.leased.lock().unwrap().as_ref() == Some(account)
    }
}

struct HarnessOptions {
    accounts: Vec<NewAccount>,
    scopes: Vec<Scope>,
    settings: Vec<(&'static str, Value)>,
    extra_providers: Vec<(String, Vec<Model>)>,
    importers: Vec<(String, Arc<dyn AccountImporter>)>,
    media: Option<Arc<MediaStore>>,
    lease: Option<Arc<dyn AccountLease>>,
    notifier: Option<Arc<dyn Notifier>>,
    importer: Option<Arc<dyn ImportRunner>>,
    browser_login: bool,
    host_name: String,
    /// Overrides the in-memory factory, to drive a real provider crate.
    instance_factory: Option<Arc<dyn InstanceFactory>>,
    router_config: RouterConfig,
    /// Providers whose egress the daemon took from `ONEBRIDGE_EGRESS_<PROVIDER>`.
    egress_env: Vec<String>,
    /// `ONEBRIDGE_PUBLIC_API`: `/v1` and `/p/*/v1` answer through the tunnel.
    public_api: bool,
    /// The test key's model list (spec `key-model-access.md`); empty allows every model.
    allowed_models: Vec<String>,
    /// How old a catalog may get before a model list refreshes it.
    live_catalog_ttl: Duration,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            accounts: Vec::new(),
            scopes: vec![Scope::Pool],
            settings: Vec::new(),
            extra_providers: Vec::new(),
            importers: Vec::new(),
            media: None,
            lease: None,
            notifier: None,
            importer: None,
            browser_login: true,
            host_name: "test-host".to_string(),
            instance_factory: None,
            router_config: RouterConfig::default(),
            egress_env: Vec::new(),
            public_api: false,
            allowed_models: Vec::new(),
            live_catalog_ttl: ob_server::surface::LIVE_CATALOG_TTL,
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
        events: Arc::clone(&events),
        router_config: options.router_config,
        providers: builtins,
        enabled: vec![id.clone()],
        instance_factory: Some(
            options
                .instance_factory
                .clone()
                .unwrap_or_else(|| Arc::new(TestFactory)),
        ),
        importers: options.importers.into_iter().collect(),
        session_reset: Some(Arc::new(OkReset)),
        notifier: options.notifier,
        media: options.media,
        lease: options.lease,
        importer: options.importer,
        utc_offset_minutes: 0,
        live_catalog_ttl: options.live_catalog_ttl,
        server: ob_server::surface::ServerInfo {
            bind: "127.0.0.1".to_string(),
            port: 20140,
            admin_key_set: true,
            admin_key_origin: "config".to_string(),
            master_key_source: "file".to_string(),
            master_key_file: Some(dir.path().join("master.key").display().to_string()),
            egress_env: options.egress_env.clone(),
        },
    })
    .await
    .expect("surface");
    let (_, token) = store
        .create_api_key_with_models("test", options.scopes, options.allowed_models.clone())
        .unwrap();
    let token = token.expose_str().unwrap().to_string();
    let config = ServerConfig {
        bind: "127.0.0.1:20140".parse().unwrap(),
        admin_key: Some(Secret::new(ADMIN_KEY.as_bytes().to_vec())),
        cf_access: None,
        body_limit: 8 * 1024 * 1024,
        browser_login: options.browser_login,
        host_name: options.host_name.clone(),
        public_api: options.public_api,
    };
    let app = ob_server::app(AppState {
        store: store.clone(),
        events: EventBus::new(store.clone(), 64),
        config: Arc::new(config),
        ready: Arc::new(AtomicBool::new(true)),
        surface: surface.clone(),
    });
    Harness {
        _dir: dir,
        store,
        router: app,
        provider,
        events,
        token,
        surface,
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
async fn a_failed_request_stores_its_failovers() {
    // Two accounts, both failing before the commit point: the request is the last error but
    // the row keeps the one failed attempt, so the Logs "Failovers only" filter finds it.
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    for name in ["a", "b"] {
        provider.behave(
            name,
            Behaviour::Error(ChatError::new(Kind::Upstream, "is down").with_code("boom")),
        );
    }
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");

    let row = failed_row(&harness).await;
    assert_eq!(row.status, 502);
    assert_eq!(row.failovers, 1);
}

#[tokio::test]
async fn a_failed_request_with_one_attempt_stores_no_failover() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Error(ChatError::new(Kind::Upstream, "is down").with_code("boom")),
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

    let row = failed_row(&harness).await;
    assert_eq!(row.status, 502);
    assert_eq!(row.failovers, 0);
}

/// The one request row the failed call wrote, once the writer has stored it.
async fn failed_row(harness: &Harness) -> ob_store::RequestLog {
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
            return row.clone();
        }
        assert!(Instant::now() < deadline, "no request row was written");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Gemini answers a model missing from one account's catalog with a per-account refusal.
/// When every account misses, the client must still get 404 `model_not_found`, not 429/502.
#[tokio::test]
async fn a_catalog_miss_on_every_account_is_a_404_model_not_found() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    for name in ["a", "b"] {
        provider.behave(
            name,
            Behaviour::Error(
                ChatError::new(
                    Kind::Conversation,
                    "gemini model model is not in the live registry; sync the catalog first",
                )
                .with_code("model_not_found")
                .with_status(404),
            ),
        );
    }
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    for stream in [false, true] {
        let (status, body) = chat(&harness, chat_body("fake/model", stream, false)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "stream={stream}: {body}");
        assert!(
            body.contains("\"code\":\"model_not_found\""),
            "stream={stream}: {body}"
        );
    }
}

/// Live Gemini (round 6): `b` has the model but is cooling, `a` lacks it. The client must get
/// the cooling answer (429 + Retry-After), never 404 "model does not exist".
#[tokio::test]
async fn a_catalog_miss_while_the_other_account_cools_is_a_429_with_retry_after() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Error(
            ChatError::new(
                Kind::Conversation,
                "gemini model model is not in the live registry; sync the catalog first",
            )
            .with_code("model_not_found")
            .with_status(404),
        ),
    );
    provider.behave(
        "b",
        Behaviour::Error(
            ChatError::new(Kind::RateLimit, "slow down").with_retry_after(Duration::from_secs(60)),
        ),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    // The first request cools `b`; every later one finds only `a`, which lacks the model.
    for (turn, stream) in [false, false, true].into_iter().enumerate() {
        let req = authorized(
            json_request(
                Method::POST,
                "/v1/chat/completions",
                &chat_body("fake/model", stream, false),
            ),
            &harness.token,
        );
        let (status, headers, bytes) = call(&harness.router, req).await;
        let body = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "turn {turn}: {body}");
        assert!(
            headers.get("retry-after").is_some(),
            "turn {turn}: no Retry-After"
        );
        assert!(!body.contains("model_not_found"), "turn {turn}: {body}");
    }
}

#[tokio::test]
async fn request_detail_has_a_per_attempt_path_and_offsets() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Error(ChatError::new(Kind::Quota, "out of quota")),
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

    let deadline = Instant::now() + Duration::from_secs(3);
    let detail = loop {
        let (status, list) = admin_call(&harness, Method::GET, "/api/admin/requests", None).await;
        assert_eq!(status, StatusCode::OK);
        if let Some(id) = list["items"][0]["id"].as_str() {
            let (status, value) = admin_call(
                &harness,
                Method::GET,
                &format!("/api/admin/requests/{id}"),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{value}");
            // Wait until both attempt events and the commit are in the detail.
            if value["path"].as_array().is_some_and(|path| path.len() == 2) {
                break value;
            }
        }
        assert!(Instant::now() < deadline, "request detail never completed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    let path = detail["path"].as_array().unwrap();
    assert_eq!(path[0]["provider"], "fake");
    assert!(path[0]["account_id"].as_str().unwrap().starts_with("acc_"));
    assert_eq!(path[0]["account_name"], "a");
    assert_eq!(path[0]["model"], "model");
    assert_eq!(path[0]["outcome"], "failed");
    assert_eq!(path[0]["code"], "quota");
    assert_eq!(path[1]["account_name"], "b");
    assert_eq!(path[1]["outcome"], "served");
    assert!(path[1]["code"].is_null());
    assert!(path[1]["duration_ms"].as_i64().unwrap() >= 0);

    let timeline = detail["timeline"].as_array().unwrap();
    let kinds: Vec<&str> = timeline
        .iter()
        .filter_map(|item| item["kind"].as_str())
        .collect();
    for kind in [
        "received", "attempt", "failover", "commit", "routed", "done",
    ] {
        assert!(kinds.contains(&kind), "timeline lacks {kind}: {kinds:?}");
    }
    assert!(timeline.iter().all(|item| item["offset_ms"].is_i64()));
    assert_eq!(timeline[0]["kind"], "received");
    let attempt = timeline
        .iter()
        .find(|item| item["kind"] == "attempt")
        .unwrap();
    assert_eq!(attempt["model"], "model");
    // Round 6: the serving attempt's stage timings ride on the commit event.
    let commit = timeline
        .iter()
        .find(|item| item["kind"] == "commit")
        .unwrap();
    for stage in ["upstream_ms", "call_ms", "headers_ms"] {
        assert!(
            commit["data"][stage].is_u64(),
            "commit lacks {stage}: {commit}"
        );
    }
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
async fn a_key_with_several_groups_routes_within_them() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("ok".to_string()),
            ChatEvent::Done(FinishReason::Stop),
        ]),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![
                account("fake", "a", 0, Some("team-a")),
                account("fake", "other", 0, Some("team-c")),
            ],
            scopes: vec![
                Scope::Group("team-a".to_string()),
                Scope::Group("team-b".to_string()),
            ],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The set is a filter, not a grant: a key whose groups hold no account is refused.
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, Some("team-c"))],
            scopes: vec![
                Scope::Group("team-a".to_string()),
                Scope::Group("team-b".to_string()),
            ],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("scope_denied"), "{body}");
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
    // Models are listed once they pass the health sweep (PRD §5.6.2).
    sweep(&harness).await;

    let req = authorized(request(Method::GET, "/v1/models"), &harness.token);
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        value["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "fake/model"),
        "{value}"
    );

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
    // The seed auto profiles stay listed; the disabled provider's models do not.
    assert!(
        value["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["owned_by"] == "auto"),
        "{value}"
    );

    let req = json_request(
        Method::PATCH,
        "/api/admin/providers/fake",
        &json!({"enabled": true}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    sweep(&harness).await;
    let req = authorized(request(Method::GET, "/v1/models"), &harness.token);
    let (_, _, body) = call(&harness.router, req).await;
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["data"][0]["id"], "fake/model");
}

#[tokio::test]
async fn admin_providers_report_custom_auth_kind_and_header_without_the_secret() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;

    for create in [
        json!({
            "id": "bearerco",
            "display": "Bearer Co",
            "base_url": "https://bearer.example/v1",
            "auth": "bearer",
            "secret": "bearer-secret-1234",
            "model_source": "static",
            "models": ["inst-model"],
        }),
        json!({
            "id": "hdrco",
            "display": "Header Co",
            "base_url": "https://hdr.example/v1",
            "auth": "header",
            "auth_header": "X-Api-Key",
            "secret": "nexa-secret-5678", // gitleaks:allow (synthetic test secret)
            "model_source": "static",
            "models": ["inst-model"],
        }),
        json!({
            "id": "noauthco",
            "display": "No Auth Co",
            "base_url": "https://noauth.example/v1",
            "auth": "none",
            "model_source": "static",
            "models": ["inst-model"],
        }),
    ] {
        let req = json_request(Method::POST, "/api/admin/providers", &create);
        let (status, _, body) = call(&harness.router, req).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "{}",
            String::from_utf8_lossy(&body)
        );
    }

    let req = request(Method::GET, "/api/admin/providers");
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("bearer-secret-1234"), "{text}");
    assert!(!text.contains("nexa-secret-5678"), "{text}");
    let value: Value = serde_json::from_slice(&body).unwrap();
    let by_id = |id: &str| {
        value
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
            .clone()
    };

    let bearer = by_id("bearerco");
    assert_eq!(bearer["auth"], "bearer", "{bearer}");
    assert!(bearer.get("auth_header").is_none(), "{bearer}");
    assert!(bearer.get("secret").is_none(), "{bearer}");

    let header = by_id("hdrco");
    assert_eq!(header["auth"], "header", "{header}");
    assert_eq!(header["auth_header"], "X-Api-Key", "{header}");
    assert!(header.get("secret").is_none(), "{header}");

    let none = by_id("noauthco");
    assert_eq!(none["auth"], "none", "{none}");
    assert!(none.get("auth_header").is_none(), "{none}");
}

#[tokio::test]
async fn provider_stats_cover_the_last_day() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("hi".to_string()),
            ChatEvent::Done(FinishReason::Stop),
        ]),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            extra_providers: vec![("idle".to_string(), Vec::new())],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The request log is written asynchronously; the stats read the same rows.
    wait_for_request(&harness).await;

    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let providers = value.as_array().unwrap();
    let fake = providers
        .iter()
        .find(|provider| provider["id"] == "fake")
        .unwrap();
    assert_eq!(fake["stats_24h"]["requests"], 1, "{fake}");
    assert_eq!(fake["stats_24h"]["errors"], 0, "{fake}");
    assert_eq!(fake["stats_24h"]["success_rate"], 1.0, "{fake}");
    assert!(
        fake["stats_24h"]["ttft_p50_ms"].is_u64(),
        "expected a TTFT measurement: {fake}"
    );
    let idle = providers
        .iter()
        .find(|provider| provider["id"] == "idle")
        .unwrap();
    assert_eq!(idle["stats_24h"]["requests"], 0, "{idle}");
    assert_eq!(idle["stats_24h"]["errors"], 0, "{idle}");
    assert!(idle["stats_24h"]["success_rate"].is_null(), "{idle}");
    assert!(idle["stats_24h"]["ttft_p50_ms"].is_null(), "{idle}");
}

#[tokio::test]
async fn test_all_checks_every_eligible_provider_and_names_the_rest() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("pong".to_string()),
            ChatEvent::Done(FinishReason::Stop),
        ]),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            extra_providers: vec![("idle".to_string(), Vec::new())],
            settings: vec![("provider.idle.enabled", json!(true))],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/test-all",
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let results = value["results"].as_array().unwrap();
    let by_id = |id: &str| {
        results
            .iter()
            .find(|entry| entry["provider"] == id)
            .unwrap_or_else(|| panic!("missing {id} in {value}"))
    };
    let fake = by_id("fake");
    assert_eq!(fake["ok"], true, "{fake}");
    assert_eq!(fake["model"], "model", "{fake}");
    assert!(fake["latency_ms"].is_u64(), "{fake}");
    assert!(fake["error"].is_null(), "{fake}");
    let idle = by_id("idle");
    assert_eq!(idle["ok"], false, "{idle}");
    assert_eq!(idle["error"], "no_active_account", "{idle}");

    // An explicit list limits the run to the named providers.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/test-all",
        Some(&json!({"providers": ["fake"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let results = value["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{value}");
    assert_eq!(results[0]["provider"], "fake");
}

#[tokio::test]
async fn test_all_tries_a_listed_healthy_model_and_marks_what_it_skipped() {
    let provider = Arc::new(TestProvider::with_models(
        "fake",
        &["aaa-paid", "mmm-new", "zzz-good"],
    ));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "zzz-good".to_string(),
            },
            ChatEvent::Delta("pong".to_string()),
            ChatEvent::Done(FinishReason::Stop),
        ]),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            extra_providers: vec![("idle".to_string(), Vec::new())],
            settings: vec![("provider.idle.enabled", json!(true))],
            ..HarnessOptions::default()
        },
    )
    .await;
    // The first model in catalog order needs credits and was hidden; the last one passed.
    let now = now_ms();
    harness
        .store
        .record_model_health(
            "fake",
            "aaa-paid",
            ob_store::ModelHealth::Hard("model_requires_credits".to_string()),
            now,
        )
        .unwrap();
    harness
        .store
        .record_model_health("fake", "zzz-good", ob_store::ModelHealth::Pass, now)
        .unwrap();

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/test-all",
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let results = value["results"].as_array().unwrap();
    let by_id = |id: &str| {
        results
            .iter()
            .find(|entry| entry["provider"] == id)
            .unwrap_or_else(|| panic!("missing {id} in {value}"))
    };
    let fake = by_id("fake");
    assert_eq!(fake["model"], "zzz-good", "{fake}");
    assert_eq!(fake["skipped"], false, "{fake}");
    let idle = by_id("idle");
    assert_eq!(idle["skipped"], true, "{idle}");
    assert_eq!(idle["error"], "no_active_account", "{idle}");
}

#[tokio::test]
async fn account_json_exposes_the_router_cooldown() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Error(ChatError::new(Kind::RateLimit, "slow down").with_code("rate_limited")),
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
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");

    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/accounts", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let row = &value.as_array().unwrap()[0];
    let until = row["cooldown_until_ms"]
        .as_i64()
        .unwrap_or_else(|| panic!("no cooldown in {row}"));
    assert!(until > now_ms(), "{row}");
    assert_eq!(row["cooldown_reason"], "rate_limited", "{row}");
    assert_eq!(row["cooldown_model"], "model", "{row}");
}

#[tokio::test]
async fn requests_filter_by_error_code_and_offer_facets() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("hi".to_string()),
            ChatEvent::Done(FinishReason::Stop),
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

    // The successful row names its account; a pre-commit failure has no account to name.
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for_request(&harness).await;
    harness.provider.behave(
        "a",
        Behaviour::Error(ChatError::new(Kind::RateLimit, "slow down").with_code("rate_limited")),
    );
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    for _ in 0..50 {
        let (_, value) = admin_call(
            &harness,
            Method::GET,
            "/api/admin/requests?error_code=rate_limited",
            None,
        )
        .await;
        if value["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (status, value) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/requests?error_code=rate_limited",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["items"].as_array().unwrap().len(), 1, "{value}");
    let (status, value) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/requests?error_code=quota_exhausted",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(value["items"].as_array().unwrap().is_empty(), "{value}");

    let (status, facets) =
        admin_call(&harness, Method::GET, "/api/admin/requests/facets", None).await;
    assert_eq!(status, StatusCode::OK, "{facets}");
    let accounts = facets["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1, "{facets}");
    assert_eq!(accounts[0]["name"], "a", "{facets}");
    assert_eq!(accounts[0]["provider"], "fake", "{facets}");
    assert_eq!(facets["keys"].as_array().unwrap().len(), 1, "{facets}");
    assert!(
        facets["error_codes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|code| code == "rate_limited"),
        "{facets}"
    );
}

#[tokio::test]
async fn a_failover_step_gets_the_system_prompt_of_the_model_it_uses() {
    let provider = Arc::new(TestProvider::with_models("fake", &["model", "alt"]));
    provider.behave_model(
        "model",
        Behaviour::Error(ChatError::new(Kind::Upstream, "first is down").with_code("boom")),
    );
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, combo) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/chain",
        Some(&json!({
            "mode": "fallback",
            "steps": ["fake/model", "fake/alt"],
            "force": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{combo}");
    let (status, combo_prompt) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/system-prompts",
        Some(&json!({
            "target_kind": "combo",
            "target": "chain",
            "mode": "replace",
            "text": "FROM-COMBO",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{combo_prompt}");
    let (status, model_prompt) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/system-prompts",
        Some(&json!({
            "target_kind": "model",
            "target": "fake/alt",
            "mode": "replace",
            "text": "FROM-MODEL {{model}}",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{model_prompt}");
    let model_prompt_id = model_prompt["id"].as_str().unwrap().to_string();

    let (status, body) = chat(&harness, chat_body("combo:chain", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let seen = provider.last_request().unwrap();
    assert_eq!(seen.model, "alt");
    assert_eq!(seen.messages[0].role, ob_core::Role::System);
    assert_eq!(seen.messages[0].content, "FROM-MODEL alt");

    let item = wait_for_request(&harness).await;
    let id = item["id"].as_str().unwrap().to_string();
    for _ in 0..50 {
        if let Some(row) = harness.store.request_by_id(&id).unwrap()
            && row.prompt_id.as_deref() == Some(model_prompt_id.as_str())
        {
            assert_eq!(row.prompt_version, Some(1));
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the serving model's prompt never reached the request row");
}

fn quota_bucket(remaining: f64) -> QuotaBucket {
    QuotaBucket {
        bucket: "5h".to_string(),
        group: None,
        remaining,
        total: Some(100.0),
        reset_at_ms: Some(now_ms() + 3_600_000),
        synthetic: false,
    }
}

#[tokio::test]
async fn account_json_reports_the_quota_forecast_and_the_agy_lease() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.set_quota(Quota {
        buckets: vec![quota_bucket(0.5)],
    });
    let lease = Arc::new(FakeLease::default());
    let mut flagged = account("fake", "flagged", 0, None);
    flagged.meta = json!({"linked_to_agy": true});
    let harness = build_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![
                account("fake", "plain", 0, None),
                flagged,
                account("fake", "leased", 0, None),
            ],
            lease: Some(lease.clone() as Arc<dyn AccountLease>),
            ..HarnessOptions::default()
        },
    )
    .await;
    let rows = harness.store.list_accounts().unwrap();
    let id = |name: &str| {
        rows.iter()
            .find(|row| row.name == name)
            .unwrap()
            .id
            .0
            .clone()
    };
    *lease.leased.lock().unwrap() = Some(AccountId(id("leased")));
    let plain = id("plain");

    let req = json_request(
        Method::POST,
        &format!("/api/admin/accounts/{plain}/probe"),
        &json!({}),
    );
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(120)).await;
    provider.set_quota(Quota {
        buckets: vec![quota_bucket(0.25)],
    });
    let req = json_request(
        Method::POST,
        &format!("/api/admin/accounts/{plain}/probe"),
        &json!({}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        value["quota"][0]["eta_exhausted_ms"].is_i64(),
        "a drop between two probes is a forecast: {value}"
    );

    let req = request(Method::GET, "/api/admin/accounts");
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    let by_name = |name: &str| {
        value
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(by_name("flagged")["linked_to_agy"], true);
    assert_eq!(by_name("leased")["linked_to_agy"], true);
    assert!(
        by_name("plain").get("linked_to_agy").is_none(),
        "only linked accounts carry the flag"
    );
}

#[tokio::test]
async fn instance_ids_that_clash_with_builtins_or_prefix_aliases_are_reserved() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;

    for (id, clash) in [
        ("fake", "fake"),
        ("gemini", "gemini"),
        ("ofm", "free"),
        ("ag", "antigravity"),
        ("gsb", "gemini"),
    ] {
        let create = json!({
            "id": id,
            "display": id,
            "base_url": "https://nexa.example/v1",
            "auth": "none",
            "model_source": "static",
            "models": ["inst-model"],
        });
        let req = json_request(Method::POST, "/api/admin/providers", &create);
        let (status, _, body) = call(&harness.router, req).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{}",
            String::from_utf8_lossy(&body)
        );
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"]["code"], "id_reserved", "{value}");
        assert!(
            value["error"]["message"].as_str().unwrap().contains(clash),
            "the message must name the clash: {value}"
        );
    }
}

#[tokio::test]
async fn a_shared_account_counts_for_health_and_readiness() {
    let provider = Arc::new(TestProvider::with_model("free", "model").with_shared_account());
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let req = request(Method::GET, "/api/admin/providers");
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    let free = value
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["id"] == "free")
        .unwrap();
    assert_eq!(free["accounts_total"], 1, "{free}");
    assert_eq!(free["accounts_ready"], 1, "{free}");
    assert_eq!(free["health"], "healthy", "{free}");
}

fn provider_row<'a>(value: &'a Value, id: &str) -> &'a Value {
    value
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["id"] == id)
        .unwrap_or_else(|| panic!("{id} is missing from {value}"))
}

/// A cooldown ladder short enough that every request in a test reaches the upstream.
fn short_cooldowns() -> RouterConfig {
    RouterConfig {
        cooldown_ladder: vec![Duration::from_millis(1)],
        ..RouterConfig::default()
    }
}

fn device_blocked() -> Behaviour {
    Behaviour::Error(
        ChatError::new(Kind::Upstream, "couldn't verify this device").with_code("api_error"),
    )
}

fn answer() -> Behaviour {
    Behaviour::Events(vec![
        ChatEvent::Start {
            served_model: "model".to_string(),
        },
        ChatEvent::Delta("hi".to_string()),
        ChatEvent::Done(FinishReason::Stop),
    ])
}

/// Sends `count` chats, each waiting out the short cooldown of the one before.
async fn failing_chats(harness: &Harness, model: &str, count: usize) {
    for _ in 0..count {
        let (status, body) = chat(harness, chat_body(model, false, false)).await;
        assert!(!status.is_success(), "{body}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn provider_health(harness: &Harness, id: &str) -> Value {
    let (status, value) = admin_call(harness, Method::GET, "/api/admin/providers", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    provider_row(&value, id).clone()
}

#[tokio::test]
async fn an_account_whose_attempts_all_fail_makes_the_provider_down() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave("a", device_blocked());
    let harness = build_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            router_config: short_cooldowns(),
            ..HarnessOptions::default()
        },
    )
    .await;

    failing_chats(&harness, "fake/model", 2).await;
    assert_eq!(provider_health(&harness, "fake").await["health"], "healthy");
    failing_chats(&harness, "fake/model", 1).await;

    // Health only: the account is still ready and routable.
    let fake = provider_health(&harness, "fake").await;
    assert_eq!(fake["accounts_ready"], 1, "{fake}");
    assert_eq!(fake["accounts_blocked"], 0, "{fake}");
    assert_eq!(fake["health"], "down", "{fake}");

    // One committed answer clears it.
    provider.behave("a", answer());
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(provider_health(&harness, "fake").await["health"], "healthy");
}

#[tokio::test]
async fn a_failing_shared_account_makes_the_provider_down() {
    let provider = Arc::new(TestProvider::with_model("free", "model").with_shared_account());
    provider.behave("shared", device_blocked());
    let harness = build_harness(
        provider,
        HarnessOptions {
            router_config: short_cooldowns(),
            ..HarnessOptions::default()
        },
    )
    .await;

    failing_chats(&harness, "free/model", 3).await;

    let free = provider_health(&harness, "free").await;
    assert_eq!(free["accounts_ready"], 1, "{free}");
    assert_eq!(free["health"], "down", "{free}");
}

#[tokio::test]
async fn an_account_starting_and_stopping_to_fail_publishes_provider_health() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave("a", device_blocked());
    let harness = build_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            router_config: short_cooldowns(),
            ..HarnessOptions::default()
        },
    )
    .await;
    let mut events = harness.events.subscribe();

    failing_chats(&harness, "fake/model", 3).await;
    let event = next_provider_health(&mut events).await;
    assert_eq!(event.data["id"], "fake", "{:?}", event.data);
    assert_eq!(event.data["health"], "down", "{:?}", event.data);

    provider.behave("a", answer());
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let event = next_provider_health(&mut events).await;
    assert_eq!(event.data["health"], "healthy", "{:?}", event.data);
}

async fn next_provider_health(events: &mut tokio::sync::broadcast::Receiver<Event>) -> Event {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.expect("the bus stays open");
            if event.kind == "provider.health" {
                break event;
            }
        }
    })
    .await
    .expect("a provider.health event")
}

#[tokio::test]
async fn a_model_cooldown_does_not_make_an_account_unready() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Error(ChatError::new(Kind::RateLimit, "slow down").with_code("rate_limited")),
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
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");

    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let fake = provider_row(&value, "fake");
    assert_eq!(fake["accounts_total"], 1, "{fake}");
    assert_eq!(fake["accounts_ready"], 1, "{fake}");
    assert_eq!(fake["accounts_blocked"], 0, "{fake}");
    assert_eq!(fake["health"], "healthy", "{fake}");
}

#[tokio::test]
async fn account_wide_scopes_make_the_account_unready() {
    for code in ["ip_blocked", "global_cap", "hourly_ceiling"] {
        let provider = Arc::new(TestProvider::with_model("freepi", "model"));
        provider.behave(
            "a",
            Behaviour::Error(
                ChatError::new(Kind::RateLimit, "blocked")
                    .with_code(code)
                    .with_retry_after(Duration::from_secs(60)),
            ),
        );
        let harness = build_harness(
            provider,
            HarnessOptions {
                accounts: vec![account("freepi", "a", 0, None)],
                ..HarnessOptions::default()
            },
        )
        .await;

        let (status, body) = chat(&harness, chat_body("freepi/model", false, false)).await;
        assert!(!status.is_success(), "{code}: {body}");

        let (status, value) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
        assert_eq!(status, StatusCode::OK, "{value}");
        let row = provider_row(&value, "freepi");
        assert_eq!(row["accounts_ready"], 0, "{code}: {row}");
        assert_eq!(row["accounts_blocked"], 1, "{code}: {row}");
        assert_eq!(row["health"], "down", "{code}: {row}");
    }
}

#[tokio::test]
async fn provider_health_is_limited_when_some_accounts_cannot_serve() {
    for account_status in [
        AccountStatus::Expired,
        AccountStatus::Paused,
        AccountStatus::Quarantined,
    ] {
        let provider = Arc::new(TestProvider::with_model("fake", "model"));
        let harness = build_harness(
            provider,
            HarnessOptions {
                accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
                ..HarnessOptions::default()
            },
        )
        .await;
        let rows = harness.store.list_accounts().unwrap();
        let b = rows.iter().find(|row| row.name == "b").unwrap();
        harness
            .store
            .update_account(
                &b.id,
                AccountPatch {
                    status: Some((account_status, None)),
                    ..AccountPatch::default()
                },
            )
            .unwrap();

        let (status, value) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
        assert_eq!(status, StatusCode::OK, "{value}");
        let fake = provider_row(&value, "fake");
        assert_eq!(fake["accounts_ready"], 1, "{account_status:?}: {fake}");
        assert_eq!(fake["health"], "limited", "{account_status:?}: {fake}");
    }
}

#[tokio::test]
async fn a_paid_only_daily_cap_leaves_the_account_ready() {
    for code in ["daily_cap", "insufficient_quota"] {
        let provider = Arc::new(TestProvider::with_model("freepi", "model"));
        provider.behave(
            "a",
            Behaviour::Error(
                ChatError::new(Kind::RateLimit, "daily cap")
                    .with_code(code)
                    .with_retry_after(Duration::from_secs(60)),
            ),
        );
        let harness = build_harness(
            provider,
            HarnessOptions {
                accounts: vec![account("freepi", "a", 0, None)],
                ..HarnessOptions::default()
            },
        )
        .await;

        let (status, body) = chat(&harness, chat_body("freepi/model", false, false)).await;
        assert!(!status.is_success(), "{code}: {body}");

        // Free models still run on this account, so it stays ready for the provider.
        let (status, value) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
        assert_eq!(status, StatusCode::OK, "{value}");
        let row = provider_row(&value, "freepi");
        assert_eq!(row["accounts_ready"], 1, "{code}: {row}");
        assert_eq!(row["accounts_blocked"], 0, "{code}: {row}");
        assert_eq!(row["health"], "healthy", "{code}: {row}");
    }
}

#[tokio::test]
async fn a_shared_account_blocked_by_the_router_makes_the_provider_unready() {
    let provider = Arc::new(TestProvider::with_model("free", "model").with_shared_account());
    provider.behave(
        "shared",
        Behaviour::Error(ChatError::new(Kind::Auth, "rejected").with_code("credential_rejected")),
    );
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let (status, body) = chat(&harness, chat_body("free/model", false, false)).await;
    assert!(!status.is_success(), "{body}");

    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let free = provider_row(&value, "free");
    assert_eq!(free["accounts_total"], 1, "{free}");
    assert_eq!(free["accounts_ready"], 0, "{free}");
    assert_eq!(free["accounts_blocked"], 1, "{free}");
    assert_eq!(free["health"], "down", "{free}");
}

#[tokio::test]
async fn an_expired_account_reports_the_provider_as_limited() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let rows = harness.store.list_accounts().unwrap();
    let a = rows.iter().find(|row| row.name == "a").unwrap();
    let mut events = harness.events.subscribe();
    harness.events.emit(ob_core::Event {
        ts_ms: now_ms(),
        level: ob_core::Level::Warn,
        kind: "account.status".to_string(),
        provider: Some("fake".to_string()),
        account_id: Some(a.id.clone()),
        request_id: None,
        message: "account a -> Expired".to_string(),
        data: json!({"from": "active", "to": "expired", "reason": "credential_rejected"}),
    });

    let event = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.expect("the bus stays open");
            if event.kind == "provider.health" {
                break event;
            }
        }
    })
    .await
    .expect("a provider.health event");
    assert_eq!(event.data["id"], "fake", "{:?}", event.data);
    assert_eq!(event.data["health"], "limited", "{:?}", event.data);
}

#[tokio::test]
async fn a_model_cooldown_does_not_reduce_provider_readiness() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Error(ChatError::new(Kind::RateLimit, "slow down").with_code("rate_limited")),
    );
    provider.behave(
        "b",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("hi".to_string()),
            ChatEvent::Done(FinishReason::Stop),
        ]),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let fake = provider_row(&value, "fake");
    assert_eq!(fake["accounts_ready"], 2, "{fake}");
    assert_eq!(fake["accounts_blocked"], 0, "{fake}");
    assert_eq!(fake["health"], "healthy", "{fake}");
}

#[tokio::test]
async fn mcp_status_lists_a_provider_that_has_only_a_shared_account() {
    let provider = Arc::new(TestProvider::with_model("free", "model").with_shared_account());
    let harness = build_harness(
        provider,
        HarnessOptions {
            scopes: vec![Scope::Mcp],
            ..HarnessOptions::default()
        },
    )
    .await;
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "status", "arguments": {}}
    });
    let mut req = authorized(json_request(Method::POST, "/mcp", &body), &harness.token);
    req.headers_mut().insert(
        "accept",
        "application/json, text/event-stream".parse().unwrap(),
    );
    let (status, _, body) = call(&harness.router, req).await;
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::OK, "{value}");
    let providers = value["result"]["structuredContent"]["providers"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let free = providers
        .iter()
        .find(|row| row["provider"] == "free")
        .unwrap_or_else(|| panic!("free is missing from status: {value}"));
    assert_eq!(free["health"], "healthy", "{free}");
    assert_eq!(free["accounts_ready"], 1, "{free}");
}

fn media_store(dir: &TempDir) -> Arc<MediaStore> {
    Arc::new(MediaStore::new(
        dir.path().join("media"),
        [9u8; 32],
        1 << 20,
        Duration::from_secs(60 * 60),
    ))
}

async fn gemini_media_harness() -> (Harness, Arc<MediaStore>, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let media = media_store(&dir);
    let provider = Arc::new(TestProvider::with_model("gemini", "gemini-4-carbon"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("gemini", "g", 0, None)],
            media: Some(Arc::clone(&media)),
            ..HarnessOptions::default()
        },
    )
    .await;
    (harness, media, dir)
}

#[tokio::test]
async fn images_are_generated_stored_and_fetched_with_a_key_or_signature() {
    let (harness, media, _dir) = gemini_media_harness().await;
    let body = json!({"model": "gemini/gemini-4-carbon", "prompt": "a cat"});
    let req = authorized(
        json_request(Method::POST, "/v1/images/generations", &body),
        &harness.token,
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    let url = value["data"][0]["url"].as_str().unwrap().to_string();
    assert!(url.starts_with("/v1/media/"), "{value}");
    assert_eq!(value["data"][0]["revised_prompt"], "a cat");
    assert_eq!(value["data"][0]["mime_type"], "image/png");
    let media_call = harness.provider.last_media().unwrap();
    assert_eq!(media_call.0, MediaKind::Image);
    assert_eq!(media_call.1, "a cat");
    assert_eq!(media_call.2["model"], "gemini-4-carbon");

    let req = authorized(request(Method::GET, &url), &harness.token);
    let (status, headers, bytes) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(bytes, b"PNGDATA");
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));

    let (status, _, _) = call(&harness.router, request(Method::GET, &url)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let keyed = format!("{url}?key={}", harness.token);
    let (status, _, body) = call(&harness.router, request(Method::GET, &keyed)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(String::from_utf8_lossy(&body).contains("api_key_in_query"));

    let id = url.trim_start_matches("/v1/media/");
    let now = now_ms() / 1000;
    let exp = now + 60;
    let signed = format!("{url}?exp={exp}&sig={}", media.sign(id, exp));
    let (status, _, _) = call(&harness.router, request(Method::GET, &signed)).await;
    assert_eq!(status, StatusCode::OK, "a fresh signature is enough");

    let too_long = now + 60 * 60 + 5;
    let signed = format!("{url}?exp={too_long}&sig={}", media.sign(id, too_long));
    let (status, _, _) = call(&harness.router, request(Method::GET, &signed)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a URL lives at most an hour"
    );

    // The dashboard holds an admin session cookie, not an API key.
    let req = json_request(
        Method::POST,
        "/api/admin/session",
        &json!({"admin_key": ADMIN_KEY}),
    );
    let (status, session_headers, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cookie = session_headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let mut req = request(Method::GET, &url);
    req.headers_mut().insert(
        header::COOKIE,
        header::HeaderValue::from_str(&cookie).unwrap(),
    );
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "an admin session cookie is enough");

    let mut tunnel = request(Method::GET, &url);
    tunnel
        .headers_mut()
        .insert("cf-ray", header::HeaderValue::from_static("test"));
    let (status, _, _) = call(&harness.router, tunnel).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the tunnel is never a route");
}

#[tokio::test]
async fn media_generation_is_gemini_only_and_rejects_n_other_than_one() {
    let dir = tempfile::tempdir().unwrap();
    let media = media_store(&dir);
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            media: Some(media),
            ..HarnessOptions::default()
        },
    )
    .await;
    let req = authorized(
        json_request(
            Method::POST,
            "/v1/images/generations",
            &json!({"model": "fake/model", "prompt": "a cat"}),
        ),
        &harness.token,
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("unsupported_input"));

    let (harness, _, _dir) = gemini_media_harness().await;
    let req = authorized(
        json_request(
            Method::POST,
            "/v1/images/generations",
            &json!({"model": "gemini/gemini-4-carbon", "prompt": "a cat", "n": 2}),
        ),
        &harness.token,
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("unsupported_input"));
}

#[tokio::test]
async fn videos_use_the_video_lane() {
    let (harness, _, _dir) = gemini_media_harness().await;
    let req = authorized(
        json_request(
            Method::POST,
            "/v1/videos/generations",
            &json!({"model": "gemini/gemini-4-carbon", "prompt": "a wave"}),
        ),
        &harness.token,
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["data"][0]["mime_type"], "video/mp4");
    assert_eq!(harness.provider.last_media().unwrap().0, MediaKind::Video);
}

#[tokio::test]
async fn responses_adapter_maps_input_instructions_and_tools() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let body = json!({
        "model": "fake/model",
        "instructions": "be terse",
        "input": [
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hello"}]},
            {"type": "function_call", "call_id": "call_1", "name": "lookup", "arguments": "{\"q\":\"x\"}"},
            {"type": "function_call_output", "call_id": "call_1", "output": "42"}
        ],
        "tools": [{"type": "function", "name": "lookup", "description": "d", "parameters": {"type": "object"}}],
        "tool_choice": "auto",
        "max_output_tokens": 64
    });
    let req = authorized(
        json_request(Method::POST, "/v1/responses", &body),
        &harness.token,
    );
    let (status, _, bytes) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["object"], "response");
    assert_eq!(value["status"], "completed");
    assert_eq!(value["model"], "fake/model");
    assert_eq!(value["output"][0]["type"], "message");
    assert_eq!(value["output"][0]["content"][0]["text"], "hello");
    assert_eq!(value["usage"]["input_tokens"], 3);
    assert_eq!(value["usage"]["output_tokens"], 2);

    let sent = harness.provider.last_request().unwrap();
    assert_eq!(sent.model, "model");
    assert_eq!(sent.max_tokens, Some(64));
    assert_eq!(sent.messages[0].role, ob_core::Role::System);
    assert_eq!(sent.messages[0].content, json!("be terse"));
    assert_eq!(sent.messages[1].role, ob_core::Role::User);
    assert_eq!(
        sent.messages[1].content,
        json!([{"type": "text", "text": "hello"}])
    );
    assert_eq!(sent.messages[2].role, ob_core::Role::Assistant);
    assert_eq!(
        sent.messages[2].tool_calls.as_ref().unwrap()[0]["function"]["name"],
        "lookup"
    );
    assert_eq!(sent.messages[3].role, ob_core::Role::Tool);
    assert_eq!(sent.messages[3].tool_call_id.as_deref(), Some("call_1"));
    assert_eq!(sent.messages[3].content, json!("42"));
    let tools = sent.tools.unwrap();
    assert_eq!(tools[0]["function"]["name"], "lookup");
    assert_eq!(sent.tool_choice, Some(json!("auto")));

    let row = wait_for_request(&harness).await;
    assert_eq!(row["model"], "fake/model");
    assert_eq!(row["status"], "ok");
}

#[tokio::test]
async fn responses_stream_emits_created_deltas_and_completed() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("hi".to_string()),
            ChatEvent::Delta(" there".to_string()),
            ChatEvent::Usage(Usage {
                input: 3,
                output: 2,
                cached: 1,
                reasoning: 0,
            }),
            ChatEvent::Done(FinishReason::Stop),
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
    let body = json!({"model": "fake/model", "input": "hello", "stream": true});
    let req = authorized(
        json_request(Method::POST, "/v1/responses", &body),
        &harness.token,
    );
    let (status, _, bytes) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("event: response.created"), "{text}");
    assert!(text.contains("event: response.output_text.delta"), "{text}");
    assert!(text.contains("\"delta\":\"hi\""), "{text}");
    assert!(text.contains("\"delta\":\" there\""), "{text}");
    assert!(text.contains("event: response.completed"), "{text}");
    assert!(text.contains("\"output_tokens\":2"), "{text}");
}

#[tokio::test]
async fn responses_refuse_previous_response_id_instead_of_ignoring_it() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let body = json!({"model": "fake/model", "input": "hello", "previous_response_id": "resp_1"});
    let req = authorized(
        json_request(Method::POST, "/v1/responses", &body),
        &harness.token,
    );
    let (status, _, bytes) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&bytes).contains("unsupported_input"));
}

#[tokio::test]
async fn telegram_test_sends_through_the_installed_notifier() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let notifier = Arc::new(RecordingNotifier::default());
    let harness = build_harness(
        provider,
        HarnessOptions {
            settings: vec![("telegram", json!({"enabled": true, "chat_id": "42"}))],
            notifier: Some(Arc::clone(&notifier) as Arc<dyn Notifier>),
            ..HarnessOptions::default()
        },
    )
    .await;
    harness
        .store
        .set_secret_setting("telegram.bot_token", &Secret::new(b"123:abc".to_vec()))
        .unwrap();

    let req = request(Method::POST, "/api/admin/settings/telegram/test");
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(
        notifier.sent.lock().unwrap().as_slice(),
        ["<b>OneBridge</b> test notification".to_string()]
    );

    harness
        .store
        .set_setting("telegram", &json!({"enabled": false, "chat_id": "42"}))
        .unwrap();
    let req = request(Method::POST, "/api/admin/settings/telegram/test");
    let (_, _, body) = call(&harness.router, req).await;
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["ok"], false);
    assert!(value["error"].as_str().unwrap().contains("disabled"));
    assert_eq!(notifier.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn popup_login_reports_its_flow_and_capabilities_follow_the_tunnel() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.set_login_flow(LoginFlow::Popup);
    provider.set_opens_browser(true);
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let req = json_request(
        Method::POST,
        "/api/admin/login/start",
        &json!({"provider": "fake"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["flow"], "popup", "{value}");
    assert!(
        value["message"].as_str().unwrap().contains("Chrome"),
        "{value}"
    );
    assert_eq!(value["provider"], "fake");
    assert_eq!(value["interval_ms"], 2000);
    assert!(value["expires_at_ms"].as_i64().unwrap() > now_ms());
    assert!(value["user_code"].is_null(), "{value}");
    let id = value["id"].as_str().unwrap().to_string();

    let req = request(Method::GET, "/api/admin/capabilities");
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["browser_login"], true, "loopback sees the Mac");

    let mut req = authorized(request(Method::GET, "/api/admin/capabilities"), ADMIN_KEY);
    req.headers_mut()
        .insert("cf-ray", header::HeaderValue::from_static("test"));
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["browser_login"], false, "the tunnel is remote");

    let req = request(Method::DELETE, &format!("/api/admin/login/{id}"));
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn a_popup_login_is_refused_when_remote_or_without_a_browser() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.set_login_flow(LoginFlow::Popup);
    provider.set_opens_browser(true);

    // A request through the tunnel is remote even when it lands on the Mac.
    let remote = build_harness(Arc::clone(&provider), HarnessOptions::default()).await;
    let mut req = authorized(
        json_request(
            Method::POST,
            "/api/admin/login/start",
            &json!({"provider": "fake"}),
        ),
        ADMIN_KEY,
    );
    req.headers_mut()
        .insert("cf-ray", header::HeaderValue::from_static("test"));
    let (status, _, body) = call(&remote.router, req).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        value["error"]["code"], "browser_login_unavailable",
        "{value}"
    );
    assert_eq!(
        provider.attempts.load(Ordering::SeqCst),
        0,
        "a remote dashboard must not open a Chrome window on the host"
    );

    // A host without a display (bbserver, browser_login false) refuses it on loopback too.
    let headless = build_harness(
        Arc::clone(&provider),
        HarnessOptions {
            browser_login: false,
            ..HarnessOptions::default()
        },
    )
    .await;
    let req = json_request(
        Method::POST,
        "/api/admin/login/start",
        &json!({"provider": "fake"}),
    );
    let (status, _, body) = call(&headless.router, req).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(provider.attempts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_no_auth_instance_can_add_an_account_without_a_secret() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(Arc::clone(&provider), HarnessOptions::default()).await;

    let req = json_request(
        Method::POST,
        "/api/admin/providers",
        &json!({
            "id": "noauth",
            "base_url": "http://example.test/v1",
            "auth": "none",
            "model_source": "static",
            "models": ["m1"],
        }),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );

    let req = json_request(
        Method::POST,
        "/api/admin/accounts",
        &json!({"provider": "noauth", "name": "free", "secret": ""}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["provider"], "noauth", "{value}");
}

#[tokio::test]
async fn cancelling_a_pending_login_keeps_the_cancelled_state() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.fail_poll_after_cancel();
    let harness = build_harness(Arc::clone(&provider), HarnessOptions::default()).await;

    let req = json_request(
        Method::POST,
        "/api/admin/login/start",
        &json!({"provider": "fake"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let start: Value = serde_json::from_slice(&body).unwrap();
    let id = start["id"].as_str().unwrap().to_string();

    // Let the poll task read "pending" and start its 2 s sleep, so the DELETE lands while
    // it is in flight instead of before the task ever runs.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let req = request(Method::DELETE, &format!("/api/admin/login/{id}"));
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // The polling loop sleeps 2 s; let it wake once so a late provider failure would land.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let req = request(Method::GET, &format!("/api/admin/login/{id}"));
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["state"], "cancelled", "{value}");
}

#[tokio::test]
async fn a_command_code_key_is_checked_and_gets_an_initial_model_set() {
    let provider = Arc::new(TestProvider::new("commandcode", Vec::new()));
    provider.set_check(Err(ChatError::new(
        Kind::Auth,
        "CommandCode key was rejected",
    )
    .with_code("invalid_credentials")));
    provider.set_catalog(Ok(Vec::new()));
    let harness = build_harness(Arc::clone(&provider), HarnessOptions::default()).await;

    let req = json_request(
        Method::POST,
        "/api/admin/accounts",
        &json!({"provider": "commandcode", "name": "bad", "secret": "user_bad_key"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"]["code"], "credential_rejected", "{value}");
    assert!(
        harness.store.list_accounts().unwrap().is_empty(),
        "a rejected key must not be saved"
    );

    provider.set_check(Ok(()));
    provider.set_catalog(Ok(vec![Model {
        id: "cc-one".to_string(),
        display: None,
        context: None,
        caps: Default::default(),
    }]));
    let req = json_request(
        Method::POST,
        "/api/admin/accounts",
        &json!({"provider": "commandcode", "name": "good", "secret": "user_good_key"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let rows = harness.store.list_accounts().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].meta["models"][0]["name"], "cc-one",
        "the pasted key must start with the catalog as its model set: {:?}",
        rows[0].meta
    );

    // Pasting a CPA JSON credential with its own model set and plan keeps its selection
    // instead of overwriting meta.models. The plan preset is derived at routing time, so the
    // stored priority stays the owner's override (none here) and a later plan change counts.
    let req = json_request(
        Method::POST,
        "/api/admin/accounts",
        &json!({
            "provider": "commandcode",
            "name": "cpa-go",
            "plan": "go",
            "secret": r#"{"api_key":"user_cpa_key","plan":"go","models":[{"name":"cc-custom","alias":"cc"}]}"#,
        }),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let rows = harness.store.list_accounts().unwrap();
    let cpa = rows.iter().find(|row| row.name == "cpa-go").unwrap();
    assert_eq!(
        cpa.priority, 0,
        "the plan preset must not be stored as an override"
    );
    assert!(
        cpa.meta.get("models").is_none(),
        "custom models in secret JSON must not be clobbered by catalog seeding: {:?}",
        cpa.meta
    );
}

#[tokio::test]
async fn probing_an_account_fails_when_its_credential_is_rejected() {
    let provider = Arc::new(TestProvider::new("commandcode", Vec::new()));
    provider.set_check(Err(ChatError::new(
        Kind::Auth,
        "CommandCode key was rejected",
    )
    .with_code("invalid_credentials")));
    provider.set_catalog(Ok(Vec::new()));
    let harness = build_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("commandcode", "cc", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let id = harness.store.list_accounts().unwrap()[0].id.0.clone();
    let req = request(Method::POST, &format!("/api/admin/accounts/{id}/probe"));
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::BAD_GATEWAY,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"]["code"], "invalid_credentials", "{value}");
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

/// A paused or deleted account leaves the provider's live set, so per-account background work
/// (Gemini cookie rotation) stops touching it. Found in the M5 cut-over: a paused gsb import
/// kept rotating next to gemini-stealth-bridge and logged three accounts out.
#[tokio::test]
async fn pausing_or_deleting_an_account_drops_it_from_the_providers_live_set() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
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
    let ids: Vec<String> = accounts
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_string())
        .collect();
    let retained = || {
        let mut ids = harness
            .provider
            .retained
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_default();
        ids.sort();
        ids
    };
    let mut both = ids.clone();
    both.sort();

    let pause = json_request(
        Method::PATCH,
        &format!("/api/admin/accounts/{}", ids[0]),
        &json!({"status": "paused"}),
    );
    assert_eq!(call(&harness.router, pause).await.0, StatusCode::OK);
    assert_eq!(retained(), vec![ids[1].clone()]);

    let resume = json_request(
        Method::PATCH,
        &format!("/api/admin/accounts/{}", ids[0]),
        &json!({"status": "active"}),
    );
    assert_eq!(call(&harness.router, resume).await.0, StatusCode::OK);
    assert_eq!(retained(), both);

    let delete = request(Method::DELETE, &format!("/api/admin/accounts/{}", ids[1]));
    assert!(call(&harness.router, delete).await.0.is_success());
    assert_eq!(retained(), vec![ids[0].clone()]);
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

// --- M3 observe and manage ----------------------------------------------------------------

async fn admin_call(
    harness: &Harness,
    method: Method,
    path: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let req = match body {
        Some(body) => json_request(method, path, body),
        None => request(method, path),
    };
    let (status, _, bytes) = call(&harness.router, req).await;
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

/// The request writer batches up to one second; poll until it has what the test needs.
async fn wait_for_request(harness: &Harness) -> Value {
    for _ in 0..50 {
        let (status, value) = admin_call(harness, Method::GET, "/api/admin/requests", None).await;
        assert_eq!(status, StatusCode::OK);
        if let Some(item) = value["items"].as_array().and_then(|items| items.first()) {
            return item.clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the request log never received the row");
}

#[tokio::test]
async fn request_rows_carry_the_http_status_the_client_got() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, body) = chat(&harness, chat_body("nope/model", false, false)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let item = wait_for_request(&harness).await;
    assert_eq!(item["status"], "error");
    assert_eq!(item["http_status"], 400);
}

#[tokio::test]
async fn requests_detail_and_usage_serve_the_observe_contract() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("hi".to_string()),
            ChatEvent::Usage(Usage {
                input: 3,
                output: 2,
                cached: 0,
                reasoning: 0,
            }),
            ChatEvent::Done(FinishReason::Stop),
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

    let item = wait_for_request(&harness).await;
    assert_eq!(item["model"], "fake/model");
    assert_eq!(item["status"], "ok");
    assert_eq!(item["provider"], "fake");
    assert_eq!(item["tokens"]["in"], 3);
    assert_eq!(item["tokens"]["out"], 2);
    let id = item["id"].as_str().unwrap().to_string();

    // Timeline rows are events with this request id; poll until the batch lands.
    let mut timeline = Vec::new();
    for _ in 0..50 {
        let (status, value) = admin_call(
            &harness,
            Method::GET,
            &format!("/api/admin/requests/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        timeline = value["timeline"].as_array().cloned().unwrap_or_default();
        if timeline.iter().any(|entry| entry["kind"] == "done") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let kinds: Vec<&str> = timeline
        .iter()
        .filter_map(|entry| entry["kind"].as_str())
        .collect();
    for expected in ["attempt", "commit", "done"] {
        assert!(kinds.contains(&expected), "timeline is {kinds:?}");
    }

    let (status, usage) = admin_call(&harness, Method::GET, "/api/admin/usage?days=7", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(usage["daily"].as_array().unwrap().len(), 7);
    assert!(usage["totals"]["requests"].as_i64().unwrap() >= 1);
    let by_model = usage["by_model"].as_array().unwrap();
    assert!(
        by_model
            .iter()
            .any(|row| row["model"] == "fake/model" && row["provider"] == "fake"),
        "by_model = {by_model:?}, totals = {}",
        usage["totals"]
    );

    let (status, overview) = admin_call(&harness, Method::GET, "/api/admin/overview", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(overview["today"]["requests"].as_i64().unwrap() >= 1);
    assert_eq!(overview["per_minute"].as_array().unwrap().len(), 60);
    assert!(
        overview["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|provider| provider["id"] == "fake")
    );
    assert!(overview["activity"].as_array().is_some());
}

#[tokio::test]
async fn a_system_prompt_is_applied_and_recorded() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("ok".to_string()),
            ChatEvent::Done(FinishReason::Stop),
        ]),
    );
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, prompt) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/system-prompts",
        Some(&json!({
            "target_kind": "model",
            "target": "fake/model",
            "mode": "prepend",
            "text": "Owner says {{model}} via {{provider}} on {{date}}",
            "enabled": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{prompt}");
    let prompt_id = prompt["id"].as_str().unwrap().to_string();
    assert_eq!(prompt["version"], 1);

    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let seen = provider.last_request().unwrap();
    let first = &seen.messages[0];
    assert_eq!(first.role, ob_core::Role::System);
    let text = first.content.as_str().unwrap();
    assert!(text.starts_with("Owner says model via fake on "), "{text}");
    assert!(!text.contains("{{"));

    let item = wait_for_request(&harness).await;
    assert_eq!(item["model"], "fake/model");
    let id = item["id"].as_str().unwrap().to_string();
    for _ in 0..50 {
        if let Some(row) = harness.store.request_by_id(&id).unwrap()
            && row.prompt_id.as_deref() == Some(prompt_id.as_str())
        {
            assert_eq!(row.prompt_version, Some(1));
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("prompt id never reached the request row");
}

#[tokio::test]
async fn combo_stats_and_used_by_come_from_the_request_log() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/fast",
        Some(&json!({"mode": "fallback", "steps": ["fake/model"], "force": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    for (id, status, ts) in [
        ("r1", 200, now),
        ("r2", 200, now),
        ("r3", 502, now),
        ("old", 200, now - 90_000_000),
    ] {
        harness.store.log_request(RequestLog {
            id: id.to_string(),
            ts_ms: ts,
            key_id: Some("key-1".to_string()),
            model: "fast".to_string(),
            served_model: None,
            routed_model: None,
            provider: Some("fake".to_string()),
            account_id: None,
            prompt_id: None,
            prompt_version: None,
            status,
            error_code: (status >= 400).then(|| "upstream_error".to_string()),
            ttft_ms: Some(50),
            duration_ms: 200,
            tokens_in: 5,
            tokens_out: 4,
            tokens_cached: 0,
            tokens_reasoning: 0,
            failovers: 0,
        });
    }
    harness.store.append_event(Event {
        ts_ms: now,
        level: Level::Warn,
        kind: "combo.step_over".to_string(),
        provider: None,
        account_id: None,
        request_id: Some("r3".to_string()),
        message: "stepped over".to_string(),
        data: json!({
            "chain": "combo:fast",
            "from": "fake/model",
            "to": "fake/backup",
            "code": "rate_limit",
        }),
    });
    // Both writes are queued behind the (single) writer; this one flushes them.
    harness
        .store
        .set_setting("test.flush", &json!(true))
        .unwrap();

    let (status, combos) = admin_call(&harness, Method::GET, "/api/admin/combos", None).await;
    assert_eq!(status, StatusCode::OK, "{combos}");
    let combo = &combos.as_array().unwrap()[0];
    assert_eq!(combo["stats"]["requests_24h"], 3);
    let success = combo["stats"]["success_rate"].as_f64().unwrap();
    assert!((success - 2.0 / 3.0).abs() < 1e-9, "{success}");
    assert_eq!(combo["stats"]["clients"], 1);
    assert_eq!(combo["used_by"], json!(["key-1"]));
    assert_eq!(combo["stats"]["last_step_over"]["from"], "fake/model");
    assert_eq!(combo["stats"]["last_step_over"]["to"], "fake/backup");
    assert_eq!(combo["stats"]["last_step_over"]["code"], "rate_limit");

    // The editor's own save reply carries the same numbers.
    let (status, combo) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/fast",
        Some(&json!({"mode": "fallback", "steps": ["fake/model"], "force": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(combo["stats"]["requests_24h"], 3);
}

#[tokio::test]
async fn routing_policy_round_trips_validates_and_persists() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let (status, policy) =
        admin_call(&harness, Method::GET, "/api/admin/routing/policy", None).await;
    assert_eq!(status, StatusCode::OK, "{policy}");
    assert_eq!(policy["max_attempts"], 3);
    assert_eq!(
        policy["failover_on"],
        json!(["quota", "rate_limit", "capacity", "server_error", "auth"])
    );
    assert_eq!(policy["first_token_only"], true);

    let (status, policy) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/routing/policy",
        Some(&json!({
            "max_attempts": 1,
            "failover_on": ["quota", "server_error"],
            "first_token_only": false,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{policy}");
    assert_eq!(policy["max_attempts"], 1);
    assert_eq!(policy["failover_on"], json!(["quota", "server_error"]));
    // Read-only, always true, whatever the body says.
    assert_eq!(policy["first_token_only"], true);

    // The live router answers the next GET, and the store holds the same policy.
    let (status, policy) =
        admin_call(&harness, Method::GET, "/api/admin/routing/policy", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(policy["max_attempts"], 1);
    assert_eq!(policy["failover_on"], json!(["quota", "server_error"]));
    let stored = harness
        .store
        .setting("routing.failover_policy")
        .unwrap()
        .expect("policy persisted");
    assert_eq!(stored["max_attempts"], 1);
    assert_eq!(stored["failover_on"], json!(["quota", "server_error"]));

    for body in [
        json!({"max_attempts": 0}),
        json!({"max_attempts": 11}),
        json!({"failover_on": ["bogus"]}),
    ] {
        let (status, value) = admin_call(
            &harness,
            Method::PUT,
            "/api/admin/routing/policy",
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {value}");
    }
}

#[tokio::test]
async fn combo_step_over_is_stored_validated_and_returned() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Done(FinishReason::Stop),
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

    // Omitted on a new combo: every pre-commit class (contract default).
    let (status, combo) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/solo",
        Some(&json!({"mode": "fallback", "steps": ["fake/model"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{combo}");
    assert_eq!(
        combo["step_over"],
        json!(["quota", "rate_limit", "capacity", "server_error"])
    );

    // A chosen list is stored and returned, and a later edit without it keeps it.
    let (status, combo) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/solo",
        Some(&json!({"mode": "fallback", "steps": ["fake/model"], "step_over": ["capacity"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{combo}");
    assert_eq!(combo["step_over"], json!(["capacity"]));
    let (status, combo) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/solo",
        Some(&json!({"mode": "round-robin", "steps": ["fake/model"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{combo}");
    assert_eq!(combo["step_over"], json!(["capacity"]));

    // Only the four pre-commit classes are accepted.
    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/solo",
        Some(&json!({"mode": "fallback", "steps": ["fake/model"], "step_over": ["auth"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");

    // A row written without a step-over value (old data) reads as all four.
    harness
        .store
        .upsert_combo("legacy", "fallback", 1, &["fake/model".to_string()])
        .unwrap();
    let (status, combos) = admin_call(&harness, Method::GET, "/api/admin/combos", None).await;
    assert_eq!(status, StatusCode::OK);
    let legacy = combos
        .as_array()
        .unwrap()
        .iter()
        .find(|combo| combo["name"] == "legacy")
        .unwrap();
    assert_eq!(
        legacy["step_over"],
        json!(["quota", "rate_limit", "capacity", "server_error"])
    );
}

#[tokio::test]
async fn aliases_refuse_self_and_cycles_but_save_a_chain() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;

    // A model alias cannot point to itself.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/aliases",
        Some(&json!({"kind": "model", "from": "loop/self", "to": "loop/self"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "alias_loop");

    // A prefix alias cannot point to itself either.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/aliases",
        Some(&json!({"kind": "prefix", "from": "loopx/", "to": "loopx/"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "alias_loop");

    // Build a model alias chain loop/a -> loop/b -> loop/c.
    for (from, to) in [("loop/a", "loop/b"), ("loop/b", "loop/c")] {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/aliases",
            Some(&json!({"kind": "model", "from": from, "to": to})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }

    // loop/c -> loop/a closes the circle and is refused.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/aliases",
        Some(&json!({"kind": "model", "from": "loop/c", "to": "loop/a"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "alias_loop");

    // The same pair under another kind does not close the model loop.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/aliases",
        Some(&json!({"kind": "prefix", "from": "loop/c", "to": "loop/a"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");

    // Extending the chain without closing it still saves.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/aliases",
        Some(&json!({"kind": "model", "from": "loop/d", "to": "loop/a"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert_eq!(value["from"], "loop/d");
}

#[tokio::test]
async fn combos_and_aliases_round_trip_through_the_admin_api() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("ok".to_string()),
            ChatEvent::Done(FinishReason::Stop),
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

    // An unknown step is refused unless forced.
    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/fast",
        Some(&json!({"mode": "fallback", "steps": ["fake/model", "fake/missing"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "unknown_model");

    let (status, combo) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/fast",
        Some(&json!({
            "mode": "round-robin",
            "stickiness": 2,
            "steps": ["fake/model"],
            "force": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{combo}");
    assert_eq!(combo["mode"], "round-robin");
    assert_eq!(combo["stickiness"], 2);
    assert_eq!(combo["steps"][0]["model"], "fake/model");
    let (status, combos) = admin_call(&harness, Method::GET, "/api/admin/combos", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(combos.as_array().unwrap().len(), 1);
    // The router took the chain without a restart.
    let (status, body) = chat(&harness, chat_body("combo:fast", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = admin_call(&harness, Method::DELETE, "/api/admin/combos/fast", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, alias) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/aliases",
        Some(&json!({"kind": "model", "provider": "fake", "from": "cheap", "to": "model"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{alias}");
    let alias_id = alias["id"].as_str().unwrap().to_string();
    assert_eq!(alias["source"], "user");
    let (status, body) = chat(&harness, chat_body("cheap", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/aliases",
        Some(&json!({"kind": "model", "provider": "fake", "from": "cheap", "to": "model"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(value["error"]["code"], "alias_exists");

    let (_, aliases) = admin_call(&harness, Method::GET, "/api/admin/aliases", None).await;
    let seed_id = aliases
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["source"] == "seed")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, value) = admin_call(
        &harness,
        Method::DELETE,
        &format!("/api/admin/aliases/{seed_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "seed_alias");
    let (status, _) = admin_call(
        &harness,
        Method::DELETE,
        &format!("/api/admin/aliases/{alias_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn settings_sections_system_and_peers_serve_the_manage_contract() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/retention",
        Some(&json!({"request_days": 3, "events_days": 5, "backup_keep": 2})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
    let (_, retention) =
        admin_call(&harness, Method::GET, "/api/admin/settings/retention", None).await;
    assert_eq!(retention["request_days"], 3);
    assert_eq!(retention["backup_keep"], 2);
    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/retention",
        Some(&json!({"request_days": 0})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");

    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/egress",
        Some(&json!({"fake": {"proxy_url": "http://127.0.0.1:9"}})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, egress) = admin_call(&harness, Method::GET, "/api/admin/settings/egress", None).await;
    assert_eq!(egress["fake"]["proxy_url_set"], true);
    assert!(egress["fake"].get("proxy_url").is_none());
    let plain = harness
        .store
        .setting("egress")
        .unwrap()
        .unwrap()
        .to_string();
    assert!(
        !plain.contains("127.0.0.1:9"),
        "the proxy URL is sealed: {plain}"
    );
    assert_eq!(
        harness
            .store
            .secret_setting("egress.fake")
            .unwrap()
            .expect("sealed egress")
            .expose_str(),
        Some("http://127.0.0.1:9")
    );
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/egress",
        Some(&json!({"fake": {"proxy_url": null}})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, egress) = admin_call(&harness, Method::GET, "/api/admin/settings/egress", None).await;
    assert!(egress.get("fake").is_none(), "{egress}");
    assert!(
        harness
            .store
            .secret_setting("egress.fake")
            .unwrap()
            .is_none()
    );

    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/telegram",
        Some(&json!({"enabled": true, "chat_id": "42", "bot_token": "123456789"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, telegram) =
        admin_call(&harness, Method::GET, "/api/admin/settings/telegram", None).await;
    assert_eq!(telegram["bot_token_set"], true);
    assert_eq!(telegram["bot_token_hint"], "6789");
    assert!(telegram.get("bot_token").is_none());

    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/agy",
        Some(&json!({"reserve_percent": 10})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, agy) = admin_call(&harness, Method::GET, "/api/admin/settings/agy", None).await;
    assert_eq!(agy["reserve_percent"], 10.0);

    let (status, system) = admin_call(&harness, Method::GET, "/api/admin/system", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(system["version"].is_string());
    assert!(system["uptime_s"].is_u64());
    assert!(system["db_size_bytes"].as_u64().unwrap() > 0);
    assert!(system["doctor"].as_array().is_some());

    let (status, peer) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/peers",
        Some(&json!({
            "name": "backup",
            "url": "https://peer.example.invalid",
            "admin_key": "peer-secret-key",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{peer}");
    assert_eq!(peer["admin_key_hint"], "-key");
    assert_eq!(peer["cf_client_id_set"], false);
    assert!(peer.get("admin_key").is_none());
    let peer_id = peer["id"].as_str().unwrap().to_string();
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/peers",
        Some(&json!({
            "name": "plain",
            "url": "http://peer.example.invalid",
            "admin_key": "k",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    let (status, _) = admin_call(
        &harness,
        Method::DELETE,
        &format!("/api/admin/peers/{peer_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

struct EmailImporter;

impl AccountImporter for EmailImporter {
    fn inspect(&self, provider: &str, secret: &Secret) -> Result<ImportedAccount, ChatError> {
        if secret.expose() == b"bad" {
            return Err(ChatError::new(Kind::Auth, "the cookie jar is unusable"));
        }
        let email = format!("{provider}@example.com");
        Ok(ImportedAccount {
            identity: Some(email.clone()),
            meta: json!({"email": email}),
            name: Some(email),
        })
    }
}

#[tokio::test]
async fn pasted_credentials_create_an_account_and_are_verified_once() {
    let provider = Arc::new(TestProvider::with_model("gemini", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            importers: vec![("gemini".to_string(), Arc::new(EmailImporter))],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "gemini", "name": "", "secret": "SID=...; SAPISID=..."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert_eq!(value["provider"], "gemini");
    assert_eq!(value["name"], "gemini@example.com");
    assert_eq!(value["details"]["email"], "gemini@example.com");
    assert!(value.get("secret").is_none());

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "gemini", "name": "x", "secret": "bad"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "credential_rejected");
}

// Keep the sync surface honest: statuses and tags the dashboard relies on.
#[test]
fn status_names_match_the_contract() {
    assert_eq!(
        serde_json::to_value(AccountStatus::Quarantined).unwrap(),
        json!("quarantined")
    );
}

// --- M6: auto profiles, bench and the peer proxy -----------------------------------------

#[tokio::test]
async fn auto_profiles_round_trip_and_label_the_served_model() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("ok".to_string()),
            ChatEvent::Usage(Usage {
                input: 3,
                output: 1,
                cached: 0,
                reasoning: 0,
            }),
            ChatEvent::Done(FinishReason::Stop),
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
    // Models are listed once they pass the health sweep (PRD §5.6.2).
    sweep(&harness).await;

    // Seeds exist and cannot be deleted.
    let (status, profiles) =
        admin_call(&harness, Method::GET, "/api/admin/auto-profiles", None).await;
    assert_eq!(status, StatusCode::OK, "{profiles}");
    let seeds: Vec<&Value> = profiles
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["seed"] == true)
        .collect();
    assert_eq!(seeds.len(), 4, "{profiles}");
    assert!(seeds.iter().any(|row| row["name"] == "auto/fast"));
    let (status, value) = admin_call(
        &harness,
        Method::DELETE,
        "/api/admin/auto-profiles/auto%2Ffast",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "seed_profile");

    let body = json!({
        "name": "auto/cheap",
        "required": {"tools": false, "vision": false, "reasoning": false, "min_context": 1000},
        "allow_providers": ["fake"],
        "deny_providers": [],
        "weights": {"success": 1.0, "ttft": 0.1, "bench": 0.5},
    });
    let (status, profile) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/auto-profiles/auto%2Fcheap",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{profile}");
    assert_eq!(profile["name"], "auto/cheap");
    assert_eq!(profile["seed"], false);
    assert_eq!(profile["required"]["tools"], false);
    assert_eq!(profile["candidates"][0]["model"], "fake/model");

    let (status, headers, bytes) = call(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/v1/chat/completions",
                &chat_body("auto/cheap", false, false),
            ),
            &harness.token,
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        headers
            .get("x-onebridge-model")
            .and_then(|v| v.to_str().ok()),
        Some("fake/model")
    );

    let (status, headers, _) = call(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/v1/chat/completions",
                &chat_body("auto/cheap", true, false),
            ),
            &harness.token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get("x-onebridge-model")
            .and_then(|v| v.to_str().ok()),
        Some("fake/model")
    );

    let (status, _) = admin_call(
        &harness,
        Method::DELETE,
        "/api/admin/auto-profiles/auto%2Fcheap",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn a_bench_run_is_queued_and_its_result_is_listed() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("{\"answer\":42}".to_string()),
            ChatEvent::Usage(Usage {
                input: 10,
                output: 2,
                cached: 0,
                reasoning: 0,
            }),
            ChatEvent::Done(FinishReason::Stop),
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

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/bench/run",
        Some(&json!({"model": "fake/model"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{value}");
    assert_eq!(value["queued"], 1);

    let mut runs = Value::Null;
    for _ in 0..100 {
        let (status, value) = admin_call(&harness, Method::GET, "/api/admin/bench", None).await;
        assert_eq!(status, StatusCode::OK);
        if value.as_array().is_some_and(|rows| !rows.is_empty()) {
            runs = value;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let run = &runs.as_array().expect("runs")[0];
    assert_eq!(run["provider"], "fake");
    assert_eq!(run["model"], "model");
    assert!(run["scores"]["tools"].is_u64());
    assert!(run["score_total"].as_u64().unwrap() <= 100);
    assert!(run["tokens_used"].as_u64().unwrap() > 0);

    let (status, filtered) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/bench?model=fake%2Fmodel",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(filtered.as_array().unwrap().len(), 1);
}

/// Live bbserver 2026-12-08/09: the nightly bench ran all five cases on Command Code models
/// with no account and on rate-limited free-lane models, logged 45 "no accounts are
/// configured" / "every account is cooling" failures and stored score-0 runs that say nothing
/// about the model. An answer about the lane (no account, rate limit, quota) ends the run
/// at once and stores nothing.
#[tokio::test]
async fn a_bench_run_stops_without_a_score_when_the_lane_cannot_answer() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Error(
            ChatError::new(
                Kind::RateLimit,
                "every account is cooling down for this model",
            )
            .with_code("account_cooling"),
        ),
    );
    let harness = build_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/bench/run",
        Some(&json!({"model": "fake/model"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{value}");

    let mut skipped = false;
    for _ in 0..200 {
        if harness
            .store
            .recent_events(50)
            .unwrap()
            .iter()
            .any(|event| event.kind == "bench.skipped" || event.kind == "bench.finished")
        {
            skipped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(skipped, "the run ended");
    let kinds: Vec<String> = harness
        .store
        .recent_events(50)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(kinds.contains(&"bench.skipped".to_string()), "{kinds:?}");
    let (_, runs) = admin_call(&harness, Method::GET, "/api/admin/bench", None).await;
    assert_eq!(runs.as_array().unwrap().len(), 0, "{runs}");
    assert_eq!(provider.chats().len(), 1, "one case, then stop");
}

#[tokio::test]
async fn the_peer_proxy_forwards_with_the_sealed_key_and_guards_ssrf() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let peer = axum::Router::new().route(
        "/api/admin/ping",
        axum::routing::get(|headers: HeaderMap| async move {
            let key = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            axum::Json(json!({"authorized": key == "Bearer peer-secret"}))
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, peer).await;
    });

    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/peers",
        Some(&json!({
            "name": "local",
            "url": format!("http://{addr}"),
            "admin_key": "peer-secret",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let peer_id = value["id"].as_str().unwrap().to_string();

    let (status, body) = admin_call(
        &harness,
        Method::GET,
        &format!("/api/admin/peers/{peer_id}/ping"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["authorized"], true);

    // Link-local targets are refused before a request is attempted.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/peers",
        Some(&json!({
            "name": "metadata",
            "url": "http://169.254.169.254",
            "admin_key": "k",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");

    // Three failures open the breaker for 30 s, without another connection attempt.
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = closed.local_addr().unwrap();
    drop(closed);
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/peers",
        Some(&json!({
            "name": "dead",
            "url": format!("http://{dead}"),
            "admin_key": "k",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let dead_id = value["id"].as_str().unwrap().to_string();
    for _ in 0..3 {
        let (status, _) = admin_call(
            &harness,
            Method::GET,
            &format!("/api/admin/peers/{dead_id}/ping"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
    }
    let (status, value) = admin_call(
        &harness,
        Method::GET,
        &format!("/api/admin/peers/{dead_id}/ping"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{value}");
    assert_eq!(value["error"]["code"], "peer_circuit_open");
}

/// Adds a peer that points at the returned address, where `mode` picks the answer
/// (200 or 500) of the stand-in peer's `/health`.
async fn peer_with_mode(harness: &Harness, mode: Arc<AtomicUsize>, name: &str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let answer = axum::Router::new().fallback(move || {
        let mode = mode.clone();
        async move {
            let status = match mode.load(Ordering::SeqCst) {
                200 => StatusCode::OK,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (status, axum::Json(json!({"ok": true})))
        }
    });
    tokio::spawn(async move {
        let _ = axum::serve(listener, answer).await;
    });
    let (status, value) = admin_call(
        harness,
        Method::POST,
        "/api/admin/peers",
        Some(&json!({
            "name": name,
            "url": format!("http://{addr}"),
            "admin_key": "peer-secret",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    value["id"].as_str().unwrap().to_string()
}

async fn peer_row(harness: &Harness, id: &str) -> Value {
    let (status, value) = admin_call(harness, Method::GET, "/api/admin/peers", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    value
        .as_array()
        .unwrap()
        .iter()
        .find(|peer| peer["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("peer {id} is missing from {value}"))
}

#[tokio::test]
async fn peer_test_keeps_the_last_successful_contact_time_when_it_fails() {
    let mode = Arc::new(AtomicUsize::new(500));
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let id = peer_with_mode(&harness, mode.clone(), "flaky").await;
    harness
        .store
        .set_peer_status(&id, "ok", Some(1_000))
        .unwrap();

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        &format!("/api/admin/peers/{id}/test"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(
        value["ok"], false,
        "a 500 answer is not a healthy peer: {value}"
    );

    let row = peer_row(&harness, &id).await;
    assert_eq!(row["status"], "down");
    assert_eq!(
        row["last_seen_ms"].as_i64(),
        Some(1_000),
        "a failed test must keep the last successful contact: {row}"
    );
}

#[tokio::test]
async fn peer_test_stamps_the_contact_time_when_it_succeeds() {
    let mode = Arc::new(AtomicUsize::new(200));
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let id = peer_with_mode(&harness, mode, "healthy").await;
    harness
        .store
        .set_peer_status(&id, "down", Some(1_000))
        .unwrap();

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        &format!("/api/admin/peers/{id}/test"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["ok"], true, "{value}");

    let row = peer_row(&harness, &id).await;
    assert_eq!(row["status"], "ok");
    assert!(
        row["last_seen_ms"].as_i64().unwrap_or_default() > 1_000,
        "a successful test stamps the contact time: {row}"
    );
}

// --- peer login and account import (PRD §5.6.3) -------------------------------------------

async fn wait_login(harness: &Harness, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (status, value) = admin_call(
            harness,
            Method::GET,
            &format!("/api/admin/login/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        if value["state"] != "pending" {
            return value;
        }
        assert!(Instant::now() < deadline, "login never finished: {value}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Serves a harness on a real loopback port, so another instance can forward over HTTP.
async fn serve_harness(harness: &Harness) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = harness.router.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

async fn add_peer(harness: &Harness, name: &str, url: &str) -> String {
    let (status, value) = admin_call(
        harness,
        Method::POST,
        "/api/admin/peers",
        Some(&json!({"name": name, "url": url, "admin_key": ADMIN_KEY})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    value["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn capabilities_report_the_host_name_and_login_carries_the_target_peer() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.set_login(Vec::new(), true);
    let harness = build_harness(
        provider,
        HarnessOptions {
            host_name: "mac-test".to_string(),
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/capabilities", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["host_name"], "mac-test");

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/login/start",
        Some(&json!({"provider": "fake", "target_peer": "missing"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{value}");
    assert_eq!(value["error"]["code"], "peer_not_found");

    let peer_id = add_peer(&harness, "bbserver", "http://127.0.0.1:1").await;
    let (status, start) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/login/start",
        Some(&json!({"provider": "fake", "target_peer": peer_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    assert_eq!(start["target_peer"], peer_id);
    let id = start["id"].as_str().unwrap().to_string();
    let (_, status_body) = admin_call(
        &harness,
        Method::GET,
        &format!("/api/admin/login/{id}"),
        None,
    )
    .await;
    assert_eq!(status_body["state"], "pending");
    assert_eq!(status_body["target_peer"], peer_id);
    let (status, _) = admin_call(
        &harness,
        Method::DELETE,
        &format!("/api/admin/login/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Omitted target_peer keeps today's local behaviour and reports null.
    let (status, start) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/login/start",
        Some(&json!({"provider": "fake"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    assert!(start["target_peer"].is_null(), "{start}");
}

#[tokio::test]
async fn accounts_import_verifies_dedupes_and_never_echoes_the_secret() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let secret = "SID=live-import-secret-1234";

    let (status, created) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts/import",
        Some(&json!({
            "provider": "fake",
            "secret": secret,
            "name": "imported",
            "meta": {"identity": "user-1", "handle": "@one", "plan": "Pro"},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["updated"], false);
    assert_eq!(created["account"]["name"], "imported");
    assert_eq!(created["account"]["plan"], "Pro");
    assert_eq!(created["account"]["details"]["handle"], "@one");
    assert!(!created.to_string().contains(secret), "{created}");
    let account_id = created["account"]["id"].as_str().unwrap().to_string();

    // Same upstream identity updates the same row, never a duplicate.
    let (status, updated) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts/import",
        Some(&json!({
            "provider": "fake",
            "secret": "SID=rotated-5678",
            "name": "imported",
            "meta": {"identity": "user-1"},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{updated}");
    assert_eq!(updated["updated"], true);
    assert_eq!(updated["account"]["id"], account_id);
    let (_, accounts) = admin_call(&harness, Method::GET, "/api/admin/accounts", None).await;
    assert_eq!(accounts.as_array().unwrap().len(), 1);
    assert!(!accounts.to_string().contains("rotated-5678"), "{accounts}");

    // A different identity with the same name is refused rather than overwriting the first.
    let (status, second) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts/import",
        Some(&json!({
            "provider": "fake",
            "secret": "SID=second-9012",
            "name": "imported",
            "meta": {"identity": "user-2"},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{second}");
    assert_eq!(second["error"]["code"], "invalid_request", "{second}");
    let (_, accounts) = admin_call(&harness, Method::GET, "/api/admin/accounts", None).await;
    assert_eq!(accounts.as_array().unwrap().len(), 1);

    // A distinct name is a new account; it overwrites nothing.
    let (status, second) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts/import",
        Some(&json!({
            "provider": "fake",
            "secret": "SID=second-9012",
            "name": "imported-two",
            "meta": {"identity": "user-2"},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    assert_eq!(second["updated"], false);
    assert_ne!(second["account"]["id"], account_id);
    let (_, accounts) = admin_call(&harness, Method::GET, "/api/admin/accounts", None).await;
    assert_eq!(accounts.as_array().unwrap().len(), 2);

    // A credential the provider rejects saves nothing.
    harness.provider.fail_models(10);
    let (status, rejected) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts/import",
        Some(&json!({
            "provider": "fake",
            "secret": "SID=rejected-3456",
            "name": "rejected",
            "meta": {"identity": "user-3"},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected["error"]["code"], "credential_rejected");
    let (_, accounts) = admin_call(&harness, Method::GET, "/api/admin/accounts", None).await;
    assert_eq!(accounts.as_array().unwrap().len(), 2);

    // Shape errors are invalid_request, not credential_rejected.
    for body in [
        json!({"provider": "fake", "secret": "", "name": "x"}),
        json!({"provider": "nope", "secret": "x", "name": "x"}),
        json!({"provider": "fake", "secret": "x", "name": "x", "meta": "not-an-object"}),
    ] {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/accounts/import",
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
        assert_eq!(value["error"]["code"], "invalid_request", "{value}");
    }
}

#[tokio::test]
async fn accounts_import_retries_once_after_a_transient_verification_failure() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    harness.provider.fail_models(1);
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts/import",
        Some(&json!({
            "provider": "fake",
            "secret": "SID=one-bad-attempt",
            "name": "retried",
            "meta": {"identity": "user-retry"},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert_eq!(value["updated"], false);
    assert_eq!(value["account"]["name"], "retried");
}

#[tokio::test]
async fn an_import_uses_the_provider_importer_for_identity() {
    let provider = Arc::new(TestProvider::with_model("gemini", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            importers: vec![("gemini".to_string(), Arc::new(EmailImporter))],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts/import",
        Some(&json!({"provider": "gemini", "secret": "SID=...; SAPISID=..."})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert_eq!(value["account"]["name"], "gemini@example.com");
    assert_eq!(value["account"]["details"]["email"], "gemini@example.com");

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts/import",
        Some(&json!({"provider": "gemini", "secret": "bad", "name": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "credential_rejected");
}

#[tokio::test]
async fn a_login_targeted_at_a_peer_saves_the_account_only_there() {
    let peer_provider = Arc::new(TestProvider::with_model("fake", "model"));
    let peer = build_harness(peer_provider, HarnessOptions::default()).await;
    let peer_url = serve_harness(&peer).await;

    let host_provider = Arc::new(TestProvider::with_model("fake", "model"));
    host_provider.set_login(vec![LoginStep::Done], true);
    let host = build_harness(host_provider, HarnessOptions::default()).await;
    let peer_id = add_peer(&host, "bbserver", &peer_url).await;

    let (status, start) = admin_call(
        &host,
        Method::POST,
        "/api/admin/login/start",
        Some(&json!({"provider": "fake", "target_peer": peer_id, "group": "main"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    let id = start["id"].as_str().unwrap().to_string();
    let done = wait_login(&host, &id).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["target_peer"], peer_id);
    assert!(done["account_id"].is_string(), "{done}");

    // The credential was verified and saved on the peer only.
    assert!(host.store.list_accounts().unwrap().is_empty());
    let peer_accounts = peer.store.load_accounts().unwrap();
    assert_eq!(peer_accounts.len(), 1);
    assert_eq!(peer_accounts[0].id.0, done["account_id"].as_str().unwrap());
    assert_eq!(peer_accounts[0].name, "tester@example.test");
    assert_eq!(peer_accounts[0].group.as_deref(), Some("main"));
    assert_eq!(peer_accounts[0].plan.as_deref(), Some("Go"));
    assert_eq!(peer_accounts[0].meta["handle"], "@tester");
    assert_eq!(peer_accounts[0].secret.expose(), b"login-secret-5678");
}

#[tokio::test]
async fn a_peer_rejection_fails_the_login_and_saves_nothing() {
    let peer_provider = Arc::new(TestProvider::with_model("fake", "model"));
    let peer = build_harness(peer_provider, HarnessOptions::default()).await;
    let peer_url = serve_harness(&peer).await;
    peer.provider.fail_models(10);

    let host_provider = Arc::new(TestProvider::with_model("fake", "model"));
    host_provider.set_login(vec![LoginStep::Done], true);
    let host = build_harness(host_provider, HarnessOptions::default()).await;
    let peer_id = add_peer(&host, "bbserver", &peer_url).await;

    let (status, start) = admin_call(
        &host,
        Method::POST,
        "/api/admin/login/start",
        Some(&json!({"provider": "fake", "target_peer": peer_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    let id = start["id"].as_str().unwrap().to_string();
    let done = wait_login(&host, &id).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["code"], "peer_rejected", "{done}");
    assert!(
        done["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("rejected"),
        "{done}"
    );
    assert!(host.store.list_accounts().unwrap().is_empty());
    assert!(peer.store.list_accounts().unwrap().is_empty());
}

#[tokio::test]
async fn an_unreachable_peer_fails_the_login() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = listener.local_addr().unwrap();
    drop(listener);

    let host_provider = Arc::new(TestProvider::with_model("fake", "model"));
    host_provider.set_login(vec![LoginStep::Done], true);
    let host = build_harness(host_provider, HarnessOptions::default()).await;
    let peer_id = add_peer(&host, "down", &format!("http://{dead}")).await;

    let (status, start) = admin_call(
        &host,
        Method::POST,
        "/api/admin/login/start",
        Some(&json!({"provider": "fake", "target_peer": peer_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    let id = start["id"].as_str().unwrap().to_string();
    let done = wait_login(&host, &id).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["error"]["code"], "peer_unreachable", "{done}");
    assert!(host.store.list_accounts().unwrap().is_empty());
}

#[tokio::test]
async fn check_credential_rejects_a_bad_token_on_add_and_import() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            importers: vec![("fake".to_string(), Arc::new(EmailImporter))],
            ..HarnessOptions::default()
        },
    )
    .await;
    harness.provider.set_check(Err(
        ChatError::new(Kind::Auth, "the key was rejected").with_code("invalid_credentials")
    ));

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "fake", "name": "bad", "secret": "bad-token"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "credential_rejected", "{value}");
    assert!(harness.store.list_accounts().unwrap().is_empty());

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts/import",
        Some(&json!({
            "provider": "fake",
            "name": "bad-import",
            "secret": "bad-token",
            "meta": {"identity": "bad"},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "credential_rejected", "{value}");
    assert!(harness.store.list_accounts().unwrap().is_empty());
}

#[tokio::test]
async fn model_overrides_win_over_a_catalog_sync() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/models/fake/model",
        Some(&json!({
            "display": "Owner name",
            "context": 64_000,
            "caps": {"tools": "yes"},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["display"], "Owner name");
    assert_eq!(value["context"], 64_000);
    assert_eq!(value["caps"]["tools"], "yes");
    assert_eq!(value["overridden"], true);

    // A catalog sync rewrites the synced columns but never the override.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/sync",
        Some(&json!({"provider": "fake"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let (_, models) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/models?provider=fake",
        None,
    )
    .await;
    let row = models.as_array().unwrap().first().unwrap();
    assert_eq!(row["display"], "Owner name", "{models}");
    assert_eq!(row["overridden"], true, "{models}");

    // null clears one field, DELETE returns the synced row.
    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/models/fake/model",
        Some(&json!({"display": null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(value["display"].is_null(), "{value}");
    assert_eq!(value["overridden"], true);

    let (status, _) = admin_call(
        &harness,
        Method::DELETE,
        "/api/admin/models/fake/model/override",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, models) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/models?provider=fake",
        None,
    )
    .await;
    let row = models.as_array().unwrap().first().unwrap();
    assert_eq!(row["display"], "model", "{models}");
    assert_eq!(row["overridden"], false, "{models}");
}

#[tokio::test]
async fn system_reports_the_server_bind_and_key_sources_without_values() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/system", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let server = &value["server"];
    assert_eq!(server["bind"], "127.0.0.1", "{server}");
    assert_eq!(server["port"], 20140, "{server}");
    assert_eq!(server["admin_key_set"], true, "{server}");
    assert_eq!(server["admin_key_origin"], "config", "{server}");
    assert_eq!(server["master_key_source"], "file", "{server}");
    assert!(
        server["master_key_file"]
            .as_str()
            .is_some_and(|path| path.ends_with("master.key")),
        "{server}"
    );
    let text = value.to_string();
    assert!(
        !text.contains("admin-test-key"),
        "the key value never leaves: {text}"
    );
}

#[tokio::test]
async fn rotating_a_key_keeps_its_name_and_scopes_and_kills_the_old_token() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, keys) = admin_call(&harness, Method::GET, "/api/admin/keys", None).await;
    assert_eq!(status, StatusCode::OK, "{keys}");
    let key = &keys.as_array().unwrap()[0];
    let id = key["id"].as_str().unwrap().to_string();
    let (status, rotated) = admin_call(
        &harness,
        Method::POST,
        &format!("/api/admin/keys/{id}/rotate"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    assert_eq!(rotated["key"]["id"], id, "{rotated}");
    assert_eq!(rotated["key"]["name"], "test", "{rotated}");
    assert_eq!(rotated["key"]["scopes"], key["scopes"], "{rotated}");
    let new_token = rotated["token"].as_str().unwrap().to_string();
    assert_ne!(new_token, harness.token);
    assert!(!new_token.is_empty());

    // The old token stops working immediately; the new one carries the same scope.
    let req = authorized(
        json_request(
            Method::POST,
            "/v1/chat/completions",
            &chat_body("fake/model", false, false),
        ),
        &harness.token,
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let req = authorized(
        json_request(
            Method::POST,
            "/v1/chat/completions",
            &chat_body("fake/model", false, false),
        ),
        &new_token,
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
}

#[tokio::test]
async fn import_over_http_lists_sources_and_runs_the_shared_importer() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let importer = Arc::new(FakeImport::default());
    let harness = build_harness(
        provider,
        HarnessOptions {
            importer: Some(Arc::clone(&importer) as Arc<dyn ImportRunner>),
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, value) =
        admin_call(&harness, Method::GET, "/api/admin/import/sources", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["sources"][0]["id"], "gsb", "{value}");
    assert_eq!(value["sources"][0]["accounts"], 2, "{value}");
    assert_eq!(value["sources"][1]["found"], false, "{value}");

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/import",
        Some(&json!({"sources": ["gsb"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["imported"][0]["provider"], "gemini", "{value}");
    assert_eq!(value["imported"][0]["updated"], false, "{value}");
    assert_eq!(value["skipped"][0]["source"], "agy", "{value}");
    assert_eq!(
        importer.ran.lock().unwrap().as_slice(),
        &[(Some(vec!["gsb".to_string()]), false)]
    );

    // The cut-over flag reaches the shared importer.
    let (status, _) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/import",
        Some(&json!({"sources": ["gsb"], "activate": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        importer.ran.lock().unwrap().as_slice(),
        &[
            (Some(vec!["gsb".to_string()]), false),
            (Some(vec!["gsb".to_string()]), true),
        ]
    );
}

#[tokio::test]
async fn telegram_threshold_and_r2_defaults_are_served() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let (_, telegram) =
        admin_call(&harness, Method::GET, "/api/admin/settings/telegram", None).await;
    assert_eq!(telegram["quota_low_percent"], 10.0, "{telegram}");
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/telegram",
        Some(&json!({"quota_low_percent": 5})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, telegram) =
        admin_call(&harness, Method::GET, "/api/admin/settings/telegram", None).await;
    assert_eq!(telegram["quota_low_percent"], 5.0, "{telegram}");
    for bad in [0, 51] {
        let (status, _) = admin_call(
            &harness,
            Method::PUT,
            "/api/admin/settings/telegram",
            Some(&json!({"quota_low_percent": bad})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "threshold {bad}");
    }

    let (status, r2) = admin_call(&harness, Method::GET, "/api/admin/settings/r2", None).await;
    assert_eq!(status, StatusCode::OK, "{r2}");
    assert_eq!(r2["enabled"], false, "{r2}");
    assert_eq!(r2["account_id"], "", "{r2}");
    assert_eq!(r2["bucket"], "", "{r2}");
    assert_eq!(r2["access_key_id"], "", "{r2}");
    assert_eq!(r2["prefix"], "onebridge/", "{r2}");
    assert_eq!(r2["keep_days"], 30, "{r2}");
    assert_eq!(r2["secret_set"], false, "{r2}");
    assert!(r2.get("secret_hint").is_none(), "{r2}");
}

#[tokio::test]
async fn account_patch_sets_commandcode_models_and_freepi_auto_ad() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![
                account("fake", "a", 0, None),
                account("commandcode", "cc", 0, None),
                account("freepi", "fp", 0, None),
            ],
            extra_providers: vec![
                (
                    "commandcode".to_string(),
                    vec![Model {
                        id: "cmd-model".to_string(),
                        display: Some("cmd-model".to_string()),
                        context: Some(128_000),
                        caps: Default::default(),
                    }],
                ),
                (
                    "freepi".to_string(),
                    vec![Model {
                        id: "fpi-model".to_string(),
                        display: Some("fpi-model".to_string()),
                        context: Some(128_000),
                        caps: Default::default(),
                    }],
                ),
            ],
            settings: vec![
                ("provider.commandcode.enabled", json!(true)),
                ("provider.freepi.enabled", json!(true)),
            ],
            ..HarnessOptions::default()
        },
    )
    .await;
    let accounts = admin_call(&harness, Method::GET, "/api/admin/accounts", None)
        .await
        .1;
    let cc_id = accounts
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["provider"] == "commandcode")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let fp_id = accounts
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["provider"] == "freepi")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{cc_id}"),
        Some(&json!({"models": ["cmd-model"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["details"]["models"], json!(["cmd-model"]), "{value}");
    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{cc_id}"),
        Some(&json!({"models": ["missing-model"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "unknown_model", "{value}");

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{fp_id}"),
        Some(&json!({"auto_ad": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["details"]["auto_ad"], false, "{value}");
}

#[tokio::test]
async fn account_rotate_runs_the_provider_hook_and_refuses_others() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![
                account("fake", "a", 0, None),
                account("idle", "idle-a", 0, None),
            ],
            extra_providers: vec![("idle".to_string(), Vec::new())],
            settings: vec![("provider.idle.enabled", json!(true))],
            ..HarnessOptions::default()
        },
    )
    .await;
    let accounts = admin_call(&harness, Method::GET, "/api/admin/accounts", None)
        .await
        .1;
    let id_for = |provider: &str| {
        accounts
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["provider"] == provider)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let fake_id = id_for("fake");
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        &format!("/api/admin/accounts/{fake_id}/rotate"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["id"], fake_id, "{value}");
    assert_eq!(harness.provider.rotations(), 1, "the provider hook ran");

    let idle_id = id_for("idle");
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        &format!("/api/admin/accounts/{idle_id}/rotate"),
        Some(&json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
}

#[tokio::test]
async fn logging_in_again_replaces_the_chosen_account_credential() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.set_login(vec![LoginStep::Done], true);
    let mut target = account("fake", "a", 0, None);
    target.identity = Some("tester@example.test".to_string());
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![target],
            ..HarnessOptions::default()
        },
    )
    .await;
    let id = harness.store.list_accounts().unwrap()[0].id.0.clone();

    let req = json_request(
        Method::POST,
        "/api/admin/login/start",
        &json!({"provider": "fake", "account_id": id}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let start: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(start["account_id"], id, "{start}");
    let login_id = start["id"].as_str().unwrap().to_string();

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let req = request(Method::GET, &format!("/api/admin/login/{login_id}"));
        let (_, _, body) = call(&harness.router, req).await;
        let value: Value = serde_json::from_slice(&body).unwrap();
        if value["state"] == "done" {
            assert_eq!(value["account_id"], id, "{value}");
            break;
        }
        assert_eq!(value["state"], "pending", "{value}");
        assert!(Instant::now() < deadline, "login never finished");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let accounts = harness.store.list_accounts().unwrap();
    assert_eq!(accounts.len(), 1, "re-login must not add a row");
    let account = harness
        .store
        .load_account(&ob_core::AccountId(id.clone()))
        .unwrap();
    assert_eq!(account.secret.expose_str(), Some("login-secret-5678"));
}

#[tokio::test]
async fn logging_in_again_refuses_a_different_upstream_identity() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.set_login(vec![LoginStep::Done], true);
    let mut target = account("fake", "a", 0, None);
    target.identity = Some("other@example.test".to_string());
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![target],
            ..HarnessOptions::default()
        },
    )
    .await;
    let id = harness.store.list_accounts().unwrap()[0].id.0.clone();

    let req = json_request(
        Method::POST,
        "/api/admin/login/start",
        &json!({"provider": "fake", "account_id": id}),
    );
    let (_, _, body) = call(&harness.router, req).await;
    let login_id = serde_json::from_slice::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let req = request(Method::GET, &format!("/api/admin/login/{login_id}"));
        let (_, _, body) = call(&harness.router, req).await;
        let value: Value = serde_json::from_slice(&body).unwrap();
        if value["state"] == "failed" {
            assert_eq!(value["error"]["code"], "identity_mismatch", "{value}");
            break;
        }
        assert!(Instant::now() < deadline, "login never failed: {value}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let account = harness.store.load_account(&ob_core::AccountId(id)).unwrap();
    assert_eq!(account.secret.expose_str(), Some("secret-a"));
}

// --- dashboard v3 aggregates (B1-B7) -------------------------------------------------------

/// A fixed request row, so aggregate math is deterministic instead of timing-dependent.
fn fixed_request(id: &str, ts_ms: i64, model: &str) -> ob_store::RequestLog {
    ob_store::RequestLog {
        id: id.to_string(),
        ts_ms,
        key_id: None,
        model: model.to_string(),
        served_model: Some(model.to_string()),
        routed_model: Some(model.to_string()),
        provider: Some("fake".to_string()),
        account_id: None,
        prompt_id: None,
        prompt_version: None,
        status: 200,
        error_code: None,
        ttft_ms: Some(100),
        duration_ms: 1_100,
        tokens_in: 10,
        tokens_out: 20,
        tokens_cached: 0,
        tokens_reasoning: 0,
        failovers: 0,
    }
}

/// The request writer batches; poll until the log has at least `want` rows.
async fn wait_rows(harness: &Harness, want: usize) -> Vec<Value> {
    for _ in 0..50 {
        let (status, value) = admin_call(harness, Method::GET, "/api/admin/requests", None).await;
        assert_eq!(status, StatusCode::OK);
        let items = value["items"].as_array().cloned().unwrap_or_default();
        if items.len() >= want {
            return items;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the request log never received {want} rows");
}

#[tokio::test]
async fn failovers_only_filters_request_rows() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let now = now_ms();
    let mut clean = fixed_request("clean", now - 2_000, "fake/clean");
    clean.failovers = 0;
    let mut failed = fixed_request("failover", now - 1_000, "fake/failed");
    failed.failovers = 3;
    assert!(harness.store.log_request(clean));
    assert!(harness.store.log_request(failed));
    wait_rows(&harness, 2).await;

    let (status, value) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/requests?failovers_only=true",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = value["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{value}");
    assert_eq!(items[0]["id"], "failover");

    // Without the flag both rows still come back.
    let (_, value) = admin_call(&harness, Method::GET, "/api/admin/requests", None).await;
    assert_eq!(value["items"].as_array().unwrap().len(), 2);
}

/// The dashboard labels these "last 24h". Live bbserver 2026-12-09 13:55 WIT: they counted from
/// UTC midnight (09:00 WIT), so the morning's requests vanished and the tile read 0 (-100%).
#[tokio::test]
async fn overview_kpis_cover_the_last_24h_and_the_24h_before() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let now = now_ms();
    let day = 86_400_000i64;
    // One second before the last UTC midnight: inside the last 24 h, outside a UTC "today".
    let today_ts = now - now.rem_euclid(day) - 1_000;
    let yesterday_ts = now - day - day / 2;

    let mut rows = Vec::new();
    for index in 0..4 {
        rows.push(fixed_request(
            &format!("today-{index}"),
            today_ts,
            "fake/model",
        ));
    }
    rows[1].status = 500;
    rows[1].error_code = Some("upstream_error".to_string());
    rows[1].ttft_ms = None;
    rows[2].failovers = 2;
    for index in 0..2 {
        rows.push(fixed_request(
            &format!("yesterday-{index}"),
            yesterday_ts,
            "fake/model",
        ));
    }
    for row in rows {
        assert!(harness.store.log_request(row));
    }
    wait_rows(&harness, 6).await;

    let (status, overview) = admin_call(&harness, Method::GET, "/api/admin/overview", None).await;
    assert_eq!(status, StatusCode::OK, "{overview}");
    let kpis = &overview["kpis"];
    assert_eq!(kpis["requests_today"], 4, "{kpis}");
    assert_eq!(kpis["requests_delta_pct"], 100.0, "{kpis}");
    assert_eq!(kpis["tokens_today"], 120, "{kpis}");
    assert_eq!(kpis["success_rate"], 0.75, "{kpis}");
    assert_eq!(kpis["errors_today"], 1, "{kpis}");
    assert_eq!(kpis["ttft_p50_ms"], 100, "{kpis}");
    assert_eq!(kpis["failovers_today"], 2, "{kpis}");
    assert_eq!(overview["today"]["requests"], 4);
}

#[tokio::test]
async fn overview_attention_lists_only_what_still_needs_the_owner() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let rows = harness.store.list_accounts().unwrap();
    let id_of = |name: &str| rows.iter().find(|row| row.name == name).unwrap().id.clone();
    let (a, b) = (id_of("a"), id_of("b"));
    let expire = |id: &AccountId| {
        harness
            .store
            .update_account(
                id,
                AccountPatch {
                    status: Some((AccountStatus::Expired, None)),
                    ..AccountPatch::default()
                },
            )
            .unwrap();
    };
    expire(&b);
    let now = now_ms();
    let event = |offset: i64, kind: &str, account: Option<&AccountId>, data: Value| Event {
        ts_ms: now - 10_000 + offset,
        level: Level::Warn,
        kind: kind.to_string(),
        provider: Some(
            data.get("id")
                .and_then(Value::as_str)
                .unwrap_or("fake")
                .to_string(),
        ),
        account_id: account.cloned(),
        request_id: None,
        message: format!("{kind} {offset}"),
        data,
    };
    let gone = AccountId("deleted-account".to_string());
    for item in [
        // The account was deleted since.
        event(1, "account.status", Some(&gone), json!({"to": "expired"})),
        // The account signed in again since.
        event(2, "account.status", Some(&a), json!({"to": "expired"})),
        // Still expired: one item, however many events.
        event(3, "account.status", Some(&b), json!({"to": "expired"})),
        event(4, "account.status", Some(&b), json!({"to": "expired"})),
        // The provider serves again (one account is ready).
        event(
            5,
            "provider.health",
            None,
            json!({"id": "fake", "health": "down"}),
        ),
        // The provider is no longer configured.
        event(
            6,
            "provider.health",
            None,
            json!({"id": "retired", "health": "down"}),
        ),
        event(7, "backup.failed", None, json!({})),
        event(8, "backup.failed", None, json!({})),
    ] {
        harness.store.append_event(item);
    }
    harness
        .store
        .set_setting("test.flush", &json!(true))
        .unwrap();

    let (status, overview) = admin_call(&harness, Method::GET, "/api/admin/overview", None).await;
    assert_eq!(status, StatusCode::OK, "{overview}");
    let attention = overview["attention"].as_array().unwrap();
    let items: Vec<(String, Option<String>)> = attention
        .iter()
        .map(|item| {
            (
                item["kind"].as_str().unwrap().to_string(),
                item["account_name"].as_str().map(str::to_string),
            )
        })
        .collect();
    assert_eq!(
        items,
        vec![
            ("backup_failed".to_string(), None),
            ("account_expired".to_string(), Some("b".to_string())),
        ],
        "{overview}"
    );
    // The newest event of each item is the one shown.
    assert_eq!(attention[0]["message"], "backup.failed 8");
    assert_eq!(attention[1]["message"], "account.status 4");

    // Once no account can serve, the provider is down and its item shows.
    expire(&a);
    let (_, overview) = admin_call(&harness, Method::GET, "/api/admin/overview", None).await;
    let kinds: Vec<&str> = overview["attention"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "backup_failed",
            "provider_down",
            "account_expired",
            "account_expired"
        ],
        "{overview}"
    );
}

#[tokio::test]
async fn overview_kpis_have_no_delta_without_yesterday() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let (status, overview) = admin_call(&harness, Method::GET, "/api/admin/overview", None).await;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["kpis"]["requests_today"], 0);
    assert!(
        overview["kpis"]["requests_delta_pct"].is_null(),
        "{overview}"
    );
}

#[tokio::test]
async fn usage_filters_by_key_and_reports_previous_period_and_performance() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let (key_row, _secret) = harness
        .store
        .create_api_key("dashboard-key", vec![Scope::Pool])
        .unwrap();
    let key_id = key_row.id;
    let now = now_ms();
    let day = 86_400_000i64;
    let today_start = now - now.rem_euclid(day);
    let offset = (now - today_start) / 2;
    let today_ts = today_start + offset;

    let mut rows = Vec::new();
    for index in 0..2 {
        let mut row = fixed_request(&format!("key-today-{index}"), today_ts, "fake/model");
        row.key_id = Some(key_id.clone());
        rows.push(row);
    }
    // A row under no key is not part of the key's aggregates.
    rows.push(fixed_request("no-key", today_ts, "fake/other"));
    let mut yesterday = fixed_request("key-yesterday", today_ts - day, "fake/model");
    yesterday.key_id = Some(key_id.clone());
    rows.push(yesterday);
    // Falls into the seven days before this window, for `previous`.
    let mut before = fixed_request("key-previous", now - 8 * day, "fake/model");
    before.key_id = Some(key_id.clone());
    rows.push(before);
    for row in rows {
        assert!(harness.store.log_request(row));
    }
    wait_rows(&harness, 5).await;

    let path = format!("/api/admin/usage?days=7&key={key_id}");
    let (status, usage) = admin_call(&harness, Method::GET, &path, None).await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    assert_eq!(usage["totals"]["requests"], 3, "{usage}");
    assert_eq!(usage["detail_days"], 7, "{usage}");
    assert_eq!(usage["previous"]["requests"], 1, "{usage}");
    assert_eq!(usage["previous"]["tokens"], 30, "{usage}");
    assert_eq!(usage["previous"]["success_rate"], 1.0, "{usage}");
    assert_eq!(usage["previous"]["ttft_p50_ms"], 100, "{usage}");

    let today_day = usage["daily"].as_array().unwrap().last().unwrap()["day"]
        .as_str()
        .unwrap()
        .to_string();
    let daily = usage["daily_by_provider"].as_array().unwrap();
    assert!(
        daily
            .iter()
            .any(|row| row["day"] == today_day && row["provider"] == "fake" && row["tokens"] == 60),
        "daily_by_provider = {daily:?}"
    );

    // 60 output tokens over 3 measured seconds is 20 tok/s; fixed rows make this exact.
    let by_model = &usage["performance"]["by_model"];
    let model_row = by_model
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["provider"] == "fake" && row["model"] == "fake/model")
        .unwrap_or_else(|| panic!("by_model = {by_model}"));
    assert_eq!(model_row["requests"], 3, "{model_row}");
    assert_eq!(model_row["tok_s"], 20.0, "{model_row}");
    assert_eq!(model_row["ttft_p50_ms"], 100, "{model_row}");

    let by_key = &usage["performance"]["by_key"];
    let key_row = by_key
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key_id"] == key_id.as_str())
        .unwrap_or_else(|| panic!("by_key = {by_key}"));
    assert_eq!(key_row["key_name"], "dashboard-key", "{key_row}");
    assert_eq!(key_row["requests"], 3, "{key_row}");
    assert_eq!(key_row["tokens"], 90, "{key_row}");
    assert_eq!(key_row["tok_s"], 20.0, "{key_row}");

    // days=90 is accepted; per-request detail still stops at the retention window.
    let (status, usage) = admin_call(&harness, Method::GET, "/api/admin/usage?days=90", None).await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    assert_eq!(usage["daily"].as_array().unwrap().len(), 90);
    assert_eq!(usage["detail_days"], 14, "{usage}");
    assert_eq!(usage["totals"]["requests"], 5, "{usage}");
}

/// A request refused before routing (403 `model_not_allowed`) is logged with no provider.
/// The per-provider series must skip it instead of failing on the NULL column.
#[tokio::test]
async fn usage_skips_requests_without_a_provider() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let now = now_ms();
    let mut refused = fixed_request("refused", now, "some-model");
    refused.provider = None;
    refused.served_model = None;
    refused.routed_model = None;
    refused.status = 403;
    refused.error_code = Some("model_not_allowed".to_string());
    let mut patched = fixed_request("patched", now, "other-model");
    patched.provider = Some(String::new());
    assert!(harness.store.log_request(refused));
    assert!(harness.store.log_request(patched));
    wait_rows(&harness, 2).await;

    let (status, usage) = admin_call(&harness, Method::GET, "/api/admin/usage?days=7", None).await;
    assert_eq!(status, StatusCode::OK, "{usage}");
    let daily = usage["daily_by_provider"].as_array().unwrap();
    assert!(
        daily
            .iter()
            .all(|row| !row["provider"].as_str().unwrap_or("").is_empty()),
        "daily_by_provider = {daily:?}"
    );
}

#[tokio::test]
async fn provider_stats_include_uptime_and_the_antigravity_block() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "a",
        Behaviour::Events(vec![
            ChatEvent::Start {
                served_model: "model".to_string(),
            },
            ChatEvent::Delta("hi".to_string()),
            ChatEvent::Done(FinishReason::Stop),
        ]),
    );
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            extra_providers: vec![
                ("antigravity".to_string(), Vec::new()),
                ("idle".to_string(), Vec::new()),
            ],
            ..HarnessOptions::default()
        },
    )
    .await;
    let agy = harness
        .store
        .upsert_account(account("antigravity", "agy", 0, None))
        .unwrap();
    harness
        .store
        .save_quota(
            &agy,
            &Quota {
                buckets: vec![QuotaBucket {
                    bucket: "week".to_string(),
                    group: None,
                    remaining: 0.42,
                    total: Some(100.0),
                    reset_at_ms: None,
                    synthetic: false,
                }],
            },
        )
        .unwrap();

    let now = now_ms();
    let health = |ts: i64, state: &str| ob_core::Event {
        ts_ms: ts,
        level: ob_core::Level::Info,
        kind: "provider.health".to_string(),
        provider: Some("fake".to_string()),
        account_id: None,
        request_id: None,
        message: format!("provider fake is {state}"),
        data: json!({"id": "fake", "health": state}),
    };
    // Healthy before the window, down for six hours, healthy again: 18 of 24 hours up.
    harness.events.emit(health(now - 25 * 3_600_000, "healthy"));
    harness.events.emit(health(now - 12 * 3_600_000, "down"));
    harness.events.emit(health(now - 6 * 3_600_000, "healthy"));
    for offset in [3_600_000i64, 1_800_000] {
        harness.events.emit(ob_core::Event {
            ts_ms: now - offset,
            level: ob_core::Level::Info,
            kind: "account.switch".to_string(),
            provider: Some("antigravity".to_string()),
            account_id: Some(agy.clone()),
            request_id: None,
            message: "sticky switch".to_string(),
            data: json!({"from": "a", "to": "agy", "group": "g"}),
        });
    }

    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for_request(&harness).await;

    let mut providers = Value::Null;
    for _ in 0..50 {
        let (status, value) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
        assert_eq!(status, StatusCode::OK);
        let fake = provider_row(&value, "fake");
        if fake["stats_24h"]["uptime_pct"] == 75.0
            && provider_row(&value, "antigravity")["antigravity"]["switches_24h"] == 2
        {
            providers = value;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let fake = provider_row(&providers, "fake");
    assert_eq!(fake["stats_24h"]["uptime_pct"], 75.0, "{fake}");
    let agy_card = provider_row(&providers, "antigravity");
    assert_eq!(agy_card["antigravity"]["switches_24h"], 2, "{agy_card}");
    assert_eq!(
        agy_card["antigravity"]["weekly_left_pct"], 42.0,
        "{agy_card}"
    );
    assert_eq!(agy_card["antigravity"]["reserve"], 5.0, "{agy_card}");
    // A provider with no health history reports unknown, never an invented uptime.
    assert!(
        provider_row(&providers, "idle")["stats_24h"]["uptime_pct"].is_null(),
        "{providers}"
    );
    assert!(
        provider_row(&providers, "idle")["antigravity"].is_null(),
        "{providers}"
    );
}

#[tokio::test]
async fn test_connection_fetches_models_without_saving_or_echoing_the_secret() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(
                r#"{"object":"list","data":[{"id":"alpha"},{"id":"beta"}]}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            instance_factory: Some(Arc::new(RealFactory)),
            ..HarnessOptions::default()
        },
    )
    .await;
    let secret = "sk-secret-probe";
    let body = json!({
        "id": "probe",
        "display": "Probe",
        "base_url": upstream.base_url(),
        "auth": "bearer",
        "secret": secret,
        "model_source": "fetch",
    });
    let (status, _, bytes) = call(
        &harness.router,
        json_request(Method::POST, "/api/admin/providers/test-connection", &body),
    )
    .await;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert_eq!(status, StatusCode::OK, "{text}");
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["ok"], true, "{value}");
    assert!(value["latency_ms"].is_u64(), "{value}");
    assert_eq!(value["models_found"], 2, "{value}");
    assert_eq!(value["sample_models"], json!(["alpha", "beta"]), "{value}");
    assert!(value["error"].is_null(), "{value}");
    assert!(
        !text.contains(secret),
        "the response echoed the secret: {text}"
    );
    assert_eq!(upstream.requests().len(), 1);

    // Nothing was saved.
    let (status, providers) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        providers
            .as_array()
            .unwrap()
            .iter()
            .all(|provider| provider["id"] != "probe"),
        "{providers}"
    );

    // A dead upstream reports the error, still without the secret.
    let body = json!({
        "id": "probe",
        "base_url": "http://127.0.0.1:1",
        "auth": "bearer",
        "secret": secret,
        "model_source": "fetch",
    });
    let (status, _, bytes) = call(
        &harness.router,
        json_request(Method::POST, "/api/admin/providers/test-connection", &body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["ok"], false, "{value}");
    assert!(value["error"].is_string(), "{value}");
    assert!(
        !text.contains(secret),
        "the response echoed the secret: {text}"
    );
}

#[tokio::test]
async fn a_strict_instance_refuses_unknown_models_without_an_upstream_call() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(r#"{"data":[{"id":"inst-model"}]}"#, 0),
        Fixture::new("POST", "/v1/chat/completions", 200)
            .header("content-type", "application/json")
            .chunk(
                r#"{"id":"x","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            instance_factory: Some(Arc::new(RealFactory)),
            ..HarnessOptions::default()
        },
    )
    .await;
    let create = json!({
        "id": "nexa",
        "base_url": upstream.base_url(),
        "auth": "none",
        "model_source": "static",
        "models": ["inst-model"],
        "unknown_models": "strict",
    });
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers",
        Some(&create),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert_eq!(value["unknown_models"], "strict", "{value}");

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "nexa", "name": "nexa-account", "secret": ""})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");

    let call_model = |model: &str| {
        authorized(
            json_request(
                Method::POST,
                "/p/nexa/v1/chat/completions",
                &chat_body(model, false, false),
            ),
            &harness.token,
        )
    };
    let (status, _, body) = call(&harness.router, call_model("not-listed")).await;
    let body = String::from_utf8_lossy(&body).into_owned();
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("model_not_found"), "{body}");
    assert!(
        upstream.requests().is_empty(),
        "strict mode called the upstream: {:?}",
        upstream.requests()
    );

    // PATCH flips the mode and the next request reaches the upstream.
    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/providers/nexa",
        Some(&json!({"unknown_models": "passthrough"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["unknown_models"], "passthrough", "{value}");
    let (status, _, body) = call(&harness.router, call_model("not-listed")).await;
    let body = String::from_utf8_lossy(&body).into_owned();
    assert!(!body.contains("model_not_found"), "{body}");
    assert!(
        !upstream.requests().is_empty(),
        "passthrough did not reach the upstream (status {status})"
    );
}

#[tokio::test]
async fn egress_settings_say_which_providers_the_environment_sets() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            egress_env: vec!["antigravity".to_string()],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/egress",
        Some(&json!({"freepi": {"proxy_url": "socks5h://127.0.0.1:1080"}})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, egress) =
        admin_call(&harness, Method::GET, "/api/admin/settings/egress", None).await;
    assert_eq!(status, StatusCode::OK, "{egress}");
    assert_eq!(egress["antigravity"]["source"], "env", "{egress}");
    assert_eq!(egress["antigravity"]["proxy_url_set"], true, "{egress}");
    assert_eq!(egress["freepi"]["source"], "settings", "{egress}");
    assert_eq!(egress["freepi"]["proxy_url_hint"], "1080", "{egress}");
    // The environment's URL itself never leaves the daemon.
    assert!(
        egress["antigravity"]["proxy_url_hint"].is_null(),
        "{egress}"
    );
}

#[tokio::test]
async fn an_account_change_records_the_provider_health_it_brings() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let flush = || {
        harness
            .store
            .set_setting("test.flush", &json!(true))
            .unwrap();
    };
    // The last recorded health says down, as after an account expired; the owner then signs
    // in again, which the router does not report.
    let seeded = now_ms() + 1;
    harness.store.append_event(Event {
        ts_ms: seeded,
        level: Level::Warn,
        kind: "provider.health".to_string(),
        provider: Some("fake".to_string()),
        account_id: None,
        request_id: None,
        message: "provider fake is down".to_string(),
        data: json!({"id": "fake", "health": "down"}),
    });
    flush();
    // The seed sits a millisecond ahead so it follows the health recorded at start; a change
    // inside that millisecond would be recorded before it, so wait for the clock to pass it.
    while now_ms() <= seeded {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let id = harness.store.list_accounts().unwrap()[0].id.0.clone();
    let rename = |label: &'static str| {
        let harness = &harness;
        let id = id.clone();
        async move {
            let (status, body) = admin_call(
                harness,
                Method::PATCH,
                &format!("/api/admin/accounts/{id}"),
                Some(&json!({"label": label})),
            )
            .await;
            assert!(status.is_success(), "{status}: {body}");
        }
    };
    rename("first").await;
    flush();
    let since_seed = || -> Vec<String> {
        harness
            .store
            .provider_health_events("fake", seeded, now_ms() + 1_000)
            .unwrap()
            .into_iter()
            .filter(|(ts, _)| *ts >= seeded)
            .map(|(_, health)| health)
            .collect()
    };
    assert_eq!(since_seed(), vec!["down", "healthy"]);

    // A change that leaves the health as it is records nothing.
    rename("second").await;
    flush();
    assert_eq!(since_seed(), vec!["down", "healthy"]);
}

#[tokio::test]
async fn system_doctor_details_read_as_sizes_and_ages() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let home = harness.store.db_path().parent().unwrap().to_path_buf();
    std::fs::create_dir_all(home.join("backups")).unwrap();
    std::fs::write(home.join("backups").join("onebridge-test.db"), b"snapshot").unwrap();

    let (status, system) = admin_call(&harness, Method::GET, "/api/admin/system", None).await;
    assert_eq!(status, StatusCode::OK, "{system}");
    let detail = |check: &str| {
        system["doctor"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["check"] == check)
            .and_then(|item| item["detail"].as_str())
            .unwrap()
            .to_string()
    };
    let database = detail("database");
    let size = database.split(" at ").next().unwrap();
    assert!(
        ["B", "KB", "MB", "GB"]
            .iter()
            .any(|unit| size.ends_with(&format!(" {unit}"))),
        "{database}"
    );
    assert!(!database.contains("bytes"), "{database}");
    assert_eq!(detail("backups"), "last backup 0 min ago");
}

#[tokio::test]
async fn doctor_serves_the_cli_checks_read_only() {
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions::default(),
    )
    .await;
    let req = json_request(Method::POST, "/api/admin/doctor", &json!({}));
    let (status, _, bytes) = call(&harness.router, req).await;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert_eq!(status, StatusCode::OK, "{text}");
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let checks = value["checks"].as_array().unwrap();
    let by_name = |name: &str| {
        checks
            .iter()
            .find(|check| check["name"] == name)
            .unwrap_or_else(|| panic!("missing check {name}: {value}"))
    };
    for name in ["config", "store", "master key", "backup"] {
        assert!(by_name(name)["ok"].is_boolean(), "{value}");
        assert!(by_name(name)["detail"].is_string(), "{value}");
    }
    assert_eq!(by_name("backup")["ok"], false, "{value}");
    assert!(
        !text.contains(ADMIN_KEY),
        "the doctor response leaked a key: {text}"
    );
}

#[tokio::test]
async fn patching_account_priority_is_accepted_and_stored() {
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let rows = harness.store.list_accounts().unwrap();
    let id = rows
        .iter()
        .find(|row| row.name == "a")
        .unwrap()
        .id
        .0
        .clone();
    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{id}"),
        Some(&json!({"priority": 7})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["priority"], 7, "{value}");

    let (status, accounts) = admin_call(&harness, Method::GET, "/api/admin/accounts", None).await;
    assert_eq!(status, StatusCode::OK);
    let account = accounts
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap();
    assert_eq!(account["priority"], 7, "{account}");
}

/// v0.1.21 feature 2: a seeded model alias (migration 0003 `gemini-auto ->
/// gemini-adapts-to-your-needs`) must not rewrite an id the provider advertises in its own
/// catalog; the provider maps it to its upstream id itself. Before the fix the admin test
/// resolved it to the alias target, which the catalog hides, and failed with "model ... is
/// not in the provider catalog".
#[tokio::test]
async fn model_test_of_an_advertised_alias_reaches_the_provider() {
    let provider = Arc::new(TestProvider::with_model("gemini", "gemini-auto"));
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![account("gemini", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/test",
        Some(&json!({"model": "gemini/gemini-auto"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(
        provider
            .last_request()
            .expect("the provider was called")
            .model,
        "gemini-auto"
    );
}

/// The same advertised id must work in every spelling, also in strict mode where the router
/// refuses ids the catalog does not list: bare and prefixed on `/v1` (chat and admin test)
/// and on `/p/gemini/v1`. The seeded alias pointed the bare id at its hidden target.
#[tokio::test]
async fn an_advertised_alias_works_bare_prefixed_and_per_provider_in_strict_mode() {
    let provider = Arc::new(TestProvider::with_model("gemini", "gemini-auto"));
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![account("gemini", "a", 0, None)],
            settings: vec![("provider.gemini.mode", json!("strict"))],
            ..HarnessOptions::default()
        },
    )
    .await;
    for model in ["gemini-auto", "gemini/gemini-auto"] {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/models/test",
            Some(&json!({"model": model})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{model}: {value}");
        assert_eq!(value["ok"], true, "{model}: {value}");
        let (status, body) = chat(&harness, chat_body(model, false, false)).await;
        assert_eq!(status, StatusCode::OK, "{model}: {body}");
        assert_eq!(
            provider.last_request().unwrap().model,
            "gemini-auto",
            "{model}"
        );
    }
    let req = authorized(
        json_request(
            Method::POST,
            "/p/gemini/v1/chat/completions",
            &chat_body("gemini-auto", false, false),
        ),
        &harness.token,
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(provider.last_request().unwrap().model, "gemini-auto");
}

#[tokio::test]
async fn model_test_honours_account_and_prompt_and_reports_throughput() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.behave(
        "b",
        Behaviour::Paced(
            vec![
                ChatEvent::Start {
                    served_model: "model".to_string(),
                },
                ChatEvent::Delta("Hello".to_string()),
                ChatEvent::Usage(Usage {
                    input: 5,
                    output: 4,
                    cached: 0,
                    reasoning: 0,
                }),
                ChatEvent::Delta(" world".to_string()),
                ChatEvent::Done(FinishReason::Stop),
            ],
            Duration::from_millis(150),
        ),
    );
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None), account("fake", "b", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let accounts = harness.store.list_accounts().unwrap();
    let b = accounts
        .iter()
        .find(|row| row.name == "b")
        .unwrap()
        .id
        .0
        .clone();

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/test",
        Some(&json!({"model": "fake/model", "account_id": b, "prompt": "say hi"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["account_id"], b, "{value}");
    assert_eq!(value["account_name"], "b", "{value}");
    assert_eq!(value["sample"], "Hello world", "{value}");
    let throughput = value["tokens_per_s"]
        .as_f64()
        .unwrap_or_else(|| panic!("no tokens_per_s: {value}"));
    assert!(throughput > 5.0 && throughput < 60.0, "{value}");
    assert_eq!(
        provider
            .last_request()
            .unwrap()
            .messages
            .first()
            .unwrap()
            .content,
        json!("say hi")
    );

    // An account under another provider is refused before the model runs.
    let other = harness
        .store
        .upsert_account(account("other", "x", 0, None))
        .unwrap();
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/test",
        Some(&json!({"model": "fake/model", "account_id": other.0})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "invalid_request", "{value}");

    // Over-long prompts are refused.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/test",
        Some(&json!({"model": "fake/model", "prompt": "x".repeat(2001)})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"]["code"], "invalid_request", "{value}");

    // No account and no prompt keeps the previous behaviour.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/test",
        Some(&json!({"model": "fake/model"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(
        provider
            .last_request()
            .unwrap()
            .messages
            .first()
            .unwrap()
            .content,
        json!("ping")
    );
}

// --- model health sweep (PRD §5.6.2, round 6) ----------------------------------------------

async fn listed_ids(harness: &Harness, path: &str) -> Vec<String> {
    let req = authorized(request(Method::GET, path), &harness.token);
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    value["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_string())
        .collect()
}

async fn mcp_model_ids(harness: &Harness) -> Vec<String> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "models", "arguments": {}}
    });
    let mut req = authorized(json_request(Method::POST, "/mcp", &body), &harness.token);
    req.headers_mut().insert(
        "accept",
        "application/json, text/event-stream".parse().unwrap(),
    );
    let (status, _, body) = call(&harness.router, req).await;
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::OK, "{value}");
    value["result"]["structuredContent"]["models"]
        .as_array()
        .unwrap_or_else(|| panic!("{value}"))
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_string())
        .collect()
}

/// The dashboard row of one model; the dashboard lists every model, hidden ones included.
async fn admin_model(harness: &Harness, id: &str) -> Value {
    let (status, value) = admin_call(harness, Method::GET, "/api/admin/models", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    value
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("the dashboard lists {id}: {value}"))
        .clone()
}

async fn sweep(harness: &Harness) {
    ob_server::health::sweep(&harness.surface, None)
        .await
        .unwrap();
}

async fn health_harness(provider: Arc<TestProvider>, options: HarnessOptions) -> Harness {
    build_harness(
        provider,
        HarnessOptions {
            scopes: vec![Scope::Pool, Scope::Mcp],
            router_config: short_cooldowns(),
            ..options
        },
    )
    .await
}

fn upstream_failure() -> Behaviour {
    Behaviour::Error(
        ChatError::new(Kind::Upstream, "upstream exploded")
            .with_code("api_error")
            .with_status(500),
    )
}

#[tokio::test]
async fn a_new_model_is_hidden_until_its_first_pass() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = health_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    assert!(
        !listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );
    assert!(
        !listed_ids(&harness, "/p/fake/v1/models")
            .await
            .contains(&"model".to_string())
    );
    assert!(
        !mcp_model_ids(&harness)
            .await
            .contains(&"fake/model".to_string())
    );
    let row = admin_model(&harness, "fake/model").await;
    assert_eq!(row["health"], "unknown", "{row}");
    assert_eq!(row["listed"], false, "{row}");

    sweep(&harness).await;

    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );
    assert!(
        listed_ids(&harness, "/p/fake/v1/models")
            .await
            .contains(&"model".to_string())
    );
    assert!(
        mcp_model_ids(&harness)
            .await
            .contains(&"fake/model".to_string())
    );
    let row = admin_model(&harness, "fake/model").await;
    assert_eq!(row["health"], "healthy", "{row}");
    assert_eq!(row["listed"], true, "{row}");
    assert!(row["health_checked_ms"].as_i64().is_some(), "{row}");
}

/// `auto/<profile>` is virtual: with no account that could serve anything, a fresh install
/// must publish no profile at all instead of four models that answer 502.
#[tokio::test]
async fn models_list_no_auto_profiles_when_nothing_can_serve_them() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let listed = listed_ids(&harness, "/v1/models").await;
    assert!(
        !listed.iter().any(|id| id.starts_with("auto/")),
        "listed = {listed:?}"
    );
}

#[tokio::test]
async fn models_list_an_auto_profile_only_when_a_candidate_is_listed() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    // A model the health sweep has not passed yet is not listed either.
    let before = listed_ids(&harness, "/v1/models").await;
    assert!(
        !before.iter().any(|id| id.starts_with("auto/")),
        "{before:?}"
    );

    sweep(&harness).await;
    let listed = listed_ids(&harness, "/v1/models").await;
    assert!(listed.contains(&"fake/model".to_string()), "{listed:?}");
    assert!(listed.contains(&"auto/fast".to_string()), "{listed:?}");
    // `fast` takes any model; `vision` needs a vision-capable one, and this model has
    // unknown capabilities, so its profile has no candidate to serve it.
    assert!(!listed.contains(&"auto/vision".to_string()), "{listed:?}");
}

#[tokio::test]
async fn two_failed_sweeps_in_a_row_hide_a_listed_model() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            // The sweep's own rule; `stable` mode hides the model after the first failure.
            settings: vec![("model-listing", json!({"mode": "all"}))],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );

    provider.behave_model("model", upstream_failure());
    sweep(&harness).await;
    let row = admin_model(&harness, "fake/model").await;
    assert_eq!(row["health"], "unhealthy", "{row}");
    assert_eq!(row["health_reason"], "api_error", "{row}");
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string()),
        "one failed sweep is not enough"
    );

    // Let the account's cooldown for the model run out so the second sweep reaches it.
    tokio::time::sleep(Duration::from_millis(50)).await;
    sweep(&harness).await;
    assert!(
        !listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );
    assert_eq!(admin_model(&harness, "fake/model").await["listed"], false);
}

#[tokio::test]
async fn a_model_not_found_answer_hides_a_model_at_once_and_one_pass_shows_it_again() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );

    provider.behave_model(
        "model",
        Behaviour::Error(
            ChatError::new(Kind::Upstream, "no such model")
                .with_code("model_not_found")
                .with_status(404),
        ),
    );
    sweep(&harness).await;
    assert!(
        !listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );
    let row = admin_model(&harness, "fake/model").await;
    assert_eq!(row["health"], "unhealthy", "{row}");
    assert_eq!(row["health_reason"], "model_not_found", "{row}");

    provider.model_behaviours.lock().unwrap().clear();
    tokio::time::sleep(Duration::from_millis(50)).await;
    sweep(&harness).await;
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );
    assert_eq!(
        admin_model(&harness, "fake/model").await["health"],
        "healthy"
    );
}

#[tokio::test]
async fn an_account_wide_limit_changes_nothing_and_stops_the_provider_for_the_sweep() {
    // FreePi `hourly_ceiling` cools the whole account (runtime.rs HOURLY_ACCOUNT_CODES): with
    // no usable account left, the rest of the provider's sweep is not checked.
    let provider = Arc::new(TestProvider::with_models("freepi", &["a-model", "b-model"]));
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("freepi", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    let before = admin_model(&harness, "freepi/b-model").await;
    assert_eq!(before["health"], "healthy", "{before}");
    let b_calls = |provider: &TestProvider| {
        provider
            .chats()
            .iter()
            .filter(|(_, model)| model == "b-model")
            .count()
    };
    let b_before = b_calls(&provider);

    provider.behave_model(
        "a-model",
        Behaviour::Error(
            ChatError::new(Kind::RateLimit, "hourly ceiling reached")
                .with_code("hourly_ceiling")
                .with_status(429)
                .with_retry_after(Duration::from_secs(600)),
        ),
    );
    // The sweep ends at a-model: once the account is blocked, b-model is not attempted.
    let report = ob_server::health::sweep(&harness.surface, None)
        .await
        .unwrap();
    assert_eq!(report["probed"], 1, "{report}");
    // The next sweep finds no usable account and checks nothing.
    let report = ob_server::health::sweep(&harness.surface, None)
        .await
        .unwrap();
    assert_eq!(report["probed"], 0, "{report}");

    let row = admin_model(&harness, "freepi/a-model").await;
    assert_eq!(row["health"], "healthy", "{row}");
    assert_eq!(row["listed"], true, "{row}");
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"freepi/a-model".to_string())
    );
    // Each sweep stopped once the account was blocked: b-model was not probed again.
    assert_eq!(b_calls(&provider), b_before, "{:?}", provider.chats());
    let after = admin_model(&harness, "freepi/b-model").await;
    assert_eq!(after["health_checked_ms"], before["health_checked_ms"]);
}

#[tokio::test]
async fn a_model_scoped_limit_skips_only_that_model() {
    // Live bbserver: FreePi `model_requires_credits` and Gemini `model_substitution` cool one
    // account+model only; the sweep must go on to the next model.
    let provider = Arc::new(TestProvider::with_models("fake", &["a-model", "b-model"]));
    provider.behave_model(
        "a-model",
        Behaviour::Error(
            ChatError::new(Kind::RateLimit, "substituted")
                .with_code("model_substitution")
                .with_status(429)
                .with_retry_after(Duration::from_secs(600)),
        ),
    );
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    sweep(&harness).await;

    let a = admin_model(&harness, "fake/a-model").await;
    assert_eq!(a["health"], "unknown", "not checked: {a}");
    assert_eq!(a["listed"], false, "{a}");
    let b = admin_model(&harness, "fake/b-model").await;
    assert_eq!(b["health"], "healthy", "{b}");
    let listed = listed_ids(&harness, "/v1/models").await;
    assert!(listed.contains(&"fake/b-model".to_string()), "{listed:?}");
}

#[tokio::test]
async fn real_traffic_counts_as_a_pass_and_skips_the_probe() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for_request(&harness).await;
    let dialled = provider.chats().len();

    sweep(&harness).await;

    assert_eq!(
        provider.chats().len(),
        dialled,
        "no probe: {:?}",
        provider.chats()
    );
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );
    assert_eq!(
        admin_model(&harness, "fake/model").await["health"],
        "healthy"
    );
}

#[tokio::test]
async fn probes_skip_banned_paused_and_leased_accounts() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let lease = Arc::new(FakeLease::default());
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![
                account("fake", "banned", 0, None),
                account("fake", "paused", 0, None),
                account("fake", "leased", 0, None),
            ],
            lease: Some(lease.clone() as Arc<dyn AccountLease>),
            ..HarnessOptions::default()
        },
    )
    .await;
    let rows = harness.store.list_accounts().unwrap();
    let id = |name: &str| rows.iter().find(|row| row.name == name).unwrap().id.clone();
    harness
        .store
        .update_account(
            &id("banned"),
            AccountPatch {
                status: Some((AccountStatus::Quarantined, None)),
                ..AccountPatch::default()
            },
        )
        .unwrap();
    // Pausing through the admin API reloads the router's accounts, the ban included.
    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{}", id("paused").0),
        Some(&json!({"status": "paused"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    *lease.leased.lock().unwrap() = Some(id("leased"));

    sweep(&harness).await;

    assert!(provider.chats().is_empty(), "{:?}", provider.chats());
    let row = admin_model(&harness, "fake/model").await;
    assert_eq!(row["health"], "unknown", "not checked: {row}");
    assert!(
        !listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );
}

#[tokio::test]
async fn probes_go_through_the_provider_gates() {
    // One request per minute: the second probe of the sweep is refused locally (rpm_limit),
    // which is "not checked", never a failure and never an upstream call.
    let provider = Arc::new(TestProvider::with_models("fake", &["a-model", "b-model"]));
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            settings: vec![("provider.fake.gates", json!({"rpm": 1}))],
            ..HarnessOptions::default()
        },
    )
    .await;

    sweep(&harness).await;

    assert_eq!(provider.chats().len(), 1, "{:?}", provider.chats());
    assert_eq!(
        admin_model(&harness, "fake/a-model").await["health"],
        "healthy"
    );
    let row = admin_model(&harness, "fake/b-model").await;
    assert_eq!(row["health"], "unknown", "{row}");
    assert_eq!(row["listed"], false, "{row}");
}

#[tokio::test]
async fn probe_calls_stay_out_of_usage_auto_stats_and_provider_health() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    provider.behave_model("model", upstream_failure());
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        sweep(&harness).await;
    }
    assert_eq!(provider.chats().len(), 4, "{:?}", provider.chats());
    // Give the batched request writer time to flush anything it was handed.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/requests", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(
        value["items"],
        json!([]),
        "probes are not requests: {value}"
    );
    assert!(harness.store.request_stats_since(0).unwrap().is_empty());
    // Three failed probes in a row do not make the account failing (no provider.health alert).
    assert_eq!(provider_health(&harness, "fake").await["health"], "healthy");
}

#[tokio::test]
async fn the_dashboard_still_lists_hidden_models_with_their_health() {
    let provider = Arc::new(TestProvider::with_models("fake", &["good", "broken"]));
    provider.behave_model(
        "broken",
        Behaviour::Error(
            ChatError::new(Kind::Upstream, "no such model")
                .with_code("model_not_found")
                .with_status(404),
        ),
    );
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;

    let listed = listed_ids(&harness, "/v1/models").await;
    assert!(listed.contains(&"fake/good".to_string()), "{listed:?}");
    assert!(!listed.contains(&"fake/broken".to_string()), "{listed:?}");
    let row = admin_model(&harness, "fake/broken").await;
    assert_eq!(row["listed"], false, "{row}");
    assert_eq!(row["health"], "unhealthy", "{row}");
    assert_eq!(row["health_reason"], "model_not_found", "{row}");
    assert!(row["health_checked_ms"].as_i64().is_some(), "{row}");
}

#[tokio::test]
async fn a_model_the_catalog_dropped_stays_hidden_until_it_passes_again() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );

    // Two syncs without it: `gone`, hidden at once with the reason.
    harness.store.sync_models("fake", &[]).unwrap();
    harness.store.sync_models("fake", &[]).unwrap();
    let row = admin_model(&harness, "fake/model").await;
    assert_eq!(row["gone"], true, "{row}");
    assert_eq!(row["health_reason"], "gone", "{row}");

    // The upstream lists it again: back in the catalog, but not published before a pass.
    harness.surface.sync_models(Some("fake")).await.unwrap();
    assert_eq!(admin_model(&harness, "fake/model").await["gone"], false);
    assert!(
        !listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );

    sweep(&harness).await;
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"fake/model".to_string())
    );
}

/// Round 6 ban-risk pass: OneBridge polls Antigravity as little as it can. The start-up and
/// scheduled quota sync skip accounts the router has not used recently (so an idle account is
/// never refreshed or polled on a timer), and the catalog sync asks one account, not each.
#[tokio::test]
async fn antigravity_polls_only_recently_used_accounts_and_one_catalog_account() {
    let provider = Arc::new(TestProvider::with_model("antigravity", "model"));
    provider.behave("a1", answer());
    provider.behave("a2", answer());
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![
                account("antigravity", "a1", 0, None),
                account("antigravity", "a2", 0, None),
            ],
            ..HarnessOptions::default()
        },
    )
    .await;
    assert_eq!(provider.polled("models").len(), 1, "one catalog account");
    assert!(
        provider.polled("quota").is_empty(),
        "idle accounts are not polled"
    );

    let (status, body) = chat(&harness, chat_body("antigravity/model", false, false)).await;
    assert!(status.is_success(), "{body}");
    harness.surface.sync_quotas().await;
    assert_eq!(provider.polled("quota"), vec!["a1".to_string()]);
}

/// Live bbserver 2026-12-09: with no probe and "hidden until traffic", no Antigravity model
/// ever reached `/v1/models`, so clients that pick from the list could not use the lane at
/// all. The account's own catalog lists them while a usable account exists; they stay
/// "not checked" and are never probed.
#[tokio::test]
async fn antigravity_models_are_never_probed_and_listed_from_the_catalog() {
    let provider = Arc::new(TestProvider::with_model("antigravity", "model"));
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("antigravity", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;

    sweep(&harness).await;
    assert!(
        provider.chats().is_empty(),
        "no probe: {:?}",
        provider.chats()
    );
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"antigravity/model".to_string())
    );
    assert_eq!(
        admin_model(&harness, "antigravity/model").await["health"],
        "unknown"
    );

    // Real traffic is still what marks it healthy.
    let (status, body) = chat(&harness, chat_body("antigravity/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for_request(&harness).await;
    let dialled = provider.chats().len();
    sweep(&harness).await;
    assert_eq!(provider.chats().len(), dialled, "{:?}", provider.chats());
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"antigravity/model".to_string())
    );
    assert_eq!(
        admin_model(&harness, "antigravity/model").await["health"],
        "healthy"
    );
}

/// A catalog-listed Antigravity model that was never checked is listed only while an account
/// could serve it: with every account paused the lane has nothing to offer.
#[tokio::test]
async fn unchecked_antigravity_models_hide_when_no_account_is_usable() {
    let provider = Arc::new(TestProvider::with_model("antigravity", "model"));
    let harness = health_harness(
        Arc::clone(&provider),
        HarnessOptions {
            accounts: vec![account("antigravity", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    assert!(
        listed_ids(&harness, "/v1/models")
            .await
            .contains(&"antigravity/model".to_string())
    );

    let id = harness.store.list_accounts().unwrap()[0].id.clone();
    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{}", id.0),
        Some(&json!({"status": "paused"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    sweep(&harness).await;
    assert!(
        !listed_ids(&harness, "/v1/models")
            .await
            .contains(&"antigravity/model".to_string())
    );
    assert!(provider.chats().is_empty(), "{:?}", provider.chats());
}

#[tokio::test]
async fn a_headless_host_signs_in_from_any_browser_with_a_pasted_address() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    provider.set_opens_browser(true);
    provider.set_remote_login(true);
    let harness = build_harness(
        Arc::clone(&provider),
        HarnessOptions {
            browser_login: false,
            ..HarnessOptions::default()
        },
    )
    .await;

    let req = json_request(
        Method::POST,
        "/api/admin/login/start",
        &json!({"provider": "fake", "label": "remote"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let start: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(start["flow"], "redirect", "{start}");
    assert_eq!(
        start["auth_url"],
        "https://accounts.example.test/auth?state=s1"
    );
    assert_eq!(
        provider.attempts.load(Ordering::SeqCst),
        0,
        "the host must not open its own browser"
    );
    let id = start["id"].as_str().unwrap().to_string();

    // An empty paste and an unknown attempt are refused before the provider sees them.
    let req = json_request(
        Method::POST,
        &format!("/api/admin/login/{id}/complete"),
        &json!({"redirect_url": "  "}),
    );
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let req = json_request(
        Method::POST,
        "/api/admin/login/nope/complete",
        &json!({"redirect_url": "http://127.0.0.1:1/callback?state=s1&code=c"}),
    );
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The provider's own refusal comes back with its code.
    let req = json_request(
        Method::POST,
        &format!("/api/admin/login/{id}/complete"),
        &json!({"redirect_url": "http://127.0.0.1:1/callback?state=other&code=c"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"]["code"], "login_state_mismatch", "{value}");
    assert!(provider.pastes.lock().unwrap().is_empty());

    let req = json_request(
        Method::POST,
        &format!("/api/admin/login/{id}/complete"),
        &json!({"redirect_url": "http://127.0.0.1:1/callback?state=s1&code=c"}),
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(provider.pastes.lock().unwrap().len(), 1);

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let req = request(Method::GET, &format!("/api/admin/login/{id}"));
        let (_, _, body) = call(&harness.router, req).await;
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
    assert_eq!(accounts[0]["name"], "remote");
}

/// docs/specs/remove-model.md: removing a model takes it out of `/v1/models` and routing
/// (404 `model_not_found`), a catalog sync does not bring it back, and restore makes it `new`.
#[tokio::test]
async fn a_removed_model_leaves_lists_and_routing_until_restored() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    let listed = |value: &Value| {
        value["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "fake/model")
    };
    let req = authorized(request(Method::GET, "/v1/models"), &harness.token);
    let (_, _, body) = call(&harness.router, req).await;
    assert!(listed(&serde_json::from_slice(&body).unwrap()));

    let (status, value) = admin_call(
        &harness,
        Method::DELETE,
        "/api/admin/models/fake/model",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
    let (status, _) = admin_call(
        &harness,
        Method::DELETE,
        "/api/admin/models/fake/nope",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let req = authorized(request(Method::GET, "/v1/models"), &harness.token);
    let (_, _, body) = call(&harness.router, req).await;
    assert!(!listed(&serde_json::from_slice(&body).unwrap()));
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("model_not_found"), "{body}");

    // The upstream still offers it: a sync keeps the tombstone.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/sync",
        Some(&json!({"provider": "fake"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let (_, models) = admin_call(&harness, Method::GET, "/api/admin/models", None).await;
    let row = models
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["upstream_id"] == "model")
        .cloned()
        .unwrap();
    assert_eq!(row["removed"], true, "{row}");
    assert_eq!(row["listed"], false, "{row}");

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/fake/model/restore",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
    let (_, models) = admin_call(&harness, Method::GET, "/api/admin/models", None).await;
    let row = models
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["upstream_id"] == "model")
        .cloned()
        .unwrap();
    assert_eq!(row["removed"], false, "{row}");
    assert_eq!(row["new"], true, "{row}");
    sweep(&harness).await;
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn remove_gone_clears_the_models_the_upstream_dropped() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let old = |id: &str| ob_core::Model {
        id: id.to_string(),
        display: None,
        context: None,
        caps: ob_core::Caps::default(),
    };
    let current = old("model");
    harness
        .store
        .sync_models("fake", &[current.clone(), old("old-a"), old("old-b")])
        .unwrap();
    for _ in 0..2 {
        harness
            .store
            .sync_models("fake", std::slice::from_ref(&current))
            .unwrap();
    }

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/remove-gone",
        Some(&json!({"provider": "fake"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["removed"], 2, "{value}");
    let (_, models) = admin_call(&harness, Method::GET, "/api/admin/models", None).await;
    let removed: Vec<&str> = models
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["removed"] == true)
        .filter_map(|row| row["upstream_id"].as_str())
        .collect();
    assert_eq!(removed, vec!["old-a", "old-b"], "{models}");
}

/// `count` request rows for `fake/<model>` in the last hour, `failed` of them errors.
fn log_traffic(harness: &Harness, model: &str, count: usize, failed: usize, ttft_ms: u32) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    for index in 0..count {
        let status = if index < failed { 502 } else { 200 };
        harness.store.log_request(RequestLog {
            id: format!("{model}-{index}"),
            ts_ms: now - 60_000,
            key_id: None,
            model: format!("fake/{model}"),
            served_model: None,
            routed_model: Some(model.to_string()),
            provider: Some("fake".to_string()),
            account_id: None,
            prompt_id: None,
            prompt_version: None,
            status,
            error_code: (status >= 400).then(|| "upstream_error".to_string()),
            ttft_ms: Some(ttft_ms),
            duration_ms: ttft_ms + 100,
            tokens_in: 5,
            tokens_out: 4,
            tokens_cached: 0,
            tokens_reasoning: 0,
            failovers: 0,
        });
    }
}

/// docs/specs/stable-models.md §1–2: in `stable` mode (the default) `/v1/models` lists a
/// model only while its last health check passed and, with at least 5 requests in 24 h, its
/// success rate is at least 90% and its TTFT p50 at most 10 s; `all` restores today's list.
#[tokio::test]
async fn stable_only_listing_hides_models_that_fail_health_or_real_traffic() {
    let provider = Arc::new(TestProvider::with_models(
        "fake",
        &["good", "lossy", "slow", "quiet", "edge", "flaky"],
    ));
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    // One failed sweep: still listed by today's rule (hidden after two), but not stable.
    provider.behave_model(
        "flaky",
        Behaviour::Error(ChatError::new(Kind::Upstream, "boom").with_status(502)),
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    sweep(&harness).await;
    provider.model_behaviours.lock().unwrap().clear();

    log_traffic(&harness, "good", 5, 0, 800);
    log_traffic(&harness, "lossy", 5, 1, 800); // 80% success
    log_traffic(&harness, "slow", 5, 0, 12_000); // p50 12 s
    log_traffic(&harness, "quiet", 4, 4, 800); // under the 5-request minimum
    log_traffic(&harness, "edge", 10, 1, 10_000); // exactly 90% and 10 s
    harness
        .store
        .set_setting("test.flush", &json!(true))
        .unwrap();
    harness.surface.push_auto_stats();

    let mut listed = listed_ids(&harness, "/v1/models").await;
    listed.retain(|id| id.starts_with("fake/"));
    listed.sort();
    assert_eq!(listed, vec!["fake/edge", "fake/good", "fake/quiet"]);
    for (id, stable) in [
        ("fake/good", true),
        ("fake/lossy", false),
        ("fake/slow", false),
        ("fake/quiet", true),
        ("fake/edge", true),
        ("fake/flaky", false),
    ] {
        assert_eq!(admin_model(&harness, id).await["stable"], stable, "{id}");
    }
    // An unstable model is still routed when a client names it.
    let (status, body) = chat(&harness, chat_body("fake/lossy", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, value) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/settings/model-listing",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value, json!({"mode": "stable"}));

    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/model-listing",
        Some(&json!({"mode": "everything"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/model-listing",
        Some(&json!({"mode": "all"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
    let mut listed = listed_ids(&harness, "/v1/models").await;
    listed.retain(|id| id.starts_with("fake/"));
    assert_eq!(listed.len(), 6, "{listed:?}");
    let listed = listed_ids(&harness, "/p/fake/v1/models").await;
    assert_eq!(listed.len(), 6, "{listed:?}");
}

/// docs/specs/stable-models.md §4–5: bulk remove and restore change only the models they can,
/// in one call of at most 500.
#[tokio::test]
async fn bulk_remove_and_restore_count_only_the_models_they_change() {
    let provider = Arc::new(TestProvider::with_models("fake", &["a", "b", "c"]));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "acc", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    let entry = |provider: &str, model: &str| json!({"provider": provider, "model_id": model});

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/remove",
        Some(&json!({"models": [
            entry("fake", "a"),
            entry("fake", "b"),
            entry("fake", "nope"),
            entry("ghost", "x"),
        ]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value, json!({"removed": 2}));
    let (_, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/remove",
        Some(&json!({"models": [entry("fake", "a")]})),
    )
    .await;
    assert_eq!(
        value,
        json!({"removed": 0}),
        "removing a removed model again changes nothing"
    );
    let mut listed = listed_ids(&harness, "/v1/models").await;
    listed.retain(|id| id.starts_with("fake/"));
    assert_eq!(listed, vec!["fake/c"]);
    assert_eq!(admin_model(&harness, "fake/a").await["removed"], true);

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/models/restore",
        Some(&json!({"models": [entry("fake", "a"), entry("fake", "c")]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value, json!({"restored": 1}), "c was never removed");
    assert_eq!(admin_model(&harness, "fake/a").await["removed"], false);
    assert_eq!(admin_model(&harness, "fake/b").await["removed"], true);

    for body in [
        json!({"models": []}),
        json!({"models": (0..501).map(|i| entry("fake", &format!("m{i}"))).collect::<Vec<_>>()}),
    ] {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/models/remove",
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    }
}

/// v0.1.21: Settings keep one Telegram flag per event and a Benchmark on/off switch. A
/// missing flag reads as on, a partial update keeps the other flags, and the bench hour or
/// budget update keeps the switch.
#[tokio::test]
async fn telegram_event_flags_and_the_bench_switch_round_trip() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let all_on = json!({
        "quota_low": true, "provider_down": true, "pool_eta": true,
        "new_models": true, "backup_failed": true,
    });

    let (_, telegram) =
        admin_call(&harness, Method::GET, "/api/admin/settings/telegram", None).await;
    assert_eq!(telegram["events"], all_on, "{telegram}");
    let (_, bench) = admin_call(&harness, Method::GET, "/api/admin/settings/bench", None).await;
    assert_eq!(bench["enabled"], true, "{bench}");

    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/telegram",
        Some(&json!({"events": {"pool_eta": false}})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/telegram",
        Some(&json!({"events": {"new_models": false}})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
    let (_, telegram) =
        admin_call(&harness, Method::GET, "/api/admin/settings/telegram", None).await;
    let mut expected = all_on.clone();
    expected["pool_eta"] = json!(false);
    expected["new_models"] = json!(false);
    assert_eq!(telegram["events"], expected, "{telegram}");

    for body in [
        json!({"events": {"pool_eta": "no"}}),
        json!({"events": {"weather": true}}),
        json!({"events": []}),
    ] {
        let (status, value) = admin_call(
            &harness,
            Method::PUT,
            "/api/admin/settings/telegram",
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {value}");
    }

    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/bench",
        Some(&json!({"enabled": false})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/bench",
        Some(&json!({"hour": "03:30"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, bench) = admin_call(&harness, Method::GET, "/api/admin/settings/bench", None).await;
    assert_eq!(bench["enabled"], false, "{bench}");
    assert_eq!(bench["hour"], "03:30", "{bench}");
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/bench",
        Some(&json!({"enabled": "off"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// --- v0.1.21 provider profile ---------------------------------------------------------------

const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

fn avatar_upload(path: &str, content_type: &str, body: Vec<u8>) -> Request<Body> {
    let mut req = request(Method::PUT, path);
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(content_type).unwrap(),
    );
    req.headers_mut().insert(
        header::CONTENT_LENGTH,
        header::HeaderValue::from_str(&body.len().to_string()).unwrap(),
    );
    *req.body_mut() = Body::from(body);
    req
}

async fn provider_profile(harness: &Harness, id: &str) -> Value {
    let (status, providers) = admin_call(harness, Method::GET, "/api/admin/providers", None).await;
    assert_eq!(status, StatusCode::OK);
    provider_row(&providers, id)["profile"].clone()
}

#[tokio::test]
async fn a_provider_profile_has_a_template_avatar_and_a_colour() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    assert_eq!(
        provider_profile(&harness, "fake").await,
        json!({"avatar": "letter", "color": null, "image_url": null})
    );

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/providers/fake",
        Some(&json!({"profile": {"avatar": "kitsune", "color": "#1A2B3C"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(
        value["profile"],
        json!({"avatar": "kitsune", "color": "#1A2B3C", "image_url": null})
    );
    assert_eq!(provider_profile(&harness, "fake").await, value["profile"]);
    let (status, one) = admin_call(&harness, Method::GET, "/api/admin/providers/fake", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(one["profile"], value["profile"]);

    for profile in [
        json!({"avatar": "dragon"}),
        json!({"avatar": "neko", "color": "red"}),
        json!({"avatar": "neko", "color": "#12345"}),
        json!({"avatar": "neko", "color": "#12345G"}),
        // "upload" needs an uploaded image first.
        json!({"avatar": "upload"}),
    ] {
        let (status, value) = admin_call(
            &harness,
            Method::PATCH,
            "/api/admin/providers/fake",
            Some(&json!({ "profile": profile })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{profile} -> {value}");
    }
    assert_eq!(
        provider_profile(&harness, "fake").await["avatar"],
        "kitsune",
        "a refused patch changes nothing"
    );

    // A null colour clears it.
    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/providers/fake",
        Some(&json!({"profile": {"avatar": "neko", "color": null}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["profile"]["color"], Value::Null);

    let (status, _) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/providers/nobody",
        Some(&json!({"profile": {"avatar": "neko"}})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_uploaded_avatar_is_checked_by_magic_bytes_and_served_safely() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let path = "/api/admin/providers/fake/avatar";

    // Nothing uploaded yet.
    let (status, _, _) = call(&harness.router, request(Method::GET, path)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // SVG (even labelled as PNG), HTML and GIF are refused by their bytes.
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>".to_vec();
    for (content_type, body) in [
        ("image/png", svg.clone()),
        ("image/svg+xml", svg),
        (
            "image/png",
            b"<html><script>alert(1)</script></html>".to_vec(),
        ),
        ("image/png", b"GIF89a\x01\x00\x01\x00".to_vec()),
        ("text/plain", PNG_1X1.to_vec()),
        ("image/png", Vec::new()),
    ] {
        let (status, _, body) =
            call(&harness.router, avatar_upload(path, content_type, body)).await;
        assert_eq!(
            status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{content_type}: {}",
            String::from_utf8_lossy(&body)
        );
    }
    // Over 256 KB.
    let mut big = PNG_1X1.to_vec();
    big.resize(256 * 1024 + 1, 0);
    let (status, _, body) = call(&harness.router, avatar_upload(path, "image/png", big)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(error["error"]["code"].is_string(), "{error}");
    assert_eq!(
        provider_profile(&harness, "fake").await["image_url"],
        Value::Null
    );

    // A real PNG, even labelled as JPEG, is stored and served as PNG.
    let (status, _, body) = call(
        &harness.router,
        avatar_upload(path, "image/jpeg", PNG_1X1.to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["id"], "fake");
    assert_eq!(value["profile"]["avatar"], "upload");
    let url = value["profile"]["image_url"].as_str().unwrap().to_string();
    assert!(
        url.starts_with("/api/admin/providers/fake/avatar?v="),
        "{url}"
    );

    let (status, headers, body) = call(&harness.router, request(Method::GET, &url)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, PNG_1X1);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=86400");

    // A different image changes the version, so the browser refetches.
    let mut webp = b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec();
    webp.extend_from_slice(&[0u8; 24]);
    let (status, _, body) = call(
        &harness.router,
        avatar_upload(path, "image/webp", webp.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    let second = value["profile"]["image_url"].as_str().unwrap().to_string();
    assert_ne!(second, url);
    let (_, headers, body) = call(&harness.router, request(Method::GET, path)).await;
    assert_eq!(body, webp);
    assert_eq!(headers[header::CONTENT_TYPE], "image/webp");

    // A JPEG works too.
    let jpeg = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00".to_vec();
    let (status, _, _) = call(&harness.router, avatar_upload(path, "image/jpeg", jpeg)).await;
    assert_eq!(status, StatusCode::OK);
    let (_, headers, _) = call(&harness.router, request(Method::GET, path)).await;
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");

    // An unknown provider has no avatar to set.
    let (status, _, _) = call(
        &harness.router,
        avatar_upload(
            "/api/admin/providers/nobody/avatar",
            "image/png",
            PNG_1X1.to_vec(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Delete: back to the letter, the image is gone.
    let (status, value) = admin_call(&harness, Method::DELETE, path, None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["profile"]["avatar"], "letter");
    assert_eq!(value["profile"]["image_url"], Value::Null);
    let (status, _, _) = call(&harness.router, request(Method::GET, path)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_openai_compat_instance_has_a_profile_and_loses_it_when_deleted() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let create = json!({
        "id": "nexa",
        "display": "Nexa",
        "base_url": "https://nexa.example/v1",
        "auth": "bearer",
        // A placeholder, not a credential: the fake factory never calls out.
        "secret": "x".repeat(16),
        "model_source": "static",
        "models": ["inst-model"],
    });
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers",
        Some(&create),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert_eq!(value["profile"]["avatar"], "letter");

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/providers/nexa",
        Some(&json!({"profile": {"avatar": "robo", "color": "#00aa00"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["profile"]["avatar"], "robo");
    let (status, _, _) = call(
        &harness.router,
        avatar_upload(
            "/api/admin/providers/nexa/avatar",
            "image/png",
            PNG_1X1.to_vec(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = admin_call(&harness, Method::DELETE, "/api/admin/providers/nexa", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // A new instance with the same id starts clean.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers",
        Some(&create),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert_eq!(
        value["profile"],
        json!({"avatar": "letter", "color": null, "image_url": null})
    );
}

// --- v0.1.21 latency split ------------------------------------------------------------------

#[tokio::test]
async fn the_latency_split_takes_medians_of_the_last_commits() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let now = now_ms();
    let commit = |age: i64, provider: &str, data: Value| Event {
        ts_ms: now - age,
        level: Level::Info,
        kind: "request.commit".to_string(),
        provider: Some(provider.to_string()),
        account_id: None,
        request_id: Some(format!("req-{age}")),
        message: "committed after 1 attempt(s)".to_string(),
        data,
    };
    let timed = |parse: u64, resolve: u64, select: u64, upstream: u64, route: u64| {
        json!({"attempts": 1, "parse_ms": parse, "resolve_ms": resolve, "select_ms": select,
               "upstream_ms": upstream, "route_ms": route})
    };
    for event in [
        // Oldest first. before = parse + resolve + select; after = route - before - upstream.
        commit(5000, "fake", timed(1, 0, 2, 100, 105)),
        commit(4000, "fake", timed(0, 1, 1, 300, 304)),
        commit(3000, "fake", timed(2, 0, 0, 200, 210)),
        commit(2000, "other", timed(0, 0, 10, 1000, 1013)),
        // /v1/responses commits carry no stage timings and are not samples.
        commit(1000, "fake", json!({"attempts": 1})),
    ] {
        harness.store.append_event(event);
    }
    harness
        .store
        .set_setting("test.flush", &json!(true))
        .unwrap();

    let (status, split) = admin_call(&harness, Method::GET, "/api/admin/stats/latency", None).await;
    assert_eq!(status, StatusCode::OK, "{split}");
    assert_eq!(
        split,
        json!({
            "n": 4,
            "ttft_ms": 257,
            "before_provider_ms": 2,
            "provider_ms": 250,
            "after_commit_ms": 2,
            "per_provider": [
                {"provider": "fake", "n": 3, "ttft_ms": 210, "provider_ms": 200},
                {"provider": "other", "n": 1, "ttft_ms": 1013, "provider_ms": 1000},
            ],
        })
    );

    let (_, split) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/stats/latency?last=50&provider=fake",
        None,
    )
    .await;
    assert_eq!(split["n"], 3, "{split}");
    assert_eq!(split["ttft_ms"], 210);
    assert_eq!(split["before_provider_ms"], 2);
    assert_eq!(split["provider_ms"], 200);
    assert_eq!(split["after_commit_ms"], 2);

    let (_, split) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/stats/latency?last=2",
        None,
    )
    .await;
    assert_eq!(split["n"], 2, "{split}");
    assert_eq!(split["ttft_ms"], 611, "the two newest: 210 and 1013");

    let (status, _) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/stats/latency?last=0",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, split) = admin_call(
        &harness,
        Method::GET,
        "/api/admin/stats/latency?provider=nobody",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        split,
        json!({
            "n": 0, "ttft_ms": null, "before_provider_ms": null, "provider_ms": null,
            "after_commit_ms": null, "per_provider": [],
        })
    );
}

/// An RPM of 0 means "no limit": the server stores and reports it as `null`, whether it
/// arrives in a PATCH or is read from a stored setting, and the provider keeps serving.
#[tokio::test]
async fn provider_rpm_zero_means_no_limit() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            settings: vec![("provider.fake.gates", json!({"rpm": 0}))],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, value) =
        admin_call(&harness, Method::GET, "/api/admin/providers/fake", None).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["gates"]["rpm"], Value::Null, "{value}");

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/providers/fake",
        Some(&json!({"gates": {"rpm": 5}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["gates"]["rpm"], 5, "{value}");
    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/providers/fake",
        Some(&json!({"gates": {"rpm": 0}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["gates"]["rpm"], Value::Null, "{value}");

    for _ in 0..3 {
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
    }
}

/// An instance's RPM limit is cleared by `rpm: null` or `rpm: 0`, the values the Configure
/// dialog sends for "no limit".
#[tokio::test]
async fn an_instance_rpm_limit_clears_with_null_or_zero() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let create = json!({
        "id": "nexa",
        "base_url": "https://nexa.example/v1",
        "auth": "bearer",
        // Not a real key: a placeholder long enough to pass the non-empty check.
        "secret": "x".repeat(16),
        "model_source": "static",
        "models": ["inst-model"],
    });
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers",
        Some(&create),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");

    for clear in [json!(null), json!(0)] {
        let (status, value) = admin_call(
            &harness,
            Method::PATCH,
            "/api/admin/providers/nexa",
            Some(&json!({"gates": {"rpm": 30}})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["gates"]["rpm"], 30, "{value}");
        let (status, value) = admin_call(
            &harness,
            Method::PATCH,
            "/api/admin/providers/nexa",
            Some(&json!({"gates": {"rpm": clear}})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(value["gates"]["rpm"], Value::Null, "rpm {clear}: {value}");
    }
}

/// Review fix 6: a PATCH that answers 400 saves none of its fields, whichever field is wrong.
#[tokio::test]
async fn a_refused_provider_patch_saves_nothing() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    let valid = json!({
        "profile": {"avatar": "kitsune", "color": "#1A2B3C"},
        "enabled": false,
        "strategy": "lru",
        "gates": {"rpm": 5},
        "settings": {},
        "display": "Renamed",
    });
    for (field, bad) in [
        ("unknown_models", json!("bogus")),
        ("unknown_models", json!("strict")),
        ("strategy", json!("random")),
        ("gates", json!([])),
        ("settings", json!("x")),
    ] {
        let mut body = valid.clone();
        body[field] = bad;
        let (status, value) = admin_call(
            &harness,
            Method::PATCH,
            "/api/admin/providers/fake",
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {value}");
        for key in [
            "profile", "enabled", "strategy", "gates", "settings", "display",
        ] {
            let stored = harness
                .store
                .setting(&format!("provider.fake.{key}"))
                .unwrap();
            assert_eq!(stored, None, "{body} saved provider.fake.{key}");
        }
    }
}

/// Review fix 6: a telegram PUT that answers 400 keeps the stored bot token untouched.
#[tokio::test]
async fn a_refused_telegram_put_saves_no_bot_token() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    for bad in [
        json!({"events": {"weather": true}}),
        json!({"quota_low_percent": 99}),
    ] {
        let mut body = bad.clone();
        // Not a real token: a placeholder long enough to pass the non-empty check.
        body["bot_token"] = json!("x".repeat(16));
        let (status, value) = admin_call(
            &harness,
            Method::PUT,
            "/api/admin/settings/telegram",
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
        let (_, telegram) =
            admin_call(&harness, Method::GET, "/api/admin/settings/telegram", None).await;
        assert_eq!(
            telegram["bot_token_set"], false,
            "{bad} saved the token: {telegram}"
        );
    }
}

// --- egress routes, assignments and tunnels (v0.1.21) -------------------------------------

struct FakeEgressProbe;

impl ob_server::surface::egress::EgressProbe for FakeEgressProbe {
    fn check<'a>(
        &'a self,
        _route: &'a ob_store::EgressRouteRow,
    ) -> BoxFuture<'a, Result<ob_server::surface::egress::ProbeOutcome, String>> {
        Box::pin(async {
            Ok(ob_server::surface::egress::ProbeOutcome {
                exit_ip: "203.0.113.7".to_string(),
                handshake_ms: 42,
            })
        })
    }
}

struct FakeTunnels;

impl ob_server::surface::egress::TunnelController for FakeTunnels {
    fn status(&self, id: &str) -> Option<ob_server::surface::egress::TunnelRuntime> {
        (id == "t1").then(|| ob_server::surface::egress::TunnelRuntime {
            state: "connected".to_string(),
            since_ms: Some(1),
            ..Default::default()
        })
    }

    fn poke(&self) {}
}

#[tokio::test]
async fn egress_routes_are_crud_and_secrets_never_reach_json() {
    let provider = Arc::new(TestProvider::with_model("fake", "fake/a"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    harness
        .surface
        .attach_egress_probe(Arc::new(FakeEgressProbe));

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/egress/routes",
        Some(&json!({
            "name": "Office",
            "proxy_url": "socks5h://owner:supersecret@127.0.0.1:1080",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let id = value["id"].as_str().expect("route id").to_string();
    assert_eq!(value["kind"], "proxy");
    assert_eq!(value["proxy_url_hint"], "1080");
    let text = value.to_string();
    assert!(
        !text.contains("supersecret") && !text.contains("socks5h://"),
        "a route never echoes its proxy URL: {text}"
    );

    let (status, list) = admin_call(&harness, Method::GET, "/api/admin/egress/routes", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(
        list.as_array()
            .expect("routes")
            .iter()
            .any(|route| route["id"] == "direct" && route["kind"] == "direct"),
        "the direct route always exists: {list}"
    );

    let (status, tested) = admin_call(
        &harness,
        Method::POST,
        &format!("/api/admin/egress/routes/{id}/test"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tested}");
    assert_eq!(tested["status"], "ok");
    assert_eq!(tested["exit_ip_hint"], "203.0.x.x");
    assert_eq!(tested["handshake_ms"], 42);
    assert!(tested["checked_at"].as_i64().is_some());

    // Assigning the route makes it in use: deletion answers 409.
    let (status, assigned) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/assignments/fake",
        Some(&json!({"route": id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{assigned}");
    assert_eq!(assigned["route"], id);
    assert_eq!(assigned["source"], "setting");
    assert_eq!(assigned["provider"], "fake");

    let (status, error) = admin_call(
        &harness,
        Method::DELETE,
        &format!("/api/admin/egress/routes/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert!(error["error"]["message"].is_string(), "{error}");

    let (status, error) = admin_call(
        &harness,
        Method::DELETE,
        "/api/admin/egress/routes/direct",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");

    let (status, unused) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/egress/routes",
        Some(&json!({"name": "Unused", "proxy_url": "http://127.0.0.1:9"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{unused}");
    let unused_id = unused["id"].as_str().expect("id");
    let (status, _) = admin_call(
        &harness,
        Method::DELETE,
        &format!("/api/admin/egress/routes/{unused_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, renamed) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/egress/routes/{unused_id}"),
        Some(&json!({"name": "Renamed"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{renamed}");
}

#[tokio::test]
async fn an_egress_assignment_applies_to_the_next_request_and_an_override_clears() {
    let provider = Arc::new(TestProvider::with_model("fake", "fake/a"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "one", 0, None)],
            ..Default::default()
        },
    )
    .await;
    let account_id = harness.store.list_accounts().expect("accounts")[0]
        .id
        .0
        .clone();

    let (status, route) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/egress/routes",
        Some(&json!({"name": "Office", "proxy_url": "socks5h://127.0.0.1:1080"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{route}");
    let route_id = route["id"].as_str().expect("id").to_string();

    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/assignments/fake",
        Some(&json!({"route": route_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let effective = harness
        .store
        .load_accounts()
        .expect("load")
        .into_iter()
        .find(|row| row.id.0 == account_id)
        .expect("account")
        .proxy_url;
    assert_eq!(
        effective.as_deref(),
        Some("socks5h://127.0.0.1:1080"),
        "the assignment is visible to the next request without a restart"
    );

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{account_id}"),
        Some(&json!({"egress_route": route_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["egress_route"], route_id);

    let (_, assignments) =
        admin_call(&harness, Method::GET, "/api/admin/egress/assignments", None).await;
    let row = assignments
        .as_array()
        .expect("assignments")
        .iter()
        .find(|row| row["provider"] == "fake")
        .expect("fake row");
    assert_eq!(row["overrides"][0]["account_id"], account_id);

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{account_id}"),
        Some(&json!({"egress_route": null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert!(value["egress_route"].is_null(), "{value}");
    let effective = harness
        .store
        .load_accounts()
        .expect("load")
        .into_iter()
        .find(|row| row.id.0 == account_id)
        .expect("account")
        .proxy_url;
    assert_eq!(
        effective.as_deref(),
        Some("socks5h://127.0.0.1:1080"),
        "clearing the override falls back to the provider assignment"
    );
}

#[tokio::test]
async fn patching_proxy_url_to_null_clears_the_stored_proxy() {
    let provider = Arc::new(TestProvider::with_model("fake", "fake/a"));
    let mut legacy = account("fake", "legacy", 0, None);
    legacy.proxy_url = Some("http://user:secret@127.0.0.1:8080".to_string());
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![legacy],
            ..Default::default()
        },
    )
    .await;
    let account_id = harness.store.list_accounts().expect("accounts")[0]
        .id
        .0
        .clone();

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{account_id}"),
        Some(&json!({"proxy_url": null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["proxy_url_set"], false, "{value}");
    let stored = harness.store.list_accounts().expect("accounts")[0].clone();
    assert_eq!(
        stored.proxy_url, None,
        "null used to mean unchanged; it now clears"
    );
}

#[tokio::test]
async fn tunnels_validate_the_alias_and_ports_and_a_use_tunnel_exposes_a_route() {
    let provider = Arc::new(TestProvider::with_model("fake", "fake/a"));
    let harness = build_harness(provider, HarnessOptions::default()).await;
    harness
        .surface
        .attach_tunnel_controller(Arc::new(FakeTunnels));

    let (status, tunnel) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/tunnels/t1",
        Some(&json!({"enabled": true, "ssh_host": "bbserver", "local_port": 20191})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tunnel}");
    assert_eq!(tunnel["mode"], "use");
    assert_eq!(tunnel["state"], "connected");
    assert_eq!(tunnel["route_id"], "tunnel:t1");

    let (_, routes) = admin_call(&harness, Method::GET, "/api/admin/egress/routes", None).await;
    let exposed = routes
        .as_array()
        .expect("routes")
        .iter()
        .find(|route| route["id"] == "tunnel:t1")
        .expect("the use tunnel exposes a route");
    assert_eq!(exposed["kind"], "tunnel");
    assert!(
        !routes.to_string().contains("socks5h://"),
        "the exposed route never prints its proxy URL: {routes}"
    );

    let (status, share) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/tunnels/t2",
        Some(&json!({"enabled": true, "ssh_host": "bbserver", "remote_port": 20192})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{share}");
    assert_eq!(share["mode"], "share");

    let (status, error) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/tunnels/inject",
        Some(&json!({
            "enabled": true,
            "ssh_host": "-oProxyCommand=touch /tmp/pwned",
            "local_port": 20193,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");

    let (status, error) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/tunnels/low",
        Some(&json!({"enabled": true, "ssh_host": "bbserver", "local_port": 80})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");

    let (_, tunnels) = admin_call(&harness, Method::GET, "/api/admin/egress/tunnels", None).await;
    assert_eq!(tunnels.as_array().expect("tunnels").len(), 2, "{tunnels}");

    // Disabling with only `enabled` keeps the configured host and forwarded port.
    let (status, disabled) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/tunnels/t2",
        Some(&json!({"enabled": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{disabled}");
    assert_eq!(disabled["ssh_host"], "bbserver", "{disabled}");
    assert_eq!(disabled["remote_port"], 20192, "{disabled}");
}

#[tokio::test]
async fn the_legacy_egress_setting_updates_the_provider_assignment() {
    let provider = Arc::new(TestProvider::with_model("fake", "fake/a"));
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let (status, route) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/egress/routes",
        Some(&json!({"name": "Office", "proxy_url": "socks5h://127.0.0.1:1080"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{route}");
    let route_id = route["id"].as_str().expect("id").to_string();
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/assignments/fake",
        Some(&json!({"route": route_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The old Settings form still edits the provider egress; the assignment must follow.
    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/egress",
        Some(&json!({"fake": {"proxy_url": "socks5h://127.0.0.1:1090"}})),
    )
    .await;
    assert!(status.is_success(), "{value}");
    let (_, assignments) =
        admin_call(&harness, Method::GET, "/api/admin/egress/assignments", None).await;
    let row = assignments
        .as_array()
        .expect("assignments")
        .iter()
        .find(|row| row["provider"] == "fake")
        .expect("fake row");
    assert_eq!(row["route"], "setting:fake", "{assignments}");

    // Clearing it in the old form removes the assignment, so the provider goes direct.
    let (status, value) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/settings/egress",
        Some(&json!({"fake": {"proxy_url": null}})),
    )
    .await;
    assert!(status.is_success(), "{value}");
    let (_, assignments) =
        admin_call(&harness, Method::GET, "/api/admin/egress/assignments", None).await;
    let row = assignments
        .as_array()
        .expect("assignments")
        .iter()
        .find(|row| row["provider"] == "fake")
        .expect("fake row");
    assert_eq!(row["route"], "direct", "{assignments}");
    let (_, routes) = admin_call(&harness, Method::GET, "/api/admin/egress/routes", None).await;
    assert!(
        routes
            .as_array()
            .expect("routes")
            .iter()
            .all(|route| route["id"] != "setting:fake"),
        "the cleared route is gone: {routes}"
    );
}

#[tokio::test]
async fn a_route_edit_reaches_the_live_router_without_a_restart() {
    let provider = Arc::new(TestProvider::with_model("fake", "fake/a"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "one", 0, None)],
            ..Default::default()
        },
    )
    .await;
    let account_id = harness.store.list_accounts().expect("accounts")[0]
        .id
        .clone();
    let live_proxy = |harness: &Harness| harness.surface.router().account_proxy(&account_id);

    let (status, route) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/egress/routes",
        Some(&json!({"name": "Office", "proxy_url": "socks5h://127.0.0.1:1080"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{route}");
    let route_id = route["id"].as_str().expect("id").to_string();
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/assignments/fake",
        Some(&json!({"route": route_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        live_proxy(&harness).as_deref(),
        Some("socks5h://127.0.0.1:1080")
    );

    // Rotating the route URL must reach the live router, not only the store.
    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/egress/routes/{route_id}"),
        Some(&json!({"proxy_url": "socks5h://127.0.0.1:1090"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(
        live_proxy(&harness).as_deref(),
        Some("socks5h://127.0.0.1:1090"),
        "a route edit applies to the next request"
    );

    // Moving a use tunnel's local port rewrites its route; the router must follow.
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/tunnels/t1",
        Some(&json!({"enabled": true, "ssh_host": "bbserver", "local_port": 20194})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/assignments/fake",
        Some(&json!({"route": "tunnel:t1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        live_proxy(&harness).as_deref(),
        Some("socks5h://127.0.0.1:20194")
    );
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/tunnels/t1",
        Some(&json!({"enabled": true, "ssh_host": "bbserver", "local_port": 20195})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        live_proxy(&harness).as_deref(),
        Some("socks5h://127.0.0.1:20195"),
        "a moved tunnel port applies to the next request"
    );
}

#[tokio::test]
async fn patching_an_account_proxy_after_migration_changes_the_effective_egress() {
    let provider = Arc::new(TestProvider::with_model("fake", "fake/a"));
    let mut legacy = account("fake", "legacy", 0, None);
    legacy.proxy_url = Some("http://127.0.0.1:8080".to_string());
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![legacy],
            ..HarnessOptions::default()
        },
    )
    .await;
    harness.store.migrate_legacy_egress().expect("migrate");
    let account_id = harness.store.list_accounts().expect("accounts")[0]
        .id
        .0
        .clone();
    let effective = |harness: &Harness| {
        harness
            .store
            .load_accounts()
            .expect("accounts")
            .into_iter()
            .find(|row| row.id.0 == account_id)
            .expect("account")
            .proxy_url
    };
    assert_eq!(
        effective(&harness).as_deref(),
        Some("http://127.0.0.1:8080")
    );

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{account_id}"),
        Some(&json!({"proxy_url": "http://127.0.0.1:9090"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(
        effective(&harness).as_deref(),
        Some("http://127.0.0.1:9090"),
        "a patched proxy must beat the override the migration created"
    );

    let (status, value) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/accounts/{account_id}"),
        Some(&json!({"proxy_url": null})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(
        effective(&harness),
        None,
        "clearing the proxy also drops the migrated override"
    );
}

#[tokio::test]
async fn adding_an_account_verifies_through_the_assigned_route() {
    let provider = Arc::new(TestProvider::with_model("fake", "fake/a"));
    let harness = build_harness(
        Arc::clone(&provider),
        HarnessOptions {
            importers: vec![("fake".to_string(), Arc::new(EmailImporter))],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, route) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/egress/routes",
        Some(&json!({"name": "Office", "proxy_url": "socks5h://127.0.0.1:1080"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{route}");
    let route_id = route["id"].as_str().expect("id").to_string();
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/assignments/fake",
        Some(&json!({"route": route_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "fake", "name": "through-route", "secret": "sk-route"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    assert!(
        provider
            .verified_proxies()
            .contains(&Some("socks5h://127.0.0.1:1080".to_string())),
        "the credential is verified on the provider's assigned route: {:?}",
        provider.verified_proxies()
    );
}

#[tokio::test]
async fn a_tunnel_route_cannot_lose_its_url() {
    let provider = Arc::new(TestProvider::with_model("fake", "fake/a"));
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let (status, tunnel) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/egress/tunnels/t1",
        Some(&json!({"enabled": true, "ssh_host": "bbserver", "local_port": 20194})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tunnel}");
    let route_id = tunnel["route_id"].as_str().expect("route id");

    let (status, error) = admin_call(
        &harness,
        Method::PATCH,
        &format!("/api/admin/egress/routes/{route_id}"),
        Some(&json!({"proxy_url": null})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");

    let (_, routes) = admin_call(&harness, Method::GET, "/api/admin/egress/routes", None).await;
    let exposed = routes
        .as_array()
        .expect("routes")
        .iter()
        .find(|route| route["id"] == route_id)
        .expect("tunnel route");
    assert_eq!(exposed["kind"], "tunnel");
    assert!(
        exposed["proxy_url_hint"].is_string(),
        "the tunnel route keeps its URL: {exposed}"
    );
}

// --- public API through the tunnel (ONEBRIDGE_PUBLIC_API) ---------------------------------

fn error_code(body: &[u8]) -> String {
    let value: Value = serde_json::from_slice(body).unwrap();
    value["error"]["code"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// A request as `cloudflared` delivers it: from loopback, with the public Host and the
/// Cloudflare headers that carry the real client address.
fn via_tunnel(mut req: Request<Body>, client_ip: &str) -> Request<Body> {
    let headers = req.headers_mut();
    headers.insert(
        header::HOST,
        header::HeaderValue::from_static("onebridge.example.com"),
    );
    headers.insert(
        "cf-connecting-ip",
        header::HeaderValue::from_str(client_ip).unwrap(),
    );
    headers.insert(
        "cf-ray",
        header::HeaderValue::from_static("8f00000000000000-SIN"),
    );
    req
}

async fn public_api_harness(public_api: bool) -> Harness {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            public_api,
            ..HarnessOptions::default()
        },
    )
    .await;
    sweep(&harness).await;
    harness
}

#[tokio::test]
async fn without_the_public_api_flag_the_tunnel_does_not_reach_v1() {
    let harness = public_api_harness(false).await;
    for path in ["/v1/models", "/p/fake/v1/models"] {
        let req = via_tunnel(
            authorized(request(Method::GET, path), &harness.token),
            "198.51.100.7",
        );
        let (status, _, body) = call(&harness.router, req).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(error_code(&body), "not_found", "{path}");
    }
}

#[tokio::test]
async fn the_public_api_flag_opens_v1_to_the_tunnel_with_a_key_but_not_mcp() {
    let harness = public_api_harness(true).await;

    let req = via_tunnel(
        authorized(request(Method::GET, "/v1/models"), &harness.token),
        "198.51.100.7",
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        value["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "fake/model"),
        "{value}"
    );

    let req = via_tunnel(
        authorized(
            json_request(
                Method::POST,
                "/p/fake/v1/chat/completions",
                &chat_body("model", false, false),
            ),
            &harness.token,
        ),
        "198.51.100.7",
    );
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let req = via_tunnel(request(Method::GET, "/v1/models"), "198.51.100.7");
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error_code(&body), "invalid_api_key");

    // `/v1/media/{id}` is part of the public surface too: the route answers (this harness has
    // no media store), instead of pretending not to exist.
    let req = via_tunnel(
        authorized(request(Method::GET, "/v1/media/missing"), &harness.token),
        "198.51.100.7",
    );
    let (_, _, body) = call(&harness.router, req).await;
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_ne!(value["error"]["message"], "unknown route", "{value}");

    let mcp = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let req = via_tunnel(
        authorized(json_request(Method::POST, "/mcp", &mcp), &harness.token),
        "198.51.100.7",
    );
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "/mcp stays loopback-only");
}

#[tokio::test]
async fn wrong_keys_through_the_tunnel_lock_out_only_their_own_address() {
    let harness = public_api_harness(true).await;
    let attacker = "198.51.100.7";

    for attempt in 1..=5 {
        let req = via_tunnel(
            authorized(request(Method::GET, "/v1/models"), "ob-wrong-key"),
            attacker,
        );
        let (status, _, _) = call(&harness.router, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
    }

    // The sixth attempt from that address is refused before the key is looked at, even a
    // right one.
    let req = via_tunnel(
        authorized(request(Method::GET, "/v1/models"), &harness.token),
        attacker,
    );
    let (status, headers, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.contains_key(header::RETRY_AFTER));
    assert_eq!(error_code(&body), "rate_limited");

    // Another client behind the same tunnel, and loopback, keep working.
    let req = via_tunnel(
        authorized(request(Method::GET, "/v1/models"), &harness.token),
        "203.0.113.50",
    );
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
    let req = authorized(request(Method::GET, "/v1/models"), &harness.token);
    let (status, _, _) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_public_api_shows_its_public_endpoint_to_the_remote_dashboard() {
    for (public_api, expected) in [
        (false, "http://127.0.0.1:20140/v1"),
        (true, "https://onebridge.example.com/v1"),
    ] {
        let harness = public_api_harness(public_api).await;
        let req = via_tunnel(
            authorized(request(Method::GET, "/api/admin/capabilities"), ADMIN_KEY),
            "198.51.100.7",
        );
        let (status, _, body) = call(&harness.router, req).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["api_base"], expected, "public_api={public_api}");
    }

    // On the host itself the loopback address is still the one to use.
    let harness = public_api_harness(true).await;
    let (_, _, body) = call(
        &harness.router,
        request(Method::GET, "/api/admin/capabilities"),
    )
    .await;
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["api_base"], "http://127.0.0.1:20140/v1");
}

// --- per-key model access (spec key-model-access.md) ---------------------------------------

/// Polls the request log for a row with this error code (the writer batches for a second).
async fn wait_for_error_code(harness: &Harness, code: &str) -> Value {
    for _ in 0..50 {
        let (_, value) = admin_call(harness, Method::GET, "/api/admin/requests", None).await;
        if let Some(item) = value["items"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["error_code"] == code))
        {
            return item.clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no request row with error code {code}");
}

async fn post_as(harness: &Harness, path: &str, body: &Value) -> (StatusCode, String) {
    let req = authorized(json_request(Method::POST, path, body), &harness.token);
    let (status, _, bytes) = call(&harness.router, req).await;
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// A key limited to some models (9router's key allowlist) is refused every other model with
/// 403 before routing, on every entry point, and its model lists show only what it may call.
#[tokio::test]
async fn a_key_limited_to_some_models_cannot_call_or_list_the_others() {
    let provider = Arc::new(TestProvider::with_models("fake", &["model", "other"]));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            allowed_models: vec!["FAKE/Model".to_string()],
            ..HarnessOptions::default()
        },
    )
    .await;

    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = chat(&harness, chat_body("fake/other", false, false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("model_not_allowed"), "{body}");
    assert!(body.contains("fake/other"), "{body}");
    let refusal = wait_for_error_code(&harness, "model_not_allowed").await;
    assert_eq!(refusal["http_status"], 403, "{refusal}");
    assert_eq!(refusal["model"], "fake/other", "{refusal}");

    // A model that does not exist is refused the same way: a limited key learns nothing
    // about the catalog beyond its list.
    let (status, body) = chat(&harness, chat_body("fake/missing", false, false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // `/p/<provider>`: a bare id counts as `<provider>/<id>`.
    let (status, body) = post_as(
        &harness,
        "/p/fake/v1/chat/completions",
        &chat_body("model", false, false),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = post_as(
        &harness,
        "/p/fake/v1/chat/completions",
        &chat_body("other", false, false),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let responses = |model: &str| json!({"model": model, "input": "hi", "max_output_tokens": 16});
    let (status, body) = post_as(&harness, "/v1/responses", &responses("fake/other")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = post_as(&harness, "/v1/responses", &responses("fake/model")).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    sweep(&harness).await;
    assert_eq!(listed_ids(&harness, "/v1/models").await, vec!["fake/model"]);
    assert_eq!(
        listed_ids(&harness, "/p/fake/v1/models").await,
        vec!["model"]
    );
}

/// `*` spans `/`, a list of deny entries allows everything else, and a combo is matched by
/// its own name: allowing it allows the models it routes to.
#[tokio::test]
async fn wildcards_deny_entries_and_combos_follow_the_allowlist_rules() {
    let provider = Arc::new(TestProvider::with_models("fake", &["model", "other"]));
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            allowed_models: vec!["!fake/other".to_string()],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = chat(&harness, chat_body("fake/other", false, false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            allowed_models: vec!["*OTH*".to_string(), "combo:pair".to_string()],
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, combo) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/pair",
        Some(&json!({"mode": "fallback", "steps": ["fake/model"], "force": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{combo}");
    let (status, body) = chat(&harness, chat_body("fake/other", false, false)).await;
    assert_eq!(status, StatusCode::OK, "`*` spans the slash: {body}");
    let (status, body) = chat(&harness, chat_body("fake/model", false, false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = chat(&harness, chat_body("combo:pair", false, false)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the combo is allowed by name: {body}"
    );
    sweep(&harness).await;
    let mut listed = listed_ids(&harness, "/v1/models").await;
    listed.sort();
    assert_eq!(listed, vec!["combo:pair", "fake/other"]);
}

/// The admin API sets the list at creation and replaces it later; rotate keeps it; bad lists
/// are a 400 and an unknown key a 404.
#[tokio::test]
async fn admin_keys_carry_and_replace_the_model_list() {
    let provider = Arc::new(TestProvider::with_model("fake", "model"));
    let harness = build_harness(provider, HarnessOptions::default()).await;

    let (status, created) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/keys",
        Some(&json!({
            "name": "limited",
            "scopes": [{"kind": "pool"}],
            "allowed_models": [" fake/model ", "FAKE/MODEL", "gemini/*"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(
        created["key"]["allowed_models"],
        json!(["fake/model", "gemini/*"]),
        "trimmed, case-insensitive duplicates dropped"
    );
    let id = created["key"]["id"].as_str().unwrap().to_string();

    let path = format!("/api/admin/keys/{id}");
    let (status, patched) = admin_call(
        &harness,
        Method::PATCH,
        &path,
        Some(&json!({"allowed_models": ["!fake/model"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["allowed_models"], json!(["!fake/model"]));

    let (status, rotated) =
        admin_call(&harness, Method::POST, &format!("{path}/rotate"), None).await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    assert_eq!(rotated["key"]["allowed_models"], json!(["!fake/model"]));

    let (status, keys) = admin_call(&harness, Method::GET, "/api/admin/keys", None).await;
    assert_eq!(status, StatusCode::OK);
    let row = keys
        .as_array()
        .unwrap()
        .iter()
        .find(|key| key["id"] == id.as_str())
        .unwrap();
    assert_eq!(row["allowed_models"], json!(["!fake/model"]));

    let too_many: Vec<String> = (0..201).map(|n| format!("fake/m{n}")).collect();
    for bad in [
        json!([" "]),
        json!(["x".repeat(201)]),
        json!(too_many),
        json!("fake/model"),
    ] {
        let (status, body) = admin_call(
            &harness,
            Method::PATCH,
            &path,
            Some(&json!({"allowed_models": bad})),
        )
        .await;
        assert!(
            status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY,
            "{status} {body}"
        );
    }
    let (status, _) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/keys/key_missing",
        Some(&json!({"allowed_models": []})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Spec `key-model-access.md` §7: Gemini's `default_effort` setting shows `medium` until set,
/// takes `low`, `medium` or `high`, and refuses anything else without saving it.
#[tokio::test]
async fn gemini_default_effort_shows_medium_and_takes_only_known_levels() {
    let provider = Arc::new(TestProvider::with_model("gemini", "gemini-4-carbon"));
    let harness = build_harness(
        provider,
        HarnessOptions {
            accounts: vec![account("gemini", "a", 0, None)],
            ..HarnessOptions::default()
        },
    )
    .await;
    let effort = |providers: &Value| {
        providers
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "gemini")
            .map(|row| row["settings"]["default_effort"].clone())
            .unwrap()
    };
    let (_, providers) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
    assert_eq!(effort(&providers), json!("medium"), "{providers}");

    let (status, body) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/providers/gemini",
        Some(&json!({"settings": {"default_effort": "turbo"}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = admin_call(
        &harness,
        Method::PATCH,
        "/api/admin/providers/gemini",
        Some(&json!({"settings": {"default_effort": "high"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, providers) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
    assert_eq!(effort(&providers), json!("high"), "{providers}");
}

/// Owner request 2026-12-10 (move 9router's `hms` node with its four keys): an instance with
/// bearer auth may leave its own key empty, so each account calls the upstream with its own
/// key, as 9router's node with several connections did.
#[tokio::test]
async fn an_instance_without_its_own_key_calls_the_upstream_with_each_accounts_key() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(r#"{"data":[{"id":"seek-free"}]}"#, 0),
        Fixture::new("POST", "/v1/chat/completions", 200)
            .header("content-type", "application/json")
            .chunk(
                r#"{"id":"x","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            instance_factory: Some(Arc::new(RealFactory)),
            ..HarnessOptions::default()
        },
    )
    .await;
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers",
        Some(&json!({
            "id": "hms",
            "base_url": upstream.base_url(),
            "auth": "bearer",
            "model_source": "fetch",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "hms", "name": "seek 1", "secret": "key-one"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");

    let (status, _, body) = call(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/p/hms/v1/chat/completions",
                &chat_body("seek-free", false, false),
            ),
            &harness.token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let requests = upstream.requests();
    let auth: Vec<(&str, Option<&str>)> = requests
        .iter()
        .map(|r| {
            (
                r.path.as_str(),
                r.headers.get("authorization").map(String::as_str),
            )
        })
        .collect();
    assert!(
        auth.iter()
            .any(|(path, _)| path.ends_with("/chat/completions")),
        "{auth:?}"
    );
    assert!(
        auth.iter()
            .all(|(_, header)| *header == Some("Bearer key-one")),
        "every upstream call carries the account's key: {auth:?}"
    );

    // The dashboard form sends an empty key as "": that is no key, so the account's key is
    // still used instead of an empty Authorization header.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers",
        Some(&json!({
            "id": "hms2",
            "base_url": upstream.base_url(),
            "auth": "bearer",
            "secret": "",
            "model_source": "fetch",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "hms2", "name": "seek 2", "secret": "key-two"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let before = upstream.requests().len();
    let (status, _, body) = call(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/p/hms2/v1/chat/completions",
                &chat_body("seek-free", false, false),
            ),
            &harness.token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let later: Vec<Option<String>> = upstream.requests()[before..]
        .iter()
        .map(|r| r.headers.get("authorization").cloned())
        .collect();
    assert!(
        !later.is_empty() && later.iter().all(|h| h.as_deref() == Some("Bearer key-two")),
        "{later:?}"
    );
}

fn named_models(ids: &[&str]) -> Vec<Model> {
    ids.iter()
        .map(|id| Model {
            id: id.to_string(),
            display: Some(id.to_string()),
            context: Some(128_000),
            caps: Default::default(),
        })
        .collect()
}

fn catalog_polls(provider: &TestProvider) -> usize {
    provider
        .polls
        .lock()
        .unwrap()
        .iter()
        .filter(|(call, _)| *call == "models")
        .count()
}

/// Owner request 2026-12-10 ("seperti 9router yang auto update modelnya"): like 9router's
/// live catalog, a model list asked for once a provider's catalog is older than the live TTL
/// answers at once and refreshes that catalog once in the background, so a model the
/// upstream adds shows up without waiting for the two-hour sync.
#[tokio::test]
async fn a_model_list_refreshes_a_stale_catalog_once_in_the_background() {
    let provider = Arc::new(TestProvider::with_models("fake", &["alpha"]));
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![account("fake", "a", 0, None)],
            // bbserver lists every servable model (`stable` would hide one with no traffic).
            settings: vec![("model-listing", json!({"mode": "all"}))],
            live_catalog_ttl: Duration::from_millis(300),
            ..HarnessOptions::default()
        },
    )
    .await;
    // The startup sweep proves and lists the first catalog.
    sweep(&harness).await;
    *provider.next_models.lock().unwrap() = Some(named_models(&["alpha", "beta"]));
    let before = catalog_polls(&provider);

    // A fresh catalog is served as it is: no upstream call.
    let ids = listed_ids(&harness, "/v1/models").await;
    assert!(ids.iter().any(|id| id.ends_with("alpha")), "{ids:?}");
    assert!(!ids.iter().any(|id| id.ends_with("beta")), "{ids:?}");
    assert_eq!(catalog_polls(&provider), before);

    tokio::time::sleep(Duration::from_millis(400)).await;
    // Several clients ask at once: one refresh, not one per request.
    for _ in 0..5 {
        listed_ids(&harness, "/v1/models").await;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let ids = listed_ids(&harness, "/p/fake/v1/models").await;
        if ids.iter().any(|id| id.ends_with("beta")) {
            break;
        }
        assert!(Instant::now() < deadline, "beta never appeared: {ids:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(catalog_polls(&provider), before + 1);
}

/// A Google account's catalog call can be linked to the account and spends it, so Gemini and
/// Antigravity keep the two-hour sync and a model list never refreshes them.
#[tokio::test]
async fn a_model_list_never_refreshes_a_google_account_catalog() {
    let provider = Arc::new(TestProvider::with_models("gemini", &["alpha"]));
    let harness = build_harness(
        provider.clone(),
        HarnessOptions {
            accounts: vec![account("gemini", "a", 0, None)],
            live_catalog_ttl: Duration::from_millis(50),
            ..HarnessOptions::default()
        },
    )
    .await;
    *provider.next_models.lock().unwrap() = Some(named_models(&["alpha", "beta"]));
    let before = catalog_polls(&provider);
    tokio::time::sleep(Duration::from_millis(100)).await;
    listed_ids(&harness, "/v1/models").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(catalog_polls(&provider), before);
}

/// Spec `provider-merge.md` §3: an upstream that was one provider per key becomes one
/// provider with one account per key, while every old model name keeps routing.
#[tokio::test]
async fn merging_custom_providers_keeps_old_names_keys_and_routing() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(r#"{"data":[{"id":"seek-free"}]}"#, 0),
        Fixture::new("POST", "/v1/chat/completions", 200)
            .header("content-type", "application/json")
            .chunk(
                r#"{"id":"x","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            instance_factory: Some(Arc::new(RealFactory)),
            ..HarnessOptions::default()
        },
    )
    .await;
    let source_ids = ["fp1", "fp2", "fp3", "fp4"];
    for (index, id) in source_ids.iter().enumerate() {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/providers",
            Some(&json!({
                "id": id,
                "display": format!("pengujilabs{index}@gmail.com"),
                "base_url": upstream.base_url(),
                "auth": "bearer",
                "secret": format!("key-{index}"),
                "model_source": "static",
                "models": ["seek-free"],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        assert_eq!(value["base_url"], json!(upstream.base_url()), "{value}");
    }
    sweep(&harness).await;

    // A provider of its own at the same URL: its id is taken, so a merge cannot use it.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers",
        Some(&json!({
            "id": "solo",
            "base_url": upstream.base_url(),
            "auth": "bearer",
            "model_source": "static",
            "models": ["seek-free"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");

    // An account already under a source moves to the target with it.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "fp3", "name": "extra", "secret": "extra-key"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");

    // References that name a source: a key, a combo and an auto profile.
    let (status, created) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/keys",
        Some(&json!({
            "name": "limited",
            "scopes": [{"kind": "pool"}],
            "allowed_models": ["fp1/*"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let limited = created["token"].as_str().unwrap().to_string();
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/fast",
        Some(&json!({"mode": "fallback", "steps": ["fp2/seek-free"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, profile) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/auto-profiles/auto%2Fmerged",
        Some(&json!({"allow_providers": ["fp3"], "weights": {"success": 1.0}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{profile}");

    // Errors: one source, a different URL, and an id another provider owns.
    let (status, error) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&json!({"id": "fpall", "sources": ["fp1"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers",
        Some(&json!({
            "id": "elsewhere",
            "base_url": "http://127.0.0.1:1",
            "auth": "bearer",
            "model_source": "static",
            "models": ["seek-free"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let (status, error) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&json!({"id": "fpall", "sources": ["fp1", "elsewhere"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    let (status, error) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&json!({"id": "solo", "sources": ["fp1", "fp2"]})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");

    let merge_body = json!({
        "id": "fpall",
        "display": "freepi",
        "sources": ["fp1", "fp2", "fp3", "fp4"],
        "dry_run": true,
    });
    let (status, preview) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&merge_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["id"], "fpall");
    assert_eq!(preview["display"], "freepi");
    assert_eq!(preview["base_url"], json!(upstream.base_url()));
    assert_eq!(
        preview["accounts"],
        json!([
            {"label": "pengujilabs0@gmail.com", "from": "fp1"},
            {"label": "pengujilabs1@gmail.com", "from": "fp2"},
            {"label": "pengujilabs2@gmail.com", "from": "fp3"},
            {"label": "extra", "from": "fp3"},
            {"label": "pengujilabs3@gmail.com", "from": "fp4"},
        ]),
        "{preview}"
    );
    assert_eq!(
        preview["aliases"],
        json!([
            {"from": "fp1", "to": "fpall"},
            {"from": "fp2", "to": "fpall"},
            {"from": "fp3", "to": "fpall"},
            {"from": "fp4", "to": "fpall"},
        ]),
        "{preview}"
    );
    assert_eq!(
        preview["rewritten"],
        json!({"keys": 1, "combos": 1, "auto_profiles": 1, "aliases": 0}),
        "{preview}"
    );
    // A dry run writes nothing.
    let (_, providers) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
    let rows = providers.as_array().unwrap();
    assert!(rows.iter().any(|row| row["id"] == "fp1"), "{providers}");
    assert!(rows.iter().all(|row| row["id"] != "fpall"), "{providers}");

    let mut real = merge_body.clone();
    real["dry_run"] = json!(false);
    let (status, merged) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&real),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    assert_eq!(merged, preview, "the real merge answers what it previewed");
    let (_, providers) = admin_call(&harness, Method::GET, "/api/admin/providers", None).await;
    let rows = providers.as_array().unwrap();
    let target = rows
        .iter()
        .find(|row| row["id"] == "fpall")
        .unwrap_or_else(|| panic!("the target is listed: {providers}"));
    assert_eq!(target["display"], "freepi");
    assert_eq!(target["kind"], "openai-compat");
    assert_eq!(target["base_url"], json!(upstream.base_url()));
    for id in source_ids {
        assert!(
            rows.iter().all(|row| row["id"] != id),
            "{id} is gone: {providers}"
        );
    }
    assert!(
        rows.iter()
            .filter(|row| row["kind"] != "openai-compat")
            .all(|row| row["base_url"].is_null()),
        "built-ins answer base_url null: {providers}"
    );

    let (_, accounts) = admin_call(&harness, Method::GET, "/api/admin/accounts", None).await;
    let under: Vec<&Value> = accounts
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["provider"] == "fpall")
        .collect();
    assert_eq!(under.len(), 5, "{accounts}");

    // The rewritten references.
    let (_, keys) = admin_call(&harness, Method::GET, "/api/admin/keys", None).await;
    let key = keys
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "limited")
        .unwrap_or_else(|| panic!("{keys}"));
    assert_eq!(key["allowed_models"], json!(["fpall/*"]), "{key}");
    let (_, combos) = admin_call(&harness, Method::GET, "/api/admin/combos", None).await;
    let fast = combos
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "fast")
        .unwrap_or_else(|| panic!("{combos}"));
    assert_eq!(fast["steps"][0]["model"], "fpall/seek-free", "{fast}");
    let (_, profiles) = admin_call(&harness, Method::GET, "/api/admin/auto-profiles", None).await;
    let profile = profiles
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "auto/merged")
        .unwrap_or_else(|| panic!("{profiles}"));
    assert_eq!(profile["allow_providers"], json!(["fpall"]), "{profile}");

    // `<source>/<model>` still routes, through the prefix alias.
    sweep(&harness).await;
    let (status, _, body) = call(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/v1/chat/completions",
                &chat_body("fp1/seek-free", false, false),
            ),
            &harness.token,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    // A key limited to `<source>/*` now lists and calls `<id>/*`.
    let listed = listed_ids_with(&harness, "/v1/models", &limited).await;
    assert!(
        listed.contains(&"fpall/seek-free".to_string()),
        "{listed:?}"
    );
    let (status, _, body) = call(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/v1/chat/completions",
                &chat_body("fpall/seek-free", false, false),
            ),
            &limited,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    // Every upstream call carries one of the moved account keys, never an instance key.
    let auth: Vec<String> = upstream
        .requests()
        .iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .filter_map(|request| request.headers.get("authorization").cloned())
        .collect();
    assert!(!auth.is_empty(), "no upstream call was made");
    let keys = [
        "Bearer key-0",
        "Bearer key-1",
        "Bearer key-2",
        "Bearer key-3",
        "Bearer extra-key",
    ];
    assert!(
        auth.iter().all(|header| keys.contains(&header.as_str())),
        "{auth:?}"
    );
}

async fn listed_ids_with(harness: &Harness, path: &str, token: &str) -> Vec<String> {
    let req = authorized(request(Method::GET, path), token);
    let (status, _, body) = call(&harness.router, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    value["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_string())
        .collect()
}

/// Review fix 1: access matching is case-insensitive and reads `!`/`-` as deny, so a merge
/// must rewrite those entries too, and the dry run must say the deny now covers every key.
#[tokio::test]
async fn merging_rewrites_deny_entries_case_insensitively_and_warns() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(r#"{"data":[{"id":"seek-free"}]}"#, 0),
        Fixture::new("POST", "/v1/chat/completions", 200)
            .header("content-type", "application/json")
            .chunk(
                r#"{"id":"x","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            instance_factory: Some(Arc::new(RealFactory)),
            ..HarnessOptions::default()
        },
    )
    .await;
    for (index, id) in ["fp1", "fp2"].iter().enumerate() {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/providers",
            Some(&json!({
                "id": id,
                "base_url": upstream.base_url(),
                "auth": "bearer",
                "secret": format!("key-{index}"),
                "model_source": "static",
                "models": ["seek-free"],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }
    let (status, created) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/keys",
        Some(&json!({
            "name": "deny",
            "scopes": [{"kind": "pool"}],
            "allowed_models": ["*", "!FP2/*"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let token = created["token"].as_str().unwrap().to_string();

    let body = json!({"id": "fpall", "sources": ["fp1", "fp2"], "dry_run": true});
    let (status, preview) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["rewritten"]["keys"], 1, "{preview}");
    let warnings = preview["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|warning| {
            let text = warning.as_str().unwrap_or("");
            text.contains("!FP2/*") && text.contains("!fpall/*") && text.contains("denied")
        }),
        "{preview}"
    );
    // The preview changes nothing, not even the key list it counted.
    let (_, keys) = admin_call(&harness, Method::GET, "/api/admin/keys", None).await;
    let key = keys
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "deny")
        .unwrap();
    assert_eq!(key["allowed_models"], json!(["*", "!FP2/*"]), "{key}");

    let mut real = body.clone();
    real["dry_run"] = json!(false);
    let (status, merged) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&real),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    assert_eq!(merged["warnings"], preview["warnings"]);
    let (_, keys) = admin_call(&harness, Method::GET, "/api/admin/keys", None).await;
    let key = keys
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "deny")
        .unwrap();
    assert_eq!(key["allowed_models"], json!(["*", "!fpall/*"]), "{key}");

    sweep(&harness).await;
    let (status, _, payload) = call(
        &harness.router,
        authorized(
            json_request(
                Method::POST,
                "/v1/chat/completions",
                &chat_body("fpall/seek-free", false, false),
            ),
            &token,
        ),
    )
    .await;
    let payload = String::from_utf8_lossy(&payload);
    assert_eq!(status, StatusCode::FORBIDDEN, "{payload}");
    assert!(payload.contains("model_not_allowed"), "{payload}");
}

/// Review fix 4: when the target is one of the sources, its own accounts keep their names.
#[tokio::test]
async fn merging_into_a_source_keeps_its_account_names() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(r#"{"data":[{"id":"seek-free"}]}"#, 0),
    ])
    .await
    .unwrap();
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            instance_factory: Some(Arc::new(RealFactory)),
            ..HarnessOptions::default()
        },
    )
    .await;
    for (id, display, secret) in [("fp1", "first", "key-0"), ("fp2", "second", "key-1")] {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/providers",
            Some(&json!({
                "id": id,
                "display": display,
                "base_url": upstream.base_url(),
                "auth": "bearer",
                "secret": secret,
                "model_source": "static",
                "models": ["seek-free"],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "fp1", "name": "main", "secret": "main-key"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");

    let (status, merged) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&json!({"id": "fp1", "sources": ["fp1", "fp2"], "display": "first"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    let (_, accounts) = admin_call(&harness, Method::GET, "/api/admin/accounts", None).await;
    let names: Vec<&str> = accounts
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["provider"] == "fp1")
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert!(names.contains(&"main"), "{names:?}");
    assert!(!names.contains(&"main 2"), "{names:?}");
}

/// Review fix 5: an alias that pointed at a source follows the target, and the answer counts it.
#[tokio::test]
async fn merging_retargets_aliases_that_point_at_a_source() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(r#"{"data":[{"id":"seek-free"}]}"#, 0),
    ])
    .await
    .unwrap();
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            instance_factory: Some(Arc::new(RealFactory)),
            ..HarnessOptions::default()
        },
    )
    .await;
    for id in ["fp1", "fp2"] {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/providers",
            Some(&json!({
                "id": id,
                "base_url": upstream.base_url(),
                "auth": "bearer",
                "model_source": "static",
                "models": ["seek-free"],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }
    for body in [
        json!({"kind": "prefix", "from": "old", "to": "fp1"}),
        json!({"kind": "model", "from": "foo", "to": "fp2/seek-free"}),
    ] {
        let (status, value) =
            admin_call(&harness, Method::POST, "/api/admin/aliases", Some(&body)).await;
        assert!(status.is_success(), "{value}");
    }

    let body = json!({"id": "fpall", "sources": ["fp1", "fp2"], "dry_run": true});
    let (status, preview) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["rewritten"]["aliases"], 2, "{preview}");

    let mut real = body.clone();
    real["dry_run"] = json!(false);
    let (status, merged) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&real),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    let (_, aliases) = admin_call(&harness, Method::GET, "/api/admin/aliases", None).await;
    let rows = aliases.as_array().unwrap();
    let old = rows
        .iter()
        .find(|row| row["from"] == "old")
        .unwrap_or_else(|| panic!("{aliases}"));
    assert_eq!(old["to"], "fpall", "{old}");
    let foo = rows
        .iter()
        .find(|row| row["from"] == "foo")
        .unwrap_or_else(|| panic!("{aliases}"));
    assert_eq!(foo["to"], "fpall/seek-free", "{foo}");
}

/// Review fixes 2: when the target is one of the sources, its own accounts neither move nor
/// get created, and references that already name the target are not counted as rewrites.
#[tokio::test]
async fn merging_into_a_source_counts_only_real_changes() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(r#"{"data":[{"id":"seek-free"}]}"#, 0),
    ])
    .await
    .unwrap();
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            instance_factory: Some(Arc::new(RealFactory)),
            ..HarnessOptions::default()
        },
    )
    .await;
    for (id, display, secret) in [("fp1", "first", "key-0"), ("fp2", "second", "key-1")] {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/providers",
            Some(&json!({
                "id": id,
                "display": display,
                "base_url": upstream.base_url(),
                "auth": "bearer",
                "secret": secret,
                "model_source": "static",
                "models": ["seek-free"],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }
    // The target already holds an account, and an alias already points at it.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/accounts",
        Some(&json!({"provider": "fp1", "name": "main", "secret": "main-key"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    for (from, to) in [("old", "fp1"), ("legacy", "fp2")] {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/aliases",
            Some(&json!({"kind": "prefix", "from": from, "to": to})),
        )
        .await;
        assert!(status.is_success(), "{value}");
    }
    // Rows that name only the target must not count either.
    for body in
        [json!({"name": "target-only", "scopes": [{"kind": "pool"}], "allowed_models": ["fp1/*"]})]
    {
        let (status, value) =
            admin_call(&harness, Method::POST, "/api/admin/keys", Some(&body)).await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/solo",
        Some(&json!({"mode": "fallback", "steps": ["fp1/seek-free"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, profile) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/auto-profiles/auto%2Ftarget",
        Some(&json!({"allow_providers": ["fp1"], "weights": {"success": 1.0}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{profile}");

    // References that name both sources: only the fp2 half is a real rewrite.
    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/keys",
        Some(&json!(
            {
            "name": "both",
            "scopes": [{"kind": "pool"}],
            "allowed_models": ["fp1/*", "fp2/*"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    let (status, _) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/combos/fast",
        Some(&json!({
            "mode": "fallback",
            "steps": ["fp1/seek-free", "fp2/seek-free"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, profile) = admin_call(
        &harness,
        Method::PUT,
        "/api/admin/auto-profiles/auto%2Fmerged",
        Some(&json!({"allow_providers": ["fp1", "fp2"], "weights": {"success": 1.0}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{profile}");

    let body = json!({"id": "fp1", "sources": ["fp1", "fp2"], "dry_run": true});
    let (status, preview) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(
        preview["accounts"],
        json!([
            {"label": "first", "from": "fp1"},
            {"label": "second", "from": "fp2"},
        ]),
        "the target's own account is neither created nor moved: {preview}"
    );
    assert_eq!(
        preview["rewritten"],
        json!({"keys": 1, "combos": 1, "auto_profiles": 1, "aliases": 1}),
        "only fp2's half changes: {preview}"
    );

    let mut real = body.clone();
    real["dry_run"] = json!(false);
    let (status, merged) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&real),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    assert_eq!(merged, preview);
    let (_, accounts) = admin_call(&harness, Method::GET, "/api/admin/accounts", None).await;
    let under: Vec<&Value> = accounts
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["provider"] == "fp1")
        .collect();
    assert_eq!(under.len(), 3, "{accounts}");
    assert!(
        under.iter().any(|row| row["name"] == "main"),
        "the target's account is untouched: {accounts}"
    );
    let (_, aliases) = admin_call(&harness, Method::GET, "/api/admin/aliases", None).await;
    let rows = aliases.as_array().unwrap();
    let old = rows
        .iter()
        .find(|row| row["from"] == "old")
        .unwrap_or_else(|| panic!("{aliases}"));
    assert_eq!(
        old["to"], "fp1",
        "an alias already at the target is untouched: {old}"
    );
    let legacy = rows
        .iter()
        .find(|row| row["from"] == "legacy")
        .unwrap_or_else(|| panic!("{aliases}"));
    assert_eq!(legacy["to"], "fp1", "{legacy}");
}

/// Owner report 2026-12-10 (screenshot of the Models tabs `fp1 1 … fp5 1` after merging fp1–fp5):
/// a provider that a merge or a delete removed must leave no catalog rows behind.
#[tokio::test]
async fn merged_and_deleted_providers_leave_no_catalog_rows() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(r#"{"data":[{"id":"seek-free"}]}"#, 0),
    ])
    .await
    .unwrap();
    let harness = build_harness(
        Arc::new(TestProvider::with_model("fake", "model")),
        HarnessOptions {
            instance_factory: Some(Arc::new(RealFactory)),
            ..HarnessOptions::default()
        },
    )
    .await;
    for (id, secret) in [("fp1", "key-0"), ("fp2", "key-1"), ("solo", "key-2")] {
        let (status, value) = admin_call(
            &harness,
            Method::POST,
            "/api/admin/providers",
            Some(&json!({
                "id": id,
                "base_url": upstream.base_url(),
                "auth": "bearer",
                "secret": secret,
                "model_source": "static",
                "models": ["seek-free"],
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }
    let catalog_providers = |value: &Value| -> Vec<String> {
        let mut out: Vec<String> = value
            .as_array()
            .expect("models array")
            .iter()
            .filter_map(|row| row["provider"].as_str().map(str::to_string))
            .filter(|provider| provider != "fake")
            .collect();
        out.sort();
        out.dedup();
        out
    };
    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/models", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(catalog_providers(&value), ["fp1", "fp2", "solo"]);

    let (status, value) = admin_call(
        &harness,
        Method::POST,
        "/api/admin/providers/merge",
        Some(&json!({"id": "seek", "sources": ["fp1", "fp2"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/models", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        catalog_providers(&value),
        ["seek", "solo"],
        "after the merge"
    );

    let (status, value) =
        admin_call(&harness, Method::DELETE, "/api/admin/providers/solo", None).await;
    assert!(status.is_success(), "{value}");
    let (status, value) = admin_call(&harness, Method::GET, "/api/admin/models", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(catalog_providers(&value), ["seek"], "after the delete");
}
