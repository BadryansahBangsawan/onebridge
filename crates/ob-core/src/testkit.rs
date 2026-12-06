//! Provider test kit (feature `testkit`): a contract suite every provider must pass, and a
//! fake upstream that replays recorded traffic.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fmt::Display,
    future::Future,
    io,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use futures::{Stream, StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    net::TcpListener,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, Sleep, sleep},
};

use crate::{
    account::{Account, Quota},
    chat::{ChatEvent, ChatRequest, FinishReason, Message, Role},
    error::{ChatError, Kind},
    model::Model,
    provider::{EventStream, Provider},
};

// ---------------------------------------------------------------------------------------------
// Fake upstream
// ---------------------------------------------------------------------------------------------

/// One scripted upstream exchange, in the record-mode shape of PRD §5.14.
///
/// `headers` only lists the request headers that must match; auth and timestamp headers are
/// simply left out. `body` is either an exact string or a JSON object whose keys must match.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fixture {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<Value>,
    pub status: u16,
    #[serde(default)]
    pub response_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub chunks: Vec<Chunk>,
    /// Delay before the response headers (header-timeout tests).
    #[serde(default)]
    pub header_delay_ms: u64,
    /// Keep the body open after its chunks (stall tests).
    #[serde(default)]
    pub stall: bool,
    /// End the body with a transport error instead of a clean close (reset tests).
    #[serde(default)]
    pub reset: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Chunk {
    pub data: String,
    #[serde(default)]
    pub delay_ms: u64,
}

impl Fixture {
    pub fn new(method: impl Into<String>, path: impl Into<String>, status: u16) -> Self {
        Self {
            method: method.into(),
            path: path.into(),
            headers: BTreeMap::new(),
            body: None,
            status,
            response_headers: BTreeMap::new(),
            chunks: Vec::new(),
            header_delay_ms: 0,
            stall: false,
            reset: false,
        }
    }

    pub fn request_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    pub fn request_body(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.response_headers.insert(name.into(), value.into());
        self
    }

    pub fn chunk(mut self, data: impl Into<String>, delay_ms: u64) -> Self {
        self.chunks.push(Chunk {
            data: data.into(),
            delay_ms,
        });
        self
    }

    pub fn header_delay(mut self, delay_ms: u64) -> Self {
        self.header_delay_ms = delay_ms;
        self
    }

    pub fn stall(mut self) -> Self {
        self.stall = true;
        self
    }

    pub fn reset(mut self) -> Self {
        self.reset = true;
        self
    }
}

/// A request the fake upstream received. Header names are lowercase.
#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

struct FixtureSlot {
    fixture: Fixture,
    used: bool,
}

#[derive(Default)]
struct UpstreamState {
    fixtures: Vec<FixtureSlot>,
    requests: Vec<RecordedRequest>,
    /// Responses whose body is still open. A stalled body disappears from here when the
    /// client closes the connection, which is how the contract proves cancellation.
    open_bodies: HashMap<u64, ()>,
    next_body: u64,
}

/// An axum server on `127.0.0.1:0` that replays fixtures and records what it received.
pub struct FakeUpstream {
    base_url: String,
    state: Arc<Mutex<UpstreamState>>,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl FakeUpstream {
    pub async fn start(fixtures: Vec<Fixture>) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let state = Arc::new(Mutex::new(UpstreamState {
            fixtures: fixtures
                .into_iter()
                .map(|fixture| FixtureSlot {
                    fixture,
                    used: false,
                })
                .collect(),
            ..UpstreamState::default()
        }));
        let app = Router::new()
            .fallback(handle)
            .with_state(Arc::clone(&state));
        let (shutdown, wait) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = wait.await;
                })
                .await;
        });
        Ok(Self {
            base_url: format!("http://{address}"),
            state,
            shutdown: Some(shutdown),
            task,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        lock(&self.state).requests.clone()
    }

    /// Waits until at least one request has arrived and returns the last one.
    pub async fn wait_for_request(&self, timeout: Duration) -> Result<RecordedRequest, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(request) = lock(&self.state).requests.last().cloned() {
                return Ok(request);
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "no request reached the fake upstream within {}ms",
                    timeout.as_millis()
                ));
            }
            sleep(Duration::from_millis(5)).await;
        }
    }

    /// Waits until every response body the fake still holds has been dropped by its client.
    pub async fn wait_closed(&self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            if lock(&self.state).open_bodies.is_empty() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "upstream connection stayed open for more than {}ms after the client dropped it",
                    timeout.as_millis()
                ));
            }
            sleep(Duration::from_millis(5)).await;
        }
    }
}

impl Drop for FakeUpstream {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        self.task.abort();
    }
}

async fn handle(State(state): State<Arc<Mutex<UpstreamState>>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = match axum::body::to_bytes(body, 8 * 1024 * 1024).await {
        Ok(body) => body.to_vec(),
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("bad request body: {error}"),
            )
                .into_response();
        }
    };
    let method = parts.method.as_str().to_string();
    let path = parts
        .uri
        .path_and_query()
        .map(|path| path.as_str())
        .unwrap_or_else(|| parts.uri.path())
        .to_string();
    let headers: BTreeMap<String, String> = parts
        .headers
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_string(),
                value
                    .to_str()
                    .map(str::to_string)
                    .unwrap_or_else(|_| String::from_utf8_lossy(value.as_bytes()).into_owned()),
            )
        })
        .collect();

    let fixture = {
        let mut state = lock(&state);
        state.requests.push(RecordedRequest {
            method: method.clone(),
            path: path.clone(),
            headers: headers.clone(),
            body: body.clone(),
        });
        match select_fixture(&mut state.fixtures, &method, &path, &headers, &body) {
            Some(fixture) => fixture,
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    format!("fake upstream: no fixture for {method} {path}"),
                )
                    .into_response();
            }
        }
    };

    if fixture.header_delay_ms > 0 {
        sleep(Duration::from_millis(fixture.header_delay_ms)).await;
    }
    build_response(&state, fixture)
}

fn select_fixture(
    fixtures: &mut [FixtureSlot],
    method: &str,
    path: &str,
    headers: &BTreeMap<String, String>,
    body: &[u8],
) -> Option<Fixture> {
    let mut chosen = None;
    for (index, slot) in fixtures.iter().enumerate() {
        if !slot.fixture.method.eq_ignore_ascii_case(method)
            || slot.fixture.path != path
            || !headers_match(&slot.fixture.headers, headers)
            || !body_match(slot.fixture.body.as_ref(), body)
        {
            continue;
        }
        if !slot.used {
            chosen = Some(index);
            break;
        }
        if chosen.is_none() {
            chosen = Some(index);
        }
    }
    let index = chosen?;
    fixtures[index].used = true;
    Some(fixtures[index].fixture.clone())
}

fn headers_match(expected: &BTreeMap<String, String>, actual: &BTreeMap<String, String>) -> bool {
    expected.iter().all(|(name, value)| {
        actual.iter().any(|(actual_name, actual_value)| {
            actual_name.eq_ignore_ascii_case(name) && actual_value == value
        })
    })
}

fn body_match(expected: Option<&Value>, body: &[u8]) -> bool {
    match expected {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => body == text.as_bytes(),
        Some(expected) => match serde_json::from_slice::<Value>(body) {
            Ok(actual) => json_contains(&actual, expected),
            Err(_) => false,
        },
    }
}

/// Every key in `expected` must exist in `actual` with an equal (or, for objects, contained)
/// value. Extra request keys such as `stream` or a timestamp do not fail the match.
fn json_contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected.iter().all(|(key, value)| {
            actual
                .get(key)
                .is_some_and(|found| json_contains(found, value))
        }),
        _ => actual == expected,
    }
}

fn build_response(state: &Arc<Mutex<UpstreamState>>, fixture: Fixture) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(fixture.status).unwrap_or(StatusCode::BAD_GATEWAY));
    for (name, value) in &fixture.response_headers {
        builder = builder.header(name, value);
    }
    let body = if fixture.reset {
        Body::from_stream(stream::once(async {
            Err::<Bytes, io::Error>(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "fake upstream reset",
            ))
        }))
    } else if !fixture.chunks.is_empty() || fixture.stall {
        let body_state = Arc::clone(state);
        let id = {
            let mut state = lock(state);
            let id = state.next_body;
            state.next_body += 1;
            state.open_bodies.insert(id, ());
            id
        };
        Body::from_stream(ScriptedBody {
            chunks: fixture.chunks.into(),
            stall: fixture.stall,
            state: body_state,
            id,
            timer: None,
            stalled_out: false,
        })
    } else {
        Body::empty()
    };
    match builder.body(body) {
        Ok(response) => response,
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "fake upstream: invalid response headers",
        )
            .into_response(),
    }
}

struct ScriptedBody {
    chunks: VecDeque<Chunk>,
    stall: bool,
    state: Arc<Mutex<UpstreamState>>,
    id: u64,
    timer: Option<Pin<Box<Sleep>>>,
    stalled_out: bool,
}

impl Stream for ScriptedBody {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.stalled_out {
            return Poll::Pending;
        }
        if let Some(delay) = this.chunks.front().map(|chunk| chunk.delay_ms) {
            if delay > 0 {
                if this.timer.is_none() {
                    this.timer = Some(Box::pin(sleep(Duration::from_millis(delay))));
                }
                let ready = match this.timer.as_mut() {
                    Some(timer) => timer.as_mut().poll(cx).is_ready(),
                    None => true,
                };
                if !ready {
                    return Poll::Pending;
                }
                this.timer = None;
            }
            if let Some(chunk) = this.chunks.pop_front() {
                return Poll::Ready(Some(Ok(Bytes::from(chunk.data))));
            }
        }
        if this.stall {
            this.stalled_out = true;
            return Poll::Pending;
        }
        Poll::Ready(None)
    }
}

impl Drop for ScriptedBody {
    fn drop(&mut self) {
        lock(&self.state).open_bodies.remove(&self.id);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------------------------
// Contract
// ---------------------------------------------------------------------------------------------

/// Something that can observe the upstream side of a request. [`FakeUpstream`] and
/// [`FakeProvider`] implement it; a provider test supplies its own fake.
#[async_trait]
pub trait CancelProbe: Send + Sync {
    /// Resolves once the provider has issued the upstream request.
    async fn wait_request(&self, timeout: Duration) -> Result<(), String>;
    /// Resolves once the upstream side has observed the client going away.
    async fn wait_closed(&self, timeout: Duration) -> Result<(), String>;
}

#[async_trait]
impl CancelProbe for FakeUpstream {
    async fn wait_request(&self, timeout: Duration) -> Result<(), String> {
        self.wait_for_request(timeout).await.map(|_| ())
    }

    async fn wait_closed(&self, timeout: Duration) -> Result<(), String> {
        FakeUpstream::wait_closed(self, timeout).await
    }
}

/// What a contract case expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expectation {
    /// A normal answer that follows the event-order rules.
    Stream,
    /// `chat` or its stream fails with this [`Kind`].
    Error(Kind),
    /// Dropping the stream closes the upstream request. Needs a [`CancelProbe`].
    DropClosesUpstream,
}

/// One scripted check. Provider tests supply the request that reaches their recorded fixture.
#[derive(Clone, Debug)]
pub struct ContractCase {
    pub name: String,
    pub request: ChatRequest,
    pub expect: Expectation,
}

impl ContractCase {
    pub fn stream(name: impl Into<String>, request: ChatRequest) -> Self {
        Self {
            name: name.into(),
            request,
            expect: Expectation::Stream,
        }
    }

    pub fn error(name: impl Into<String>, request: ChatRequest, kind: Kind) -> Self {
        Self {
            name: name.into(),
            request,
            expect: Expectation::Error(kind),
        }
    }

    pub fn drop_closes_upstream(name: impl Into<String>, request: ChatRequest) -> Self {
        Self {
            name: name.into(),
            request,
            expect: Expectation::DropClosesUpstream,
        }
    }
}

/// The cases a provider test runs, plus the probe used by cancellation cases.
pub struct ContractSuite {
    pub cases: Vec<ContractCase>,
    pub cancel_probe: Option<Arc<dyn CancelProbe>>,
    /// The PRD allows one second; tests with a slow fake may lower it.
    pub cancel_timeout: Duration,
}

impl Default for ContractSuite {
    fn default() -> Self {
        Self {
            cases: vec![ContractCase::stream(
                "normal answer",
                contract_request("contract"),
            )],
            cancel_probe: None,
            cancel_timeout: Duration::from_secs(1),
        }
    }
}

impl ContractSuite {
    pub fn new() -> Self {
        Self {
            cases: Vec::new(),
            cancel_probe: None,
            cancel_timeout: Duration::from_secs(1),
        }
    }

    pub fn with_case(mut self, case: ContractCase) -> Self {
        self.cases.push(case);
        self
    }

    pub fn with_cancel_probe(mut self, probe: Arc<dyn CancelProbe>) -> Self {
        self.cancel_probe = Some(probe);
        self
    }

    pub fn with_cancel_timeout(mut self, timeout: Duration) -> Self {
        self.cancel_timeout = timeout;
        self
    }
}

/// A minimal request for the contract cases. A provider test maps this model to its fixture.
pub fn contract_request(model: impl Into<String>) -> ChatRequest {
    ChatRequest {
        model: model.into(),
        messages: vec![Message {
            role: Role::User,
            content: Value::String("contract check".to_string()),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }],
        tools: None,
        tool_choice: None,
        max_tokens: Some(32),
        temperature: None,
        top_p: None,
        stop: None,
        response_format: None,
        reasoning_effort: None,
        extra: Default::default(),
        allow_model_fallback: false,
        conversation_key: None,
    }
}

/// Runs the default suite (a normal answer) against `provider`.
pub async fn contract(provider: &dyn Provider, account: &Account) {
    contract_with(provider, account, &ContractSuite::default()).await;
}

/// Runs every case in `suite`, panicking with the case name on the first broken rule.
pub async fn contract_with(provider: &dyn Provider, account: &Account, suite: &ContractSuite) {
    assert!(
        !provider.id().is_empty(),
        "provider contract: provider id must not be empty"
    );
    for case in &suite.cases {
        match case.expect {
            Expectation::Stream => check_stream(provider, account, case).await,
            Expectation::Error(kind) => check_error(provider, account, case, kind).await,
            Expectation::DropClosesUpstream => check_drop(provider, account, case, suite).await,
        }
    }
}

async fn check_stream(provider: &dyn Provider, account: &Account, case: &ContractCase) {
    let mut events = match provider.chat(account, case.request.clone()).await {
        Ok(events) => events,
        Err(error) => fail(
            case,
            format!("chat returned an error for a normal-answer case: {error}"),
        ),
    };

    let mut saw_start = false;
    let mut usage = 0usize;
    let mut done = false;
    let mut saw_any = false;
    while let Some(item) = events.next().await {
        saw_any = true;
        let event = match item {
            Ok(event) => event,
            Err(error) => fail(case, format!("stream failed before Done: {error}")),
        };
        if done {
            fail(case, format!("event after Done: {event:?}"));
        }
        match &event {
            ChatEvent::Start { .. } => {
                if saw_start {
                    fail(case, "Start was sent twice");
                }
                saw_start = true;
            }
            _ => {
                if !saw_start {
                    fail(case, format!("first event must be Start, got {event:?}"));
                }
                match &event {
                    ChatEvent::Usage(_) => {
                        usage += 1;
                        if usage > 1 {
                            fail(case, "Usage was sent more than once");
                        }
                    }
                    ChatEvent::Delta(_) | ChatEvent::Reasoning(_) | ChatEvent::ToolCall { .. } => {
                        if usage > 0 {
                            fail(case, format!("content after Usage: {event:?}"));
                        }
                    }
                    ChatEvent::Done(_) => done = true,
                    _ => {}
                }
            }
        }
    }
    if !saw_any {
        fail(case, "stream ended without any event");
    }
    if !done {
        fail(case, "stream ended without Done");
    }
}

async fn check_error(provider: &dyn Provider, account: &Account, case: &ContractCase, kind: Kind) {
    match provider.chat(account, case.request.clone()).await {
        Err(error) => check_error_kind(case, kind, &error),
        Ok(mut events) => {
            let mut saw_error = false;
            let mut saw_done = false;
            while let Some(item) = events.next().await {
                if saw_error {
                    fail(case, "an item followed the stream error");
                }
                match item {
                    Err(error) => {
                        saw_error = true;
                        check_error_kind(case, kind, &error);
                    }
                    Ok(event) => {
                        if matches!(event, ChatEvent::Done(_)) {
                            saw_done = true;
                        }
                    }
                }
            }
            if !saw_error {
                fail(
                    case,
                    format!(
                        "expected Kind::{kind:?} but the stream ended with {}",
                        if saw_done { "Done" } else { "no error" }
                    ),
                );
            }
        }
    }
}

fn check_error_kind(case: &ContractCase, expected: Kind, error: &ChatError) {
    if error.kind != expected {
        fail(
            case,
            format!(
                "expected Kind::{expected:?}, got Kind::{:?} ({error})",
                error.kind
            ),
        );
    }
}

async fn check_drop(
    provider: &dyn Provider,
    account: &Account,
    case: &ContractCase,
    suite: &ContractSuite,
) {
    let Some(probe) = &suite.cancel_probe else {
        fail(
            case,
            "DropClosesUpstream requires a CancelProbe; add one with ContractSuite::with_cancel_probe",
        );
    };
    let mut events = match provider.chat(account, case.request.clone()).await {
        Ok(events) => events,
        Err(error) => fail(case, format!("chat returned an error: {error}")),
    };
    // Give a lazy provider stream the first poll so it opens the upstream request.
    let _ = tokio::time::timeout(Duration::from_millis(100), events.next()).await;
    if let Err(message) = probe.wait_request(Duration::from_secs(2)).await {
        fail(case, format!("upstream request was never seen: {message}"));
    }
    drop(events);
    let outcome = tokio::time::timeout(
        suite.cancel_timeout + Duration::from_millis(250),
        probe.wait_closed(suite.cancel_timeout),
    )
    .await;
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(message)) => fail(
            case,
            format!(
                "dropping the stream did not cancel the upstream request within {}ms: {message}",
                suite.cancel_timeout.as_millis()
            ),
        ),
        Err(_) => fail(
            case,
            format!(
                "CancelProbe did not answer within {}ms",
                (suite.cancel_timeout + Duration::from_millis(250)).as_millis()
            ),
        ),
    }
}

fn fail(case: &ContractCase, message: impl Display) -> ! {
    panic!(
        "provider contract failed for case `{}`: {message}",
        case.name
    )
}

// ---------------------------------------------------------------------------------------------
// Fake provider
// ---------------------------------------------------------------------------------------------

/// One scripted step of [`FakeProvider`].
#[derive(Clone, Debug)]
pub enum ScriptStep {
    Event(ChatEvent),
    Error(ChatError),
    Delay(Duration),
    /// Never yields; dropping the stream is the only way it ends.
    Stall,
}

#[derive(Default)]
struct FakeState {
    scripts: Mutex<HashMap<String, Vec<ScriptStep>>>,
    default_script: Mutex<Option<Vec<ScriptStep>>>,
    started: AtomicBool,
    cancelled: AtomicBool,
}

/// An in-memory provider for router and server tests: no network, scripted per model.
#[derive(Clone)]
pub struct FakeProvider {
    id: String,
    state: Arc<FakeState>,
}

impl FakeProvider {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            state: Arc::new(FakeState::default()),
        }
    }

    /// Replaces the script for `model`. Models without a script use the default script.
    pub fn script(&self, model: impl Into<String>, steps: Vec<ScriptStep>) {
        lock(&self.state.scripts).insert(model.into(), steps);
    }

    pub fn default_script(&self, steps: Vec<ScriptStep>) {
        *lock(&self.state.default_script) = Some(steps);
    }

    /// True once a scripted stream was dropped before it finished.
    pub fn cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::SeqCst)
    }

    /// Probe for [`Expectation::DropClosesUpstream`]; share it with the suite.
    pub fn cancel_probe(&self) -> Arc<dyn CancelProbe> {
        Arc::new(FakeCancelProbe {
            state: Arc::clone(&self.state),
        })
    }

    fn steps_for(&self, model: &str) -> Vec<ScriptStep> {
        if let Some(steps) = lock(&self.state.scripts).get(model).cloned() {
            return steps;
        }
        if let Some(steps) = lock(&self.state.default_script).clone() {
            return steps;
        }
        vec![
            ScriptStep::Event(ChatEvent::Start {
                served_model: model.to_string(),
            }),
            ScriptStep::Event(ChatEvent::Delta("contract".to_string())),
            ScriptStep::Event(ChatEvent::Done(FinishReason::Stop)),
        ]
    }
}

#[async_trait]
impl Provider for FakeProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn models(&self, _account: &Account) -> Result<Vec<Model>, ChatError> {
        Ok(vec![Model {
            id: "contract".to_string(),
            display: None,
            context: Some(8192),
            caps: Default::default(),
        }])
    }

    async fn chat(
        &self,
        _account: &Account,
        request: ChatRequest,
    ) -> Result<EventStream, ChatError> {
        self.state.started.store(true, Ordering::SeqCst);
        let steps = self.steps_for(&request.model);
        Ok(Box::pin(FakeStream {
            steps: steps.into(),
            state: Arc::clone(&self.state),
            timer: None,
            terminal: false,
            finished: false,
        }))
    }

    async fn quota(&self, _account: &Account) -> Result<Quota, ChatError> {
        Ok(Quota::default())
    }
}

struct FakeCancelProbe {
    state: Arc<FakeState>,
}

#[async_trait]
impl CancelProbe for FakeCancelProbe {
    async fn wait_request(&self, timeout: Duration) -> Result<(), String> {
        wait_until(
            || self.state.started.load(Ordering::SeqCst),
            timeout,
            "the provider never called chat",
        )
        .await
    }

    async fn wait_closed(&self, timeout: Duration) -> Result<(), String> {
        wait_until(
            || self.state.cancelled.load(Ordering::SeqCst),
            timeout,
            "the event stream was dropped but the fake upstream kept running",
        )
        .await
    }
}

async fn wait_until(
    mut check: impl FnMut() -> bool,
    timeout: Duration,
    message: &str,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(message.to_string());
        }
        sleep(Duration::from_millis(2)).await;
    }
}

struct FakeStream {
    steps: VecDeque<ScriptStep>,
    state: Arc<FakeState>,
    timer: Option<Pin<Box<Sleep>>>,
    /// Saw Done or an error: further items would only expose broken provider behaviour.
    terminal: bool,
    /// The script ran out.
    finished: bool,
}

impl Stream for FakeStream {
    type Item = Result<ChatEvent, ChatError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if this.finished {
                return Poll::Ready(None);
            }
            if let Some(ScriptStep::Delay(delay)) = this.steps.front() {
                let delay = *delay;
                if this.timer.is_none() {
                    this.timer = Some(Box::pin(sleep(delay)));
                }
                let ready = match this.timer.as_mut() {
                    Some(timer) => timer.as_mut().poll(cx).is_ready(),
                    None => true,
                };
                if !ready {
                    return Poll::Pending;
                }
                this.timer = None;
                this.steps.pop_front();
                continue;
            }
            if matches!(this.steps.front(), Some(ScriptStep::Stall)) {
                return Poll::Pending;
            }
            let Some(step) = this.steps.pop_front() else {
                this.finished = true;
                return Poll::Ready(None);
            };
            match step {
                ScriptStep::Event(event) => {
                    if matches!(event, ChatEvent::Done(_)) {
                        this.terminal = true;
                    }
                    return Poll::Ready(Some(Ok(event)));
                }
                ScriptStep::Error(error) => {
                    this.terminal = true;
                    return Poll::Ready(Some(Err(error)));
                }
                ScriptStep::Delay(_) | ScriptStep::Stall => continue,
            }
        }
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        if !self.terminal && !self.finished {
            self.state.cancelled.store(true, Ordering::SeqCst);
        }
    }
}

/// Marker so the error type is referenced from the test kit's public surface.
pub type TestResult = Result<(), ChatError>;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::{
        account::{AccountId, AccountStatus},
        secret::Secret,
    };
    use futures::FutureExt;
    use serde_json::json;
    use std::panic::AssertUnwindSafe;

    fn account() -> Account {
        Account {
            id: AccountId("acc".to_string()),
            provider: "fake".to_string(),
            name: "acc".to_string(),
            label: None,
            group: None,
            plan: None,
            priority: 0,
            status: AccountStatus::Active,
            proxy_url: None,
            secret: Secret::new("test-secret"),
            meta: Value::Null,
        }
    }

    async fn panic_message(future: impl Future<Output = ()>) -> String {
        match AssertUnwindSafe(future).catch_unwind().await {
            Ok(()) => panic!("contract accepted a broken provider"),
            Err(payload) => payload
                .downcast_ref::<&str>()
                .map(|message| message.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic without a message".to_string()),
        }
    }

    fn broken(steps: Vec<ScriptStep>) -> FakeProvider {
        let provider = FakeProvider::new("broken");
        provider.default_script(steps);
        provider
    }

    #[tokio::test]
    async fn replays_a_fixture_and_records_the_request() {
        let upstream = FakeUpstream::start(vec![
            Fixture::new("POST", "/v1/chat", 200)
                .request_header("content-type", "application/json")
                .request_body(json!({"model": "x"}))
                .header("content-type", "text/event-stream")
                .chunk("data: {\"a\":1}\n\n", 0)
                .chunk("data: [DONE]\n\n", 10),
        ])
        .await
        .unwrap();

        let client = reqwest::Client::new();
        let response = client
            .post(format!("{}/v1/chat", upstream.base_url()))
            .header("authorization", "Bearer secret")
            .json(&json!({"model": "x", "stream": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body = response.text().await.unwrap();
        assert_eq!(body, "data: {\"a\":1}\n\ndata: [DONE]\n\n");

        let requests = upstream.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/v1/chat");
    }

    #[tokio::test]
    async fn fixture_json_round_trips() {
        let fixture: Fixture = serde_json::from_str(
            r#"{
                "method": "POST",
                "path": "/v1/chat",
                "headers": {"content-type": "application/json"},
                "body": {"model": "x"},
                "status": 200,
                "response_headers": {"content-type": "text/event-stream"},
                "chunks": [{"data": "data: x\n\n", "delay_ms": 5}, {"data": "data: [DONE]\n\n"}]
            }"#,
        )
        .unwrap();
        assert_eq!(fixture.chunks.len(), 2);
        assert_eq!(fixture.chunks[0].delay_ms, 5);
    }

    #[tokio::test]
    async fn stalled_response_closes_when_the_client_goes_away() {
        let upstream = FakeUpstream::start(vec![Fixture::new("GET", "/stall", 200).stall()])
            .await
            .unwrap();
        let response = reqwest::Client::new()
            .get(format!("{}/stall", upstream.base_url()))
            .send()
            .await
            .unwrap();
        let mut body = response.bytes_stream();
        let silent = tokio::time::timeout(Duration::from_millis(100), body.next()).await;
        assert!(silent.is_err(), "a stalled body must not yield data");
        drop(body);
        assert!(
            upstream.wait_closed(Duration::from_secs(1)).await.is_ok(),
            "the fake upstream must see the connection close"
        );
    }

    #[tokio::test]
    async fn reset_never_yields_a_complete_response() {
        let upstream = FakeUpstream::start(vec![Fixture::new("GET", "/reset", 200).reset()])
            .await
            .unwrap();
        let result = match reqwest::Client::new()
            .get(format!("{}/reset", upstream.base_url()))
            .send()
            .await
        {
            // The fake can fail before the headers reach the client, or mid-body; both are
            // a reset from the client's point of view.
            Ok(response) => response.bytes_stream().next().await.unwrap().is_err(),
            Err(_) => true,
        };
        assert!(result);
    }

    #[tokio::test]
    async fn contract_passes_a_well_behaved_provider() {
        contract(&FakeProvider::new("fake"), &account()).await;
    }

    #[tokio::test]
    async fn contract_passes_the_drop_rule_with_a_probe() {
        let provider = FakeProvider::new("fake");
        provider.script("cancel", vec![ScriptStep::Stall]);
        let suite = ContractSuite::new()
            .with_case(ContractCase::drop_closes_upstream(
                "drop cancels",
                contract_request("cancel"),
            ))
            .with_cancel_probe(provider.cancel_probe());
        contract_with(&provider, &account(), &suite).await;
        assert!(provider.cancelled());
    }

    #[tokio::test]
    async fn contract_rejects_start_not_first() {
        let provider = broken(vec![
            ScriptStep::Event(ChatEvent::Delta("x".to_string())),
            ScriptStep::Event(ChatEvent::Done(FinishReason::Stop)),
        ]);
        let message = panic_message(async { contract(&provider, &account()).await }).await;
        assert!(message.contains("first event must be Start"), "{message}");
    }

    #[tokio::test]
    async fn contract_rejects_usage_twice() {
        let provider = broken(vec![
            ScriptStep::Event(ChatEvent::Start {
                served_model: "m".to_string(),
            }),
            ScriptStep::Event(ChatEvent::Usage(Default::default())),
            ScriptStep::Event(ChatEvent::Usage(Default::default())),
            ScriptStep::Event(ChatEvent::Done(FinishReason::Stop)),
        ]);
        let message = panic_message(async { contract(&provider, &account()).await }).await;
        assert!(
            message.contains("Usage was sent more than once"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn contract_rejects_content_after_usage() {
        for late in [
            ChatEvent::Delta("late".to_string()),
            ChatEvent::Reasoning("late".to_string()),
            ChatEvent::ToolCall {
                index: 0,
                id: None,
                name: None,
                arguments: "{}".to_string(),
            },
        ] {
            let provider = broken(vec![
                ScriptStep::Event(ChatEvent::Start {
                    served_model: "m".to_string(),
                }),
                ScriptStep::Event(ChatEvent::Usage(Default::default())),
                ScriptStep::Event(late.clone()),
                ScriptStep::Event(ChatEvent::Done(FinishReason::Stop)),
            ]);
            let message = panic_message(async { contract(&provider, &account()).await }).await;
            assert!(
                message.contains("after Usage"),
                "{late:?} was accepted: {message}"
            );
        }
    }

    #[tokio::test]
    async fn contract_rejects_an_event_after_done() {
        let provider = broken(vec![
            ScriptStep::Event(ChatEvent::Start {
                served_model: "m".to_string(),
            }),
            ScriptStep::Event(ChatEvent::Done(FinishReason::Stop)),
            ScriptStep::Event(ChatEvent::Usage(Default::default())),
        ]);
        let message = panic_message(async { contract(&provider, &account()).await }).await;
        assert!(message.contains("event after Done"), "{message}");
    }

    #[tokio::test]
    async fn contract_rejects_a_stream_without_done() {
        let provider = broken(vec![
            ScriptStep::Event(ChatEvent::Start {
                served_model: "m".to_string(),
            }),
            ScriptStep::Event(ChatEvent::Delta("x".to_string())),
        ]);
        let message = panic_message(async { contract(&provider, &account()).await }).await;
        assert!(message.contains("ended without Done"), "{message}");
    }

    #[tokio::test]
    async fn contract_checks_the_error_kind() {
        let provider = broken(vec![ScriptStep::Error(ChatError::new(
            Kind::Quota,
            "out of quota",
        ))]);
        let suite = ContractSuite::new().with_case(ContractCase::error(
            "quota maps to auth",
            contract_request("m"),
            Kind::Auth,
        ));
        let message =
            panic_message(async { contract_with(&provider, &account(), &suite).await }).await;
        assert!(message.contains("expected Kind::Auth"), "{message}");
        assert!(message.contains("Quota"), "{message}");
    }

    #[tokio::test]
    async fn contract_accepts_a_matching_error() {
        let provider = broken(vec![ScriptStep::Error(ChatError::new(
            Kind::Auth,
            "expired",
        ))]);
        let suite = ContractSuite::new().with_case(ContractCase::error(
            "auth error",
            contract_request("m"),
            Kind::Auth,
        ));
        contract_with(&provider, &account(), &suite).await;
    }

    #[tokio::test]
    async fn contract_rejects_an_item_after_the_error() {
        let provider = broken(vec![
            ScriptStep::Error(ChatError::new(Kind::Auth, "expired")),
            ScriptStep::Event(ChatEvent::Delta("late".to_string())),
        ]);
        let suite = ContractSuite::new().with_case(ContractCase::error(
            "auth error",
            contract_request("m"),
            Kind::Auth,
        ));
        let message =
            panic_message(async { contract_with(&provider, &account(), &suite).await }).await;
        assert!(
            message.contains("item followed the stream error"),
            "{message}"
        );
    }

    struct NeverProbe;

    #[async_trait]
    impl CancelProbe for NeverProbe {
        async fn wait_request(&self, _timeout: Duration) -> Result<(), String> {
            Ok(())
        }

        async fn wait_closed(&self, _timeout: Duration) -> Result<(), String> {
            Err("never closed".to_string())
        }
    }

    #[tokio::test]
    async fn contract_rejects_a_provider_that_does_not_cancel() {
        let provider = FakeProvider::new("fake");
        provider.script("cancel", vec![ScriptStep::Stall]);
        let suite = ContractSuite::new()
            .with_case(ContractCase::drop_closes_upstream(
                "drop cancels",
                contract_request("cancel"),
            ))
            .with_cancel_probe(Arc::new(NeverProbe))
            .with_cancel_timeout(Duration::from_millis(20));
        let message =
            panic_message(async { contract_with(&provider, &account(), &suite).await }).await;
        assert!(message.contains("did not cancel"), "{message}");
    }

    #[tokio::test]
    async fn contract_requires_a_probe_for_the_drop_rule() {
        let suite = ContractSuite::new().with_case(ContractCase::drop_closes_upstream(
            "drop cancels",
            contract_request("cancel"),
        ));
        let message = panic_message(async {
            contract_with(&FakeProvider::new("fake"), &account(), &suite).await
        })
        .await;
        assert!(message.contains("CancelProbe"), "{message}");
    }
}
