#![allow(clippy::unwrap_used)]
//! Headers, per-account session ids, the in-flight gate, client-version caching, and error
//! taxonomy (PRD §5.6.1).

mod common;

use std::{sync::Arc, time::Duration};

use common::*;
use ob_core::testkit::{FakeUpstream, Fixture};
use ob_core::{ChatEvent, FinishReason, Kind, Provider};
use serde_json::json;

#[tokio::test]
async fn request_headers_are_per_account_and_turn_ids_are_per_attempt() {
    let upstream = FakeUpstream::start(vec![chat_stream("model-a"), chat_stream("model-a")])
        .await
        .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account(
        "acc-1",
        "token-1",
        json!({"session_id": "session-fixed", "auto_ad": false}),
    );

    let first = ok_events(
        collect(
            freepi
                .chat(&acc, request("model-a", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(finishes(&first));
    let second = ok_events(
        collect(
            freepi
                .chat(&acc, request("model-a", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(finishes(&second));

    let chats: Vec<_> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .collect();
    assert_eq!(chats.len(), 2);
    for chat in &chats {
        assert_eq!(chat.headers["authorization"], "Bearer token-1");
        assert_eq!(chat.headers["x-session-id"], "session-fixed");
        assert_eq!(chat.headers["x-client-version"], "0.6.28");
        assert!(!chat.headers["x-turn-id"].is_empty());
    }
    assert_ne!(chats[0].headers["x-turn-id"], chats[1].headers["x-turn-id"]);
}

#[tokio::test]
async fn a_missing_session_id_is_generated_once_and_saved() {
    let upstream = FakeUpstream::start(vec![chat_stream("model-b"), chat_stream("model-b")])
        .await
        .unwrap();
    let sink = Arc::new(TestSink::new());
    let freepi = provider(upstream.base_url(), Arc::clone(&sink), |_| {});
    let acc = account("acc-2", "token-2", json!({ "auto_ad": false }));

    ok_events(
        collect(
            freepi
                .chat(&acc, request("model-b", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    ok_events(
        collect(
            freepi
                .chat(&acc, request("model-b", true, false))
                .await
                .unwrap(),
        )
        .await,
    );

    let chats: Vec<_> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .collect();
    assert_eq!(chats.len(), 2);
    let session = chats[0].headers["x-session-id"].clone();
    assert!(!session.is_empty());
    assert_eq!(session, chats[1].headers["x-session-id"]);

    let session_saves: Vec<_> = sink
        .saves()
        .into_iter()
        .filter(|save| {
            save.meta_patch
                .as_ref()
                .is_some_and(|patch| patch.get("session_id").is_some())
        })
        .collect();
    assert_eq!(
        session_saves.len(),
        1,
        "the session id is saved exactly once"
    );
    assert_eq!(session_saves[0].account.0, "acc-2");
    assert_eq!(
        session_saves[0].meta_patch.as_ref().unwrap()["session_id"],
        json!(session)
    );
}

#[tokio::test]
async fn a_busy_account_answers_429_after_the_queue_wait() {
    let upstream = FakeUpstream::start(vec![
        sse_fixture(
            "POST",
            "/v1/chat/completions",
            &fixture_text("chat-sse.txt"),
        )
        .request_body(json!({"model": "held"}))
        .stall(),
        chat_stream("after-drop"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.max_inflight = 1;
        config.queue_wait = Duration::from_millis(100);
    });
    let acc = account("acc-gate", "token-gate", json!({"session_id": "s"}));

    let held = freepi
        .chat(&acc, request("held", true, false))
        .await
        .unwrap();
    let error = match freepi.chat(&acc, request("queued", true, false)).await {
        Ok(_) => panic!("the queued request must be rejected"),
        Err(error) => error,
    };
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("queue_wait"));
    assert_eq!(error.retry_after, Some(Duration::from_secs(5)));

    drop(held);
    let after = ok_events(
        collect(
            freepi
                .chat(&acc, request("after-drop", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(finishes(&after));
}

#[tokio::test]
async fn client_version_is_stale_while_revalidate_and_single_flight() {
    let upstream = FakeUpstream::start(vec![
        client_version(r#"{"latest":"0.6.25","models":[]}"#),
        client_version(r#"{"latest":"0.6.30","models":[]}"#),
        chat_stream("v1").request_header("x-client-version", "0.0.1"),
        chat_stream("v2").request_header("x-client-version", "0.6.25"),
        chat_stream("v3").request_header("x-client-version", "0.6.25"),
        chat_stream("v4").request_header("x-client-version", "0.6.30"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.fallback_client_version = "0.0.1".to_string();
        config.client_version_ttl = Duration::from_millis(50);
    });
    let acc = account("acc-version", "t", json!({"session_id": "s"}));

    // First request uses the fallback immediately; the fetch happens in the background.
    ok_events(collect(freepi.chat(&acc, request("v1", true, false)).await.unwrap()).await);
    let _ = freepi.models(&acc).await.unwrap();

    ok_events(collect(freepi.chat(&acc, request("v2", true, false)).await.unwrap()).await);

    tokio::time::sleep(Duration::from_millis(80)).await;
    // Stale: the request keeps the old value while a refresh runs in the background.
    ok_events(collect(freepi.chat(&acc, request("v3", true, false)).await.unwrap()).await);
    let _ = freepi.models(&acc).await.unwrap();

    ok_events(collect(freepi.chat(&acc, request("v4", true, false)).await.unwrap()).await);

    let versions: Vec<String> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| request.headers["x-client-version"].clone())
        .collect();
    assert_eq!(versions, vec!["0.0.1", "0.6.25", "0.6.25", "0.6.30"]);
    let fetches = upstream
        .requests()
        .iter()
        .filter(|request| request.path == "/client-version")
        .count();
    assert_eq!(fetches, 2, "each stale window fetched once");
}

#[tokio::test]
async fn client_version_falls_back_when_the_endpoint_is_down() {
    let upstream = FakeUpstream::start(vec![chat_stream("fallback")])
        .await
        .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account("acc-fallback", "t", json!({"session_id": "s"}));
    ok_events(
        collect(
            freepi
                .chat(&acc, request("fallback", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    let chat = upstream
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/chat/completions")
        .unwrap();
    assert_eq!(chat.headers["x-client-version"], "0.6.28");
}

#[tokio::test]
async fn upgrade_required_refreshes_the_version_and_retries_once() {
    let upstream = FakeUpstream::start(vec![
        chat_error("new-model", 426, r#"{"code":"upgrade_required"}"#)
            .request_header("x-client-version", "0.6.28"),
        client_version(r#"{"latest":"0.6.30","models":[]}"#),
        chat_stream("new-model").request_header("x-client-version", "0.6.30"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.client_version_ttl = Duration::from_secs(3600);
    });
    let acc = account("acc-upgrade", "t", json!({"session_id": "s"}));

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("new-model", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(finishes(&events));
    let chat_versions: Vec<String> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| request.headers["x-client-version"].clone())
        .collect();
    assert_eq!(chat_versions, vec!["0.6.28", "0.6.30"]);
}

#[tokio::test]
async fn structured_errors_map_to_router_kinds() {
    let cases = vec![
        (
            "hourly",
            429,
            r#"{"code":"hourly_ceiling","retry_after_seconds":3600}"#,
            Kind::RateLimit,
            Some(Duration::from_secs(3600)),
        ),
        ("daily", 429, r#"{"code":"daily_cap"}"#, Kind::Quota, None),
        (
            "review",
            403,
            r#"{"code":"account_review","message":"under review"}"#,
            Kind::Banned,
            None,
        ),
        (
            "expired",
            401,
            r#"{"code":"expired","message":"re-login"}"#,
            Kind::Auth,
            None,
        ),
        (
            "client",
            400,
            r#"{"code":"context_ceiling","message":"too long"}"#,
            Kind::BadRequest,
            None,
        ),
        (
            "concurrent429",
            429,
            r#"{"code":"concurrent"}"#,
            Kind::RateLimit,
            Some(Duration::from_secs(5)),
        ),
        (
            "retry-header",
            429,
            r#"{"code":"rate_limit_exceeded"}"#,
            Kind::RateLimit,
            Some(Duration::from_secs(30)),
        ),
        (
            "server",
            500,
            r#"{"code":"upstream_error","message":"boom"}"#,
            Kind::Upstream,
            None,
        ),
        (
            "ads-off",
            403,
            r#"{"code":"ads_required"}"#,
            Kind::RateLimit,
            Some(Duration::from_secs(300)),
        ),
    ];

    let mut fixtures = Vec::new();
    for (model, status, body, _, _) in &cases {
        let mut fixture = chat_error(model, *status, body);
        if *model == "retry-header" {
            fixture = fixture.header("retry-after", "30");
        }
        fixtures.push(fixture);
    }
    let upstream = FakeUpstream::start(fixtures).await.unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.auto_ad = false;
    });
    let acc = account("acc-errors", "t", json!({"session_id": "s"}));

    for (model, _, _, kind, retry_after) in cases {
        let error = match freepi.chat(&acc, request(model, true, false)).await {
            Ok(_) => panic!("case {model} must fail"),
            Err(error) => error,
        };
        assert_eq!(error.kind, kind, "case {model}");
        if let Some(expected) = retry_after {
            assert_eq!(error.retry_after, Some(expected), "case {model}");
        }
    }
}

#[tokio::test]
async fn quota_reads_me_stats() {
    let upstream = FakeUpstream::start(vec![
        json_fixture("GET", "/me/stats", 200, &fixture_text("me-stats.json"))
            .request_header("authorization", "Bearer quota-token"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account("acc-quota", "quota-token", json!({"session_id": "s"}));
    let quota = freepi.quota(&acc).await.unwrap();
    let day = quota
        .buckets
        .iter()
        .find(|bucket| bucket.bucket == "day")
        .unwrap();
    assert!((day.remaining - (1.0 - 0.0123 / 0.5)).abs() < 1e-9);
    let credits = quota
        .buckets
        .iter()
        .find(|bucket| bucket.bucket == "credits")
        .unwrap();
    assert!((credits.remaining - 380.0 / 400.0).abs() < 1e-9);
    assert!(credits.reset_at_ms.is_some());
}

#[tokio::test]
async fn credit_only_models_are_only_offered_to_accounts_with_credits() {
    let upstream = FakeUpstream::start(vec![client_version(&fixture_text("client-version.json"))])
        .await
        .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let broke = account("acc-broke", "t", json!({"session_id": "s", "credits": 0}));
    let funded = account(
        "acc-funded",
        "t",
        json!({"session_id": "s", "credits": 100}),
    );

    let broke_models = freepi.models(&broke).await.unwrap();
    let broke_ids: Vec<&str> = broke_models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(
        broke_ids,
        vec!["deepseek/deepseek-v4-flash", "qwen3.7-flash"]
    );

    let funded_ids: Vec<String> = freepi
        .models(&funded)
        .await
        .unwrap()
        .into_iter()
        .map(|model| model.id)
        .collect();
    assert_eq!(
        funded_ids,
        vec![
            "deepseek/deepseek-v4-flash",
            "deepseek/deepseek-v4-pro",
            "qwen3.7-flash"
        ]
    );
}

#[tokio::test]
async fn non_stream_json_answers_become_events() {
    let upstream = FakeUpstream::start(vec![chat_json("json-model")])
        .await
        .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account("acc-json", "t", json!({"session_id": "s"}));
    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("json-model", false, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(
        matches!(&events[0], ChatEvent::Start { served_model } if served_model == "deepseek/deepseek-v4-flash")
    );
    assert!(events.contains(&ChatEvent::Delta("pong".to_string())));
    assert!(finishes(&events));
}

#[tokio::test]
async fn concurrent_requests_share_one_client_version_fetch() {
    let mut fixtures = vec![client_version(&fixture_text("client-version.json"))];
    for _ in 0..6 {
        fixtures.push(chat_stream("shared"));
    }
    let upstream = FakeUpstream::start(fixtures).await.unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.client_version_ttl = Duration::from_secs(3600);
    });
    let acc = account("acc-shared-version", "t", json!({"session_id": "s"}));

    let mut tasks = Vec::new();
    for _ in 0..6 {
        let freepi = freepi.clone();
        let acc = acc.clone();
        tasks.push(tokio::spawn(async move {
            collect(
                freepi
                    .chat(&acc, request("shared", true, false))
                    .await
                    .unwrap(),
            )
            .await
        }));
    }
    for task in tasks {
        let events = ok_events(task.await.unwrap());
        assert!(finishes(&events));
    }

    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/client-version")
            .count(),
        1,
        "single-flight refresh"
    );
}

/// PRD §13 decision 1: a per-account egress that cannot be built is an account/upstream
/// failure the router may fail over, not a client 400.
#[tokio::test]
async fn an_invalid_account_proxy_is_an_upstream_error() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let mut acc = account("acc-proxy", "token", json!({"auto_ad": false}));
    acc.proxy_url = Some("://not a proxy".into());

    let error = freepi
        .chat(&acc, request("model-a", true, false))
        .await
        .err()
        .expect("the invalid proxy is an error");
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("bad_proxy"));
    assert!(upstream.requests().is_empty());
}

#[tokio::test]
async fn sse_edge_cases_null_error_empty_data_served_model_reasoning_and_usage() {
    let body = concat!(
        "data: \n\n",
        "data: {\"id\":\"c1\",\"model\":\"deepseek/deepseek-v4.1-flash\",\"error\":null,\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\"step 1 \"},\"finish_reason\":\"\"}]}\n\n",
        "data: {\"id\":\"c1\",\"model\":\"deepseek/deepseek-v4.1-flash\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"step 2\",\"content\":\"hello\"},\"finish_reason\":null}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3,\"prompt_cache_hit_tokens\":7}}\n\n",
        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"max_tokens\"}]}\n\n",
        "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":8,\"completion_tokens_details\":{\"reasoning_tokens\":4}}}\n\n",
        "data: [DONE]\n\n",
    );
    let fixture = ob_core::testkit::Fixture::new("POST", "/v1/chat/completions", 200)
        .header("content-type", "Text/Event-Stream; charset=utf-8")
        .chunk(body, 0)
        .request_body(json!({"model": "deepseek-v4.1-flash"}));
    let upstream = FakeUpstream::start(vec![fixture]).await.unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account("acc-sse-edge", "t", json!({"session_id": "s"}));

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("deepseek-v4.1-flash", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert_eq!(
        events,
        vec![
            ChatEvent::Start {
                served_model: "deepseek/deepseek-v4.1-flash".to_string(),
            },
            ChatEvent::Reasoning("step 1 ".to_string()),
            ChatEvent::Reasoning("step 2".to_string()),
            ChatEvent::Delta("hello".to_string()),
            ChatEvent::Usage(ob_core::Usage {
                input: 10,
                output: 8,
                cached: 7,
                reasoning: 4,
            }),
            ChatEvent::Done(ob_core::FinishReason::Length),
        ]
    );
}

#[tokio::test]
async fn sse_tool_calls_ignore_null_arguments_and_empty_continuation_ids() {
    // Ends without [DONE] or finish_reason: tool calls were emitted, so finish is ToolCalls.
    let body = concat!(
        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":null}}]}}]}\n\n",
        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"\",\"type\":\"function\",\"function\":{\"name\":\"\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]}}]}\n\n",
    );
    let upstream = FakeUpstream::start(vec![
        sse_fixture("POST", "/v1/chat/completions", body)
            .request_body(json!({"model": "tool-model"})),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account("acc-tools", "t", json!({"session_id": "s"}));

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("tool-model", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert_eq!(
        events,
        vec![
            ChatEvent::Start {
                served_model: "tool-model".to_string(),
            },
            ChatEvent::ToolCall {
                index: 0,
                id: Some("call_1".to_string()),
                name: Some("read_file".to_string()),
                arguments: String::new(),
            },
            ChatEvent::ToolCall {
                index: 0,
                id: None,
                name: None,
                arguments: r#"{"path":"a.rs"}"#.to_string(),
            },
            ChatEvent::Done(ob_core::FinishReason::ToolCalls),
        ]
    );
}

#[tokio::test]
async fn non_stream_json_handles_null_error_and_reasoning_alias() {
    let body = json!({
        "id": "c-json",
        "model": "deepseek/deepseek-v4.1-flash",
        "error": null,
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "reasoning": "thought",
                "content": "answer"
            },
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 12,
            "completion_tokens": 6,
            "prompt_cache_hit_tokens": 5
        }
    })
    .to_string();
    let upstream = FakeUpstream::start(vec![
        json_fixture("POST", "/v1/chat/completions", 200, &body)
            .request_body(json!({"model": "json-reasoning"})),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account("acc-json-r", "t", json!({"session_id": "s"}));

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("json-reasoning", false, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert_eq!(
        events,
        vec![
            ChatEvent::Start {
                served_model: "deepseek/deepseek-v4.1-flash".to_string(),
            },
            ChatEvent::Reasoning("thought".to_string()),
            ChatEvent::Delta("answer".to_string()),
            ChatEvent::Usage(ob_core::Usage {
                input: 12,
                output: 6,
                cached: 5,
                reasoning: 0,
            }),
            ChatEvent::Done(ob_core::FinishReason::Stop),
        ]
    );
}

#[tokio::test]
async fn upgrade_required_does_not_retry_when_refreshed_version_is_unchanged() {
    let upstream = FakeUpstream::start(vec![
        chat_error("same-ver", 426, r#"{"code":"upgrade_required"}"#)
            .request_header("x-client-version", "0.6.28"),
        client_version(r#"{"latest":"0.6.28","models":[]}"#),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.client_version_ttl = Duration::from_secs(3600);
    });
    let acc = account("acc-same-ver", "t", json!({"session_id": "s"}));

    let error = freepi
        .chat(&acc, request("same-ver", true, false))
        .await
        .err()
        .expect("unchanged version must fail without retrying");
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("upgrade_required"));
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .count(),
        1
    );
}

#[tokio::test]
async fn per_account_max_inflight_override_updates_live() {
    let upstream = FakeUpstream::start(vec![
        sse_fixture(
            "POST",
            "/v1/chat/completions",
            &fixture_text("chat-sse.txt"),
        )
        .request_body(json!({"model": "hold-1"}))
        .stall(),
        sse_fixture(
            "POST",
            "/v1/chat/completions",
            &fixture_text("chat-sse.txt"),
        )
        .request_body(json!({"model": "hold-2"}))
        .stall(),
        chat_stream("second-slot"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.max_inflight = 1;
        config.queue_wait = Duration::from_millis(80);
    });
    let acc1 = account(
        "acc-inflight",
        "t",
        json!({"session_id": "s", "max_inflight": 1}),
    );
    let held1 = freepi
        .chat(&acc1, request("hold-1", true, false))
        .await
        .unwrap();
    assert!(
        freepi
            .chat(&acc1, request("blocked", true, false))
            .await
            .is_err()
    );
    drop(held1);

    let acc2 = account(
        "acc-inflight",
        "t",
        json!({"session_id": "s", "max_inflight": 2}),
    );
    let held2 = freepi
        .chat(&acc2, request("hold-2", true, false))
        .await
        .unwrap();
    let events = ok_events(
        collect(
            freepi
                .chat(&acc2, request("second-slot", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(finishes(&events));
    drop(held2);
}

#[tokio::test]
async fn quota_syncs_credit_metadata_when_changed_and_parses_string_numbers() {
    let stats_body = json!({
        "tier": "free",
        "lane": "primary",
        "spent_usd_today": "0.25",
        "cap_usd_today": "1.0",
        "credit_credits": 50,
        "remaining_credits_today": 200,
        "allowance_credits": 400,
        "refill_at": "2026-11-09T00:00:00.000Z"
    })
    .to_string();
    let upstream = FakeUpstream::start(vec![
        json_fixture("GET", "/me/stats", 200, &stats_body),
        json_fixture("GET", "/me/stats", 200, &stats_body),
    ])
    .await
    .unwrap();
    let sink = Arc::new(TestSink::new());
    let freepi = provider(upstream.base_url(), Arc::clone(&sink), |_| {});

    let acc = account("acc-qsync", "t", json!({"session_id": "s"}));
    let quota = freepi.quota(&acc).await.unwrap();
    let day = quota.buckets.iter().find(|b| b.bucket == "day").unwrap();
    assert!((day.remaining - 0.75).abs() < 1e-9);
    assert_eq!(sink.patches().len(), 1);
    let patch = &sink.patches()[0];
    assert_eq!(patch["tier"], "free");
    assert_eq!(patch["lane"], "primary");
    assert_eq!(patch["credit_credits"], 50);
    assert_eq!(patch["remaining_credits_today"], 200);
    assert_eq!(patch["allowance_credits"], 400);

    // Calling quota again once acc.meta already holds those values does not write redundantly.
    let updated = account(
        "acc-qsync",
        "t",
        json!({
            "session_id": "s",
            "tier": "free",
            "lane": "primary",
            "credit_credits": 50,
            "remaining_credits_today": 200,
            "allowance_credits": 400,
            "refill_at": "2026-11-09T00:00:00.000Z"
        }),
    );
    let _ = freepi.quota(&updated).await.unwrap();
    assert_eq!(sink.patches().len(), 1);
}

const FOREIGN_REFUSAL: &str = "This conversation belongs to another Freepi account. Sharing or rotating accounts isn't allowed; use one account per person.";

/// FreePi answers a conversation created on another account with HTTP 200 and the refusal as
/// assistant text. The provider must turn that into a `conversation_foreign` error before the
/// commit point, never forward it as the model's answer.
#[tokio::test]
async fn a_cross_account_refusal_in_a_stream_is_a_conversation_error() {
    let chunk = |value: serde_json::Value| format!("data: {value}\n\n");
    let body = format!(
        "{}{}{}data: [DONE]\n\n",
        chunk(
            json!({"id":"c3","model":"model-a","choices":[{"index":0,"delta":{"content":"This conversation belongs to another"},"finish_reason":null}]})
        ),
        chunk(
            json!({"id":"c3","model":"model-a","choices":[{"index":0,"delta":{"content":" Freepi account. Sharing or rotating accounts isn't allowed; use one account per person."},"finish_reason":null}]})
        ),
        chunk(json!({"id":"c3","choices":[],"usage":{"prompt_tokens":5,"completion_tokens":0}})),
    );
    let upstream = FakeUpstream::start(vec![sse_fixture("POST", "/v1/chat/completions", &body)])
        .await
        .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account(
        "acc-foreign",
        "t",
        json!({"session_id": "s", "auto_ad": false}),
    );

    let events = collect(
        freepi
            .chat(&acc, request("model-a", true, false))
            .await
            .unwrap(),
    )
    .await;
    let errors: Vec<_> = events
        .iter()
        .filter_map(|event| event.as_ref().err())
        .collect();
    assert_eq!(errors.len(), 1, "the stream must end on the refusal error");
    assert_eq!(errors[0].kind, Kind::Conversation);
    assert_eq!(errors[0].code.as_deref(), Some("conversation_foreign"));
    assert!(
        !events.iter().any(|event| matches!(
            event,
            Ok(ChatEvent::Delta(text)) if text.contains("another Freepi account")
        )),
        "the refusal text reached the client as an answer"
    );
}

#[tokio::test]
async fn a_cross_account_refusal_in_a_json_body_is_a_conversation_error() {
    let body = json!({
        "id": "c4",
        "model": "model-a",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": FOREIGN_REFUSAL },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 5, "completion_tokens": 0 }
    });
    let upstream = FakeUpstream::start(vec![json_fixture(
        "POST",
        "/v1/chat/completions",
        200,
        &body.to_string(),
    )])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account("acc-foreign-json", "t", json!({"session_id": "s"}));

    let error = match freepi.chat(&acc, request("model-a", false, false)).await {
        Ok(_) => panic!("the refusal must not become an answer"),
        Err(error) => error,
    };
    assert_eq!(error.kind, Kind::Conversation);
    assert_eq!(error.code.as_deref(), Some("conversation_foreign"));
}

/// The guard holds a refusal prefix back, but a non-content event must not overtake it:
/// the held text is flushed (and the guard disarmed) before the reasoning delta.
#[tokio::test]
async fn held_refusal_prefix_text_is_flushed_before_a_reasoning_delta() {
    let chunk = |value: serde_json::Value| format!("data: {value}\n\n");
    let body = format!(
        "{}{}data: [DONE]\n\n",
        chunk(json!({"model":"model-a","choices":[{"index":0,"delta":{"content":"This"}}]})),
        chunk(json!({"model":"model-a","choices":[{"index":0,"delta":{"reasoning":"thinking"}}]})),
    );
    let upstream = FakeUpstream::start(vec![sse_fixture("POST", "/v1/chat/completions", &body)])
        .await
        .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account(
        "acc-order-reasoning",
        "t",
        json!({"session_id": "s", "auto_ad": false}),
    );

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("model-a", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert_eq!(
        events,
        vec![
            ChatEvent::Start {
                served_model: "model-a".to_string(),
            },
            ChatEvent::Delta("This".to_string()),
            ChatEvent::Reasoning("thinking".to_string()),
            ChatEvent::Done(FinishReason::Stop),
        ],
        "held content must leave the guard before the reasoning delta"
    );
}

/// Same rule for a tool call: content that arrived first must reach the client first, even
/// when it is still being compared with the cross-account refusal.
#[tokio::test]
async fn held_refusal_prefix_text_is_flushed_before_a_tool_call() {
    let chunk = |value: serde_json::Value| format!("data: {value}\n\n");
    let body = format!(
        "{}{}data: [DONE]\n\n",
        chunk(json!({"model":"model-a","choices":[{"index":0,"delta":{"content":"This"}}]})),
        chunk(
            json!({"model":"model-a","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":"{}"}}]}}]})
        ),
    );
    let upstream = FakeUpstream::start(vec![sse_fixture("POST", "/v1/chat/completions", &body)])
        .await
        .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account(
        "acc-order-tool",
        "t",
        json!({"session_id": "s", "auto_ad": false}),
    );

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("model-a", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert_eq!(
        events,
        vec![
            ChatEvent::Start {
                served_model: "model-a".to_string(),
            },
            ChatEvent::Delta("This".to_string()),
            ChatEvent::ToolCall {
                index: 0,
                id: Some("call_1".to_string()),
                name: Some("read".to_string()),
                arguments: "{}".to_string(),
            },
            ChatEvent::Done(FinishReason::ToolCalls),
        ],
        "held content must leave the guard before the tool call"
    );
}

/// A stalled error body must idle out (the provider's configured idle timeout) instead of
/// holding the account permit forever; once it returns, the next chat for the same account
/// must still get through.
#[tokio::test]
async fn a_stalled_error_body_idles_out_instead_of_holding_the_account() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", "/v1/chat/completions", 502).stall(),
        chat_stream("m"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.http.idle_timeout = Duration::from_millis(100);
    });
    let acc = account(
        "acc-stalled-error",
        "t",
        json!({"session_id": "s", "auto_ad": false}),
    );

    let error = match tokio::time::timeout(
        Duration::from_secs(2),
        freepi.chat(&acc, request("m", true, false)),
    )
    .await
    .expect("a stalled error body must not hold the account forever")
    {
        Ok(_) => panic!("a 502 is an upstream error"),
        Err(error) => error,
    };
    assert_eq!(error.kind, Kind::Upstream, "{error}");

    let events = tokio::time::timeout(Duration::from_secs(2), async {
        ok_events(collect(freepi.chat(&acc, request("m", true, false)).await.unwrap()).await)
    })
    .await
    .expect("the first attempt must release the account permit");
    assert!(finishes(&events));
}
