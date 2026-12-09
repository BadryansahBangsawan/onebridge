#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Login with Command Code: the CLI's browser flow (`studio/auth/cli?...&mode=redirect`) with
//! a loopback callback, or the callback address pasted back on a headless host. No live
//! calls: the "browser" is this test hitting the callback with the query Command Code sends.

use std::time::Duration;

use ob_commandcode::{CommandcodeConfig, CommandcodeProvider};
use ob_core::login::{LoginAttempt, LoginFlow, LoginStart, LoginState};
use ob_core::provider::{Loginer, Provider};

const KEY: &str = "user_login_secret_key_123";

fn provider_with(config: CommandcodeConfig) -> CommandcodeProvider {
    CommandcodeProvider::new(config).expect("provider")
}

fn provider() -> CommandcodeProvider {
    provider_with(CommandcodeConfig {
        auth_url: "https://commandcode.test/studio/auth/cli".to_string(),
        browser_command: Some("true".to_string()),
        ..CommandcodeConfig::default()
    })
}

fn query_param(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then(|| percent_decode(value))
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap();
            out.push(u8::from_str_radix(hex, 16).unwrap());
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

async fn start_remote(provider: &CommandcodeProvider) -> (LoginAttempt, String) {
    let attempt = provider
        .start_remote(LoginStart::default())
        .await
        .expect("start_remote");
    let LoginFlow::Redirect { auth_url } = &attempt.flow else {
        panic!("expected a redirect flow, got {:?}", attempt.flow);
    };
    let auth_url = auth_url.clone();
    (attempt, auth_url)
}

/// The address the browser lands on after Command Code approves the CLI.
fn landed(auth_url: &str, state: &str, extra: &str) -> String {
    let callback = query_param(auth_url, "callback").expect("callback");
    format!("{callback}?state={state}&{extra}")
}

#[tokio::test]
async fn remote_sign_in_uses_the_cli_url_and_a_pasted_callback_becomes_a_credential() {
    let provider = provider();
    assert!(
        provider.login().is_some(),
        "commandcode must have a Loginer"
    );
    let loginer = provider.login().unwrap();
    assert!(loginer.opens_browser());
    assert!(loginer.signs_in_remotely());

    let (attempt, auth_url) = start_remote(&provider).await;
    assert!(
        auth_url.starts_with("https://commandcode.test/studio/auth/cli?"),
        "{auth_url}"
    );
    let callback = query_param(&auth_url, "callback").unwrap();
    assert!(
        callback.starts_with("http://127.0.0.1:") && callback.ends_with("/callback"),
        "{callback}"
    );
    assert_eq!(query_param(&auth_url, "mode").as_deref(), Some("redirect"));
    let state = query_param(&auth_url, "state").unwrap();
    assert!(state.len() >= 32, "state must be unguessable: {state}");

    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));
    provider
        .complete(
            &attempt.id,
            &landed(
                &auth_url,
                &state,
                &format!("apiKey={KEY}&userId=u_42&userName=badry&keyName=onebridge"),
            ),
        )
        .await
        .expect("complete");
    let LoginState::Done(credential) = provider.poll(&attempt.id).await else {
        panic!("expected Done");
    };
    assert_eq!(credential.identity, "u_42");
    assert_eq!(credential.secret.expose(), KEY.as_bytes());
    assert_eq!(credential.meta["user_name"], "badry");
    assert_eq!(credential.meta["key_name"], "onebridge");
    assert!(
        !credential.meta.to_string().contains(KEY),
        "the key must only live in the sealed secret"
    );
}

#[tokio::test]
async fn a_callback_for_another_state_is_refused_and_the_attempt_stays_open() {
    let provider = provider();
    let (attempt, auth_url) = start_remote(&provider).await;
    let state = query_param(&auth_url, "state").unwrap();
    let mut wrong = state.clone();
    wrong.replace_range(0..1, if state.starts_with('a') { "b" } else { "a" });

    let error = provider
        .complete(
            &attempt.id,
            &landed(&auth_url, &wrong, &format!("apiKey={KEY}&userId=u_42")),
        )
        .await
        .expect_err("state mismatch");
    assert_eq!(error.code.as_deref(), Some("login_state_mismatch"));
    assert!(!error.message.contains(KEY), "{}", error.message);
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    // The right state still finishes the same attempt.
    provider
        .complete(
            &attempt.id,
            &landed(&auth_url, &state, &format!("apiKey={KEY}&userId=u_42")),
        )
        .await
        .unwrap();
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Done(_)
    ));
}

#[tokio::test]
async fn the_same_callback_is_accepted_once() {
    let provider = provider();
    let (attempt, auth_url) = start_remote(&provider).await;
    let state = query_param(&auth_url, "state").unwrap();
    let address = landed(&auth_url, &state, &format!("apiKey={KEY}&userId=u_42"));
    provider.complete(&attempt.id, &address).await.unwrap();
    let replay = provider
        .complete(&attempt.id, &address)
        .await
        .expect_err("replay");
    assert_eq!(replay.code.as_deref(), Some("login_finished"));
    assert_eq!(replay.upstream_status, Some(409));
    assert!(!replay.message.contains(KEY));
}

#[tokio::test]
async fn a_denied_sign_in_fails_the_attempt() {
    let provider = provider();
    let (attempt, auth_url) = start_remote(&provider).await;
    let state = query_param(&auth_url, "state").unwrap();
    provider
        .complete(
            &attempt.id,
            &landed(
                &auth_url,
                &state,
                "error=access_denied&error_description=User%20denied",
            ),
        )
        .await
        .unwrap();
    let LoginState::Failed(error) = provider.poll(&attempt.id).await else {
        panic!("expected Failed");
    };
    assert_eq!(error.code.as_deref(), Some("login_denied"));
}

#[tokio::test]
async fn an_attempt_expires_after_its_ttl() {
    let provider = provider_with(CommandcodeConfig {
        browser_command: Some("true".to_string()),
        login_ttl: Duration::from_millis(50),
        ..CommandcodeConfig::default()
    });
    let (attempt, auth_url) = start_remote(&provider).await;
    let state = query_param(&auth_url, "state").unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    let error = provider
        .complete(
            &attempt.id,
            &landed(&auth_url, &state, &format!("apiKey={KEY}&userId=u_42")),
        )
        .await
        .expect_err("expired");
    assert_eq!(error.code.as_deref(), Some("login_timeout"));
    let LoginState::Failed(error) = provider.poll(&attempt.id).await else {
        panic!("expected Failed");
    };
    assert_eq!(error.code.as_deref(), Some("login_timeout"));
}

#[tokio::test]
async fn a_callback_without_a_command_code_key_or_user_is_rejected_without_echoing_it() {
    let provider = provider();
    let (attempt, auth_url) = start_remote(&provider).await;
    let state = query_param(&auth_url, "state").unwrap();
    let error = provider
        .complete(
            &attempt.id,
            &landed(&auth_url, &state, "apiKey=sk-not-a-cc-key&userId=u_42"),
        )
        .await
        .expect_err("bad key");
    assert_eq!(error.code.as_deref(), Some("login_malformed"));
    assert!(!error.message.contains("sk-not-a-cc-key"));

    let error = provider
        .complete(
            &attempt.id,
            &landed(&auth_url, &state, &format!("apiKey={KEY}")),
        )
        .await
        .expect_err("no user id");
    assert_eq!(error.code.as_deref(), Some("login_identity_missing"));
    assert!(!error.message.contains(KEY));
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));
}

#[tokio::test]
async fn local_sign_in_opens_the_url_and_takes_the_loopback_callback() {
    let dir = std::env::temp_dir().join(format!("ob-cc-login-{}", uuid_like()));
    std::fs::create_dir_all(&dir).unwrap();
    let url_file = dir.join("url.txt");
    let provider = provider_with(CommandcodeConfig {
        auth_url: "https://commandcode.test/studio/auth/cli".to_string(),
        callback_port: 0,
        browser_command: Some(format!(
            "sh -c 'printf \"%s\" \"$1\" > \"{}\"' _",
            url_file.display()
        )),
        ..CommandcodeConfig::default()
    });
    let attempt = provider.start(LoginStart::default()).await.unwrap();
    assert_eq!(attempt.flow, LoginFlow::Popup);
    let mut auth_url = String::new();
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(&url_file)
            && !text.is_empty()
        {
            auth_url = text;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(!auth_url.is_empty(), "the browser command never ran");
    let state = query_param(&auth_url, "state").unwrap();
    let callback = query_param(&auth_url, "callback").unwrap();

    // A request with the wrong state is refused and the listener keeps waiting.
    let client = reqwest::Client::new();
    let wrong = client
        .get(format!("{callback}?state=nope&apiKey={KEY}&userId=u_1"))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status().as_u16(), 400);
    assert!(!wrong.text().await.unwrap().contains(KEY));
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    let ok = client
        .get(format!(
            "{callback}?state={state}&apiKey={KEY}&userId=u_1&userName=badry"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status().as_u16(), 200);
    assert!(!ok.text().await.unwrap().contains(KEY));
    let mut done = None;
    for _ in 0..100 {
        if let LoginState::Done(credential) = provider.poll(&attempt.id).await {
            done = Some(credential);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let credential = done.expect("the callback finishes the login");
    assert_eq!(credential.identity, "u_1");
    assert_eq!(credential.secret.expose(), KEY.as_bytes());

    // The listener is gone: a replayed callback cannot reach anything.
    let replay = client
        .get(format!("{callback}?state={state}&apiKey={KEY}&userId=u_1"))
        .send()
        .await;
    assert!(
        replay.is_err(),
        "the loopback listener must close after one use"
    );
}

fn uuid_like() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}
