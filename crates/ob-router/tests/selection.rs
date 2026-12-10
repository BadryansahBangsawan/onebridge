#![allow(clippy::unwrap_used)]

mod support;

use std::{sync::Arc, time::Duration};

use ob_core::testkit::{FakeProvider, contract_request};
use ob_core::{
    AccountId, AccountLease, AccountStatus, Cap, Caps, ChatError, ChatEvent, ChatRequest,
    EventSink, Kind, Model, Quota, QuotaBucket,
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
async fn a_failure_that_transitions_an_account_blocks_it() {
    for (kind, expected) in [
        (Kind::Auth, AccountStatus::Expired),
        (Kind::Banned, AccountStatus::Quarantined),
    ] {
        let provider = Arc::new(Scripted::new("fake"));
        provider.script(
            "a",
            vec![Err(
                ob_core::ChatError::new(kind, "rejected").with_code("credential_rejected")
            )],
        );
        let (router, _) = support::router(vec![provider], vec![support::account("a", "fake")]);
        let a = AccountId("a".to_string());
        if let Ok(routed) = router
            .chat(&target("m"), &AccountFilter::Any, request("m"))
            .await
        {
            support::collect(routed.stream).await;
        }
        assert!(
            router.account_blocked(&a),
            "a {expected:?} account must count as blocked"
        );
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
async fn a_pinned_conversation_waits_for_its_account_instead_of_borrowing() {
    let provider = Arc::new(Counting::new("fake"));
    script_ok(provider.fake());
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            conversation_affinity: true,
            min_interval: Duration::from_millis(200),
            queue_wait: Duration::from_secs(2),
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    let mut first = request("m");
    first.conversation_key = Some("conv-1".to_string());
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, first).await.0,
        "a"
    );

    // `a` is inside its minimum gap, so it is only briefly unavailable. The conversation
    // must wait for that permit instead of moving to the idle `b`.
    let mut second = request("m");
    second.conversation_key = Some("conv-1".to_string());
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, second).await.0,
        "a"
    );
}

#[tokio::test]
async fn a_conversation_refusal_fails_over_without_cooling_and_repins() {
    let provider = Arc::new(Scripted::new("fake"));
    for account in ["a", "b"] {
        provider.error(
            account,
            ChatError::new(Kind::Conversation, "refused on another account")
                .with_code("conversation_foreign"),
        );
    }
    provider.ok("c");
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            conversation_affinity: true,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider],
        vec![
            support::account("a", "fake"),
            support::account("b", "fake"),
            support::account("c", "fake"),
        ],
    );

    let mut first = request("m");
    first.conversation_key = Some("conv-1".to_string());
    let routed = router
        .chat(&target("m"), &AccountFilter::Any, first)
        .await
        .unwrap();
    assert_eq!(routed.account.0, "c", "the owner account must answer");
    assert_eq!(routed.attempts, 3);
    support::collect(routed.stream).await;

    // A refusal says nothing about the account's health: it is still usable.
    for account in ["a", "b"] {
        assert!(
            router.cooldown(&AccountId(account.to_string())).is_none(),
            "a conversation refusal must not cool account {account}"
        );
    }

    // The conversation is now pinned to the account that accepted it.
    let mut second = request("m");
    second.conversation_key = Some("conv-1".to_string());
    let routed = router
        .chat(&target("m"), &AccountFilter::Any, second)
        .await
        .unwrap();
    assert_eq!(routed.account.0, "c");
    assert_eq!(routed.attempts, 1);
    support::collect(routed.stream).await;
}

#[tokio::test]
async fn a_conversation_refusal_does_not_spend_the_attempt_budget() {
    let provider = Arc::new(Scripted::new("fake"));
    for account in ["a", "b", "c"] {
        provider.error(
            account,
            ChatError::new(Kind::Conversation, "refused on another account")
                .with_code("conversation_foreign"),
        );
    }
    provider.ok("d");
    let config = RouterConfig {
        // Three steps, four accounts: a refusal on another account must not use one up.
        max_attempts: 3,
        ..RouterConfig::default()
    }
    .with_policy(
        "fake",
        ProviderPolicy {
            conversation_affinity: true,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider],
        vec![
            support::account("a", "fake"),
            support::account("b", "fake"),
            support::account("c", "fake"),
            support::account("d", "fake"),
        ],
    );

    let mut first = request("m");
    first.conversation_key = Some("conv-1".to_string());
    let routed = router
        .chat(&target("m"), &AccountFilter::Any, first)
        .await
        .unwrap();
    assert_eq!(routed.account.0, "d", "the owner is the fourth account");
    assert_eq!(routed.attempts, 4);
    support::collect(routed.stream).await;

    let mut second = request("m");
    second.conversation_key = Some("conv-1".to_string());
    let routed = router
        .chat(&target("m"), &AccountFilter::Any, second)
        .await
        .unwrap();
    assert_eq!(routed.account.0, "d");
    assert_eq!(routed.attempts, 1);
    support::collect(routed.stream).await;
}

#[tokio::test]
async fn a_non_conversation_failure_still_stops_at_max_attempts() {
    let provider = Arc::new(Scripted::new("fake"));
    for account in ["a", "b", "c", "d"] {
        provider.error(
            account,
            ChatError::new(Kind::RateLimit, "rate limited").with_code("rate_limited"),
        );
    }
    let config = RouterConfig {
        max_attempts: 3,
        ..RouterConfig::default()
    };
    let (router, _) = support::router_with(
        config,
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![
            support::account("a", "fake"),
            support::account("b", "fake"),
            support::account("c", "fake"),
            support::account("d", "fake"),
        ],
    );

    let error = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(
        provider.calls().len(),
        3,
        "a real failure still spends the attempt budget"
    );
}

/// The error Gemini returns when the model is missing from this account's own catalog
/// (catalogs differ per account, tier-dependent).
fn catalog_miss() -> ChatError {
    ChatError::new(
        Kind::Conversation,
        "gemini model m is not in the live registry; sync the catalog first",
    )
    .with_code("model_not_found")
    .with_status(404)
}

#[tokio::test]
async fn a_per_account_catalog_miss_fails_over_without_cooling_or_spending_an_attempt() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.error("a", catalog_miss());
    provider.ok("b");
    let config = RouterConfig {
        // One attempt: the refusal on `a` must not use it up.
        max_attempts: 1,
        ..RouterConfig::default()
    }
    .with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    let routed = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    assert_eq!(
        routed.account.0, "b",
        "the account that has the model answers"
    );
    assert_eq!(routed.attempts, 2);
    support::collect(routed.stream).await;
    assert!(
        router.cooldown(&AccountId("a".to_string())).is_none(),
        "a catalog miss must not cool the healthy account"
    );
}

#[tokio::test]
async fn a_catalog_miss_on_every_account_tries_each_once_and_reports_model_not_found() {
    let provider = Arc::new(Scripted::new("fake"));
    for account in ["a", "b", "c", "d"] {
        provider.error(account, catalog_miss());
    }
    // Four accounts, three attempts: the misses must not end the walk early.
    let (router, _) = support::router_with(
        RouterConfig {
            max_attempts: 3,
            ..RouterConfig::default()
        },
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![
            support::account("a", "fake"),
            support::account("b", "fake"),
            support::account("c", "fake"),
            support::account("d", "fake"),
        ],
    );

    let error = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap_err();
    assert_eq!(provider.calls().len(), 4, "every account is tried once");
    assert_eq!(error.code.as_deref(), Some("model_not_found"));
    assert_eq!(error.upstream_status, Some(404));
    for account in ["a", "b", "c", "d"] {
        assert!(
            router.cooldown(&AccountId(account.to_string())).is_none(),
            "a catalog miss must not cool account {account}"
        );
    }
}

/// Live Gemini (round 6): carbon is missing from one account's catalog and the accounts that
/// have it are cooling. The miss on the one account left must not become the answer: the
/// client gets the cooling answer with a Retry-After, as when every account cools.
#[tokio::test]
async fn a_catalog_miss_while_the_other_accounts_cool_reports_the_cooldown() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.error("a", catalog_miss());
    for account in ["b", "c"] {
        provider.error(
            account,
            ChatError::new(Kind::RateLimit, "slow down").with_retry_after(Duration::from_secs(60)),
        );
    }
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![
            support::account("a", "fake"),
            support::account("b", "fake"),
            support::account("c", "fake"),
        ],
    );

    // The first request cools `b` and `c` for the model.
    let first = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap_err();
    assert_eq!(first.kind, Kind::RateLimit, "{first:?}");

    // Only `a` is left, and it lacks the model: its remembered miss means it is not dialled.
    let calls_before = provider.called_accounts().len();
    let error = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap_err();
    assert_eq!(provider.called_accounts().len(), calls_before);
    assert_eq!(error.kind, Kind::RateLimit, "{error:?}");
    assert_eq!(error.code.as_deref(), Some("account_cooling"));
    let retry_after = error
        .retry_after
        .expect("cooling answer carries Retry-After");
    assert!(retry_after > Duration::from_secs(50), "{retry_after:?}");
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

#[test]
fn commandcode_defaults_to_priority_strategy() {
    let policy = ProviderPolicy::for_provider("commandcode");
    assert_eq!(policy.strategy, Strategy::Priority);
    assert_eq!(policy.concurrency, 4);
}

struct AllowlistProvider {
    id: String,
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl ob_core::Provider for AllowlistProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn models(
        &self,
        _acc: &ob_core::Account,
    ) -> Result<Vec<ob_core::Model>, ob_core::ChatError> {
        Ok(vec![])
    }

    async fn chat(
        &self,
        acc: &ob_core::Account,
        req: ChatRequest,
    ) -> Result<ob_core::EventStream, ob_core::ChatError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if acc.meta.get("fail_paid").and_then(|v| v.as_bool()) == Some(true)
            && !req.model.ends_with(":free")
        {
            return Err(ob_core::ChatError::new(
                Kind::Quota,
                "CommandCode account has insufficient credits",
            )
            .with_code("insufficient_credits")
            .with_status(400));
        }
        let events = vec![
            Ok(ChatEvent::Start {
                served_model: req.model,
            }),
            Ok(ChatEvent::Delta("ok".to_string())),
            Ok(ChatEvent::Done(ob_core::FinishReason::Stop)),
        ];
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn quota(&self, _acc: &ob_core::Account) -> Result<ob_core::Quota, ob_core::ChatError> {
        Ok(ob_core::Quota::default())
    }

    fn account_supports_model(&self, acc: &ob_core::Account, model: &str) -> bool {
        acc.meta
            .get("models")
            .and_then(|v| v.as_array())
            .is_some_and(|list| list.iter().any(|entry| entry.as_str() == Some(model)))
    }

    fn account_priority(&self, acc: &ob_core::Account) -> i32 {
        if acc.priority > 0 {
            acc.priority
        } else {
            match acc.plan.as_deref() {
                Some("go") => 7,
                Some("pro") => 5,
                _ => 0,
            }
        }
    }
}

#[tokio::test]
async fn router_filters_by_account_allowlist_uses_plan_priority_and_cools_only_paid_model() {
    let provider = Arc::new(AllowlistProvider {
        id: "commandcode".to_string(),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let mut a = support::account("a", "commandcode");
    a.plan = Some("go".to_string());
    a.meta = serde_json::json!({"models": ["m1", "paid", "m:free"], "fail_paid": true});

    let mut b = support::account("b", "commandcode");
    b.plan = Some("pro".to_string());
    b.meta = serde_json::json!({"models": ["m2", "paid"]});

    let mut c = support::account("c", "commandcode");
    c.meta = serde_json::json!({"models": ["m2"]});

    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![a, b, c],
    );

    let cc_target = |model: &str| Target {
        provider: "commandcode".to_string(),
        model: model.to_string(),
    };

    // Account `a` does not enable `m2`, so router skips it and picks `b` (pro=5 > c=0).
    let routed = router
        .chat(&cc_target("m2"), &AccountFilter::Any, request("m2"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 1);
    support::collect(routed.stream).await;

    // Unselected model across every account returns 400 invalid_request without calling chat.
    let calls_before = provider.calls.load(std::sync::atomic::Ordering::SeqCst);
    let err = router
        .chat(&cc_target("m3"), &AccountFilter::Any, request("m3"))
        .await
        .unwrap_err();
    assert_eq!(err.kind, Kind::BadRequest);
    assert_eq!(err.code.as_deref(), Some("invalid_request"));
    assert_eq!(err.message, "model is not enabled for this account");
    assert_eq!(
        provider.calls.load(std::sync::atomic::Ordering::SeqCst),
        calls_before
    );

    // Paid model hits `a` (go=7) first, gets Quota/insufficient_credits, cools down (a, paid),
    // and fails over to `b` (pro=5).
    let routed = router
        .chat(&cc_target("paid"), &AccountFilter::Any, request("paid"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 2);
    support::collect(routed.stream).await;

    // A second `paid` request skips cooled `a` and goes straight to `b` in 1 attempt.
    let routed = router
        .chat(&cc_target("paid"), &AccountFilter::Any, request("paid"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 1);
    support::collect(routed.stream).await;

    // Meanwhile `:free` on `a` is still active and unaffected by the `paid` cooldown.
    let routed = router
        .chat(&cc_target("m:free"), &AccountFilter::Any, request("m:free"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    support::collect(routed.stream).await;
}

#[tokio::test]
async fn router_uses_provider_plan_priority_when_the_account_priority_is_unset() {
    let provider = Arc::new(AllowlistProvider {
        id: "commandcode".to_string(),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let mut first = support::account("first", "commandcode");
    first.plan = Some("pro".to_string()); // preset 5
    first.meta = serde_json::json!({"models": ["m"]});
    let mut second = support::account("second", "commandcode");
    second.plan = Some("go".to_string()); // preset 7, must win despite being listed later
    second.meta = serde_json::json!({"models": ["m"]});

    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![first, second],
    );
    let routed = router
        .chat(
            &Target {
                provider: "commandcode".to_string(),
                model: "m".to_string(),
            },
            &AccountFilter::Any,
            request("m"),
        )
        .await
        .unwrap();
    assert_eq!(routed.account.0, "second");
    support::collect(routed.stream).await;
}

/// Finding 1: `select_ms` is admission time only. A slow upstream inflates `upstream_ms`,
/// never `select_ms`.
#[tokio::test(start_paused = true)]
async fn select_ms_excludes_the_upstream_call() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.ok("a");
    provider.delay("a", Duration::from_millis(300));
    let (router, _) = support::router(vec![provider], vec![support::account("a", "fake")]);

    let routed = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    assert_eq!(routed.upstream_ms, 300);
    assert_eq!(
        routed.select_ms, 0,
        "select_ms must not include the provider call"
    );
}

fn affinity_policy(rpm: Option<u32>, queue_wait: Duration) -> ProviderPolicy {
    ProviderPolicy {
        conversation_affinity: true,
        concurrency: 1,
        rpm,
        queue_wait,
        ..ProviderPolicy::default()
    }
}

fn pinned() -> ChatRequest {
    let mut request = request("m");
    request.conversation_key = Some("conv-1".to_string());
    request
}

/// Finding 2: a pinned account that is out of RPM goes back into the normal selection, so a
/// sole account answers `rpm_limit` with its Retry-After instead of `no_active_account`.
#[tokio::test]
async fn an_rpm_exhausted_pin_reports_rpm_limit() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.ok("a");
    let config = RouterConfig::default()
        .with_policy("fake", affinity_policy(Some(1), Duration::from_secs(30)));
    let (router, _) =
        support::router_with(config, vec![provider], vec![support::account("a", "fake")]);

    let routed = router
        .chat(&target("m"), &AccountFilter::Any, pinned())
        .await
        .unwrap();
    support::collect(routed.stream).await;

    let error = router
        .chat(&target("m"), &AccountFilter::Any, pinned())
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("rpm_limit"));
    assert!(error.retry_after.is_some(), "the pin's Retry-After is lost");
}

/// Finding 2: a pinned account that is busy *and* out of RPM must not queue on it; an idle
/// sibling serves instead.
#[tokio::test]
async fn a_busy_pin_out_of_rpm_falls_back_to_an_idle_sibling() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.ok("a");
    provider.ok("b");
    provider.hold("a");
    let config = RouterConfig::default()
        .with_policy("fake", affinity_policy(Some(1), Duration::from_millis(300)));
    let (router, _) = support::router_with(
        config,
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    let first = router
        .chat(&target("m"), &AccountFilter::Any, pinned())
        .await
        .unwrap();
    assert_eq!(first.account.0, "a");

    let second = router
        .chat(&target("m"), &AccountFilter::Any, pinned())
        .await
        .unwrap();
    assert_eq!(
        second.account.0, "b",
        "the pin queued behind a busy, RPM-dry account"
    );
    support::collect(second.stream).await;
}
/// Finding 3: a conversation refusal says nothing about account health: it must not demote a
/// healthy primary in fill-first.
#[tokio::test]
async fn a_conversation_refusal_does_not_demote_a_healthy_account() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.error("a", ChatError::new(Kind::Conversation, "not this account"));
    provider.ok("b");
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    let routed = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    support::collect(routed.stream).await;

    // The refusal was a one-off: `a` is healthy again for the next request.
    provider.ok("a");
    let routed = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    assert_eq!(
        routed.account.0, "a",
        "a conversation refusal demoted the healthy primary"
    );
}

fn fill_first() -> RouterConfig {
    RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            ..ProviderPolicy::default()
        },
    )
}

fn called(provider: &Scripted) -> Vec<String> {
    provider
        .called_accounts()
        .into_iter()
        .map(|id| id.0)
        .collect()
}

/// Live Gemini (3 days on bbserver): one account answered `model_not_found` 32 times because
/// the router kept picking it first. A miss is remembered per account+model for 6 h, so the
/// next request skips that account instead of paying a refused round trip.
#[tokio::test(start_paused = true)]
async fn a_catalog_miss_is_remembered_and_the_account_is_skipped_next_request() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.error("a", catalog_miss());
    provider.ok("b");
    let (router, _) = support::router_with(
        fill_first(),
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    for _ in 0..2 {
        assert_eq!(
            routed_account(&router, &AccountFilter::Any, request("m"))
                .await
                .0,
            "b"
        );
    }
    assert_eq!(
        called(&provider),
        ["a", "b", "b"],
        "the account that refused the model must be skipped on the next request"
    );

    // The miss expires after 6 h: the account may have gained the model since.
    tokio::time::advance(Duration::from_secs(6 * 3600 + 1)).await;
    provider.ok("a");
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, request("m"))
            .await
            .0,
        "a"
    );
}

/// Live Gemini: clients got 404 `model_not_found` for `gemini-4-carbon` 20 times while other
/// accounts served it. When the only other account that could serve is blocked (here
/// expired), the answer is that block, not a 404 that says the model does not exist.
#[tokio::test]
async fn a_catalog_miss_with_blocked_capable_siblings_is_not_a_404() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.error("a", catalog_miss());
    let mut expired = support::account("b", "fake");
    expired.status = AccountStatus::Expired;
    let (router, _) = support::router_with(
        fill_first(),
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![support::account("a", "fake"), expired],
    );

    // The first request dials `a`; the second skips its remembered miss. Both report the block.
    for _ in 0..2 {
        let error = router
            .chat(&target("m"), &AccountFilter::Any, request("m"))
            .await
            .unwrap_err();
        assert_eq!(
            error.code.as_deref(),
            Some("no_active_account"),
            "{error:?}"
        );
    }
}

/// A refusal on the next account must not hide the real upstream failure of the one before.
#[tokio::test]
async fn a_refusal_never_replaces_an_earlier_upstream_error() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.error(
        "a",
        ChatError::new(Kind::Upstream, "upstream answered 503")
            .with_code("upstream_error")
            .with_status(503),
    );
    provider.error("b", catalog_miss());
    let (router, _) = support::router_with(
        fill_first(),
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );

    let error = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap_err();
    assert_eq!(called(&provider), ["a", "b"]);
    assert_eq!(error.kind, Kind::Upstream, "{error:?}");
    assert_eq!(error.code.as_deref(), Some("upstream_error"));
}

/// Every account refuses the model: that is still a 404, also once the misses are remembered.
#[tokio::test]
async fn a_remembered_miss_on_every_account_is_still_model_not_found() {
    let provider = Arc::new(Scripted::new("fake"));
    for account in ["a", "b"] {
        provider.error(account, catalog_miss());
    }
    let (router, _) = support::router_with(
        fill_first(),
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );
    for _ in 0..2 {
        let error = router
            .chat(&target("m"), &AccountFilter::Any, request("m"))
            .await
            .unwrap_err();
        assert_eq!(error.code.as_deref(), Some("model_not_found"), "{error:?}");
        assert_eq!(error.upstream_status, Some(404));
    }
    assert_eq!(
        called(&provider),
        ["a", "b"],
        "the second request must not dial accounts that refused the model"
    );
}

/// Live FreePi: `concurrent` (the conversation's previous turn still runs upstream, retry
/// in ~5 s) cooled the pinned account, the request moved to a sibling, and FreePi refused it
/// there as `conversation_foreign`. A pinned conversation waits on its own account and
/// retries once instead, without a cooldown.
#[tokio::test(start_paused = true)]
async fn a_pinned_concurrent_waits_on_its_account() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.ok("a");
    provider.ok("b");
    let config =
        RouterConfig::default().with_policy("fake", affinity_policy(None, Duration::from_secs(30)));
    let (router, _) = support::router_with(
        config,
        vec![Arc::clone(&provider) as Arc<dyn ob_core::Provider>],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );
    assert_eq!(
        routed_account(&router, &AccountFilter::Any, pinned())
            .await
            .0,
        "a"
    );

    provider.error(
        "a",
        ChatError::new(
            Kind::RateLimit,
            "a turn of this conversation is still running",
        )
        .with_code("concurrent")
        .with_retry_after(Duration::from_secs(5)),
    );
    let second = {
        let router = Arc::clone(&router);
        tokio::spawn(async move { routed_account(&router, &AccountFilter::Any, pinned()).await })
    };
    // The running turn ends upstream before the retry.
    tokio::time::sleep(Duration::from_secs(1)).await;
    provider.ok("a");

    assert_eq!(second.await.unwrap().0, "a");
    assert_eq!(
        called(&provider),
        ["a", "a", "a"],
        "the sibling is never called"
    );
    assert!(
        router.cooldown(&AccountId("a".to_string())).is_none(),
        "waiting for the running turn must not cool the pinned account"
    );
}
