#![allow(clippy::unwrap_used)]
//! Kilo free pool: listing filter, cache survival and the keyless wire.
use ob_core::Provider;

mod common;

use ob_core::Kind;
use ob_core::testkit::FakeUpstream;
use serde_json::json;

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
async fn paid_and_eac_models_fail_fast_without_an_upstream_call() {
    let listing = common::json_fixture(
        "GET",
        "/models",
        200,
        json!({
            "data": [
                {"id": "kilo-auto/free", "isFree": true, "name": "Kilo Auto Free"},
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

    // Paid and EAC models fail fast even before the catalog is synced.
    for paid in [
        "nvidia/riva-translate-4b-instruct-v2",
        "nvidia/nemotron-3.5-super-vl-120b-a12b",
        "nvidia/nemotron-3.5-lightning-30b-a3b",
        "nvidia/nemotron-3.5-bolt-e4b",
        "nvidia/nemotron-3-ultra-550b-a55b",
        "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
        "nvidia/ising-calibration-1.5-31b",
        "moonshotai/kimi-k3.1-pro",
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
    assert!(
        upstream.requests().is_empty(),
        "paid models must not hit upstream: {:?}",
        upstream.requests()
    );

    // After catalog sync, paid rows (even with a :free suffix when isFree is false) are not
    // listed and fail fast locally without calling upstream.
    let models = provider.models(&account).await.unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["kilo-auto/free", "nvidia/nemotron-3-ultra-550b-a55b:free"]
    );
    let before_chat = upstream.requests().len();
    let error = common::expect_error(
        &provider,
        &account,
        common::request("vendor/removed-free:free"),
    )
    .await;
    assert_eq!(error.kind, Kind::BadRequest);
    assert_eq!(error.code.as_deref(), Some("paid_model_auth_required"));
    assert_eq!(
        upstream.requests().len(),
        before_chat,
        "a model marked isFree: false must fail fast without an upstream call"
    );
}
