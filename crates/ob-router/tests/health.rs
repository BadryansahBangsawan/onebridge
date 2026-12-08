#![allow(clippy::unwrap_used)]

//! Account health from attempt outcomes: an account whose last attempts all failed is
//! `failing` for the dashboard, while routing keeps treating it as ready.

mod support;

use std::{sync::Arc, time::Duration};

use ob_core::testkit::contract_request;
use ob_core::{AccountId, ChatError, Kind, Provider};
use ob_router::{AccountFilter, Router, RouterConfig, Target};
use support::{RecordingSink, Scripted};

fn target() -> Target {
    Target {
        provider: "fake".to_string(),
        model: "m".to_string(),
    }
}

fn id(name: &str) -> AccountId {
    AccountId(name.to_string())
}

fn upstream() -> ChatError {
    ChatError::new(Kind::Upstream, "couldn't verify this device").with_code("api_error")
}

/// One account and a one-second cooldown ladder, so each request reaches the upstream once
/// the previous cooldown has passed.
fn single() -> (Arc<Scripted>, Arc<Router>, Arc<RecordingSink>) {
    let provider = Arc::new(Scripted::new("fake"));
    let config = RouterConfig {
        cooldown_ladder: vec![Duration::from_secs(1)],
        ..RouterConfig::default()
    };
    let (router, sink) = support::router_with(
        config,
        vec![Arc::clone(&provider) as Arc<dyn Provider>],
        vec![support::account("a", "fake")],
    );
    (provider, router, sink)
}

/// One request, then let any cooldown it opened run out.
async fn attempt(router: &Router) {
    if let Ok(routed) = router
        .chat(&target(), &AccountFilter::Any, contract_request("m"))
        .await
    {
        support::collect(routed.stream).await;
    }
    tokio::time::advance(Duration::from_secs(2)).await;
}

fn failing_events(sink: &RecordingSink) -> Vec<bool> {
    sink.events()
        .into_iter()
        .filter(|event| event.kind == "account.failing")
        .map(|event| event.data["failing"].as_bool().unwrap())
        .collect()
}

#[tokio::test(start_paused = true)]
async fn three_failed_attempts_in_a_row_make_the_account_failing() {
    let (provider, router, _) = single();
    provider.error("a", upstream());

    attempt(&router).await;
    attempt(&router).await;
    assert!(
        !router.account_failing(&id("a")),
        "two failures are not enough"
    );
    attempt(&router).await;

    assert!(router.account_failing(&id("a")));
    // Health only: the account is still routable and not blocked.
    assert!(!router.account_blocked(&id("a")));
    assert_eq!(provider.called_accounts().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_success_clears_the_failing_streak() {
    let (provider, router, _) = single();
    provider.error("a", upstream());
    for _ in 0..3 {
        attempt(&router).await;
    }
    assert!(router.account_failing(&id("a")));

    provider.ok("a");
    attempt(&router).await;
    assert!(!router.account_failing(&id("a")));

    // The count starts over: one more failure is not three in a row.
    provider.error("a", upstream());
    attempt(&router).await;
    assert!(!router.account_failing(&id("a")));
}

#[tokio::test(start_paused = true)]
async fn failures_older_than_fifteen_minutes_no_longer_count() {
    let (provider, router, _) = single();
    provider.error("a", upstream());
    for _ in 0..3 {
        attempt(&router).await;
    }
    assert!(router.account_failing(&id("a")));

    tokio::time::advance(Duration::from_secs(14 * 60)).await;
    assert!(router.account_failing(&id("a")));
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(!router.account_failing(&id("a")));
}

#[tokio::test(start_paused = true)]
async fn client_errors_and_conversation_refusals_do_not_count() {
    for error in [
        ChatError::new(Kind::BadRequest, "bad body").with_code("invalid_request"),
        ChatError::new(Kind::Unsupported, "no tools").with_code("unsupported"),
        ChatError::new(Kind::Conversation, "wrong account").with_code("conversation_pinned"),
    ] {
        let (provider, router, _) = single();
        provider.error("a", upstream());
        attempt(&router).await;
        attempt(&router).await;
        provider.error("a", error.clone());
        for _ in 0..3 {
            attempt(&router).await;
        }
        assert!(
            !router.account_failing(&id("a")),
            "{:?} counted",
            error.kind
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_router_emits_an_event_when_the_account_starts_and_stops_failing() {
    let (provider, router, sink) = single();
    provider.error("a", upstream());
    for _ in 0..4 {
        attempt(&router).await;
    }
    assert_eq!(
        failing_events(&sink),
        vec![true],
        "one event per transition"
    );
    let event = sink
        .events()
        .into_iter()
        .find(|event| event.kind == "account.failing")
        .unwrap();
    assert_eq!(event.provider.as_deref(), Some("fake"));
    assert_eq!(event.account_id, Some(id("a")));

    provider.ok("a");
    attempt(&router).await;
    assert_eq!(failing_events(&sink), vec![true, false]);
}

/// One probe-tagged request (health sweep), then let any cooldown it opened run out.
async fn probe(router: &Router) {
    let mut request = contract_request("m");
    request
        .extra
        .insert(ob_router::PROBE_EXTRA.to_string(), serde_json::json!(true));
    if let Ok(routed) = router.chat(&target(), &AccountFilter::Any, request).await {
        support::collect(routed.stream).await;
    }
    tokio::time::advance(Duration::from_secs(2)).await;
}

#[tokio::test(start_paused = true)]
async fn probe_attempts_never_make_the_account_failing_or_count_as_use() {
    let (provider, router, sink) = single();
    provider.error("a", upstream());
    for _ in 0..4 {
        probe(&router).await;
    }
    assert_eq!(
        provider.called_accounts().len(),
        4,
        "probes reach the upstream"
    );
    assert!(!router.account_failing(&id("a")));
    assert!(failing_events(&sink).is_empty());

    // A probe success is not a use either: the FreePi ad job keys on `used_within`.
    provider.ok("a");
    probe(&router).await;
    assert!(!router.used_within(&id("a"), Duration::from_secs(3600)));
}
