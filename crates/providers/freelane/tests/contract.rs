#![allow(clippy::unwrap_used)]
//! The shared provider contract over both free pools.
use ob_core::Provider;

mod common;

use std::sync::Arc;

use ob_core::Kind;
use ob_core::testkit::{CancelProbe, ContractCase, ContractSuite, FakeUpstream, contract_with};

#[tokio::test]
async fn freelane_passes_the_provider_contract_for_both_pools() {
    let sse = common::sse_fixture("POST", "/chat/completions", "kilo-auto/free");
    // A second SSE fixture is not needed: the fake reuses the first unused match, and the
    // opencode path has its own.
    let opencode_sse = common::sse_fixture("POST", "/oc/chat/completions", "big-pickle");
    let drop_fixture =
        common::json_fixture("POST", "/chat/completions", 200, serde_json::json!({}))
            .request_body(serde_json::json!({ "model": "kilo-auto/drop:free" }))
            .stall();
    let upstream = FakeUpstream::start(vec![sse, opencode_sse, drop_fixture])
        .await
        .unwrap();
    let base = upstream.base_url().to_string();
    let upstream = Arc::new(upstream);
    let provider = common::provider(&base);
    let account = common::account(&provider);

    let probe: Arc<dyn CancelProbe> = upstream.clone();
    let suite = ContractSuite::new()
        .with_case(ContractCase::stream(
            "kilo free pool",
            common::request("kilo-auto/free"),
        ))
        .with_case(ContractCase::stream(
            "opencode free pool",
            common::request("opencode/big-pickle"),
        ))
        .with_case(ContractCase::drop_closes_upstream(
            "drop cancels",
            common::request("kilo-auto/drop:free"),
        ))
        .with_cancel_probe(probe);

    contract_with(&provider, &account, &suite).await;
}

#[tokio::test]
async fn a_streaming_error_body_is_reported_as_a_kind() {
    let upstream = FakeUpstream::start(vec![common::json_fixture(
        "POST",
        "/chat/completions",
        500,
        serde_json::json!({ "error": { "message": "boom" } }),
    )])
    .await
    .unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);
    let error = match provider
        .chat(&account, common::request("kilo-auto/free"))
        .await
    {
        Ok(_) => panic!("expected an error"),
        Err(error) => error,
    };
    assert_eq!(error.kind, Kind::Upstream);
}
