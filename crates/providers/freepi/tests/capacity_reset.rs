#![allow(clippy::unwrap_used)]
//! `409 model_at_capacity` fallback and `409 concurrent_session` reset (PRD §5.6.1).

mod common;

use std::sync::Arc;

use common::*;
use ob_core::testkit::FakeUpstream;
use ob_core::{ChatEvent, Kind, Provider};
use serde_json::{Value, json};

fn capacity() -> &'static str {
    r#"{"code":"model_at_capacity","message":"Model is at capacity"}"#
}

fn concurrent_session() -> String {
    fixture_text("error-concurrent-session.json")
}

fn served_model(events: &[ChatEvent]) -> Option<String> {
    events.iter().find_map(|event| match event {
        ChatEvent::Start { served_model } => Some(served_model.clone()),
        _ => None,
    })
}

#[tokio::test]
async fn capacity_falls_back_to_the_default_model() {
    let default = fixture_json("client-version.json")["model"]
        .as_str()
        .unwrap()
        .to_string();
    let upstream = FakeUpstream::start(vec![
        client_version(&fixture_text("client-version.json")),
        chat_error("full-model", 409, capacity()),
        chat_json(&default),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.auto_ad = false;
    });
    let acc = account("acc-cap", "t", json!({"session_id": "s"}));
    let _ = freepi.models(&acc).await.unwrap();

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("full-model", false, true))
                .await
                .unwrap(),
        )
        .await,
    );
    assert_eq!(served_model(&events).as_deref(), Some(default.as_str()));
    assert!(events.contains(&ChatEvent::Delta("pong".to_string())));
    assert!(finishes(&events));

    let bodies: Vec<Value> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    assert_eq!(bodies.len(), 3);
    assert_eq!(bodies[0]["model"], "full-model");
    assert_eq!(bodies[1]["model"], "full-model");
    assert_eq!(bodies[2]["model"], default);
}

#[tokio::test]
async fn capacity_never_switches_when_the_router_has_a_next_step() {
    let upstream = FakeUpstream::start(vec![
        client_version(&fixture_text("client-version.json")),
        chat_error("full-model", 409, capacity()),
        chat_error("full-model", 409, capacity()),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.auto_ad = false;
    });
    let acc = account("acc-cap-no", "t", json!({"session_id": "s"}));
    let _ = freepi.models(&acc).await.unwrap();

    let error = match freepi.chat(&acc, request("full-model", true, false)).await {
        Ok(_) => panic!("capacity must surface when fallback is disabled"),
        Err(error) => error,
    };
    assert_eq!(error.kind, Kind::Capacity);
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .count(),
        2
    );
}

#[tokio::test]
async fn capacity_reports_an_ad_before_switching_models() {
    let default = fixture_json("client-version.json")["model"]
        .as_str()
        .unwrap()
        .to_string();
    let pixel = FakeUpstream::start(vec![json_fixture("GET", "/pixel", 200, "ok")])
        .await
        .unwrap();
    let mut ad = fixture_json("ads-next.json");
    ad["imp_url"] = json!(format!("{}/pixel", pixel.base_url()));

    let upstream = FakeUpstream::start(vec![
        client_version(&fixture_text("client-version.json")),
        chat_error("full-model", 409, capacity()),
        json_fixture("GET", "/ads/next?slot=banner", 200, &ad.to_string()),
        json_fixture("POST", "/ads/impression", 200, r#"{"ok":true}"#),
        chat_error("full-model", 409, capacity()),
        chat_stream(&default),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.pixel_hosts = vec!["127.0.0.1".to_string()];
    });
    let acc = account("acc-cap-ad", "t", json!({"session_id": "s"}));
    let _ = freepi.models(&acc).await.unwrap();

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("full-model", true, true))
                .await
                .unwrap(),
        )
        .await,
    );
    assert_eq!(served_model(&events).as_deref(), Some(default.as_str()));
    assert!(finishes(&events));

    let paths: Vec<String> = upstream
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect();
    let impression_at = paths
        .iter()
        .position(|path| path == "/ads/impression")
        .unwrap();
    let switch_at = paths
        .iter()
        .rposition(|path| path == "/v1/chat/completions")
        .unwrap();
    assert!(
        impression_at < switch_at,
        "the ad is reported before the switch"
    );
    assert_eq!(
        paths
            .iter()
            .filter(|path| *path == "/v1/chat/completions")
            .count(),
        3,
        "same model retried once, then the default model"
    );

    let models: Vec<Value> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| serde_json::from_slice::<Value>(&request.body).unwrap()["model"].clone())
        .collect();
    assert_eq!(
        models,
        vec![json!("full-model"), json!("full-model"), json!(default)]
    );
}

#[tokio::test]
async fn a_model_that_is_already_the_default_is_not_switched() {
    let default = fixture_json("client-version.json")["model"]
        .as_str()
        .unwrap()
        .to_string();
    let upstream = FakeUpstream::start(vec![
        client_version(&fixture_text("client-version.json")),
        chat_error(&default, 409, capacity()),
        chat_error(&default, 409, capacity()),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.auto_ad = false;
    });
    let acc = account("acc-cap-same", "t", json!({"session_id": "s"}));
    let _ = freepi.models(&acc).await.unwrap();

    let error = match freepi.chat(&acc, request(&default, true, true)).await {
        Ok(_) => panic!("capacity must surface when there is no other model"),
        Err(error) => error,
    };
    assert_eq!(error.kind, Kind::Capacity);
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .count(),
        2
    );
}

#[tokio::test]
async fn concurrent_session_is_reset_once_and_retried() {
    let upstream = FakeUpstream::start(vec![
        chat_error("reset-model", 409, &concurrent_session()),
        json_fixture(
            "POST",
            "/session/reset",
            200,
            &fixture_text("session-reset.json"),
        )
        .request_header("authorization", "Bearer reset-token"),
        chat_stream("reset-model"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account(
        "acc-reset",
        "reset-token",
        json!({"session_id": "session-reset"}),
    );

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("reset-model", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(finishes(&events));

    let requests = upstream.requests();
    let resets: Vec<_> = requests
        .iter()
        .filter(|request| request.path == "/session/reset")
        .collect();
    assert_eq!(resets.len(), 1);
    assert_eq!(resets[0].headers["authorization"], "Bearer reset-token");
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .count(),
        2
    );
}

#[tokio::test]
async fn parallel_concurrent_session_errors_share_one_reset() {
    let upstream = FakeUpstream::start(vec![
        chat_error("reset-parallel-a", 409, &concurrent_session()),
        chat_stream("reset-parallel-a"),
        chat_error("reset-parallel-b", 409, &concurrent_session()),
        chat_stream("reset-parallel-b"),
        json_fixture(
            "POST",
            "/session/reset",
            200,
            &fixture_text("session-reset.json"),
        ),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account("acc-reset-par", "t", json!({"session_id": "s"}));
    let one = freepi.clone();
    let acc_one = acc.clone();
    let two = freepi.clone();
    let acc_two = acc.clone();

    let (first, second) = tokio::join!(
        async move {
            collect(
                one.chat(&acc_one, request("reset-parallel-a", true, false))
                    .await
                    .unwrap(),
            )
            .await
        },
        async move {
            collect(
                two.chat(&acc_two, request("reset-parallel-b", true, false))
                    .await
                    .unwrap(),
            )
            .await
        }
    );
    assert!(finishes(&ok_events(first)));
    assert!(finishes(&ok_events(second)));
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/session/reset")
            .count(),
        1,
        "single-flight reset per account"
    );
}

#[tokio::test]
async fn a_reset_on_one_account_never_touches_another() {
    let upstream = FakeUpstream::start(vec![
        chat_error("model-a", 409, &concurrent_session()),
        json_fixture(
            "POST",
            "/session/reset",
            200,
            &fixture_text("session-reset.json"),
        )
        .request_header("authorization", "Bearer token-a"),
        chat_stream("model-a"),
        chat_stream("model-b"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc_a = account("acc-a", "token-a", json!({"session_id": "session-a"}));
    let acc_b = account("acc-b", "token-b", json!({"session_id": "session-b"}));

    ok_events(
        collect(
            freepi
                .chat(&acc_a, request("model-a", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    ok_events(
        collect(
            freepi
                .chat(&acc_b, request("model-b", true, false))
                .await
                .unwrap(),
        )
        .await,
    );

    let requests = upstream.requests();
    let reset = requests
        .iter()
        .find(|request| request.path == "/session/reset")
        .unwrap();
    assert_eq!(reset.headers["authorization"], "Bearer token-a");
    let chat_a = requests
        .iter()
        .find(|request| {
            request.path == "/v1/chat/completions"
                && request.headers["authorization"] == "Bearer token-a"
        })
        .unwrap();
    let chat_b = requests
        .iter()
        .find(|request| {
            request.path == "/v1/chat/completions"
                && request.headers["authorization"] == "Bearer token-b"
        })
        .unwrap();
    assert_eq!(chat_a.headers["x-session-id"], "session-a");
    assert_eq!(chat_b.headers["x-session-id"], "session-b");
}

#[tokio::test]
async fn capacity_fallback_fetches_default_model_when_version_cache_is_cold() {
    let default = fixture_json("client-version.json")["model"]
        .as_str()
        .unwrap()
        .to_string();
    // /client-version takes 60 ms, so the background refresh is still in flight when both
    // 409 model_at_capacity responses arrive; fallback must await ensure() instead of giving up.
    let slow_version = ob_core::testkit::Fixture::new("GET", "/client-version", 200)
        .header("content-type", "application/json")
        .chunk(fixture_text("client-version.json"), 60);
    let upstream = FakeUpstream::start(vec![
        slow_version,
        chat_error("cold-full", 409, capacity()),
        chat_error("cold-full", 409, capacity()),
        chat_json(&default),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.auto_ad = false;
    });
    let acc = account("acc-cold-cap", "t", json!({"session_id": "s"}));

    // Do not pre-warm via models(): capacity fallback must fetch /client-version on demand.
    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("cold-full", false, true))
                .await
                .unwrap(),
        )
        .await,
    );
    assert_eq!(served_model(&events).as_deref(), Some(default.as_str()));
    assert!(finishes(&events));
}

#[tokio::test]
async fn failed_session_reset_returns_original_error_without_retrying() {
    let upstream = FakeUpstream::start(vec![
        chat_error("reset-fail", 409, &concurrent_session()),
        json_fixture("POST", "/session/reset", 500, r#"{"error":"boom"}"#),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account("acc-reset-fail", "t", json!({"session_id": "s"}));

    let error = freepi
        .chat(&acc, request("reset-fail", true, false))
        .await
        .err()
        .expect("failed reset must return the original 409 error");
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("concurrent_session"));
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .count(),
        1
    );
}
