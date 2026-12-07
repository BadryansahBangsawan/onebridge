#![allow(clippy::unwrap_used)]
//! Sign in with GitHub: connect start/poll, device fallback, identity dedupe, verify.

mod common;

use std::sync::Arc;

use common::*;
use ob_core::login::{LoginFlow, LoginStart, LoginState, NewCredential};
use ob_core::provider::Provider;
use ob_core::testkit::FakeUpstream;
use ob_core::{Kind, Secret};
use serde_json::json;

fn login_start() -> LoginStart {
    LoginStart {
        label: Some("test".to_string()),
        group: None,
        proxy_url: None,
    }
}

fn expect_url(flow: &LoginFlow) -> (&str, &str) {
    match flow {
        LoginFlow::Url { connect_url, code } => (connect_url, code),
        other => panic!("expected a URL flow, got {other:?}"),
    }
}

#[tokio::test]
async fn connect_start_returns_the_url_flow_and_rejects_a_second_attempt() {
    let upstream = FakeUpstream::start(vec![json_fixture(
        "POST",
        "/auth/connect/start",
        200,
        &fixture_text("connect-start.json"),
    )])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let loginer = freepi.login().unwrap();

    let attempt = loginer.start(login_start()).await.unwrap();
    let (url, code) = expect_url(&attempt.flow);
    assert_eq!(url, "https://freepi.ai/connect/one-time-code");
    assert_eq!(code, "ABCD-1234");
    assert!(!attempt.id.is_empty());
    assert!(attempt.expires_at_ms > 0);

    let second = loginer.start(login_start()).await.unwrap_err();
    assert_eq!(second.kind, Kind::BadRequest);
    assert_eq!(second.code.as_deref(), Some("login_in_progress"));
    assert_eq!(second.upstream_status, Some(409));
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/auth/connect/start")
            .count(),
        1
    );
}

#[tokio::test]
async fn poll_pending_then_done_and_new_login_after_success() {
    let upstream = FakeUpstream::start(vec![
        json_fixture(
            "POST",
            "/auth/connect/start",
            200,
            &fixture_text("connect-start.json"),
        ),
        json_fixture(
            "POST",
            "/auth/connect/poll",
            200,
            &fixture_text("connect-poll-pending.json"),
        ),
        json_fixture(
            "POST",
            "/auth/connect/poll",
            200,
            &fixture_text("connect-poll-token.json"),
        ),
        json_fixture("GET", "/me", 200, &fixture_text("me.json")),
        json_fixture("GET", "/me/stats", 200, &fixture_text("me-stats.json")),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let loginer = freepi.login().unwrap();
    let attempt = loginer.start(login_start()).await.unwrap();

    assert!(matches!(
        loginer.poll(&attempt.id).await,
        LoginState::Pending
    ));
    // The live endpoint rejects a poll that carries only `poll_secret`: both fields are
    // required, and the session id comes from connect/start.
    let poll = upstream
        .requests()
        .into_iter()
        .find(|request| request.path == "/auth/connect/poll")
        .expect("a poll request");
    let body: serde_json::Value = serde_json::from_slice(&poll.body).unwrap();
    assert_eq!(body["poll_secret"], "poll-secret-1");
    assert_eq!(body["session_id"], "session-1");

    let done = loginer.poll(&attempt.id).await;
    let credential = match done {
        LoginState::Done(credential) => credential,
        other => panic!("expected Done, got {other:?}"),
    };
    assert_eq!(credential.identity, "user_01J8WT");
    let token = credential.secret.expose_str().unwrap().to_string();
    assert!(token.starts_with("eyJ"));
    let meta = &credential.meta;
    assert_eq!(meta["user_id"], "user_01J8WT");
    assert_eq!(meta["token_expires_at"], 1_767_225_600_000i64);
    assert_eq!(meta["consent_version"], "4");
    assert_eq!(meta["tier"], "free");
    assert_eq!(meta["remaining_credits_today"], 380);
    let session = meta["session_id"].as_str().unwrap();
    assert!(!session.is_empty());

    // Polling again after Done is idempotent.
    match loginer.poll(&attempt.id).await {
        LoginState::Done(again) => assert_eq!(again.identity, "user_01J8WT"),
        other => panic!("expected the stored Done, got {other:?}"),
    }

    // Done releases the single-flight slot, so a new login can start.
    assert!(loginer.start(login_start()).await.is_ok());
}

#[tokio::test]
async fn cancel_makes_the_attempt_unknown() {
    let upstream = FakeUpstream::start(vec![json_fixture(
        "POST",
        "/auth/connect/start",
        200,
        &fixture_text("connect-start.json"),
    )])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let loginer = freepi.login().unwrap();
    let attempt = loginer.start(login_start()).await.unwrap();
    loginer.cancel(&attempt.id).await;
    match loginer.poll(&attempt.id).await {
        LoginState::Failed(error) => {
            assert_eq!(error.kind, Kind::Auth);
            assert_eq!(error.code.as_deref(), Some("unknown_attempt"));
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[tokio::test]
async fn verify_accepts_a_live_token_and_rejects_a_dead_one() {
    let upstream = FakeUpstream::start(vec![
        json_fixture("GET", "/me", 200, &fixture_text("me.json"))
            .request_header("authorization", "Bearer good-token"),
        json_fixture("GET", "/me", 401, r#"{"error":"unauthorized"}"#)
            .request_header("authorization", "Bearer bad-token"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let loginer = freepi.login().unwrap();

    let credential = |token: &str| NewCredential {
        identity: "user".to_string(),
        secret: Secret::new(token.as_bytes().to_vec()),
        meta: json!({}),
    };
    assert!(
        loginer
            .verify(&credential("good-token"), None)
            .await
            .is_ok()
    );
    let error = loginer
        .verify(&credential("bad-token"), None)
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Auth);
}

#[tokio::test]
async fn device_flow_is_the_fallback_when_connect_start_fails() {
    let upstream = FakeUpstream::start(vec![
        json_fixture(
            "POST",
            "/auth/connect/start",
            500,
            r#"{"code":"upstream_error"}"#,
        ),
        json_fixture(
            "POST",
            "/auth/github/device",
            200,
            &fixture_text("github-device.json"),
        ),
        json_fixture(
            "POST",
            "/auth/consent",
            200,
            &fixture_text("auth-consent.json"),
        ),
        json_fixture(
            "POST",
            "/auth/token",
            200,
            &fixture_text("auth-token-granted.json"),
        ),
        json_fixture("GET", "/me", 200, &fixture_text("me.json")),
        json_fixture("GET", "/me/stats", 200, &fixture_text("me-stats.json")),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let loginer = freepi.login().unwrap();
    let attempt = loginer.start(login_start()).await.unwrap();
    match &attempt.flow {
        LoginFlow::DeviceCode {
            verification_uri,
            user_code,
        } => {
            assert_eq!(verification_uri, "https://github.com/login/device");
            assert_eq!(user_code, "ABCD-1234");
        }
        other => panic!("expected DeviceCode, got {other:?}"),
    }

    let done = loginer.poll(&attempt.id).await;
    match done {
        LoginState::Done(credential) => assert_eq!(credential.identity, "user_01J8WT"),
        other => panic!("expected Done, got {other:?}"),
    }

    let paths: Vec<String> = upstream
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect();
    let consent = paths
        .iter()
        .position(|path| path == "/auth/consent")
        .unwrap();
    let token = paths.iter().position(|path| path == "/auth/token").unwrap();
    assert!(consent < token, "consent is recorded before the token poll");
}

#[tokio::test]
async fn a_non_https_connect_url_never_reaches_the_dashboard() {
    let upstream = FakeUpstream::start(vec![json_fixture(
        "POST",
        "/auth/connect/start",
        200,
        r#"{"poll_secret":"s","session_id":"sid","confirm_code":"ABCD","connect_url":"http://evil.example/x"}"#,
    )])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let loginer = freepi.login().unwrap();
    let error = loginer.start(login_start()).await.unwrap_err();
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("login_malformed"));
}

#[tokio::test]
async fn check_credential_proves_the_token_against_me() {
    let upstream = FakeUpstream::start(vec![
        json_fixture("GET", "/me", 200, &fixture_text("me.json"))
            .request_header("authorization", "Bearer good-token"),
        json_fixture("GET", "/me", 200, r#"{"ok":false}"#)
            .request_header("authorization", "Bearer dead-token"),
        json_fixture("GET", "/me", 401, r#"{"error":"unauthorized"}"#)
            .request_header("authorization", "Bearer bad-token"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});

    assert!(
        freepi
            .check_credential(&account("good", "good-token", json!({})))
            .await
            .is_ok()
    );
    for token in ["dead-token", "bad-token"] {
        let error = freepi
            .check_credential(&account("bad", token, json!({})))
            .await
            .unwrap_err();
        assert_eq!(error.kind, Kind::Auth, "{token}");
    }
}

#[tokio::test]
async fn poll_survives_non_json_transient_errors_202_and_authorization_pending() {
    let upstream = FakeUpstream::start(vec![
        json_fixture(
            "POST",
            "/auth/connect/start",
            200,
            &fixture_text("connect-start.json"),
        ),
        ob_core::testkit::Fixture::new("POST", "/auth/connect/poll", 502)
            .header("content-type", "text/html")
            .chunk("<html>502 Bad Gateway</html>", 0),
        ob_core::testkit::Fixture::new("POST", "/auth/connect/poll", 429)
            .header("content-type", "text/plain")
            .chunk("rate limited", 0),
        json_fixture("POST", "/auth/connect/poll", 202, r#"{"status":"pending"}"#),
        json_fixture(
            "POST",
            "/auth/connect/poll",
            400,
            r#"{"error":"authorization_pending"}"#,
        ),
        json_fixture(
            "POST",
            "/auth/connect/poll",
            200,
            &fixture_text("connect-poll-token.json"),
        ),
        json_fixture("GET", "/me", 200, &fixture_text("me.json")),
        json_fixture("GET", "/me/stats", 200, &fixture_text("me-stats.json")),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let loginer = freepi.login().unwrap();
    let attempt = loginer.start(login_start()).await.unwrap();

    for step in ["html-502", "text-429", "http-202", "auth-pending"] {
        assert!(
            matches!(loginer.poll(&attempt.id).await, LoginState::Pending),
            "step {step} must stay Pending"
        );
    }
    match loginer.poll(&attempt.id).await {
        LoginState::Done(cred) => assert_eq!(cred.identity, "user_01J8WT"),
        other => panic!("expected Done after transient polls, got {other:?}"),
    }
}

#[tokio::test]
async fn concurrent_login_starts_only_run_one_upstream_start() {
    let slow_start = ob_core::testkit::Fixture::new("POST", "/auth/connect/start", 200)
        .header("content-type", "application/json")
        .chunk(fixture_text("connect-start.json"), 50);
    let upstream = FakeUpstream::start(vec![slow_start]).await.unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let a = freepi.clone();
    let b = freepi.clone();

    let (r1, r2) = tokio::join!(
        async move { a.login().unwrap().start(login_start()).await },
        async move { b.login().unwrap().start(login_start()).await },
    );
    let (ok_count, busy_count) = [r1, r2]
        .into_iter()
        .fold((0, 0), |(ok, busy), res| match res {
            Ok(_) => (ok + 1, busy),
            Err(err) if err.code.as_deref() == Some("login_in_progress") => (ok, busy + 1),
            Err(err) => panic!("unexpected error: {err:?}"),
        });
    assert_eq!((ok_count, busy_count), (1, 1));
    assert_eq!(
        upstream
            .requests()
            .iter()
            .filter(|request| request.path == "/auth/connect/start")
            .count(),
        1
    );
}
