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

#[tokio::test]
async fn bare_opencode_free_ids_and_effort_suffixes_route_to_opencode() {
    let iceman = common::sse_fixture("POST", "/oc/chat/completions", "iceman-free");
    let big_pickle = common::sse_fixture("POST", "/oc/chat/completions", "big-pickle");
    let upstream = FakeUpstream::start(vec![iceman, big_pickle]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    // Bare OFM id `iceman-free` (9router strips `ofm/` before /p/free/v1).
    let events = common::collect(
        provider
            .chat(&account, common::request("iceman-free"))
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().all(Result::is_ok), "{events:?}");

    // Bare id with trailing thinking suffix `big-pickle(high)`.
    let events = common::collect(
        provider
            .chat(&account, common::request("big-pickle(high)"))
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().all(Result::is_ok), "{events:?}");

    let requests = upstream.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/oc/chat/completions");
    let first_body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(first_body["model"], json!("iceman-free"));

    assert_eq!(requests[1].path, "/oc/chat/completions");
    let second_body: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(second_body["model"], json!("big-pickle"));
}

#[tokio::test]
async fn opencode_catalog_discovers_free_pattern_and_enriches_capabilities() {
    let listing = common::json_fixture(
        "GET",
        "/oc/models",
        200,
        json!({
            "data": [
                {"id": "iceman-free"},
                {"id": "brand-new-free"},
                {"id": "deepseek-v4.1-flash-free", "context_length": 1_048_576},
                {"id": "paid-pro-model"}
            ]
        }),
    );
    let upstream = FakeUpstream::start(vec![listing]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let models = provider.models(&account).await.unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "opencode/iceman-free",
            "opencode/brand-new-free",
            "opencode/deepseek-v4.1-flash-free",
        ]
    );
    let iceman = &models[0];
    assert_eq!(iceman.display.as_deref(), Some("Iceman"));
    assert_eq!(iceman.context, Some(262_144));
    assert_eq!(iceman.caps.vision, ob_core::Cap::No);
    assert_eq!(iceman.caps.reasoning, ob_core::Cap::Yes);

    // Continuity ceiling (#744): free deepseek is capped to 200_000 even when upstream advertises 1M.
    let deepseek = &models[2];
    assert_eq!(deepseek.context, Some(200_000));
    assert_eq!(deepseek.caps.vision, ob_core::Cap::Yes);
}

#[tokio::test]
async fn paid_opencode_models_are_not_listed_and_fail_fast_without_upstream_call() {
    let listing = common::json_fixture(
        "GET",
        "/oc/models",
        200,
        json!({
            "data": [
                {"id": "iceman-free"},
                {"id": "explicit-paid-free", "isFree": false},
                {"id": "moonshotai/kimi-k3.1-pro", "isFree": true},
                {"id": "claude-opus-4-6"}
            ]
        }),
    );
    let upstream = FakeUpstream::start(vec![listing]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let models = provider.models(&account).await.unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["opencode/iceman-free"]);

    let before_chat = upstream.requests().len();
    for paid in [
        "opencode/claude-opus-4-6",
        "claude-opus-4-6",
        "opencode/kimi-k3.1-pro",
        "opencode/explicit-paid-free",
    ] {
        let error = common::expect_error(&provider, &account, common::request(paid)).await;
        assert_eq!(error.kind, Kind::BadRequest, "expected 400 for {paid}");
        assert_eq!(error.http_status(), 400, "expected HTTP 400 for {paid}");
        assert_eq!(
            error.code.as_deref(),
            Some("paid_model_auth_required"),
            "expected paid_model_auth_required for {paid}"
        );
    }
    assert_eq!(
        upstream.requests().len(),
        before_chat,
        "paid OpenCode models must not hit upstream"
    );
}

#[tokio::test]
async fn every_listed_model_and_bare_alias_routes_to_its_exact_upstream_wire_id() {
    let oc_listing = common::json_fixture(
        "GET",
        "/oc/models",
        200,
        json!({
            "data": [
                {"id": "opencode/big-pickle"},
                {"id": "nemotron-3.5-lightning-free"},
                {"id": "mimo-v2.6-flash-free"},
                {"id": "special-anon", "isFree": true}
            ]
        }),
    );
    let kilo_listing = common::json_fixture(
        "GET",
        "/models",
        200,
        json!({
            "data": [
                {"id": "kilo-auto/free", "isFree": true},
                {"id": "stealth/tinsel-alpha", "isFree": true},
                {"id": "opencode/iceman:free", "isFree": true}
            ]
        }),
    );
    let upstream = FakeUpstream::start(vec![
        oc_listing,
        kilo_listing,
        common::sse_fixture("POST", "/oc/chat/completions", "big-pickle"),
        common::sse_fixture(
            "POST",
            "/oc/chat/completions",
            "nemotron-3.5-lightning-free",
        ),
        common::sse_fixture("POST", "/oc/chat/completions", "mimo-v2.6-flash-free"),
        common::sse_fixture("POST", "/oc/chat/completions", "special-anon"),
        common::sse_fixture("POST", "/chat/completions", "kilo-auto/free"),
        common::sse_fixture("POST", "/chat/completions", "stealth/tinsel-alpha"),
        common::sse_fixture("POST", "/chat/completions", "opencode/iceman:free"),
    ])
    .await
    .unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let models = provider.models(&account).await.unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "opencode/big-pickle",
            "opencode/nemotron-3.5-lightning-free",
            "opencode/mimo-v2.6-flash-free",
            "opencode/special-anon",
            "kilo-auto/free",
            "stealth/tinsel-alpha",
            "opencode/iceman:free",
        ]
    );

    // The OpenCode listing GET carries anonymous auth + OpenCode user-agent.
    let listing_req = upstream
        .requests()
        .into_iter()
        .find(|r| r.path == "/oc/models")
        .expect("opencode /models request");
    assert_eq!(header(&listing_req, "authorization"), Some("Bearer public"));
    assert!(
        header(&listing_req, "user-agent").is_some_and(|ua| ua.starts_with("opencode/")),
        "expected opencode user-agent on /models: {:?}",
        listing_req.headers
    );

    // Every listed id must round-trip cleanly without 404.
    for id in &ids {
        let events = common::collect(
            provider
                .chat(&account, common::request(id))
                .await
                .unwrap_or_else(|e| panic!("listed id `{id}` failed: {e}")),
        )
        .await;
        assert!(
            events.iter().all(Result::is_ok),
            "listed id `{id}`: {events:?}"
        );
    }

    // Bare OpenCode ids and legacy ofm/free-prefixed ids route to their exact wire ids too.
    for alias in [
        "nemotron-3.5-lightning-free",
        "mimo-v2.6-flash-free",
        "special-anon",
        "ofm/nemotron-3.5-lightning-free",
        "free/kilo-auto/free",
        "free/opencode/big-pickle",
    ] {
        let events = common::collect(
            provider
                .chat(&account, common::request(alias))
                .await
                .unwrap_or_else(|e| panic!("alias `{alias}` failed: {e}")),
        )
        .await;
        assert!(
            events.iter().all(Result::is_ok),
            "alias `{alias}`: {events:?}"
        );
    }
}
