#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;

use ob_core::{
    Account, AccountId, AccountLease, ChatError, ChatRequest, Kind, Provider, Quota, QuotaBucket,
};
use ob_router::{AccountFilter, Entry, Router, RouterConfig, Strategy};
use support::Scripted;

fn request(model: &str) -> ChatRequest {
    ob_core::testkit::contract_request(model)
}

fn grouped(id: &str, provider: &str, group: &str) -> Account {
    let mut account = support::account(id, provider);
    account.group = Some(group.to_string());
    account
}

fn quota(remaining: f64) -> Quota {
    Quota {
        buckets: vec![QuotaBucket {
            bucket: "credits".to_string(),
            group: None,
            remaining,
            total: Some(1.0),
            reset_at_ms: None,
            synthetic: false,
        }],
    }
}

type Harness = (Arc<Router>, Arc<support::RecordingSink>);

fn sticky_router(accounts: Vec<Account>) -> Harness {
    let provider = Arc::new(Scripted::new("antigravity"));
    for account in &accounts {
        provider.ok(&account.id.0);
    }
    let providers: Vec<Arc<dyn Provider>> = vec![provider];
    support::router_with(RouterConfig::default(), providers, accounts)
}

async fn say(router: &Router, model: &str) -> Result<ob_router::Routed, ChatError> {
    let target = router.resolve(Entry::V1, model).unwrap();
    router
        .chat(&target, &AccountFilter::Any, request(model))
        .await
}

#[test]
fn antigravity_defaults_to_sticky() {
    assert_eq!(
        ob_router::ProviderPolicy::for_provider("antigravity").strategy,
        Strategy::Sticky
    );
    assert_eq!(
        ob_router::ProviderPolicy::for_provider("antigravity").reserve,
        0.05
    );
}

#[tokio::test(start_paused = true)]
async fn one_account_serves_until_it_reaches_the_reserve() {
    let (router, _) = sticky_router(vec![
        grouped("a1", "antigravity", "g"),
        grouped("a2", "antigravity", "g"),
    ]);
    for _ in 0..3 {
        assert_eq!(say(&router, "antigravity/m").await.unwrap().account.0, "a1");
    }
    router.set_quota(&AccountId("a1".to_string()), quota(0.5));
    assert_eq!(say(&router, "antigravity/m").await.unwrap().account.0, "a1");
    router.set_quota(&AccountId("a1".to_string()), quota(0.01));
    assert_eq!(say(&router, "antigravity/m").await.unwrap().account.0, "a2");
}

#[tokio::test(start_paused = true)]
async fn a_rate_limit_blip_fails_the_request_without_switching() {
    let provider = Arc::new(Scripted::new("antigravity"));
    provider.error("a1", ChatError::new(Kind::RateLimit, "slow down"));
    provider.ok("a2");
    let providers: Vec<Arc<dyn Provider>> = vec![provider.clone()];
    let (router, _) = support::router_with(
        RouterConfig::default(),
        providers,
        vec![
            grouped("a1", "antigravity", "g"),
            grouped("a2", "antigravity", "g"),
        ],
    );
    let error = say(&router, "antigravity/m").await.unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(
        provider.called_accounts(),
        vec![AccountId("a1".to_string())]
    );

    // The account is cooling now, so the next request is a 429 instead of a switch.
    let error = say(&router, "antigravity/m").await.unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(
        provider.called_accounts(),
        vec![AccountId("a1".to_string())]
    );
}

#[tokio::test(start_paused = true)]
async fn at_most_two_automatic_switches_per_hour() {
    let accounts = vec![
        grouped("a1", "antigravity", "g"),
        grouped("a2", "antigravity", "g"),
        grouped("a3", "antigravity", "g"),
    ];
    let (router, _) = sticky_router(accounts);
    assert_eq!(say(&router, "antigravity/m").await.unwrap().account.0, "a1");

    router.set_quota(&AccountId("a1".to_string()), quota(0.0));
    assert_eq!(say(&router, "antigravity/m").await.unwrap().account.0, "a2");
    router.set_quota(&AccountId("a2".to_string()), quota(0.0));
    assert_eq!(say(&router, "antigravity/m").await.unwrap().account.0, "a3");

    // a1 is healthy again, a3 is exhausted: the switch would happen, but the budget is spent.
    router.set_quota(&AccountId("a1".to_string()), quota(0.9));
    router.set_quota(&AccountId("a3".to_string()), quota(0.0));
    let error = say(&router, "antigravity/m").await.unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("switch_budget"));
    let retry_after = error.retry_after.unwrap();
    assert!(retry_after > std::time::Duration::ZERO);
    assert!(retry_after <= std::time::Duration::from_secs(3600));
}

#[tokio::test(start_paused = true)]
async fn an_expired_active_account_switches() {
    let mut expired = grouped("a1", "antigravity", "g");
    expired.status = ob_core::AccountStatus::Expired;
    let (router, _) = sticky_router(vec![expired, grouped("a2", "antigravity", "g")]);
    assert_eq!(say(&router, "antigravity/m").await.unwrap().account.0, "a2");
}

struct Lease {
    leased: Vec<AccountId>,
}

impl AccountLease for Lease {
    fn is_leased(&self, account: &AccountId) -> bool {
        self.leased.contains(account)
    }
}

#[tokio::test(start_paused = true)]
async fn a_leased_active_account_is_skipped() {
    let provider = Arc::new(Scripted::new("antigravity"));
    provider.ok("a1");
    provider.ok("a2");
    let providers: Vec<Arc<dyn Provider>> = vec![provider.clone()];
    let lease: Arc<dyn AccountLease> = Arc::new(Lease {
        leased: vec![AccountId("a1".to_string())],
    });
    let router = Router::new(
        RouterConfig::default(),
        providers,
        Arc::new(support::RecordingSink::default()),
        Some(lease),
    );
    router.set_accounts(vec![
        grouped("a1", "antigravity", "g"),
        grouped("a2", "antigravity", "g"),
    ]);
    assert_eq!(say(&router, "antigravity/m").await.unwrap().account.0, "a2");
}

#[tokio::test(start_paused = true)]
async fn groups_stick_independently() {
    let accounts = vec![
        grouped("a1", "antigravity", "a"),
        grouped("a2", "antigravity", "a"),
        grouped("b1", "antigravity", "b"),
        grouped("b2", "antigravity", "b"),
    ];
    let (router, _) = sticky_router(accounts);
    let target = router.resolve(Entry::V1, "antigravity/m").unwrap();
    let a = router
        .chat(
            &target,
            &AccountFilter::Group("a".to_string()),
            request("antigravity/m"),
        )
        .await
        .unwrap();
    let b = router
        .chat(
            &target,
            &AccountFilter::Group("b".to_string()),
            request("antigravity/m"),
        )
        .await
        .unwrap();
    let a_id = a.account.0.clone();
    let b_id = b.account.0.clone();
    drop(a);
    drop(b);
    let again = router
        .chat(
            &target,
            &AccountFilter::Group("a".to_string()),
            request("antigravity/m"),
        )
        .await
        .unwrap();
    assert_eq!((a_id.as_str(), b_id.as_str()), ("a1", "b1"));
    assert_eq!(again.account.0, "a1");
}

/// Round 6 ban-risk pass: a ToS flag or a verification demand on one Antigravity account is
/// a signal about the whole lane. The router answers it and never tries a sibling account.
#[tokio::test(start_paused = true)]
async fn an_antigravity_ban_signal_never_moves_to_a_sibling() {
    for error in [
        ChatError::new(Kind::Banned, "flagged").with_code("TOS_VIOLATION"),
        ChatError::new(Kind::Auth, "verify").with_code("VALIDATION_REQUIRED"),
    ] {
        let provider = Arc::new(Scripted::new("antigravity"));
        provider.error("a1", error.clone());
        provider.ok("a2");
        let providers: Vec<Arc<dyn Provider>> = vec![provider.clone()];
        let (router, _) = support::router_with(
            RouterConfig::default(),
            providers,
            vec![
                grouped("a1", "antigravity", "g"),
                grouped("a2", "antigravity", "g"),
            ],
        );
        let answered = say(&router, "antigravity/m").await.unwrap_err();
        assert_eq!(answered.code, error.code);
        assert_eq!(
            provider.called_accounts(),
            vec![AccountId("a1".to_string())],
            "{:?} must not be followed by a call on another account",
            error.code
        );
    }
}
