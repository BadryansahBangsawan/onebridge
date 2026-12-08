#![allow(dead_code)]

use futures::StreamExt;
use ob_core::{
    Account, ChatError, ChatEvent, ChatRequest, Message, Provider, Role, testkit::Fixture,
};
use ob_freelane::{FreelaneConfig, FreelaneProvider};
use serde_json::Value;

pub fn config(base: &str) -> FreelaneConfig {
    let mut config = FreelaneConfig {
        opencode_chat_url: format!("{base}/oc/chat/completions"),
        kilo_base: base.to_string(),
        opencode_min_interval: std::time::Duration::ZERO,
        ..FreelaneConfig::default()
    };
    config.http.header_timeout = std::time::Duration::from_secs(2);
    config.http.idle_timeout = std::time::Duration::from_secs(2);
    config
}

pub fn provider(base: &str) -> FreelaneProvider {
    FreelaneProvider::new(config(base)).expect("provider")
}

pub fn account(provider: &FreelaneProvider) -> Account {
    provider.shared_account().expect("shared account")
}

pub fn sse_fixture(method: &str, path: &str, model: &str) -> Fixture {
    let chunks = [
        format!(
            "data: {{\"model\":\"{model}\",\"choices\":[{{\"delta\":{{\"content\":\"hello\"}}}}]}}\n\n"
        ),
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n".to_string(),
        "data: [DONE]\n\n".to_string(),
    ];
    let mut fixture = Fixture::new(method, path, 200)
        .header("content-type", "text/event-stream")
        .request_body(serde_json::json!({ "model": model }));
    for chunk in chunks {
        fixture = fixture.chunk(chunk, 0);
    }
    fixture
}

pub fn json_fixture(method: &str, path: &str, status: u16, body: Value) -> Fixture {
    Fixture::new(method, path, status)
        .header("content-type", "application/json")
        .chunk(body.to_string(), 0)
}

pub fn request(model: &str) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        messages: vec![Message {
            role: Role::User,
            content: Value::String("hi".to_string()),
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

pub async fn collect(mut stream: ob_core::EventStream) -> Vec<Result<ChatEvent, ChatError>> {
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item);
    }
    events
}

pub async fn expect_error(
    provider: &FreelaneProvider,
    account: &Account,
    request: ChatRequest,
) -> ChatError {
    match provider.chat(account, request).await {
        Ok(_) => panic!("expected the provider to fail"),
        Err(error) => error,
    }
}
