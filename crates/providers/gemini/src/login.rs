//! Login with Google (PRD §5.6.3): an isolated headed Chrome profile, CDP cookie capture, and
//! the same bootstrap/models/quota verification a pasted cookie gets.
//!
//! The browser and its CDP client sit behind [`BrowserLauncher`] / [`BrowserSession`] so the
//! tests drive a fake. The real path follows gsb `internal/cookies/isolated_login.go`: a
//! disposable `0700` profile, no `--enable-automation`/`--headless`/`--guest`, DBSC disabled
//! so `/RotateCookies` keeps working after import, cookies only in memory, and the profile and
//! process removed when the attempt ends.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use async_trait::async_trait;
use base64::Engine;
use bytes::BytesMut;
use ob_core::{ChatError, Kind};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::{Child, Command},
    time::{Instant, sleep, timeout},
};

use crate::{
    client::USER_AGENT,
    config::GeminiConfig,
    cookies::{Credential, ESSENTIAL_NAMES},
};

/// The stable Chrome flags. Never `--enable-automation`, `--remote-debugging-pipe`,
/// `--headless`, or `--guest`: Google rejects sign-in with “This browser or app may not be
/// secure”. DBSC is disabled so the captured session stays renewable from a plain cookie jar.
pub fn chrome_args(profile: &Path, port: u16) -> Vec<String> {
    vec![
        format!("--user-data-dir={}", profile.display()),
        "--remote-debugging-address=127.0.0.1".to_string(),
        format!("--remote-debugging-port={port}"),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-features=DeviceBoundSessionCredentials,BoundSessionCredentials,EnableBoundSessionCredentials,DeviceBoundSessions,DeviceBoundSessionsFederatedRegistration,DeviceBoundSessionsForRestrictedSites".to_string(),
        "--new-window".to_string(),
        "https://gemini.google.com/app".to_string(),
    ]
}

/// One CDP cookie, enough to feed the canonical jar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserCookies {
    pub cookie_header: String,
    pub user_agent: String,
}

#[async_trait]
pub trait BrowserSession: Send + Sync {
    /// `Ok(None)` means “not signed in yet”; `Ok(Some(_))` means the jar is stable enough.
    async fn poll(&self, port: u16) -> Result<Option<BrowserCookies>, ChatError>;
    /// True once the user closed the browser window.
    fn exited(&self) -> bool;
    async fn close(&mut self);
}

#[async_trait]
pub trait BrowserLauncher: Send + Sync {
    async fn launch(&self, profile: &Path, port: u16)
    -> Result<Box<dyn BrowserSession>, ChatError>;
}

/// The production launcher: the installed stable Chrome, headed, on a loopback CDP port.
pub struct ChromeLauncher;

#[async_trait]
impl BrowserLauncher for ChromeLauncher {
    async fn launch(
        &self,
        profile: &Path,
        port: u16,
    ) -> Result<Box<dyn BrowserSession>, ChatError> {
        let binary = chrome_binary().ok_or_else(|| {
            ChatError::new(
                Kind::BadRequest,
                "no Chromium/Chrome browser binary found on this machine",
            )
            .with_code("browser_not_found")
            .with_status(404)
        })?;
        let child = Command::new(binary)
            .args(chrome_args(profile, port))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                ChatError::new(Kind::Upstream, format!("launch browser failed: {error}"))
                    .with_code("browser_launch_failed")
                    .with_status(500)
            })?;
        // Give Chrome a moment to open its debugging socket before the first poll.
        sleep(Duration::from_millis(300)).await;
        Ok(Box::new(RealSession {
            child: Some(child),
            stable_since: std::sync::Mutex::new(None),
            first_ready: std::sync::Mutex::new(None),
            last_header: std::sync::Mutex::new(String::new()),
        }))
    }
}

struct RealSession {
    child: Option<Child>,
    stable_since: std::sync::Mutex<Option<Instant>>,
    first_ready: std::sync::Mutex<Option<Instant>>,
    last_header: std::sync::Mutex<String>,
}

#[async_trait]
impl BrowserSession for RealSession {
    async fn poll(&self, port: u16) -> Result<Option<BrowserCookies>, ChatError> {
        let Some((cookie_header, user_agent, ready)) = poll_cdp(port).await? else {
            return Ok(None);
        };
        let _ = ready;
        if cookie_header.is_empty() {
            return Ok(None);
        }
        let mut first = self.first_ready.lock().unwrap_or_else(|e| e.into_inner());
        if first.is_none() {
            *first = Some(Instant::now());
        }
        let mut last = self.last_header.lock().unwrap_or_else(|e| e.into_inner());
        let mut stable = self.stable_since.lock().unwrap_or_else(|e| e.into_inner());
        if *last != cookie_header {
            *last = cookie_header.clone();
            *stable = Some(Instant::now());
            return Ok(None);
        }
        let stable_enough =
            stable.is_some_and(|since| since.elapsed() >= Duration::from_millis(1800));
        let grace_over = first.is_some_and(|since| since.elapsed() >= Duration::from_secs(12));
        if stable_enough || grace_over {
            return Ok(Some(BrowserCookies {
                cookie_header,
                user_agent,
            }));
        }
        Ok(None)
    }

    fn exited(&self) -> bool {
        self.child.is_none()
    }

    async fn close(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

/// Picks the best Google domain cookie set. `.google.com` wins over a narrower origin, then
/// the set carrying the most essential names. Base readiness requires SAPISID,
/// `__Secure-1PSID` and `__Secure-1PSIDTS`; rotation readiness adds OSID/SIDCC and the
/// `__Secure-*PSIDTS` pair.
pub fn select_google_cookies(cookies: &[BrowserCookie]) -> (String, bool, bool) {
    let google = cookies
        .iter()
        .filter(|cookie| is_google_cookie_domain(&cookie.domain) && !cookie.value.is_empty())
        .collect::<Vec<_>>();
    let mut domains: Vec<&str> = google.iter().map(|cookie| cookie.domain.as_str()).collect();
    domains.sort_unstable();
    domains.dedup();
    let mut best: Option<(usize, usize, Vec<&BrowserCookie>)> = None;
    for domain in domains {
        let set = google
            .iter()
            .filter(|cookie| cookie.domain == domain)
            .copied()
            .collect::<Vec<_>>();
        let score = set
            .iter()
            .filter(|cookie| ESSENTIAL_NAMES.contains(&cookie.name.as_str()))
            .count();
        let domain_score = usize::from(domain == ".google.com" || domain == "google.com");
        let candidate = (domain_score, score, set);
        if best
            .as_ref()
            .is_none_or(|best| (candidate.0, candidate.1) > (best.0, best.1))
        {
            best = Some(candidate);
        }
    }
    let Some((_, _, set)) = best else {
        return (String::new(), false, false);
    };
    let mut values = std::collections::HashMap::new();
    for cookie in set {
        values
            .entry(cookie.name.as_str())
            .or_insert(cookie.value.as_str());
    }
    let base_ready = values.contains_key("SAPISID")
        && values.contains_key("__Secure-1PSID")
        && values.contains_key("__Secure-1PSIDTS");
    let rot_ready = values.contains_key("OSID")
        && values.contains_key("SIDCC")
        && values.contains_key("__Secure-1PSIDCC")
        && values.contains_key("__Secure-3PSIDTS");
    let header = ESSENTIAL_NAMES
        .iter()
        .filter_map(|name| values.get(name).map(|value| format!("{name}={value}")))
        .collect::<Vec<_>>()
        .join("; ");
    (header, base_ready, rot_ready)
}

fn is_google_cookie_domain(domain: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    domain == "google.com"
        || domain.ends_with(".google.com")
        || domain == "googleusercontent.com"
        || domain.ends_with(".googleusercontent.com")
}

/// Verifies a captured cookie header through the normal bootstrap/models/quota path and
/// returns the credential to save plus the Google email used for dedupe.
pub async fn verify_cookies(
    client: &wreq::Client,
    config: &GeminiConfig,
    cookie_header: &str,
) -> Result<(Credential, String), ChatError> {
    let secret = ob_core::Secret::new(cookie_header.as_bytes().to_vec());
    let mut credential = Credential::from_secret(&secret)?;
    credential.jar.require_core()?;
    let mut jar = credential.jar.clone();
    let boot =
        crate::bootstrap::bootstrap(client, config, &mut jar, credential.auth_user, None).await?;
    let req_counter = std::sync::atomic::AtomicI64::new(
        config
            .initial_req_id
            .unwrap_or_else(crate::default_initial_req_id),
    );
    let models_req_id =
        req_counter.fetch_add(100_000, std::sync::atomic::Ordering::Relaxed) + 100_000;
    let models = crate::catalog::fetch_models(
        client,
        config,
        &mut jar,
        &boot.tokens,
        credential.auth_user,
        models_req_id,
    )
    .await?;
    if models.is_empty() {
        return Err(ChatError::new(
            Kind::Upstream,
            "gemini returned an empty model registry for this cookie",
        )
        .with_code("empty_catalog")
        .with_status(502));
    }
    let quota = crate::catalog::fetch_quota(
        client,
        config,
        &mut jar,
        &boot.tokens,
        credential.auth_user,
        &req_counter,
    )
    .await?;
    let _ = quota;
    let email = boot.email.or(credential.email.clone()).ok_or_else(|| {
        ChatError::new(
            Kind::Upstream,
            "google did not report the account email after login",
        )
        .with_code("login_identity_missing")
        .with_status(502)
    })?;
    credential.jar = jar;
    credential.tokens = Some(boot.tokens);
    credential.email = Some(email.clone());
    Ok((credential, email))
}

fn chrome_binary() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        for path in [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ] {
            let path = PathBuf::from(path);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        for root in [
            std::env::var_os("ProgramFiles"),
            std::env::var_os("LOCALAPPDATA"),
        ]
        .into_iter()
        .flatten()
        {
            let path = PathBuf::from(root).join("Google\\Chrome\\Application\\chrome.exe");
            if path.is_file() {
                return Some(path);
            }
        }
    }
    let names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "brave-browser",
    ];
    for name in names {
        if let Ok(path) = which(name) {
            return Some(path);
        }
    }
    None
}

fn which(name: &str) -> Result<PathBuf, ()> {
    let path = std::env::var_os("PATH").ok_or(())?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(())
}

/// Reads `/json/version` and `/json/list`, then asks CDP for the cookie jar. Only a page on
/// `https://gemini.google.com/` counts as signed in.
async fn poll_cdp(port: u16) -> Result<Option<(String, String, bool)>, ChatError> {
    let Some(version) = http_get_json(port, "/json/version").await else {
        return Ok(None);
    };
    let user_agent = version
        .get("User-Agent")
        .and_then(Value::as_str)
        .unwrap_or(USER_AGENT)
        .to_string();
    let ws_url = version
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let Some(list) = http_get_json(port, "/json/list").await else {
        return Ok(None);
    };
    let Some(targets) = list.as_array() else {
        return Ok(None);
    };
    let mut page_ws = String::new();
    let mut on_app = false;
    for target in targets {
        let url = target
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if url.starts_with("https://gemini.google.com/") && !url.contains("accounts.google.com") {
            on_app = true;
            if page_ws.is_empty() {
                page_ws = target
                    .get("webSocketDebuggerUrl")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
            }
        }
    }
    if !on_app {
        return Ok(None);
    }
    let endpoint = if ws_url.is_empty() {
        page_ws.clone()
    } else {
        ws_url
    };
    if !valid_ws_endpoint(&endpoint, port) {
        return Ok(None);
    }
    let Some(cookies) = cdp_cookies(&endpoint, port).await else {
        return Ok(None);
    };
    let (header, base, _rot) = select_google_cookies(&cookies);
    if !base {
        return Ok(None);
    }
    Ok(Some((header, user_agent, base)))
}

fn valid_ws_endpoint(raw: &str, port: u16) -> bool {
    let Some(rest) = raw.strip_prefix("ws://") else {
        return false;
    };
    let Some((authority, path)) = rest.split_once('/') else {
        return false;
    };
    authority == format!("127.0.0.1:{port}")
        && path.starts_with("devtools/")
        && !raw.contains('?')
        && !raw.contains('#')
}

async fn cdp_cookies(endpoint: &str, port: u16) -> Option<Vec<BrowserCookie>> {
    let payload = r#"{"id":1,"method":"Storage.getCookies"}"#;
    if let Some(reply) = cdp_ws_call(endpoint, payload).await
        && let Some(cookies) = parse_cdp_cookies(&reply)
    {
        return Some(cookies);
    }
    // Some Chrome builds only expose Network.getAllCookies on the page target. Retry the
    // page endpoint too, as gsb does.
    let list = http_get_json(port, "/json/list").await?;
    let page = list.as_array()?.iter().find_map(|target| {
        let url = target.get("url")?.as_str()?;
        (url.starts_with("https://gemini.google.com/"))
            .then(|| {
                target
                    .get("webSocketDebuggerUrl")?
                    .as_str()
                    .map(str::to_string)
            })
            .flatten()
    })?;
    let reply = cdp_ws_call(&page, r#"{"id":1,"method":"Network.getAllCookies"}"#).await?;
    parse_cdp_cookies(&reply)
}

fn parse_cdp_cookies(reply: &[u8]) -> Option<Vec<BrowserCookie>> {
    let value: Value = serde_json::from_slice(reply).ok()?;
    let cookies = value.get("result")?.get("cookies")?.as_array()?;
    let mut out = Vec::new();
    for cookie in cookies {
        let name = cookie.get("name").and_then(Value::as_str)?;
        let value = cookie
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let domain = cookie
            .get("domain")
            .and_then(Value::as_str)
            .unwrap_or_default();
        out.push(BrowserCookie {
            name: name.to_string(),
            value: value.to_string(),
            domain: domain.to_string(),
        });
    }
    Some(out)
}

async fn http_get_json(port: u16, path: &str) -> Option<Value> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut buffer = Vec::new();
    timeout(Duration::from_secs(2), stream.read_to_end(&mut buffer))
        .await
        .ok()?
        .ok()?;
    let text = String::from_utf8_lossy(&buffer);
    let (_, body) = text.split_once("\r\n\r\n")?;
    serde_json::from_str(body).ok()
}

/// Reads exactly `buf.len()` bytes with the same 2 s bound as the frame header, so a stalled
/// CDP socket cannot hang the login poll task after announcing a frame.
async fn read_frame_bytes(stream: &mut TcpStream, buf: &mut [u8]) -> Option<()> {
    timeout(Duration::from_secs(2), stream.read_exact(buf))
        .await
        .ok()?
        .ok()
        .map(|_| ())
}

async fn cdp_ws_call(endpoint: &str, payload: &str) -> Option<Vec<u8>> {
    let (authority, path) = endpoint.strip_prefix("ws://")?.split_once('/')?;
    let mut stream = TcpStream::connect(authority).await.ok()?;
    let mut key = [0u8; 16];
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = (index as u8).wrapping_mul(37).wrapping_add(11);
    }
    let key = base64::engine::general_purpose::STANDARD.encode(key);
    let request = format!(
        "GET /{path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut buffer = Vec::new();
    let header_end = loop {
        let mut chunk = [0u8; 1024];
        let read = timeout(Duration::from_secs(2), stream.read(&mut chunk))
            .await
            .ok()?
            .ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(index) = find_bytes(&buffer, b"\r\n\r\n") {
            break index + 4;
        }
    };
    let status = String::from_utf8_lossy(&buffer[..header_end]);
    if !status.contains(" 101 ") {
        return None;
    }
    write_ws_frame(&mut stream, payload.as_bytes()).await.ok()?;
    let mut assembled = BytesMut::new();
    loop {
        let mut header = [0u8; 2];
        timeout(Duration::from_secs(2), stream.read_exact(&mut header))
            .await
            .ok()?
            .ok()?;
        let opcode = header[0] & 0x0f;
        let fin = header[0] & 0x80 != 0;
        let mut length = u64::from(header[1] & 0x7f);
        if length == 126 {
            let mut ext = [0u8; 2];
            read_frame_bytes(&mut stream, &mut ext).await?;
            length = u64::from(u16::from_be_bytes(ext));
        } else if length == 127 {
            let mut ext = [0u8; 8];
            read_frame_bytes(&mut stream, &mut ext).await?;
            length = u64::from_be_bytes(ext);
        }
        if length > 16 * 1024 * 1024 {
            return None;
        }
        let mut data = vec![0u8; length as usize];
        read_frame_bytes(&mut stream, &mut data).await?;
        match opcode {
            0x08 => return None,
            0x09 => {
                write_ws_frame_op(&mut stream, 0x8a, &data).await.ok()?;
            }
            0x01 | 0x02 => {
                assembled.clear();
                assembled.extend_from_slice(&data);
                if fin {
                    return Some(assembled.to_vec());
                }
            }
            0x00 => {
                assembled.extend_from_slice(&data);
                if fin {
                    return Some(assembled.to_vec());
                }
            }
            _ => {}
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn write_ws_frame(stream: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
    write_ws_frame_op(stream, 0x81, payload).await
}

async fn write_ws_frame_op(
    stream: &mut TcpStream,
    opcode: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut frame = vec![opcode];
    let mask = [0x31u8, 0x7a, 0x11, 0x5c];
    match payload.len() {
        length if length < 126 => frame.push(0x80 | length as u8),
        length if length <= 65535 => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        }
        length => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(&mask);
    for (index, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[index % 4]);
    }
    stream.write_all(&frame).await
}

/// Creates the disposable profile with owner-only permissions.
pub fn temp_profile() -> Result<PathBuf, ChatError> {
    let path =
        std::env::temp_dir().join(format!("onebridge-gemini-login-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("create temporary browser profile: {error}"),
        )
        .with_code("login_profile_failed")
        .with_status(500)
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(path)
}

pub fn free_port() -> Result<u16, ChatError> {
    let listener =
        std::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).map_err(|error| {
            ChatError::new(Kind::Upstream, format!("allocate local CDP port: {error}"))
                .with_code("login_port_failed")
                .with_status(500)
        })?;
    let port = listener
        .local_addr()
        .map_err(|error| {
            ChatError::new(Kind::Upstream, format!("read local CDP port: {error}"))
                .with_code("login_port_failed")
                .with_status(500)
        })?
        .port();
    drop(listener);
    Ok(port)
}

pub fn login_metadata(email: &str, user_agent: &str) -> Value {
    json!({
        "email": email,
        "user_agent": user_agent,
        "login": "google_popup"
    })
}

pub async fn cleanup_profile(profile: &Path, session: Option<&mut Box<dyn BrowserSession>>) {
    if let Some(session) = session {
        session.close().await;
    }
    let _ = std::fs::remove_dir_all(profile);
}

/// Kept for callers that need to distinguish “still waiting” from an ended browser.
pub fn timeout_error() -> ChatError {
    ChatError::new(Kind::BadRequest, "the Google login window timed out")
        .with_code("login_timeout")
        .with_status(408)
}

pub fn cancelled_error() -> ChatError {
    ChatError::new(Kind::BadRequest, "the Google login was cancelled")
        .with_code("login_cancelled")
        .with_status(409)
}

pub fn busy_error() -> ChatError {
    ChatError::new(Kind::BadRequest, "another Google login is already running")
        .with_code("login_busy")
        .with_status(409)
}

/// Kept so the trait's `Expires at` value has one source of truth.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn cookie(name: &str, value: &str, domain: &str) -> BrowserCookie {
        BrowserCookie {
            name: name.to_string(),
            value: value.to_string(),
            domain: domain.to_string(),
        }
    }

    #[test]
    fn chrome_flags_match_the_gsb_isolation_contract() {
        let args = chrome_args(Path::new("/tmp/profile"), 9222);
        assert!(args.contains(&"--user-data-dir=/tmp/profile".to_string()));
        assert!(args.contains(&"--remote-debugging-address=127.0.0.1".to_string()));
        assert!(args.contains(&"--remote-debugging-port=9222".to_string()));
        assert!(args.contains(&"--no-first-run".to_string()));
        assert!(args.contains(&"--no-default-browser-check".to_string()));
        assert!(args.contains(&"--new-window".to_string()));
        assert_eq!(args.last().unwrap(), "https://gemini.google.com/app");
        let features = args
            .iter()
            .find(|arg| arg.starts_with("--disable-features="))
            .unwrap();
        for feature in [
            "DeviceBoundSessionCredentials",
            "BoundSessionCredentials",
            "EnableBoundSessionCredentials",
            "DeviceBoundSessions",
            "DeviceBoundSessionsFederatedRegistration",
            "DeviceBoundSessionsForRestrictedSites",
        ] {
            assert!(features.contains(feature), "{feature} missing");
        }
        for forbidden in [
            "--headless",
            "--guest",
            "--enable-automation",
            "--remote-debugging-pipe",
        ] {
            assert!(!args.iter().any(|arg| arg == forbidden));
        }
    }

    #[test]
    fn cookie_selection_requires_the_core_groups_and_the_rotation_set() {
        let base = [
            ("SAPISID", "sapisid"),
            ("__Secure-1PSID", "s1"),
            ("__Secure-1PSIDTS", "s1ts"),
        ];
        let mut cookies = base
            .iter()
            .map(|(name, value)| cookie(name, value, ".google.com"))
            .collect::<Vec<_>>();
        let (header, ready, rot) = select_google_cookies(&cookies);
        assert!(ready);
        assert!(!rot);
        assert!(header.starts_with("SAPISID=sapisid;"));
        assert!(header.contains("__Secure-1PSID=s1"));
        for (name, value) in [
            ("OSID", "osid"),
            ("SIDCC", "sidcc"),
            ("__Secure-1PSIDCC", "s1cc"),
            ("__Secure-3PSIDTS", "s3ts"),
        ] {
            cookies.push(cookie(name, value, ".google.com"));
        }
        let (_, ready, rot) = select_google_cookies(&cookies);
        assert!(ready && rot);
        let (_, ready, _) = select_google_cookies(&[cookie("SAPISID", "x", ".google.com")]);
        assert!(!ready);
        assert!(!select_google_cookies(&[cookie("SAPISID", "x", "evil.example.com")]).1);
    }

    #[test]
    fn selection_prefers_dot_google_com_over_narrower_domains() {
        let cookies = vec![
            cookie("SAPISID", "narrow", "gemini.google.com"),
            cookie("SAPISID", "wide", ".google.com"),
            cookie("__Secure-1PSID", "wide1", ".google.com"),
            cookie("__Secure-1PSIDTS", "wide2", ".google.com"),
        ];
        let (header, ready, _) = select_google_cookies(&cookies);
        assert!(ready);
        assert!(header.contains("SAPISID=wide"));
        assert!(!header.contains("narrow"));
    }

    #[test]
    fn login_errors_are_409_or_408_with_a_stable_code() {
        assert_eq!(busy_error().upstream_status, Some(409));
        assert_eq!(busy_error().code.as_deref(), Some("login_busy"));
        assert_eq!(timeout_error().upstream_status, Some(408));
        assert_eq!(cancelled_error().code.as_deref(), Some("login_cancelled"));
    }

    #[tokio::test]
    async fn cdp_frame_body_reads_time_out_too() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request).await;
            socket
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
                )
                .await
                .unwrap();
            // Wait for the client's own frame, so the handshake and this header cannot
            // arrive in one read and lose the frame header bytes.
            let mut sent = [0u8; 64];
            let _ = socket.read(&mut sent).await;
            // A 126-byte frame announces its extended length next, then the socket stalls.
            socket.write_all(&[0x81, 126]).await.unwrap();
            sleep(Duration::from_secs(10)).await;
        });
        let started = Instant::now();
        let reply = timeout(
            Duration::from_secs(5),
            cdp_ws_call(&format!("ws://127.0.0.1:{port}/devtools/page/x"), "{}"),
        )
        .await
        .expect("cdp_ws_call read past the frame header without a timeout");
        assert!(reply.is_none());
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "took {:?}",
            started.elapsed()
        );
    }
}
