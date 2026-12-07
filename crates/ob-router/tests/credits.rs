#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;

use ob_core::{Account, Cap, Caps, ChatRequest, Kind, Model};
use ob_router::{AccountFilter, RouterConfig, Target};
use support::Scripted;

fn request(model: &str) -> ChatRequest {
    ob_core::testkit::contract_request(model)
}

fn target(model: &str) -> Target {
    Target {
        provider: "freepi".to_string(),
        model: model.to_string(),
    }
}

fn account(id: &str, meta: serde_json::Value) -> Account {
    let mut account = support::account(id, "freepi");
    account.meta = meta;
    account
}

fn model(id: &str, flags: serde_json::Value) -> Model {
    Model {
        id: id.to_string(),
        display: None,
        context: None,
        caps: Caps {
            tools: Cap::Unknown,
            vision: Cap::Unknown,
            reasoning: Cap::Unknown,
            flags: flags.as_object().cloned().unwrap_or_default(),
        },
    }
}

#[tokio::test]
async fn regular_traffic_uses_the_account_without_paid_credits_first() {
    let provider = Arc::new(Scripted::new("freepi"));
    provider.ok("paid");
    provider.ok("free");
    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![provider.clone()],
        vec![
            account("paid", serde_json::json!({ "credits": 10 })),
            account("free", serde_json::Value::Null),
        ],
    );
    router.set_catalog("freepi", vec![model("m", serde_json::json!({}))]);

    let routed = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "free");
    assert_eq!(provider.called_accounts(), vec![routed.account]);
}

#[tokio::test]
async fn credit_only_models_only_reach_accounts_with_credits() {
    let provider = Arc::new(Scripted::new("freepi"));
    provider.ok("paid");
    provider.ok("free");
    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![provider.clone()],
        vec![
            account(
                "paid",
                serde_json::json!({ "remaining_credits_today": "2.5" }),
            ),
            account("free", serde_json::json!({ "credits": 0 })),
        ],
    );
    router.set_catalog(
        "freepi",
        vec![model(
            "credit-model",
            serde_json::json!({ "requires_credits": true }),
        )],
    );

    let routed = router
        .chat(
            &target("credit-model"),
            &AccountFilter::Any,
            request("credit-model"),
        )
        .await
        .unwrap();
    assert_eq!(routed.account.0, "paid");
    assert_eq!(provider.called_accounts(), vec![routed.account]);
}

#[tokio::test]
async fn a_credit_only_model_without_a_credit_account_is_a_quota_error() {
    let provider = Arc::new(Scripted::new("freepi"));
    provider.ok("free");
    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![provider.clone()],
        vec![account("free", serde_json::json!({ "credits": 0 }))],
    );
    router.set_catalog(
        "freepi",
        vec![model(
            "credit-model",
            serde_json::json!({ "requires_credits": true }),
        )],
    );

    let error = router
        .chat(
            &target("credit-model"),
            &AccountFilter::Any,
            request("credit-model"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Quota);
    assert_eq!(error.code.as_deref(), Some("quota_exhausted"));
    assert!(provider.called_accounts().is_empty());
}

#[tokio::test]
async fn freepi_hourly_ceiling_cools_down_the_whole_account_across_models() {
    let provider = Arc::new(Scripted::new("freepi"));
    provider.error(
        "a",
        ob_core::ChatError::new(Kind::RateLimit, "hourly cap")
            .with_code("hourly_ceiling")
            .with_retry_after(std::time::Duration::from_secs(60)),
    );
    provider.ok("b");
    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![provider.clone()],
        vec![
            account("a", serde_json::json!({})),
            account("b", serde_json::json!({})),
        ],
    );
    router.set_catalog(
        "freepi",
        vec![
            model("model-a", serde_json::json!({})),
            model("model-b", serde_json::json!({})),
        ],
    );

    let first = router
        .chat(&target("model-a"), &AccountFilter::Any, request("model-a"))
        .await
        .unwrap();
    assert_eq!(first.account.0, "b");
    drop(first);

    // Account A is cooled down account-wide, so a different model must not touch A.
    provider.ok("a");
    let second = router
        .chat(&target("model-b"), &AccountFilter::Any, request("model-b"))
        .await
        .unwrap();
    assert_eq!(second.account.0, "b");
    assert_eq!(
        provider
            .called_accounts()
            .iter()
            .filter(|id| id.0 == "a")
            .count(),
        1
    );
}

#[tokio::test]
async fn freepi_daily_cap_blocks_paid_models_but_keeps_free_unlimited_running() {
    let provider = Arc::new(Scripted::new("freepi"));
    provider.error(
        "a",
        ob_core::ChatError::new(Kind::Quota, "daily cap")
            .with_code("daily_cap")
            .with_retry_after(std::time::Duration::from_secs(3600)),
    );
    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![provider.clone()],
        vec![account("a", serde_json::json!({}))],
    );
    router.set_catalog(
        "freepi",
        vec![
            model("paid-1", serde_json::json!({})),
            model("paid-2", serde_json::json!({})),
            model("free-1", serde_json::json!({"free_unlimited": true})),
        ],
    );

    let err = router
        .chat(&target("paid-1"), &AccountFilter::Any, request("paid-1"))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_deref(), Some("daily_cap"));

    // Another non-free model on the same account is blocked by daily_cap.
    provider.ok("a");
    let err2 = router
        .chat(&target("paid-2"), &AccountFilter::Any, request("paid-2"))
        .await
        .unwrap_err();
    assert_eq!(err2.kind, Kind::RateLimit);
    assert_eq!(err2.code.as_deref(), Some("account_cooling"));

    // A free_unlimited model keeps working on the same account.
    let free = router
        .chat(&target("free-1"), &AccountFilter::Any, request("free-1"))
        .await
        .unwrap();
    assert_eq!(free.account.0, "a");
}

#[tokio::test]
async fn freepi_global_cap_pauses_the_whole_provider_without_trying_siblings() {
    let provider = Arc::new(Scripted::new("freepi"));
    provider.error(
        "a",
        ob_core::ChatError::new(Kind::RateLimit, "global cap")
            .with_code("global_cap")
            .with_retry_after(std::time::Duration::from_secs(60)),
    );
    provider.ok("b");
    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![provider.clone()],
        vec![
            account("a", serde_json::json!({})),
            account("b", serde_json::json!({})),
        ],
    );
    router.set_catalog("freepi", vec![model("m", serde_json::json!({}))]);

    let err = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_deref(), Some("global_cap"));
    assert_eq!(
        provider
            .called_accounts()
            .iter()
            .map(|id| id.0.as_str())
            .collect::<Vec<_>>(),
        vec!["a"],
        "global_cap must not try sibling accounts"
    );
}

#[tokio::test]
async fn freepi_ip_blocked_pauses_same_egress_but_keeps_other_proxy_active() {
    let provider = Arc::new(Scripted::new("freepi"));
    provider.error(
        "direct-1",
        ob_core::ChatError::new(Kind::RateLimit, "ip blocked")
            .with_code("ip_blocked")
            .with_retry_after(std::time::Duration::from_secs(60)),
    );
    provider.ok("direct-2");
    provider.ok("proxied");
    let direct_1 = account("direct-1", serde_json::json!({}));
    let direct_2 = account("direct-2", serde_json::json!({}));
    let mut proxied = account("proxied", serde_json::json!({}));
    proxied.proxy_url = Some("socks5h://127.0.0.1:1080".to_string());
    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![provider.clone()],
        vec![direct_1, direct_2, proxied],
    );
    router.set_catalog("freepi", vec![model("m", serde_json::json!({}))]);

    let routed = router
        .chat(&target("m"), &AccountFilter::Any, request("m"))
        .await
        .unwrap();
    assert_eq!(routed.account.0, "proxied");
    assert_eq!(
        provider
            .called_accounts()
            .iter()
            .map(|id| id.0.as_str())
            .collect::<Vec<_>>(),
        vec!["direct-1", "proxied"],
        "direct-2 shares the blocked egress and must be skipped"
    );
}

/// PRD §5.6.1 scopes these pauses to FreePi. The free lane also says `region_unavailable`,
/// but there it is about one model, so its other accounts and models keep running.
#[tokio::test]
async fn region_and_global_codes_from_other_providers_do_not_pause_siblings() {
    for code in ["region_unavailable", "ip_blocked", "global_cap"] {
        let provider = Arc::new(Scripted::new("free"));
        provider.error(
            "a",
            ob_core::ChatError::new(Kind::RateLimit, "refused")
                .with_code(code)
                .with_retry_after(std::time::Duration::from_secs(60)),
        );
        provider.ok("b");
        let (router, _) = support::router_with(
            RouterConfig::default(),
            vec![provider.clone()],
            vec![support::account("a", "free"), support::account("b", "free")],
        );
        router.set_catalog("free", vec![model("m", serde_json::json!({}))]);
        let target = Target {
            provider: "free".to_string(),
            model: "m".to_string(),
        };

        let routed = router
            .chat(&target, &AccountFilter::Any, request("m"))
            .await
            .unwrap_or_else(|error| panic!("{code}: {error:?}"));
        assert_eq!(routed.account.0, "b", "{code}");
    }
}

/// The account-wide FreePi caps are FreePi's own (PRD §5.6.1). Another provider's
/// `insufficient_quota` or `hourly_ceiling` stays a cooldown of that account and model only.
#[tokio::test]
async fn account_limit_codes_from_other_providers_cool_only_the_model() {
    for code in ["insufficient_quota", "hourly_ceiling", "daily_cap"] {
        let provider = Arc::new(Scripted::new("nexa"));
        provider.error(
            "a",
            ob_core::ChatError::new(Kind::Quota, "out of quota")
                .with_code(code)
                .with_retry_after(std::time::Duration::from_secs(3600)),
        );
        let (router, _) = support::router_with(
            RouterConfig::default(),
            vec![provider.clone()],
            vec![support::account("a", "nexa")],
        );
        router.set_catalog(
            "nexa",
            vec![
                model("m1", serde_json::json!({})),
                model("m2", serde_json::json!({})),
            ],
        );
        let target = |model: &str| Target {
            provider: "nexa".to_string(),
            model: model.to_string(),
        };
        router
            .chat(&target("m1"), &AccountFilter::Any, request("m1"))
            .await
            .unwrap_err();
        provider.ok("a");
        let routed = router
            .chat(&target("m2"), &AccountFilter::Any, request("m2"))
            .await
            .unwrap_or_else(|error| panic!("{code}: {error:?}"));
        assert_eq!(routed.account.0, "a", "{code}");
    }
}
