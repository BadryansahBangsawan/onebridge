#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use ob_core::testkit::{FakeUpstream, Fixture, contract};
use ob_core::{
    Account, AccountId, AccountStatus, ChatEvent, ChatRequest, CredentialSink, Kind, Message,
    Provider, Role, Secret,
};
use ob_gemini::{GeminiConfig, GeminiDeps, GeminiProvider};
use serde_json::{Value, json};

const APP_HTML: &str = include_str!("fixtures/app.html");
const STREAM_PATH: &str = "/_/BardChatUi/data/assistant.lamda.BardFrontendService/StreamGenerate";
const BATCH_PATH: &str = "/_/BardChatUi/data/batchexecute";

fn cookie() -> String {
    ob_gemini::cookies::ESSENTIAL_NAMES
        .iter()
        .map(|name| format!("{name}=v-{}", name.to_ascii_lowercase()))
        .collect::<Vec<_>>()
        .join("; ")
}

fn account(secret: String) -> Account {
    account_with("acct-1", secret)
}

fn account_with(id: &str, secret: String) -> Account {
    Account {
        id: AccountId(id.to_string()),
        provider: "gemini".to_string(),
        name: id.to_string(),
        label: None,
        group: None,
        plan: None,
        priority: 0,
        status: AccountStatus::Active,
        proxy_url: None,
        secret: Secret::new(secret.into_bytes()),
        meta: json!({}),
    }
}

/// The same cookie names with a marker in every value, so a recorded request can be traced to
/// the account whose jar sent it.
fn cookie_for(marker: &str) -> String {
    ob_gemini::cookies::ESSENTIAL_NAMES
        .iter()
        .map(|name| format!("{name}=v-{marker}-{}", name.to_ascii_lowercase()))
        .collect::<Vec<_>>()
        .join("; ")
}

fn provider(base_url: &str, deps: GeminiDeps) -> GeminiProvider {
    let config = GeminiConfig {
        base_url: base_url.to_string(),
        rotate_post_url: format!("{base_url}/RotateCookies"),
        rotate_page_url: format!("{base_url}/RotateCookiesPage"),
        header_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(5),
        no_frame_timeout: Duration::from_secs(5),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    GeminiProvider::new(config, deps).unwrap()
}

fn batch_path(rpc: &str, req_id: i64) -> String {
    format!(
        "{BATCH_PATH}?_reqid={req_id}&bl=build&f.sid=fs&hl=en&rpcids={rpc}&rt=c&source-path=%2Fapp"
    )
}

fn stream_path(req_id: i64) -> String {
    format!("{STREAM_PATH}?_reqid={req_id}&bl=build&f.sid=fs&hl=en")
}

fn batch_body(rpc: &str, payload: &Value) -> String {
    let inner = payload.to_string();
    let line = json!([["wrb.fr", rpc, inner, null, null, null, "generic"]]).to_string();
    let mut out = String::from(")]}'\n\n");
    out.push_str(&line.len().to_string());
    out.push('\n');
    out.push_str(&line);
    out.push('\n');
    out
}

fn models_payload() -> Value {
    serde_json::from_str(include_str!("fixtures/catalog_otAQ7b.json")).unwrap()
}

fn answer_inner(text: &str, thoughts: &str, done: bool, model_id: &str, label: &str) -> Value {
    json!([
        null,
        ["c_123", "r_456"],
        null,
        null,
        [["rc_789", [text], null, null, null, null, null, null, if done { json!([2]) } else { json!([]) }, {"38": [[thoughts]]}]],
        {"26": "ctx", "40": model_id, "43": label}
    ])
}

fn stream_body(inner: &Value) -> String {
    let quoted = serde_json::to_string(&inner.to_string()).unwrap();
    let mut out = String::from(")]}'\n\n1\n[[\"wrb.fr\",null,");
    out.push_str(&quoted);
    out.push_str("]]\n");
    out
}

fn app_fixture() -> Fixture {
    Fixture::new("GET", "/app", 200).chunk(APP_HTML, 0)
}

fn models_fixture() -> Fixture {
    models_fixture_at(200_000)
}

fn models_fixture_at(req_id: i64) -> Fixture {
    Fixture::new("POST", batch_path("otAQ7b", req_id), 200)
        .chunk(batch_body("otAQ7b", &models_payload()), 0)
}

fn stream_fixture(req_id: i64, inner: &Value) -> Fixture {
    Fixture::new("POST", stream_path(req_id), 200).chunk(stream_body(inner), 0)
}

fn normal_request(model: &str) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        messages: vec![Message {
            role: Role::User,
            content: Value::String("contract check".to_string()),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }],
        tools: None,
        tool_choice: None,
        max_tokens: Some(32),
        temperature: None,
        top_p: None,
        stop: None,
        response_format: None,
        reasoning_effort: None,
        extra: Default::default(),
        allow_model_fallback: false,
        conversation_key: None,
    }
}

async fn collect(mut stream: ob_core::EventStream) -> Vec<Result<ChatEvent, ob_core::ChatError>> {
    let mut out = Vec::new();
    while let Some(item) = stream.next().await {
        out.push(item);
    }
    out
}

fn count_requests(upstream: &FakeUpstream, needle: &str) -> usize {
    upstream
        .requests()
        .iter()
        .filter(|request| request.path.contains(needle))
        .count()
}

/// Latency: a cold provider spends one round trip on `/app`, one on the catalog and one on the
/// turn; a warm provider (both caches hot) spends exactly one on the turn. 40 ms is the
/// per-round-trip budget from the piece brief, so a regression to two calls is visible.
#[tokio::test]
async fn a_cold_chat_pays_three_round_trips_and_a_warm_one_pays_one() {
    let answer: Value =
        serde_json::from_str(include_str!("fixtures/stream_answer_inner.json")).unwrap();
    let upstream = FakeUpstream::start(vec![
        app_fixture().header_delay(40),
        models_fixture().header_delay(40),
        stream_fixture(300_000, &answer).header_delay(40),
        stream_fixture(400_000, &answer).header_delay(40),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());

    let cold = std::time::Instant::now();
    let stream = provider
        .chat(&account, normal_request("gemini-4-hydrogen"))
        .await
        .unwrap();
    let cold_ms = cold.elapsed().as_millis();
    collect(stream).await;
    assert_eq!(upstream.requests().len(), 3, "cold chat round trips");

    let before = upstream.requests().len();
    let warm = std::time::Instant::now();
    let stream = provider
        .chat(&account, normal_request("gemini-4-hydrogen"))
        .await
        .unwrap();
    let warm_ms = warm.elapsed().as_millis();
    collect(stream).await;
    assert_eq!(
        upstream.requests().len() - before,
        1,
        "warm chat round trips"
    );
    eprintln!("cold chat rtt=3 {cold_ms}ms; warm chat rtt=1 {warm_ms}ms (40ms per round trip)");
}

/// Two cold callers at once must not each pay the `/app` handshake and the catalog RPC: that is
/// two extra round trips and two cookie-rotation attempts through the same 60 s gate.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_cold_chats_share_one_bootstrap_and_catalog_fetch() {
    let answer: Value =
        serde_json::from_str(include_str!("fixtures/stream_answer_inner.json")).unwrap();
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        // Both request-id orders, so the old (buggy) code reaches the assertion below instead
        // of a fixture 404.
        models_fixture_at(200_000),
        models_fixture_at(300_000),
        stream_fixture(300_000, &answer),
        stream_fixture(400_000, &answer),
        stream_fixture(500_000, &answer),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    let request = || normal_request("gemini-4-hydrogen");
    let (left, right) = tokio::join!(
        provider.chat(&account, request()),
        provider.chat(&account, request())
    );
    collect(left.unwrap()).await;
    collect(right.unwrap()).await;
    assert_eq!(
        count_requests(&upstream, "/app"),
        1,
        "two cold callers each bootstrapped: {:?}",
        upstream
            .requests()
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        count_requests(&upstream, "rpcids=otAQ7b"),
        1,
        "two cold callers each fetched the catalog"
    );
    assert_eq!(
        count_requests(&upstream, "StreamGenerate"),
        2,
        "each chat still gets its own turn"
    );
}

/// The warm job is the only thing that spends the catalog round trip while nobody is chatting:
/// a fresh cache costs nothing, a stale one is refreshed once, and the token is left alone
/// while it is still inside `bootstrap_ttl`.
#[tokio::test]
async fn the_warm_job_refreshes_a_stale_catalog_and_a_fresh_one_costs_nothing() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture_at(200_000),
        models_fixture_at(300_000),
    ])
    .await
    .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        catalog_ttl: Duration::from_millis(50),
        // The warm job renews two ticks ahead of expiry; a tick scaled to this TTL keeps a
        // fresh cache fresh for the job.
        warm_every: Duration::from_millis(5),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let account = account(cookie());
    // Creates the account state and fills both caches.
    provider.models(&account).await.unwrap();
    provider.retain_accounts(std::slice::from_ref(&account));
    let warm = provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "gemini_warm")
        .expect("the warm job is scheduled");
    warm.job.run().await.unwrap();
    assert_eq!(
        upstream.requests().len(),
        2,
        "a fresh cache costs no request"
    );

    tokio::time::sleep(Duration::from_millis(80)).await;
    warm.job.run().await.unwrap();
    assert_eq!(
        count_requests(&upstream, "rpcids=otAQ7b"),
        2,
        "the stale catalog is refreshed once"
    );
    assert_eq!(
        count_requests(&upstream, "/app"),
        1,
        "fresh tokens are not bootstrapped again"
    );
}

/// With a 50 ms catalog TTL and 40 ms per round trip: the first chat after the cache goes stale
/// pays `otAQ7b` + the turn (80 ms); the same chat after the warm job pays the turn only.
#[tokio::test]
async fn a_stale_catalog_costs_a_round_trip_unless_the_warm_job_ran() {
    let answer: Value =
        serde_json::from_str(include_str!("fixtures/stream_answer_inner.json")).unwrap();
    async fn chat_after_ttl(with_warm: bool, answer: &Value) -> (usize, u128) {
        let upstream = FakeUpstream::start(vec![
            app_fixture().header_delay(40),
            models_fixture_at(200_000).header_delay(40),
            models_fixture_at(300_000).header_delay(40),
            stream_fixture(300_000, answer).header_delay(40),
            stream_fixture(400_000, answer).header_delay(40),
        ])
        .await
        .unwrap();
        let config = GeminiConfig {
            base_url: upstream.base_url().to_string(),
            rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
            rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
            catalog_ttl: Duration::from_millis(50),
            header_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(5),
            no_frame_timeout: Duration::from_secs(5),
            initial_req_id: Some(100_000),
            ..Default::default()
        };
        let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
        let account = account(cookie());
        provider.models(&account).await.unwrap();
        provider.retain_accounts(std::slice::from_ref(&account));
        tokio::time::sleep(Duration::from_millis(80)).await;
        if with_warm {
            provider
                .jobs()
                .into_iter()
                .find(|spec| spec.name == "gemini_warm")
                .unwrap()
                .job
                .run()
                .await
                .unwrap();
        }
        let before = upstream.requests().len();
        let started = std::time::Instant::now();
        let stream = provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap();
        let elapsed = started.elapsed().as_millis();
        collect(stream).await;
        (upstream.requests().len() - before, elapsed)
    }
    let (before_rtt, before_ms) = chat_after_ttl(false, &answer).await;
    let (after_rtt, after_ms) = chat_after_ttl(true, &answer).await;
    assert_eq!(before_rtt, 2, "stale catalog: catalog + turn");
    assert_eq!(after_rtt, 1, "warm job: turn only");
    eprintln!(
        "stale-catalog chat: {before_rtt} rtt {before_ms}ms before, {after_rtt} rtt {after_ms}ms after"
    );
}

/// The warm job must not spend a request with an account whose live set the server never
/// published: a paused account's jar may still be driving gemini-stealth-bridge.
#[tokio::test]
async fn the_warm_job_touches_no_jar_before_the_live_set_is_known() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture_at(200_000),
        models_fixture_at(300_000),
    ])
    .await
    .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        catalog_ttl: Duration::from_millis(10),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    let warm = || {
        provider
            .jobs()
            .into_iter()
            .find(|spec| spec.name == "gemini_warm")
            .unwrap()
            .job
    };
    warm().run().await.unwrap();
    assert_eq!(
        upstream.requests().len(),
        2,
        "the warm job sent a request before the live set was known: {:?}",
        upstream
            .requests()
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>()
    );

    // Once the set is known and contains the account, the stale catalog is refreshed.
    provider.retain_accounts(std::slice::from_ref(&account));
    warm().run().await.unwrap();
    assert_eq!(count_requests(&upstream, "rpcids=otAQ7b"), 2);
}

/// The catalog gate is single-flight both ways: when a chat holds `catalog_lock` and fills the
/// catalog while the warm job waits at the gate, the job must reuse that result instead of
/// sending a second `otAQ7b` (review finding 9).
#[tokio::test]
async fn the_warm_job_reuses_a_catalog_refreshed_while_it_waited_for_the_lock() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture_at(200_000),
        models_fixture_at(300_000).header_delay(300),
    ])
    .await
    .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        catalog_ttl: Duration::from_millis(50),
        // The warm job renews two ticks ahead of expiry; a tick scaled to this TTL keeps a
        // fresh cache fresh for the job.
        warm_every: Duration::from_millis(5),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    provider.retain_accounts(std::slice::from_ref(&account));
    tokio::time::sleep(Duration::from_millis(80)).await;

    // A forced sync (`models()`) takes the catalog gate and keeps it across a 300 ms fetch.
    let force = provider.clone();
    let forced_account = account.clone();
    let refresh = tokio::spawn(async move { force.models(&forced_account).await });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while count_requests(&upstream, "rpcids=otAQ7b") < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "the forced catalog sync never reached the upstream"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Starts while the forced fetch is still open, so the job waits at the gate.
    provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "gemini_warm")
        .unwrap()
        .job
        .run()
        .await
        .unwrap();
    refresh.await.unwrap().unwrap();
    assert_eq!(
        count_requests(&upstream, "rpcids=otAQ7b"),
        2,
        "the warm job sent a second catalog RPC after the catalog it waited on became fresh"
    );
}

/// Same rule for the warm job as for rotation: a pause that lands while an earlier account's
/// catalog call is in flight must stop the job from spending a request with the paused jar.
#[tokio::test]
async fn the_warm_job_rechecks_the_live_set_before_each_account() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        models_fixture_at(300_000).header_delay(300),
    ])
    .await
    .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        catalog_ttl: Duration::from_millis(10),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let a = account_with("acct-a", cookie_for("a"));
    let b = account_with("acct-b", cookie_for("b"));
    provider.models(&a).await.unwrap();
    provider.models(&b).await.unwrap();
    provider.retain_accounts(&[a.clone(), b.clone()]);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let job = provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "gemini_warm")
        .unwrap()
        .job;
    let run = tokio::spawn(async move { job.run().await });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while count_requests(&upstream, "rpcids=otAQ7b") < 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "the warm job never refreshed a catalog"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Requests are recorded in order: catalog calls 1 and 2 built the two caches; call 3 is the
    // warm job's first account.
    let cookies: Vec<String> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path.contains("rpcids=otAQ7b"))
        .filter_map(|request| request.headers.get("cookie").cloned())
        .collect();
    let first_is_a = cookies[2].contains("v-a-");
    let paused_marker = if first_is_a { "v-b-" } else { "v-a-" };
    let keep = if first_is_a { a.clone() } else { b.clone() };
    provider.retain_accounts(std::slice::from_ref(&keep));
    run.await.unwrap().unwrap();
    let warm_calls_with_paused_jar = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path.contains("rpcids=otAQ7b"))
        .filter(|request| {
            request
                .headers
                .get("cookie")
                .is_some_and(|cookie| cookie.contains(paused_marker))
        })
        .count();
    assert_eq!(
        warm_calls_with_paused_jar, 1,
        "the warm job refreshed the paused account's catalog after it left the live set"
    );
}

#[tokio::test]
async fn provider_contract_passes() {
    let answer: Value =
        serde_json::from_str(include_str!("fixtures/stream_answer_inner.json")).unwrap();
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(300_000, &answer),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    contract(&provider, &account).await;
}

#[tokio::test]
async fn chat_sends_the_gsb_envelope_and_streams_events() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner("Hello", "thinking", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let events = collect(
        provider
            .chat(&account, normal_request("gsb/gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
    assert_eq!(
        events,
        vec![
            ChatEvent::Start {
                served_model: "gemini-4-hydrogen".into()
            },
            ChatEvent::Reasoning("thinking".into()),
            ChatEvent::Delta("Hello".into()),
            ChatEvent::Done(ob_core::FinishReason::Stop),
        ]
    );

    let requests = upstream.requests();
    let app = &requests[0];
    assert_eq!(app.method, "GET");
    assert_eq!(app.path, "/app");
    assert_eq!(
        app.headers.get("user-agent").unwrap(),
        ob_gemini::client::USER_AGENT
    );
    assert!(app.headers.get("cookie").unwrap().contains("SID=v-sid"));

    let stream = &requests[2];
    assert_eq!(stream.method, "POST");
    assert_eq!(
        stream.headers.get("content-type").unwrap(),
        "application/x-www-form-urlencoded;charset=utf-8"
    );
    assert_eq!(stream.headers.get("x-same-domain").unwrap(), "1");
    assert!(stream.headers.contains_key("x-goog-ext-525001261-jspb"));
    assert!(
        stream
            .headers
            .get("x-goog-ext-525005358-jspb")
            .unwrap()
            .contains('"')
    );
    assert!(
        !stream.headers.contains_key("authorization"),
        "StreamGenerate carries the XSRF token in the form, not SAPISIDHASH"
    );
    let body = String::from_utf8(stream.body.clone()).unwrap();
    assert!(body.starts_with("at=tok_at&f.req="));
    assert!(
        body.contains("contract+check"),
        "prompt reaches f.req: {body}"
    );
    assert!(
        !body.contains(cookie().as_str()),
        "cookies are a header, never a form field"
    );
}

/// Round 6: the lead measures Gemini's latency stages on bbserver from these marks (they end
/// up in the `request.commit` event). Every stage of a served turn is marked, in order.
#[tokio::test]
async fn a_served_turn_marks_every_latency_stage() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner("Hello", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    let stages = ob_core::stages::Stages::new(tokio::time::Instant::now());
    let events = stages
        .scope(async {
            let stream = provider
                .chat(&account, normal_request("gsb/gemini-4-hydrogen"))
                .await
                .unwrap();
            collect(stream).await
        })
        .await;
    assert!(events.iter().all(Result::is_ok), "{events:?}");
    let names: Vec<&str> = stages.marks().into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        vec![
            "prepared_ms",
            "headers_ms",
            "first_frame_ms",
            "first_text_ms",
            "released_ms"
        ]
    );
    let times: Vec<u64> = stages.marks().into_iter().map(|(_, ms)| ms).collect();
    assert!(times.windows(2).all(|pair| pair[0] <= pair[1]), "{times:?}");
    assert!(stages.last_progress().is_some());
}

#[tokio::test]
async fn downgrade_is_rejected_before_the_first_delta() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner("Hi", "", true, "aaaabbbbccccdddd", "Lite"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let events = collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    match events.into_iter().next().unwrap() {
        Err(error) => {
            assert_eq!(error.kind, Kind::Quota);
            assert_eq!(error.code.as_deref(), Some("model_substitution"));
            assert_eq!(error.upstream_status, Some(429));
        }
        other => panic!("expected downgrade error, got {other:?}"),
    }
}

#[tokio::test]
async fn stream_1016_is_an_expired_account() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", stream_path(300_000), 200).chunk(r#"[["er",1016,null,null]]"#, 0),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let events = collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    match events.into_iter().next().unwrap() {
        Err(error) => {
            assert_eq!(error.kind, Kind::Auth);
            assert_eq!(
                error.code.as_deref(),
                Some("1016"),
                "the Google code is kept verbatim"
            );
        }
        other => panic!("expected auth error, got {other:?}"),
    }
}

#[tokio::test]
async fn stream_401_is_reported_before_the_stream() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", stream_path(300_000), 401).chunk("nope", 0),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let Err(error) = provider
        .chat(&account, normal_request("gemini-4-hydrogen"))
        .await
    else {
        panic!("expected a pre-stream auth error");
    };
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.upstream_status, Some(401));
}

#[tokio::test]
async fn catalog_lists_registry_names_and_caches_them() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture_at(200_000),
        models_fixture_at(300_000),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    let models = provider.models(&account).await.unwrap();
    assert_eq!(models.len(), 3);
    assert_eq!(models[0].id, "gemini-4-hydrogen");
    assert_eq!(models[0].display.as_deref(), Some("4 Hydrogen"));
    assert_eq!(models[0].caps.reasoning, ob_core::Cap::Yes);
    assert_eq!(models[1].id, "gemini-lite");
    // models() is a catalog sync and refreshes; the chat hot path is what reads the cache.
    provider.models(&account).await.unwrap();
    assert_eq!(
        upstream.requests().len(),
        3,
        "only the catalog RPC runs again"
    );
}

#[tokio::test]
async fn quota_falls_back_to_the_qpebw_windows() {
    let quota_payload: Value =
        serde_json::from_str(include_str!("fixtures/quota_qpEbW.json")).unwrap();
    let quota_body = batch_body("qpEbW", &quota_payload);
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        Fixture::new("POST", batch_path("qpEbW", 200_000), 200).chunk(quota_body.clone(), 0),
        Fixture::new("POST", batch_path("qpEbW", 300_000), 200).chunk(quota_body, 0),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    let quota = provider.quota(&account).await.unwrap();
    assert_eq!(quota.buckets.len(), 2);
    let five = &quota.buckets[0];
    assert_eq!(five.bucket, "5h");
    assert_eq!(five.total, Some(2400.0));
    assert!((five.remaining - 500.0 / 2400.0).abs() < 1e-9);
    let week = &quota.buckets[1];
    assert_eq!(week.bucket, "week");
    assert_eq!(week.total, Some(48384.0));
    assert_eq!(week.reset_at_ms, Some(1_796_644_800_000));
}

#[tokio::test]
async fn rotation_job_saves_rotated_cookies_through_the_sink() {
    #[derive(Default)]
    struct Sink {
        saves: tokio::sync::Mutex<Vec<(AccountId, Vec<u8>)>>,
    }

    #[async_trait]
    impl CredentialSink for Sink {
        async fn save(
            &self,
            account: &AccountId,
            secret: Secret,
            _meta_patch: Option<Value>,
        ) -> Result<(), ob_core::ChatError> {
            self.saves
                .lock()
                .await
                .push((account.clone(), secret.expose().to_vec()));
            Ok(())
        }
    }

    let sink = Arc::new(Sink::default());
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", "/RotateCookies", 200)
            .header("set-cookie", "__Secure-1PSIDTS=rotated-new"),
    ])
    .await
    .unwrap();
    let deps = GeminiDeps {
        sink: Some(sink.clone()),
        ..Default::default()
    };
    let provider = provider(upstream.base_url(), deps);
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    provider.retain_accounts(std::slice::from_ref(&account));
    let jobs = provider.jobs();
    assert_eq!(
        jobs.iter()
            .filter(|spec| spec.name == "gemini_cookie_rotate")
            .count(),
        1
    );
    jobs.iter()
        .find(|spec| spec.name == "gemini_cookie_rotate")
        .unwrap()
        .job
        .run()
        .await
        .unwrap();
    let saves = sink.saves.lock().await;
    assert_eq!(saves.len(), 1);
    let saved = String::from_utf8(saves[0].1.clone()).unwrap();
    assert!(saved.contains("__Secure-1PSIDTS=rotated-new"));
    assert!(saved.contains("SID=v-sid"));
}

fn rotations(upstream: &FakeUpstream) -> usize {
    upstream
        .requests()
        .iter()
        .filter(|req| req.method == "POST" && req.path.starts_with("/RotateCookies"))
        .count()
}

/// The rotation job only touches accounts the server still routes. An account dropped by
/// `retain_accounts` (paused, disabled, deleted) must never be rotated: a paused gsb import
/// rotating next to gemini-stealth-bridge logs the account out (M5 cut-over, 2026-12-07).
#[tokio::test]
async fn the_rotation_job_skips_an_account_the_server_dropped() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", "/RotateCookies", 200)
            .header("set-cookie", "__Secure-1PSIDTS=rotated-new"),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    provider.retain_accounts(&[]);
    provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "gemini_cookie_rotate")
        .unwrap()
        .job
        .run()
        .await
        .unwrap();
    assert_eq!(rotations(&upstream), 0, "a dropped account was rotated");

    // Back in the live set, it rotates again.
    provider.retain_accounts(std::slice::from_ref(&account));
    provider.models(&account).await.unwrap();
    provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "gemini_cookie_rotate")
        .unwrap()
        .job
        .run()
        .await
        .unwrap();
    assert_eq!(rotations(&upstream), 1);
}

/// A loaded account whose live set was never published may be paused and its jar shared with
/// gemini-stealth-bridge. Until `retain_accounts` runs, the job must not touch a single jar.
#[tokio::test]
async fn the_rotation_job_touches_no_jar_before_the_live_set_is_known() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", "/RotateCookies", 200)
            .header("set-cookie", "__Secure-1PSIDTS=rotated-new"),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "gemini_cookie_rotate")
        .unwrap()
        .job
        .run()
        .await
        .unwrap();
    assert_eq!(
        rotations(&upstream),
        0,
        "rotated before the server published the routed account set"
    );

    // Once the set is known and contains the account, the same run rotates it.
    provider.retain_accounts(std::slice::from_ref(&account));
    provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "gemini_cookie_rotate")
        .unwrap()
        .job
        .run()
        .await
        .unwrap();
    assert_eq!(rotations(&upstream), 1);
}

/// A pause that lands while the job is inside an earlier account's rotation (seconds on the
/// wire) must stop it from touching the remaining jar: the paused account may be driving
/// gemini-stealth-bridge by then (review finding 10, `docs/behavior/gemini.md`).
#[tokio::test]
async fn the_rotation_job_rechecks_the_live_set_before_each_account() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", "/RotateCookies", 200)
            .header("set-cookie", "__Secure-1PSIDTS=rotated-new")
            .header_delay(300),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let a = account_with("acct-a", cookie_for("a"));
    let b = account_with("acct-b", cookie_for("b"));
    provider.models(&a).await.unwrap();
    provider.models(&b).await.unwrap();
    provider.retain_accounts(&[a.clone(), b.clone()]);
    let job = provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "gemini_cookie_rotate")
        .unwrap()
        .job;
    let run = tokio::spawn(async move { job.run().await });

    // Wait for the first rotation to reach the upstream and stay open for 300 ms.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while rotations(&upstream) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the rotation job never sent a request"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let first_cookie = upstream
        .requests()
        .into_iter()
        .find(|request| request.path.starts_with("/RotateCookies"))
        .and_then(|request| request.headers.get("cookie").cloned())
        .unwrap_or_default();
    let first_is_a = first_cookie.contains("v-a-");
    let paused_marker = if first_is_a { "v-b-" } else { "v-a-" };
    let keep = if first_is_a { a.clone() } else { b.clone() };
    provider.retain_accounts(std::slice::from_ref(&keep));

    run.await.unwrap().unwrap();
    let touched_paused = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path.starts_with("/RotateCookies"))
        .filter(|request| {
            request
                .headers
                .get("cookie")
                .is_some_and(|cookie| cookie.contains(paused_marker))
        })
        .count();
    assert_eq!(
        touched_paused, 0,
        "the paused account's cookie jar was rotated after it left the live set"
    );
}

#[tokio::test]
async fn a_manual_rotation_saves_the_rotated_cookies_now() {
    #[derive(Default)]
    struct Sink {
        saves: tokio::sync::Mutex<Vec<Vec<u8>>>,
    }

    #[async_trait]
    impl CredentialSink for Sink {
        async fn save(
            &self,
            _account: &AccountId,
            secret: Secret,
            _meta_patch: Option<Value>,
        ) -> Result<(), ob_core::ChatError> {
            self.saves.lock().await.push(secret.expose().to_vec());
            Ok(())
        }
    }

    let sink = Arc::new(Sink::default());
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", "/RotateCookies", 200)
            .header("set-cookie", "__Secure-1PSIDTS=manual-new"),
    ])
    .await
    .unwrap();
    let deps = GeminiDeps {
        sink: Some(sink.clone()),
        ..Default::default()
    };
    let provider = provider(upstream.base_url(), deps);
    let account = account(cookie());
    provider.rotate_account(&account).await.expect("rotate");
    let saves = sink.saves.lock().await;
    assert_eq!(saves.len(), 1);
    let saved = String::from_utf8(saves[0].clone()).unwrap();
    assert!(saved.contains("__Secure-1PSIDTS=manual-new"), "{saved}");
}

#[tokio::test]
async fn dropping_the_stream_closes_the_upstream_request() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner("Hello", "", false, "954c0abcba24364", "4 Hydrogen"),
        )
        .stall(),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let mut stream = provider
        .chat(&account, normal_request("gemini-4-hydrogen"))
        .await
        .unwrap();
    let _ = stream.next().await;
    drop(stream);
    upstream
        .wait_closed(Duration::from_secs(3))
        .await
        .expect("dropping the client stream must cancel the upstream request");
}

/// Gemini catalogs differ per account (tier-dependent), so a model missing from this account's
/// catalog says nothing about the next account: the error must be a `Conversation` refusal the
/// router fails over on without cooling the account, and it still reads as 404 `model_not_found`.
#[tokio::test]
async fn a_model_missing_from_this_accounts_catalog_is_a_per_account_refusal() {
    let upstream = FakeUpstream::start(vec![app_fixture(), models_fixture()])
        .await
        .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    let Err(error) = provider
        .chat(&account, normal_request("gemini-does-not-exist"))
        .await
    else {
        panic!("expected model_not_found");
    };
    assert_eq!(error.kind, Kind::Conversation);
    assert_eq!(error.code.as_deref(), Some("model_not_found"));
    assert_eq!(error.upstream_status, Some(404));
    assert_eq!(
        upstream.requests().len(),
        2,
        "no StreamGenerate request was sent"
    );
}

#[tokio::test]
async fn tool_requests_are_bridged_into_the_prompt_and_back() {
    let reply = r#"Checking the file.
{"tool_calls":[{"name":"read_file","arguments":{"path":"/tmp/a"}}]}"#;
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner(reply, "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let mut request = normal_request("gemini-4-hydrogen");
    request.tools = Some(vec![json!({
        "type": "function",
        "function": {
            "name": "read_file",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }
    })]);
    let events = collect(provider.chat(&account, request).await.unwrap()).await;
    let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
    let calls: Vec<&ChatEvent> = events
        .iter()
        .filter(|event| matches!(event, ChatEvent::ToolCall { .. }))
        .collect();
    assert_eq!(calls.len(), 2, "one header + one arguments event");
    assert_eq!(
        events.last().unwrap(),
        &ChatEvent::Done(ob_core::FinishReason::ToolCalls)
    );
    let body = String::from_utf8(upstream.requests()[2].body.clone()).unwrap();
    assert!(
        body.contains("Tool+calling"),
        "the prompt carries gsb's tool instructions"
    );

    let mut bad = normal_request("gemini-4-hydrogen");
    bad.tools = Some(vec![json!({"function": {"name": "run"}})]);
    bad.tool_choice = Some(json!({"type": "function", "function": {"name": "other"}}));
    let Err(error) = provider.chat(&account, bad).await else {
        panic!("expected invalid_request_error");
    };
    assert_eq!(error.kind, Kind::BadRequest);
    assert_eq!(error.code.as_deref(), Some("invalid_request_error"));
}

#[tokio::test]
async fn response_format_json_object_unwraps_the_markdown_fence() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner(
                "```json\n{\"ok\":true}\n```",
                "",
                true,
                "954c0abcba24364",
                "4 Hydrogen",
            ),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let mut request = normal_request("gemini-4-hydrogen");
    request.response_format = Some(json!({"type": "json_object"}));
    let events = collect(provider.chat(&account, request).await.unwrap()).await;
    let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Delta(text) if text == "{\"ok\":true}")),
        "the fenced JSON is unwrapped before the client sees it: {events:?}"
    );

    let mut stopped = normal_request("gemini-4-hydrogen");
    stopped.stop = Some(json!(["END"]));
    let Err(error) = provider.chat(&account, stopped).await else {
        panic!("expected unsupported_input for stop");
    };
    assert_eq!(error.code.as_deref(), Some("unsupported_input"));

    let mut unsupported = normal_request("gemini-4-hydrogen");
    unsupported.response_format = Some(json!({"type": "text"}));
    let Err(error) = provider.chat(&account, unsupported).await else {
        panic!("expected unsupported_input");
    };
    assert_eq!(error.kind, Kind::Unsupported);
    assert_eq!(error.code.as_deref(), Some("unsupported_input"));
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(hex, 16).unwrap_or(b'?'));
                index += 3;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn form_value(body: &str, name: &str) -> String {
    body.split('&')
        .find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == name).then(|| percent_decode(value))
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn second_turn_reuses_the_gemini_conversation_and_sends_only_the_new_turn() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner("Hello", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
        stream_fixture(
            400_000,
            &answer_inner("Again", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();

    let mut first = normal_request("gemini-4-hydrogen");
    first.messages[0].content = json!("first turn");
    let _ = collect(provider.chat(&account, first).await.unwrap()).await;

    let mut second = normal_request("gemini-4-hydrogen");
    second.messages = vec![
        Message {
            role: Role::User,
            content: json!("first turn"),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        },
        Message {
            role: Role::Assistant,
            content: json!("Hello"),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        },
        Message {
            role: Role::User,
            content: json!("second turn"),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        },
    ];
    let events = collect(provider.chat(&account, second).await.unwrap()).await;
    let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Done(_)))
    );

    let requests = upstream.requests();
    let body = String::from_utf8(requests.last().unwrap().body.clone()).unwrap();
    let f_req = form_value(&body, "f.req");
    let wrapper: Value = serde_json::from_str(&f_req).unwrap();
    let inner: Value = serde_json::from_str(wrapper[1].as_str().unwrap()).unwrap();
    let prompt = inner[0][0].as_str().unwrap();
    assert!(prompt.contains("second turn"));
    assert!(
        !prompt.contains("first turn"),
        "the cached history is not resent: {prompt}"
    );
    assert_eq!(inner[71][0], "c_123");
    assert_eq!(inner[71][7], "ctx");
    assert!(inner[2].as_array().unwrap().len() >= 10);
}

#[tokio::test]
async fn web_search_returns_the_grounded_answer_and_sources() {
    let inner = json!([
        null,
        ["c_123", "r_456"],
        null,
        null,
        [["rc_789", ["Searched answer"], [null, [[null, null, [["https://example.com/a#:~:text=x", "Example A", "favicon", "snippet"]]]]], null, null, null, null, null, [2]]],
        {"26": "ctx", "40": "954c0abcba24364", "43": "4 Hydrogen"}
    ]);
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(300_000, &inner),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let answer = provider
        .web_search(&account, "what is new", "gemini-4-hydrogen")
        .await
        .unwrap();
    assert_eq!(answer.answer, "Searched answer");
    assert_eq!(answer.sources.len(), 1);
    assert_eq!(answer.sources[0].url, "https://example.com/a");
    assert_eq!(answer.sources[0].title, "Example A");
    let formatted = ob_gemini::grounding::format_search_result(&answer.answer, &answer.sources);
    assert!(formatted.contains("1. Example A — https://example.com/a"));
    assert!(formatted.contains("   snippet"));

    let body = String::from_utf8(upstream.requests()[2].body.clone()).unwrap();
    let f_req = form_value(&body, "f.req");
    let wrapper: Value = serde_json::from_str(&f_req).unwrap();
    let inner: Value = serde_json::from_str(wrapper[1].as_str().unwrap()).unwrap();
    assert_eq!(inner[45], 1, "a search is a temporary conversation");
}

fn image_inner(url: &str) -> Value {
    let item = json!([
        [null, null, null, [null, 1024, 768, url]],
        null,
        null,
        [null, null, null, null, null, ["a cat"], "Cat"]
    ]);
    let mut slot = vec![Value::Null; 8];
    slot[7] = json!([[item]]);
    let mut candidate = vec![Value::Null; 13];
    candidate[8] = json!([2]);
    candidate[12] = Value::Array(slot);
    json!([
        null,
        ["c_123", "r_456"],
        null,
        null,
        [candidate],
        {"26": "ctx", "40": "954c0abcba24364", "43": "4 Hydrogen"}
    ])
}

#[derive(Default)]
struct RecordingStore {
    saved: std::sync::Arc<std::sync::Mutex<Vec<(String, usize)>>>,
}

#[async_trait]
impl ob_gemini::media::MediaStore for RecordingStore {
    async fn save(
        &self,
        _kind: ob_core::provider::MediaKind,
        mime: &str,
        bytes: bytes::Bytes,
    ) -> Result<String, ob_core::ChatError> {
        self.saved
            .lock()
            .unwrap()
            .push((mime.to_string(), bytes.len()));
        Ok("media://saved".to_string())
    }
}

#[tokio::test]
async fn image_input_is_uploaded_and_referenced_in_the_inner_request() {
    let png = [
        0x89u8, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 1, 2, 3, 4,
    ];
    let encoded = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(png)
    };
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", "/upload", 200).chunk("/uploaded/image_1.png", 0),
        stream_fixture(
            300_000,
            &answer_inner("I see it", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        upload_url: format!("{}/upload", upstream.base_url()),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        header_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(5),
        no_frame_timeout: Duration::from_secs(5),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let mut request = normal_request("gemini-4-hydrogen");
    request.messages[0].content = json!([
        {"type": "text", "text": "look at this"},
        {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{encoded}")}}
    ]);
    let events = collect(provider.chat(&account, request).await.unwrap()).await;
    let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Done(_)))
    );

    let requests = upstream.requests();
    let upload = &requests[2];
    assert_eq!(upload.method, "POST");
    assert_eq!(upload.path, "/upload");
    let body = String::from_utf8(requests[3].body.clone()).unwrap();
    let f_req = form_value(&body, "f.req");
    let wrapper: Value = serde_json::from_str(&f_req).unwrap();
    let inner: Value = serde_json::from_str(wrapper[1].as_str().unwrap()).unwrap();
    assert_eq!(inner[0][3][0][1], "image_1.png");
    assert_eq!(inner[0][3][0][0][0], "/uploaded/image_1.png");
    assert!(
        inner[0][0]
            .as_str()
            .unwrap()
            .contains("[Attached image #1]")
    );
}

#[tokio::test]
async fn media_generation_downloads_bytes_and_hands_them_to_the_store() {
    let png = b"BMfake-bitmap";
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &image_inner("https://lh3.googleusercontent.com/generated=s512"),
        ),
        Fixture::new("GET", "/media/generated=s0-rp", 200)
            .header("content-type", "image/png")
            .chunk(std::str::from_utf8(png).unwrap(), 0),
    ])
    .await
    .unwrap();
    let store = std::sync::Arc::new(RecordingStore::default());
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        media_base_url: Some(format!("{}/media", upstream.base_url())),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        header_timeout: Duration::from_secs(5),
        initial_req_id: Some(100_000),
        idle_timeout: Duration::from_secs(5),
        no_frame_timeout: Duration::from_secs(5),
        video_poll_attempts: 0,
        ..Default::default()
    };
    let deps = GeminiDeps {
        media_store: Some(store.clone()),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, deps).unwrap();
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    use ob_core::provider::MediaKind;
    let maker = provider.media().expect("gemini is a MediaMaker");
    let outputs = maker
        .generate(
            &account,
            MediaKind::Image,
            "a cat",
            json!({"aspect_ratio": "16:9", "format": "png"}),
        )
        .await
        .unwrap_or_else(|error| panic!("media generation failed: {error}"));
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].mime, "image/png");
    assert_eq!(&outputs[0].bytes[..], &png[..]);
    assert_eq!(
        *store.saved.lock().unwrap(),
        vec![("image/png".to_string(), png.len())]
    );

    let requests = upstream.requests();
    let download = requests.last().unwrap();
    assert_eq!(download.path, "/media/generated=s0-rp");
    let stream_body = String::from_utf8(requests[2].body.clone()).unwrap();
    let f_req = form_value(&stream_body, "f.req");
    let wrapper: Value = serde_json::from_str(&f_req).unwrap();
    let inner: Value = serde_json::from_str(wrapper[1].as_str().unwrap()).unwrap();
    assert!(
        inner[0][0]
            .as_str()
            .unwrap()
            .contains("Generate an image (aspect ratio 16:9)")
    );
    assert_eq!(inner[45], 1);
}

struct FakeLoginSession {
    polls: std::sync::atomic::AtomicUsize,
    cookies: ob_gemini::login::BrowserCookies,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait]
impl ob_gemini::login::BrowserSession for FakeLoginSession {
    async fn poll(
        &self,
        _port: u16,
    ) -> Result<Option<ob_gemini::login::BrowserCookies>, ob_core::ChatError> {
        let poll = self.polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok((poll >= 1).then(|| self.cookies.clone()))
    }

    fn exited(&self) -> bool {
        false
    }

    async fn close(&mut self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

struct FakeLauncher {
    cookies: ob_gemini::login::BrowserCookies,
    closed: Arc<std::sync::atomic::AtomicBool>,
    profile: Arc<std::sync::Mutex<Option<std::path::PathBuf>>>,
}

#[async_trait]
impl ob_gemini::login::BrowserLauncher for FakeLauncher {
    async fn launch(
        &self,
        profile: &std::path::Path,
        _port: u16,
    ) -> Result<Box<dyn ob_gemini::login::BrowserSession>, ob_core::ChatError> {
        *self.profile.lock().unwrap() = Some(profile.to_path_buf());
        Ok(Box::new(FakeLoginSession {
            polls: std::sync::atomic::AtomicUsize::new(0),
            cookies: self.cookies.clone(),
            closed: Arc::clone(&self.closed),
        }))
    }
}

fn login_fixtures(quota_body: String) -> Vec<Fixture> {
    vec![
        app_fixture(),
        models_fixture_at(200_000),
        Fixture::new("POST", batch_path("qpEbW", 300_000), 200).chunk(quota_body.clone(), 0),
        Fixture::new("POST", batch_path("qpEbW", 400_000), 200).chunk(quota_body, 0),
    ]
}

#[tokio::test]
async fn login_with_google_returns_a_verified_credential_and_cleans_the_profile() {
    let quota_payload: Value =
        serde_json::from_str(include_str!("fixtures/quota_qpEbW.json")).unwrap();
    let upstream = FakeUpstream::start(login_fixtures(batch_body("qpEbW", &quota_payload)))
        .await
        .unwrap();
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let profile = Arc::new(std::sync::Mutex::new(None));
    let deps = GeminiDeps {
        browser: Some(Arc::new(FakeLauncher {
            cookies: ob_gemini::login::BrowserCookies {
                cookie_header: cookie(),
                user_agent: "FakeChrome/1".to_string(),
            },
            closed: Arc::clone(&closed),
            profile: Arc::clone(&profile),
        })),
        ..Default::default()
    };
    let provider = provider(upstream.base_url(), deps);
    let loginer = provider.login().expect("gemini supports login");
    let attempt = loginer
        .start(ob_core::login::LoginStart::default())
        .await
        .unwrap();
    assert_eq!(attempt.flow, ob_core::login::LoginFlow::Popup);
    assert!(
        matches!(
            loginer.start(ob_core::login::LoginStart::default()).await,
            Err(ref error) if error.code.as_deref() == Some("login_busy")
        ),
        "a second login while one is pending is busy"
    );
    let mut done = None;
    for _ in 0..60 {
        match loginer.poll(&attempt.id).await {
            ob_core::login::LoginState::Pending => {
                tokio::time::sleep(Duration::from_millis(50)).await
            }
            state => {
                done = Some(state);
                break;
            }
        }
    }
    let ob_core::login::LoginState::Done(credential) = done.expect("login finished") else {
        panic!("expected a completed login");
    };
    assert_eq!(credential.identity, "owner@example.test");
    assert!(closed.load(std::sync::atomic::Ordering::SeqCst));
    let path = profile.lock().unwrap().clone().expect("profile recorded");
    assert!(!path.exists(), "the temporary Chrome profile is removed");
}

#[tokio::test]
async fn login_verify_runs_bootstrap_models_and_quota_before_saving() {
    let quota_payload: Value =
        serde_json::from_str(include_str!("fixtures/quota_qpEbW.json")).unwrap();
    let upstream = FakeUpstream::start(login_fixtures(batch_body("qpEbW", &quota_payload)))
        .await
        .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let credential = ob_core::login::NewCredential {
        identity: "owner@example.test".to_string(),
        secret: Secret::new(cookie().into_bytes()),
        meta: json!({"email": "owner@example.test"}),
    };
    provider
        .login()
        .unwrap()
        .verify(&credential, None)
        .await
        .unwrap();
    assert!(!upstream.requests().is_empty());
}

#[tokio::test]
async fn missing_core_cookies_are_auth_without_network() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account("SID=only".to_string());
    let Err(error) = provider
        .chat(&account, normal_request("gemini-4-hydrogen"))
        .await
    else {
        panic!("expected a pre-stream auth error");
    };
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("missing_core_cookies"));
    assert!(upstream.requests().is_empty());
}

#[tokio::test]
async fn stream_watchdog_fails_a_keepalive_only_turn() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", stream_path(300_000), 200)
            .chunk(r#"[["wrb.fr",null,null,null,null,[3]]]"#, 0)
            .stall(),
    ])
    .await
    .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        no_frame_timeout: Duration::from_millis(200),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let events = collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    match events.into_iter().next().unwrap() {
        Err(error) => {
            assert_eq!(error.kind, Kind::Upstream);
            assert_eq!(error.code.as_deref(), Some("upstream_stalled"));
        }
        other => panic!("expected stalled error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_raw_cookie_header_is_accepted_and_sent_canonically() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner("Hi", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let shuffled = "OSID=o; SAPISID=s; SID=si; __Secure-1PSID=p; unknown=x";
    let account = account(shuffled.to_string());
    provider.models(&account).await.unwrap();
    let _ = collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    let stream = upstream
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path.starts_with(STREAM_PATH))
        .unwrap();
    assert_eq!(
        stream.headers.get("cookie").unwrap(),
        "SID=si; SAPISID=s; OSID=o; __Secure-1PSID=p"
    );
}

#[tokio::test]
async fn expired_catalog_cache_refreshes_on_next_chat() {
    let mut refreshed_payload = models_payload();
    refreshed_payload.as_array_mut().unwrap()[16] = json!([22]);
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture_at(200_000),
        Fixture::new("POST", batch_path("otAQ7b", 300_000), 200)
            .chunk(batch_body("otAQ7b", &refreshed_payload), 0),
        stream_fixture(
            400_000,
            &answer_inner("Hi", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        catalog_ttl: Duration::from_millis(15),
        header_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(5),
        no_frame_timeout: Duration::from_secs(5),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    let _ = collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    let stream = upstream
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path.starts_with(STREAM_PATH))
        .unwrap();
    let model_hdr: Value =
        serde_json::from_str(stream.headers.get("x-goog-ext-525001261-jspb").unwrap()).unwrap();
    assert_eq!(
        model_hdr.as_array().unwrap().len(),
        18,
        "refreshed catalog with tierFlag 22 sends the 18-slot field-13 capacity header"
    );
    assert_eq!(model_hdr[12], 2);
}

/// Spec `key-model-access.md` §7: the dashboard's `default_effort` replaces the advertised
/// medium when the client sends no effort. Owner question 2026-12-10: "default effortnya kita
/// bisa atur dimana?" (it was fixed at medium).
#[tokio::test]
async fn the_default_effort_setting_sets_the_thinking_level_without_a_client_effort() {
    let mut payload = models_payload();
    payload.as_array_mut().unwrap()[17] = json!([115]);
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        Fixture::new("POST", batch_path("otAQ7b", 200_000), 200)
            .chunk(batch_body("otAQ7b", &payload), 0),
        stream_fixture(
            300_000,
            &answer_inner("pong", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    provider.apply_settings(&json!({"default_effort": "high"}));
    let account = account(cookie());
    let _ = collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    let stream = upstream
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path.starts_with(STREAM_PATH))
        .unwrap();
    let model_hdr: Value =
        serde_json::from_str(stream.headers.get("x-goog-ext-525001261-jspb").unwrap()).unwrap();
    let slots = model_hdr.as_array().unwrap();
    assert_eq!(slots[slots.len() - 2], 2, "high = 2: {model_hdr}");
}

#[tokio::test]
async fn stream_generate_request_matches_gsb_wire_format_field_by_field() {
    let mut payload = models_payload();
    payload.as_array_mut().unwrap()[17] = json!([115]); // Plus -> capacity 4, field 12
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        Fixture::new("POST", batch_path("otAQ7b", 200_000), 200)
            .chunk(batch_body("otAQ7b", &payload), 0),
        stream_fixture(
            300_000,
            &answer_inner("pong", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    let mut req = normal_request("gsb/gemini-4-hydrogen@think=high");
    req.messages[0].content = json!("ping");
    let _ = collect(provider.chat(&account, req).await.unwrap()).await;

    let requests = upstream.requests();
    assert_eq!(requests.len(), 3);

    // 1. Bootstrap GET /app
    let app = &requests[0];
    assert_eq!(app.method, "GET");
    assert_eq!(app.path, "/app");
    assert_eq!(app.headers.get("sec-fetch-mode").unwrap(), "navigate");
    assert_eq!(app.headers.get("sec-fetch-dest").unwrap(), "document");
    assert_eq!(app.headers.get("priority").unwrap(), "u=0, i");

    // 2. Catalog POST batchexecute (sorted query, _reqid=200000, SAPISIDHASH, priority)
    let batch = &requests[1];
    assert_eq!(
        batch.path,
        format!(
            "{BATCH_PATH}?_reqid=200000&bl=build&f.sid=fs&hl=en&rpcids=otAQ7b&rt=c&source-path=%2Fapp"
        )
    );
    assert_eq!(batch.headers.get("priority").unwrap(), "u=1, i");
    assert!(
        batch
            .headers
            .get("authorization")
            .unwrap()
            .starts_with("SAPISIDHASH ")
    );

    // 3. StreamGenerate POST (sorted query, _reqid=300000, exact gsb headers + 81-slot inner)
    let stream = &requests[2];
    assert_eq!(
        stream.path,
        format!("{STREAM_PATH}?_reqid=300000&bl=build&f.sid=fs&hl=en")
    );
    for (name, expected) in [
        (
            "content-type",
            "application/x-www-form-urlencoded;charset=utf-8",
        ),
        ("x-same-domain", "1"),
        ("x-goog-ext-73010989-jspb", "[0]"),
        ("x-goog-ext-73010990-jspb", "[0,0,0]"),
        ("user-agent", ob_gemini::client::USER_AGENT),
        ("sec-ch-ua", ob_gemini::client::SEC_CH_UA),
        ("sec-ch-ua-mobile", "?0"),
        (
            "sec-ch-ua-full-version-list",
            ob_gemini::client::SEC_CH_UA_FULL_VERSION_LIST,
        ),
        ("sec-ch-ua-arch", ob_gemini::client::SEC_CH_UA_ARCH),
        (
            "sec-ch-ua-platform-version",
            ob_gemini::client::SEC_CH_UA_PLATFORM_VERSION,
        ),
        ("sec-ch-ua-model", "\"\""),
        ("sec-ch-ua-bitness", ob_gemini::client::SEC_CH_UA_BITNESS),
        ("sec-ch-ua-wow64", "?0"),
        ("sec-ch-ua-platform", ob_gemini::client::SEC_CH_UA_PLATFORM),
        ("accept", "*/*"),
        ("sec-fetch-site", "same-origin"),
        ("sec-fetch-mode", "cors"),
        ("sec-fetch-dest", "empty"),
        ("accept-language", ob_gemini::client::ACCEPT_LANGUAGE_VALUE),
        ("priority", "u=1, i"),
    ] {
        assert_eq!(
            stream.headers.get(name).map(String::as_str),
            Some(expected),
            "header {name}"
        );
    }
    assert!(!stream.headers.contains_key("authorization"));
    assert_eq!(stream.headers.get("cookie").unwrap(), &cookie());

    // Exact model header JSPB: capacity=4 (from capFlag 115), model_number=4, think=2 (high), fsid="fs"
    let model_hdr: Value =
        serde_json::from_str(stream.headers.get("x-goog-ext-525001261-jspb").unwrap()).unwrap();
    assert_eq!(
        model_hdr,
        json!([
            1,
            null,
            null,
            null,
            "954c0abcba24364",
            null,
            null,
            0,
            [4, 5, 6, 8],
            null,
            null,
            4,
            null,
            null,
            4,
            2,
            "fs"
        ])
    );

    // Exact UUID header JSPB matches inner[59]
    let uuid_hdr: Value =
        serde_json::from_str(stream.headers.get("x-goog-ext-525005358-jspb").unwrap()).unwrap();
    let uuid = uuid_hdr[0].as_str().unwrap();
    assert_eq!(uuid_hdr[1], 1);
    assert_eq!(uuid, uuid.to_ascii_uppercase());

    // Exact form body: at + f.req with all 81 inner slots matching gsb BuildInnerRequest
    let raw_body = String::from_utf8(stream.body.clone()).unwrap();
    assert!(raw_body.starts_with("at=tok_at&f.req="));
    assert_eq!(form_value(&raw_body, "at"), "tok_at");
    let wrapper: Value = serde_json::from_str(&form_value(&raw_body, "f.req")).unwrap();
    assert_eq!(wrapper.as_array().unwrap().len(), 2);
    assert!(wrapper[0].is_null());
    let inner: Value = serde_json::from_str(wrapper[1].as_str().unwrap()).unwrap();
    let slots = inner.as_array().unwrap();
    assert_eq!(slots.len(), 81);
    let mut expected_slots = vec![Value::Null; 81];
    expected_slots[0] = json!(["ping", 0, null, null, null, null, 0]);
    expected_slots[1] = json!(["en"]);
    expected_slots[2] = json!(["", "", "", null, null, null, null, null, null, ""]);
    expected_slots[6] = json!([1]);
    expected_slots[7] = json!(1);
    expected_slots[10] = json!(1);
    expected_slots[11] = json!(0);
    expected_slots[17] = json!([[0]]);
    expected_slots[18] = json!(0);
    expected_slots[27] = json!(1);
    expected_slots[30] = json!([4]);
    expected_slots[41] = json!([1]);
    expected_slots[53] = json!(0);
    expected_slots[59] = json!(uuid);
    expected_slots[61] = json!([]);
    expected_slots[67] = json!(1);
    expected_slots[68] = json!(1);
    expected_slots[79] = json!(4);
    expected_slots[80] = json!(2);
    assert_eq!(slots, &expected_slots);
}

#[tokio::test]
async fn bootstrap_rotates_once_when_app_has_no_at_token() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/app", 401).chunk("expired", 0),
        Fixture::new("POST", "/RotateCookies", 200)
            .header("set-cookie", "__Secure-1PSIDTS=rotated-new"),
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner("Hello", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let events = collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Done(_)))
    );
    assert_eq!(rotations(&upstream), 1, "bootstrap did not rotate once");
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.method == "GET" && request.path == "/app")
            .count(),
        2,
        "bootstrap did not retry /app after the rotation"
    );
}

#[tokio::test]
async fn stream_auth_clears_the_cached_at_so_the_next_turn_rebootstraps() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        Fixture::new("POST", stream_path(300_000), 200).chunk(r#"[["er",1016,null,null]]"#, 0),
        app_fixture(),
        stream_fixture(
            400_000,
            &answer_inner("back", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let first = collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        matches!(first.into_iter().next().unwrap(), Err(error) if error.kind == Kind::Auth),
        "the first turn must surface the expired account"
    );

    let second = collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    let events: Vec<ChatEvent> = second.into_iter().map(Result::unwrap).collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Done(_)))
    );
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.method == "GET" && request.path == "/app")
            .count(),
        2,
        "a cached at token survived the 1016 and skipped the re-bootstrap"
    );
}

#[tokio::test]
async fn image_upload_uses_the_push_id_and_pctx_advertised_by_app() {
    let png = [
        0x89u8, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 1, 2, 3, 4,
    ];
    let encoded = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(png)
    };
    let app_html =
        format!("{APP_HTML}\n{{\"qKIAYe\":\"feeds/abc123def\",\"Ylro7b\":\"pctx-token-1\"}}");
    let put_upstream = FakeUpstream::start(vec![
        Fixture::new("POST", "/upload/put", 200)
            .request_header("push-id", "feeds/abc123def")
            .request_header("x-client-pctx", "pctx-token-1")
            .chunk("/uploaded/from_resumable.png", 0),
    ])
    .await
    .unwrap();
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", "/app", 200).chunk(app_html, 0),
        models_fixture(),
        Fixture::new("POST", "/upload", 500).chunk("nope", 0),
        Fixture::new("POST", "/upload/resumable", 200)
            .request_header("push-id", "feeds/abc123def")
            .request_header("x-client-pctx", "pctx-token-1")
            .header(
                "x-goog-upload-url",
                format!("{}/upload/put", put_upstream.base_url()),
            )
            .chunk("", 0),
        stream_fixture(
            300_000,
            &answer_inner("I see it", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
    ])
    .await
    .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        upload_url: format!("{}/upload", upstream.base_url()),
        upload_resumable_url: format!("{}/upload/resumable", upstream.base_url()),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        header_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(5),
        no_frame_timeout: Duration::from_secs(5),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    let mut request = normal_request("gemini-4-hydrogen");
    request.messages[0].content = json!([
        {"type": "text", "text": "look at this"},
        {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{encoded}")}}
    ]);
    let events = collect(provider.chat(&account, request).await.unwrap()).await;
    let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Done(_)))
    );

    let requests = upstream.requests();
    let stream = requests
        .iter()
        .find(|request| request.path.starts_with(STREAM_PATH))
        .unwrap();
    let body = String::from_utf8(stream.body.clone()).unwrap();
    let wrapper: Value = serde_json::from_str(&form_value(&body, "f.req")).unwrap();
    let inner: Value = serde_json::from_str(wrapper[1].as_str().unwrap()).unwrap();
    assert_eq!(inner[0][3][0][0][0], "/uploaded/from_resumable.png");
}

#[tokio::test]
async fn video_poll_posts_the_cid_source_path_and_downloads_the_video() {
    let mut slot = vec![Value::Null; 60];
    slot[59] = json!([
        null,
        null,
        "poll.mp4",
        null,
        null,
        null,
        null,
        [
            "https://lh3.googleusercontent.com/t=s512",
            "https://contribution.usercontent.google.com/download/poll.mp4"
        ],
        null,
        null,
        null,
        "video/mp4"
    ]);
    let mut candidate = vec![Value::Null; 13];
    candidate[8] = json!([2]);
    candidate[12] = Value::Array(slot);
    let poll_payload = json!([[[["c_1", "r_1"], null, null, [[candidate]]]]]);
    let poll_path = format!(
        "{BATCH_PATH}?_reqid=400000&bl=build&f.sid=fs&hl=en&rpcids=hNvQHb&rt=c&source-path=%2Fapp%2F123"
    );
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(
            300_000,
            &answer_inner("generating", "", true, "954c0abcba24364", "4 Hydrogen"),
        ),
        Fixture::new("POST", &poll_path, 200).chunk(batch_body("hNvQHb", &poll_payload), 0),
        Fixture::new("GET", "/media/download/poll.mp4", 200)
            .header("content-type", "video/mp4")
            .chunk("mp4-bytes", 0),
    ])
    .await
    .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        media_base_url: Some(format!("{}/media", upstream.base_url())),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        header_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(5),
        no_frame_timeout: Duration::from_secs(5),
        initial_req_id: Some(100_000),
        video_poll_attempts: 2,
        video_poll_interval: Duration::from_millis(1),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let account = account(cookie());
    provider.models(&account).await.unwrap();
    use ob_core::provider::MediaKind;
    let maker = provider.media().expect("gemini is a MediaMaker");
    let outputs = maker
        .generate(
            &account,
            MediaKind::Video,
            "a cat",
            json!({"aspect_ratio": "16:9"}),
        )
        .await
        .unwrap_or_else(|error| panic!("video generation failed: {error}"));
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].mime, "video/mp4");
    assert_eq!(&outputs[0].bytes[..], b"mp4-bytes");
    assert!(
        upstream
            .requests()
            .iter()
            .any(|request| request.path == poll_path),
        "asynchronous video poll did not send /app/<cid without c_>"
    );
}

/// The catalog fixture without its "Lite" entry: an account on a tier that lacks the model.
fn models_fixture_without_lite_at(req_id: i64) -> Fixture {
    let mut payload = models_payload();
    payload[15]
        .as_array_mut()
        .unwrap()
        .retain(|entry| entry[1] != "Lite");
    Fixture::new("POST", batch_path("otAQ7b", req_id), 200).chunk(batch_body("otAQ7b", &payload), 0)
}

/// v0.1.21 (spec feature 6): an account whose known catalog lacks a model that a sibling's
/// catalog has is not a candidate for it. Before, a request for that model queued behind the
/// account's other traffic (up to the 30 s queue wait) only to be refused as a catalog miss,
/// and with the siblings cooling it then answered 429 `account_cooling` (bbserver: 22.7 s
/// average). A model no account's catalog has, or an account whose catalog is not known yet,
/// stays a candidate so the upstream answer (404 `model_not_found`) is unchanged.
#[tokio::test]
async fn an_account_whose_catalog_lacks_a_siblings_model_does_not_support_it() {
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        models_fixture_without_lite_at(200_000),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), GeminiDeps::default());
    let full = account_with("acct-full", cookie_for("full"));
    let lacking = account_with("acct-lacking", cookie_for("lacking"));
    let unknown = account_with("acct-unknown", cookie_for("unknown"));
    let lite = |account: &Account| provider.account_supports_model(account, "gemini-lite");
    assert!(
        lite(&full) && lite(&lacking),
        "nothing is known before a catalog"
    );

    let full_models = provider.models(&full).await.unwrap();
    let lacking_models = provider.models(&lacking).await.unwrap();
    assert!(full_models.len() > lacking_models.len());

    assert!(lite(&full));
    assert!(
        !lite(&lacking),
        "the sibling has Lite, this account does not"
    );
    assert!(lite(&unknown), "no catalog yet: still a candidate");
    assert!(provider.account_supports_model(&lacking, "gemini-lite@think=low") == lite(&lacking));
    assert!(provider.account_supports_model(&lacking, "gemini-4-hydrogen"));
    // No account has it: the upstream keeps answering 404 model_not_found.
    assert!(provider.account_supports_model(&lacking, "gemini-does-not-exist"));
    assert!(provider.account_supports_model(&lacking, ""));
}

/// Records every credential save. `delay` makes each save slow; saves numbered from
/// `fail_from` (0-based) fail, the way the live store answered NotFound for `pending`.
#[derive(Default)]
struct RecordingSink {
    saves: std::sync::Mutex<Vec<(String, String)>>,
    attempts: std::sync::atomic::AtomicUsize,
    delay: Duration,
    fail_from: Option<usize>,
}

#[async_trait]
impl CredentialSink for RecordingSink {
    async fn save(
        &self,
        account: &AccountId,
        secret: Secret,
        _meta_patch: Option<Value>,
    ) -> Result<(), ob_core::ChatError> {
        let attempt = self
            .attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        if self.fail_from.is_some_and(|from| attempt >= from) {
            return Err(ob_core::ChatError::new(Kind::Upstream, "store unavailable"));
        }
        self.saves.lock().unwrap().push((
            account.0.clone(),
            String::from_utf8(secret.expose().to_vec()).unwrap(),
        ));
        Ok(())
    }
}

impl RecordingSink {
    fn saves(&self) -> Vec<(String, String)> {
        self.saves.lock().unwrap().clone()
    }

    /// Waits for `count` successful saves; a background saver finishes on its own time.
    async fn wait_for(&self, count: usize) -> Vec<(String, String)> {
        for _ in 0..300 {
            if self.saves.lock().unwrap().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.saves()
    }
}

#[derive(Default)]
struct RecordingEvents {
    kinds: std::sync::Mutex<Vec<String>>,
}

impl ob_core::EventSink for RecordingEvents {
    fn emit(&self, event: ob_core::Event) {
        self.kinds.lock().unwrap().push(event.kind);
    }
}

impl RecordingEvents {
    fn kinds(&self) -> Vec<String> {
        self.kinds.lock().unwrap().clone()
    }
}

fn cookies_sent_to(upstream: &FakeUpstream, needle: &str) -> Vec<String> {
    upstream
        .requests()
        .iter()
        .filter(|request| request.path.contains(needle))
        .map(|request| request.headers.get("cookie").cloned().unwrap_or_default())
        .collect()
}

/// Live bbserver: 14 `credential.save_failed` "rotated gemini cookies could not be saved", all
/// for `account_id = 'pending'`, and the store then kept the pasted jar whose
/// `__Secure-1PSIDTS` `/app` had already rotated. A verify account must save nothing, hand the
/// rotated jar back through `verified_secret`, and leave no state that counts as a sibling.
#[tokio::test]
async fn verify_keeps_the_rotated_jar_and_saves_nothing_for_pending() {
    let sink = Arc::new(RecordingSink::default());
    let events = Arc::new(RecordingEvents::default());
    let upstream = FakeUpstream::start(vec![
        app_fixture().header(
            "set-cookie",
            "__Secure-1PSIDTS=rotated-at-app; Path=/; Secure",
        ),
        models_fixture(),
        models_fixture_without_lite_at(200_000),
    ])
    .await
    .unwrap();
    let provider = provider(
        upstream.base_url(),
        GeminiDeps {
            sink: Some(sink.clone()),
            events: Some(events.clone()),
            ..Default::default()
        },
    );
    let pending = account_with("pending-7f3c", cookie());
    provider.models(&pending).await.expect("verify");
    let lacking = account_with("acct-lacking", cookie_for("lacking"));
    provider.models(&lacking).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let verified = provider
        .verified_secret(&pending)
        .expect("the provider hands back its jar");
    let verified = verified.expose_str().unwrap().to_string();
    assert!(
        verified.contains("__Secure-1PSIDTS=rotated-at-app"),
        "the rotated jar is what gets stored"
    );
    let saved_ids: Vec<String> = sink.saves().into_iter().map(|(id, _)| id).collect();
    assert!(
        saved_ids.iter().all(|id| !id.starts_with("pending")),
        "a verify account is never saved: {saved_ids:?}"
    );
    assert!(
        events
            .kinds()
            .iter()
            .all(|kind| kind != "credential.save_failed"),
        "{:?}",
        events.kinds()
    );
    assert!(
        provider.account_supports_model(&lacking, "gemini-lite"),
        "the dropped verify state is no sibling catalog"
    );
}

/// Live bbserver: `AccountState::sync` compared the router's secret with the one `sync` itself
/// last set, so after a saved rotation every router rebuild replaced the live jar with the
/// store copy and dropped tokens and catalog; when a later save failed, the stale store copy
/// replaced the newer live jar. A rebuild must keep the live jar, tokens and catalog.
#[tokio::test]
async fn a_router_rebuild_keeps_the_live_jar_tokens_and_catalog() {
    let answer: Value =
        serde_json::from_str(include_str!("fixtures/stream_answer_inner.json")).unwrap();
    // The first save (the `/app` rotation) lands; every later one fails.
    let sink = Arc::new(RecordingSink {
        fail_from: Some(1),
        ..Default::default()
    });
    let upstream = FakeUpstream::start(vec![
        app_fixture().header("set-cookie", "__Secure-1PSIDTS=v1; Path=/; Secure"),
        models_fixture(),
        stream_fixture(300_000, &answer).header("set-cookie", "__Secure-1PSIDTS=v2; Path=/"),
        stream_fixture(400_000, &answer),
    ])
    .await
    .unwrap();
    let provider = provider(
        upstream.base_url(),
        GeminiDeps {
            sink: Some(sink.clone()),
            ..Default::default()
        },
    );
    let original = account(cookie());
    provider.models(&original).await.unwrap();
    let saves = sink.wait_for(1).await;
    assert_eq!(saves.len(), 1);
    assert!(saves[0].1.contains("__Secure-1PSIDTS=v1"));

    // The router rebuilt from the store: the account now carries the saved v1 jar.
    let rebuilt = account(saves[0].1.clone());
    collect(
        provider
            .chat(&rebuilt, normal_request("gemini-4-hydrogen"))
            .await
            .expect("first chat"),
    )
    .await;
    // The v2 save failed, so another rebuild still hands the provider the v1 jar.
    tokio::time::sleep(Duration::from_millis(50)).await;
    collect(
        provider
            .chat(&rebuilt, normal_request("gemini-4-hydrogen"))
            .await
            .expect("second chat"),
    )
    .await;

    assert_eq!(count_requests(&upstream, "/app"), 1, "tokens were kept");
    assert_eq!(
        count_requests(&upstream, "rpcids=otAQ7b"),
        1,
        "the catalog was kept"
    );
    let sent = cookies_sent_to(&upstream, "StreamGenerate");
    assert_eq!(sent.len(), 2);
    assert!(
        sent[1].contains("__Secure-1PSIDTS=v2"),
        "the live jar outlives a stale store copy"
    );
}

/// The bootstrap copied the whole jar, awaited `/app`, then wrote the copy back: a rotation
/// that landed meanwhile was lost (last writer wins). Only `/app`'s own changes may apply.
#[tokio::test]
async fn a_rotation_during_bootstrap_is_not_overwritten() {
    let answer: Value =
        serde_json::from_str(include_str!("fixtures/stream_answer_inner.json")).unwrap();
    let upstream = FakeUpstream::start(vec![
        app_fixture()
            .header("set-cookie", "SIDCC=from-app; Path=/")
            .header_delay(300),
        models_fixture(),
        Fixture::new("POST", "/RotateCookies", 200)
            .header("set-cookie", "__Secure-1PSIDTS=from-rotation"),
        stream_fixture(300_000, &answer),
    ])
    .await
    .unwrap();
    let provider = provider(
        upstream.base_url(),
        GeminiDeps {
            sink: Some(Arc::new(RecordingSink::default())),
            ..Default::default()
        },
    );
    let account = account(cookie());
    let bootstrap = {
        let provider = provider.clone();
        let account = account.clone();
        tokio::spawn(async move { provider.models(&account).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    provider.rotate_account(&account).await.expect("rotate");
    bootstrap.await.unwrap().expect("bootstrap");

    collect(
        provider
            .chat(&account, normal_request("gemini-4-hydrogen"))
            .await
            .unwrap(),
    )
    .await;
    let sent = cookies_sent_to(&upstream, "StreamGenerate");
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].contains("__Secure-1PSIDTS=from-rotation"),
        "the rotation survives the bootstrap"
    );
    assert!(
        sent[0].contains("SIDCC=from-app"),
        "the bootstrap's own change applies"
    );
}

/// The request path awaited the credential save after StreamGenerate's headers and before it
/// returned the stream, so a slow store delayed every turn that renewed a cookie.
#[tokio::test]
async fn a_slow_credential_save_does_not_delay_the_stream() {
    let answer: Value =
        serde_json::from_str(include_str!("fixtures/stream_answer_inner.json")).unwrap();
    let sink = Arc::new(RecordingSink {
        delay: Duration::from_millis(1500),
        ..Default::default()
    });
    let upstream = FakeUpstream::start(vec![
        app_fixture(),
        models_fixture(),
        stream_fixture(300_000, &answer).header("set-cookie", "__Secure-1PSIDTS=renewed; Path=/"),
    ])
    .await
    .unwrap();
    let provider = provider(
        upstream.base_url(),
        GeminiDeps {
            sink: Some(sink.clone()),
            ..Default::default()
        },
    );
    let account = account(cookie());
    provider.models(&account).await.unwrap();

    let started = std::time::Instant::now();
    let stream = provider
        .chat(&account, normal_request("gemini-4-hydrogen"))
        .await
        .unwrap();
    let elapsed = started.elapsed();
    collect(stream).await;
    assert!(
        elapsed < Duration::from_millis(1000),
        "the stream waited {elapsed:?} for the save"
    );
    let saves = sink.wait_for(1).await;
    assert_eq!(saves.len(), 1, "the renewed jar is still saved");
    assert!(saves[0].1.contains("__Secure-1PSIDTS=renewed"));
}

/// Live `prepared_ms` p95 568 ms: the warm job refreshed only entries already expired, and
/// only for accounts that already had state, so the first request after expiry or after a
/// restart paid `/app` and the catalog inline. It now renews ahead (age past TTL minus two
/// ticks) and warms every routed account, without ever sending a turn.
#[tokio::test]
async fn the_warm_job_renews_tokens_before_expiry() {
    let upstream = FakeUpstream::start(vec![app_fixture(), models_fixture_at(200_000)])
        .await
        .unwrap();
    let config = GeminiConfig {
        base_url: upstream.base_url().to_string(),
        rotate_post_url: format!("{}/RotateCookies", upstream.base_url()),
        rotate_page_url: format!("{}/RotateCookiesPage", upstream.base_url()),
        bootstrap_ttl: Duration::from_millis(400),
        warm_every: Duration::from_millis(100),
        initial_req_id: Some(100_000),
        ..Default::default()
    };
    let provider = GeminiProvider::new(config, GeminiDeps::default()).unwrap();
    let used = account_with("acct-used", cookie_for("used"));
    let fresh_restart = account_with("acct-restart", cookie_for("restart"));
    provider.models(&used).await.unwrap();
    provider.retain_accounts(&[used.clone(), fresh_restart.clone()]);
    // Still valid for a chat (250 ms < 400 ms), but inside the two-tick lead (> 200 ms).
    tokio::time::sleep(Duration::from_millis(250)).await;

    provider
        .jobs()
        .into_iter()
        .find(|spec| spec.name == "gemini_warm")
        .unwrap()
        .job
        .run()
        .await
        .unwrap();

    let app_cookies = cookies_sent_to(&upstream, "/app");
    assert_eq!(
        app_cookies
            .iter()
            .filter(|cookie| cookie.contains("v-used-"))
            .count(),
        2,
        "the used account's token is renewed before it expires"
    );
    assert_eq!(
        app_cookies
            .iter()
            .filter(|cookie| cookie.contains("v-restart-"))
            .count(),
        1,
        "an account with no state yet is warmed too"
    );
    assert_eq!(
        cookies_sent_to(&upstream, "rpcids=otAQ7b")
            .iter()
            .filter(|cookie| cookie.contains("v-restart-"))
            .count(),
        1,
        "its catalog is warmed as well"
    );
    assert_eq!(count_requests(&upstream, "StreamGenerate"), 0);
}
