#![allow(clippy::unwrap_used)]

mod support;

use std::{
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};

use async_trait::async_trait;
use futures::Stream;
use ob_core::{
    Account, ChatError, ChatEvent, ChatRequest, EventStream, FinishReason, Kind, Model, Provider,
    Quota,
};
use ob_router::{Combo, ComboMode, Entry, ErrorClass, Router, RouterConfig};
use support::Scripted;

fn request(model: &str) -> ChatRequest {
    ob_core::testkit::contract_request(model)
}

fn router(
    providers: Vec<Arc<dyn Provider>>,
    accounts: Vec<ob_core::Account>,
) -> (Arc<Router>, Arc<support::RecordingSink>) {
    support::router_with(RouterConfig::default(), providers, accounts)
}

fn free_combo(name: &str, steps: &[&str]) -> Combo {
    Combo {
        name: name.to_string(),
        mode: ComboMode::Fallback,
        steps: steps.iter().map(|s| s.to_string()).collect(),
        stickiness: 1,
        step_over: ErrorClass::STEPS.to_vec(),
    }
}

#[tokio::test(start_paused = true)]
async fn a_combo_resolves_and_reports_the_step_that_served() {
    let free = Arc::new(Scripted::new("free"));
    free.ok("f1");
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone(), gemini.clone()];
    let (router, _) = router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    router.set_combos(vec![free_combo("chain", &["free/m1", "gemini/m2"])]);

    let target = router.resolve(Entry::V1, "combo:chain").unwrap();
    let routed = router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:chain"),
        )
        .await
        .unwrap();
    assert_eq!(routed.provider, "free");
    assert_eq!(routed.model, "m1");
    assert_eq!(routed.attempts, 1);
    assert_eq!(free.called_accounts().len(), 1);
    assert!(gemini.called_accounts().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_failed_step_moves_to_the_next_before_the_commit_point() {
    let free = Arc::new(Scripted::new("free"));
    free.error("f1", ChatError::new(Kind::Quota, "out"));
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone(), gemini.clone()];
    let (router, sink) = router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    router.set_combos(vec![free_combo("chain", &["free/m1", "gemini/m2"])]);

    let target = router.resolve(Entry::V1, "combo:chain").unwrap();
    let routed = router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:chain"),
        )
        .await
        .unwrap();
    assert_eq!(routed.provider, "gemini");
    assert_eq!(routed.model, "m2");
    assert_eq!(routed.attempts, 2);
    // The quota failure on the first account is still recorded as a cooldown.
    assert_eq!(sink.status_events().len(), 0);
}

#[tokio::test(start_paused = true)]
async fn capacity_moves_to_the_next_step_and_bad_request_stops_the_chain() {
    let free = Arc::new(Scripted::new("free"));
    free.error("f1", ChatError::new(Kind::Capacity, "busy"));
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone(), gemini.clone()];
    let (router, _) = router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    router.set_combos(vec![free_combo("chain", &["free/m1", "gemini/m2"])]);
    let target = router.resolve(Entry::V1, "combo:chain").unwrap();
    let routed = router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:chain"),
        )
        .await
        .unwrap();
    assert_eq!(routed.provider, "gemini");

    // A bad request is the client's mistake: it never walks to the second step.
    free.error("f1", ChatError::new(Kind::BadRequest, "bad"));
    let error = router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:chain"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::BadRequest);
    assert_eq!(free.called_accounts().len(), 2);
    assert_eq!(gemini.called_accounts().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_step_over_list_without_capacity_returns_the_capacity_error() {
    let free = Arc::new(Scripted::new("free"));
    free.error("f1", ChatError::new(Kind::Capacity, "busy"));
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone(), gemini.clone()];
    let (router, _) = router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    let mut combo = free_combo("chain", &["free/m1", "gemini/m2"]);
    combo.step_over = vec![
        ErrorClass::Quota,
        ErrorClass::RateLimit,
        ErrorClass::ServerError,
    ];
    router.set_combos(vec![combo]);

    let target = router.resolve(Entry::V1, "combo:chain").unwrap();
    let error = router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:chain"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Capacity);
    assert_eq!(free.called_accounts().len(), 1);
    assert!(
        gemini.called_accounts().is_empty(),
        "capacity was not a step-over reason"
    );
}

#[tokio::test(start_paused = true)]
async fn a_step_over_list_that_keeps_quota_moves_to_the_next_step() {
    let free = Arc::new(Scripted::new("free"));
    free.error("f1", ChatError::new(Kind::Quota, "out"));
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone(), gemini.clone()];
    let (router, _) = router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    let mut combo = free_combo("chain", &["free/m1", "gemini/m2"]);
    combo.step_over = vec![ErrorClass::Quota];
    router.set_combos(vec![combo]);

    let target = router.resolve(Entry::V1, "combo:chain").unwrap();
    let routed = router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:chain"),
        )
        .await
        .unwrap();
    assert_eq!(routed.provider, "gemini");
    assert_eq!(routed.attempts, 2);
}

#[tokio::test(start_paused = true)]
async fn fallback_always_starts_at_the_head() {
    let free = Arc::new(Scripted::new("free"));
    free.ok("f1");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone()];
    let (router, _) = router(providers, vec![support::account("f1", "free")]);
    router.set_combos(vec![free_combo("chain", &["free/a", "free/b"])]);
    let target = router.resolve(Entry::V1, "combo:chain").unwrap();
    for _ in 0..3 {
        router
            .chat(
                &target,
                &ob_router::AccountFilter::Any,
                request("combo:chain"),
            )
            .await
            .unwrap();
    }
    let models: Vec<String> = free.calls().into_iter().map(|(_, model)| model).collect();
    assert_eq!(models, vec!["a", "a", "a"]);
}

#[tokio::test(start_paused = true)]
async fn round_robin_keeps_a_step_for_its_stickiness_then_rotates() {
    let free = Arc::new(Scripted::new("free"));
    free.ok("f1");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone()];
    let (router, _) = router(providers, vec![support::account("f1", "free")]);
    router.set_combos(vec![Combo {
        name: "rr".to_string(),
        mode: ComboMode::RoundRobin,
        steps: vec!["free/a".to_string(), "free/b".to_string()],
        stickiness: 2,
        step_over: ErrorClass::STEPS.to_vec(),
    }]);
    let target = router.resolve(Entry::V1, "combo:rr").unwrap();
    for _ in 0..5 {
        router
            .chat(&target, &ob_router::AccountFilter::Any, request("combo:rr"))
            .await
            .unwrap();
    }
    let models: Vec<String> = free.calls().into_iter().map(|(_, model)| model).collect();
    assert_eq!(models, vec!["a", "a", "b", "b", "a"]);
}

#[tokio::test(start_paused = true)]
async fn a_gone_step_is_skipped_and_logged() {
    let free = Arc::new(Scripted::new("free"));
    free.ok("f1");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone()];
    let (router, sink) = router(providers, vec![support::account("f1", "free")]);
    router.set_gone_models(vec![("free".to_string(), "a".to_string())]);
    router.set_combos(vec![free_combo("chain", &["free/a", "free/b"])]);
    let target = router.resolve(Entry::V1, "combo:chain").unwrap();
    let routed = router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:chain"),
        )
        .await
        .unwrap();
    assert_eq!(routed.model, "b");
    let skipped: Vec<_> = sink
        .events()
        .into_iter()
        .filter(|event| event.kind == "combo.step_skipped")
        .collect();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].data["step"], "free/a");
}

#[tokio::test(start_paused = true)]
async fn combos_are_listed_in_the_catalog_once() {
    let free = Arc::new(Scripted::new("free"));
    let providers: Vec<Arc<dyn Provider>> = vec![free];
    let (router, _) = router(providers, vec![]);
    router.set_combos(vec![free_combo("chain", &["free/a", "free/b"])]);
    let ids: Vec<String> = router
        .catalog()
        .into_iter()
        .map(|entry| entry.public_id)
        .collect();
    assert_eq!(ids, vec!["combo:chain"]);
}

#[tokio::test(start_paused = true)]
async fn an_unknown_combo_is_unsupported() {
    let free = Arc::new(Scripted::new("free"));
    let providers: Vec<Arc<dyn Provider>> = vec![free];
    let (router, _) = router(providers, vec![]);
    let error = router.resolve(Entry::V1, "combo:nope").unwrap_err();
    assert_eq!(error.kind, Kind::Unsupported);
    assert_eq!(error.code.as_deref(), Some("combo_not_available"));
}

#[tokio::test(start_paused = true)]
async fn an_abandoned_step_is_cancelled_before_the_next_one_starts() {
    type Log = Arc<Mutex<Vec<&'static str>>>;
    struct Abandoning(Log);
    struct Serving(Log);

    struct AbandoningStream {
        step: u8,
        log: Log,
    }

    impl Stream for AbandoningStream {
        type Item = Result<ChatEvent, ChatError>;

        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            match self.step {
                0 => {
                    self.step = 1;
                    Poll::Ready(Some(Ok(ChatEvent::Start {
                        served_model: "m".to_string(),
                    })))
                }
                1 => {
                    self.step = 2;
                    Poll::Ready(Some(Err(ChatError::new(Kind::Upstream, "stalled"))))
                }
                // Stays open after the error, like a stalled upstream.
                _ => Poll::Pending,
            }
        }
    }

    impl Drop for AbandoningStream {
        fn drop(&mut self) {
            self.log.lock().unwrap().push("abandoned");
        }
    }

    #[async_trait]
    impl Provider for Abandoning {
        fn id(&self) -> &str {
            "free"
        }

        async fn models(&self, _acc: &Account) -> Result<Vec<Model>, ChatError> {
            Ok(Vec::new())
        }

        async fn chat(&self, _acc: &Account, _req: ChatRequest) -> Result<EventStream, ChatError> {
            Ok(Box::pin(AbandoningStream {
                step: 0,
                log: Arc::clone(&self.0),
            }))
        }

        async fn quota(&self, _acc: &Account) -> Result<Quota, ChatError> {
            Ok(Quota::default())
        }
    }

    #[async_trait]
    impl Provider for Serving {
        fn id(&self) -> &str {
            "gemini"
        }

        async fn models(&self, _acc: &Account) -> Result<Vec<Model>, ChatError> {
            Ok(Vec::new())
        }

        async fn chat(&self, _acc: &Account, _req: ChatRequest) -> Result<EventStream, ChatError> {
            self.0.lock().unwrap().push("served");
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

    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let providers: Vec<Arc<dyn Provider>> = vec![
        Arc::new(Abandoning(Arc::clone(&log))),
        Arc::new(Serving(Arc::clone(&log))),
    ];
    let (router, _) = router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    router.set_combos(vec![free_combo("chain", &["free/a", "gemini/b"])]);
    let target = router.resolve(Entry::V1, "combo:chain").unwrap();
    router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:chain"),
        )
        .await
        .unwrap();
    assert_eq!(*log.lock().unwrap(), vec!["abandoned", "served"]);
}

#[tokio::test(start_paused = true)]
async fn a_nested_combo_is_flattened_in_order() {
    let free = Arc::new(Scripted::new("free"));
    free.error("f1", ChatError::new(Kind::Quota, "out"));
    free.ok("f2");
    let providers: Vec<Arc<dyn Provider>> = vec![free.clone()];
    let (router, _) = router(
        providers,
        vec![
            support::account("f1", "free"),
            support::account("f2", "free"),
        ],
    );
    router.set_combos(vec![
        free_combo("inner", &["free/a", "free/b"]),
        free_combo("outer", &["combo:inner"]),
    ]);
    let target = router.resolve(Entry::V1, "combo:outer").unwrap();
    let routed = router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:outer"),
        )
        .await
        .unwrap();
    assert_eq!(routed.model, "a");
    assert_eq!(routed.account.0, "f2");
    let calls: Vec<String> = free.calls().into_iter().map(|(_, model)| model).collect();
    assert_eq!(calls, vec!["a", "a"]);
}

/// Finding 5: `chat_chain` reports the real number of account tries. Conversation refusals
/// do not spend attempt budget, so the budget delta cannot stand in for the count.
#[tokio::test(start_paused = true)]
async fn a_conversation_refusal_still_counts_as_an_attempt() {
    let fake = Arc::new(Scripted::new("fake"));
    for account in ["a", "b", "c"] {
        fake.error(
            account,
            ChatError::new(Kind::Conversation, "not this account"),
        );
    }
    fake.ok("d");
    let providers: Vec<Arc<dyn Provider>> = vec![fake.clone()];
    let (router, _) = router(
        providers,
        vec![
            support::account("a", "fake"),
            support::account("b", "fake"),
            support::account("c", "fake"),
            support::account("d", "fake"),
        ],
    );
    router.set_combos(vec![free_combo("chain", &["fake/m"])]);

    let target = router.resolve(Entry::V1, "combo:chain").unwrap();
    let routed = router
        .chat(
            &target,
            &ob_router::AccountFilter::Any,
            request("combo:chain"),
        )
        .await
        .unwrap();
    assert_eq!(routed.account.0, "d");
    assert_eq!(routed.attempts, 4);
}
