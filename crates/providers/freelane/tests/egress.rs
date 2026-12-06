#![allow(clippy::unwrap_used)]
//! Per-account egress (PRD §13 decision 1).

mod common;

use ob_core::Kind;
use ob_core::Provider;
use ob_core::testkit::FakeUpstream;

/// PRD §13 decision 1: a bad per-account egress is the account's failure, so the router
/// can fail over instead of returning 400 to the client.
#[tokio::test]
async fn an_invalid_account_proxy_is_an_upstream_error() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = ob_freelane::FreelaneProvider::new(common::config(upstream.base_url())).unwrap();
    let mut account = common::account(&provider);
    account.proxy_url = Some("://not a proxy".into());

    let error = provider
        .chat(&account, common::request("opencode/big-pickle"))
        .await
        .err()
        .expect("the invalid proxy is an error");
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("bad_proxy"));
    assert!(upstream.requests().is_empty());
}
