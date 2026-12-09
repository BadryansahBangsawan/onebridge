//! Supervised SSH tunnels (v0.1.21 feature 4, contract "Tunnel").
//!
//! One supervisor owns every enabled tunnel. It spawns `ssh -N`, reads the handshake from
//! ssh's own verbose marker, and reconnects with capped exponential backoff and jitter. A
//! `share` tunnel clears a stale remote listener on that port before every (re)connect, the
//! same idea as `~/.agents/onebridge/agy-egress-tunnel.sh`, without a shell: the alias is
//! validated and only an integer port reaches the remote command string.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ob_server::surface::egress::{TunnelController, TunnelRuntime, valid_ssh_host};
use ob_server::surface::now_ms;
use ob_store::{EgressTunnelRow, Store};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const BACKOFF_BASE_MS: u64 = 1_000;
const BACKOFF_CAP_MS: u64 = 60_000;
/// A share reconnect clears the stale remote listener within this window.
const CLEAR_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
pub struct TunnelConfig {
    /// `ssh` in production; a fake script in tests.
    pub ssh_bin: PathBuf,
    /// Try `-o IPQoS=lowdelay` on every connection. Measured on 2026-12-10 against
    /// bbserver: 8 alternated handshakes gave a 842 ms median without it and 851 ms with
    /// it, so it stays off by default.
    pub ip_qos: bool,
    /// Reconcile interval; a PUT also pokes the supervisor immediately.
    pub tick: Duration,
    /// Test override for the first backoff step.
    pub backoff_base_ms: u64,
}

impl Default for TunnelConfig {
    fn default() -> Self {
        Self {
            ssh_bin: PathBuf::from("ssh"),
            ip_qos: false,
            tick: Duration::from_secs(2),
            backoff_base_ms: BACKOFF_BASE_MS,
        }
    }
}

#[derive(Default)]
struct Runtime {
    view: TunnelRuntime,
    child: Option<Child>,
    /// Which host/ports/mode the running child was started with.
    signature: String,
    attempt: u32,
    next_at: Option<Instant>,
    started: Option<Instant>,
}

/// Capped exponential backoff with ±20% jitter.
pub fn backoff(attempt: u32, base_ms: u64) -> Duration {
    let exponent = attempt.min(6);
    let base = base_ms.saturating_mul(1u64 << exponent).min(BACKOFF_CAP_MS);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos() as u64)
        .unwrap_or(0);
    let jitter = 0.8 + (nanos % 401) as f64 / 1_000.0;
    Duration::from_millis((base as f64 * jitter) as u64)
}

pub struct Supervisor {
    store: Store,
    config: TunnelConfig,
    runtimes: Arc<Mutex<HashMap<String, Runtime>>>,
    poke: tokio::sync::Notify,
}

impl Supervisor {
    pub fn new(store: Store, config: TunnelConfig) -> Arc<Self> {
        Arc::new(Self {
            store,
            config,
            runtimes: Arc::new(Mutex::new(HashMap::new())),
            poke: tokio::sync::Notify::new(),
        })
    }

    /// Reconciles every row once. Returns the number of tunnels checked.
    pub async fn tick(&self) -> Result<usize, String> {
        let tunnels = self
            .store
            .egress_tunnels()
            .map_err(|error| format!("loading tunnels: {error}"))?;
        for tunnel in &tunnels {
            self.reconcile(tunnel).await;
        }
        Ok(tunnels.len())
    }

    async fn reconcile(&self, tunnel: &EgressTunnelRow) {
        if !tunnel.enabled {
            self.stop(tunnel).await;
            self.with(tunnel, |runtime| {
                runtime.view.state = "off".into();
                runtime.view.error = None;
                runtime.attempt = 0;
                runtime.next_at = None;
            });
            return;
        }
        if !valid_ssh_host(&tunnel.ssh_host) {
            self.stop(tunnel).await;
            self.with(tunnel, |runtime| {
                runtime.view.state = "error".into();
                runtime.view.error =
                    Some("ssh_host must be a Host alias: no leading `-`, spaces or options".into());
            });
            return;
        }
        if tunnel.mode == "share" && tunnel.remote_port.is_none()
            || tunnel.mode == "use" && tunnel.local_port.is_none()
        {
            self.stop(tunnel).await;
            self.with(tunnel, |runtime| {
                runtime.view.state = "error".into();
                runtime.view.error = Some("the tunnel is missing its forwarded port".into());
            });
            return;
        }

        let signature = signature(tunnel);
        // A running child with the same arguments is left alone; a changed row restarts it.
        let (action, stale_child) = {
            let mut map = lock(&self.runtimes);
            let runtime = map.entry(tunnel.id.clone()).or_default();
            let changed = runtime.signature != signature;
            if changed {
                runtime.signature = signature.clone();
                runtime.attempt = 0;
                runtime.next_at = None;
            }
            if changed {
                (Action::Restart, runtime.child.take())
            } else {
                match runtime.child.as_mut() {
                    Some(child) => match child.try_wait() {
                        Ok(None) => (Action::Running, None),
                        _ => {
                            runtime.child = None;
                            // The tunnel is gone: every idle socket on it is dead.
                            ob_core::http::bump_connection_epoch();
                            runtime.view.last_drop_ms = Some(now_ms());
                            runtime.view.state = "error".into();
                            runtime.view.error = Some("ssh exited".into());
                            runtime.next_at = Some(
                                Instant::now()
                                    + backoff(runtime.attempt, self.config.backoff_base_ms),
                            );
                            runtime.attempt = runtime.attempt.saturating_add(1);
                            // Wait for the backoff window; the next tick starts the retry.
                            (Action::Wait, None)
                        }
                    },
                    None => match runtime.next_at {
                        Some(at) if at > Instant::now() => (Action::Wait, None),
                        _ => (Action::Restart, None),
                    },
                }
            }
        };
        if let Some(mut child) = stale_child {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        if action != Action::Restart {
            return;
        }

        // A dropped share leaves its remote listener bound for up to six minutes; free it
        // before the new connection, exactly as the old launchd script did.
        if tunnel.mode == "share"
            && let Some(port) = tunnel.remote_port
        {
            let _ = self.clear_stale_remote(&tunnel.ssh_host, port).await;
        }
        self.with(tunnel, |runtime| {
            runtime.view.state = "connecting".into();
            runtime.view.error = None;
        });
        match self.spawn(tunnel) {
            Ok(child) => {
                let started = Instant::now();
                self.with(tunnel, |runtime| {
                    runtime.child = Some(child);
                    runtime.started = Some(started);
                    runtime.next_at = None;
                });
            }
            Err(error) => {
                self.with(tunnel, |runtime| {
                    runtime.view.state = "error".into();
                    runtime.view.error = Some(error);
                    runtime.view.last_drop_ms = Some(now_ms());
                    runtime.next_at = Some(
                        Instant::now() + backoff(runtime.attempt, self.config.backoff_base_ms),
                    );
                    runtime.attempt = runtime.attempt.saturating_add(1);
                });
            }
        }
    }

    async fn stop(&self, tunnel: &EgressTunnelRow) {
        let child = self.with(tunnel, |runtime| runtime.child.take());
        if let Some(mut child) = child {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }

    fn spawn(&self, tunnel: &EgressTunnelRow) -> Result<Child, String> {
        let mut command = Command::new(&self.config.ssh_bin);
        command
            .args(ssh_args(tunnel, self.config.ip_qos))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|error| format!("starting ssh failed: {error}"))?;
        let Some(stderr) = child.stderr.take() else {
            return Ok(child);
        };
        let runtimes = Arc::clone(&self.runtimes);
        let id = tunnel.id.clone();
        let started = Instant::now();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut map = lock(&runtimes);
                let Some(runtime) = map.get_mut(&id) else {
                    return;
                };
                if line.contains("Entering interactive session") {
                    // Fresh tunnel: pools built on the previous connection must not be reused.
                    ob_core::http::bump_connection_epoch();
                    runtime.view.state = "connected".into();
                    runtime.view.since_ms = Some(now_ms());
                    runtime.view.rtt_ms = Some(started.elapsed().as_millis() as u32);
                    runtime.view.error = None;
                    runtime.attempt = 0;
                } else if line.contains("Permission denied")
                    || line.contains("remote port forwarding failed")
                    || line.contains("Could not request")
                    || line.contains("Host key verification failed")
                {
                    // Never echo ssh's line: it can carry an address or a key path.
                    runtime.view.error = Some("ssh reported a connection error".into());
                }
            }
        });
        Ok(child)
    }

    /// The remote half of the old shell script, without its danger: list the listener on the
    /// port, keep only the PIDs owned by `sshd` (the stale half of an old `-R` session), then
    /// kill exactly those. A live service that happens to hold the port (nginx, 9router,
    /// another OneBridge) is never touched. Both commands are built only from a validated
    /// alias and integers.
    async fn clear_stale_remote(&self, host: &str, port: u16) -> Result<(), String> {
        let listing = self
            .remote(host, &format!("sudo ss -ltnpH \"sport = :{port}\""))
            .await?;
        let pids = stale_sshd_pids(&listing);
        if pids.is_empty() {
            return Ok(());
        }
        let command = format!(
            "kill {}",
            pids.iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" ")
        );
        self.remote(host, &command).await?;
        Ok(())
    }

    /// Runs one read-only command over the peer connection and returns its stdout.
    async fn remote(&self, host: &str, command: &str) -> Result<String, String> {
        let child = Command::new(&self.config.ssh_bin)
            .args([
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                host,
                command,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("clearing the stale remote port failed: {error}"))?;
        let output = match tokio::time::timeout(CLEAR_TIMEOUT, child.wait_with_output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => {
                return Err(format!("clearing the stale remote port failed: {error}"));
            }
            Err(_) => return Err("clearing the stale remote port timed out".into()),
        };
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn with<T>(&self, tunnel: &EgressTunnelRow, f: impl FnOnce(&mut Runtime) -> T) -> T {
        let mut map = lock(&self.runtimes);
        f(map.entry(tunnel.id.clone()).or_default())
    }

    /// The serve loop: reconcile now, then on the tick or a PUT's poke.
    pub async fn run(self: Arc<Self>) {
        loop {
            if let Err(error) = self.tick().await {
                tracing::warn!(error = %error, "tunnel supervisor tick failed");
            }
            tokio::select! {
                _ = tokio::time::sleep(self.config.tick) => {}
                _ = self.poke.notified() => {}
            }
        }
    }
}

impl TunnelController for Supervisor {
    fn status(&self, id: &str) -> Option<TunnelRuntime> {
        lock(&self.runtimes)
            .get(id)
            .map(|runtime| runtime.view.clone())
    }

    fn poke(&self) {
        self.poke.notify_one();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Running,
    Wait,
    Restart,
}

/// PIDs in `ss -ltnp` output whose process is `sshd`. Only the stale half of an old `ssh -R`
/// session may be killed; any other listener on the port belongs to a live service.
fn stale_sshd_pids(ss_output: &str) -> Vec<u32> {
    let mut pids: Vec<u32> = Vec::new();
    for line in ss_output.lines() {
        let Some(rest) = line.split("\"sshd\",pid=").nth(1) else {
            continue;
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(pid) = digits.parse::<u32>()
            && pid > 0
            && !pids.contains(&pid)
        {
            pids.push(pid);
        }
    }
    pids
}

fn signature(tunnel: &EgressTunnelRow) -> String {
    format!(
        "{}|{}|{:?}|{:?}",
        tunnel.mode, tunnel.ssh_host, tunnel.remote_port, tunnel.local_port
    )
}

fn ssh_args(tunnel: &EgressTunnelRow, ip_qos: bool) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-N".into(),
        "-v".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ExitOnForwardFailure=yes".into(),
        "-o".into(),
        "ConnectTimeout=10".into(),
        "-o".into(),
        "ServerAliveInterval=10".into(),
        "-o".into(),
        "ServerAliveCountMax=3".into(),
    ];
    if ip_qos {
        args.push("-o".into());
        args.push("IPQoS=lowdelay".into());
    }
    match tunnel.mode.as_str() {
        "share" => {
            if let Some(port) = tunnel.remote_port {
                args.push("-R".into());
                args.push(format!("127.0.0.1:{port}"));
            }
        }
        _ => {
            if let Some(port) = tunnel.local_port {
                args.push("-D".into());
                args.push(format!("127.0.0.1:{port}"));
            }
        }
    }
    args.push(tunnel.ssh_host.clone());
    args
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests;
