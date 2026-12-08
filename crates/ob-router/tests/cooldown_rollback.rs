#![allow(clippy::unwrap_used)]

//! Stall-tracker rollback must undo only what the failing attempt itself changed.
//!
//! A request whose accounts fail with `Kind::Upstream` rolls the cooldowns it recorded back.
//! An empty stream does not cool the account, so that rollback must not touch a cooldown a
//! concurrent request installed on the same account in the meantime.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use async_trait::async_trait;
use ob_core::{
    Account, AccountId, ChatError, ChatEvent, ChatRequest, EventStream, FinishReason, Kind, Model,
    Provider, Quota,
};
use ob_router::{AccountFilter, Target};
use tokio::sync::Semaphore;

/// Account `a`: first call ends its stream before answering (no cooldown), every later call
/// answers a real 429. Account `b`: waits for the test, then fails with a real upstream error.
struct Gated {
    a_calls: AtomicUsize,
    a_tried: Semaphore,
    release_b: Semaphore,
    calls: Mutex<Vec<AccountId>>,
}

impl Gated {
    fn new() -> Self {
        Self {
            a_calls: AtomicUsize::new(0),
            a_tried: Semaphore::new(0),
            release_b: Semaphore::new(0),
            calls: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl Provider for Gated {
    fn id(&self) -> &str {
        "fake"
    }

    async fn models(&self, _acc: &Account) -> Result<Vec<Model>, ChatError> {
        Ok(Vec::new())
    }

    async fn chat(&self, acc: &Account, req: ChatRequest) -> Result<EventStream, ChatError> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(acc.id.clone());
        }
        if acc.id.0 == "a" {
            if self.a_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.a_tried.add_permits(1);
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(ChatEvent::Start {
                        served_model: req.model.clone(),
                    }),
                    Ok(ChatEvent::Done(FinishReason::Stop)),
                ])));
            }
            return Err(ChatError::new(Kind::RateLimit, "too many requests")
                .with_retry_after(std::time::Duration::from_secs(60)));
        }
        let _ = self.release_b.acquire().await;
        Err(ChatError::new(Kind::Upstream, "upstream blew up"))
    }

    async fn quota(&self, _acc: &Account) -> Result<Quota, ChatError> {
        Ok(Quota::default())
    }
}

mod support;

fn target() -> Target {
    Target {
        provider: "fake".to_string(),
        model: "m".to_string(),
    }
}

fn request() -> ChatRequest {
    ob_core::testkit::contract_request("m")
}

#[tokio::test]
async fn a_stall_rollback_keeps_another_requests_cooldown() {
    let provider = Arc::new(Gated::new());
    let (router, _) = support::router(
        vec![Arc::clone(&provider) as Arc<dyn Provider>],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    // Request 1: `a` ends without an answer (no cooldown), then waits on `b`.
    let first = tokio::spawn({
        let router = Arc::clone(&router);
        async move { router.chat(&target(), &AccountFilter::Any, request()).await }
    });
    let _ = provider.a_tried.acquire().await;

    // Request 2: `a` answers a real 429 and is cooled for 60 s.
    let second = router
        .chat(
            &target(),
            &AccountFilter::Account(AccountId("a".to_string())),
            request(),
        )
        .await;
    assert_eq!(second.unwrap_err().kind, Kind::RateLimit);

    // Request 1 stalls out on `b`: two accounts failed with an upstream error, so it rolls
    // back what it recorded — but `a`'s cooldown belongs to request 2.
    provider.release_b.add_permits(1);
    let first = first.await.unwrap().unwrap_err();
    assert_eq!(first.kind, Kind::Upstream);

    let third = router
        .chat(
            &target(),
            &AccountFilter::Account(AccountId("a".to_string())),
            request(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        third.code.as_deref(),
        Some("account_cooling"),
        "the stall rollback erased another request's cooldown"
    );
}
