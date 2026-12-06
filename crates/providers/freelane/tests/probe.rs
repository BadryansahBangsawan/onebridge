#![allow(clippy::unwrap_used)]
//! Opt-in availability probe (PRD §5.6.1, §5.10).
use ob_core::Provider;

mod common;

use ob_core::testkit::{FakeUpstream, Fixture};
use ob_freelane::{FreelaneProvider, ProbeState};
use serde_json::json;

fn opencode_listing() -> Fixture {
    common::json_fixture(
        "GET",
        "/oc/models",
        200,
        json!({
            "data": [
                {"id": "good-free", "isFree": true, "name": "Good"},
                {"id": "bad-free", "isFree": true, "name": "Bad"}
            ]
        }),
    )
}

fn good_probe() -> Fixture {
    common::sse_fixture("POST", "/oc/chat/completions", "good-free")
}

fn bad_probe(status: u16, body: serde_json::Value) -> Fixture {
    Fixture::new("POST", "/oc/chat/completions", status)
        .request_body(json!({ "model": "bad-free" }))
        .chunk(body.to_string(), 0)
}

#[tokio::test]
async fn probe_is_off_by_default() {
    let provider = FreelaneProvider::new(common::config("http://127.0.0.1:1")).unwrap();
    assert!(!provider.probe_enabled());
}

#[tokio::test]
async fn a_failed_probe_hides_its_model_until_a_later_probe_passes() {
    let upstream = FakeUpstream::start(vec![
        opencode_listing(),
        good_probe(),
        bad_probe(404, json!({"error": {"message": "no such model"}})),
        // Second round: the 404 fixture is used, so this one answers bad-free.
        common::sse_fixture("POST", "/oc/chat/completions", "bad-free"),
    ])
    .await
    .unwrap();
    let mut config = common::config(upstream.base_url());
    config.probe_enabled = true;
    let provider = FreelaneProvider::new(config).unwrap();
    let account = common::account(&provider);

    let reports = provider.probe_all().await.unwrap();
    assert_eq!(reports.len(), 2);
    let bad = reports
        .iter()
        .find(|report| report.model == "opencode/bad-free")
        .unwrap();
    assert_eq!(bad.state, ProbeState::Unavailable);
    assert_eq!(provider.probe_reports().len(), 2);

    let visible = provider.models(&account).await.unwrap();
    assert_eq!(
        visible
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["opencode/good-free"]
    );

    // Once the upstream answers for bad-free again, it comes back.
    let reports = provider.probe_all().await.unwrap();
    let bad = reports
        .iter()
        .find(|report| report.model == "opencode/bad-free")
        .unwrap();
    assert_eq!(bad.state, ProbeState::Available);
    let visible = provider.models(&account).await.unwrap();
    assert_eq!(visible.len(), 2);
}

#[tokio::test]
async fn a_disabled_probe_keeps_failed_models_visible() {
    let upstream = FakeUpstream::start(vec![
        opencode_listing(),
        good_probe(),
        bad_probe(400, json!({"error": {"message": "model unavailable"}})),
    ])
    .await
    .unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let reports = provider.probe_all().await.unwrap();
    assert!(
        reports
            .iter()
            .any(|report| report.state == ProbeState::Unavailable)
    );

    let visible = provider.models(&account).await.unwrap();
    assert_eq!(visible.len(), 2);
}

#[tokio::test]
async fn gateway_trouble_is_not_a_model_verdict() {
    let upstream = FakeUpstream::start(vec![
        opencode_listing(),
        good_probe(),
        bad_probe(503, json!({"error": {"message": "Service Unavailable"}})),
    ])
    .await
    .unwrap();
    let mut config = common::config(upstream.base_url());
    config.probe_enabled = true;
    let provider = FreelaneProvider::new(config).unwrap();
    let account = common::account(&provider);

    provider.probe_all().await.unwrap();
    let visible = provider.models(&account).await.unwrap();
    assert_eq!(visible.len(), 2, "a 503 says nothing about the model");
}
