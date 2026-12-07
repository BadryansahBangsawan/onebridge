#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Device-code login: start returns the code, the poller finishes it, cancel
//! stops it, and the produced credential verifies against the upstream.

mod common;

use common::{FRESH, RecordingSink, account, fixture, provider};
use ob_core::{
    Kind,
    login::{LoginFlow, LoginStart, LoginState},
    provider::{Loginer, Provider},
};
use serde_json::Value;

fn start() -> LoginStart {
    LoginStart::default()
}

#[tokio::test]
async fn device_code_login_finishes_and_verifies() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        fixture("device_code.json"),
        fixture("token_pending.json"),
        fixture("token_done.json"),
        fixture("models.json"),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());

    let attempt = provider.start(start()).await.unwrap();
    assert!(attempt.expires_at_ms > 0);
    match attempt.flow {
        LoginFlow::DeviceCode {
            verification_uri,
            user_code,
        } => {
            assert_eq!(user_code, "ABCD-EFGH");
            assert_eq!(
                verification_uri,
                "https://auth.freecode.sh/device?code=ABCD-EFGH"
            );
        }
        other => panic!("unexpected flow: {other:?}"),
    }

    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    tokio::time::sleep(std::time::Duration::from_millis(1400)).await;
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    let credential = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            if let LoginState::Done(credential) = provider.poll(&attempt.id).await {
                return credential;
            }
        }
    })
    .await
    .expect("login finished before the timeout");

    assert_eq!(credential.identity, "owner@example.com");
    let secret: Value = serde_json::from_slice(credential.secret.expose()).unwrap();
    assert_eq!(secret["accessToken"], "login-token");
    assert_eq!(secret["refreshToken"], "login-refresh");
    assert_eq!(secret["clientID"], "freecode-cli");
    assert!(secret["dpopPrivJWK"].is_string());
    assert!(
        ob_core::AccountId(
            credential.meta["installation"]
                .as_str()
                .unwrap()
                .to_string()
        )
        .0
        .starts_with("h1_")
    );
    // Only a probe that produced a payload is stored; here the host probe
    // succeeds, so the value must be the base64url payload.
    assert!(credential.meta["machine_identity"].is_string());

    provider.verify(&credential, None).await.unwrap();

    let requests = upstream.requests();
    assert_eq!(requests[0].path, "/api/auth/device/code");
    assert!(requests[0].headers.contains_key("dpop"));
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["client_id"], "freecode-cli");
    assert_eq!(
        body["scope"],
        "openid profile email offline_access freecode:inference"
    );
    assert_eq!(
        requests[0].headers["x-freecode-platform"], "darwin",
        "client identity is pinned even on a Linux host"
    );
    assert_eq!(
        requests.last().unwrap().path,
        "/api/workspace/funded-models"
    );
}

#[tokio::test]
async fn cancel_stops_the_login() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![fixture("device_code.json")])
        .await
        .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    let attempt = provider.start(start()).await.unwrap();
    provider.cancel(&attempt.id).await;
    match provider.poll(&attempt.id).await {
        LoginState::Failed(error) => assert_eq!(error.kind, Kind::BadRequest),
        other => panic!("cancelled login should be failed, got {other:?}"),
    }
}

#[tokio::test]
async fn an_unknown_attempt_is_reported_not_panicked() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());
    assert!(matches!(provider.poll("nope").await, LoginState::Failed(_)));
}

#[tokio::test]
async fn check_credential_proves_the_access_token_against_funded_models() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        fixture("models.json").request_header("authorization", "DPoP good-token"),
        ob_core::testkit::Fixture::new("GET", "/api/workspace/funded-models", 401)
            .header("content-type", "application/json")
            .chunk(r#"{"error":"unauthorized"}"#, 0)
            .request_header("authorization", "DPoP bad-token"),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());

    assert!(
        provider
            .check_credential(&account("good", "good-token", "refresh-1", FRESH))
            .await
            .is_ok()
    );
    let error = provider
        .check_credential(&account("bad", "bad-token", "refresh-1", FRESH))
        .await
        .unwrap_err();
    assert_eq!(error.kind, Kind::Auth);
    assert!(
        upstream
            .requests()
            .iter()
            .all(|request| request.path == "/api/workspace/funded-models"),
        "a rejected access token must not trigger a refresh"
    );
}

#[tokio::test]
async fn login_poller_encodes_grant_type_and_reuses_device_code_nonce() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        fixture("device_code.json").header("dpop-nonce", "start-nonce-1"),
        fixture("token_done.json"),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());

    let attempt = provider.start(start()).await.unwrap();
    let _credential = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if let LoginState::Done(credential) = provider.poll(&attempt.id).await {
                return credential;
            }
        }
    })
    .await
    .expect("login finished");

    let requests = upstream.requests();
    assert_eq!(requests.len(), 2);
    let poll_body = String::from_utf8_lossy(&requests[1].body);
    assert!(
        poll_body.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"),
        "device_code grant_type must be form-encoded like the real CLI: {poll_body}"
    );
    let dpop_claims: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(requests[1].headers["dpop"].split('.').nth(1).unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        dpop_claims["nonce"], "start-nonce-1",
        "poller should reuse the dpop-nonce learned during device/code"
    );
}

#[tokio::test]
async fn login_rejects_empty_refresh_token_and_headerless_nonce_error() {
    let upstream = ob_core::testkit::FakeUpstream::start(vec![
        fixture("device_code.json"),
        ob_core::testkit::Fixture::new("POST", "/api/auth/oauth2/token", 200)
            .header("content-type", "application/json")
            .chunk(
                r#"{"access_token":"tok","refresh_token":"","expires_in":3600}"#,
                0,
            ),
        fixture("device_code.json"),
        ob_core::testkit::Fixture::new("POST", "/api/auth/oauth2/token", 400)
            .header("content-type", "application/json")
            .chunk(
                r#"{"error":"use_dpop_nonce","error_description":"missing nonce"}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let provider = provider(upstream.base_url(), RecordingSink::new());

    // Empty refresh_token must fail the attempt, not produce an unparseable credential.
    let attempt1 = provider.start(start()).await.unwrap();
    let err1 = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            match provider.poll(&attempt1.id).await {
                LoginState::Pending => continue,
                LoginState::Failed(err) => return err,
                LoginState::Done(_) => panic!("empty refresh_token must not succeed"),
            }
        }
    })
    .await
    .expect("attempt1 settled");
    assert_eq!(err1.kind, Kind::Upstream);

    // 400 use_dpop_nonce without a dpop-nonce response header must not retry blindly.
    let attempt2 = provider.start(start()).await.unwrap();
    let err2 = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            match provider.poll(&attempt2.id).await {
                LoginState::Pending => continue,
                LoginState::Failed(err) => return err,
                LoginState::Done(_) => panic!("headerless use_dpop_nonce must not succeed"),
            }
        }
    })
    .await
    .expect("attempt2 settled");
    assert_eq!(err2.code.as_deref(), Some("use_dpop_nonce"));
    let poll_calls = upstream
        .requests()
        .iter()
        .filter(|r| r.path == "/api/auth/oauth2/token")
        .count();
    assert_eq!(poll_calls, 2, "one poll per attempt, no blind nonce retry");
}
