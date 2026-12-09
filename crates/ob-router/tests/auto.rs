#![allow(clippy::unwrap_used)]

mod support;

use std::{sync::Arc, time::Duration};

use ob_core::{Account, Cap, Caps, ChatError, ChatRequest, Kind, Model, Provider};
use ob_router::{
    AccountFilter, AutoProfile, AutoRequirements, Entry, ModelStats, ProviderScope, Router,
    RouterConfig, ScoreWeights,
};
use support::Scripted;

fn request(model: &str) -> ChatRequest {
    ob_core::testkit::contract_request(model)
}

fn model(id: &str, tools: Cap, vision: Cap, context: Option<u32>) -> Model {
    Model {
        id: id.to_string(),
        display: Some(id.to_string()),
        context,
        caps: Caps {
            tools,
            vision,
            reasoning: Cap::Unknown,
            ..Caps::default()
        },
    }
}

fn profile(name: &str) -> AutoProfile {
    AutoProfile {
        name: name.to_string(),
        require: AutoRequirements::default(),
        providers: ProviderScope::default(),
        weights: ScoreWeights {
            success: 1.0,
            ttft: 1.0,
            bench: 1.0,
        },
    }
}

fn stat(provider: &str, model: &str, success: f64, ttft_ms: f64, bench: f64) -> ModelStats {
    ModelStats {
        provider: provider.to_string(),
        model: model.to_string(),
        success_rate: Some(success),
        ttft_p50_ms: Some(ttft_ms),
        ttft_p95_ms: None,
        bench_score: Some(bench),
    }
}

fn build(
    providers: Vec<Arc<dyn Provider>>,
    accounts: Vec<Account>,
) -> (Arc<Router>, Arc<support::RecordingSink>) {
    support::router_with(RouterConfig::default(), providers, accounts)
}

#[tokio::test]
async fn auto_profiles_are_listed_and_resolve() {
    let free = Arc::new(Scripted::new("free"));
    let (router, _) = build(vec![free], vec![support::account("f1", "free")]);
    router.set_auto_profiles(vec![profile("fast"), profile("coding")]);

    let target = router.resolve(Entry::V1, "auto/fast").unwrap();
    assert_eq!(target.provider, "auto");
    assert_eq!(target.model, "fast");

    let ids: Vec<String> = router
        .catalog()
        .into_iter()
        .map(|entry| entry.public_id)
        .collect();
    assert!(ids.contains(&"auto/fast".to_string()));
    assert!(ids.contains(&"auto/coding".to_string()));
    assert_eq!(
        ids.iter().filter(|id| *id == "auto/fast").count(),
        1,
        "a profile is listed once"
    );
}

#[tokio::test]
async fn unknown_auto_profile_is_unsupported() {
    let free = Arc::new(Scripted::new("free"));
    let (router, _) = build(vec![free], vec![support::account("f1", "free")]);
    router.set_auto_profiles(vec![profile("fast")]);

    let error = router.resolve(Entry::V1, "auto/cheap").unwrap_err();
    assert_eq!(error.kind, Kind::Unsupported);
    assert_eq!(error.code.as_deref(), Some("auto_not_available"));
}

#[tokio::test]
async fn auto_serves_the_best_scoring_model_and_reports_it() {
    let free = Arc::new(Scripted::new("free"));
    free.ok("f1");
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let (router, _) = build(
        vec![free.clone(), gemini.clone()],
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    router.set_catalog("free", vec![model("m1", Cap::Yes, Cap::No, Some(200_000))]);
    router.set_catalog(
        "gemini",
        vec![model("m2", Cap::Yes, Cap::Yes, Some(1_000_000))],
    );
    router.set_auto_profiles(vec![profile("fast")]);
    router.set_model_stats(vec![
        stat("free", "m1", 0.99, 300.0, 95.0),
        stat("gemini", "m2", 0.98, 400.0, 90.0),
    ]);

    let target = router.resolve(Entry::V1, "auto/fast").unwrap();
    let routed = router
        .chat(&target, &AccountFilter::Any, request("auto/fast"))
        .await
        .unwrap();
    assert_eq!(routed.provider, "free");
    assert_eq!(routed.model, "m1");
    assert_eq!(routed.attempts, 1);
    support::collect(routed.stream).await;
    assert!(gemini.called_accounts().is_empty());
}

#[tokio::test]
async fn the_auto_chain_falls_over_to_the_next_model_before_commit() {
    let free = Arc::new(Scripted::new("free"));
    free.error(
        "f1",
        ChatError::new(Kind::RateLimit, "slow down").with_retry_after(Duration::from_secs(30)),
    );
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let (router, _) = build(
        vec![free.clone(), gemini.clone()],
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    router.set_catalog("free", vec![model("m1", Cap::Yes, Cap::No, None)]);
    router.set_catalog("gemini", vec![model("m2", Cap::Yes, Cap::No, None)]);
    router.set_auto_profiles(vec![profile("fast")]);
    router.set_model_stats(vec![
        stat("free", "m1", 0.99, 100.0, 95.0),
        stat("gemini", "m2", 0.90, 200.0, 80.0),
    ]);

    let target = router.resolve(Entry::V1, "auto/fast").unwrap();
    let routed = router
        .chat(&target, &AccountFilter::Any, request("auto/fast"))
        .await
        .unwrap();
    assert_eq!(routed.provider, "gemini");
    assert_eq!(routed.model, "m2");
    assert_eq!(routed.attempts, 2);
    assert_eq!(free.called_accounts().len(), 1);
    support::collect(routed.stream).await;
}

#[tokio::test]
async fn auto_respects_required_capabilities_and_provider_scope() {
    let free = Arc::new(Scripted::new("free"));
    free.ok("f1");
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let (router, _) = build(
        vec![free.clone(), gemini.clone()],
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    router.set_catalog(
        "free",
        vec![
            model("text", Cap::Yes, Cap::No, Some(400_000)),
            model("blind", Cap::Yes, Cap::Unknown, Some(400_000)),
        ],
    );
    router.set_catalog(
        "gemini",
        vec![model("vision", Cap::Yes, Cap::Yes, Some(1_000_000))],
    );
    let mut vision = profile("vision");
    vision.require.vision = true;
    let mut coding = profile("coding");
    coding.require.tools = true;
    coding.require.min_context = Some(500_000);
    let mut no_free = profile("cloud-only");
    no_free.providers.deny = vec!["free".to_string()];
    router.set_auto_profiles(vec![vision, coding, no_free]);

    let vision_target = router.resolve(Entry::V1, "auto/vision").unwrap();
    let routed = router
        .chat(&vision_target, &AccountFilter::Any, request("auto/vision"))
        .await
        .unwrap();
    assert_eq!(
        (routed.provider.as_str(), routed.model.as_str()),
        ("gemini", "vision")
    );
    support::collect(routed.stream).await;

    // `blind` has unknown vision, so it is not guessed into the vision profile; `coding`
    // requires a context the free models do not advertise.
    let coding_target = router.resolve(Entry::V1, "auto/coding").unwrap();
    let routed = router
        .chat(&coding_target, &AccountFilter::Any, request("auto/coding"))
        .await
        .unwrap();
    assert_eq!(
        (routed.provider.as_str(), routed.model.as_str()),
        ("gemini", "vision")
    );
    support::collect(routed.stream).await;

    let cloud_target = router.resolve(Entry::V1, "auto/cloud-only").unwrap();
    let routed = router
        .chat(
            &cloud_target,
            &AccountFilter::Any,
            request("auto/cloud-only"),
        )
        .await
        .unwrap();
    assert_eq!(
        (routed.provider.as_str(), routed.model.as_str()),
        ("gemini", "vision")
    );
    support::collect(routed.stream).await;
}

#[tokio::test]
async fn auto_without_an_eligible_model_is_unsupported() {
    let free = Arc::new(Scripted::new("free"));
    let (router, _) = build(vec![free], vec![support::account("f1", "free")]);
    router.set_catalog("free", vec![model("text", Cap::No, Cap::No, None)]);
    let mut tools = profile("coding");
    tools.require.tools = true;
    router.set_auto_profiles(vec![tools]);

    let target = router.resolve(Entry::V1, "auto/coding").unwrap();
    let error = router
        .chat(&target, &AccountFilter::Any, request("auto/coding"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Unsupported);
    assert_eq!(error.code.as_deref(), Some("auto_not_available"));
}

#[tokio::test]
async fn a_model_needs_a_ready_account_to_be_a_candidate() {
    let free = Arc::new(Scripted::new("free"));
    free.ok("f1");
    let (router, _) = build(vec![free], vec![support::account("f1", "free")]);
    router.set_catalog("free", vec![model("m1", Cap::Yes, Cap::No, None)]);
    let mut paused = support::account("f1", "free");
    paused.status = ob_core::AccountStatus::Paused;
    router.set_accounts(vec![paused]);
    router.set_auto_profiles(vec![profile("fast")]);

    let target = router.resolve(Entry::V1, "auto/fast").unwrap();
    let error = router
        .chat(&target, &AccountFilter::Any, request("auto/fast"))
        .await
        .unwrap_err();
    assert_eq!(error.code.as_deref(), Some("auto_not_available"));
}

#[tokio::test(start_paused = true)]
async fn auto_chains_rebuild_only_after_a_minute() {
    let free = Arc::new(Scripted::new("free"));
    free.ok("f1");
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let (router, _) = build(
        vec![free.clone(), gemini.clone()],
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    router.set_catalog("free", vec![model("m1", Cap::Yes, Cap::No, None)]);
    router.set_catalog("gemini", vec![model("m2", Cap::Yes, Cap::No, None)]);
    router.set_auto_profiles(vec![profile("fast")]);
    router.set_model_stats(vec![
        stat("free", "m1", 0.99, 100.0, 95.0),
        stat("gemini", "m2", 0.90, 200.0, 80.0),
    ]);

    let first = router.resolve(Entry::V1, "auto/fast").unwrap();
    let routed = router
        .chat(&first, &AccountFilter::Any, request("auto/fast"))
        .await
        .unwrap();
    assert_eq!(routed.provider, "free");
    support::collect(routed.stream).await;

    // New stats favour gemini, but the snapshot is younger than a minute.
    router.set_model_stats(vec![
        stat("free", "m1", 0.10, 900.0, 10.0),
        stat("gemini", "m2", 0.99, 100.0, 95.0),
    ]);
    let routed = router
        .chat(&first, &AccountFilter::Any, request("auto/fast"))
        .await
        .unwrap();
    assert_eq!(
        routed.provider, "free",
        "the chain is cached within a minute"
    );
    support::collect(routed.stream).await;

    tokio::time::advance(Duration::from_secs(61)).await;
    let routed = router
        .chat(&first, &AccountFilter::Any, request("auto/fast"))
        .await
        .unwrap();
    assert_eq!(
        routed.provider, "gemini",
        "the chain is rebuilt after a minute"
    );
    support::collect(routed.stream).await;
}

#[test]
fn a_measured_healthy_model_outranks_an_unmeasured_one() {
    let weights = ScoreWeights {
        success: 1.0,
        ttft: 0.5,
        bench: 1.0,
    };
    let measured = stat("free", "m1", 1.0, 900.0, 0.0);
    let measured_score = ob_router::auto_score(Some(&measured), &weights);
    assert!(
        measured_score > ob_router::auto_score(None, &weights),
        "a 100% / 900 ms model scored {measured_score}"
    );
    // Faster is better, and every term stays on a 0-1 scale.
    let faster = stat("free", "m2", 1.0, 300.0, 0.0);
    assert!(ob_router::auto_score(Some(&faster), &weights) > measured_score);
    let best = stat("free", "m3", 1.0, 0.0, 100.0);
    assert!((ob_router::auto_score(Some(&best), &weights) - 2.5).abs() < 1e-9);
}

/// Live bbserver 2026-12-09: Gemini had no account left, yet `/v1/models` still listed
/// `gemini/gemini-4-carbon` and `gemini/gemini-4-hydrogen`; a client that picked one got 502
/// `no_active_account`. A provider lists its models only while an account could serve it.
/// Cooling or exhausted accounts still count (a 429 with a reset is an answer); expired,
/// quarantined, paused and deleted ones do not.
#[tokio::test]
async fn a_provider_without_a_serving_account_lists_no_models() {
    let free = Arc::new(Scripted::new("free"));
    let gemini = Arc::new(Scripted::new("gemini"));
    let freepi = Arc::new(Scripted::new("freepi"));
    let mut expired = support::account("g1", "gemini");
    expired.status = ob_core::AccountStatus::Expired;
    let mut cooling = support::account("p1", "freepi");
    cooling.status = ob_core::AccountStatus::Cooling;
    let (router, _) = build(
        vec![free.clone(), gemini.clone(), freepi.clone()],
        vec![support::account("f1", "free"), expired, cooling],
    );
    router.set_catalog("free", vec![model("m1", Cap::Yes, Cap::No, None)]);
    router.set_catalog("gemini", vec![model("m2", Cap::Yes, Cap::No, None)]);
    router.set_catalog("freepi", vec![model("m3", Cap::Yes, Cap::No, None)]);
    router.set_catalog("commandcode", vec![model("m4", Cap::Yes, Cap::No, None)]);
    router.set_auto_profiles(vec![profile("fast")]);

    let listed: Vec<String> = router
        .listed_catalog()
        .into_iter()
        .map(|entry| entry.public_id)
        .collect();
    assert!(listed.contains(&"free/m1".to_string()), "{listed:?}");
    assert!(listed.contains(&"freepi/m3".to_string()), "{listed:?}");
    assert!(!listed.contains(&"gemini/m2".to_string()), "{listed:?}");
    assert!(
        !listed.contains(&"commandcode/m4".to_string()),
        "{listed:?}"
    );
    assert!(listed.contains(&"auto/fast".to_string()), "{listed:?}");
}

#[tokio::test]
async fn a_hidden_model_is_neither_listed_nor_an_auto_candidate_but_still_routes() {
    let free = Arc::new(Scripted::new("free"));
    free.ok("f1");
    let gemini = Arc::new(Scripted::new("gemini"));
    gemini.ok("g1");
    let (router, _) = build(
        vec![free.clone(), gemini.clone()],
        vec![
            support::account("f1", "free"),
            support::account("g1", "gemini"),
        ],
    );
    router.set_catalog("free", vec![model("m1", Cap::Yes, Cap::No, None)]);
    router.set_catalog("gemini", vec![model("m2", Cap::Yes, Cap::No, None)]);
    router.set_auto_profiles(vec![profile("fast")]);
    // m1 would win on every score; it failed the health sweep.
    router.set_model_stats(vec![
        stat("free", "m1", 0.99, 100.0, 95.0),
        stat("gemini", "m2", 0.80, 400.0, 50.0),
    ]);
    router.set_hidden_models(vec![("free".to_string(), "m1".to_string())]);

    let listed: Vec<String> = router
        .listed_catalog()
        .into_iter()
        .map(|entry| entry.public_id)
        .collect();
    assert!(!listed.contains(&"free/m1".to_string()), "{listed:?}");
    assert!(listed.contains(&"gemini/m2".to_string()), "{listed:?}");
    assert!(listed.contains(&"auto/fast".to_string()), "{listed:?}");
    // The full catalog (combo validation, routing) still has it.
    assert!(
        router
            .catalog()
            .iter()
            .any(|entry| entry.public_id == "free/m1")
    );

    let target = router.resolve(Entry::V1, "auto/fast").unwrap();
    let routed = router
        .chat(&target, &AccountFilter::Any, request("auto/fast"))
        .await
        .unwrap();
    assert_eq!(routed.provider, "gemini");
    support::collect(routed.stream).await;
    assert!(free.called_accounts().is_empty());

    // A direct request for the hidden model routes as before.
    let target = router.resolve(Entry::V1, "free/m1").unwrap();
    let routed = router
        .chat(&target, &AccountFilter::Any, request("free/m1"))
        .await
        .unwrap();
    assert_eq!(routed.provider, "free");
    support::collect(routed.stream).await;
}
