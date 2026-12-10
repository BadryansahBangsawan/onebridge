#![allow(clippy::unwrap_used)]
mod common;

use std::sync::Arc;

use common::{account as make_account, credential, provider as make_provider, shared_sink};
use futures::StreamExt;
use ob_core::{
    AccountId, AccountLease, ChatEvent, ChatRequest, EventStream, Kind, Message, Provider, Role,
    testkit::{ContractCase, ContractSuite, Fixture, contract_with},
};
use serde_json::{Value, json};

const STREAM: &str = "/v1internal:streamGenerateContent?alt=sse";

fn sse(body: &str) -> String {
    body.to_string()
}

fn chat_request(model: &str) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        messages: vec![Message {
            role: Role::User,
            content: json!("hi"),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }],
        tools: None,
        tool_choice: None,
        max_tokens: Some(64),
        temperature: None,
        top_p: None,
        stop: None,
        response_format: None,
        reasoning_effort: None,
        extra: Default::default(),
        allow_model_fallback: false,
        conversation_key: Some("conv-1".to_string()),
    }
}

async fn collect(mut stream: EventStream) -> Vec<ChatEvent> {
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("event"));
    }
    events
}

fn stream_fixture() -> Fixture {
    Fixture::new("POST", STREAM, 200)
        .header("content-type", "text/event-stream")
        .chunk(
            sse("data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hello\"}]}}]}\n\n"),
            0,
        )
        .chunk(
            sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" world\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":7,\"candidatesTokenCount\":2}}\n\n"),
            0,
        )
}

#[tokio::test]
async fn contract_stream_error_and_cancel() {
    let upstream = std::sync::Arc::new(ob_core::testkit::FakeUpstream::start(vec![
        stream_fixture(),
        Fixture::new("POST", STREAM, 200)
            .chunk(
                sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"stay\"}]}}]}\n\n"),
                0,
            )
            .stall(),
        Fixture::new("POST", STREAM, 403).chunk(
            sse("{\"error\":{\"code\":403,\"status\":\"PERMISSION_DENIED\",\"details\":[{\"reason\":\"TOS_VIOLATION\"}]}}"),
            0,
        ),
    ])
    .await
    .unwrap());
    let provider = make_provider(&upstream).await;
    let account = make_account(&credential("token-1", 3_600_000));
    let suite = ContractSuite::new()
        .with_case(ContractCase::stream(
            "normal",
            chat_request("gemini-4-hydrogen"),
        ))
        .with_case(ContractCase::drop_closes_upstream(
            "cancel",
            chat_request("gemini-4-hydrogen"),
        ))
        // Last: a ToS flag pauses the whole lane, so nothing runs after it.
        .with_case(ContractCase::error(
            "tos ban",
            chat_request("gemini-4-hydrogen"),
            Kind::Banned,
        ))
        .with_cancel_probe(upstream.clone())
        .with_cancel_timeout(std::time::Duration::from_millis(500));
    contract_with(&provider, &account, &suite).await;
}

#[tokio::test]
async fn identity_headers_and_envelope() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![stream_fixture()])
        .await
        .unwrap();
    let provider = make_provider(&upstream).await;
    let mut request = chat_request("gemini-4-hydrogen");
    request.max_tokens = Some(1_000_000);
    request.conversation_key = Some("12".to_string());
    let events = collect(
        provider
            .chat(&make_account(&credential("tok", 3_600_000)), request)
            .await
            .unwrap(),
    )
    .await;
    assert!(matches!(events.first(), Some(ChatEvent::Start { .. })));

    let recorded = &upstream.requests()[0];
    assert_eq!(recorded.path, STREAM);
    assert_eq!(recorded.headers.get("authorization").unwrap(), "Bearer tok");
    assert_eq!(
        recorded.headers.get("x-client-name").unwrap(),
        "antigravity"
    );
    assert_eq!(recorded.headers.get("x-client-version").unwrap(), "1.5.9");
    assert!(
        recorded
            .headers
            .get("user-agent")
            .unwrap()
            .contains("os_type=linux")
    );
    assert!(
        recorded
            .headers
            .get("user-agent")
            .unwrap()
            .contains("arch=amd64")
    );

    let body: Value = serde_json::from_slice(&recorded.body).unwrap();
    assert_eq!(body["project"], "proj-test");
    assert_eq!(body["model"], "gemini-4-hydrogen-high");
    assert_eq!(body["userAgent"], "antigravity");
    assert!(body.get("requestType").is_none());
    assert!(body["requestId"].as_str().unwrap().starts_with("agent/"));
    assert_eq!(body["request"]["sessionId"], "12");
    assert!(
        body["request"]["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("You are Antigravity Agent")
    );
    assert_eq!(
        body["request"]["generationConfig"]["maxOutputTokens"],
        256_000
    );
}

#[tokio::test]
async fn tool_names_are_cloaked_and_restored() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 200).chunk(
            sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"get_weather_ide\",\"args\":{\"city\":\"Bandung\"},\"id\":\"c1\"}}]},\"finishReason\":\"STOP\"}]}\n\n"),
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let mut request = chat_request("gemini-4-hydrogen");
    request.tools = Some(vec![json!({
        "type": "function",
        "function": {
            "name": "get_weather",
            "description": "weather",
            "parameters": {"type": "object", "properties": {"city": {"type": "string", "nullable": true}}, "additionalProperties": false}
        }
    })]);
    request.tool_choice = Some(json!("auto"));
    let events = collect(
        provider
            .chat(&make_account(&credential("tok", 3_600_000)), request)
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().any(|event| matches!(
        event,
        ChatEvent::ToolCall { name: Some(name), .. } if name == "get_weather"
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Done(ob_core::FinishReason::ToolCalls)))
    );

    let body: Value = serde_json::from_slice(&upstream.requests()[0].body).unwrap();
    let decl = &body["request"]["tools"][0]["functionDeclarations"][0];
    assert_eq!(decl["name"], "get_weather_ide");
    assert!(decl["parameters"].get("additionalProperties").is_none());
    assert_eq!(
        body["request"]["toolConfig"]["functionCallingConfig"]["mode"],
        "VALIDATED"
    );
}

#[tokio::test]
async fn reasoning_usage_and_finish_reason() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 200)
            .chunk(sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"think\",\"thought\":true}]}}]}\n\n"), 0)
            .chunk(sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"answer\"}]},\"finishReason\":\"MAX_TOKENS\"}],\"usageMetadata\":{\"promptTokenCount\":4,\"candidatesTokenCount\":3,\"cachedContentTokenCount\":1,\"thoughtsTokenCount\":2}}\n\n"), 0),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let events = collect(
        provider
            .chat(
                &make_account(&credential("tok", 3_600_000)),
                chat_request("m"),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(matches!(events[1], ChatEvent::Reasoning(ref text) if text == "think"));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Delta(text) if text == "answer"))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        ChatEvent::Usage(ob_core::Usage {
            input: 4,
            output: 3,
            cached: 1,
            reasoning: 2
        })
    )));
    assert!(matches!(
        events.last(),
        Some(ChatEvent::Done(ob_core::FinishReason::Length))
    ));
}

/// A non-stream client still gets `streamGenerateContent` upstream (the server collects the
/// stream into one answer). `generateContent` sends nothing until the whole answer exists, so
/// a long non-stream answer ran into the router's first-byte budget and was cut.
#[tokio::test]
async fn a_non_stream_client_uses_stream_generate_content() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![stream_fixture()])
        .await
        .unwrap();
    let provider = make_provider(&upstream).await;
    let mut request = chat_request("gemini-4-hydrogen");
    request.extra.insert("stream".into(), json!(false));
    let events = collect(
        provider
            .chat(&make_account(&credential("tok", 3_600_000)), request)
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(upstream.requests()[0].path, STREAM);
    assert_eq!(
        upstream.requests()[0]
            .headers
            .get("accept")
            .map(String::as_str),
        Some("text/event-stream")
    );
    assert!(matches!(events[0], ChatEvent::Start { .. }));
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ChatEvent::Delta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello world");
    assert!(matches!(events.last(), Some(ChatEvent::Done(_))));
}

#[tokio::test]
async fn quota_error_carries_reset_and_validation_requires_login() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 429)
            .header("retry-after", "42")
            .chunk("{\"error\":{\"code\":429,\"status\":\"RESOURCE_EXHAUSTED\",\"message\":\"QUOTA_EXHAUSTED\"}}", 0),
        Fixture::new("POST", STREAM, 403)
            .chunk("{\"error\":{\"code\":403,\"status\":\"PERMISSION_DENIED\",\"details\":[{\"reason\":\"VALIDATION_REQUIRED\"}]}}", 0),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let account = make_account(&credential("tok", 3_600_000));
    let error = provider
        .chat(&account, chat_request("m"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, Kind::Quota);
    assert_eq!(error.retry_after, Some(std::time::Duration::from_secs(42)));
    let error = provider
        .chat(&account, chat_request("m"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("VALIDATION_REQUIRED"));
}

/// A bare `429 RESOURCE_EXHAUSTED` is a rate-limit answer from Google. Resending the same
/// prompt at once in another shape is a retry after a 429, so it is answered to the router
/// (which cools the account for `Retry-After`) and never resent.
#[tokio::test]
async fn bare_429_is_not_resent() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 429)
            .header("retry-after", "7")
            .chunk("{\"error\":{\"code\":429,\"status\":\"RESOURCE_EXHAUSTED\",\"message\":\"Resource exhausted\"}}", 0),
        Fixture::new("POST", STREAM, 200).chunk(
            sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}\n\n"),
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let error = provider
        .chat(
            &make_account(&credential("tok", 3_600_000)),
            chat_request("m"),
        )
        .await
        .err()
        .expect("a bare 429 must fail the attempt");
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.retry_after, Some(std::time::Duration::from_secs(7)));
    assert_eq!(upstream.requests().len(), 1, "a 429 must never be resent");
}

#[tokio::test]
async fn thought_signature_retry_replaces_then_succeeds() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 400).chunk(
            "{\"error\":{\"code\":400,\"status\":\"INVALID_ARGUMENT\",\"message\":\"Corrupted thought signature\"}}",
            0,
        ),
        Fixture::new("POST", STREAM, 200).chunk(
            sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"fixed\"}]},\"finishReason\":\"STOP\"}]}\n\n"),
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let mut request = chat_request("m");
    request.messages.push(Message {
        role: Role::Assistant,
        content: json!(""),
        name: None,
        tool_calls: Some(vec![
            json!({"id":"c1","type":"function","function":{"name":"f","arguments":"{}"}}),
        ]),
        tool_call_id: None,
        reasoning_content: None,
    });
    let events = collect(
        provider
            .chat(&make_account(&credential("tok", 3_600_000)), request)
            .await
            .unwrap(),
    )
    .await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Delta(text) if text == "fixed"))
    );
    let retry: Value = serde_json::from_slice(&upstream.requests()[1].body).unwrap();
    assert_eq!(
        retry["request"]["contents"][1]["parts"][0]["thoughtSignature"],
        ob_antigravity::DEFAULT_THINKING_SIGNATURE
    );
}

#[tokio::test]
async fn expired_token_refreshes_and_is_saved() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"fresh","refresh_token":"rotated","expires_in":3600}"#,
            0,
        ),
        stream_fixture(),
    ])
    .await
    .unwrap();
    let sink = shared_sink();
    let provider = make_provider(&upstream)
        .await
        .with_credential_sink(sink.clone());
    let mut secret: Value = serde_json::from_str(&credential("old", -60_000)).unwrap();
    secret["project_id"] = json!("proj-test");
    let account = make_account(&secret.to_string());
    collect(provider.chat(&account, chat_request("m")).await.unwrap()).await;
    assert_eq!(upstream.requests().len(), 2);
    assert_eq!(upstream.requests()[0].path, "/token");
    assert_eq!(
        upstream.requests()[1].headers.get("authorization").unwrap(),
        "Bearer fresh"
    );
    let saved = sink.saved.lock().unwrap();
    assert_eq!(saved.len(), 1);
    assert!(saved[0].1.contains("\"refresh_token\":\"rotated\""));
}

#[tokio::test]
async fn project_uses_the_refreshed_access_token() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"fresh","refresh_token":"rotated","expires_in":3600}"#,
            0,
        ),
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200).chunk(
            r#"{"allowedTiers":[{"id":"free-tier","isDefault":true}]}"#,
            0,
        ),
        Fixture::new("POST", "/v1internal:onboardUser", 200).chunk(
            r#"{"done":true,"response":{"cloudaicompanionProject":{"id":"proj-new"}}}"#,
            0,
        ),
        stream_fixture(),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let mut secret: Value = serde_json::from_str(&credential("old", -60_000)).unwrap();
    secret.as_object_mut().unwrap().remove("project_id");
    let mut account = make_account(&secret.to_string());
    account.meta = json!({});
    collect(provider.chat(&account, chat_request("m")).await.unwrap()).await;
    let onboarding = upstream
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1internal:loadCodeAssist")
        .expect("onboarding ran");
    assert_eq!(
        onboarding.headers.get("authorization").unwrap(),
        "Bearer fresh",
        "project lookup used the expired access token"
    );
}

#[tokio::test]
async fn concurrent_requests_share_one_refresh() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"fresh-1","refresh_token":"rotated-1","expires_in":3600}"#,
            0,
        ),
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"fresh-2","refresh_token":"rotated-2","expires_in":3600}"#,
            0,
        ),
        stream_fixture(),
        stream_fixture(),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let account = make_account(&credential("old", -60_000));
    let (first, second) = tokio::join!(
        provider.chat(&account, chat_request("m")),
        provider.chat(&account, chat_request("m")),
    );
    collect(first.unwrap()).await;
    collect(second.unwrap()).await;
    let refreshes = upstream
        .requests()
        .iter()
        .filter(|request| request.path == "/token")
        .count();
    assert_eq!(
        refreshes, 1,
        "two requests holding the same stale snapshot each refreshed the account"
    );
}

#[tokio::test]
async fn in_stream_error_fails_before_trailing_frames() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 200)
            .header("content-type", "text/event-stream")
            .chunk(
                sse("data: {\"error\":{\"code\":500,\"message\":\"boom\"}}\n\n"),
                0,
            )
            .chunk(
                sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"after error\"}]}}]}\n\n"),
                0,
            ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let account = make_account(&credential("token-1", 3_600_000));
    let mut stream = provider.chat(&account, chat_request("m")).await.unwrap();
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item);
        if events.last().is_some_and(Result::is_err) {
            break;
        }
    }
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Ok(ChatEvent::Delta(_)))),
        "a frame after the upstream error was processed: {events:?}"
    );
    assert_eq!(events.len(), 2, "error after Start only: {events:?}");
    assert_eq!(events[1].as_ref().unwrap_err().kind, Kind::Upstream);
}

#[tokio::test]
async fn invalid_account_proxy_is_an_upstream_failure() {
    let upstream = ob_core::testkit::FakeUpstream::start(Vec::new())
        .await
        .unwrap();
    let provider = make_provider(&upstream).await;
    let mut account = make_account(&credential("token-1", 3_600_000));
    account.proxy_url = Some("http://[::1".to_string());
    let error = provider
        .chat(&account, chat_request("m"))
        .await
        .err()
        .expect("invalid proxy rejected");
    assert_eq!(
        error.kind,
        Kind::Upstream,
        "an account egress failure must fail over, not stop the request"
    );
    assert_eq!(error.code.as_deref(), Some("egress_invalid"));
}

#[tokio::test]
async fn onboarding_provisions_project_and_caches_an_empty_answer() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .chunk(r#"{"allowedTiers":[{"id":"free-tier","isDefault":true}]}"#, 0),
        Fixture::new("POST", "/v1internal:onboardUser", 200).chunk(
            r#"{"done":true,"response":{"cloudaicompanionProject":{"id":"proj-new"}}}"#,
            0,
        ),
        Fixture::new("POST", STREAM, 200).chunk(
            sse("data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}\n\n"),
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let secret = json!({"access_token":"tok","expires_at_ms":9999999999999i64}).to_string();
    let mut account = make_account(&secret);
    account.meta = json!({});
    collect(provider.chat(&account, chat_request("m")).await.unwrap()).await;
    let last = upstream.requests().last().unwrap().clone();
    let body: Value = serde_json::from_slice(&last.body).unwrap();
    assert_eq!(body["project"], "proj-new");
    let onboarding: Value = serde_json::from_slice(&upstream.requests()[0].body).unwrap();
    assert_eq!(onboarding["metadata"]["platform"], 3);
    assert_eq!(onboarding["metadata"]["ideType"], 9);

    let empty = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200).chunk("{}", 0),
        Fixture::new("POST", "/v1internal:onboardUser", 200)
            .chunk(r#"{"done":true,"response":{}}"#, 0),
        Fixture::new("POST", "/v1internal:onboardUser", 200)
            .chunk(r#"{"done":true,"response":{}}"#, 0),
    ])
    .await
    .unwrap();
    let empty_provider = make_provider(&empty).await;
    let mut empty_account = make_account(&secret);
    empty_account.meta = json!({});
    let error = empty_provider
        .chat(&empty_account, chat_request("m"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("project_missing"));
    let before = empty.requests().len();
    let error = empty_provider
        .chat(&empty_account, chat_request("m"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(
        empty.requests().len(),
        before,
        "empty answer is cached for 10 minutes"
    );
}

#[tokio::test]
async fn catalog_filters_non_chat_models() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            std::fs::read_to_string("tests/fixtures/available-models.json").unwrap(),
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let models = provider
        .models(&make_account(&credential("tok", 3_600_000)))
        .await
        .unwrap();
    assert_eq!(
        models.len(),
        2,
        "image and internal slots are not chat models"
    );
    assert!(
        models
            .iter()
            .all(|model| model.id != "gemini-3.1-flash-image")
    );
    assert_eq!(upstream.requests().len(), 1);
}

/// Live bbserver 2026-12-09: the catalog lists `claude-opus-5-5-disabled`,
/// `gemini-4-carbon-disabled` and `gemini-4-neon-disabled` with `"disabled": true` and no
/// quota. They are the account's switched-off slots, not models it serves.
#[tokio::test]
async fn catalog_skips_models_the_upstream_marks_disabled() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            json!({"models": {
                "gemini-4-hydrogen-high": {"displayName": "Gemini 4 Hydrogen (High)",
                    "quotaInfo": {"remainingFraction": 1}},
                "gemini-4-neon-disabled": {"displayName": "Gemini 4 Neon", "disabled": true},
                "claude-opus-5-5-disabled": {"displayName": "Claude Opus 5.5", "disabled": true}
            }})
            .to_string(),
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let models = provider
        .models(&make_account(&credential("tok", 3_600_000)))
        .await
        .unwrap();
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, vec!["gemini-4-hydrogen-high"]);
}

/// Live bbserver 2026-12-09: the account's catalog lists `gemini-3-flash` and serves it, but
/// the static alias rewrote it to `gemini-3.8-flash-high`, which Google answers with 404
/// (dashboard "Antigravity does not serve this model"). A model the account's own catalog
/// lists goes upstream as it is; the alias table is only for ids the catalog does not know.
#[tokio::test]
async fn a_model_the_account_catalog_lists_goes_upstream_unaliased() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            json!({"models": {
                "gemini-3-flash": {"displayName": "Gemini 3 Flash",
                    "quotaInfo": {"remainingFraction": 1}}
            }})
            .to_string(),
            0,
        ),
        stream_fixture(),
        stream_fixture(),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let account = make_account(&credential("tok", 3_600_000));
    provider.models(&account).await.unwrap();

    collect(
        provider
            .chat(&account, chat_request("gemini-3-flash"))
            .await
            .unwrap(),
    )
    .await;
    let mut high = chat_request("gemini-3-flash");
    high.reasoning_effort = Some("high".to_string());
    collect(provider.chat(&account, high).await.unwrap()).await;

    let chats: Vec<Value> = upstream
        .requests()
        .iter()
        .filter(|request| request.path == STREAM)
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    assert_eq!(chats.len(), 2);
    assert_eq!(chats[0]["model"], "gemini-3-flash");
    assert_eq!(chats[1]["model"], "gemini-3-flash");
    assert_eq!(
        chats[1]["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"], "HIGH",
        "the effort still reaches upstream as the thinking level"
    );
}

#[tokio::test]
async fn quota_uses_model_fractions_then_weekly_fallback() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            std::fs::read_to_string("tests/fixtures/available-models.json").unwrap(),
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let quota = provider
        .quota(&make_account(&credential("tok", 3_600_000)))
        .await
        .unwrap();
    assert_eq!(quota.buckets.len(), 2);
    let zero = quota
        .buckets
        .iter()
        .find(|bucket| bucket.bucket == "gemini-3.8-flash")
        .unwrap();
    assert_eq!(
        zero.remaining, 0.0,
        "missing fraction with a future reset means exhausted"
    );
    let partial = quota
        .buckets
        .iter()
        .find(|bucket| bucket.bucket == "gemini-4-hydrogen")
        .unwrap();
    assert_eq!(partial.remaining, 0.4);

    let second = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(r#"{"models":{}}"#, 0),
        Fixture::new("POST", "/v1internal:retrieveUserQuotaSummary", 200).chunk(
            std::fs::read_to_string("tests/fixtures/quota-weekly.json").unwrap(),
            0,
        ),
    ])
    .await
    .unwrap();
    let second_provider = make_provider(&second).await;
    let quota = second_provider
        .quota(&make_account(&credential("tok", 3_600_000)))
        .await
        .unwrap();
    assert_eq!(quota.buckets.len(), 2);
    assert!(
        quota
            .buckets
            .iter()
            .any(|bucket| bucket.bucket == "week" && bucket.remaining == 0.75)
    );
    assert!(
        quota
            .buckets
            .iter()
            .any(|bucket| bucket.bucket == "5h" && bucket.remaining == 0.4)
    );
}

struct Lease(AccountId);
impl AccountLease for Lease {
    fn is_leased(&self, account: &AccountId) -> bool {
        account == &self.0
    }
}

#[tokio::test]
async fn leased_account_is_not_used() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![stream_fixture()])
        .await
        .unwrap();
    let provider = make_provider(&upstream)
        .await
        .with_lease(Arc::new(Lease(AccountId("acc-1".to_string()))));
    let error = provider
        .chat(
            &make_account(&credential("tok", 3_600_000)),
            chat_request("m"),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, Kind::Capacity);
    assert!(upstream.requests().is_empty());
}

#[test]
fn egress_is_mandatory() {
    let error =
        ob_antigravity::AntigravityProvider::new(ob_antigravity::AntigravityConfig::default())
            .err()
            .expect("empty egress must not start");
    assert_eq!(error.code.as_deref(), Some("egress_required"));
    let mut direct = ob_antigravity::AntigravityConfig {
        egress: Some("direct".to_string()),
        ..ob_antigravity::AntigravityConfig::default()
    };
    assert!(ob_antigravity::AntigravityProvider::new(direct.clone()).is_err());
    direct.allow_direct = true;
    assert!(ob_antigravity::AntigravityProvider::new(direct).is_ok());
}

#[tokio::test]
async fn login_exchanges_code_and_reads_email() {
    let upstream =
        ob_core::testkit::FakeUpstream::start(vec![Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"a","refresh_token":"r","expires_in":3600,"id_token":"header.eyJlbWFpbCI6Im93bmVyQGV4YW1wbGUuY29tIn0.sig"}"#, // gitleaks:allow (synthetic id_token, email owner@example.com)
            0,
        )])
        .await
        .unwrap();
    let provider = make_provider(&upstream).await;
    let credential = ob_antigravity::exchange_code(
        &reqwest::Client::new(),
        provider.config(),
        "code-1",
        "http://127.0.0.1:1234/callback",
    )
    .await
    .unwrap();
    assert_eq!(credential.access_token, "a");
    assert_eq!(credential.email.as_deref(), Some("owner@example.com"));
    let body = String::from_utf8(upstream.requests()[0].body.clone()).unwrap();
    assert!(body.contains("grant_type=authorization_code"));
    assert!(body.contains("code=code-1"));
    assert!(body.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A1234%2Fcallback"));
}

#[tokio::test]
async fn request_translation_preserves_schema_stop_format_thinking_and_dedupes_identity() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        stream_fixture(),
        stream_fixture(),
        stream_fixture(),
        stream_fixture(),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let account = make_account(&credential("tok", 3_600_000));

    // 1. Existing Antigravity identity is not duplicated; schema `properties` gets no bogus
    //    `type` field; named `tool_choice` maps to ANY + allowedFunctionNames (cloaked);
    //    `stop` maps to stopSequences; `response_format.json_schema.schema` is unwrapped;
    //    `thinking_budget` populates thinkingConfig.thinkingBudget.
    let mut req = chat_request("gemini-3.8-flash");
    req.messages.insert(
        0,
        Message {
            role: Role::System,
            content: json!(format!("{}\nExtra rule.", ob_antigravity::DEFAULT_SYSTEM)),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        },
    );
    req.tools = Some(vec![json!({
        "type": "function",
        "function": {
            "name": "get_weather",
            "description": "weather",
            "parameters": {
                "type": "object",
                "properties": {
                    "city": {"type": "string", "nullable": true}
                },
                "required": ["city"],
                "additionalProperties": false
            }
        }
    })]);
    req.tool_choice = Some(json!({
        "type": "function",
        "function": {"name": "get_weather"}
    }));
    req.stop = Some(json!(["END", "STOP"]));
    req.response_format = Some(json!({
        "type": "json_schema",
        "json_schema": {
            "name": "weather_out",
            "strict": true,
            "schema": {
                "type": "object",
                "properties": {"temp": {"type": "number"}},
                "additionalProperties": false
            }
        }
    }));
    req.extra.insert("thinking_budget".into(), json!(4096));
    collect(provider.chat(&account, req).await.unwrap()).await;

    // 2. `tool_choice: "none"` emits mode "NONE" and `reasoning_effort: "none"` does not enable HIGH thinking.
    let mut req2 = chat_request("gemini-4-hydrogen");
    req2.tools = Some(vec![json!({
        "type": "function",
        "function": {"name": "get_weather", "parameters": {"type": "object", "properties": {}}}
    })]);
    req2.tool_choice = Some(json!("none"));
    req2.reasoning_effort = Some("none".to_string());
    req2.stop = Some(json!("HALT"));
    collect(provider.chat(&account, req2).await.unwrap()).await;

    // 3. Empty `contents` (system-only message) does not panic with underflow.
    let mut req3 = chat_request("gemini-4-hydrogen");
    req3.messages = vec![Message {
        role: Role::System,
        content: json!("only system"),
        name: None,
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: None,
    }];
    collect(provider.chat(&account, req3).await.unwrap()).await;

    // 4. `Role::Tool` with `name` fallback when call id is absent from earlier turns.
    let mut req4 = chat_request("gemini-4-hydrogen");
    req4.tools = Some(vec![json!({
        "type": "function",
        "function": {"name": "get_weather", "parameters": {"type": "object", "properties": {}}}
    })]);
    req4.messages.push(Message {
        role: Role::Tool,
        content: json!("{\"ok\":true}"),
        name: Some("get_weather".to_string()),
        tool_calls: None,
        tool_call_id: Some("call_orphan".to_string()),
        reasoning_content: None,
    });
    collect(provider.chat(&account, req4).await.unwrap()).await;

    let requests = upstream.requests();
    let body1: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let sys_parts = body1["request"]["systemInstruction"]["parts"]
        .as_array()
        .unwrap();
    assert_eq!(
        sys_parts.len(),
        1,
        "Antigravity identity should not be prepended twice: {sys_parts:?}"
    );
    let props = body1["request"]["tools"][0]["functionDeclarations"][0]["parameters"]["properties"]
        .as_object()
        .unwrap();
    assert!(
        !props.contains_key("type"),
        "clean_schema must not inject a phantom `type` property into `properties`: {props:?}"
    );
    assert_eq!(
        body1["request"]["toolConfig"]["functionCallingConfig"],
        json!({"mode": "ANY", "allowedFunctionNames": ["get_weather_ide"]})
    );
    assert_eq!(
        body1["request"]["generationConfig"]["stopSequences"],
        json!(["END", "STOP"])
    );
    assert_eq!(
        body1["request"]["generationConfig"]["responseMimeType"],
        "application/json"
    );
    assert_eq!(
        body1["request"]["generationConfig"]["responseJsonSchema"]["properties"]["temp"]["type"],
        "number"
    );
    assert!(
        body1["request"]["generationConfig"]["responseJsonSchema"]
            .get("name")
            .is_none(),
        "json_schema wrapper should be unwrapped"
    );
    assert_eq!(
        body1["request"]["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        4096
    );
    assert_eq!(
        body1["request"]["generationConfig"]["maxOutputTokens"],
        4096 + 8192
    );

    let body2: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(
        body2["request"]["toolConfig"]["functionCallingConfig"]["mode"],
        "NONE"
    );
    assert!(
        body2["request"]["generationConfig"]
            .get("thinkingConfig")
            .is_none(),
        "reasoning_effort=none must not set HIGH thinkingConfig: {}",
        body2["request"]["generationConfig"]
    );
    assert_eq!(
        body2["request"]["generationConfig"]["stopSequences"],
        json!(["HALT"])
    );

    let body3: Value = serde_json::from_slice(&requests[2].body).unwrap();
    assert!(body3["requestId"].as_str().unwrap().ends_with("/1"));

    let body4: Value = serde_json::from_slice(&requests[3].body).unwrap();
    assert_eq!(
        body4["request"]["contents"][0]["parts"][1]["functionResponse"]["name"],
        "get_weather_ide"
    );
}

#[test]
fn upstream_model_resolves_reasoning_tiers_and_parenthesized_suffixes() {
    assert_eq!(
        ob_antigravity::upstream_model("gemini-4-hydrogen", None),
        "gemini-4-hydrogen-high"
    );
    assert_eq!(
        ob_antigravity::upstream_model("gemini-4-hydrogen", Some("low")),
        "gemini-4-hydrogen-low"
    );
    assert_eq!(
        ob_antigravity::upstream_model("gemini-4-hydrogen", Some("medium")),
        "gemini-4-hydrogen-medium"
    );
    assert_eq!(
        ob_antigravity::upstream_model("gemini-4-hydrogen", Some("xhigh")),
        "gemini-4-hydrogen-high"
    );
    assert_eq!(
        ob_antigravity::upstream_model("gemini-3.8-flash", Some("high")),
        "gemini-3.8-flash-high"
    );
    assert_eq!(
        ob_antigravity::upstream_model("gemini-4-hydrogen(low)", None),
        "gemini-4-hydrogen-low"
    );
    assert_eq!(
        ob_antigravity::upstream_model("gemini-4-hydrogen(low)", Some("medium")),
        "gemini-4-hydrogen-medium"
    );
    assert_eq!(
        ob_antigravity::upstream_model("gemini-3.7-flash", Some("low")),
        "gemini-3.7-flash-tiered"
    );
}

#[tokio::test]
async fn non_stream_handles_empty_parts_safety_block_and_reasoning_token_details() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 200)
            .header("content-type", "text/event-stream")
            .chunk(
                sse("data: {\"response\":{\"candidates\":[{\"finishReason\":\"PROHIBITED_CONTENT\"}],\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":0,\"candidatesTokenDetails\":[{\"reasoningTokens\":4}]}}}\n\n"),
                0,
            ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let mut request = chat_request("gemini-4-hydrogen");
    request.extra.insert("stream".into(), json!(false));
    let events = collect(
        provider
            .chat(&make_account(&credential("tok", 3_600_000)), request)
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().any(|event| matches!(
        event,
        ChatEvent::Usage(ob_core::Usage {
            input: 5,
            output: 0,
            cached: 0,
            reasoning: 4,
        })
    )));
    assert!(matches!(
        events.last(),
        Some(ChatEvent::Done(ob_core::FinishReason::ContentFilter))
    ));
}

#[tokio::test]
async fn eof_flushed_stream_error_does_not_leak_done_event() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 200)
            .header("content-type", "text/event-stream")
            // No trailing blank line: flushed only when the stream hits EOF.
            .chunk(
                sse("data: {\"error\":{\"code\":500,\"message\":\"eof boom\"}}"),
                0,
            ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let mut stream = provider
        .chat(
            &make_account(&credential("tok", 3_600_000)),
            chat_request("m"),
        )
        .await
        .unwrap();
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item);
    }
    assert_eq!(
        events.len(),
        2,
        "must end right after the error: {events:?}"
    );
    assert!(matches!(events[0], Ok(ChatEvent::Start { .. })));
    assert!(events[1].is_err());
}

#[tokio::test]
async fn tos_violation_during_catalog_weekly_quota_or_onboarding_returns_banned() {
    let tos_body = r#"{"error":{"code":403,"status":"PERMISSION_DENIED","details":[{"reason":"TOS_VIOLATION","domain":"cloudcode-pa.googleapis.com","metadata":{"appeal_url":"https://forms.gle/secret-token"}}]}}"#;

    // 1. fetchAvailableModels 403 TOS_VIOLATION -> Kind::Banned
    let up1 = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 403).chunk(tos_body, 0),
    ])
    .await
    .unwrap();
    let p1 = make_provider(&up1).await;
    let err1 = p1
        .models(&make_account(&credential("tok", 3_600_000)))
        .await
        .err()
        .unwrap();
    assert_eq!(err1.kind, Kind::Banned);
    assert_eq!(
        err1.code.as_deref(),
        Some("TOS_VIOLATION::[verification-url]")
    );

    // 2. loadCodeAssist 403 TOS_VIOLATION -> Kind::Banned
    let up2 = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:loadCodeAssist", 403).chunk(tos_body, 0),
    ])
    .await
    .unwrap();
    let p2 = make_provider(&up2).await;
    let mut secret: Value = serde_json::from_str(&credential("tok", 3_600_000)).unwrap();
    secret.as_object_mut().unwrap().remove("project_id");
    let mut acc2 = make_account(&secret.to_string());
    acc2.meta = json!({});
    let err2 = p2.chat(&acc2, chat_request("m")).await.err().unwrap();
    assert_eq!(err2.kind, Kind::Banned);

    // 3. retrieveUserQuotaSummary 403 TOS_VIOLATION -> Kind::Banned (not silently Ok(empty))
    let up3 = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(r#"{"models":{}}"#, 0),
        Fixture::new("POST", "/v1internal:retrieveUserQuotaSummary", 403).chunk(tos_body, 0),
    ])
    .await
    .unwrap();
    let p3 = make_provider(&up3).await;
    let err3 = p3
        .quota(&make_account(&credential("tok", 3_600_000)))
        .await
        .err()
        .unwrap();
    assert_eq!(err3.kind, Kind::Banned);
}

#[tokio::test]
async fn thought_signature_retry_returns_retry_error_instead_of_stale_400() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 400).chunk(
            r#"{"error":{"code":400,"status":"INVALID_ARGUMENT","message":"Corrupted thought signature"}}"#,
            0,
        ),
        Fixture::new("POST", STREAM, 403).chunk(
            r#"{"error":{"code":403,"status":"PERMISSION_DENIED","details":[{"reason":"TOS_VIOLATION"}]}}"#,
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let err = provider
        .chat(
            &make_account(&credential("tok", 3_600_000)),
            chat_request("m"),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(err.kind, Kind::Banned);
    assert_eq!(err.upstream_status, Some(403));
}

#[tokio::test]
async fn agy_blob_credential_is_parsed_and_refreshed_when_expired() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"fresh-from-agy","refresh_token":"rot-agy","expires_in":3600}"#,
            0,
        ),
        stream_fixture(),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    // Exact shape `agy` / `agy-profiler` writes to keyring/file.
    let agy_blob = json!({
        "token": {
            "access_token": "expired-agy",
            "token_type": "Bearer",
            "refresh_token": "ref-agy",
            "expiry": "2020-01-01T00:00:00Z"
        },
        "auth_method": "consumer"
    })
    .to_string();
    let parsed = ob_antigravity::Credential::from_secret(
        &ob_core::Secret::new(agy_blob.as_bytes().to_vec()),
        &json!({"project_id": "proj-test"}),
    )
    .expect("agy blob must parse");
    assert_eq!(parsed.refresh_token.as_deref(), Some("ref-agy"));
    assert_eq!(parsed.project_id.as_deref(), Some("proj-test"));

    let account = make_account(&agy_blob);
    collect(provider.chat(&account, chat_request("m")).await.unwrap()).await;
    assert_eq!(upstream.requests()[0].path, "/token");
    assert_eq!(
        upstream.requests()[1].headers.get("authorization").unwrap(),
        "Bearer fresh-from-agy"
    );
}

#[tokio::test]
async fn concurrent_reactive_401_requests_share_one_refresh() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 401).chunk(r#"{"error":{"code":401}}"#, 0),
        Fixture::new("POST", STREAM, 401).chunk(r#"{"error":{"code":401}}"#, 0),
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"fresh-401","refresh_token":"rot-401","expires_in":3600}"#,
            0,
        ),
        Fixture::new("POST", "/token", 400).chunk(r#"{"error":"refresh_token_reused"}"#, 0),
        stream_fixture(),
        stream_fixture(),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    // Token looks unexpired locally, so both requests hit 401 concurrently.
    let account = make_account(&credential("revoked-tok", 3_600_000));
    let (first, second) = tokio::join!(
        provider.chat(&account, chat_request("m")),
        provider.chat(&account, chat_request("m")),
    );
    collect(first.expect("first succeeds after single refresh")).await;
    collect(second.expect("second reuses single refresh without refresh_token_reused")).await;
    let refreshes = upstream
        .requests()
        .iter()
        .filter(|request| request.path == "/token")
        .count();
    assert_eq!(
        refreshes, 1,
        "concurrent 401s must share one refresh POST to avoid refresh_token_reused"
    );
}

#[tokio::test]
async fn models_quota_and_onboarding_refresh_reactively_on_401_and_rotate_honors_lease() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:loadCodeAssist", 401)
            .chunk(r#"{"error":{"code":401}}"#, 0),
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"fresh-onboard","refresh_token":"rot-1","expires_in":3600}"#,
            0,
        ),
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .chunk(r#"{"cloudaicompanionProject":"proj-refreshed"}"#, 0),
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            std::fs::read_to_string("tests/fixtures/available-models.json").unwrap(),
            0,
        ),
        // Manual rotate_credential call
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"manual-rot","refresh_token":"rot-2","expires_in":3600}"#,
            0,
        ),
    ])
    .await
    .unwrap();
    let sink = shared_sink();
    let provider = make_provider(&upstream)
        .await
        .with_credential_sink(sink.clone());
    let mut secret: Value = serde_json::from_str(&credential("revoked", 3_600_000)).unwrap();
    secret.as_object_mut().unwrap().remove("project_id");
    let mut account = make_account(&secret.to_string());
    account.meta = json!({});

    let models = provider
        .models(&account)
        .await
        .expect("401 during onboarding refreshed");
    assert_eq!(models.len(), 2);

    // Manual rotate works for active accounts.
    provider
        .rotate_credential(&account)
        .await
        .expect("rotate succeeds");
    assert!(
        sink.saved
            .lock()
            .unwrap()
            .iter()
            .any(|(_, s, _)| s.contains("manual-rot"))
    );

    // Manual rotate refuses leased accounts without calling upstream.
    let leased = make_provider(&upstream)
        .await
        .with_lease(Arc::new(Lease(AccountId("acc-1".to_string()))));
    let err = leased.rotate_credential(&account).await.err().unwrap();
    assert_eq!(err.kind, Kind::Capacity);

    // retain_accounts drops removed accounts cleanly.
    provider.retain_accounts(&[]);
}

#[tokio::test]
async fn onboarding_sends_client_headers_persists_project_and_skips_pending_cache() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .chunk(r#"{"cloudaicompanionProject":"proj-persisted"}"#, 0),
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            std::fs::read_to_string("tests/fixtures/available-models.json").unwrap(),
            0,
        ),
        // Two separate "pending" import accounts must not share project_cache.
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .chunk(r#"{"cloudaicompanionProject":"proj-pending-a"}"#, 0),
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(r#"{"models":{}}"#, 0),
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .chunk(r#"{"cloudaicompanionProject":"proj-pending-b"}"#, 0),
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(r#"{"models":{}}"#, 0),
    ])
    .await
    .unwrap();
    let sink = shared_sink();
    let provider = make_provider(&upstream)
        .await
        .with_credential_sink(sink.clone());

    let mut secret: Value = serde_json::from_str(&credential("tok", 3_600_000)).unwrap();
    secret.as_object_mut().unwrap().remove("project_id");
    let mut account = make_account(&secret.to_string());
    account.meta = json!({});
    provider.models(&account).await.unwrap();

    let lca = &upstream.requests()[0];
    assert_eq!(
        lca.headers.get("x-client-name").map(String::as_str),
        Some("antigravity")
    );
    assert_eq!(
        lca.headers.get("x-client-version").map(String::as_str),
        Some("1.5.9")
    );

    {
        let saved = sink.saved.lock().unwrap();
        assert_eq!(saved.len(), 1, "discovered project_id must be persisted");
        assert_eq!(
            saved[0]
                .2
                .as_ref()
                .and_then(|m| m.get("project_id"))
                .and_then(Value::as_str),
            Some("proj-persisted")
        );
    }

    // Verification uses a unique `pending-<uuid>` id per attempt (no account row exists yet).
    let mut pending_a = account.clone();
    pending_a.id = AccountId("pending-0b6f".to_string());
    let mut pending_b = account.clone();
    pending_b.id = AccountId("pending-9c21".to_string());
    provider.models(&pending_a).await.unwrap();
    provider.models(&pending_b).await.unwrap();
    assert_eq!(
        sink.saved.lock().unwrap().len(),
        1,
        "a verify account is never saved (it has no row: the store answers NotFound)"
    );

    let fetch_bodies: Vec<Value> = upstream
        .requests()
        .into_iter()
        .filter(|r| r.path == "/v1internal:fetchAvailableModels")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert_eq!(fetch_bodies[1]["project"], "proj-pending-a");
    assert_eq!(fetch_bodies[2]["project"], "proj-pending-b");
}

#[tokio::test]
async fn catalog_filters_internal_extracts_caps_weekly_proto3_zero_and_throttles_quota() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        // 1. models(): filters isInternal:true and extracts supportsImages / supportsThinking
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            r#"{"models":{
                "gemini-4-neon":{"displayName":"Neon","maxInputTokens":128000,"supportsImages":true,"supportsThinking":true},
                "internal-hidden":{"displayName":"Hidden","isInternal":true,"quotaInfo":{"remainingFraction":0.9}}
            }}"#,
            0,
        ),
        // 2. quota(): weekly fallback with Proto3 omitted remainingFraction + future resetTime -> 0.0,
        //    and unmetered bucket (no fraction, no future reset) skipped.
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(r#"{"models":{}}"#, 0),
        Fixture::new("POST", "/v1internal:retrieveUserQuotaSummary", 200).chunk(
            r#"{"groups":[{"displayName":"Gemini","buckets":[
                {"bucketId":"weekly","displayName":"Weekly","window":"weekly","resetTime":"2099-01-01T00:00:00Z"},
                {"bucketId":"5h","displayName":"Five Hour","window":"5h"}
            ]}]}"#,
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let account = make_account(&credential("tok", 3_600_000));

    let models = provider.models(&account).await.unwrap();
    assert_eq!(
        models.len(),
        1,
        "isInternal model must be filtered out: {models:?}"
    );
    assert_eq!(models[0].id, "gemini-4-neon");
    assert_eq!(models[0].caps.vision, ob_core::Cap::Yes);
    assert_eq!(models[0].caps.reasoning, ob_core::Cap::Yes);

    let quota1 = provider.quota(&account).await.unwrap();
    assert_eq!(
        quota1.buckets.len(),
        1,
        "unmetered bucket without fraction or future reset must be skipped: {:?}",
        quota1.buckets
    );
    assert_eq!(quota1.buckets[0].bucket, "week");
    assert_eq!(
        quota1.buckets[0].remaining, 0.0,
        "proto3 omitted remainingFraction with future resetTime means 0%"
    );

    // Calling quota() again immediately reuses the 30 s cache instead of hitting upstream again.
    let before = upstream.requests().len();
    let quota2 = provider.quota(&account).await.unwrap();
    assert_eq!(quota2.buckets.len(), 1);
    assert_eq!(
        upstream.requests().len(),
        before,
        "quota refresh must be throttled to at most once per 30 s per account"
    );
}

#[tokio::test]
async fn login_loopback_validates_early_handles_callbacks_clears_active_and_verifies() {
    use ob_core::login::{LoginStart, LoginState};
    use ob_core::provider::Loginer;

    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"tok-login","refresh_token":"ref-login","expires_in":3600,"id_token":"h.eyJlbWFpbCI6ImxvZ2luQGV4YW1wbGUuY29tIn0.s"}"#, // gitleaks:allow (synthetic id_token)
            0,
        ),
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .chunk(r#"{"cloudaicompanionProject":"proj-verified"}"#, 0),
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            std::fs::read_to_string("tests/fixtures/available-models.json").unwrap(),
            0,
        ),
    ])
    .await
    .unwrap();

    // 1. Missing client_secret must fail BEFORE invoking browser_command.
    let tmp =
        std::env::temp_dir().join(format!("ob-antigravity-login-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let url_file = tmp.join("consent-url.txt");

    let mut missing_cfg = ob_antigravity::AntigravityConfig {
        chat_base: upstream.base_url().to_string(),
        prod_base: upstream.base_url().to_string(),
        oauth_authorization_url: format!("{}/auth", upstream.base_url()),
        oauth_token_url: format!("{}/token", upstream.base_url()),
        client_secret: String::new(),
        egress: Some("direct".to_string()),
        allow_direct: true,
        onboard_delay_ms: 0,
        browser_command: Some(format!(
            "sh -c 'printf \"%s\" \"$1\" > \"{}\"' _",
            url_file.display()
        )),
        ..ob_antigravity::AntigravityConfig::default()
    };
    let missing_provider = ob_antigravity::AntigravityProvider::new(missing_cfg.clone()).unwrap();
    let err = missing_provider
        .start(LoginStart {
            label: None,
            group: None,
            proxy_url: None,
        })
        .await
        .expect_err("missing client secret must fail fast");
    assert_eq!(err.code.as_deref(), Some("oauth_client_secret_missing"));
    assert!(
        !url_file.exists(),
        "browser_command must not run when client_secret is missing"
    );

    // 2. Real loopback callback flow with a synthetic browser_command that records the URL.
    missing_cfg.client_secret = "test-secret".to_string();
    let provider = ob_antigravity::AntigravityProvider::new(missing_cfg).unwrap();
    let attempt = provider
        .start(LoginStart {
            label: Some("main".to_string()),
            group: None,
            proxy_url: None,
        })
        .await
        .unwrap();

    // Concurrent second login must be rejected with 409 login_in_progress.
    let dup = provider
        .start(LoginStart {
            label: None,
            group: None,
            proxy_url: None,
        })
        .await
        .expect_err("concurrent login must be rejected");
    assert_eq!(dup.code.as_deref(), Some("login_in_progress"));
    assert_eq!(dup.upstream_status, Some(409));

    // Wait briefly for the shell command to write the consent URL.
    let mut consent_url = String::new();
    for _ in 0..50 {
        if let Ok(text) = std::fs::read_to_string(&url_file)
            && !text.is_empty()
        {
            consent_url = text;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        consent_url.contains("access_type=offline") && consent_url.contains("prompt=consent"),
        "unexpected consent url: {consent_url}"
    );
    let query = consent_url.split_once('?').unwrap().1;
    let mut redirect_uri = String::new();
    let mut state = String::new();
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "redirect_uri" {
                redirect_uri = v.replace("%3A", ":").replace("%2F", "/");
            } else if k == "state" {
                state = v.to_string();
            }
        }
    }
    assert!(redirect_uri.starts_with("http://127.0.0.1:"));
    let base_loopback = redirect_uri.strip_suffix("/callback").unwrap();
    let http_client = reqwest::Client::new();

    // Wrong path -> 404, still Pending
    let wrong_path = http_client
        .get(format!("{base_loopback}/nope"))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_path.status().as_u16(), 404);
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    // Wrong state -> 400, still Pending
    let wrong_state = http_client
        .get(format!("{redirect_uri}?code=abc&state=wrong"))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_state.status().as_u16(), 400);
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    // Valid callback -> 200, transitions to Done(NewCredential)
    let ok_cb = http_client
        .get(format!("{redirect_uri}?code=good-code&state={state}"))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_cb.status().as_u16(), 200);

    let mut done_cred = None;
    for _ in 0..50 {
        match provider.poll(&attempt.id).await {
            LoginState::Done(cred) => {
                done_cred = Some(cred);
                break;
            }
            LoginState::Pending => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
            LoginState::Failed(err) => panic!("unexpected login failure: {err}"),
        }
    }
    let cred = done_cred.expect("login finished");
    assert_eq!(cred.identity, "login@example.com");

    // Verify runs onboarding + catalog against target egress.
    provider.verify(&cred, None).await.expect("verify succeeds");

    // Starting a SECOND login immediately after completion must NOT fail with 409!
    let _ = std::fs::remove_file(&url_file);
    let second = provider
        .start(LoginStart {
            label: None,
            group: None,
            proxy_url: None,
        })
        .await
        .expect("second login after completion must not be blocked by stale active id");
    provider.cancel(&second.id).await;

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn concurrent_cold_requests_share_one_onboarding_and_preserve_project_across_refresh() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/token", 200).header_delay(40).chunk(
            r#"{"access_token":"fresh-1","refresh_token":"rot-1","expires_in":3600}"#,
            0,
        ),
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .header_delay(40)
            .chunk(r#"{"cloudaicompanionProject":"proj-conc"}"#, 0),
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .header_delay(40)
            .chunk(r#"{"cloudaicompanionProject":"proj-conc"}"#, 0),
        stream_fixture(),
        stream_fixture(),
        // Subsequent rotation after onboarding
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"fresh-2","refresh_token":"rot-2","expires_in":3600}"#,
            0,
        ),
    ])
    .await
    .unwrap();
    let sink = shared_sink();
    let provider = make_provider(&upstream)
        .await
        .with_credential_sink(sink.clone());
    let mut secret: Value = serde_json::from_str(&credential("old", -60_000)).unwrap();
    secret.as_object_mut().unwrap().remove("project_id");
    let mut account = make_account(&secret.to_string());
    account.meta = json!({});

    let (first, second) = tokio::join!(
        provider.chat(&account, chat_request("m")),
        provider.chat(&account, chat_request("m")),
    );
    collect(first.expect("first succeeds")).await;
    collect(second.expect("second succeeds")).await;

    let lcas = upstream
        .requests()
        .iter()
        .filter(|r| r.path == "/v1internal:loadCodeAssist")
        .count();
    assert_eq!(
        lcas, 1,
        "concurrent cold requests must share one loadCodeAssist onboarding call"
    );

    provider
        .rotate_credential(&account)
        .await
        .expect("rotate succeeds");
    let last_saved = sink.saved.lock().unwrap().last().cloned().unwrap();
    let saved_json: Value = serde_json::from_str(&last_saved.1).unwrap();
    assert_eq!(
        saved_json.get("project_id").and_then(Value::as_str),
        Some("proj-conc"),
        "token refresh must preserve onboarded project_id in saved secret"
    );
}

#[tokio::test]
async fn multi_hop_rotation_does_not_replay_revoked_refresh_token_for_stale_snapshot() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"tok-1","refresh_token":"ref-1","expires_in":3600}"#,
            0,
        ),
        stream_fixture(),
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"tok-2","refresh_token":"ref-2","expires_in":3600}"#,
            0,
        ),
        // If the provider replays ref-0, Google answers refresh_token_reused
        Fixture::new("POST", "/token", 400).chunk(r#"{"error":"refresh_token_reused"}"#, 0),
        stream_fixture(),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let stale_s0 = make_account(&credential("tok-0", -60_000));

    // Hop 1: tok-0/ref-0 -> tok-1/ref-1
    collect(provider.chat(&stale_s0, chat_request("m")).await.unwrap()).await;
    // Hop 2: tok-1/ref-1 -> tok-2/ref-2
    provider
        .rotate_credential(&stale_s0)
        .await
        .expect("second rotation succeeds");
    // Stale snapshot S0 arrives again: must reuse tok-2 without replaying ref-0
    collect(
        provider
            .chat(&stale_s0, chat_request("m"))
            .await
            .expect("stale snapshot must reuse tok-2 instead of replaying ref-0"),
    )
    .await;

    let token_posts: Vec<_> = upstream
        .requests()
        .into_iter()
        .filter(|r| r.path == "/token")
        .collect();
    assert_eq!(token_posts.len(), 2, "must not issue a 3rd /token POST");
    let last_chat = upstream
        .requests()
        .into_iter()
        .rfind(|r| r.path == STREAM)
        .unwrap();
    assert_eq!(
        last_chat.headers.get("authorization").map(String::as_str),
        Some("Bearer tok-2")
    );
}

#[tokio::test]
async fn relogin_with_empty_access_token_does_not_reuse_previous_account_token() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"tok-a1","refresh_token":"ref-a1","expires_in":3600}"#,
            0,
        ),
        stream_fixture(),
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"tok-b1","refresh_token":"ref-b1","expires_in":3600}"#,
            0,
        ),
        stream_fixture(),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let acc_a = make_account(
        &json!({
            "access_token": "",
            "refresh_token": "ref-a",
            "expires_at_ms": 0,
            "project_id": "proj-test",
        })
        .to_string(),
    );
    collect(provider.chat(&acc_a, chat_request("m")).await.unwrap()).await;

    // Re-login replaces the credential on the same account id with a brand-new refresh_token
    // and empty access_token.
    let acc_b = make_account(
        &json!({
            "access_token": "",
            "refresh_token": "ref-b",
            "expires_at_ms": 0,
            "project_id": "proj-test",
        })
        .to_string(),
    );
    collect(provider.chat(&acc_b, chat_request("m")).await.unwrap()).await;

    let last_chat = upstream
        .requests()
        .into_iter()
        .rfind(|r| r.path == STREAM)
        .unwrap();
    assert_eq!(
        last_chat.headers.get("authorization").map(String::as_str),
        Some("Bearer tok-b1"),
        "new login with empty access_token must refresh ref-b, not reuse tok-a1"
    );
}

#[tokio::test]
async fn linked_to_agy_meta_is_refused_even_without_external_lease() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![stream_fixture()])
        .await
        .unwrap();
    let provider = make_provider(&upstream).await;
    let mut account = make_account(&credential("tok-linked", 3_600_000));
    account.meta["linked_to_agy"] = json!(true);

    let chat_err = provider
        .chat(&account, chat_request("m"))
        .await
        .err()
        .expect("linked_to_agy account must be refused for chat");
    assert_eq!(chat_err.kind, Kind::Capacity);
    assert_eq!(chat_err.code.as_deref(), Some("account_leased"));

    let models_err = provider
        .models(&account)
        .await
        .expect_err("linked_to_agy account must be refused for models");
    assert_eq!(models_err.code.as_deref(), Some("account_leased"));

    let quota_err = provider
        .quota(&account)
        .await
        .expect_err("linked_to_agy account must be refused for quota");
    assert_eq!(quota_err.code.as_deref(), Some("account_leased"));

    let rotate_err = provider
        .rotate_credential(&account)
        .await
        .expect_err("linked_to_agy account must be refused for rotate");
    assert_eq!(rotate_err.code.as_deref(), Some("account_leased"));
    assert!(upstream.requests().is_empty());
}

struct DynamicLease(Arc<std::sync::atomic::AtomicBool>);
impl AccountLease for DynamicLease {
    fn is_leased(&self, _account: &AccountId) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[tokio::test]
async fn dynamic_lease_acquired_while_waiting_for_refresh_lock_blocks_refresh() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/token", 503)
            .header_delay(60)
            .chunk("busy", 0),
        Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"should-not-happen","refresh_token":"rot","expires_in":3600}"#,
            0,
        ),
    ])
    .await
    .unwrap();
    let leased = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let provider = make_provider(&upstream)
        .await
        .with_lease(Arc::new(DynamicLease(Arc::clone(&leased))));
    let account = make_account(&credential("old", -60_000));

    let flip = {
        let leased = Arc::clone(&leased);
        async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            leased.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    };
    let (r1, r2, _) = tokio::join!(
        provider.chat(&account, chat_request("m")),
        provider.chat(&account, chat_request("m")),
        flip,
    );
    let codes: Vec<_> = [r1.err(), r2.err()]
        .into_iter()
        .flatten()
        .map(|e| e.code)
        .collect();
    assert!(
        codes.iter().any(|c| c.as_deref() == Some("account_leased")),
        "waiter must abort with account_leased once lease activates, got: {codes:?}"
    );
    let token_posts = upstream
        .requests()
        .iter()
        .filter(|r| r.path == "/token")
        .count();
    assert_eq!(
        token_posts, 1,
        "must not issue a second /token POST after lease became active"
    );
}

#[tokio::test]
async fn models_skips_weekly_quota_rpc_and_warms_quota_cache() {
    // 1. models() with no quotaInfo must NOT fire retrieveUserQuotaSummary.
    let up1 = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            r#"{"models":{"gemini-4-neon":{"displayName":"Neon","maxInputTokens":128000}}}"#,
            0,
        ),
        Fixture::new("POST", "/v1internal:retrieveUserQuotaSummary", 200)
            .chunk(r#"{"groups":[]}"#, 0),
    ])
    .await
    .unwrap();
    let p1 = make_provider(&up1).await;
    let account = make_account(&credential("tok", 3_600_000));
    let models = p1.models(&account).await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(
        up1.requests().len(),
        1,
        "models() must not call retrieveUserQuotaSummary when quotaInfo is absent"
    );

    // 2. models() with quotaInfo warms quota_cache so an immediate quota() costs 0 round trips.
    let up2 = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            std::fs::read_to_string("tests/fixtures/available-models.json").unwrap(),
            0,
        ),
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            std::fs::read_to_string("tests/fixtures/available-models.json").unwrap(),
            0,
        ),
    ])
    .await
    .unwrap();
    let p2 = make_provider(&up2).await;
    let _ = p2.models(&account).await.unwrap();
    let quota = p2.quota(&account).await.unwrap();
    assert_eq!(quota.buckets.len(), 2);
    assert_eq!(
        up2.requests().len(),
        1,
        "quota() right after models() must reuse the warmed quota_cache"
    );
}

#[tokio::test]
async fn quota_cache_expires_immediately_when_zero_bucket_reset_passes() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            r#"{"models":{"gemini-4-neon":{"displayName":"Neon","quotaInfo":{"remaining_fraction":0.0,"reset_time":"2020-01-01T00:00:00Z"}}}}"#,
            0,
        ),
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(
            r#"{"models":{"gemini-4-neon":{"displayName":"Neon","quotaInfo":{"remainingFraction":1.0,"resetTime":"2099-01-01T00:00:00Z"}}}}"#,
            0,
        ),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let account = make_account(&credential("tok", 3_600_000));

    let first = provider.quota(&account).await.unwrap();
    assert_eq!(first.buckets.len(), 1);
    assert_eq!(first.buckets[0].remaining, 0.0);

    // Even inside the 30 s cache TTL, a 0% bucket whose resetTime already passed must re-fetch.
    let second = provider.quota(&account).await.unwrap();
    assert_eq!(
        second.buckets[0].remaining, 1.0,
        "cached 0% bucket with passed reset_at_ms must expire immediately"
    );
    assert_eq!(upstream.requests().len(), 2);
}

#[tokio::test]
async fn quota_429_with_reset_metadata_skips_fold_retry_and_maps_to_quota() {
    let body = r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"You have exhausted your capacity on this model. Your quota will reset after 2h30m.","details":[{"metadata":{"quotaResetDelay":"2h30m"}}]}}"#;
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 429).chunk(body, 0),
        Fixture::new("POST", STREAM, 429).chunk(body, 0),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let account = make_account(&credential("tok", 3_600_000));

    let err = provider
        .chat(&account, chat_request("m"))
        .await
        .err()
        .expect("429 quota error");
    assert_eq!(
        upstream.requests().len(),
        1,
        "a quota 429 must never be resent"
    );
    assert_eq!(err.kind, Kind::Quota);
    assert_eq!(err.code.as_deref(), Some("QUOTA_EXHAUSTED"));
    assert_eq!(
        err.retry_after,
        Some(std::time::Duration::from_secs(2 * 3600 + 30 * 60))
    );
}

#[tokio::test]
async fn wrapped_non_stream_error_preserves_structured_classification() {
    let body = r#"{"response":{"error":{"code":403,"status":"PERMISSION_DENIED","details":[{"reason":"TOS_VIOLATION","domain":"cloudcode-pa.googleapis.com","metadata":{"appeal_url":"https://forms.gle/wrapped-tok"}}]}}}"#;
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 200)
            .header("content-type", "text/event-stream")
            .chunk(format!("data: {body}\n\n"), 0),
    ])
    .await
    .unwrap();
    let provider = make_provider(&upstream).await;
    let mut req = chat_request("m");
    req.extra.insert("stream".into(), json!(false));

    // Non-stream clients are served from the stream: the error is its first item.
    let mut stream = provider
        .chat(&make_account(&credential("tok", 3_600_000)), req)
        .await
        .expect("the stream opens");
    let err = loop {
        match stream.next().await {
            Some(Err(error)) => break error,
            Some(Ok(_)) => continue,
            None => panic!("wrapped error must fail"),
        }
    };
    assert_eq!(err.kind, Kind::Banned);
    assert_eq!(
        err.code.as_deref(),
        Some("TOS_VIOLATION::[verification-url]")
    );
}

#[tokio::test]
async fn duplicate_clean_tool_call_ids_and_non_object_args_translate_correctly() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![stream_fixture()])
        .await
        .unwrap();
    let provider = make_provider(&upstream).await;
    let mut req = chat_request("gemini-4-hydrogen");
    req.tools = Some(vec![json!({
        "type": "function",
        "function": {"name": "lookup", "parameters": {"type": "object", "properties": {}}}
    })]);
    req.messages.push(Message {
        role: Role::Assistant,
        content: json!(""),
        name: None,
        tool_calls: Some(vec![
            json!({"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"k\":1}"}}),
            json!({"id":"call_1","type":"function","function":{"name":"lookup","arguments":"null"}}),
        ]),
        tool_call_id: None,
        reasoning_content: None,
    });
    req.messages.push(Message {
        role: Role::Tool,
        content: json!("{\"v\":1}"),
        name: None,
        tool_calls: None,
        tool_call_id: Some("call_1".to_string()),
        reasoning_content: None,
    });
    req.messages.push(Message {
        role: Role::Tool,
        content: json!("{\"v\":2}"),
        name: None,
        tool_calls: None,
        tool_call_id: Some("call_1".to_string()),
        reasoning_content: None,
    });

    collect(
        provider
            .chat(&make_account(&credential("tok", 3_600_000)), req)
            .await
            .unwrap(),
    )
    .await;

    let body: Value = serde_json::from_slice(&upstream.requests()[0].body).unwrap();
    let model_parts = body["request"]["contents"][1]["parts"].as_array().unwrap();
    assert_eq!(model_parts[0]["functionCall"]["id"], "call_1");
    assert_eq!(model_parts[1]["functionCall"]["id"], "call_1-2");
    assert!(
        model_parts[1]["functionCall"]["args"].is_object(),
        "non-object JSON arguments must be coerced to an empty object, got: {}",
        model_parts[1]["functionCall"]["args"]
    );

    let tool_parts = body["request"]["contents"][2]["parts"].as_array().unwrap();
    assert_eq!(tool_parts[0]["functionResponse"]["id"], "call_1");
    assert_eq!(
        tool_parts[1]["functionResponse"]["id"], "call_1-2",
        "second duplicate clean tool_call_id must map to call_1-2, not call_1"
    );
}

#[derive(Default)]
struct FakeSwitch {
    paused: std::sync::Mutex<Vec<ob_antigravity::LaneTrip>>,
    resumed: std::sync::atomic::AtomicBool,
}
impl ob_antigravity::LaneSwitch for FakeSwitch {
    fn paused(&self, trip: &ob_antigravity::LaneTrip) {
        self.paused.lock().unwrap().push(trip.clone());
    }
    fn resumed(&self) -> bool {
        self.resumed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn second_account() -> ob_core::Account {
    let mut account = make_account(&credential("tok-b", 3_600_000));
    account.id = AccountId("acc-2".to_string());
    account
}

/// Round 6: the first ban signal on any account pauses every account of the lane, for chat,
/// catalog, quota and rotation, until the owner resumes it. Nothing reaches Google meanwhile.
#[tokio::test]
async fn a_ban_signal_pauses_the_whole_lane_until_the_owner_resumes() {
    for body in [
        r#"{"error":{"code":403,"status":"PERMISSION_DENIED","details":[{"reason":"TOS_VIOLATION","domain":"cloudcode-pa.googleapis.com"}]}}"#,
        r#"{"error":{"code":403,"status":"PERMISSION_DENIED","details":[{"reason":"VALIDATION_REQUIRED"}]}}"#,
    ] {
        let upstream = ob_core::testkit::FakeUpstream::start(vec![
            Fixture::new("POST", STREAM, 403).chunk(body, 0),
            stream_fixture(),
        ])
        .await
        .unwrap();
        let switch = Arc::new(FakeSwitch::default());
        let breaker = Arc::new(ob_antigravity::LaneBreaker::new(
            Some(switch.clone() as Arc<dyn ob_antigravity::LaneSwitch>),
            None,
        ));
        let provider = make_provider(&upstream).await.with_breaker(breaker);
        let first = make_account(&credential("tok", 3_600_000));
        let error = provider
            .chat(&first, chat_request("m"))
            .await
            .err()
            .unwrap();
        assert!(matches!(error.kind, Kind::Banned | Kind::Auth));
        {
            let paused = switch.paused.lock().unwrap();
            assert_eq!(paused.len(), 1, "one alert per pause");
            assert_eq!(paused[0].account, first.id);
        }

        let other = second_account();
        let refusals = [
            provider.chat(&other, chat_request("m")).await.err(),
            provider.models(&other).await.err(),
            provider.quota(&other).await.err(),
            provider.rotate_credential(&other).await.err(),
            provider.chat(&first, chat_request("m")).await.err(),
        ];
        for refusal in refusals {
            assert_eq!(refusal.unwrap().code.as_deref(), Some("lane_paused"));
        }
        assert_eq!(
            upstream.requests().len(),
            1,
            "nothing may reach Google while paused"
        );
        assert_eq!(switch.paused.lock().unwrap().len(), 1);

        switch
            .resumed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        collect(provider.chat(&other, chat_request("m")).await.unwrap()).await;
        assert_eq!(upstream.requests().len(), 2);
    }
}

/// A ToS flag that arrives as an in-stream error frame trips the breaker as well.
#[tokio::test]
async fn an_in_stream_ban_frame_pauses_the_lane() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", STREAM, 200)
            .header("content-type", "text/event-stream")
            .chunk(
                "data: {\"error\":{\"code\":403,\"status\":\"PERMISSION_DENIED\",\"details\":[{\"reason\":\"TOS_VIOLATION\",\"domain\":\"cloudcode-pa.googleapis.com\"}]}}\n\n",
                0,
            ),
    ])
    .await
    .unwrap();
    let switch = Arc::new(FakeSwitch::default());
    let breaker = Arc::new(ob_antigravity::LaneBreaker::new(
        Some(switch.clone() as Arc<dyn ob_antigravity::LaneSwitch>),
        None,
    ));
    let provider = make_provider(&upstream).await.with_breaker(breaker);
    let mut stream = provider
        .chat(
            &make_account(&credential("tok", 3_600_000)),
            chat_request("m"),
        )
        .await
        .unwrap();
    while let Some(item) = stream.next().await {
        if item.is_err() {
            break;
        }
    }
    assert_eq!(switch.paused.lock().unwrap().len(), 1);
    let refusal = provider
        .chat(&second_account(), chat_request("m"))
        .await
        .err()
        .unwrap();
    assert_eq!(refusal.code.as_deref(), Some("lane_paused"));
    assert_eq!(upstream.requests().len(), 1);
}

/// A pause persisted before a restart keeps the lane closed after it.
#[tokio::test]
async fn a_persisted_pause_survives_a_restart() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![stream_fixture()])
        .await
        .unwrap();
    let switch = Arc::new(FakeSwitch::default());
    let breaker = Arc::new(ob_antigravity::LaneBreaker::new(
        Some(switch.clone() as Arc<dyn ob_antigravity::LaneSwitch>),
        Some(ob_antigravity::LaneTrip {
            account: AccountId("acc-1".to_string()),
            code: "TOS_VIOLATION".to_string(),
            at_ms: 0,
        }),
    ));
    let provider = make_provider(&upstream).await.with_breaker(breaker);
    let refusal = provider
        .chat(&second_account(), chat_request("m"))
        .await
        .err()
        .unwrap();
    assert_eq!(refusal.code.as_deref(), Some("lane_paused"));
    assert!(upstream.requests().is_empty());
}

fn account_without_project() -> ob_core::Account {
    let mut secret: Value = serde_json::from_str(&credential("tok", 3_600_000)).unwrap();
    secret.as_object_mut().unwrap().remove("project_id");
    let mut account = make_account(&secret.to_string());
    account.meta = json!({"email": "owner@example.com"});
    account
}

/// Round 6: a lease taken while a quota poll or a catalog call is waiting on onboarding stops
/// it before the next RPC; the account is never polled once agy owns it.
#[tokio::test]
async fn a_lease_taken_mid_poll_stops_before_the_next_rpc() {
    // Phase 1: loadCodeAssist answers a project after the lease is taken.
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .header_delay(80)
            .chunk(r#"{"cloudaicompanionProject":"proj-x"}"#, 0),
        Fixture::new("POST", "/v1internal:fetchAvailableModels", 200).chunk(r#"{"models":{}}"#, 0),
    ])
    .await
    .unwrap();
    let leased = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let provider = make_provider(&upstream)
        .await
        .with_lease(Arc::new(DynamicLease(Arc::clone(&leased))));
    let flip = {
        let leased = Arc::clone(&leased);
        async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            leased.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    };
    let account = account_without_project();
    let (polled, _) = tokio::join!(provider.quota(&account), flip);
    assert_eq!(
        polled.err().unwrap().code.as_deref(),
        Some("account_leased")
    );
    let paths: Vec<String> = upstream.requests().iter().map(|r| r.path.clone()).collect();
    assert_eq!(paths, vec!["/v1internal:loadCodeAssist".to_string()]);

    // Phase 2: loadCodeAssist has no project yet; onboardUser must not follow a new lease.
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        Fixture::new("POST", "/v1internal:loadCodeAssist", 200)
            .header_delay(80)
            .chunk(
                r#"{"allowedTiers":[{"id":"free-tier","isDefault":true}]}"#,
                0,
            ),
        Fixture::new("POST", "/v1internal:onboardUser", 200).chunk(
            r#"{"done":true,"response":{"cloudaicompanionProject":{"id":"proj-y"}}}"#,
            0,
        ),
    ])
    .await
    .unwrap();
    let leased = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let provider = make_provider(&upstream)
        .await
        .with_lease(Arc::new(DynamicLease(Arc::clone(&leased))));
    let flip = {
        let leased = Arc::clone(&leased);
        async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            leased.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    };
    let account = account_without_project();
    let (listed, _) = tokio::join!(provider.models(&account), flip);
    assert_eq!(
        listed.err().unwrap().code.as_deref(),
        Some("account_leased")
    );
    let paths: Vec<String> = upstream.requests().iter().map(|r| r.path.clone()).collect();
    assert_eq!(paths, vec!["/v1internal:loadCodeAssist".to_string()]);
}

/// A host without a display (bbserver) signs in through any browser: the dashboard shows the
/// consent link and the operator pastes back the loopback address Google redirects to.
#[tokio::test]
async fn remote_login_completes_from_the_pasted_redirect_address() {
    use ob_core::login::{LoginFlow, LoginStart, LoginState};
    use ob_core::provider::Loginer;

    let upstream =
        ob_core::testkit::FakeUpstream::start(vec![Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"tok-remote","refresh_token":"ref-remote","expires_in":3600,"id_token":"h.eyJlbWFpbCI6ImxvZ2luQGV4YW1wbGUuY29tIn0.s"}"#, // gitleaks:allow (synthetic id_token)
            0,
        )])
        .await
        .unwrap();
    let tmp = std::env::temp_dir().join(format!("ob-antigravity-remote-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let browser_file = tmp.join("browser-opened.txt");
    let provider = ob_antigravity::AntigravityProvider::new(ob_antigravity::AntigravityConfig {
        chat_base: upstream.base_url().to_string(),
        prod_base: upstream.base_url().to_string(),
        oauth_authorization_url: format!("{}/auth", upstream.base_url()),
        oauth_token_url: format!("{}/token", upstream.base_url()),
        client_secret: "test-secret".to_string(),
        egress: Some("direct".to_string()),
        allow_direct: true,
        onboard_delay_ms: 0,
        browser_command: Some(format!(
            "sh -c 'printf \"%s\" \"$1\" > \"{}\"' _",
            browser_file.display()
        )),
        ..ob_antigravity::AntigravityConfig::default()
    })
    .unwrap();
    assert!(provider.signs_in_remotely());

    let attempt = provider
        .start_remote(LoginStart {
            label: Some("remote".to_string()),
            group: None,
            proxy_url: None,
        })
        .await
        .unwrap();
    let LoginFlow::Redirect { auth_url } = attempt.flow.clone() else {
        panic!(
            "remote login must hand back the consent link, got {:?}",
            attempt.flow
        );
    };
    assert!(auth_url.starts_with(&format!("{}/auth?", upstream.base_url())));
    assert!(auth_url.contains("access_type=offline") && auth_url.contains("prompt=consent"));
    let query = auth_url.split_once('?').unwrap().1;
    let param = |name: &str| {
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
            .unwrap()
            .replace("%3A", ":")
            .replace("%2F", "/")
    };
    let redirect_uri = param("redirect_uri");
    let state = param("state");
    assert!(redirect_uri.starts_with("http://127.0.0.1:") && redirect_uri.ends_with("/callback"));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !browser_file.exists(),
        "a remote login must not open a browser on the host"
    );
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    // Text that is not the redirect address, or another login's address, changes nothing.
    let garbage = provider.complete(&attempt.id, "hello").await.unwrap_err();
    assert_eq!(garbage.code.as_deref(), Some("login_paste_invalid"));
    let wrong = provider
        .complete(&attempt.id, &format!("{redirect_uri}?state=other&code=abc"))
        .await
        .unwrap_err();
    assert_eq!(wrong.code.as_deref(), Some("login_state_mismatch"));
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));
    assert!(
        upstream.requests().is_empty(),
        "no token exchange before a valid paste"
    );

    // The real address (pasted with surrounding spaces) finishes the login.
    provider
        .complete(
            &attempt.id,
            &format!("  {redirect_uri}?state={state}&code=4%2Fgood-code&scope=email  \n"),
        )
        .await
        .unwrap();
    let LoginState::Done(credential) = provider.poll(&attempt.id).await else {
        panic!("login must be done after a valid paste");
    };
    assert_eq!(credential.identity, "login@example.com");
    let token_request = &upstream.requests()[0];
    let body = String::from_utf8_lossy(&token_request.body);
    assert!(body.contains("code=4%2Fgood-code"), "token body: {body}");
    assert!(body.contains(&format!(
        "redirect_uri={}",
        param_raw(query, "redirect_uri")
    )));

    // A second paste after the login finished is refused.
    let again = provider
        .complete(&attempt.id, &format!("{redirect_uri}?state={state}&code=x"))
        .await
        .unwrap_err();
    assert_eq!(again.code.as_deref(), Some("login_finished"));

    // Google's own cancel (error=access_denied) fails the attempt.
    let cancelled = provider.start_remote(LoginStart::default()).await.unwrap();
    let LoginFlow::Redirect { auth_url } = cancelled.flow.clone() else {
        panic!("expected redirect flow");
    };
    let q = auth_url.split_once('?').unwrap().1;
    let s = q.split('&').find_map(|p| p.strip_prefix("state=")).unwrap();
    provider
        .complete(
            &cancelled.id,
            &format!("http://127.0.0.1:1/callback?error=access_denied&state={s}"),
        )
        .await
        .unwrap();
    assert!(matches!(
        provider.poll(&cancelled.id).await,
        LoginState::Failed(_)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
}

fn param_raw<'a>(query: &'a str, name: &str) -> &'a str {
    query
        .split('&')
        .find_map(|pair| {
            pair.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('='))
        })
        .unwrap()
}

/// Without a background job one request about every 50 minutes refreshed the OAuth token
/// inline and waited for the credential save. The job renews a token with less than 15
/// minutes left, and leaves alone a token with time to spare and an account leased to agy.
#[tokio::test]
async fn the_refresh_job_renews_a_token_inside_the_lead_window() {
    let upstream =
        ob_core::testkit::FakeUpstream::start(vec![Fixture::new("POST", "/token", 200).chunk(
            r#"{"access_token":"fresh","refresh_token":"rotated","expires_in":3600}"#,
            0,
        )])
        .await
        .unwrap();
    let sink = shared_sink();
    let provider = make_provider(&upstream)
        .await
        .with_credential_sink(sink.clone())
        .into_shared();
    let with_id = |id: &str, secret: String| {
        let mut account = make_account(&secret);
        account.id = AccountId(id.to_string());
        account
    };
    // 12 minutes left: valid for a request (10-minute lead), inside the job's 15.
    let due = with_id("acc-due", credential("old", 12 * 60_000));
    let later = with_id("acc-later", credential("later", 60 * 60_000));
    let mut leased = with_id("acc-leased", credential("leased", 12 * 60_000));
    leased.meta["linked_to_agy"] = json!(true);
    provider.retain_accounts(&[due, later, leased]);

    let spec = provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "antigravity_token_refresh")
        .expect("the refresh job is scheduled");
    assert_eq!(spec.every, std::time::Duration::from_secs(5 * 60));
    spec.job.run().await.unwrap();

    let token_calls = || {
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/token")
            .count()
    };
    assert_eq!(token_calls(), 1, "only the due account is refreshed");
    {
        let saved = sink.saved.lock().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].0, AccountId("acc-due".to_string()));
        assert!(saved[0].1.contains("\"refresh_token\":\"rotated\""));
    }
    // The renewed token has an hour left: the next tick spends nothing.
    spec.job.run().await.unwrap();
    assert_eq!(token_calls(), 1);
}
