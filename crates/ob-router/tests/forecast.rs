#![allow(clippy::unwrap_used)]

use std::time::Duration;

use ob_router::forecast::{Sample, eta_exhausted};
use tokio::time::Instant;

#[test]
fn the_public_forecast_reports_a_draining_bucket() {
    let base = Instant::now();
    let samples = [
        Sample {
            at: base,
            remaining: 1.0,
        },
        Sample {
            at: base + Duration::from_secs(600),
            remaining: 0.5,
        },
    ];
    let eta = eta_exhausted(&samples, base + Duration::from_secs(600)).unwrap();
    // Half the bucket in 600 s leaves 600 s.
    assert_eq!(
        eta.duration_since(base + Duration::from_secs(600)),
        Duration::from_secs(600)
    );
}

mod support;

use std::sync::Arc;

use ob_core::{AccountId, ChatRequest, Quota, QuotaBucket};
use ob_router::{AccountFilter, ProviderPolicy, RouterConfig, Strategy, Target};
use support::Scripted;

fn request(model: &str) -> ChatRequest {
    ob_core::testkit::contract_request(model)
}

fn target() -> Target {
    Target {
        provider: "fake".to_string(),
        model: "m".to_string(),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn quota(remaining: f64, reset_at_ms: Option<i64>) -> Quota {
    Quota {
        buckets: vec![QuotaBucket {
            bucket: "credits".to_string(),
            group: None,
            remaining,
            total: Some(1.0),
            reset_at_ms,
            synthetic: false,
        }],
    }
}

/// Burn half a bucket over ten minutes, with a reset `reset_in_secs` away, then ask which
/// account fill-first serves. The draining account is the configured primary.
async fn served_account(reset_in_secs: i64) -> String {
    let provider = Arc::new(Scripted::new("fake"));
    provider.ok("a");
    provider.ok("b");
    let policy = ProviderPolicy {
        strategy: Strategy::FillFirst,
        ..ProviderPolicy::default()
    };
    let config = RouterConfig::default().with_policy("fake", policy);
    let (router, _) = support::router_with(
        config,
        vec![provider],
        vec![support::account("a", "fake"), support::account("b", "fake")],
    );
    let reset_at = now_ms() + reset_in_secs * 1000;
    let a = AccountId("a".to_string());
    router.set_quota(&a, quota(1.0, Some(reset_at)));
    tokio::time::advance(Duration::from_secs(600)).await;
    router.set_quota(&a, quota(0.5, Some(reset_at)));

    router
        .chat(&target(), &AccountFilter::Any, request("m"))
        .await
        .unwrap()
        .account
        .0
}

#[tokio::test(start_paused = true)]
async fn an_account_forecast_to_exhaust_before_its_reset_is_demoted() {
    assert_eq!(served_account(3_600).await, "b");
}

#[tokio::test(start_paused = true)]
async fn an_account_that_resets_before_the_forecast_is_not_demoted() {
    assert_eq!(served_account(60).await, "a");
}
