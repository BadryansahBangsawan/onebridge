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
