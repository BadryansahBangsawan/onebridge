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
