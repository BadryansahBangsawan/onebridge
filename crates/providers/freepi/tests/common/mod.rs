#![allow(dead_code, clippy::unwrap_used)]
//! Shared test setup: fixtures, a recording credential sink, and account/request builders.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use futures::StreamExt;
use ob_core::{
    Account, AccountId, AccountStatus, ChatError, ChatEvent, ChatRequest, CredentialSink,
    EventStream, Message, Role, Secret,
    testkit::{FakeUpstream, Fixture},
};
use serde_json::{Value, json};

use ob_freepi::{FreepiConfig, FreepiProvider};

pub fn fixture_text(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

pub fn fixture_json(name: &str) -> Value {
    serde_json::from_str(&fixture_text(name)).unwrap()
}

pub fn json_fixture(method: &str, path: &str, status: u16, body: &str) -> Fixture {
    Fixture::new(method, path, status)
        .header("content-type", "application/json")
        .chunk(body, 0)
}

pub fn sse_fixture(method: &str, path: &str, body: &str) -> Fixture {
    Fixture::new(method, path, 200)
        .header("content-type", "text/event-stream")
        .chunk(body, 0)
}

pub fn chat_stream(model: &str) -> Fixture {
    sse_fixture(
        "POST",
        "/v1/chat/completions",
        &fixture_text("chat-sse.txt"),
    )
    .request_body(json!({ "model": model }))
}

pub fn chat_json(model: &str) -> Fixture {
    json_fixture(
        "POST",
        "/v1/chat/completions",
        200,
        &fixture_text("chat-json.json"),
    )
    .request_body(json!({ "model": model }))
}

pub fn chat_error(model: &str, status: u16, body: &str) -> Fixture {
    json_fixture("POST", "/v1/chat/completions", status, body)
        .request_body(json!({ "model": model }))
}

pub fn client_version(body: &str) -> Fixture {
    json_fixture("GET", "/client-version", 200, body)
}

pub fn account(id: &str, token: &str, meta: Value) -> Account {
    Account {
        id: AccountId(id.to_string()),
        provider: "freepi".to_string(),
        name: id.to_string(),
        label: None,
        group: None,
        plan: None,
        priority: 0,
        status: AccountStatus::Active,
        proxy_url: None,
        secret: Secret::new(token.as_bytes().to_vec()),
        meta,
    }
}

pub fn request(model: &str, stream: bool, allow_fallback: bool) -> ChatRequest {
    let mut extra = serde_json::Map::new();
    if stream {
        extra.insert("stream".to_string(), Value::Bool(true));
    }
    ChatRequest {
        model: model.to_string(),
        messages: vec![
            Message {
                role: Role::User,
                content: json!("older ask"),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
            Message {
                role: Role::Assistant,
                content: json!("older reply"),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
            Message {
                role: Role::User,
                content: json!("hi"),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
        ],
        tools: None,
        tool_choice: None,
        max_tokens: Some(32),
        temperature: None,
        top_p: None,
        stop: None,
        response_format: None,
        reasoning_effort: None,
        extra,
        allow_model_fallback: allow_fallback,
        conversation_key: None,
    }
}

#[derive(Clone, Debug)]
pub struct Save {
    pub account: AccountId,
    pub secret_last4: String,
    pub meta_patch: Option<Value>,
}

#[derive(Default)]
pub struct TestSink {
    saves: Mutex<Vec<Save>>,
    /// Artificial per-save latency, so a test can prove the request path does not queue
    /// behind another account's credential write.
    delay: Duration,
}

impl TestSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_delay(delay: Duration) -> Self {
        Self {
            saves: Mutex::new(Vec::new()),
            delay,
        }
    }

    pub fn saves(&self) -> Vec<Save> {
        self.saves
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn patches(&self) -> Vec<Value> {
        self.saves()
            .into_iter()
            .filter_map(|save| save.meta_patch)
            .collect()
    }
}

#[async_trait]
impl CredentialSink for TestSink {
    async fn save(
        &self,
        account: &AccountId,
        secret: Secret,
        meta_patch: Option<Value>,
    ) -> Result<(), ChatError> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        self.saves
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(Save {
                account: account.clone(),
                secret_last4: secret.last4(),
                meta_patch,
            });
        Ok(())
    }
}

pub fn provider(
    base_url: &str,
    sink: Arc<TestSink>,
    tweak: impl FnOnce(&mut FreepiConfig),
) -> FreepiProvider {
    let mut config = FreepiConfig {
        base_url: base_url.to_string(),
        client_version_ttl: Duration::from_secs(3600),
        queue_wait: Duration::from_millis(150),
        ..Default::default()
    };
    config.http.header_timeout = Duration::from_secs(3);
    config.http.idle_timeout = Duration::from_secs(3);
    tweak(&mut config);
    FreepiProvider::new(sink, config).unwrap()
}

pub async fn collect(mut stream: EventStream) -> Vec<Result<ChatEvent, ChatError>> {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event);
    }
    events
}

pub fn ok_events(events: Vec<Result<ChatEvent, ChatError>>) -> Vec<ChatEvent> {
    events
        .into_iter()
        .map(|event| event.expect("stream item must not be an error"))
        .collect()
}

pub async fn wait_for_path(upstream: &FakeUpstream, path: &str, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let seen = upstream
            .requests()
            .iter()
            .filter(|request| request.path == path)
            .count();
        if seen >= count {
            return;
        }
        if Instant::now() >= deadline {
            panic!("expected {count} request(s) to {path}, saw {seen}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub async fn wait_for_requests(upstream: &FakeUpstream, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let seen = upstream.requests().len();
        if seen >= count {
            return;
        }
        if Instant::now() >= deadline {
            panic!("expected {count} upstream request(s), saw {seen}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub fn finishes(events: &[ChatEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, ChatEvent::Done(_)))
}
