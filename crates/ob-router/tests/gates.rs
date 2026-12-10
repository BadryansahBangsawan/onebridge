#![allow(clippy::unwrap_used)]

mod support;

use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use ob_core::testkit::contract_request;
use ob_core::{
    Account, ChatError, ChatEvent, ChatRequest, EventStream, Kind, Model, Provider, Quota,
};
use ob_router::{AccountFilter, ProviderPolicy, RouterConfig, Target};
use support::Counting;

fn target() -> Target {
    Target {
        provider: "fake".to_string(),
        model: "m".to_string(),
    }
}

fn request() -> ChatRequest {
    contract_request("m")
}

fn counting_with_stall(id: &str) -> Arc<Counting> {
    let provider = Arc::new(Counting::new(id));
    provider.fake().default_script(vec![
        ob_core::testkit::ScriptStep::Event(ChatEvent::Start {
            served_model: "m".to_string(),
        }),
        ob_core::testkit::ScriptStep::Event(ChatEvent::Delta("hi".to_string())),
        ob_core::testkit::ScriptStep::Stall,
    ]);
    provider
}

#[tokio::test(start_paused = true)]
async fn rpm_bucket_limits_per_account_and_refills() {
    let provider = Arc::new(Counting::new("fake"));
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            rpm: Some(2),
            concurrency: 4,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) =
        support::router_with(config, vec![provider], vec![support::account("a", "fake")]);

    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    let limited = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap_err();
    assert_eq!(limited.kind, Kind::RateLimit);
    assert_eq!(limited.code.as_deref(), Some("rpm_limit"));
    let retry_after = limited.retry_after.unwrap();
    assert!(retry_after >= Duration::from_secs(29));
    assert!(retry_after <= Duration::from_secs(30));

    tokio::time::advance(Duration::from_secs(30)).await;
    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
}

/// An RPM of 0 is "no limit", the same as `None`: it must neither panic (a 0-capacity
/// bucket divides by zero into an infinite retry delay) nor block the provider forever.
#[tokio::test]
async fn rpm_zero_means_no_limit() {
    let provider = Arc::new(Counting::new("fake"));
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            rpm: Some(0),
            concurrency: 4,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) =
        support::router_with(config, vec![provider], vec![support::account("a", "fake")]);

    for _ in 0..3 {
        router
            .chat(&target(), &AccountFilter::Any, request())
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn concurrent_admissions_never_overspend_the_rpm_bucket() {
    let provider = Arc::new(Counting::new("fake"));
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            rpm: Some(2),
            concurrency: 2,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) =
        support::router_with(config, vec![provider], vec![support::account("a", "fake")]);
    let mut calls = Vec::new();
    for _ in 0..6 {
        let router = Arc::clone(&router);
        calls.push(async move { router.chat(&target(), &AccountFilter::Any, request()).await });
    }
    let results = futures::future::join_all(calls).await;
    let ok = results.iter().filter(|result| result.is_ok()).count();
    let limited = results
        .iter()
        .filter_map(|result| result.as_ref().err())
        .filter(|error| error.kind == Kind::RateLimit)
        .count();
    assert_eq!(ok, 2, "bucket has two tokens per minute");
    assert_eq!(limited, 4);
}

#[tokio::test]
async fn a_queued_request_runs_when_the_slot_frees() {
    let provider = counting_with_stall("fake");
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            concurrency: 1,
            max_queue: 4,
            queue_wait: Duration::from_millis(500),
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider.clone()],
        vec![support::account("a", "fake")],
    );
    let first = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();

    let waiting = {
        let router = Arc::clone(&router);
        tokio::spawn(async move { router.chat(&target(), &AccountFilter::Any, request()).await })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    provider.fake().default_script(vec![
        ob_core::testkit::ScriptStep::Event(ChatEvent::Start {
            served_model: "m".to_string(),
        }),
        ob_core::testkit::ScriptStep::Event(ChatEvent::Delta("hi".to_string())),
        ob_core::testkit::ScriptStep::Event(ChatEvent::Done(ob_core::FinishReason::Stop)),
    ]);
    drop(first);
    let second = waiting.await.unwrap().unwrap();
    assert_eq!(second.account.0, "a");
    support::collect(second.stream).await;
}

#[tokio::test(start_paused = true)]
async fn dropping_the_client_stream_cancels_the_upstream_and_frees_the_slot() {
    let provider = Arc::new(Cancellable::new("fake"));
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            concurrency: 1,
            max_queue: 1,
            queue_wait: Duration::from_millis(500),
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![Arc::clone(&provider) as Arc<dyn Provider>],
        vec![support::account("a", "fake")],
    );

    let mut routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert!(matches!(
        routed.stream.next().await.unwrap().unwrap(),
        ChatEvent::Start { .. }
    ));
    assert!(!provider.dropped());

    // The client goes away: the server drops the response body, which must drop the
    // upstream stream (cancel it) and release the concurrency permit.
    drop(routed);
    assert!(
        provider.dropped(),
        "dropping the client stream must cancel the upstream request"
    );

    // With the permit back, the same single-slot account admits a new request at once.
    let routed = tokio::time::timeout(Duration::from_millis(1), async {
        router
            .chat(&target(), &AccountFilter::Any, request())
            .await
            .unwrap()
    })
    .await
    .expect("the freed permit admits the next request without waiting");
    assert_eq!(routed.account.0, "a");
    drop(routed);
}

/// Answers `Start`, `Delta`, then holds the stream open until it is dropped, and records that
/// drop. That is how a real provider's response body behaves when the client disconnects.
struct Cancellable {
    dropped: Arc<AtomicBool>,
}

impl Cancellable {
    fn new(_id: &str) -> Self {
        Self {
            dropped: Arc::new(AtomicBool::new(false)),
        }
    }

    fn dropped(&self) -> bool {
        self.dropped.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Provider for Cancellable {
    fn id(&self) -> &str {
        "fake"
    }

    async fn models(&self, _acc: &Account) -> Result<Vec<Model>, ChatError> {
        Ok(Vec::new())
    }

    async fn chat(&self, _acc: &Account, _req: ChatRequest) -> Result<EventStream, ChatError> {
        let events = futures::stream::iter(vec![
            Ok(ChatEvent::Start {
                served_model: "m".to_string(),
            }),
            Ok(ChatEvent::Delta("hi".to_string())),
        ])
        .chain(futures::stream::pending());
        Ok(Box::pin(Guarded {
            inner: Box::pin(events),
            dropped: Arc::clone(&self.dropped),
        }))
    }

    async fn quota(&self, _acc: &Account) -> Result<Quota, ChatError> {
        Ok(Quota::default())
    }
}

struct Guarded {
    inner: Pin<Box<dyn Stream<Item = Result<ChatEvent, ChatError>> + Send>>,
    dropped: Arc<AtomicBool>,
}

impl Stream for Guarded {
    type Item = Result<ChatEvent, ChatError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn queue_wait_timeout_is_a_429_with_retry_after() {
    let provider = counting_with_stall("fake");
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            concurrency: 1,
            max_queue: 4,
            queue_wait: Duration::from_millis(40),
            ..ProviderPolicy::default()
        },
    );
    let (router, _) =
        support::router_with(config, vec![provider], vec![support::account("a", "fake")]);
    let first = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("account_busy"));
    assert!(error.retry_after.is_some());
    drop(first);
}

#[tokio::test]
async fn min_interval_blocks_a_second_start_until_it_elapses() {
    let provider = Arc::new(Counting::new("fake"));
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            concurrency: 2,
            min_interval: Duration::from_millis(100),
            max_queue: 4,
            queue_wait: Duration::from_millis(20),
            ..ProviderPolicy::default()
        },
    );
    let (router, _) =
        support::router_with(config, vec![provider], vec![support::account("a", "fake")]);
    let first = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("account_busy"));
    drop(first);

    tokio::time::sleep(Duration::from_millis(120)).await;
    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
}

/// Live FreePi: `select_ms` up to 8 s and `route_ms` up to 34 s while the upstream answered
/// in at most 9 s. With every account busy, a request queued on the first account in strategy
/// order only, even when another one freed up first. It now takes the first slot that frees.
#[tokio::test(start_paused = true)]
async fn an_unpinned_request_takes_the_first_account_that_frees() {
    let provider = counting_with_stall("fake");
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: ob_router::Strategy::FillFirst,
            concurrency: 1,
            queue_wait: Duration::from_secs(10),
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );
    let on_a = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    let on_b = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(
        (on_a.account.0.as_str(), on_b.account.0.as_str()),
        ("a", "b")
    );

    let started = tokio::time::Instant::now();
    let queued = {
        let router = Arc::clone(&router);
        tokio::spawn(async move {
            router
                .chat(&target(), &AccountFilter::Any, request())
                .await
                .map(|routed| routed.account.0)
        })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    drop(on_b);

    assert_eq!(queued.await.unwrap().unwrap(), "b");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "waited {:?} for a slot that freed after 1 s",
        started.elapsed()
    );
    drop(on_a);
}
