#![allow(clippy::unwrap_used)]

mod support;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use ob_core::{
    Account, AccountId, ChatError, ChatEvent, ChatRequest, EventStream, FinishReason, Model,
    Provider, Quota,
};
use ob_router::{AccountFilter, ProviderPolicy, RouterConfig, Strategy, Target};

fn request() -> ChatRequest {
    ob_core::testkit::contract_request("m")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Answers after a per-account delay, so the router's commit-point TTFT EWMA is deterministic
/// under the paused test clock.
#[derive(Clone)]
struct Slow {
    delays: Arc<Mutex<HashMap<AccountId, Duration>>>,
    calls: Arc<Mutex<Vec<AccountId>>>,
}

impl Slow {
    fn new(delays: &[(&str, Duration)]) -> Self {
        Self {
            delays: Arc::new(Mutex::new(
                delays
                    .iter()
                    .map(|(id, delay)| (AccountId(id.to_string()), *delay))
                    .collect(),
            )),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn calls(&self) -> Vec<String> {
        lock(&self.calls).iter().map(|id| id.0.clone()).collect()
    }
}

#[async_trait]
impl Provider for Slow {
    fn id(&self) -> &str {
        "slow"
    }

    async fn models(&self, _acc: &Account) -> Result<Vec<Model>, ChatError> {
        Ok(Vec::new())
    }

    async fn chat(&self, acc: &Account, _req: ChatRequest) -> Result<EventStream, ChatError> {
        lock(&self.calls).push(acc.id.clone());
        let delay = lock(&self.delays).get(&acc.id).copied().unwrap_or_default();
        tokio::time::sleep(delay).await;
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(ChatEvent::Start {
                served_model: "m".to_string(),
            }),
            Ok(ChatEvent::Delta("hi".to_string())),
            Ok(ChatEvent::Done(FinishReason::Stop)),
        ])))
    }

    async fn quota(&self, _acc: &Account) -> Result<Quota, ChatError> {
        Ok(Quota::default())
    }
}

fn target() -> Target {
    Target {
        provider: "slow".to_string(),
        model: "m".to_string(),
    }
}

async fn serve(router: &ob_router::Router, account: &str) -> String {
    let target = target();
    let routed = router
        .chat(&target, &AccountFilter::Any, request())
        .await
        .unwrap();
    let served = routed.account.0.clone();
    support::collect(routed.stream).await;
    assert_eq!(served, account);
    served
}

#[tokio::test(start_paused = true)]
async fn fill_first_breaks_equal_ranks_by_the_lowest_ttft_ewma() {
    let provider = Arc::new(Slow::new(&[
        ("a", Duration::from_millis(300)),
        ("b", Duration::from_millis(10)),
    ]));
    let config = RouterConfig::default().with_policy(
        "slow",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            concurrency: 1,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider.clone()],
        vec![support::account("a", "slow"), support::account("b", "slow")],
    );

    // First answer: no evidence, configured order picks `a` (slow). Its stream stays open so
    // `a` is busy and the next request borrows `b`.
    let first = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(first.account.0, "a");

    // `b` has no measurement and serves while `a` is busy; it is fast.
    serve(&router, "b").await;

    drop(first);
    // Both ranks are equal again; `b`'s lower EWMA now wins over configured order.
    serve(&router, "b").await;

    assert_eq!(provider.calls(), vec!["a", "b", "b"]);
}

#[tokio::test(start_paused = true)]
async fn priority_still_round_robins_inside_a_tier_despite_ttft() {
    let provider = Arc::new(Slow::new(&[
        ("a", Duration::from_millis(500)),
        ("b", Duration::from_millis(1)),
    ]));
    let config = RouterConfig::default().with_policy(
        "slow",
        ProviderPolicy {
            strategy: Strategy::Priority,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider.clone()],
        vec![support::account("a", "slow"), support::account("b", "slow")],
    );

    serve(&router, "a").await;
    serve(&router, "b").await;
    serve(&router, "a").await;

    assert_eq!(provider.calls(), vec!["a", "b", "a"]);
}
