#![allow(clippy::unwrap_used)]

mod support;

use std::{sync::Arc, time::Duration};

use ob_core::testkit::contract_request;
use ob_core::{ChatEvent, ChatRequest, Kind};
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
