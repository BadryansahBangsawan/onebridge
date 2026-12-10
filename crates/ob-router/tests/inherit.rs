#![allow(clippy::unwrap_used)]

//! `Router::inherit`: a rebuilt router reuses the account runtimes of the one it replaces and
//! resizes their concurrency slots in place when the setting changed.

mod support;

use std::{sync::Arc, time::Duration};

use ob_core::testkit::contract_request;
use ob_router::{AccountFilter, ProviderPolicy, Router, RouterConfig, Target};
use support::Scripted;

fn config(concurrency: usize) -> RouterConfig {
    RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            concurrency,
            max_queue: 0,
            queue_wait: Duration::from_millis(50),
            ..ProviderPolicy::default()
        },
    )
}

fn rebuilt(old: &Router, provider: &Arc<Scripted>, concurrency: usize) -> Arc<Router> {
    let (next, _) = support::router_with(
        config(concurrency),
        vec![Arc::clone(provider) as Arc<dyn ob_core::Provider>],
        Vec::new(),
    );
    next.inherit(old);
    next.set_accounts(vec![support::account("a", "fake")]);
    next
}

fn target() -> Target {
    Target {
        provider: "fake".to_string(),
        model: "m".to_string(),
    }
}

async fn admitted(router: &Router) -> Option<ob_router::Routed> {
    router
        .chat(&target(), &AccountFilter::Any, contract_request("m"))
        .await
        .ok()
}

#[tokio::test]
async fn a_rebuild_resizes_the_slots_and_counts_running_streams() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.hold("a");
    let (old, _) = support::router_with(
        config(1),
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![support::account("a", "fake")],
    );
    let first = admitted(&old).await.unwrap();

    // Concurrency 1 → 2: one more slot, the running stream still holds the first.
    let wider = rebuilt(&old, &provider, 2);
    let second = admitted(&wider).await.expect("the added slot admits");
    assert!(
        admitted(&wider).await.is_none(),
        "the running streams must still count against the two slots"
    );

    // 2 → 1 while both run: nothing is admitted until both have ended.
    let narrower = rebuilt(&wider, &provider, 1);
    drop(first);
    tokio::task::yield_now().await;
    assert!(
        admitted(&narrower).await.is_none(),
        "one slot, still taken by the second stream"
    );
    drop(second);
    tokio::task::yield_now().await;
    assert!(admitted(&narrower).await.is_some());
}
