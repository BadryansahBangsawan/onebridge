#![allow(clippy::unwrap_used)]

mod support;

use std::{sync::Arc, time::Duration};

use ob_core::testkit::contract_request;
use ob_core::{ChatError, ChatEvent, ChatRequest, FinishReason, Kind, Provider, Usage};
use ob_router::{
    AccountFilter, ModelStats, ProviderPolicy, Router, RouterConfig, Strategy, Target,
};
use support::{Counting, RecordingSink, Scripted};

fn target() -> Target {
    Target {
        provider: "fake".to_string(),
        model: "m".to_string(),
    }
}

fn request() -> ChatRequest {
    contract_request("m")
}

fn start() -> Result<ChatEvent, ChatError> {
    Ok(ChatEvent::Start {
        served_model: "m".to_string(),
    })
}

fn delta() -> Result<ChatEvent, ChatError> {
    Ok(ChatEvent::Delta("hi".to_string()))
}

fn done() -> Result<ChatEvent, ChatError> {
    Ok(ChatEvent::Done(FinishReason::Stop))
}

fn upstream(code: &str) -> ChatError {
    ChatError::new(Kind::Upstream, "upstream failed").with_code(code)
}

fn event(item: Result<ChatEvent, ChatError>) -> ChatEvent {
    item.unwrap()
}

fn events(items: Vec<Result<ChatEvent, ChatError>>) -> Vec<ChatEvent> {
    items.into_iter().map(event).collect()
}

fn ids(accounts: &[ob_core::AccountId]) -> Vec<&str> {
    accounts.iter().map(|account| account.0.as_str()).collect()
}

fn router_for(
    config: RouterConfig,
    provider: Arc<Scripted>,
    accounts: &[&str],
) -> (Arc<Router>, Arc<RecordingSink>) {
    support::router_with(
        config,
        vec![provider as Arc<dyn Provider>],
        accounts
            .iter()
            .map(|id| support::account(id, "fake"))
            .collect(),
    )
}

#[tokio::test(start_paused = true)]
async fn a_failure_before_the_first_delta_moves_to_the_next_account() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);

    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 2);
    let items = support::collect(routed.stream).await;
    assert_eq!(
        events(items),
        vec![event(start()), event(delta()), event(done())]
    );
    assert_eq!(ids(&provider.called_accounts()), vec!["a", "b"]);

    // `a` is cooling for this model, so the next request skips it without trying.
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 1);

    // The first ladder step is one minute.
    provider.ok("a");
    tokio::time::advance(Duration::from_secs(61)).await;
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    assert_eq!(routed.attempts, 1);
}

#[tokio::test(start_paused = true)]
async fn the_cooldown_ladder_escalates_per_account_and_model() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);

    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    tokio::time::advance(Duration::from_secs(61)).await;
    // Second failure on the same account+model: 5 minutes, not 1.
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.attempts, 2);
    tokio::time::advance(Duration::from_secs(61)).await;
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 1, "the second ladder step is five minutes");
}

#[tokio::test(start_paused = true)]
async fn a_success_resets_the_ladder_step() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    provider.ok("b");
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = router_for(config, Arc::clone(&provider), &["a", "b"]);

    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    tokio::time::advance(Duration::from_secs(61)).await;
    provider.ok("a");
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");

    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    tokio::time::advance(Duration::from_secs(61)).await;
    provider.ok("a");
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    assert_eq!(
        routed.attempts, 1,
        "a success resets the ladder to one minute"
    );
}

#[tokio::test(start_paused = true)]
async fn rate_limit_resets_are_clamped_to_thirty_minutes() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script(
        "a",
        vec![
            start(),
            Err(ChatError::new(Kind::RateLimit, "slow down")
                .with_retry_after(Duration::from_secs(2 * 3600))),
        ],
    );
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);

    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    provider.ok("a");
    tokio::time::advance(Duration::from_secs(29 * 60)).await;
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.attempts, 1, "still cooling before the clamp");
    tokio::time::advance(Duration::from_secs(2 * 60)).await;
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    assert_eq!(routed.attempts, 1, "the 30 minute clamp ended the cooldown");
}

#[tokio::test(start_paused = true)]
async fn quota_resets_are_not_clamped() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script(
        "a",
        vec![
            start(),
            Err(ChatError::new(Kind::Quota, "quota")
                .with_retry_after(Duration::from_secs(2 * 3600))),
        ],
    );
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);

    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    provider.ok("a");
    tokio::time::advance(Duration::from_secs(31 * 60)).await;
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.attempts, 1, "a quota reset is not a rate limit");
    tokio::time::advance(Duration::from_secs(90 * 60)).await;
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
}

#[tokio::test(start_paused = true)]
async fn auth_and_banned_change_account_status_and_emit_events() {
    for (kind, expected) in [(Kind::Auth, "expired"), (Kind::Banned, "quarantined")] {
        let provider = Arc::new(Scripted::new("fake"));
        provider.script(
            "a",
            vec![
                start(),
                Err(ChatError::new(kind, "upstream refused").with_code("refused")),
            ],
        );
        provider.ok("b");
        let (router, sink) =
            router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);

        let routed = router
            .chat(&target(), &AccountFilter::Any, request())
            .await
            .unwrap();
        assert_eq!(routed.account.0, "b");
        assert_eq!(routed.attempts, 2, "{kind:?} fails over");

        let events = sink.status_events();
        assert_eq!(events.len(), 1, "{kind:?} emits one status event");
        assert_eq!(events[0].account_id.as_ref().unwrap().0, "a");
        assert_eq!(events[0].data["to"], expected);
        assert_eq!(events[0].provider.as_deref(), Some("fake"));

        // The in-memory status already blocks the account without waiting for a store push.
        let routed = router
            .chat(&target(), &AccountFilter::Any, request())
            .await
            .unwrap();
        assert_eq!(routed.attempts, 1);
        assert_eq!(ids(&provider.called_accounts()), vec!["a", "b", "b"]);

        // Only the store (owner action) clears it.
        router.set_accounts(vec![
            support::account("a", "fake"),
            support::account("b", "fake"),
        ]);
        provider.ok("a");
        let routed = router
            .chat(&target(), &AccountFilter::Any, request())
            .await
            .unwrap();
        assert_eq!(
            routed.account.0, "a",
            "manual status reset allows the account again"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_status_event_records_the_upstream_status_and_a_redacted_capped_message() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script(
        "a",
        vec![
            start(),
            Err(ChatError::new(
                Kind::Auth,
                format!("refresh_token=test-secret-value {}", "word ".repeat(80)),
            )
            .with_status(400)
            .with_code("invalid_grant")),
        ],
    );
    let (router, sink) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a"]);

    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .expect_err("a rejected refresh token is an auth failure");
    assert_eq!(error.kind, Kind::Auth);

    let events = sink.status_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data["reason"], "invalid_grant");
    assert_eq!(
        events[0].data["status"], 400,
        "the next failure must record what the upstream answered"
    );
    let message = events[0].data["message"].as_str().unwrap();
    assert!(
        !message.contains("test-secret-value"),
        "a token reached the event data: {message}"
    );
    assert!(message.contains("[redacted]"), "{message}");
    assert_eq!(message.chars().count(), 300, "the message is capped");
    assert!(message.ends_with('…'));
}

#[tokio::test(start_paused = true)]
async fn post_commit_failures_are_forwarded_without_switching_accounts() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script(
        "a",
        vec![start(), delta(), Err(upstream("upstream_dropped"))],
    );
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);

    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    assert_eq!(routed.attempts, 1);
    let items = support::collect(routed.stream).await;
    assert_eq!(items.len(), 3);
    assert_eq!(items[2].as_ref().unwrap_err().kind, Kind::Upstream);
    assert_eq!(ids(&provider.called_accounts()), vec!["a"]);
}

#[tokio::test(start_paused = true)]
async fn reasoning_or_tool_calls_count_as_the_commit_point() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script(
        "a",
        vec![
            start(),
            Ok(ChatEvent::Reasoning("thinking".to_string())),
            Err(upstream("upstream_dropped")),
        ],
    );
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    let items = support::collect(routed.stream).await;
    assert_eq!(
        event(items[1].clone()),
        ChatEvent::Reasoning("thinking".to_string())
    );
    assert_eq!(items[2].as_ref().unwrap_err().kind, Kind::Upstream);

    let provider = Arc::new(Scripted::new("fake"));
    provider.script(
        "a",
        vec![
            start(),
            Ok(ChatEvent::ToolCall {
                index: 0,
                id: Some("call_1".to_string()),
                name: Some("read".to_string()),
                arguments: "{}".to_string(),
            }),
            Err(upstream("upstream_dropped")),
        ],
    );
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    assert_eq!(ids(&provider.called_accounts()), vec!["a"]);
}

#[tokio::test(start_paused = true)]
async fn the_stall_tracker_stops_after_two_accounts_and_rolls_back_cooldowns() {
    let provider = Arc::new(Scripted::new("fake"));
    for id in ["a", "b", "c"] {
        provider.script(id, vec![start(), Err(upstream("upstream_stalled"))]);
    }
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = router_for(config, Arc::clone(&provider), &["a", "b", "c"]);

    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(
        ids(&provider.called_accounts()),
        vec!["a", "b"],
        "a third healthy account is not punished for a conversation-level stall"
    );

    // Both cooldowns and fail marks were rolled back: fill-first starts at `a` again.
    provider.ok("a");
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    assert_eq!(routed.attempts, 1);
}

#[tokio::test(start_paused = true)]
async fn an_empty_stream_is_an_upstream_failure_and_fails_over() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", Vec::new());
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 2);
}

#[tokio::test(start_paused = true)]
async fn an_empty_stream_does_not_cool_the_only_account_for_the_model() {
    let provider = Arc::new(Scripted::new("fake"));
    // The pool has one account, so there is nothing to fail over to: an empty answer must
    // come back as the upstream's 502, not turn the next request into a 429.
    provider.script("a", Vec::new());
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a"]);
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .expect_err("an empty stream is an error");
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("upstream_empty_stream"));
    // The account is not cooling: the next request reaches it again.
    provider.ok("a");
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.attempts, 1);
    assert_eq!(ids(&provider.called_accounts()), vec!["a", "a"]);
}

/// Live bbserver 2026-12-10: Antigravity's only account held its headers past the provider's
/// header timeout. The attempt failed with 502 and the account cooled for 60 s, so every
/// request in that minute was answered `account_cooling` in 0 ms. A timeout means the
/// upstream was slow, not that the account is broken (9router-go treats it as transient).
#[tokio::test(start_paused = true)]
async fn a_header_timeout_does_not_cool_the_only_account_for_the_model() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![Err(upstream("header_timeout"))]);
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a"]);
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .expect_err("a timed-out attempt is an error");
    assert_eq!(error.code.as_deref(), Some("header_timeout"));
    provider.ok("a");
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.attempts, 1);
    assert_eq!(ids(&provider.called_accounts()), vec!["a", "a"]);
}

/// Same incident, the router's own budget: a first-byte timeout is the upstream being slow,
/// so it must not turn the next minute of requests into 429s when there is no other account.
#[tokio::test(start_paused = true)]
async fn a_first_byte_timeout_does_not_cool_the_only_account_for_the_model() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start()]);
    provider.hold("a");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a"]);
    router.set_model_stats(p95_stats(6_000.0));
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .expect_err("a stalled first byte is an error");
    assert_eq!(error.code.as_deref(), Some("upstream_first_byte_timeout"));
    provider.release("a");
    provider.ok("a");
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.attempts, 1);
    assert_eq!(ids(&provider.called_accounts()), vec!["a", "a"]);
}

/// Live bbserver 2026-12-09: a thinking model (Antigravity `gemini-4-hydrogen-high`) spent the
/// dashboard test's 16-token cap on hidden thoughts and stopped with `MAX_TOKENS` and no text.
/// That is the upstream honouring the client's cap, not an empty stream: failing over would
/// spend every other account's quota on the same capped answer and still end in a 502.
#[tokio::test]
async fn a_length_stop_without_text_is_an_answer_not_an_empty_stream() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script(
        "a",
        vec![
            start(),
            Ok(ChatEvent::Usage(Usage {
                input: 84,
                output: 0,
                cached: 0,
                reasoning: 16,
            })),
            Ok(ChatEvent::Done(FinishReason::Length)),
        ],
    );
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    assert_eq!(routed.attempts, 1);
    assert_eq!(ids(&provider.called_accounts()), vec!["a"]);
}

#[tokio::test]
async fn an_answer_with_only_usage_and_done_is_empty_and_fails_over() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script(
        "a",
        vec![
            start(),
            Ok(ChatEvent::Usage(Usage {
                input: 3,
                output: 0,
                cached: 0,
                reasoning: 0,
            })),
            done(),
        ],
    );
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 2);
}

#[tokio::test(start_paused = true)]
async fn a_stalled_first_byte_times_out_and_fails_over() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start()]);
    provider.hold("a");
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
    // 2 × 6 s = 12 s, inside the 10–60 s clamp (PRD §5.9).
    router.set_model_stats(vec![ModelStats {
        provider: "fake".to_string(),
        model: "m".to_string(),
        success_rate: None,
        ttft_p50_ms: None,
        ttft_p95_ms: Some(6_000.0),
        bench_score: None,
    }]);

    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 2);
}

fn p95_stats(ms: f64) -> Vec<ModelStats> {
    vec![ModelStats {
        provider: "fake".to_string(),
        model: "m".to_string(),
        success_rate: None,
        ttft_p50_ms: None,
        ttft_p95_ms: Some(ms),
        bench_score: None,
    }]
}

/// Live bbserver 2026-12-08: a FreePi `deepseek-v4.1-flash` attempt sent no response headers
/// and was cut only by the provider's fixed 30 s header timeout; the next account answered in
/// 4 s, so the client waited 34 s although the model's p95 was 7.6 s. The measured first-byte
/// budget (2 × p95) runs from the start of the attempt, the provider call included.
#[tokio::test(start_paused = true)]
async fn a_provider_call_that_holds_its_headers_fails_over_at_the_measured_budget() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.delay("a", Duration::from_secs(30));
    provider.ok("a");
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
    // 2 × 6 s = 12 s.
    router.set_model_stats(p95_stats(6_000.0));

    let started = tokio::time::Instant::now();
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 2);
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(12) && waited < Duration::from_secs(13),
        "waited {waited:?}"
    );
}

/// Without a measurement the provider's own header timeout still decides: a slow but
/// answering call is not cut short.
#[tokio::test(start_paused = true)]
async fn an_unmeasured_model_keeps_a_slow_provider_call() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.delay("a", Duration::from_secs(25));
    provider.ok("a");
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);

    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    assert_eq!(routed.attempts, 1);
}

#[tokio::test(start_paused = true)]
async fn client_and_capacity_errors_do_not_switch_accounts() {
    for kind in [Kind::Capacity, Kind::BadRequest, Kind::Unsupported] {
        let provider = Arc::new(Scripted::new("fake"));
        provider.script("a", vec![start(), Err(ChatError::new(kind, "stop"))]);
        provider.ok("b");
        let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
        let error = router
            .chat(&target(), &AccountFilter::Any, request())
            .await
            .unwrap_err();
        assert_eq!(error.kind, kind);
        assert_eq!(
            ids(&provider.called_accounts()),
            vec!["a"],
            "{kind:?} must not fail over"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn max_three_attempts_total() {
    let provider = Arc::new(Scripted::new("fake"));
    for id in ["a", "b", "c", "d"] {
        provider.script(
            id,
            vec![
                start(),
                Err(ChatError::new(Kind::RateLimit, "slow").with_code("hourly_ceiling")),
            ],
        );
    }
    let (router, _) = router_for(
        RouterConfig::default(),
        Arc::clone(&provider),
        &["a", "b", "c", "d"],
    );
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(
        ids(&provider.called_accounts()),
        vec!["a", "b", "c"],
        "the fourth account is never tried"
    );
}

#[tokio::test(start_paused = true)]
async fn account_cooldowns_survive_an_account_snapshot_refresh() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();

    provider.ok("a");
    router.set_accounts(vec![
        support::account("a", "fake"),
        support::account("b", "fake"),
    ]);
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(
        routed.attempts, 1,
        "refreshing accounts must not clear a cooldown"
    );
    tokio::time::advance(Duration::from_secs(61)).await;
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
}

#[tokio::test]
async fn dropping_the_stream_cancels_the_upstream_and_frees_the_slot() {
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
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = support::router_with(
        config,
        vec![provider.clone() as Arc<dyn Provider>],
        vec![support::account("a", "fake")],
    );
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    drop(routed);
    assert!(
        provider.fake().cancelled(),
        "dropping the stream drops the upstream stream"
    );

    provider.fake().default_script(vec![
        ob_core::testkit::ScriptStep::Event(ChatEvent::Start {
            served_model: "m".to_string(),
        }),
        ob_core::testkit::ScriptStep::Event(ChatEvent::Delta("hi".to_string())),
        ob_core::testkit::ScriptStep::Event(ChatEvent::Done(FinishReason::Stop)),
    ]);
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.attempts, 1, "the slot was released");
    let items = support::collect(routed.stream).await;
    assert_eq!(
        events(items),
        vec![event(start()), event(delta()), event(done())]
    );
}

#[tokio::test(start_paused = true)]
async fn a_success_clears_the_fill_first_demotion() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    provider.ok("b");
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            concurrency: 1,
            max_queue: 4,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = router_for(config, Arc::clone(&provider), &["a", "b"]);

    // `a` fails model m and carries a recent fail mark; `b` serves it.
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b");
    support::collect(routed.stream).await;

    // `a` is cooling for m, so `b` takes m again and keeps its only slot open.
    provider.script("b", vec![start(), delta()]);
    provider.hold("b");
    let held = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(held.account.0, "b");

    // Another model: `a` is idle, `b` is busy, so fill-first borrows `a` and its success
    // clears the fail mark.
    provider.ok("a");
    let other = Target {
        provider: "fake".to_string(),
        model: "n".to_string(),
    };
    let routed = router
        .chat(&other, &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    support::collect(routed.stream).await;

    // With `b` free again the healthy primary still wins; a stale fail mark would pick `b`.
    drop(held);
    let routed = router
        .chat(&other, &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
}

#[tokio::test(start_paused = true)]
async fn usage_after_the_commit_point_still_reaches_the_client() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script(
        "a",
        vec![
            start(),
            delta(),
            Ok(ChatEvent::Usage(Usage {
                input: 3,
                output: 5,
                cached: 0,
                reasoning: 0,
            })),
            done(),
        ],
    );
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a"]);
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    let items = support::collect(routed.stream).await;
    assert!(matches!(items[2], Ok(ChatEvent::Usage(_))));
    assert_eq!(event(items[3].clone()), event(done()));
}

/// Answers like Gemini with a gate: `Start`, then upstream text that the provider holds back
/// (reported through `ob_core::stages::progress`) every `every`, `frames` times, then the
/// released delta. With `stall_after` the stream stops making progress after that many
/// frames and never answers.
struct GatedUpstream {
    every: Duration,
    frames: u32,
    stall_after: Option<u32>,
}

#[async_trait::async_trait]
impl Provider for GatedUpstream {
    fn id(&self) -> &str {
        "fake"
    }

    async fn models(&self, _acc: &ob_core::Account) -> Result<Vec<ob_core::Model>, ChatError> {
        Ok(Vec::new())
    }

    async fn chat(
        &self,
        _acc: &ob_core::Account,
        _req: ChatRequest,
    ) -> Result<ob_core::EventStream, ChatError> {
        let (every, frames, stall_after) = (self.every, self.frames, self.stall_after);
        let steps = futures::stream::unfold(0u32, move |step| async move {
            if step == 0 {
                return Some((Some(start()), 1));
            }
            if stall_after.is_some_and(|limit| step > limit) {
                futures::future::pending::<()>().await;
            }
            tokio::time::sleep(every).await;
            if step <= frames {
                ob_core::stages::progress();
                return Some((None, step + 1));
            }
            if step == frames + 1 {
                return Some((Some(delta()), step + 1));
            }
            if step == frames + 2 {
                return Some((Some(done()), step + 1));
            }
            None
        });
        Ok(Box::pin(futures::StreamExt::filter_map(
            steps,
            |item| async move { item },
        )))
    }

    async fn quota(&self, _acc: &ob_core::Account) -> Result<ob_core::Quota, ChatError> {
        Ok(ob_core::Quota::default())
    }
}

fn gated_router(upstream: GatedUpstream) -> Arc<Router> {
    let (router, _) = support::router_with(
        RouterConfig::default(),
        vec![Arc::new(upstream) as Arc<dyn Provider>],
        vec![support::account("a", "fake")],
    );
    router
}

/// Gemini holds text behind its stock-apology and tool gates, so the first released delta
/// can come long after the upstream started answering. A frame-producing upstream is alive:
/// the first-byte budget (30 s default) must not kill it.
#[tokio::test(start_paused = true)]
async fn upstream_progress_before_the_first_delta_keeps_the_attempt_alive() {
    // Text frames every 5 s for 50 s before the first released delta.
    let router = gated_router(GatedUpstream {
        every: Duration::from_secs(5),
        frames: 10,
        stall_after: None,
    });
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "a");
    assert!(routed.upstream_ms >= 50_000, "{}", routed.upstream_ms);
    let items = support::collect(routed.stream).await;
    assert!(
        items
            .iter()
            .any(|item| matches!(item, Ok(ChatEvent::Delta(_))))
    );
}

/// Progress only extends the budget from the newest frame: an upstream that goes quiet
/// before answering still times out one budget after its last frame.
#[tokio::test(start_paused = true)]
async fn an_upstream_that_stops_progressing_still_times_out() {
    let router = gated_router(GatedUpstream {
        every: Duration::from_secs(5),
        frames: 10,
        stall_after: Some(4),
    });
    let started = tokio::time::Instant::now();
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap_err();
    assert_eq!(error.code.as_deref(), Some("upstream_first_byte_timeout"));
    // Last progress at 20 s, default budget 30 s.
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(50) && waited < Duration::from_secs(51),
        "{waited:?}"
    );
}

/// Round 6: a first-byte timeout or another failure on the stream (after the provider call
/// returned) left no `request.failover` event, so the request timeline showed a 30 s attempt
/// with no reason. The router reports it, with the failed attempt's stage marks.
#[tokio::test(start_paused = true)]
async fn a_failure_on_the_stream_is_reported_as_a_failover_event() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start()]);
    provider.hold("a");
    // Two Upstream failures would trip the stall stop; a substitution is a Quota failure.
    provider.script(
        "b",
        vec![
            start(),
            Err(ChatError::new(Kind::Quota, "served another model").with_code("model_substitution")),
        ],
    );
    provider.ok("c");
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            ..ProviderPolicy::default()
        },
    );
    let (router, sink) = router_for(config, Arc::clone(&provider), &["a", "b", "c"]);
    let mut req = request();
    req.extra.insert(
        ob_router::REQUEST_ID_EXTRA.to_string(),
        serde_json::json!("req-1"),
    );

    let routed = router
        .chat(&target(), &AccountFilter::Any, req)
        .await
        .unwrap();
    assert_eq!(routed.account.0, "c");
    let failovers: Vec<_> = sink
        .events()
        .into_iter()
        .filter(|event| event.kind == "request.failover")
        .collect();
    let codes: Vec<_> = failovers
        .iter()
        .map(|event| event.data["code"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        codes,
        vec!["upstream_first_byte_timeout", "model_substitution"]
    );
    assert!(
        failovers
            .iter()
            .all(|event| event.request_id.as_deref() == Some("req-1"))
    );
    assert!(
        failovers[0].data["call_ms"].is_u64(),
        "{:?}",
        failovers[0].data
    );
}

/// Live Gemini: under bursts Google answers with its stock apology (`upstream_error_reply`),
/// which caused 57 failovers in three days and climbed the cooldown ladder, so a healthy
/// account sat out 5, 15, 60 minutes. The apology pauses the account+model for a fixed minute
/// and does not move the ladder.
#[tokio::test(start_paused = true)]
async fn an_error_reply_pauses_the_account_for_a_minute_without_climbing_the_ladder() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start(), Err(upstream("upstream_error_reply"))]);
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);

    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.account.0, "b", "the apology fails over");
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.attempts, 1, "`a` sits out its one-minute pause");

    for round in 0..3 {
        tokio::time::advance(Duration::from_secs(61)).await;
        let routed = router
            .chat(&target(), &AccountFilter::Any, request())
            .await
            .unwrap();
        assert_eq!(
            routed.attempts, 2,
            "round {round}: `a` is tried again after one minute, every time"
        );
    }
}

/// A ladder entry whose cooldown ended long ago (its own step length again past the end) no
/// longer escalates: the next failure starts over at one minute.
#[tokio::test(start_paused = true)]
async fn an_old_ladder_step_starts_over_at_one_minute() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    provider.ok("b");
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);

    router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    // The one-minute cooldown ended, and another minute passed without a failure.
    tokio::time::advance(Duration::from_secs(121)).await;
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(routed.attempts, 2, "`a` fails again");
    tokio::time::advance(Duration::from_secs(61)).await;
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    assert_eq!(
        routed.attempts, 2,
        "the second failure cools for one minute again, not five"
    );
}

/// Live FreePi: `route_ms` up to 34 s while `select_ms` covered only the serving attempt's
/// admission, so the commit event could not say where the time went. Every attempt's
/// admission counts toward `select_ms`, the permit waits toward `queued_ms`, and attempts that
/// failed over toward `failed_attempts_ms`; with the serving attempt's `upstream_ms` they add
/// up to the routing time.
#[tokio::test(start_paused = true)]
async fn a_failover_commit_accounts_for_every_attempt() {
    let provider = Arc::new(Scripted::new("fake"));
    provider.delay("a", Duration::from_secs(2));
    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    provider.ok("b");
    provider.hold("b");
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
            concurrency: 1,
            ..ProviderPolicy::default()
        },
    );
    let (router, _) = router_for(config, Arc::clone(&provider), &["a", "b"]);
    // `b` is busy for 3 s: the failover waits for its slot.
    let busy = router
        .chat(
            &target(),
            &AccountFilter::Account(ob_core::AccountId("b".to_string())),
            request(),
        )
        .await
        .unwrap();
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        drop(busy);
    });

    let started = tokio::time::Instant::now();
    let routed = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap();
    let route_ms = started.elapsed().as_millis() as u64;
    release.await.unwrap();
    assert_eq!(routed.account.0, "b");
    assert_eq!(routed.attempts, 2);
    assert_eq!(routed.failed_attempts_ms, 2_000, "the failed attempt on a");
    assert_eq!(routed.queued_ms, 1_000, "b's slot freed 1 s after a failed");
    assert_eq!(routed.select_ms, 1_000, "admission of both attempts");
    assert_eq!(
        routed.select_ms + routed.failed_attempts_ms + routed.upstream_ms,
        route_ms
    );
}

/// A request that gives up reports how many accounts it tried, so the server can store the
/// failovers of a failed request (`attempts - 1`) without reading the event bus.
#[tokio::test(start_paused = true)]
async fn a_failed_request_reports_the_attempts_it_made() {
    // No account: the error never tried one.
    let provider = Arc::new(Scripted::new("fake"));
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &[]);
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap_err();
    assert_eq!(error.attempts, Some(0));

    // One account failing: one attempt, so no failover.
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a"]);
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap_err();
    assert_eq!(error.attempts, Some(1));

    // Two accounts failing: two attempts, one failover.
    let provider = Arc::new(Scripted::new("fake"));
    provider.script("a", vec![start(), Err(upstream("upstream_stalled"))]);
    provider.script("b", vec![start(), Err(upstream("upstream_stalled"))]);
    let (router, _) = router_for(RouterConfig::default(), Arc::clone(&provider), &["a", "b"]);
    let error = router
        .chat(&target(), &AccountFilter::Any, request())
        .await
        .unwrap_err();
    assert_eq!(error.attempts, Some(2));
}
