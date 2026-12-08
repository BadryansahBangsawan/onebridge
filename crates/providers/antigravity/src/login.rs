//! Login with Google for Antigravity (PRD §5.6.3): a Chrome `--guest` window on the consent
//! page and a loopback callback. The verifier (state), the code and the token never reach the
//! dashboard; callers only see an opaque attempt id.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use ob_core::{
    ChatError, Kind,
    login::{LoginAttempt, LoginFlow, LoginStart, LoginState, NewCredential},
    provider::Loginer,
};
use serde_json::json;
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

use crate::{config::SCOPES, oauth, provider::AntigravityProvider};

const LOGIN_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(crate) struct LoginStore {
    pub(crate) attempts: Arc<Mutex<HashMap<String, Attempt>>>,
    pub(crate) active: Arc<Mutex<Option<String>>>,
}

impl AntigravityProvider {
    /// Inserts an attempt and hands the shared map to the callback task.
    pub(crate) fn login_handle(
        &self,
        id: String,
        attempt: Attempt,
    ) -> Arc<Mutex<HashMap<String, Attempt>>> {
        self.login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, attempt);
        Arc::clone(&self.login.attempts)
    }

    pub(crate) fn set_task(&self, id: &str, task: tokio::task::JoinHandle<()>) {
        if let Some(attempt) = self
            .login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(id)
        {
            attempt.task = Some(task);
        }
    }
}

pub(crate) struct Attempt {
    expires: Instant,
    expires_at_ms: i64,
    result: Option<NewCredential>,
    failed: Option<ChatError>,
    task: Option<JoinHandle<()>>,
    /// Set for a paste-back login: what the pasted address must match and how to exchange it.
    remote: Option<RemoteAttempt>,
}

#[derive(Clone)]
pub(crate) struct RemoteAttempt {
    state: String,
    redirect_uri: String,
    client: reqwest::Client,
    label: Option<String>,
    /// A paste is being exchanged; a second one would spend the same code twice.
    exchanging: bool,
}

impl Clone for Attempt {
    fn clone(&self) -> Self {
        Self {
            expires: self.expires,
            expires_at_ms: self.expires_at_ms,
            result: self.result.clone(),
            failed: self.failed.clone(),
            task: None,
            remote: self.remote.clone(),
        }
    }
}

/// The account a finished Google sign-in becomes.
fn new_credential(
    credential: crate::credential::Credential,
    label: Option<String>,
) -> NewCredential {
    let identity = credential
        .email
        .clone()
        .unwrap_or_else(|| "antigravity-unknown".to_string());
    NewCredential {
        identity,
        secret: credential
            .secret()
            .unwrap_or_else(|_| ob_core::Secret::new(Vec::new())),
        meta: json!({
            "email": credential.email,
            "project_id": credential.project_id,
            "label": label,
        }),
    }
}

impl AntigravityProvider {
    /// One login at a time: refuses while another attempt is still running, and drops
    /// finished or expired attempts.
    fn claim_login_slot(&self, now: Instant) -> Result<(), ChatError> {
        let mut attempts = self
            .login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        attempts.retain(|_, attempt| attempt.expires > now);
        let mut active = self
            .login
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(id) = active.clone() {
            let finished = attempts.get(id.as_str()).is_none_or(|attempt| {
                attempt.result.is_some() || attempt.failed.is_some() || attempt.expires <= now
            });
            if !finished {
                return Err(ChatError::new(
                    Kind::BadRequest,
                    "another Antigravity login is already running",
                )
                .with_code("login_in_progress")
                .with_status(409));
            }
            attempts.remove(&id);
            *active = None;
        }
        Ok(())
    }

    fn set_active(&self, id: &str) {
        *self
            .login
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(id.to_string());
    }
}

fn paste_error(code: &str, message: &str) -> ChatError {
    ChatError::new(Kind::BadRequest, message.to_string())
        .with_code(code)
        .with_status(400)
}

/// The query of a pasted redirect address: the whole address, or just its `?…` part.
fn pasted_query(pasted: &str) -> Option<String> {
    let text = pasted.trim();
    let query = match text.split_once('?') {
        Some((_, query)) => query,
        None if text.contains("code=") || text.contains("error=") => text,
        None => return None,
    };
    let query = query.split('#').next().unwrap_or_default();
    (!query.is_empty()).then(|| query.to_string())
}

/// A loopback port for the paste-back redirect. Nothing listens on it: the browser shows an
/// error page whose address the operator copies. A random port keeps it off any local server.
fn remote_port() -> u16 {
    let bytes = uuid::Uuid::new_v4().into_bytes();
    49_152 + (u16::from_be_bytes([bytes[0], bytes[1]]) % 16_384)
}

#[async_trait]
impl Loginer for AntigravityProvider {
    fn opens_browser(&self) -> bool {
        true
    }

    async fn start(&self, request: LoginStart) -> Result<LoginAttempt, ChatError> {
        // Fail before a listener or browser exists: without the CLI client secret the
        // token exchange can never succeed, and opening a consent window would strand
        // the operator on a page that cannot finish.
        oauth::require_client_secret(&self.config)?;
        let now = Instant::now();
        self.claim_login_slot(now)?;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|error| {
            ChatError::new(Kind::Upstream, format!("loopback listener: {error}"))
        })?;
        let port = listener
            .local_addr()
            .map_err(|error| ChatError::new(Kind::Upstream, error.to_string()))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let state = uuid::Uuid::new_v4().simple().to_string();
        let auth_url = consent_url(&self.config, &redirect_uri, &state);
        self.open_browser(&auth_url).await?;

        let id = uuid::Uuid::new_v4().to_string();
        let expires_at_ms = crate::credential::now_ms() + LOGIN_TTL.as_millis() as i64;
        let attempt = Attempt {
            expires: now + LOGIN_TTL,
            expires_at_ms,
            result: None,
            failed: None,
            task: None,
            remote: None,
        };
        let holder = self.login_handle(id.clone(), attempt);
        let config = self.config.clone();
        let client = self.client_for(request.proxy_url.as_deref())?;
        let label = request.label.clone();
        let task_id = id.clone();
        let task = tokio::spawn(async move {
            let outcome = wait_for_callback(listener, &state).await;
            let outcome = match outcome {
                Ok(code) => oauth::exchange_code(&client, &config, &code, &redirect_uri).await,
                Err(error) => Err(error),
            };
            let mut attempts = holder
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(attempt) = attempts.get_mut(&task_id) {
                match outcome {
                    Ok(credential) => attempt.result = Some(new_credential(credential, label)),
                    Err(error) => attempt.failed = Some(error),
                }
            }
        });
        self.set_task(&id, task);
        self.set_active(&id);

        Ok(LoginAttempt {
            id,
            flow: LoginFlow::Popup,
            expires_at_ms,
        })
    }

    fn signs_in_remotely(&self) -> bool {
        true
    }

    async fn start_remote(&self, request: LoginStart) -> Result<LoginAttempt, ChatError> {
        oauth::require_client_secret(&self.config)?;
        let client = self.client_for(request.proxy_url.as_deref())?;
        let now = Instant::now();
        self.claim_login_slot(now)?;
        let redirect_uri = format!("http://127.0.0.1:{}/callback", remote_port());
        let state = uuid::Uuid::new_v4().simple().to_string();
        let auth_url = consent_url(&self.config, &redirect_uri, &state);
        let id = uuid::Uuid::new_v4().to_string();
        let expires_at_ms = crate::credential::now_ms() + LOGIN_TTL.as_millis() as i64;
        self.login_handle(
            id.clone(),
            Attempt {
                expires: now + LOGIN_TTL,
                expires_at_ms,
                result: None,
                failed: None,
                task: None,
                remote: Some(RemoteAttempt {
                    state,
                    redirect_uri,
                    client,
                    label: request.label,
                    exchanging: false,
                }),
            },
        );
        self.set_active(&id);
        Ok(LoginAttempt {
            id,
            flow: LoginFlow::Redirect { auth_url },
            expires_at_ms,
        })
    }

    async fn complete(&self, attempt_id: &str, pasted: &str) -> Result<(), ChatError> {
        let query = pasted_query(pasted).ok_or_else(|| {
            paste_error(
                "login_paste_invalid",
                "paste the whole address from the browser bar; it starts with http://127.0.0.1",
            )
        })?;
        let params = parse_query(&query);
        let (remote, code) = {
            let mut attempts = self
                .login
                .attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let attempt = attempts.get_mut(attempt_id).ok_or_else(|| {
                ChatError::new(
                    Kind::BadRequest,
                    "this sign-in is no longer running; start again",
                )
                .with_code("login_not_found")
                .with_status(404)
            })?;
            if attempt.result.is_some() || attempt.failed.is_some() {
                return Err(
                    ChatError::new(Kind::BadRequest, "this sign-in already finished")
                        .with_code("login_finished")
                        .with_status(409),
                );
            }
            if attempt.expires <= Instant::now() {
                return Err(ChatError::new(Kind::Auth, "Antigravity login timed out")
                    .with_code("login_timeout"));
            }
            let remote = attempt.remote.as_mut().ok_or_else(|| {
                paste_error(
                    "unsupported",
                    "this sign-in finishes in its own browser window",
                )
            })?;
            if params.get("state") != Some(&remote.state) {
                return Err(paste_error(
                    "login_state_mismatch",
                    "this address belongs to another sign-in; use the link shown here",
                ));
            }
            if let Some(error) = params.get("error") {
                attempt.failed = Some(ChatError::new(
                    Kind::Auth,
                    format!("Google login failed: {error}"),
                ));
                return Ok(());
            }
            let code = params
                .get("code")
                .filter(|code| !code.is_empty())
                .cloned()
                .ok_or_else(|| {
                    paste_error(
                        "login_paste_invalid",
                        "the pasted address carries no sign-in code",
                    )
                })?;
            if remote.exchanging {
                return Err(
                    ChatError::new(Kind::BadRequest, "this sign-in is being finished")
                        .with_code("login_in_progress")
                        .with_status(409),
                );
            }
            remote.exchanging = true;
            (remote.clone(), code)
        };
        let outcome =
            oauth::exchange_code(&remote.client, &self.config, &code, &remote.redirect_uri).await;
        let mut attempts = self
            .login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(attempt) = attempts.get_mut(attempt_id) else {
            return Ok(());
        };
        match outcome {
            Ok(credential) => {
                attempt.result = Some(new_credential(credential, remote.label));
                Ok(())
            }
            Err(error) => {
                attempt.failed = Some(error.clone());
                Err(error)
            }
        }
    }

    async fn poll(&self, attempt_id: &str) -> LoginState {
        let now = Instant::now();
        let attempt = self
            .login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(attempt_id)
            .cloned();
        let Some(attempt) = attempt else {
            return LoginState::Failed(ChatError::new(
                Kind::Auth,
                "unknown Antigravity login attempt",
            ));
        };
        if let Some(result) = attempt.result {
            return LoginState::Done(result);
        }
        if let Some(error) = attempt.failed {
            return LoginState::Failed(error);
        }
        if attempt.expires <= now {
            return LoginState::Failed(
                ChatError::new(Kind::Auth, "Antigravity login timed out")
                    .with_code("login_timeout"),
            );
        }
        LoginState::Pending
    }

    async fn cancel(&self, attempt_id: &str) {
        let removed = self
            .login
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(attempt_id);
        if let Some(attempt) = removed
            && let Some(task) = attempt.task
        {
            task.abort();
        }
        let mut active = self
            .login
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if active.as_deref() == Some(attempt_id) {
            *active = None;
        }
    }

    async fn verify(&self, cred: &NewCredential, proxy_url: Option<&str>) -> Result<(), ChatError> {
        self.breaker.check()?;
        let credential = crate::credential::Credential::from_secret(&cred.secret, &cred.meta)?;
        let client = self.client_for(proxy_url)?;
        let project = crate::onboarding::fetch_project(
            &client,
            &self.config,
            &credential.access_token,
            credential.project_id.as_deref(),
            0,
            &|| self.breaker.check(),
        )
        .await?;
        crush(
            &client,
            &self.config,
            &credential.access_token,
            &project.project_id,
        )
        .await
    }
}

async fn crush(
    client: &reqwest::Client,
    config: &crate::config::AntigravityConfig,
    token: &str,
    project: &str,
) -> Result<(), ChatError> {
    crate::catalog::fetch_available(client, config, token, project, false)
        .await
        .map(|_| ())
}

fn consent_url(
    config: &crate::config::AntigravityConfig,
    redirect_uri: &str,
    state: &str,
) -> String {
    let scopes = SCOPES.join(" ");
    let query = [
        ("client_id", config.client_id.as_str()),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("scope", scopes.as_str()),
        ("access_type", "offline"),
        ("prompt", "consent"),
        ("state", state),
    ]
    .iter()
    .map(|(key, value)| format!("{}={}", key, urlencode(value)))
    .collect::<Vec<_>>()
    .join("&");
    format!("{}?{query}", config.oauth_authorization_url)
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

async fn wait_for_callback(
    listener: TcpListener,
    expected_state: &str,
) -> Result<String, ChatError> {
    let deadline = tokio::time::Instant::now() + LOGIN_TTL;
    loop {
        let accepted = tokio::time::timeout_at(deadline, listener.accept()).await;
        let (mut stream, _) = accepted
            .map_err(|_| {
                ChatError::new(Kind::Auth, "Antigravity login timed out").with_code("login_timeout")
            })?
            .map_err(|error| ChatError::new(Kind::Upstream, format!("loopback accept: {error}")))?;
        let request = read_request(&mut stream).await;
        let Some((path, query)) = request else {
            respond(&mut stream, 400, "Bad request").await;
            continue;
        };
        if path != "/callback" {
            respond(&mut stream, 404, "Not found").await;
            continue;
        }
        let params = parse_query(&query);
        if params.get("state").map(String::as_str) != Some(expected_state) {
            respond(&mut stream, 400, "State mismatch").await;
            continue;
        }
        if let Some(error) = params.get("error") {
            respond(&mut stream, 400, "Login was cancelled").await;
            return Err(ChatError::new(
                Kind::Auth,
                format!("Google login failed: {error}"),
            ));
        }
        let Some(code) = params.get("code") else {
            respond(&mut stream, 400, "Missing code").await;
            continue;
        };
        respond(
            &mut stream,
            200,
            "Login complete. You can close this window.",
        )
        .await;
        return Ok(code.clone());
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    use tokio::io::AsyncReadExt;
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
    let _method = parts.next()?;
    let target = parts.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    Some((path.to_string(), query.to_string()))
}

async fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let body =
        format!("<!doctype html><meta charset=\"utf-8\"><title>OneBridge</title><p>{message}</p>");
    let response = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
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
    let mut out = Vec::with_capacity(value.len());
    let bytes = value.as_bytes();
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
                    out.push(bytes[index]);
                }
            }
            byte => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl AntigravityProvider {
    /// Opens the consent page in an isolated Chrome guest window (PRD §5.6.3): `--guest`, never
    /// `--enable-automation`, `--remote-debugging-pipe` or `--headless`.
    pub(crate) async fn open_browser(&self, url: &str) -> Result<(), ChatError> {
        let mut command = if let Some(custom) = &self.config.browser_command {
            let mut command = tokio::process::Command::new("sh");
            command
                .arg("-c")
                .arg(format!("{} '{}'", custom, url.replace('\'', "'\\''")));
            command
        } else if let Some(chrome) = chrome_path() {
            let mut command = tokio::process::Command::new(chrome);
            command
                .arg("--guest")
                .arg("--no-first-run")
                .arg("--no-default-browser-check")
                .arg("--new-window")
                .arg(url);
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
            .map_err(|error: std::io::Error| {
                ChatError::new(Kind::BadRequest, format!("cannot open a browser: {error}"))
                    .with_code("browser_unavailable")
            })
    }
}

fn chrome_path() -> Option<&'static str> {
    const CANDIDATES: &[&str] = &[
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ];
    CANDIDATES
        .iter()
        .copied()
        .find(|path| std::path::Path::new(path).exists())
}
