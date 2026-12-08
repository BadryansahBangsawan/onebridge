#![allow(clippy::unwrap_used)]
//! Kilo free pool: listing filter, cache survival and the keyless wire.
use ob_core::Provider;

mod common;

use ob_core::Kind;
use ob_core::testkit::FakeUpstream;
use serde_json::{Value, json};

fn listing() -> ob_core::testkit::Fixture {
    common::json_fixture(
        "GET",
        "/models",
        200,
        json!({
            "data": [
                {"id": "kilo-auto/free", "isFree": true, "name": "Kilo Auto Free", "context_window": 256000},
                {"id": "vendor/paid-model", "isFree": false, "name": "Paid"}
            ]
        }),
    )
}

#[tokio::test]
async fn only_free_models_are_listed_without_a_prefix() {
    let upstream = FakeUpstream::start(vec![listing()]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let models = provider.models(&account).await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "kilo-auto/free");
    assert_eq!(models[0].display.as_deref(), Some("Kilo Auto Free"));
    assert_eq!(models[0].context, Some(256000));
    assert_eq!(
        models[0].caps.flags.get("free"),
        Some(&serde_json::Value::Bool(true))
    );
}

#[tokio::test]
async fn the_last_good_catalog_survives_an_upstream_failure() {
    let upstream = FakeUpstream::start(vec![
        listing(),
        common::json_fixture("GET", "/models", 500, json!({"error": {"message": "boom"}})),
    ])
    .await
    .unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let first = provider.models(&account).await.unwrap();
    assert_eq!(first.len(), 1);
    let second = provider.models(&account).await.unwrap();
    assert_eq!(second, first);
}

#[tokio::test]
async fn kilo_requests_carry_no_authorization() {
    let upstream = FakeUpstream::start(vec![common::sse_fixture(
        "POST",
        "/chat/completions",
        "kilo-auto/free",
    )])
    .await
    .unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let events = common::collect(
        provider
            .chat(&account, common::request("kilo-auto/free"))
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().all(Result::is_ok));

    let request = upstream
        .wait_for_request(std::time::Duration::from_secs(2))
        .await
        .unwrap();
    assert!(
        request
            .headers
            .keys()
            .all(|name| !name.eq_ignore_ascii_case("authorization"))
    );
}

#[tokio::test]
async fn a_paid_model_asked_keyless_is_a_bad_request() {
    let upstream = FakeUpstream::start(vec![common::json_fixture(
        "POST",
        "/chat/completions",
        401,
        json!({"error": {"message": "API key required"}}),
    )])
    .await
    .unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);
    let error =
        common::expect_error(&provider, &account, common::request("vendor/paid-model")).await;
    assert_eq!(error.kind, Kind::BadRequest);
    assert_eq!(error.code.as_deref(), Some("paid_model_auth_required"));
}

#[tokio::test]
async fn kilo_listing_supports_etag_304_and_parses_architecture_metadata() {
    let first = ob_core::testkit::Fixture::new("GET", "/models", 200)
        .header("content-type", "application/json")
        .header("etag", "\"kilo-v1\"")
        .chunk(
            json!({
                "data": [{
                    "id": "nvidia/nemotron-3-nano:free",
                    "isFree": true,
                    "name": "NVIDIA: Nemotron 3 Nano (free)",
                    "top_provider": { "context_length": 131072, "max_completion_tokens": 32768 },
                    "architecture": { "input_modalities": ["text", "image"] },
                    "supported_parameters": ["reasoning", "tools"]
                }]
            })
            .to_string(),
            0,
        );
    let not_modified = ob_core::testkit::Fixture::new("GET", "/models", 304)
        .request_header("if-none-match", "\"kilo-v1\"");
    let upstream = FakeUpstream::start(vec![first, not_modified])
        .await
        .unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let models = provider.models(&account).await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "nvidia/nemotron-3-nano:free");
    assert_eq!(models[0].context, Some(131_072));
    assert_eq!(models[0].caps.vision, ob_core::Cap::Yes);
    assert_eq!(models[0].caps.reasoning, ob_core::Cap::Yes);
    assert_eq!(models[0].caps.tools, ob_core::Cap::Yes);

    // Second call sends If-None-Match and keeps the cached list on 304.
    let cached = provider.models(&account).await.unwrap();
    assert_eq!(cached, models);
}

#[tokio::test]
async fn catalog_known_paid_models_are_400_and_unknown_ids_are_404_without_an_upstream_call() {
    let listing = common::json_fixture(
        "GET",
        "/models",
        200,
        json!({
            "data": [
                {"id": "kilo-auto/free", "isFree": true, "name": "Kilo Auto Free"},
                {"id": "stealth/tinsel-alpha", "isFree": true},
                {"id": "nvidia/nemotron-3-ultra-550b-a55b:free", "isFree": true},
                {"id": "nvidia/nemotron-3-ultra-550b-a55b", "isFree": false},
                {"id": "moonshotai/kimi-k3.1-pro", "isFree": false},
                {"id": "vendor/removed-free:free", "isFree": false}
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
            "kilo-auto/free",
            "stealth/tinsel-alpha",
            "nvidia/nemotron-3-ultra-550b-a55b:free"
        ]
    );

    let before_chat = upstream.requests().len();
    // The listing named these rows as not free: a local 400, no upstream call.
    for paid in [
        "nvidia/nemotron-3-ultra-550b-a55b",
        "moonshotai/kimi-k3.1-pro",
        "vendor/removed-free:free",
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
    // Rows the listing never names (the old OFM EAC ids) are a 404, not a paid claim.
    for unknown in [
        "nvidia/riva-translate-4b-instruct-v2",
        "nvidia/nemotron-3.5-super-vl-120b-a12b",
        "nvidia/nemotron-3.5-lightning-30b-a3b",
        "nvidia/nemotron-3.5-bolt-e4b",
        "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
        "nvidia/ising-calibration-1.5-31b",
        "nvidia/nemotron-3-typo",
    ] {
        let error = common::expect_error(&provider, &account, common::request(unknown)).await;
        assert_eq!(error.kind, Kind::BadRequest, "expected 404 for {unknown}");
        assert_eq!(
            error.upstream_status,
            Some(404),
            "expected HTTP 404 for {unknown}"
        );
        assert_eq!(
            error.code.as_deref(),
            Some("model_not_found"),
            "expected model_not_found for {unknown}"
        );
    }
    assert_eq!(
        upstream.requests().len(),
        before_chat,
        "known-paid and unknown models must fail fast without an upstream call"
    );
}

#[tokio::test]
async fn a_free_kilo_row_without_a_free_suffix_routes_after_a_failed_catalog_fetch() {
    let failed_listing =
        common::json_fixture("GET", "/models", 500, json!({"error": {"message": "boom"}}));
    let chat = common::sse_fixture("POST", "/chat/completions", "stealth/tinsel-alpha");
    let upstream = FakeUpstream::start(vec![failed_listing, chat])
        .await
        .unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    // Cold start: the persisted catalog still lists the row, but this process's fetch failed.
    assert!(provider.models(&account).await.is_err());

    // The local router cannot positively say the row is not free, so it must let Kilo answer.
    let events = common::collect(
        provider
            .chat(&account, common::request("stealth/tinsel-alpha"))
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().all(Result::is_ok), "{events:?}");

    let request = upstream
        .requests()
        .into_iter()
        .find(|request| request.method == "POST")
        .expect("chat request");
    assert_eq!(request.path, "/chat/completions");
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["model"], json!("stealth/tinsel-alpha"));
}

#[tokio::test]
async fn content_after_an_early_usage_frame_still_answers() {
    // A gateway may report usage in its first frame. The old builder stopped reading after
    // that frame, so the answer was lost and the router saw `upstream_empty_stream`.
    let mut chat = ob_core::testkit::Fixture::new("POST", "/chat/completions", 200)
        .header("content-type", "text/event-stream")
        .request_body(json!({ "model": "kilo-auto/free" }));
    chat = chat.chunk(
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":0}}\n\n",
        0,
    );
    chat = chat.chunk(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"pong\"}}]}\n\n",
        0,
    );
    chat = chat.chunk("data: [DONE]\n\n", 0);
    let upstream = FakeUpstream::start(vec![chat]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let events = common::collect(
        provider
            .chat(&account, common::request("kilo-auto/free"))
            .await
            .expect("content after an early usage frame is still an answer"),
    )
    .await;
    let events: Vec<_> = events.into_iter().map(Result::unwrap).collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ob_core::ChatEvent::Delta(text) if text == "pong")),
        "{events:?}"
    );
    let usage = events
        .iter()
        .position(|event| matches!(event, ob_core::ChatEvent::Usage(_)))
        .expect("one usage event");
    let done = events
        .iter()
        .position(|event| matches!(event, ob_core::ChatEvent::Done(_)))
        .expect("one done event");
    assert!(usage < done, "usage must precede done: {events:?}");
}

#[tokio::test]
async fn a_kilo_frame_with_message_instead_of_delta_is_not_an_empty_stream() {
    // Some upstreams Kilo forwards ignore `stream: true` and answer one frame with
    // `message`. Reading only `delta` made that a 502 `upstream_empty_stream`, which cooled
    // the only account for `stealth/tinsel-alpha`; OFM reads `delta ?? message`.
    let mut chat = ob_core::testkit::Fixture::new("POST", "/chat/completions", 200)
        .header("content-type", "text/event-stream")
        .request_body(json!({ "model": "stealth/tinsel-alpha" }));
    chat = chat.chunk(
        "data: {\"model\":\"stealth/tinsel-alpha\",\"choices\":[{\"index\":0,\"message\":{\"role\":\"assistant\",\"content\":\"pong\"},\"finish_reason\":\"stop\"}]}\n\n",
        0,
    );
    chat = chat.chunk("data: [DONE]\n\n", 0);
    let upstream = FakeUpstream::start(vec![chat]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let events = common::collect(
        provider
            .chat(&account, common::request("stealth/tinsel-alpha"))
            .await
            .expect("a message frame is an answer, not an empty stream"),
    )
    .await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Ok(ob_core::ChatEvent::Delta(text)) if text == "pong")),
        "{events:?}"
    );
    // One chat is one upstream round trip, cold and warm: the client is shared and the
    // catalog is never re-fetched on the chat path.
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.method == "POST")
            .count(),
        1
    );
}

#[tokio::test]
async fn the_last_usage_frame_wins() {
    // A gateway may stream usage more than once: an early frame with
    // `completion_tokens: 0` and the totals in the final frame. Keeping the first frame
    // logged `output: 0` for a real answer.
    let mut chat = ob_core::testkit::Fixture::new("POST", "/chat/completions", 200)
        .header("content-type", "text/event-stream")
        .request_body(json!({ "model": "stealth/tinsel-alpha" }));
    chat = chat.chunk(
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":0}}\n\n",
        0,
    );
    chat = chat.chunk(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
        0,
    );
    chat = chat.chunk(
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":340}}\n\n",
        0,
    );
    chat = chat.chunk("data: [DONE]\n\n", 0);
    let upstream = FakeUpstream::start(vec![chat]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let events = common::collect(
        provider
            .chat(&account, common::request("stealth/tinsel-alpha"))
            .await
            .expect("stream with two usage frames"),
    )
    .await;
    let usage = events
        .iter()
        .find_map(|event| match event {
            Ok(ob_core::ChatEvent::Usage(usage)) => Some((usage.input, usage.output)),
            _ => None,
        })
        .expect("one usage event");
    assert_eq!(usage, (120, 340), "{events:?}");
}

#[tokio::test]
async fn a_null_or_scalar_delta_falls_back_to_message() {
    // A gateway serializing both fields emits `"delta": null` (or a scalar). Reading
    // `.get("delta")` alone yields `Some(Null)`, so the `.or_else` never ran and the
    // message was dropped: `502 upstream_empty_stream`.
    let mut chat = ob_core::testkit::Fixture::new("POST", "/chat/completions", 200)
        .header("content-type", "text/event-stream")
        .request_body(json!({ "model": "stealth/tinsel-alpha" }));
    chat = chat.chunk(
        "data: {\"choices\":[{\"index\":0,\"delta\":null,\"message\":{\"role\":\"assistant\",\"content\":\"po\"}}]}\n\n",
        0,
    );
    chat = chat.chunk(
        "data: {\"choices\":[{\"index\":0,\"delta\":0,\"message\":{\"role\":\"assistant\",\"content\":\"ng\"}}]}\n\n",
        0,
    );
    chat = chat.chunk("data: [DONE]\n\n", 0);
    let upstream = FakeUpstream::start(vec![chat]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let events = common::collect(
        provider
            .chat(&account, common::request("stealth/tinsel-alpha"))
            .await
            .expect("a null delta is an absent delta"),
    )
    .await;
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            Ok(ob_core::ChatEvent::Delta(text)) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "pong", "{events:?}");
}

#[tokio::test]
async fn a_json_completion_with_a_null_message_falls_back_to_delta() {
    // The same gateway without streaming answers one JSON document whose `message` is
    // explicitly null and whose `delta` carries the answer.
    let body = json!({
        "model": "stealth/tinsel-alpha",
        "choices": [{
            "index": 0,
            "message": null,
            "delta": {"role": "assistant", "content": "whole"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 1, "completion_tokens": 2}
    });
    let chat = common::json_fixture("POST", "/chat/completions", 200, body)
        .request_body(json!({ "model": "stealth/tinsel-alpha" }));
    let upstream = FakeUpstream::start(vec![chat]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let events = common::collect(
        provider
            .chat(&account, common::request("stealth/tinsel-alpha"))
            .await
            .expect("a null message is an absent message"),
    )
    .await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Ok(ob_core::ChatEvent::Delta(text)) if text == "whole")),
        "{events:?}"
    );
}
