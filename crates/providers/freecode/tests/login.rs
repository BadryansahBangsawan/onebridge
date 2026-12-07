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
