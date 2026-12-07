#![allow(clippy::unwrap_used)]
//! EAC / sealed co-paid lane: HMAC-SHA256 signing, direct mode, catalog, routing,
//! pacing hint, effort patches, sealed vault opener, root CA pin, and GitHub login poller.

mod common;

use ob_core::{
    Cap, Kind, Provider,
    login::{LoginFlow, LoginStart, LoginState},
    testkit::FakeUpstream,
};
use ob_freelane::{EacCredential, FreelaneConfig, FreelaneProvider};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn header<'a>(request: &'a ob_core::testkit::RecordedRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn eac_worker_config(base: &str, user_token: Option<&str>) -> FreelaneConfig {
    let mut cfg = common::config(base);
    cfg.eac = Some(EacCredential::Worker {
        base: format!("{base}/eac/v1"),
        signing_secret: "s".repeat(36),
        user_token: user_token.map(str::to_string),
    });
    cfg
}

#[tokio::test]
async fn kimi_eac_model_signs_worker_request_and_routes_to_eac_gateway() {
    let fixture = common::sse_fixture(
        "POST",
        "/eac/v1/chat/completions",
        "moonshotai/kimi-k3.1-pro",
    );
    let upstream = FakeUpstream::start(vec![fixture]).await.unwrap();
    let provider = FreelaneProvider::new(eac_worker_config(
        upstream.base_url(),
        Some("gh-user-tok-123"),
    ))
    .unwrap();
    let account = common::account(&provider);

    let mut req = common::request("moonshotai/kimi-k3.1-pro");
    req.reasoning_effort = Some("high".to_string());
    let events = common::collect(provider.chat(&account, req).await.unwrap()).await;
    assert!(events.iter().all(Result::is_ok), "{events:?}");

    let recorded = upstream
        .wait_for_request(std::time::Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(recorded.path, "/eac/v1/chat/completions");
    assert_eq!(header(&recorded, "x-ofm-user"), Some("gh-user-tok-123"));
    assert_eq!(header(&recorded, "user-agent"), Some("dsh-our-free-model"));
    assert!(header(&recorded, "authorization").is_none());

    let ts = header(&recorded, "x-ofm-timestamp").expect("x-ofm-timestamp");
    let sig = header(&recorded, "x-ofm-signature").expect("x-ofm-signature");
    let expected = ob_freelane::sign_eac_request(
        &"s".repeat(36),
        "POST",
        "/eac/v1/chat/completions",
        &recorded.body,
        ts.parse::<u64>().unwrap(),
    );
    assert_eq!(sig, expected.signature);

    let body: Value = serde_json::from_slice(&recorded.body).unwrap();
    assert_eq!(body["model"], json!("moonshotai/kimi-k3.1-pro"));
    assert_eq!(body["reasoning_effort"], json!("high"));
    // EAC never injects OpenCode decoy tools.
    assert!(body.get("tools").is_none());
    // Sealed pacing hint is injected in the system message.
    let system_text = body["messages"][0]["content"].as_str().unwrap();
    assert!(
        system_text.contains("Avoid overthinking"),
        "expected pacing hint, got {system_text}"
    );
}

#[tokio::test]
async fn eac_direct_mode_sends_bearer_token_and_applies_glm5_effort_patch() {
    let fixture = common::sse_fixture("POST", "/eac/v1/chat/completions", "z-ai/glm-5.3");
    let upstream = FakeUpstream::start(vec![fixture]).await.unwrap();
    let mut cfg = common::config(upstream.base_url());
    let direct_key = "k".repeat(24);
    cfg.eac = Some(EacCredential::Direct {
        base: format!("{}/eac/v1", upstream.base_url()),
        api_key: direct_key.clone(),
    });
    let provider = FreelaneProvider::new(cfg).unwrap();
    let account = common::account(&provider);

    let mut req = common::request("z-ai/glm-5.3");
    req.reasoning_effort = Some("max".to_string());
    let events = common::collect(provider.chat(&account, req).await.unwrap()).await;
    assert!(events.iter().all(Result::is_ok), "{events:?}");

    let recorded = upstream
        .wait_for_request(std::time::Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(
        header(&recorded, "authorization"),
        Some(format!("Bearer {direct_key}").as_str())
    );
    assert!(header(&recorded, "x-ofm-signature").is_none());

    let body: Value = serde_json::from_slice(&recorded.body).unwrap();
    assert_eq!(body["thinking"], json!({"type": "enabled"}));
    assert_eq!(body["output_config"], json!({"effort": "max"}));
    assert!(body.get("reasoning_effort").is_none());
}

#[tokio::test]
async fn eac_catalog_discovers_sealed_models_and_routes_dynamic_entries_to_eac() {
    let eac_models = common::json_fixture(
        "GET",
        "/eac/v1/models",
        200,
        json!({
            "data": [
                {"id": "moonshotai/kimi-k3.1-pro", "context_length": 1_048_576},
                {"id": "opencode/deepseek-v4.1-flash-free"},
                {"id": "minimaxai/minimax-m3.1-flash", "context_length": 1_000_000}
            ]
        }),
    );
    let eac_chat = common::sse_fixture(
        "POST",
        "/eac/v1/chat/completions",
        "opencode/deepseek-v4.1-flash-free",
    );
    let upstream = FakeUpstream::start(vec![eac_models, eac_chat])
        .await
        .unwrap();
    let provider = FreelaneProvider::new(eac_worker_config(upstream.base_url(), None)).unwrap();
    let account = common::account(&provider);

    let models = provider.models(&account).await.unwrap();
    let kimi = models
        .iter()
        .find(|m| m.id == "moonshotai/kimi-k3.1-pro")
        .expect("kimi in catalog");
    assert_eq!(kimi.context, Some(1_048_576));
    assert_eq!(kimi.caps.vision, Cap::Yes);
    assert_eq!(kimi.caps.flags.get("channel"), Some(&json!("eac")));

    // Relay ceiling (#758): minimax-m3.1-flash stays capped at 262_144.
    let minimax = models
        .iter()
        .find(|m| m.id == "minimaxai/minimax-m3.1-flash")
        .expect("minimax in catalog");
    assert_eq!(minimax.context, Some(262_144));

    // When `opencode/deepseek-v4.1-flash-free` is in the EAC catalog, it routes to EAC.
    let events = common::collect(
        provider
            .chat(
                &account,
                common::request("opencode/deepseek-v4.1-flash-free"),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().all(Result::is_ok), "{events:?}");
    assert!(
        upstream
            .requests()
            .iter()
            .any(|r| r.path == "/eac/v1/chat/completions")
    );
}

#[tokio::test]
async fn requesting_an_eac_model_without_eac_config_returns_lane_locked() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = common::provider(upstream.base_url());
    let account = common::account(&provider);

    let error = common::expect_error(
        &provider,
        &account,
        common::request("moonshotai/kimi-k3.1-pro"),
    )
    .await;
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("lane_locked"));
    assert!(upstream.requests().is_empty());
}

#[tokio::test]
async fn eac_worker_login_flow_starts_polls_and_acks_user_token() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
    let poll_count = Arc::new(Mutex::new(0u32));
    let seen_srv = Arc::clone(&seen);
    let poll_srv = Arc::clone(&poll_count);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 4096];
            let Ok(n) = socket.read(&mut buf).await else {
                continue;
            };
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line
                .split_whitespace()
                .nth(1)
                .unwrap_or("")
                .to_string();
            let user_hdr = req.lines().find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("x-ofm-user")
                    .then(|| v.trim().to_string())
            });
            seen_srv
                .lock()
                .unwrap()
                .push((path.clone(), user_hdr.clone()));

            let resp = if path.starts_with("/eac/auth/github/start?link=") {
                "HTTP/1.1 302 Found\r\nLocation: https://github.com/login/oauth/authorize\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            } else if path.starts_with("/eac/auth/poll?link=") && path.ends_with("&retain=1") {
                let mut c = poll_srv.lock().unwrap();
                *c += 1;
                let body = if *c == 1 {
                    json!({"status": "pending"}).to_string()
                } else {
                    json!({
                        "status": "ok",
                        "token": "eac-user-secret-token",
                        "login": "octocat",
                        "avatar": "https://avatars.githubusercontent.com/u/1",
                        "ackRequired": true
                    })
                    .to_string()
                };
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else if path.starts_with("/eac/auth/ack?link=") {
                let body = json!({"ok": true}).to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else if path == "/eac/auth/status"
                && user_hdr.as_deref() == Some("eac-user-secret-token")
            {
                let body = json!({"authorized": true, "starred": true}).to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            };
            let _ = socket.write_all(resp.as_bytes()).await;
        }
    });

    let base = format!("http://{addr}");
    let provider = FreelaneProvider::new(eac_worker_config(&base, None)).unwrap();

    let loginer = provider.login().expect("worker mode exposes login");
    let attempt = loginer.start(LoginStart::default()).await.unwrap();
    assert!(matches!(attempt.flow, LoginFlow::Url { .. }));

    assert!(matches!(
        loginer.poll(&attempt.id).await,
        LoginState::Pending
    ));
    let cred = match loginer.poll(&attempt.id).await {
        LoginState::Done(cred) => cred,
        other => panic!("expected Done, got {other:?}"),
    };
    assert_eq!(cred.identity, "octocat");
    assert_eq!(cred.secret.expose(), b"eac-user-secret-token");

    // Verify validates x-ofm-user against /auth/status.
    loginer.verify(&cred, None).await.unwrap();

    // Confirm start, poll, and ack all carried the exact same link and ack carried x-ofm-user.
    let recorded = seen.lock().unwrap();
    let expected_ack = format!("/eac/auth/ack?link={}", attempt.id);
    assert!(
        recorded
            .iter()
            .any(|(p, tok)| p == &expected_ack && tok.as_deref() == Some("eac-user-secret-token")),
        "expected ack with x-ofm-user, got {recorded:?}"
    );
    server.abort();
}
