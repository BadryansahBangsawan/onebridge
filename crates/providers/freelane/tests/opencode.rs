#![allow(clippy::unwrap_used)]
//! OpenCode wire quirks (PRD §5.6.1).
use ob_core::Provider;

mod common;

use ob_core::Kind;
use ob_core::testkit::FakeUpstream;
use serde_json::{Value, json};

fn header<'a>(request: &'a ob_core::testkit::RecordedRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

#[tokio::test]
async fn the_request_carries_the_anonymous_session_fingerprint_and_tools() {
    let fixture = common::sse_fixture("POST", "/oc/chat/completions", "big-pickle");
    let upstream = FakeUpstream::start(vec![fixture]).await.unwrap();
    let mut config = common::config(upstream.base_url());
    config.user_agent = "omp/1.0 deepseek-harness".to_string();
    let provider = ob_freelane::FreelaneProvider::new(config).unwrap();
    let account = common::account(&provider);

    let mut request = common::request("opencode/big-pickle");
    request.conversation_key = Some("conversation-1".to_string());
    // The caller's own bash tool arrives with an empty schema.
    request.tools = Some(vec![json!({
        "type": "function",
        "function": { "name": "bash", "parameters": { "type": "object", "properties": {} } }
    })]);
    let events = common::collect(provider.chat(&account, request).await.unwrap()).await;
    assert!(
        events.iter().all(Result::is_ok),
        "stream should be healthy: {events:?}"
    );

    let recorded = upstream
        .wait_for_request(std::time::Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(recorded.path, "/oc/chat/completions");
    assert_eq!(header(&recorded, "authorization"), Some("Bearer public"));
    assert_eq!(header(&recorded, "x-opencode-client"), Some("cli"));

    let session = header(&recorded, "x-opencode-session").unwrap();
    assert_eq!(header(&recorded, "x-opencode-session-id"), Some(session));
    assert_eq!(header(&recorded, "x-session-affinity"), Some(session));
    assert_eq!(header(&recorded, "x-session-id"), Some(session));
    let tail = session.strip_prefix("ses_").expect("ses_ prefix");
    assert_eq!(tail.len(), 12);
    assert!(tail.chars().all(|c| c.is_ascii_hexdigit()));

    let user_agent = header(&recorded, "user-agent").unwrap();
    assert!(!user_agent.to_ascii_lowercase().contains("deepseek-harness"));
    assert!(user_agent.contains("dsh"));

    let body: Value = serde_json::from_slice(&recorded.body).unwrap();
    assert_eq!(body["model"], json!("big-pickle"));
    assert_eq!(body["stream"], json!(true));
    let tools = body["tools"].as_array().unwrap();
    for name in ["bash", "read"] {
        let tool = tools
            .iter()
            .find(|tool| tool.pointer("/function/name") == Some(&json!(name)))
            .unwrap_or_else(|| panic!("missing tool {name}"));
        let properties = tool.pointer("/function/parameters/properties").unwrap();
        assert!(properties.as_object().is_some_and(|p| !p.is_empty()));
    }
}

#[tokio::test]
async fn a_conversation_keeps_one_session_across_requests() {
    let fixture = common::sse_fixture("POST", "/oc/chat/completions", "big-pickle");
    let upstream = FakeUpstream::start(vec![fixture]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    for _ in 0..2 {
        let mut request = common::request("opencode/big-pickle");
        request.conversation_key = Some("same-conversation".to_string());
        let _ = common::collect(provider.chat(&account, request).await.unwrap()).await;
    }
    let requests = upstream.requests();
    assert_eq!(requests.len(), 2);
    let first = header(&requests[0], "x-opencode-session");
    assert_eq!(first, header(&requests[1], "x-opencode-session"));
}

#[tokio::test]
async fn a_region_403_maps_to_rate_limit() {
    let body = json!({"error": {"type": "RegionError", "message": "not available in your region"}});
    let upstream = FakeUpstream::start(vec![common::json_fixture(
        "POST",
        "/oc/chat/completions",
        403,
        body,
    )])
    .await
    .unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);
    let error =
        common::expect_error(&provider, &account, common::request("opencode/big-pickle")).await;
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("region_unavailable"));
}

#[tokio::test]
async fn a_quota_429_clamps_retry_after_and_never_invents_one() {
    let clamped = ob_core::testkit::Fixture::new("POST", "/oc/chat/completions", 429)
        .header("retry-after", "7200")
        .request_body(json!({ "model": "big-pickle" }))
        .chunk(
            json!({"error": {"type": "FreeUsageLimitError"}}).to_string(),
            0,
        );
    let bare = ob_core::testkit::Fixture::new("POST", "/oc/chat/completions", 429)
        .request_body(json!({ "model": "big-pickle" }))
        .chunk(
            json!({"error": {"type": "FreeUsageLimitError"}}).to_string(),
            0,
        );
    let upstream = FakeUpstream::start(vec![clamped, bare]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let error =
        common::expect_error(&provider, &account, common::request("opencode/big-pickle")).await;
    assert_eq!(error.kind, Kind::Quota);
    assert_eq!(
        error.retry_after,
        Some(std::time::Duration::from_secs(1800))
    );

    let error =
        common::expect_error(&provider, &account, common::request("opencode/big-pickle")).await;
    assert_eq!(error.kind, Kind::Quota);
    assert_eq!(error.retry_after, None);
}
