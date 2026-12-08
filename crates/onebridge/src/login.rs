//! `onebridge login <provider>` (PRD §5.6.3): drives a login on the local instance over
//! loopback and optionally saves the finished account on a peer.
//!
//! The CLI never sees the credential: it prints the confirmation code or link, waits for the
//! server's attempt, and reports the account. Ctrl-C deletes the attempt so the server can
//! close a Chrome window or release a FreePi login slot.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use reqwest::{Client, RequestBuilder, Response};
use serde_json::{Value, json};

use crate::{
    cli::{Cli, Command},
    config::Config,
};

pub struct LoginArgs {
    pub provider: String,
    pub peer: Option<String>,
    pub label: Option<String>,
    pub group: Option<String>,
    pub proxy_url: Option<String>,
}

/// `onebridge login …`: loads this instance's config, runs the flow, and maps Ctrl-C to the
/// cancel route.
pub fn run(cli: &Cli, args: LoginArgs) -> Result<()> {
    let config = Config::load(cli, None)?;
    let base = base_url(&config.host.value, config.port.value);
    let admin_key = config
        .admin_key
        .value
        .as_ref()
        .map(|key| String::from_utf8_lossy(key.expose()).trim().to_string())
        .filter(|key| !key.is_empty());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let client = http_client()?;
        let attempt: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&attempt);
        tokio::select! {
            result = perform(&client, &base, admin_key.as_deref(), &args, Some(slot)) => result,
            _ = tokio::signal::ctrl_c() => {
                let id = attempt.lock().ok().and_then(|mut slot| slot.take());
                if let Some(id) = id {
                    let url = format!("{base}/api/admin/login/{id}");
                    let _ = send(admin_key.as_deref(), client.delete(url))
                        .await;
                }
                bail!("login cancelled");
            }
        }
    })
}

/// The HTTP flow, without signal handling so a test can drive it against a fake instance.
pub async fn perform(
    client: &Client,
    base: &str,
    admin_key: Option<&str>,
    args: &LoginArgs,
    attempt: Option<Arc<Mutex<Option<String>>>>,
) -> Result<()> {
    let target_peer = match args.peer.as_deref() {
        Some(peer) => Some(resolve_peer(client, base, admin_key, peer).await?),
        None => None,
    };
    let body = json!({
        "provider": args.provider,
        "target_peer": target_peer,
        "label": args.label,
        "group": args.group,
        "proxy_url": args.proxy_url,
    });
    let response = send(
        admin_key,
        client
            .post(format!("{base}/api/admin/login/start"))
            .json(&body),
    )
    .await?;
    let start = answer(response, "start the login").await?;
    let id = start["id"]
        .as_str()
        .context("the instance returned no login id")?
        .to_string();
    if let Some(slot) = &attempt
        && let Ok(mut slot) = slot.lock()
    {
        *slot = Some(id.clone());
    }

    match start["flow"].as_str().unwrap_or_default() {
        "device_code" => println!(
            "Open {} and enter the code {}.",
            start["verification_url"]
                .as_str()
                .unwrap_or("the provider page"),
            start["user_code"].as_str().unwrap_or("-")
        ),
        "connect_url" => println!(
            "Open {} and confirm the code {}.",
            start["connect_url"].as_str().unwrap_or("the provider page"),
            start["confirm_code"].as_str().unwrap_or("-")
        ),
        "popup" => println!(
            "{}",
            start["message"]
                .as_str()
                .unwrap_or("A Chrome window opened on this machine; finish signing in there.")
        ),
        "redirect" => {
            println!(
                "Open this link in any browser and sign in:\n{}\nGoogle then sends the browser to an address that does not load (http://127.0.0.1:…). Paste that whole address here and press Enter:",
                start["auth_url"].as_str().unwrap_or("the sign-in page")
            );
            let pasted = tokio::task::spawn_blocking(|| {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line).map(|_| line)
            })
            .await
            .context("reading the pasted address")??;
            let response = send(
                admin_key,
                client
                    .post(format!("{base}/api/admin/login/{id}/complete"))
                    .json(&json!({"redirect_url": pasted.trim()})),
            )
            .await?;
            if !response.status().is_success() {
                answer(response, "finish the sign-in").await?;
            }
        }
        _ => {}
    }

    let interval = start["interval_ms"]
        .as_u64()
        .unwrap_or(2000)
        .clamp(200, 60_000);
    let expires_at = start["expires_at_ms"].as_i64().unwrap_or(i64::MAX);
    loop {
        if now_ms() >= expires_at {
            bail!("the login expired before it finished");
        }
        tokio::time::sleep(Duration::from_millis(interval)).await;
        let response = send(
            admin_key,
            client.get(format!("{base}/api/admin/login/{id}")),
        )
        .await?;
        let value = answer(response, "read the login").await?;
        match value["state"].as_str().unwrap_or_default() {
            "done" => {
                let account = value["account_id"].as_str().unwrap_or("unknown");
                if target_peer.is_some() {
                    println!("Signed in. Account {account} saved on the peer.");
                } else {
                    println!("Signed in. Account {account} saved on this host.");
                }
                return Ok(());
            }
            "pending" => {}
            "cancelled" => bail!("the login was cancelled"),
            "expired" => bail!("the login expired before it finished"),
            "failed" => {
                let code = value
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .unwrap_or("login_failed");
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("the provider rejected the login");
                bail!("login failed: {code}: {message}");
            }
            other => bail!("unexpected login state `{other}`"),
        }
    }
}

/// The instance binds the configured host; a wildcard bind is reached over loopback.
pub fn base_url(host: &str, port: u16) -> String {
    let host = host.trim();
    if host.starts_with("http://") || host.starts_with("https://") {
        return host.trim_end_matches('/').to_string();
    }
    let host = match host {
        "" | "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
        other => other,
    };
    format!("http://{host}:{port}")
}

/// `--peer` takes an id or a name; the server route takes the id.
async fn resolve_peer(
    client: &Client,
    base: &str,
    admin_key: Option<&str>,
    wanted: &str,
) -> Result<String> {
    let wanted = wanted.trim();
    let response = send(admin_key, client.get(format!("{base}/api/admin/peers")))
        .await
        .with_context(|| format!("cannot reach OneBridge at {base}"))?;
    let value = answer(response, "list the peers").await?;
    let peers = value.as_array().cloned().unwrap_or_default();
    let found = peers
        .iter()
        .find(|peer| peer["id"].as_str() == Some(wanted) || peer["name"].as_str() == Some(wanted));
    match found.and_then(|peer| peer["id"].as_str()) {
        Some(id) => Ok(id.to_string()),
        None => {
            let names: Vec<&str> = peers
                .iter()
                .map(|peer| peer["name"].as_str().unwrap_or("-"))
                .collect();
            bail!(
                "no peer with id or name `{wanted}`; configured peers: {}",
                if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                }
            )
        }
    }
}

fn http_client() -> Result<Client> {
    // A provider start can spend up to 20 s on a connect attempt before its device-code
    // fallback; the status polls themselves are tiny.
    Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .context("cannot build the HTTP client")
}

async fn send(admin_key: Option<&str>, request: RequestBuilder) -> Result<Response> {
    let request = match admin_key {
        Some(key) => request.bearer_auth(key),
        None => request,
    };
    request
        .send()
        .await
        .context("the OneBridge instance did not answer")
}

async fn answer(response: Response, action: &str) -> Result<Value> {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| {
                value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| text.trim().to_string());
        bail!(
            "could not {action} (HTTP {}): {}",
            status.as_u16(),
            if message.is_empty() {
                "no message"
            } else {
                message.as_str()
            }
        );
    }
    serde_json::from_str(&text).context("the instance answered with invalid JSON")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Builds the args from a parsed command; `main` calls it so the match arm stays tiny.
pub fn args_from(command: Command) -> LoginArgs {
    match command {
        Command::Login {
            provider,
            peer,
            label,
            group,
            proxy_url,
        } => LoginArgs {
            provider,
            peer,
            label,
            group,
            proxy_url,
        },
        _ => unreachable!("args_from is only called for Command::Login"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    #[test]
    fn wildcard_bind_is_reached_over_loopback() {
        assert_eq!(base_url("0.0.0.0", 20140), "http://127.0.0.1:20140");
        assert_eq!(base_url("::", 20140), "http://127.0.0.1:20140");
        assert_eq!(base_url("127.0.0.1", 20191), "http://127.0.0.1:20191");
        assert_eq!(
            base_url("https://onebridge.example/", 1),
            "https://onebridge.example"
        );
    }

    /// Minimal HTTP/1.1 admin: answers `/login/start`, then one pending poll and one done.
    async fn fake_instance(listener: TcpListener, seen: Arc<AtomicUsize>) {
        let responses = [
            (
                "POST /api/admin/login/start",
                r#"{"id":"login-1","flow":"device_code","verification_url":"https://example.test/device","user_code":"ABCD-EFGH","confirm_code":null,"connect_url":null,"expires_at_ms":99999999999999,"interval_ms":200,"target_peer":null}"#,
            ),
            (
                "GET /api/admin/login/login-1",
                r#"{"id":"login-1","state":"pending","target_peer":null}"#,
            ),
            (
                "GET /api/admin/login/login-1",
                r#"{"id":"login-1","state":"done","account_id":"acc_done","target_peer":null}"#,
            ),
        ];
        for (expected, body) in responses {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buffer = vec![0u8; 8192];
            let read = stream.read(&mut buffer).await.expect("read");
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            assert!(
                request.starts_with(expected),
                "expected {expected}, got {request}"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.expect("write");
            seen.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn login_prints_the_code_polls_and_reports_the_account() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(AtomicUsize::new(0));
        let server = tokio::spawn(fake_instance(listener, Arc::clone(&seen)));
        let client = http_client().unwrap();
        let args = LoginArgs {
            provider: "freecode".to_string(),
            peer: None,
            label: None,
            group: None,
            proxy_url: None,
        };
        perform(&client, &base, Some("admin-test"), &args, None)
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(seen.load(Ordering::SeqCst), 3);
    }
}
