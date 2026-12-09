//! Login with Command Code, copied from the CLI (1.96.1): the browser opens
//! `studio/auth/cli?callback=http://127.0.0.1:<port>/callback&state=<state>&mode=redirect`
//! and Command Code redirects to the callback with `apiKey`, `userId`, `userName`, `keyName`
//! (or `error`). On a host without a display the operator pastes that address back instead.
//!
//! The callback address carries the API key, so it never appears in a log line, an error or
//! an event; the state is compared in constant time, each attempt accepts one callback, and
//! attempts expire after `login_ttl`. The key is verified by the server (the same check as a
//! pasted key) before it is stored sealed.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use ob_core::{
    Account, AccountId, AccountStatus, ChatError, Kind, Provider, Secret,
    login::{LoginAttempt, LoginFlow, LoginStart, LoginState, NewCredential},
    provider::Loginer,
};
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

use crate::CommandcodeProvider;

/// How many ports from `callback_port` upward the local flow tries, like the CLI.
const PORT_TRIES: u16 = 20;

#[derive(Default)]
pub(crate) struct LoginStore {
    attempts: Arc<Mutex<HashMap<String, Attempt>>>,
}

struct Attempt {
    state: String,
    expires: Instant,
    result: Option<NewCredential>,
    failed: Option<ChatError>,
    /// Local flow: the loopback listener task.
    task: Option<JoinHandle<()>>,
    /// Paste-back flow: a pasted address is accepted; the local flow takes its own callback.
    remote: bool,
}

type Attempts = Arc<Mutex<HashMap<String, Attempt>>>;

fn lock(attempts: &Attempts) -> std::sync::MutexGuard<'_, HashMap<String, Attempt>> {
    attempts
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

fn login_error(code: &str, message: &str) -> ChatError {
    ChatError::new(Kind::BadRequest, message.to_string())
        .with_code(code)
        .with_status(400)
}

fn timed_out() -> ChatError {
    ChatError::new(Kind::Auth, "Command Code login timed out").with_code("login_timeout")
}

fn finished() -> ChatError {
    ChatError::new(Kind::BadRequest, "this sign-in already finished")
        .with_code("login_finished")
        .with_status(409)
}

fn not_found() -> ChatError {
    ChatError::new(
        Kind::BadRequest,
        "this sign-in is no longer running; start again",
    )
    .with_code("login_not_found")
    .with_status(404)
}

fn states_match(expected: &str, given: Option<&String>) -> bool {
    given.is_some_and(|given| bool::from(expected.as_bytes().ct_eq(given.as_bytes())))
}

/// What one callback (query parameters, already state-checked) means for the attempt.
enum Outcome {
    Done(NewCredential),
    Denied(ChatError),
}

/// Turns the callback parameters into a credential. Rejections never echo the values.
fn read_callback(params: &HashMap<String, String>) -> Result<Outcome, ChatError> {
    if let Some(error) = params.get("error").filter(|error| !error.is_empty()) {
        let message = if error == "access_denied" {
            "the Command Code sign-in was denied".to_string()
        } else {
            // Only a short code-like value is kept; free text from the page is dropped.
            let code: String = error
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .take(64)
                .collect();
            format!("the Command Code sign-in failed ({code})")
        };
        let code = if error == "access_denied" {
            "login_denied"
        } else {
            "login_failed"
        };
        return Ok(Outcome::Denied(
            ChatError::new(Kind::Auth, message).with_code(code),
        ));
    }
    let key = params
        .get("apiKey")
        .map(|key| key.trim())
        .filter(|key| key.starts_with("user_") && key.len() > "user_".len())
        .ok_or_else(|| {
            login_error(
                "login_malformed",
                "the sign-in address carries no Command Code API key",
            )
        })?;
    let user_id = params
        .get("userId")
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            login_error(
                "login_identity_missing",
                "the sign-in address carries no Command Code user",
            )
        })?;
    let text = |name: &str| {
        params
            .get(name)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    Ok(Outcome::Done(NewCredential {
        identity: user_id.to_string(),
        secret: Secret::new(key.as_bytes().to_vec()),
        meta: json!({
            "user_id": user_id,
            "user_name": text("userName"),
            "key_name": text("keyName"),
        }),
    }))
}

/// Records one callback on the attempt: a credential, a denial, or an error that leaves the
/// attempt open (wrong state, malformed answer).
fn accept(
    attempts: &Attempts,
    id: &str,
    params: &HashMap<String, String>,
    remote: bool,
) -> Result<(), ChatError> {
    let mut attempts = lock(attempts);
    let attempt = attempts.get_mut(id).ok_or_else(not_found)?;
    if attempt.result.is_some() || attempt.failed.is_some() {
        return Err(finished());
    }
    if attempt.expires <= Instant::now() {
        return Err(timed_out());
    }
    if attempt.remote != remote {
        return Err(login_error(
            "unsupported",
            "this sign-in finishes in its own browser window",
        ));
    }
    if !states_match(&attempt.state, params.get("state")) {
        return Err(login_error(
            "login_state_mismatch",
            "this address belongs to another sign-in; use the link shown here",
        ));
    }
    match read_callback(params)? {
        Outcome::Done(credential) => attempt.result = Some(credential),
        Outcome::Denied(error) => attempt.failed = Some(error),
    }
    Ok(())
}

/// The query of a pasted callback address: the whole address, or just its `?…` part.
fn pasted_query(pasted: &str) -> Option<String> {
    let text = pasted.trim();
    let query = match text.split_once('?') {
        Some((_, query)) => query,
        None if text.contains("apiKey=") || text.contains("error=") => text,
        None => return None,
    };
    let query = query.split('#').next().unwrap_or_default();
    (!query.is_empty()).then(|| query.to_string())
}

fn parse_query(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            Some((urldecode(key), urldecode(value)))
        })
        .collect()
}

fn urldecode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => out.push(b' '),
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                if let Some(byte) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    out.push(byte);
                    index += 2;
                } else {
                    out.push(b'%');
                }
            }
            byte => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn urlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

impl CommandcodeProvider {
    fn auth_url(&self, callback: &str, state: &str) -> String {
        format!(
            "{}?callback={}&state={}&mode=redirect",
            self.config.auth_url,
            urlencode(callback),
            urlencode(state)
        )
    }

    fn new_attempt(&self, remote: bool) -> (String, String, Attempt, i64) {
        let id = uuid::Uuid::new_v4().to_string();
        let state = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let attempt = Attempt {
            state: state.clone(),
            expires: Instant::now() + self.config.login_ttl,
            result: None,
            failed: None,
            task: None,
            remote,
        };
        let expires_at_ms = now_ms() + self.config.login_ttl.as_millis() as i64;
        (id, state, attempt, expires_at_ms)
    }

    /// Drops attempts that ended or expired long ago so the map cannot grow without bound.
    fn prune(&self) {
        let now = Instant::now();
        let grace = self.config.login_ttl;
        lock(&self.login.attempts).retain(|_, attempt| attempt.expires + grace > now);
    }

    async fn bind_callback(&self) -> Result<TcpListener, ChatError> {
        let first = self.config.callback_port;
        if first == 0 {
            return TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(port_error);
        }
        for offset in 0..PORT_TRIES {
            let Some(port) = first.checked_add(offset) else {
                break;
            };
            if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
                return Ok(listener);
            }
        }
        Err(
            ChatError::new(Kind::Upstream, "no free loopback port for the sign-in")
                .with_code("login_port_failed"),
        )
    }

    /// Opens the sign-in page in the default browser (the one already signed in to
    /// Command Code). Only the sign-in URL is passed; it carries no secret.
    async fn open_browser(&self, url: &str) -> Result<(), ChatError> {
        let mut command = if let Some(custom) = &self.config.browser_command {
            let mut command = tokio::process::Command::new("sh");
            command
                .arg("-c")
                .arg(format!("{} '{}'", custom, url.replace('\'', "'\\''")));
            command
        } else if cfg!(target_os = "macos") {
            let mut command = tokio::process::Command::new("open");
            command.arg(url);
            command
        } else {
            let mut command = tokio::process::Command::new("xdg-open");
            command.arg(url);
            command
        };
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|error| {
                ChatError::new(Kind::BadRequest, format!("cannot open a browser: {error}"))
                    .with_code("browser_unavailable")
            })
    }
}

fn port_error(error: std::io::Error) -> ChatError {
    ChatError::new(Kind::Upstream, format!("loopback listener: {error}"))
        .with_code("login_port_failed")
}

#[async_trait]
impl Loginer for CommandcodeProvider {
    fn opens_browser(&self) -> bool {
        true
    }

    async fn start(&self, _request: LoginStart) -> Result<LoginAttempt, ChatError> {
        self.prune();
        let listener = self.bind_callback().await?;
        let port = listener.local_addr().map_err(port_error)?.port();
        let callback = format!("http://127.0.0.1:{port}/callback");
        let (id, state, attempt, expires_at_ms) = self.new_attempt(false);
        let auth_url = self.auth_url(&callback, &state);
        let deadline = attempt.expires;
        lock(&self.login.attempts).insert(id.clone(), attempt);
        if let Err(error) = self.open_browser(&auth_url).await {
            lock(&self.login.attempts).remove(&id);
            return Err(error);
        }
        let attempts = Arc::clone(&self.login.attempts);
        let task_id = id.clone();
        let task = tokio::spawn(async move {
            serve_callback(listener, attempts, task_id, deadline).await;
        });
        if let Some(attempt) = lock(&self.login.attempts).get_mut(&id) {
            attempt.task = Some(task);
        }
        Ok(LoginAttempt {
            id,
            flow: LoginFlow::Popup,
            expires_at_ms,
        })
    }

    fn signs_in_remotely(&self) -> bool {
        true
    }

    async fn start_remote(&self, _request: LoginStart) -> Result<LoginAttempt, ChatError> {
        self.prune();
        // Nothing listens on this port here: the browser elsewhere shows an error page whose
        // address the operator copies back. The CLI's first port keeps the URL the one
        // Command Code expects.
        let port = if self.config.callback_port == 0 {
            5959
        } else {
            self.config.callback_port
        };
        let callback = format!("http://127.0.0.1:{port}/callback");
        let (id, state, attempt, expires_at_ms) = self.new_attempt(true);
        let auth_url = self.auth_url(&callback, &state);
        lock(&self.login.attempts).insert(id.clone(), attempt);
        Ok(LoginAttempt {
            id,
            flow: LoginFlow::Redirect { auth_url },
            expires_at_ms,
        })
    }

    async fn complete(&self, attempt_id: &str, pasted: &str) -> Result<(), ChatError> {
        let query = pasted_query(pasted).ok_or_else(|| {
            login_error(
                "login_paste_invalid",
                "paste the whole address from the browser bar; it starts with http://127.0.0.1",
            )
        })?;
        accept(&self.login.attempts, attempt_id, &parse_query(&query), true)
    }

    async fn poll(&self, attempt_id: &str) -> LoginState {
        let attempts = lock(&self.login.attempts);
        let Some(attempt) = attempts.get(attempt_id) else {
            return LoginState::Failed(ChatError::new(
                Kind::Auth,
                "unknown Command Code login attempt",
            ));
        };
        if let Some(result) = &attempt.result {
            return LoginState::Done(result.clone());
        }
        if let Some(error) = &attempt.failed {
            return LoginState::Failed(error.clone());
        }
        if attempt.expires <= Instant::now() {
            return LoginState::Failed(timed_out());
        }
        LoginState::Pending
    }

    async fn cancel(&self, attempt_id: &str) {
        let removed = lock(&self.login.attempts).remove(attempt_id);
        if let Some(task) = removed.and_then(|attempt| attempt.task) {
            task.abort();
        }
    }

    /// The same check as a pasted key (`check_credential`), from this host's egress.
    async fn verify(&self, cred: &NewCredential, proxy_url: Option<&str>) -> Result<(), ChatError> {
        let account = Account {
            id: AccountId("pending".to_string()),
            provider: "commandcode".to_string(),
            name: cred.identity.clone(),
            label: None,
            group: None,
            plan: None,
            priority: 0,
            status: AccountStatus::Active,
            proxy_url: proxy_url.map(str::to_string),
            secret: cred.secret.clone(),
            meta: cred.meta.clone(),
        };
        self.check_credential(&account).await
    }
}

/// Serves the loopback callback until one request finishes the attempt or it expires.
/// Requests with another state or path are answered and ignored; nothing is logged.
async fn serve_callback(listener: TcpListener, attempts: Attempts, id: String, deadline: Instant) {
    let deadline = tokio::time::Instant::from_std(deadline);
    loop {
        let Ok(Ok((mut stream, _))) = tokio::time::timeout_at(deadline, listener.accept()).await
        else {
            return;
        };
        let Some((path, query)) = read_request(&mut stream).await else {
            respond(&mut stream, 400, "Bad request").await;
            continue;
        };
        if path != "/callback" {
            respond(&mut stream, 404, "Not found").await;
            continue;
        }
        match accept(&attempts, &id, &parse_query(&query), false) {
            Ok(()) => {
                let denied = lock(&attempts)
                    .get(&id)
                    .is_some_and(|attempt| attempt.failed.is_some());
                let message = if denied {
                    "Sign-in was cancelled. You can close this window."
                } else {
                    "Signed in to Command Code. You can close this window."
                };
                respond(&mut stream, 200, message).await;
                return;
            }
            Err(error) if error.code.as_deref() == Some("login_state_mismatch") => {
                respond(
                    &mut stream,
                    400,
                    "This sign-in link is not for this attempt.",
                )
                .await;
            }
            Err(error)
                if matches!(
                    error.code.as_deref(),
                    Some("login_finished" | "login_timeout" | "login_not_found")
                ) =>
            {
                respond(&mut stream, 410, "This sign-in already ended.").await;
                return;
            }
            Err(_) => {
                respond(&mut stream, 400, "The sign-in answer was incomplete.").await;
            }
        }
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
            .await
            .ok()?
            .ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > 16 * 1024 {
            break;
        }
    }
    let request = String::from_utf8_lossy(&buffer);
    let line = request.lines().next()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?;
    if method != "GET" {
        return None;
    }
    let target = parts.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    Some((path.to_string(), query.to_string()))
}

async fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let body =
        format!("<!doctype html><meta charset=\"utf-8\"><title>OneBridge</title><p>{message}</p>");
    let response = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn pasted_addresses_and_bare_queries_parse() {
        let query =
            pasted_query("http://127.0.0.1:5959/callback?state=s&apiKey=user_x#frag").unwrap();
        let params = parse_query(&query);
        assert_eq!(params["state"], "s");
        assert_eq!(params["apiKey"], "user_x");
        assert!(pasted_query("state=s&apiKey=user_x").is_some());
        assert!(pasted_query("hello").is_none());
    }

    #[test]
    fn an_escape_at_the_very_end_of_a_value_is_decoded() {
        assert_eq!(urldecode("my%20key"), "my key");
        assert_eq!(urldecode("key%20"), "key ");
        assert_eq!(urldecode("%41"), "A");
        assert_eq!(urldecode("50%"), "50%");
        assert_eq!(urldecode("5%2"), "5%2");
        let params = parse_query("keyName=OneBridge%20&userName=bad%2Fry");
        assert_eq!(params["keyName"], "OneBridge ");
        assert_eq!(params["userName"], "bad/ry");
    }

    #[test]
    fn state_compare_needs_the_exact_value() {
        assert!(states_match("abc", Some(&"abc".to_string())));
        assert!(!states_match("abc", Some(&"abd".to_string())));
        assert!(!states_match("abc", Some(&"ab".to_string())));
        assert!(!states_match("abc", None));
    }
}
