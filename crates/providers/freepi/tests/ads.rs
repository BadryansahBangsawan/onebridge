#![allow(clippy::unwrap_used)]
//! The reactive ad flow: `403 ads_required` and `409 model_at_capacity` (PRD §5.6.1).

mod common;

use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use common::*;
use ob_core::testkit::{FakeUpstream, Fixture};
use ob_core::{Kind, Provider};
use serde_json::json;

/// One recording server for the Gravity pixel, so "follow imp_url" is proven without
/// touching a real host.
async fn pixel_upstream() -> FakeUpstream {
    FakeUpstream::start(vec![json_fixture("GET", "/pixel", 200, "ok")])
        .await
        .unwrap()
}

fn ads_body(pixel: &FakeUpstream) -> String {
    let mut ad = fixture_json("ads-next.json");
    ad["imp_url"] = json!(format!("{}/pixel", pixel.base_url()));
    ad.to_string()
}

fn ads_needed(model: &str) -> Fixture {
    chat_error(
        model,
        403,
        r#"{"code":"ads_required","message":"Ads aren't showing for this account."}"#,
    )
}

fn ad_chain(pixel: &FakeUpstream) -> Vec<Fixture> {
    vec![
        json_fixture("GET", "/ads/next?slot=banner", 200, &ads_body(pixel))
            .request_header("x-ad-trigger", "user_message"),
        json_fixture("POST", "/ads/impression", 200, r#"{"ok":true}"#),
    ]
}

fn ad_config(config: &mut ob_freepi::FreepiConfig) {
    config.identity.timezone = "Asia/Jayapura".to_string();
    config.pixel_hosts = vec!["127.0.0.1".to_string()];
}

#[tokio::test]
async fn ads_required_reports_an_impression_and_retries_once() {
    let pixel = pixel_upstream().await;
    let mut fixtures = vec![ads_needed("ad-model")];
    fixtures.extend(ad_chain(&pixel));
    fixtures.push(chat_stream("ad-model"));
    let upstream = FakeUpstream::start(fixtures).await.unwrap();
    let sink = Arc::new(TestSink::new());
    let freepi = provider(upstream.base_url(), Arc::clone(&sink), ad_config);
    let acc = account("acc-ad", "ad-token", json!({"session_id": "session-ad"}));

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("ad-model", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(finishes(&events));

    let requests = upstream.requests();
    let paths: Vec<&str> = requests
        .iter()
        .map(|request| request.path.as_str())
        .collect();
    let ad_at = paths
        .iter()
        .position(|path| *path == "/ads/next?slot=banner")
        .unwrap();
    let impression_at = paths
        .iter()
        .position(|path| *path == "/ads/impression")
        .unwrap();
    let retry_at = paths
        .iter()
        .rposition(|path| *path == "/v1/chat/completions")
        .unwrap();
    assert!(ad_at < impression_at && impression_at < retry_at);
    assert_eq!(
        paths
            .iter()
            .filter(|path| **path == "/v1/chat/completions")
            .count(),
        2
    );
    assert_eq!(
        pixel
            .requests()
            .iter()
            .filter(|request| request.path == "/pixel")
            .count(),
        1,
        "the Gravity pixel was followed before the impression"
    );

    let ad_request = &requests[ad_at];
    assert_eq!(ad_request.headers["x-session-id"], "session-ad");
    assert_eq!(ad_request.headers["x-client-os"], "darwin");
    assert_eq!(ad_request.headers["x-client-arch"], "arm64");
    assert_eq!(ad_request.headers["x-client-timezone"], "Asia/Jayapura");
    assert!(!ad_request.headers["x-turn-id"].is_empty());
    assert_eq!(
        ad_request.headers["x-turn-id"], requests[0].headers["x-turn-id"],
        "the reactive ad shares the failed attempt's turn id"
    );
    let context = URL_SAFE_NO_PAD
        .decode(ad_request.headers["x-ad-context"].as_bytes())
        .unwrap();
    let context: serde_json::Value = serde_json::from_slice(&context).unwrap();
    assert_eq!(context["user"], "hi");
    assert_eq!(context["assistant"], "older reply");

    let impression = &requests[impression_at];
    let body: serde_json::Value = serde_json::from_slice(&impression.body).unwrap();
    assert_eq!(body["ad_id"], "ad_01J9Q2M4X8");
    assert_eq!(body["click_token"], "ct_01J9Q2M4X8Z7Y6");
    assert_eq!(body["imp_fired"], true);

    assert!(
        sink.patches()
            .iter()
            .any(|patch| patch.get("last_ad_reported_at").is_some()),
        "a successful impression is persisted"
    );
}

#[tokio::test]
async fn a_successful_impression_is_throttled_for_ten_seconds() {
    let pixel = pixel_upstream().await;
    let mut fixtures = vec![
        ads_needed("throttle-1"),
        chat_stream("throttle-1"),
        ads_needed("throttle-2"),
        chat_stream("throttle-2"),
    ];
    fixtures.extend(ad_chain(&pixel));
    let upstream = FakeUpstream::start(fixtures).await.unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), ad_config);
    let acc = account("acc-throttle", "t", json!({"session_id": "s"}));

    ok_events(
        collect(
            freepi
                .chat(&acc, request("throttle-1", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    ok_events(
        collect(
            freepi
                .chat(&acc, request("throttle-2", true, false))
                .await
                .unwrap(),
        )
        .await,
    );

    let requests = upstream.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/ads/next?slot=banner")
            .count(),
        1,
        "the second 403 is inside the ten-second throttle"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/ads/impression")
            .count(),
        1
    );
}

#[tokio::test]
async fn last_ad_reported_at_is_only_written_on_2xx() {
    let pixel = pixel_upstream().await;
    let mut fixtures = vec![
        ads_needed("fail-ad-1"),
        chat_stream("fail-ad-1"),
        ads_needed("fail-ad-2"),
        chat_stream("fail-ad-2"),
    ];
    for _ in 0..2 {
        fixtures.push(
            json_fixture("GET", "/ads/next?slot=banner", 200, &ads_body(&pixel))
                .request_header("x-ad-trigger", "user_message"),
        );
        fixtures.push(json_fixture(
            "POST",
            "/ads/impression",
            500,
            r#"{"code":"upstream_error","message":"nope"}"#,
        ));
    }
    let upstream = FakeUpstream::start(fixtures).await.unwrap();
    let sink = Arc::new(TestSink::new());
    let freepi = provider(upstream.base_url(), Arc::clone(&sink), ad_config);
    let acc = account("acc-fail-ad", "t", json!({"session_id": "s"}));

    ok_events(
        collect(
            freepi
                .chat(&acc, request("fail-ad-1", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    ok_events(
        collect(
            freepi
                .chat(&acc, request("fail-ad-2", true, false))
                .await
                .unwrap(),
        )
        .await,
    );

    assert!(
        !sink
            .patches()
            .iter()
            .any(|patch| patch.get("last_ad_reported_at").is_some()),
        "a failed impression must not advance the throttle"
    );
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/ads/next?slot=banner")
            .count(),
        2,
        "without a recorded impression the next 403 reports again"
    );
    assert_eq!(
        pixel
            .requests()
            .iter()
            .filter(|request| request.path == "/pixel")
            .count(),
        2
    );
}

#[tokio::test]
async fn ad_context_can_be_turned_off_per_account() {
    let pixel = pixel_upstream().await;
    let mut fixtures = vec![ads_needed("no-context")];
    fixtures.extend(ad_chain(&pixel));
    fixtures.push(chat_stream("no-context"));
    let upstream = FakeUpstream::start(fixtures).await.unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), ad_config);
    let acc = account(
        "acc-no-context",
        "t",
        json!({"session_id": "s", "ad_context": "none"}),
    );

    ok_events(
        collect(
            freepi
                .chat(&acc, request("no-context", true, false))
                .await
                .unwrap(),
        )
        .await,
    );

    let ad = upstream
        .requests()
        .into_iter()
        .find(|request| request.path == "/ads/next?slot=banner")
        .unwrap();
    assert!(!ad.headers.contains_key("x-ad-context"));
}

#[tokio::test]
async fn auto_ad_off_leaves_ads_required_to_the_router() {
    let upstream = FakeUpstream::start(vec![ads_needed("off-model")])
        .await
        .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.auto_ad = false;
    });
    let acc = account("acc-off", "t", json!({"session_id": "s"}));

    let error = match freepi.chat(&acc, request("off-model", true, false)).await {
        Ok(_) => panic!("ads_required must surface when auto-ad is off"),
        Err(error) => error,
    };
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.retry_after, Some(std::time::Duration::from_secs(300)));
    assert!(
        !upstream
            .requests()
            .iter()
            .any(|request| request.path.starts_with("/ads"))
    );
}

#[tokio::test]
async fn two_parallel_errors_report_one_ad() {
    let pixel = pixel_upstream().await;
    let mut fixtures = vec![
        ads_needed("parallel-a"),
        chat_stream("parallel-a"),
        ads_needed("parallel-b"),
        chat_stream("parallel-b"),
    ];
    fixtures.extend(ad_chain(&pixel));
    let upstream = FakeUpstream::start(fixtures).await.unwrap();
    // Both requests must really overlap on the account: with the default in-flight gate of 1
    // the second one waits behind the first's whole ad chain, which is a timing race against
    // the 150 ms queue wait under load, and it would only prove the throttle, not single-flight.
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        ad_config(config);
        config.max_inflight = 2;
    });
    let acc = account("acc-parallel", "t", json!({"session_id": "s"}));
    let freepi_one = freepi.clone();
    let acc_one = acc.clone();
    let freepi_two = freepi.clone();
    let acc_two = acc.clone();

    let (first, second) = tokio::join!(
        async move {
            collect(
                freepi_one
                    .chat(&acc_one, request("parallel-a", true, false))
                    .await
                    .unwrap(),
            )
            .await
        },
        async move {
            collect(
                freepi_two
                    .chat(&acc_two, request("parallel-b", true, false))
                    .await
                    .unwrap(),
            )
            .await
        }
    );
    assert!(finishes(&ok_events(first)));
    assert!(finishes(&ok_events(second)));

    let requests = upstream.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/ads/next?slot=banner")
            .count(),
        1,
        "single-flight per account"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/ads/impression")
            .count(),
        1
    );
}

#[tokio::test]
async fn auto_ad_can_be_turned_off_without_a_restart() {
    let upstream = FakeUpstream::start(vec![ads_needed("live-off-model")])
        .await
        .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_config| {});
    let acc = account("acc-live", "t", json!({"session_id": "s"}));
    freepi.apply_settings(&json!({"auto_ad": false}));

    let error = match freepi
        .chat(&acc, request("live-off-model", true, false))
        .await
    {
        Ok(_) => panic!("auto_ad off must surface ads_required"),
        Err(error) => error,
    };
    assert_eq!(error.kind, Kind::RateLimit);
    assert!(
        !upstream
            .requests()
            .iter()
            .any(|request| request.path.starts_with("/ads"))
    );
}

#[tokio::test]
async fn the_scheduled_job_reports_one_ad_for_a_used_account() {
    let pixel = pixel_upstream().await;
    let upstream = FakeUpstream::start(ad_chain(&pixel)).await.unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_config| {});
    let acc = account("acc-scheduled", "t", json!({"session_id": "s"}));

    assert!(freepi.scheduled_account_task(&acc).await);
    // The 10 s throttle turns the second call into a no-op without another upstream request.
    assert!(freepi.scheduled_account_task(&acc).await);
    let ads: Vec<_> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path.starts_with("/ads"))
        .collect();
    assert_eq!(
        ads.len(),
        2,
        "one /ads/next and one /ads/impression: {ads:?}"
    );

    let off = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.auto_ad = false;
    });
    let other = account("acc-scheduled-off", "t", json!({"session_id": "s2"}));
    assert!(!off.scheduled_account_task(&other).await);
}

#[tokio::test]
async fn first_request_without_stored_session_id_still_reports_ad_with_same_session() {
    let pixel = pixel_upstream().await;
    let mut fixtures = vec![ads_needed("fresh-session")];
    fixtures.extend(ad_chain(&pixel));
    fixtures.push(chat_stream("fresh-session"));
    let upstream = FakeUpstream::start(fixtures).await.unwrap();
    let sink = Arc::new(TestSink::new());
    let freepi = provider(upstream.base_url(), Arc::clone(&sink), ad_config);
    // Fresh imported account: meta does not carry session_id yet.
    let acc = account("acc-fresh", "t", json!({}));

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("fresh-session", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(finishes(&events));

    let requests = upstream.requests();
    let first_chat = requests
        .iter()
        .find(|request| request.path == "/v1/chat/completions")
        .unwrap();
    let ad_next = requests
        .iter()
        .find(|request| request.path == "/ads/next?slot=banner")
        .expect("ad must be fetched even when meta had no session_id");
    let impression = requests
        .iter()
        .find(|request| request.path == "/ads/impression")
        .expect("impression must be posted");
    assert_eq!(
        ad_next.headers["x-session-id"],
        first_chat.headers["x-session-id"]
    );
    assert_eq!(
        impression.headers["x-session-id"],
        first_chat.headers["x-session-id"]
    );
}

#[tokio::test]
async fn imp_fired_is_false_for_non_gravity_or_blocked_pixel_hosts() {
    let pixel = pixel_upstream().await;
    let mut house_ad = fixture_json("ads-next.json");
    house_ad["source"] = json!("house");
    house_ad["imp_url"] = json!(format!("{}/pixel", pixel.base_url()));

    let mut blocked_gravity = fixture_json("ads-next.json");
    blocked_gravity["source"] = json!("gravity");
    blocked_gravity["imp_url"] = json!("https://evil.example/pixel");

    let upstream = FakeUpstream::start(vec![
        ads_needed("house-model"),
        json_fixture("GET", "/ads/next?slot=banner", 200, &house_ad.to_string()),
        json_fixture("POST", "/ads/impression", 200, r#"{"ok":true}"#),
        chat_stream("house-model"),
        ads_needed("blocked-model"),
        json_fixture(
            "GET",
            "/ads/next?slot=banner",
            200,
            &blocked_gravity.to_string(),
        ),
        json_fixture("POST", "/ads/impression", 200, r#"{"ok":true}"#),
        chat_stream("blocked-model"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), ad_config);
    let acc_house = account("acc-house", "t", json!({"session_id": "s1"}));
    let acc_blocked = account("acc-blocked", "t", json!({"session_id": "s2"}));

    ok_events(
        collect(
            freepi
                .chat(&acc_house, request("house-model", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    ok_events(
        collect(
            freepi
                .chat(&acc_blocked, request("blocked-model", true, false))
                .await
                .unwrap(),
        )
        .await,
    );

    assert!(
        pixel.requests().is_empty(),
        "non-gravity ads must not fire the gravity pixel"
    );
    let impressions: Vec<serde_json::Value> = upstream
        .requests()
        .into_iter()
        .filter(|request| request.path == "/ads/impression")
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    assert_eq!(impressions.len(), 2);
    assert_eq!(impressions[0]["imp_fired"], json!(false));
    assert_eq!(impressions[1]["imp_fired"], json!(false));
}

#[tokio::test]
async fn cancelled_ad_report_releases_inflight_and_parallel_waiters_wait_for_impression() {
    let pixel = pixel_upstream().await;
    // First attempt stalls on /ads/next and is aborted by the caller; a follow-up request
    // must still be able to report an ad instead of seeing a permanently stuck inflight flag.
    let upstream = FakeUpstream::start(vec![
        ads_needed("cancel-model"),
        Fixture::new("GET", "/ads/next?slot=banner", 200)
            .header("content-type", "application/json")
            .chunk(ads_body(&pixel), 500)
            .stall(),
        ads_needed("recover-model"),
        json_fixture("GET", "/ads/next?slot=banner", 200, &ads_body(&pixel)),
        json_fixture("POST", "/ads/impression", 200, r#"{"ok":true}"#),
        chat_stream("recover-model"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), ad_config);
    let acc = account("acc-cancel-ad", "t", json!({"session_id": "s"}));

    let first = freepi.clone();
    let acc_first = acc.clone();
    let handle = tokio::spawn(async move {
        let _ = first
            .chat(&acc_first, request("cancel-model", true, false))
            .await;
    });
    wait_for_path(&upstream, "/ads/next?slot=banner", 1).await;
    handle.abort();
    let _ = handle.await;

    let events = ok_events(
        collect(
            freepi
                .chat(&acc, request("recover-model", true, false))
                .await
                .unwrap(),
        )
        .await,
    );
    assert!(finishes(&events));
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/ads/impression")
            .count(),
        1,
        "after cancellation the next 403 must still report an impression"
    );

    // Parallel waiters: when /ads/next is slow, the second 403 waits for the first
    // impression to land before retrying its completion.
    let pixel2 = pixel_upstream().await;
    let upstream2 = FakeUpstream::start(vec![
        ads_needed("wait-a"),
        chat_stream("wait-a"),
        ads_needed("wait-b"),
        chat_stream("wait-b"),
        Fixture::new("GET", "/ads/next?slot=banner", 200)
            .header("content-type", "application/json")
            .chunk(ads_body(&pixel2), 80),
        json_fixture("POST", "/ads/impression", 200, r#"{"ok":true}"#),
    ])
    .await
    .unwrap();
    let freepi2 = provider(upstream2.base_url(), Arc::new(TestSink::new()), |config| {
        ad_config(config);
        config.max_inflight = 2;
    });
    let acc2 = account("acc-wait-ad", "t", json!({"session_id": "s"}));
    let f1 = freepi2.clone();
    let a1 = acc2.clone();
    let f2 = freepi2.clone();
    let a2 = acc2.clone();
    let (r1, r2) = tokio::join!(
        async move { collect(f1.chat(&a1, request("wait-a", true, false)).await.unwrap()).await },
        async move { collect(f2.chat(&a2, request("wait-b", true, false)).await.unwrap()).await },
    );
    assert!(finishes(&ok_events(r1)));
    assert!(finishes(&ok_events(r2)));

    let requests = upstream2.requests();
    let impression_at = requests
        .iter()
        .position(|request| request.path == "/ads/impression")
        .expect("impression posted");
    // Both second chat attempts (indices 2 and 3 among /v1/chat/completions) must happen
    // after the impression completed.
    let chat_positions: Vec<usize> = requests
        .iter()
        .enumerate()
        .filter(|(_, request)| request.path == "/v1/chat/completions")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(chat_positions.len(), 4);
    assert!(
        chat_positions[2] > impression_at && chat_positions[3] > impression_at,
        "both retries must wait until /ads/impression completes: chats={chat_positions:?}, impression={impression_at}"
    );
}

/// A stalled `/ads/next` body must not hold the account forever: the ad report has a total
/// budget, so the request finishes (here with the original refusal) and later reports run.
#[tokio::test]
async fn a_stalled_ad_body_does_not_hang_the_request() {
    let pixel = pixel_upstream().await;
    let upstream = FakeUpstream::start(vec![
        ads_needed("stall-model"),
        Fixture::new("GET", "/ads/next?slot=banner", 200)
            .header("content-type", "application/json")
            .chunk(ads_body(&pixel), 500)
            .stall(),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        ad_config(config);
        config.http.header_timeout = std::time::Duration::from_millis(300);
    });
    let acc = account("acc-stall-ad", "t", json!({"session_id": "s"}));

    let finished = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        if let Ok(stream) = freepi.chat(&acc, request("stall-model", true, false)).await {
            let _ = collect(stream).await;
        }
    })
    .await;
    assert!(
        finished.is_ok(),
        "the ad report must give up within its budget"
    );
}
