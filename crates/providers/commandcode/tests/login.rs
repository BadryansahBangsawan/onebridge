#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Login with Command Code: the CLI's browser flow (`studio/auth/cli?...&mode=redirect`) with
//! a loopback callback. The page posts a form (`application/x-www-form-urlencoded`) to
//! `http://127.0.0.1:<port>/callback`; the key never appears in the address bar. No live
//! calls: the "browser" is this test posting the form Command Code sends.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use ob_commandcode::{CommandcodeConfig, CommandcodeProvider};
use ob_core::login::{LoginAttempt, LoginFlow, LoginStart, LoginState, NewCredential};
use ob_core::provider::{Loginer, Provider};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

fn local_provider(ttl: Duration) -> (CommandcodeProvider, PathBuf) {
    let dir = std::env::temp_dir().join(format!("ob-cc-login-{}", uuid_like()));
    std::fs::create_dir_all(&dir).unwrap();
    let url_file = dir.join("url.txt");
    let provider = provider_with(CommandcodeConfig {
        auth_url: "https://commandcode.test/studio/auth/cli".to_string(),
        callback_port: 0,
        login_ttl: ttl,
        browser_command: Some(format!(
            "sh -c 'printf \"%s\" \"$1\" > \"{}\"' _",
            url_file.display()
        )),
        ..CommandcodeConfig::default()
    });
    (provider, dir)
}

async fn start_local(provider: &CommandcodeProvider, dir: &Path) -> (LoginAttempt, String) {
    let attempt = provider.start(LoginStart::default()).await.unwrap();
    let url_file = dir.join("url.txt");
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
    assert!(!auth_url.is_empty(), "the browser command never ran");
    (attempt, auth_url)
}

/// Sends a raw HTTP request to the loopback callback and returns the whole response, or
/// `None` when nothing listens there any more.
async fn try_send(callback: &str, raw: &str) -> Option<String> {
    let addr = callback
        .strip_prefix("http://")
        .expect("loopback callback address")
        .split('/')
        .next()
        .expect("loopback host and port");
    let mut stream = match tokio::net::TcpStream::connect(addr).await {
        Ok(stream) => stream,
        Err(_) => return None,
    };
    stream.write_all(raw.as_bytes()).await.ok()?;
    let mut out = Vec::new();
    stream.read_to_end(&mut out).await.ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

async fn send(callback: &str, raw: &str) -> String {
    try_send(callback, raw)
        .await
        .expect("the loopback callback must answer")
}

fn post_form(body: &str) -> String {
    format!(
        "POST /callback HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn post_typed(content_type: &str, body: &str) -> String {
    format!(
        "POST /callback HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

async fn wait_done(provider: &CommandcodeProvider, id: &str) -> Option<NewCredential> {
    for _ in 0..100 {
        if let LoginState::Done(credential) = provider.poll(id).await {
            return Some(credential);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

#[tokio::test]
async fn local_sign_in_opens_the_url_and_takes_the_posted_form_callback() {
    let (provider, dir) = local_provider(Duration::from_secs(60));
    assert!(
        provider.login().is_some(),
        "commandcode must have a Loginer"
    );
    let loginer = provider.login().unwrap();
    assert!(loginer.opens_browser());

    let (attempt, auth_url) = start_local(&provider, &dir).await;
    assert_eq!(attempt.flow, LoginFlow::Popup);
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
    let ok = send(
        &callback,
        &post_form(&format!(
            "state={state}&apiKey={KEY}&userId=u_42&userName=badry&keyName=onebridge"
        )),
    )
    .await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    assert!(
        ok.to_ascii_lowercase().contains("cache-control: no-store"),
        "{ok}"
    );
    assert!(!ok.contains(KEY), "the page must not echo the key");
    let credential = wait_done(&provider, &attempt.id)
        .await
        .expect("the posted form finishes the login");
    assert_eq!(credential.identity, "u_42");
    assert_eq!(credential.secret.expose(), KEY.as_bytes());
    assert_eq!(credential.meta["user_name"], "badry");
    assert_eq!(credential.meta["key_name"], "onebridge");
    assert!(
        !credential.meta.to_string().contains(KEY),
        "the key must only live in the sealed secret"
    );

    // One result per attempt: submitting the form again cannot replace the first credential.
    let replay = send(
        &callback,
        &post_form(&format!("state={state}&apiKey=user_other_key&userId=u_99")),
    )
    .await;
    assert!(replay.starts_with("HTTP/1.1 410"), "{replay}");
    let LoginState::Done(still) = provider.poll(&attempt.id).await else {
        panic!("expected Done");
    };
    assert_eq!(still.secret.expose(), KEY.as_bytes());
    assert_eq!(still.identity, "u_42");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_callback_for_another_state_is_refused_and_the_attempt_stays_open() {
    let (provider, dir) = local_provider(Duration::from_secs(60));
    let (attempt, auth_url) = start_local(&provider, &dir).await;
    let callback = query_param(&auth_url, "callback").unwrap();
    let state = query_param(&auth_url, "state").unwrap();
    let mut wrong = state.clone();
    wrong.replace_range(0..1, if state.starts_with('a') { "b" } else { "a" });

    let refused = send(
        &callback,
        &post_form(&format!("state={wrong}&apiKey={KEY}&userId=u_42")),
    )
    .await;
    assert!(refused.starts_with("HTTP/1.1 400"), "{refused}");
    assert!(!refused.contains(KEY), "{}", refused);
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    // The right state still finishes the same attempt.
    let ok = send(
        &callback,
        &post_form(&format!("state={state}&apiKey={KEY}&userId=u_42")),
    )
    .await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    assert!(wait_done(&provider, &attempt.id).await.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn get_on_the_callback_is_refused_with_method_not_allowed() {
    let (provider, dir) = local_provider(Duration::from_secs(60));
    let (attempt, auth_url) = start_local(&provider, &dir).await;
    let callback = query_param(&auth_url, "callback").unwrap();
    let state = query_param(&auth_url, "state").unwrap();

    let raw = send(
        &callback,
        &format!(
            "GET /callback?state={state}&apiKey={KEY}&userId=u_42 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(raw.starts_with("HTTP/1.1 405"), "{raw}");
    assert!(!raw.contains(KEY), "the page must not echo the key");
    assert!(
        raw.len() < 1024,
        "the refusal page must stay short: {} bytes",
        raw.len()
    );
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    // The listener keeps waiting for the posted form.
    let ok = send(
        &callback,
        &post_form(&format!("state={state}&apiKey={KEY}&userId=u_42")),
    )
    .await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    assert!(wait_done(&provider, &attempt.id).await.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_callback_form_must_be_a_small_urlencoded_body() {
    let (provider, dir) = local_provider(Duration::from_secs(60));
    let (attempt, auth_url) = start_local(&provider, &dir).await;
    let callback = query_param(&auth_url, "callback").unwrap();
    let state = query_param(&auth_url, "state").unwrap();

    let wrong_type = send(
        &callback,
        &post_typed(
            "text/plain",
            &format!("state={state}&apiKey={KEY}&userId=u_42"),
        ),
    )
    .await;
    assert!(wrong_type.starts_with("HTTP/1.1 415"), "{wrong_type}");
    assert!(!wrong_type.contains(KEY), "{}", wrong_type);
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    let oversized = send(
        &callback,
        &format!(
            "POST /callback HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            64 * 1024 + 1
        ),
    )
    .await;
    assert!(oversized.starts_with("HTTP/1.1 413"), "{oversized}");
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    let ok = send(
        &callback,
        &post_form(&format!("state={state}&apiKey={KEY}&userId=u_42")),
    )
    .await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    assert!(wait_done(&provider, &attempt.id).await.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_denied_form_ends_the_attempt_denied() {
    let (provider, dir) = local_provider(Duration::from_secs(60));
    let (attempt, auth_url) = start_local(&provider, &dir).await;
    let callback = query_param(&auth_url, "callback").unwrap();
    let state = query_param(&auth_url, "state").unwrap();

    let denied = send(
        &callback,
        &post_form(&format!(
            "error=access_denied&error_description=User%20denied&state={state}"
        )),
    )
    .await;
    assert!(denied.starts_with("HTTP/1.1 200"), "{denied}");
    let LoginState::Failed(error) = provider.poll(&attempt.id).await else {
        panic!("expected Failed");
    };
    assert_eq!(error.code.as_deref(), Some("login_denied"));

    // The refusal is itself the one result: a late approval cannot turn it into a credential.
    let late = send(
        &callback,
        &post_form(&format!("state={state}&apiKey={KEY}&userId=u_42")),
    )
    .await;
    assert!(late.starts_with("HTTP/1.1 410"), "{late}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_attempt_expires_after_its_ttl() {
    let (provider, dir) = local_provider(Duration::from_millis(50));
    let (attempt, auth_url) = start_local(&provider, &dir).await;
    let callback = query_param(&auth_url, "callback").unwrap();
    let state = query_param(&auth_url, "state").unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    // The expired attempt is refused: either the listener already closed at the deadline or
    // it answers 410. Either way no credential is recorded.
    if let Some(late) = try_send(
        &callback,
        &post_form(&format!("state={state}&apiKey={KEY}&userId=u_42")),
    )
    .await
    {
        assert!(late.starts_with("HTTP/1.1 410"), "{late}");
    }
    let LoginState::Failed(error) = provider.poll(&attempt.id).await else {
        panic!("expected Failed");
    };
    assert_eq!(error.code.as_deref(), Some("login_timeout"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_callback_without_a_command_code_key_or_user_is_rejected_without_echoing_it() {
    let (provider, dir) = local_provider(Duration::from_secs(60));
    let (attempt, auth_url) = start_local(&provider, &dir).await;
    let callback = query_param(&auth_url, "callback").unwrap();
    let state = query_param(&auth_url, "state").unwrap();
    let bad_key = send(
        &callback,
        &post_form(&format!("state={state}&apiKey=sk-not-a-cc-key&userId=u_42")),
    )
    .await;
    assert!(bad_key.starts_with("HTTP/1.1 400"), "{bad_key}");
    assert!(!bad_key.contains("sk-not-a-cc-key"));

    let no_user = send(
        &callback,
        &post_form(&format!("state={state}&apiKey={KEY}")),
    )
    .await;
    assert!(no_user.starts_with("HTTP/1.1 400"), "{no_user}");
    assert!(!no_user.contains(KEY));
    assert!(matches!(
        provider.poll(&attempt.id).await,
        LoginState::Pending
    ));

    let ok = send(
        &callback,
        &post_form(&format!("state={state}&apiKey={KEY}&userId=u_42")),
    )
    .await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    assert!(wait_done(&provider, &attempt.id).await.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn remote_sign_in_uses_the_cli_url_and_a_pasted_callback_becomes_a_credential() {
    let provider = provider();
    let (attempt, auth_url) = start_remote(&provider).await;
    assert!(
        auth_url.starts_with("https://commandcode.test/studio/auth/cli?"),
        "{auth_url}"
    );
    let state = query_param(&auth_url, "state").unwrap();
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

fn uuid_like() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}
