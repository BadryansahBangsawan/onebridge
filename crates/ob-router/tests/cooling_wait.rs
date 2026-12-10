#![allow(clippy::unwrap_used)]

//! v0.1.21 (spec feature 6): why `account_cooling` took 22.7 s on bbserver, and the fix.
//!
//! Gemini catalogs differ per account. A request for a model whose accounts all cool still
//! queued behind a sibling that lacks the model but was busy with other traffic (up to the
//! 30 s queue wait); when that sibling freed up it refused the model as a catalog miss, and
//! only then did the router report the cooldown. The provider now tells the router which
//! accounts cannot serve the model, so that answer comes at once, while a request for a model
//! the busy account does serve still queues for it.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use futures::StreamExt;
use ob_core::{
    Account, ChatError, ChatEvent, ChatRequest, EventStream, Kind, Model, Provider, Quota,
    testkit::contract_request,
};
use ob_router::{AccountFilter, ProviderPolicy, RouterConfig, Strategy, Target};
use tokio::time::Instant;

mod support;

/// `a` and `b` serve `m` but answer 429; `c` lacks `m` and is the only account with `x`.
struct Tiered {
    /// Whether the provider already knows `c`'s catalog (Gemini after its first catalog call).
    knows_catalogs: AtomicBool,
    calls: Mutex<Vec<(String, String)>>,
}

#[async_trait]
impl Provider for Tiered {
    fn id(&self) -> &str {
        "fake"
    }

    async fn models(&self, _acc: &Account) -> Result<Vec<Model>, ChatError> {
        Ok(Vec::new())
    }

    fn account_supports_model(&self, acc: &Account, model: &str) -> bool {
        let lacks = (acc.id.0 == "c" && model == "m") || (acc.id.0 != "c" && model == "x");
        !(lacks && self.knows_catalogs.load(Ordering::SeqCst))
    }

    async fn chat(&self, acc: &Account, req: ChatRequest) -> Result<EventStream, ChatError> {
        self.calls
            .lock()
            .unwrap()
            .push((acc.id.0.clone(), req.model.clone()));
        let miss = || {
            ChatError::new(Kind::Conversation, "model is not in this account's catalog")
                .with_code("model_not_found")
                .with_status(404)
        };
        match (acc.id.0.as_str(), req.model.as_str()) {
            ("c", "m") => Err(miss()),
            ("c", _) => Ok(Box::pin(
                futures::stream::iter(vec![
                    Ok(ChatEvent::Start {
                        served_model: req.model.clone(),
                    }),
                    Ok(ChatEvent::Delta("working".to_string())),
                ])
                .chain(futures::stream::pending()),
            )),
            (_, "x") => Err(miss()),
            _ => Err(ChatError::new(Kind::RateLimit, "slow down")
                .with_retry_after(Duration::from_secs(60))),
        }
    }

    async fn quota(&self, _acc: &Account) -> Result<Quota, ChatError> {
        Ok(Quota::default())
    }
}

fn target(model: &str) -> Target {
    Target {
        provider: "fake".to_string(),
        model: model.to_string(),
    }
}

fn setup() -> (Arc<ob_router::Router>, Arc<Tiered>) {
    let provider = Arc::new(Tiered {
        knows_catalogs: AtomicBool::new(false),
        calls: Mutex::new(Vec::new()),
    });
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            concurrency: 1,
            queue_wait: Duration::from_secs(30),
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![Arc::clone(&provider) as Arc<dyn Provider>],
        vec![
            support::account("a", "fake"),
            support::account("b", "fake"),
            support::account("c", "fake"),
        ],
    );
    (router, provider)
}

/// Cools `a` and `b` for `m`, then keeps `c` busy with an `x` answer that stays open.
async fn cool_and_occupy(router: &ob_router::Router) -> EventStream {
    let first = router
        .chat(&target("m"), &AccountFilter::Any, contract_request("m"))
        .await
        .unwrap_err();
    // `c`'s refusal does not replace the real 429 that `a` and `b` answered.
    assert_eq!(first.kind, Kind::RateLimit, "{first:?}");
    router
        .chat(&target("x"), &AccountFilter::Any, contract_request("x"))
        .await
        .unwrap()
        .stream
}

/// Without the provider's catalog knowledge the router still learns from `c`'s first miss
/// (remembered for 6 h), so the next request for `m` no longer queues 20 s behind the busy `c`
/// only to be refused there.
#[tokio::test(start_paused = true)]
async fn without_catalog_knowledge_a_remembered_miss_answers_the_cooling_at_once() {
    let (router, provider) = setup();
    let busy = cool_and_occupy(&router).await;
    let dialled = provider.calls.lock().unwrap().len();

    let started = Instant::now();
    let error = router
        .chat(&target("m"), &AccountFilter::Any, contract_request("m"))
        .await
        .map(|_| ())
        .unwrap_err();
    assert_eq!(error.code.as_deref(), Some("account_cooling"), "{error:?}");
    assert_eq!(started.elapsed(), Duration::ZERO, "no wait for the busy c");
    assert_eq!(provider.calls.lock().unwrap().len(), dialled);
    drop(busy);
}

#[tokio::test(start_paused = true)]
async fn with_catalog_knowledge_every_account_cooling_answers_at_once() {
    let (router, provider) = setup();
    let busy = cool_and_occupy(&router).await;
    provider.knows_catalogs.store(true, Ordering::SeqCst);
    let dialled = provider.calls.lock().unwrap().len();

    let started = Instant::now();
    let error = router
        .chat(&target("m"), &AccountFilter::Any, contract_request("m"))
        .await
        .map(|_| ())
        .unwrap_err();
    assert_eq!(started.elapsed(), Duration::ZERO, "no wait for the busy c");
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("account_cooling"), "{error:?}");
    assert!(
        error.retry_after.unwrap() > Duration::from_secs(50),
        "{error:?}"
    );
    assert_eq!(
        provider.calls.lock().unwrap().len(),
        dialled,
        "no account was dialled for m"
    );

    // A request for a model the busy account serves still queues for it.
    let queued = {
        let router = Arc::clone(&router);
        tokio::spawn(async move {
            router
                .chat(&target("x"), &AccountFilter::Any, contract_request("x"))
                .await
                .map(|routed| routed.account.0)
        })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    drop(busy);
    assert_eq!(queued.await.unwrap().unwrap(), "c");
}
