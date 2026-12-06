#![allow(clippy::unwrap_used)]

mod support;

use std::{sync::Arc, time::Duration};

use ob_core::testkit::{FakeProvider, contract_request};
use ob_core::{
    AccountId, AccountLease, AccountStatus, Cap, Caps, ChatEvent, ChatRequest, EventSink, Kind,
    Model, Quota, QuotaBucket,
};
use ob_router::{AccountFilter, ProviderPolicy, Router, RouterConfig, Strategy, Target};
use support::{Counting, RecordingSink, Scripted};

fn target(model: &str) -> Target {
    Target {
        provider: "fake".to_string(),
        model: model.to_string(),
    }
}

fn request(model: &str) -> ChatRequest {
    contract_request(model)
}

fn script_ok(provider: &FakeProvider) {
    provider.default_script(vec![
        ob_core::testkit::ScriptStep::Event(ChatEvent::Start {
            served_model: "m".to_string(),
        }),
        ob_core::testkit::ScriptStep::Event(ChatEvent::Delta("hi".to_string())),
        ob_core::testkit::ScriptStep::Event(ChatEvent::Done(ob_core::FinishReason::Stop)),
    ]);
}

async fn routed_account(router: &Router, filter: &AccountFilter, req: ChatRequest) -> AccountId {
    let routed = router.chat(&target("m"), filter, req).await.unwrap();
    let account = routed.account.clone();
    support::collect(routed.stream).await;
    account
}

#[tokio::test]
async fn rotate_is_the_default_and_alternates() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let (router, _) = support::router(
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "a"
    );
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "b"
    );
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "a"
    );
}

#[tokio::test]
async fn lru_picks_the_account_used_longest_ago() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::Lru,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "a"
    );
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "b"
    );
    // `a` is now the least recently used again.
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "a"
    );
}

#[tokio::test]
async fn fill_first_sticks_to_the_primary_while_it_is_idle() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            concurrency: 1,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    for _ in 0..3 {
        assert_eq!(
            routed_account(&router, &AccountFilter::Any, request("m"))
                .await
                .0,
            "a"
        );
    }
}

#[tokio::test]
async fn fill_first_borrows_an_idle_account_when_the_primary_is_busy() {
    let provider = Arc::new(Counting::new("fake"));
    provider.fake().default_script(vec![
        ob_core::testkit::ScriptStep::Event(ChatEvent::Start {
            served_model: "m".to_string(),
        }),
        ob_core::testkit::ScriptStep::Event(ChatEvent::Delta("hi".to_string())),
        ob_core::testkit::ScriptStep::Stall,
    ]);
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            concurrency: 1,
            max_queue: 0,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    // The first stream stays open and keeps `a`'s only slot.
    let first = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    assert_eq!(first.account.0, "a");

    let second = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    assert_eq!(second.account.0, "b");
    drop((first, second));
}

#[tokio::test]
async fn priority_serves_the_highest_priority_tier_and_round_robins_inside_it() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::Priority,
            ..ProviderPolicy::default()
        },
    );
    let mut a = support::account("a", "fake");
    a.priority = 7;
    let mut b = support::account("b", "fake");
    b.priority = 3;
    let mut c = support::account("c", "fake");
    c.priority = 7;
    let (router, _) = support::router_with(config, vec![provider], vec![a, b, c]);

    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "a"
    );
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "c"
    );
    // `b` (priority 3) is never chosen while a priority-7 account is healthy.
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "a"
    );
}

#[tokio::test]
async fn filter_limits_to_group_or_account_and_denies_scope() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let mut a = support::account("a", "fake");
    a.group = Some("g1".to_string());
    let mut b = support::account("b", "fake");
    b.group = Some("g2".to_string());
    let (router, _) = support::router_with(RouterConfig::default(), vec![provider], vec![a, b]);

    assert_eq!(
        routed_account(
            &router,
            &AccountFilter::Group("g1".to_string()),
            request("m")
        )
        .await
        .0,
        "a"
    );
    assert_eq!(
        routed_account(
            &router,
            &AccountFilter::Account(AccountId("b".to_string())),
            request("m")
        )
        .await
        .0,
        "b"
    );

    let denied = router
        .chat(
            &target("m"),
            &AccountFilter::Group("missing".to_string()),
            request("m"),
        )
        .await
        .unwrap_err();
    assert_eq!(denied.kind, Kind::BadRequest);
    assert_eq!(denied.code.as_deref(), Some("scope_denied"));

    let denied = router
        .chat(
            &target("m"),
            &AccountFilter::Account(AccountId("zzz".to_string())),
            request("m"),
        )
        .await
        .unwrap_err();
    assert_eq!(denied.kind, Kind::BadRequest);
}

struct OnlyLeased(Vec<&'static str>);

impl AccountLease for OnlyLeased {
    fn is_leased(&self, account: &AccountId) -> bool {
        self.0.iter().any(|id| *id == account.0)
    }
}

#[tokio::test]
async fn leased_and_unhealthy_accounts_are_skipped() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let mut expired = support::account("a", "fake");
    expired.status = AccountStatus::Expired;
    let mut paused = support::account("b", "fake");
    paused.status = AccountStatus::Paused;
    let sink = Arc::new(RecordingSink::default());
    let events: Arc<dyn EventSink> = Arc::clone(&sink) as Arc<dyn EventSink>;
    let lease: Arc<dyn AccountLease> = Arc::new(OnlyLeased(vec!["c"]));
    let router = Router::new(RouterConfig::default(), vec![provider], events, Some(lease));
    router.set_accounts(vec![
        expired,
        paused,
        support::account("c", "fake"),
        support::account("d", "fake"),
    ]);

    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "d"
    );

    let mut expired = support::account("e1", "fake");
    expired.status = AccountStatus::Expired;
    let mut paused = support::account("p1", "fake");
    paused.status = AccountStatus::Paused;
    router.set_accounts(vec![expired, paused]);
    let error = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("no_active_account"));
}

#[tokio::test]
async fn a_depleted_bucket_without_a_reset_is_quota_not_auth() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let (router, _) = support::router(vec![provider], vec![support::account("a", "fake")]);
    let a = AccountId("a".to_string());
    router.set_quota(
        &a,
        Quota {
            buckets: vec![QuotaBucket {
                bucket: "credits".to_string(),
                group: None,
                remaining: 0.0,
                total: Some(1.0),
                reset_at_ms: None,
                synthetic: false,
            }],
        },
    );

    let error = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Quota);
    assert_eq!(error.code.as_deref(), Some("quota_exhausted"));
    assert_eq!(error.http_status(), 429);
}

fn quota(bucket: &str, remaining: f64, reset_in_secs: i64) -> Quota {
    Quota {
        buckets: vec![QuotaBucket {
            bucket: bucket.to_string(),
            group: None,
            remaining,
            total: Some(1.0),
            reset_at_ms: Some(ob_core_now_ms() + reset_in_secs * 1000),
            synthetic: bucket.starts_with("sub:"),
        }],
    }
}

fn ob_core_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[tokio::test]
async fn quota_buckets_block_only_what_they_cover() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let (router, _) = support::router(
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );
    let a = AccountId("a".to_string());

    // A bucket for another model does not block this one.
    router.set_quota(&a, quota("sub:other-model", 0.0, 600));
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "a"
    );

    // The bucket for this model does.
    router.set_quota(&a, quota("sub:m", 0.0, 600));
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "b"
    );

    // An account-wide empty bucket blocks unless the model is marked free_unlimited.
    router.set_quota(&a, quota("credits", 0.0, 600));
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "b"
    );
    router.set_catalog(
        "fake",
        vec![Model {
            id: "m".to_string(),
            display: None,
            context: None,
            caps: Caps {
                tools: Cap::Unknown,
                vision: Cap::Unknown,
                reasoning: Cap::Unknown,
                flags: serde_json::json!({ "free_unlimited": true })
                    .as_object()
                    .cloned()
                    .unwrap(),
            },
        }],
    );
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "a"
    );
}

#[tokio::test]
async fn catalog_publishes_canonical_ids_and_passthrough_routes_unknown_models() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let (router, _) = support::router(vec![provider], vec![support::account("a", "fake")]);
    router.set_catalog(
        "fake",
        vec![Model {
            id: "m".to_string(),
            display: None,
            context: None,
            caps: Caps::default(),
        }],
    );
    let catalog = router.catalog();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].public_id, "fake/m");
    assert_eq!(catalog[0].model.id, "m");

    // Default mode is passthrough: a model missing from the catalog still routes.
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("not-in-catalog"))
            .await
            .0,
        "a"
    );

    // Strict mode refuses it with model_not_found.
    let mut config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            passthrough: false,
            ..ProviderPolicy::default()
        },
    );
    config.max_attempts = 3;
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let (strict, _) =
        support::router_with(config, vec![provider], vec![support::account("a", "fake")]);
    strict.set_catalog(
        "fake",
        router.catalog().into_iter().map(|e| e.model).collect(),
    );
    let error = strict
        .chat(
            &target("not-in-catalog"),
            &AccountFilter::Any,
            request("not-in-catalog"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Unsupported);
    assert_eq!(error.code.as_deref(), Some("model_not_found"));
}

#[tokio::test]
async fn a_conversation_sticks_to_the_account_that_served_it() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let (router, _) = support::router(
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    let mut first = request("m");
    first.conversation_key = Some("conv-1".to_string());
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, first).await.0,
        "a"
    );

    let mut second = request("m");
    second.conversation_key = Some("conv-1".to_string());
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, second).await.0,
        "a"
    );

    // A different conversation follows the rotation again (cursor sits after `a`).
    let mut other = request("m");
    other.conversation_key = Some("conv-2".to_string());
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, other).await.0,
        "b"
    );
}

#[tokio::test]
async fn a_provider_without_account_rows_uses_its_shared_account() {
    let provider =
        Arc::new(Scripted::new("fake").with_shared(support::account("free-shared", "fake")));
    let (router, _) = support::router(vec![provider], vec![]);
    let routed = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "free-shared");
    assert_eq!(routed.attempts, 1);
    support::collect(routed.stream).await;
}

#[tokio::test]
async fn retry_after_of_a_full_queue_is_reported() {
    let provider = Arc::new(Counting::new("fake"));
    provider.fake().default_script(vec![
        ob_core::testkit::ScriptStep::Event(ChatEvent::Start {
            served_model: "m".to_string(),
        }),
        ob_core::testkit::ScriptStep::Event(ChatEvent::Delta("hi".to_string())),
        ob_core::testkit::ScriptStep::Stall,
    ]);
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            concurrency: 1,
            max_queue: 0,
            queue_wait: Duration::from_secs(30),
            ..ProviderPolicy::default()
        },
    );
    let (router, _) =
        support::router_with(config, vec![provider], vec![support::account("a", "fake")]);
    let first = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    let error = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert!(error.retry_after.is_some());
    drop(first);
}
