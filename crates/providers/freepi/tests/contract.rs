#![allow(clippy::unwrap_used)]
//! The shared provider contract: event order, error mapping, and cancellation.

mod common;

use std::sync::Arc;

use common::{TestSink, account, chat_error, chat_stream, fixture_text, provider, sse_fixture};
use ob_core::testkit::{CancelProbe, ContractCase, ContractSuite, contract_with};
use serde_json::json;

#[tokio::test]
async fn freepi_passes_the_provider_contract() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        chat_stream("contract-model"),
        chat_error(
            "contract-error",
            500,
            r#"{"code":"upstream_error","message":"boom"}"#,
        ),
        sse_fixture(
            "POST",
            "/v1/chat/completions",
            &fixture_text("chat-sse.txt"),
        )
        .request_body(json!({ "model": "contract-drop" }))
        .stall(),
    ])
    .await
    .unwrap();

    let sink = Arc::new(TestSink::new());
    let freepi = provider(upstream.base_url(), sink, |_| {});
    let acc = account(
        "contract-acc",
        "test-token",
        json!({ "session_id": "session-fixed" }),
    );
    let probe: Arc<dyn CancelProbe> = Arc::new(upstream);

    let suite = ContractSuite::new()
        .with_case(ContractCase::stream(
            "normal answer",
            common::request("contract-model", true, false),
        ))
        .with_case(ContractCase::error(
            "upstream failure",
            common::request("contract-error", true, false),
            ob_core::Kind::Upstream,
        ))
        .with_case(ContractCase::drop_closes_upstream(
            "drop cancels",
            common::request("contract-drop", true, false),
        ))
        .with_cancel_probe(probe);

    contract_with(&freepi, &acc, &suite).await;
}
