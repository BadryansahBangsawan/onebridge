#![allow(clippy::unwrap_used)]

//! Global failover policy (dashboard v3 contract A3): the dashboard's class list and attempt
//! budget narrow today's account failover, live.

mod support;

use std::sync::Arc;

use ob_core::{ChatError, Kind, Provider};
use ob_router::{Entry, ErrorClass, FailoverPolicy, RouterConfig};
use support::Scripted;

fn request(model: &str) -> ob_core::ChatRequest {
    ob_core::testkit::contract_request(model)
}

#[tokio::test(start_paused = true)]
async fn max_attempts_one_stops_after_the_first_account() {
    let free = Arc::new(Scripted::new("free"));
    free.error("f1", ChatError::new(Kind::Quota, "out"));
    free.ok("f2");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone()];
    let (router, _) = support::router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("f2", "free"),
        ],
    );
    router.set_failover_policy(FailoverPolicy::new(1, ErrorClass::ALL.to_vec()));

    let target = router.resolve(Entry::V1, "free/m1").unwrap();
    let error = router
        .chat(&target, &ob_router::AccountFilter::Any, request("free/m1"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Quota);
    assert_eq!(
        free.called_accounts().len(),
        1,
        "a budget of 1 means one account"
    );
}

#[tokio::test(start_paused = true)]
async fn failover_on_without_auth_does_not_try_another_account_on_auth() {
    let free = Arc::new(Scripted::new("free"));
    free.error("f1", ChatError::new(Kind::Auth, "expired"));
    free.ok("f2");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone()];
    let (router, _) = support::router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("f2", "free"),
        ],
    );
    router.set_failover_policy(FailoverPolicy::new(
        4,
        vec![
            ErrorClass::Quota,
            ErrorClass::RateLimit,
            ErrorClass::Capacity,
            ErrorClass::ServerError,
        ],
    ));

    let target = router.resolve(Entry::V1, "free/m1").unwrap();
    let error = router
        .chat(&target, &ob_router::AccountFilter::Any, request("free/m1"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(
        free.called_accounts().len(),
        1,
        "auth was not a failover reason"
    );
}

#[tokio::test(start_paused = true)]
async fn the_default_policy_still_fails_over_on_auth() {
    let free = Arc::new(Scripted::new("free"));
    free.error("f1", ChatError::new(Kind::Auth, "expired"));
    free.ok("f2");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone()];
    let (router, _) = support::router_with(
        RouterConfig::default(),
        providers,
        vec![
            support::account("f1", "free"),
            support::account("f2", "free"),
        ],
    );

    let target = router.resolve(Entry::V1, "free/m1").unwrap();
    let routed = router
        .chat(&target, &ob_router::AccountFilter::Any, request("free/m1"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "f2");
}

#[tokio::test(start_paused = true)]
async fn a_conversation_refusal_fails_over_even_when_the_policy_lists_no_class() {
    // Round 5 meets dashboard v3: a FreePi conversation refusal is not a class the owner can
    // switch off, and it does not spend the attempt budget.
    let free = Arc::new(Scripted::new("free"));
    free.error(
        "f1",
        ChatError::new(Kind::Conversation, "refused on another account")
            .with_code("conversation_foreign"),
    );
    free.ok("f2");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone()];
    let (router, _) = support::router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("f2", "free"),
        ],
    );
    router.set_failover_policy(FailoverPolicy::new(1, Vec::new()));

    let target = router.resolve(Entry::V1, "free/m1").unwrap();
    let routed = router
        .chat(&target, &ob_router::AccountFilter::Any, request("free/m1"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "f2");
    assert_eq!(free.called_accounts().len(), 2);
}
