#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Parity with freecode-bridge: the recorded Messages stream, the error
//! mapping, the 401 refresh, the catalogue cache and the DPoP identity headers.

mod common;

use std::time::Duration;

use common::{EXPIRED, FRESH, RecordingSink, account, body_of, fixture, provider};
use futures::StreamExt;
use ob_core::{
    ChatError, ChatEvent, ChatRequest, FinishReason, Kind, Message, Provider, Role, Usage,
    testkit::{ContractCase, ContractSuite, FakeUpstream, contract_request, contract_with},
};
use serde_json::json;

/// The upstream stream in `fixtures/stream.json`, as the old bridge's
/// TestStreamTranslatorEmitsOpenAIChunks exercises it.
#[tokio::test]
async fn stream_matches_the_old_bridge_translation() {
    let upstream = FakeUpstream::start(vec![fixture("stream.json")])
        .await
        .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let events = provider
        .chat(&acc, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
    assert_eq!(
        events,
        vec![
            ChatEvent::Start {
                served_model: "contract".into()
            },
            ChatEvent::Delta("Hel".into()),
            ChatEvent::Delta("lo".into()),
            ChatEvent::ToolCall {
                index: 0,
                id: Some("toolu_9".into()),
                name: Some("lookup".into()),
                arguments: String::new(),
            },
            ChatEvent::ToolCall {
                index: 0,
                id: None,
                name: None,
                arguments: "{\"q\":\"x\"}".into(),
            },
            ChatEvent::Usage(Usage {
                input: 5,
                output: 9,
                cached: 3,
                reasoning: 0,
            }),
            ChatEvent::Done(FinishReason::ToolCalls),
        ]
    );

    let requests = upstream.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/api/workspace/inference/v1/messages");
    // Identity headers every request must carry (PRD §5.6.1).
    assert_eq!(request.headers["user-agent"], "FreeCode/0.1.0-rc.1944");
    assert_eq!(request.headers["x-freecode-version"], "0.1.0-rc.1944");
    assert_eq!(request.headers["x-freecode-platform"], "darwin");
    assert_eq!(request.headers["x-freecode-architecture"], "arm64");
    assert_eq!(
        request.headers["x-freecode-device-label"],
        "Freecode terminal"
    );
    assert_eq!(
        request.headers["x-freecode-installation"],
        common::INSTALLATION
    );
    assert_eq!(request.headers["x-freecode-machine-identity"], "payload-1");
    assert_eq!(request.headers["authorization"], "DPoP old-token");
    assert!(request.headers["dpop"].split('.').count() == 3);
    assert_eq!(
        request.headers["x-freecode-conversation"].len(),
        32,
        "conversation id is 32 hex characters"
    );
    let created_at = &request.headers["x-freecode-conversation-created-at"];
    assert_eq!(
        created_at.len(),
        24,
        "conversation timestamp must be YYYY-MM-DDTHH:MM:SS.mmmZ, got {created_at:?}"
    );
    assert!(
        created_at.ends_with('Z') && !created_at.contains("Z."),
        "conversation timestamp must not contain a doubled Z: {created_at:?}"
    );
    assert_eq!(
        created_at.as_bytes()[19],
        b'.',
        "milliseconds separator at index 19: {created_at:?}"
    );

    let body = body_of(request);
    assert_eq!(body["model"], "contract");
    assert_eq!(body["max_tokens"], 32);
    assert_eq!(body["stream"], true);
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"][0]["text"], "contract check");
}

#[tokio::test]
async fn contract_suite_passes_for_stream_and_errors() {
    let upstream = FakeUpstream::start(vec![
        fixture("stream.json"),
        fixture("rate_limit.json"),
        fixture("server_error.json"),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    // The default contract case uses model "contract"; the error cases use their
    // own model names, which the fixture bodies do not constrain.
    let suite = ContractSuite::new()
        .with_case(ContractCase::stream(
            "normal answer",
            contract_request("contract"),
        ))
        .with_case(ContractCase::error(
            "rate limit",
            contract_request("limited"),
            Kind::RateLimit,
        ))
        .with_case(ContractCase::error(
            "upstream 5xx",
            contract_request("broken"),
            Kind::Upstream,
        ));
    contract_with(&provider, &acc, &suite).await;
}

#[tokio::test]
async fn dropping_the_stream_closes_the_upstream_request() {
    let upstream = FakeUpstream::start(vec![fixture("stall.json")])
        .await
        .unwrap();
    let probe = std::sync::Arc::new(upstream);
    let provider = provider(probe.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);
    let cancel: std::sync::Arc<dyn ob_core::testkit::CancelProbe> = probe;
    let suite = ContractSuite::new()
        .with_case(ContractCase::drop_closes_upstream(
            "client disconnect",
            contract_request("drop"),
        ))
        .with_cancel_probe(cancel)
        .with_cancel_timeout(Duration::from_secs(2));
    contract_with(&provider, &acc, &suite).await;
}

#[tokio::test]
async fn a_401_refreshes_once_and_retries_with_the_new_token() {
    let upstream = FakeUpstream::start(vec![
        fixture("unauthorized.json"),
        fixture("token_refresh.json"),
        fixture("stream.json"),
    ])
    .await
    .unwrap();
    let sink = RecordingSink::new();
    let provider = provider(upstream.base_url(), sink.clone());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let events = provider
        .chat(&acc, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(events.first(), Some(Ok(ChatEvent::Start { .. }))));

    let requests = upstream.requests();
    assert_eq!(requests.len(), 3, "401, refresh, retry");
    assert_eq!(requests[0].path, "/api/workspace/inference/v1/messages");
    assert_eq!(requests[1].path, "/api/auth/oauth2/token");
    assert_eq!(
        requests[2].headers["authorization"], "DPoP new-token",
        "the retry uses the refreshed access token"
    );
    let form = String::from_utf8_lossy(&requests[1].body);
    assert!(form.contains("grant_type=refresh_token"));
    assert!(form.contains("refresh_token=refresh-1"));
    assert_eq!(sink.saved_refresh_tokens(), vec!["rotated-refresh"]);
}

#[tokio::test]
async fn an_expired_token_is_refreshed_before_the_request() {
    let upstream = FakeUpstream::start(vec![fixture("token_refresh.json"), fixture("stream.json")])
        .await
        .unwrap();
    let sink = RecordingSink::new();
    let provider = provider(upstream.base_url(), sink.clone());
    let acc = account("a1", "old-token", "refresh-1", EXPIRED);

    let events = provider
        .chat(&acc, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(events.last(), Some(Ok(ChatEvent::Done(_)))));

    let requests = upstream.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/api/auth/oauth2/token");
    assert_eq!(requests[1].headers["authorization"], "DPoP new-token");
    assert_eq!(sink.saved_refresh_tokens(), vec!["rotated-refresh"]);
}

#[tokio::test]
async fn errors_keep_the_upstream_status_code_and_retry_after() {
    let upstream = FakeUpstream::start(vec![fixture("rate_limit.json")])
        .await
        .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let error = provider
        .chat(&acc, contract_request("contract"))
        .await
        .err()
        .expect("rate limit is an error");
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("rate_limit_error"));
    assert_eq!(error.upstream_status, Some(429));
    assert_eq!(error.retry_after, Some(Duration::from_secs(30)));
    assert_eq!(error.http_status(), 429);
    assert!(
        error.message.contains("up-req-1"),
        "the upstream request id rides in the error message: {}",
        error.message
    );
}

/// The live incident: a 403 on the Messages call carried an Anthropic-style body of
/// type `api_error`. OneBridge turned that into `Kind::Auth` and the router expired the
/// account for good. Only a rejected refresh grant may do that.
#[tokio::test]
async fn a_403_api_error_does_not_expire_the_account() {
    let body = r#"{"type":"error","error":{"type":"api_error","message":"request refused"}}"#;
    let upstream = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 403)
            .header("content-type", "application/json")
            .chunk(body, 0),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let error = provider
        .chat(&acc, contract_request("free"))
        .await
        .err()
        .expect("a refused request is an error");
    assert_eq!(
        error.kind,
        Kind::Upstream,
        "a bare API error must cool the account down, not expire it"
    );
    assert_eq!(error.code.as_deref(), Some("api_error"));
    assert_eq!(error.upstream_status, Some(403));
    assert_eq!(upstream.requests().len(), 1, "a 403 is not a token refresh");
}

/// Live Mac 2026-12-08/09: every request answered 403 `api_error` "This device was signed
/// out of your account. Sign in again to continue." Cooling the account down hid that: the
/// card read Healthy while 29 requests in a row failed. Upstream says in words that only a new
/// sign-in helps, so this one 403 expires the account (a generic 403 still only cools it).
#[tokio::test]
async fn a_403_saying_the_device_was_signed_out_expires_the_account() {
    let body = r#"{"type":"error","error":{"type":"api_error","message":"This device was signed out of your account. Sign in again to continue."}}"#;
    let upstream = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 403)
            .header("content-type", "application/json")
            .chunk(body, 0),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let error = provider
        .chat(&acc, contract_request("free"))
        .await
        .err()
        .expect("a signed-out device is refused");
    assert_eq!(error.kind, Kind::Auth, "{error:?}");
    assert_eq!(error.code.as_deref(), Some("device_signed_out"));
    assert_eq!(error.upstream_status, Some(403));
    assert_eq!(upstream.requests().len(), 1, "a 403 is not a token refresh");
}

/// A 401 refreshes once; when the retry is still 401 with a generic `api_error` body,
/// the refresh has nothing left to cure and the account must only cool down.
#[tokio::test]
async fn a_401_api_error_after_the_refresh_is_not_an_expiry() {
    let body = r#"{"type":"error","error":{"type":"api_error","message":"request refused"}}"#;
    let unauthorized = || {
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 401)
            .header("content-type", "application/json")
            .chunk(body, 0)
    };
    let upstream = FakeUpstream::start(vec![
        unauthorized(),
        fixture("token_refresh.json"),
        unauthorized(),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let error = provider
        .chat(&acc, contract_request("free"))
        .await
        .err()
        .expect("the retried request is still refused");
    assert_eq!(upstream.requests().len(), 3, "401, refresh, retry");
    assert_eq!(
        error.kind,
        Kind::Upstream,
        "a 401 the refresh could not cure is still not a dead credential"
    );
    assert_eq!(error.code.as_deref(), Some("api_error"));
    assert_eq!(error.upstream_status, Some(401));
}

/// The refresh exchange itself can answer 401/403 with a generic body. Without an
/// explicit `invalid_grant`/`access_denied`/`device_revoked` the token is not proven
/// dead, so the account cools down instead of expiring.
#[tokio::test]
async fn a_refresh_rejected_with_a_generic_api_error_is_not_an_expiry() {
    let upstream = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("POST", "/api/auth/oauth2/token", 401)
            .header("content-type", "application/json")
            .chunk(
                r#"{"type":"error","error":{"type":"api_error","message":"gateway refused"}}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", EXPIRED);

    let error = provider
        .chat(&acc, contract_request("free"))
        .await
        .err()
        .expect("the refresh is refused");
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("api_error"));
    assert_eq!(error.upstream_status, Some(401));
    assert_eq!(upstream.requests().len(), 1);
}

#[tokio::test]
async fn the_legacy_id_reaches_the_free_model() {
    let upstream = FakeUpstream::start(vec![fixture("alias_stream.json")])
        .await
        .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let mut request = contract_request("deepseek-4.1-flash-10-17");
    request.max_tokens = Some(32);
    let _ = provider
        .chat(&acc, request)
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert_eq!(body_of(&upstream.requests()[0])["model"], "free");
}

#[tokio::test]
async fn models_are_fetched_once_and_keep_their_display_name() {
    let upstream = FakeUpstream::start(vec![fixture("models.json")])
        .await
        .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let first = provider.models(&acc).await.unwrap();
    let second = provider.models(&acc).await.unwrap();
    assert_eq!(
        first
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec![ob_freecode::LEGACY_MODEL_ID, "other-model"]
    );
    assert_eq!(second.len(), 2);
    assert_eq!(
        first[0].display.as_deref(),
        Some("DeepSeek 4.1 Flash 10-17")
    );
    assert_eq!(first[1].display.as_deref(), Some("Other"));
    assert_eq!(
        upstream.requests().len(),
        1,
        "the 5 minute cache serves the second call"
    );

    let request = &upstream.requests()[0];
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/api/workspace/funded-models");
    assert_eq!(
        request.headers["x-freecode-installation"],
        common::INSTALLATION
    );
}

#[tokio::test]
async fn a_failed_catalogue_refresh_keeps_the_builtin_model() {
    let upstream = FakeUpstream::start(vec![
        serde_json::from_value::<ob_core::testkit::Fixture>(json!({
            "method": "GET",
            "path": "/api/workspace/funded-models",
            "status": 500,
            "body": {"type": "error", "error": {"type": "api_error", "message": "boom"}}
        }))
        .unwrap(),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);
    let models = provider.models(&acc).await.unwrap();
    assert_eq!(models[0].id, ob_freecode::LEGACY_MODEL_ID);
}

#[tokio::test]
async fn a_stalled_error_body_idles_out_instead_of_hanging() {
    let upstream = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("GET", "/api/workspace/funded-models", 502).stall(),
    ])
    .await
    .unwrap();
    let mut config = common::config(upstream.base_url());
    config.http.idle_timeout = Duration::from_millis(100);
    let provider = ob_freecode::FreecodeProvider::new(config, RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let catalog = tokio::time::timeout(Duration::from_secs(2), provider.catalog(&acc))
        .await
        .expect("a stalled body must not hold the catalog lock forever");
    let error = catalog.expect_err("a stalled body is an upstream error");
    assert_eq!(error.kind, Kind::Upstream);
    assert!(error.message.contains("idle"), "{error}");
}

#[tokio::test]
async fn unsupported_input_fails_before_any_upstream_call() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let request = ChatRequest {
        model: "free".into(),
        messages: vec![Message {
            role: Role::User,
            content: json!([{"type": "image_url", "image_url": {"url": "https://x.test/a.png"}}]),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }],
        tools: None,
        tool_choice: None,
        max_tokens: None,
        temperature: None,
        top_p: None,
        stop: None,
        response_format: None,
        reasoning_effort: None,
        extra: Default::default(),
        allow_model_fallback: false,
        conversation_key: None,
    };
    let error = provider.chat(&acc, request).await.err().expect("rejected");
    assert_eq!(error.kind, Kind::Unsupported);
    assert!(upstream.requests().is_empty());
}

#[tokio::test]
async fn quota_is_reported_as_unknown() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);
    assert!(provider.quota(&acc).await.unwrap().buckets.is_empty());
}

/// A malformed credential is an auth failure, not a panic or an upstream call.
#[tokio::test]
async fn a_broken_credential_is_an_auth_error() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let mut acc = account("a1", "old-token", "refresh-1", FRESH);
    acc.secret = ob_core::Secret::new(b"not json".to_vec());
    let error: ChatError = provider
        .chat(&acc, contract_request("contract"))
        .await
        .err()
        .expect("rejected");
    assert_eq!(error.kind, Kind::Auth);
}

#[tokio::test]
async fn model_list_requires_no_credential_parse_after_cache() {
    let upstream = FakeUpstream::start(vec![fixture("models.json")])
        .await
        .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);
    provider.models(&acc).await.unwrap();
    let mut broken = acc.clone();
    broken.secret = ob_core::Secret::new(b"not json".to_vec());
    // The cached catalogue answers even when the account's secret is unreadable.
    assert_eq!(provider.models(&broken).await.unwrap().len(), 2);
}

/// The router swaps account snapshots asynchronously after a refresh is persisted. A
/// request holding the pre-rotation snapshot must not replace the gate with the token
/// the upstream just rotated away from, or the next refresh spends a dead token.
#[tokio::test]
async fn a_stale_account_snapshot_keeps_the_rotated_gate() {
    let upstream = FakeUpstream::start(vec![
        fixture("token_refresh.json"),
        fixture("stream.json"),
        fixture("stream.json"),
    ])
    .await
    .unwrap();
    let sink = RecordingSink::new();
    let provider = provider(upstream.base_url(), sink.clone());
    let stale = account("a1", "old-token", "refresh-1", EXPIRED);

    let first = provider
        .chat(&stale, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(first.last(), Some(Ok(ChatEvent::Done(_)))));
    assert_eq!(sink.saved_refresh_tokens(), vec!["rotated-refresh"]);

    // Same account row, old secret: the router has not swapped its snapshot yet.
    let second = provider
        .chat(&stale, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(second.last(), Some(Ok(ChatEvent::Done(_)))));

    let requests = upstream.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/api/auth/oauth2/token")
            .count(),
        1,
        "the rotated refresh token is never spent again"
    );
    assert_eq!(
        requests.last().unwrap().headers["authorization"],
        "DPoP new-token"
    );
}

#[tokio::test]
async fn a_400_with_dpop_nonce_and_invalid_grant_still_maps_to_auth() {
    let upstream = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("POST", "/api/auth/oauth2/token", 400)
            .header("content-type", "application/json")
            .header("dpop-nonce", "server-nonce-1")
            .chunk(
                r#"{"error":"invalid_grant","error_description":"refresh token revoked"}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", EXPIRED);

    let error = provider
        .chat(&acc, contract_request("contract"))
        .await
        .err()
        .expect("revoked refresh token must fail");
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("invalid_grant"));
    assert_eq!(upstream.requests().len(), 1, "non-nonce 400 is not retried");
}

#[tokio::test]
async fn a_400_with_dpop_nonce_on_chat_keeps_the_upstream_request_id() {
    let upstream = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 400)
            .header("content-type", "application/json")
            .header("dpop-nonce", "server-nonce-2")
            .header("x-freecode-request-id", "req-bad-400")
            .chunk(
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"bad prompt"}}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let error = provider
        .chat(&acc, contract_request("contract"))
        .await
        .err()
        .expect("400 error");
    assert_eq!(error.kind, Kind::BadRequest);
    assert!(
        error.message.contains("req-bad-400"),
        "expected upstream request id in error message, got: {}",
        error.message
    );
}

#[tokio::test]
async fn dpop_nonce_challenge_retries_once_on_400_and_401() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    let upstream = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 400)
            .header("content-type", "application/json")
            .header("dpop-nonce", "nonce-from-400")
            .chunk(r#"{"error":"use_dpop_nonce"}"#, 0),
        fixture("stream.json"),
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 401)
            .header("content-type", "application/json")
            .header("dpop-nonce", "nonce-from-401")
            .header("www-authenticate", r#"DPoP error="use_dpop_nonce""#)
            .chunk(r#"{"error":"use_dpop_nonce"}"#, 0),
        fixture("stream.json"),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let _ = provider
        .chat(&acc, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    let _ = provider
        .chat(&acc, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;

    let requests = upstream.requests();
    assert_eq!(requests.len(), 4, "no refresh call on 401 use_dpop_nonce");
    assert!(
        requests
            .iter()
            .all(|r| r.path == "/api/workspace/inference/v1/messages")
    );
    let claims = |idx: usize| -> serde_json::Value {
        let part = requests[idx].headers["dpop"].split('.').nth(1).unwrap();
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
    };
    assert_eq!(claims(1)["nonce"], "nonce-from-400");
    assert_eq!(claims(3)["nonce"], "nonce-from-401");
}

#[tokio::test]
async fn two_consecutive_dpop_nonce_rejections_return_upstream_without_expiring() {
    // Two consecutive 401 use_dpop_nonce challenges must return Kind::Upstream
    // (non-expiring) without wasting a token refresh.
    let upstream_401 = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 401)
            .header("content-type", "application/json")
            .header("dpop-nonce", "nonce-a")
            .header("www-authenticate", r#"DPoP error="use_dpop_nonce""#)
            .chunk(r#"{"error":"use_dpop_nonce"}"#, 0),
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 401)
            .header("content-type", "application/json")
            .header("dpop-nonce", "nonce-b")
            .header("www-authenticate", r#"DPoP error="use_dpop_nonce""#)
            .chunk(r#"{"error":"use_dpop_nonce"}"#, 0),
    ])
    .await
    .unwrap();
    let p401 = provider(upstream_401.base_url(), RecordingSink::new());
    let acc = account("a1", "live-token", "refresh-1", FRESH);

    let err_401 = p401
        .chat(&acc, contract_request("contract"))
        .await
        .err()
        .expect("repeated 401 use_dpop_nonce must fail");
    assert_eq!(err_401.kind, Kind::Upstream);
    assert_eq!(err_401.code.as_deref(), Some("use_dpop_nonce"));
    assert_eq!(err_401.upstream_status, Some(401));
    assert!(
        err_401.message.contains("DPoP nonce"),
        "{}",
        err_401.message
    );
    assert_eq!(
        upstream_401.requests().len(),
        2,
        "must retry once and not trigger a refresh call"
    );

    // Two consecutive 400 use_dpop_nonce challenges must likewise return Kind::Upstream.
    let upstream_400 = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 400)
            .header("content-type", "application/json")
            .header("dpop-nonce", "nonce-c")
            .chunk(r#"{"error":"use_dpop_nonce"}"#, 0),
        ob_core::testkit::Fixture::new("POST", "/api/workspace/inference/v1/messages", 400)
            .header("content-type", "application/json")
            .header("dpop-nonce", "nonce-d")
            .chunk(r#"{"error":"use_dpop_nonce"}"#, 0),
    ])
    .await
    .unwrap();
    let p400 = provider(upstream_400.base_url(), RecordingSink::new());

    let err_400 = p400
        .chat(&acc, contract_request("contract"))
        .await
        .err()
        .expect("repeated 400 use_dpop_nonce must fail");
    assert_eq!(err_400.kind, Kind::Upstream);
    assert_eq!(err_400.code.as_deref(), Some("use_dpop_nonce"));
    assert_eq!(err_400.upstream_status, Some(400));
    assert!(
        err_400.message.contains("DPoP nonce"),
        "{}",
        err_400.message
    );
    assert_eq!(upstream_400.requests().len(), 2);
}

#[tokio::test]
async fn refresh_and_check_credential_include_machine_identity_when_meta_omits_it() {
    let upstream = FakeUpstream::start(vec![
        fixture("models.json"),
        fixture("token_refresh.json"),
        fixture("stream.json"),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let mut acc = account("imported-1", "old-token", "refresh-1", EXPIRED);
    // Imported accounts from freecode-bridge carry installation but no machine_identity.
    acc.meta = json!({ "installation": common::INSTALLATION });

    provider.check_credential(&acc).await.unwrap();
    let _ = provider
        .chat(&acc, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;

    let requests = upstream.requests();
    assert_eq!(requests.len(), 3);
    for (idx, req) in requests.iter().enumerate() {
        assert!(
            req.headers
                .get("x-freecode-machine-identity")
                .is_some_and(|v| !v.is_empty()),
            "request {idx} ({}) must carry x-freecode-machine-identity",
            req.path
        );
    }
}

#[tokio::test]
async fn models_refreshes_once_on_401_and_retries_with_the_new_token() {
    let upstream = FakeUpstream::start(vec![
        ob_core::testkit::Fixture::new("GET", "/api/workspace/funded-models", 401)
            .header("content-type", "application/json")
            .chunk(r#"{"error":"unauthorized"}"#, 0),
        fixture("token_refresh.json"),
        fixture("models.json"),
    ])
    .await
    .unwrap();
    let sink = RecordingSink::new();
    let provider = provider(upstream.base_url(), sink.clone());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    let models = provider.models(&acc).await.unwrap();
    assert_eq!(models.len(), 2);
    let requests = upstream.requests();
    assert_eq!(requests.len(), 3, "401, refresh, retry");
    assert_eq!(requests[0].path, "/api/workspace/funded-models");
    assert_eq!(requests[1].path, "/api/auth/oauth2/token");
    assert_eq!(requests[2].path, "/api/workspace/funded-models");
    assert_eq!(requests[2].headers["authorization"], "DPoP new-token");
    assert_eq!(sink.saved_refresh_tokens(), vec!["rotated-refresh"]);
}

#[tokio::test]
async fn catalog_surfaces_upstream_errors_and_bypasses_warm_cache() {
    let upstream = FakeUpstream::start(vec![
        fixture("models.json"),
        ob_core::testkit::Fixture::new("GET", "/api/workspace/funded-models", 401)
            .header("content-type", "application/json")
            .chunk(r#"{"error":"unauthorized"}"#, 0),
        ob_core::testkit::Fixture::new("POST", "/api/auth/oauth2/token", 400)
            .header("content-type", "application/json")
            .chunk(
                r#"{"error":"invalid_grant","error_description":"revoked"}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let good = account("good", "good-token", "refresh-good", FRESH);
    let dead = account("dead", "dead-token", "refresh-dead", FRESH);

    // Warm the cache via the healthy account first.
    assert_eq!(provider.models(&good).await.unwrap().len(), 2);

    // Probing the dead account via `catalog()` must still hit upstream and report Auth error.
    let error = provider.catalog(&dead).await.unwrap_err();
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("invalid_grant"));
}

#[tokio::test]
async fn rotate_credential_forces_a_refresh_even_when_token_is_fresh() {
    let upstream = FakeUpstream::start(vec![fixture("token_refresh.json")])
        .await
        .unwrap();
    let sink = RecordingSink::new();
    let provider = provider(upstream.base_url(), sink.clone());
    let acc = account("a1", "old-token", "refresh-1", FRESH);

    provider.rotate_credential(&acc).await.unwrap();
    assert_eq!(upstream.requests().len(), 1);
    assert_eq!(upstream.requests()[0].path, "/api/auth/oauth2/token");
    assert_eq!(sink.saved_refresh_tokens(), vec!["rotated-refresh"]);
}

#[tokio::test]
async fn retain_accounts_evicts_deleted_account_gates() {
    let upstream = FakeUpstream::start(vec![
        fixture("token_refresh.json"),
        fixture("stream.json"),
        fixture("stream.json"),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let expired = account("a1", "old-token", "refresh-1", EXPIRED);

    // First call refreshes and caches "new-token" in the gate for "a1".
    let _ = provider
        .chat(&expired, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert_eq!(
        upstream.requests().last().unwrap().headers["authorization"],
        "DPoP new-token"
    );

    // Dropping "a1" via retain_accounts clears its in-memory gate.
    provider.retain_accounts(&[]);

    // A subsequent call with a fresh snapshot using "fresh-readded" does not reuse the evicted gate.
    let readded = account("a1", "fresh-readded", "refresh-1", FRESH);
    let _ = provider
        .chat(&readded, contract_request("contract"))
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert_eq!(
        upstream.requests().last().unwrap().headers["authorization"],
        "DPoP fresh-readded"
    );
}
