use std::path::Path;
use std::time::Duration;

use ob_server::surface::egress::TunnelController;
use ob_store::{EgressTunnelRow, MasterKey, MasterKeySource, Store};

use super::{Supervisor, TunnelConfig, backoff, stale_sshd_pids};

fn store(dir: &Path) -> Store {
    let key = MasterKey::load_or_create(MasterKeySource::File(&dir.join("master.key")))
        .expect("master key");
    Store::open(&dir.join("onebridge.db"), key).expect("store")
}

/// A fake ssh that records every invocation, announces the handshake and then drops.
fn fake_ssh(dir: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let log = dir.join("ssh.args");
    let script = dir.join("fake-ssh.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in\n  *'ss -ltnpH'*) echo 'LISTEN 0 128 127.0.0.1:20192 0.0.0.0:* users:((\"nginx\",pid=1111,fd=6))'; echo 'LISTEN 0 128 127.0.0.1:20192 0.0.0.0:* users:((\"sshd\",pid=2222,fd=4))'; exit 0;;\n  *-N*) echo 'debug1: Entering interactive session.' >&2; sleep 0.2; exit 0;;\n  *) exit 0;;\nesac\n",
            log.display()
        ),
    )
    .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("chmod");
    script
}

fn args_log(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("ssh.args"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

async fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

fn tunnel(
    id: &str,
    mode: &str,
    host: &str,
    remote: Option<u16>,
    local: Option<u16>,
) -> EgressTunnelRow {
    EgressTunnelRow {
        id: id.to_string(),
        mode: mode.to_string(),
        enabled: true,
        ssh_host: host.to_string(),
        remote_port: remote,
        local_port: local,
        route_id: None,
    }
}

#[test]
fn backoff_is_capped_and_jittered() {
    for attempt in 0..20 {
        let millis = backoff(attempt, 1_000).as_millis() as u64;
        let capped = 1_000u64.saturating_mul(1u64 << attempt.min(6)).min(60_000);
        assert!(
            millis >= capped * 80 / 100 && millis <= capped * 120 / 100 + 1,
            "attempt {attempt}: {millis}ms outside ±20% of {capped}ms"
        );
    }
}

#[tokio::test]
async fn a_share_tunnel_clears_the_stale_port_then_reconnects_after_a_drop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    store
        .upsert_egress_tunnel(&tunnel("home", "share", "fake-peer", Some(20192), None))
        .expect("tunnel");
    let supervisor = Supervisor::new(
        store,
        TunnelConfig {
            ssh_bin: fake_ssh(dir.path()),
            ip_qos: true,
            tick: Duration::from_millis(20),
            backoff_base_ms: 10,
        },
    );

    supervisor.tick().await.expect("tick");
    wait_for("the first connect", || args_log(dir.path()).len() >= 3).await;
    let args = args_log(dir.path());
    assert!(
        args[0].contains("sudo ss -ltnpH \"sport = :20192\""),
        "the share reconnect lists the remote listener first: {}",
        args[0]
    );
    assert!(
        args[1].ends_with(" kill 2222") && !args[1].contains("1111"),
        "only the stale sshd listener is killed, never another service on the port: {args:?}"
    );
    assert!(
        args[2].contains("-N") && args[2].contains("-R 127.0.0.1:20192"),
        "third invocation is the tunnel: {}",
        args[2]
    );
    assert!(
        args[2].contains("-o IPQoS=lowdelay"),
        "IPQoS is tried: {}",
        args[2]
    );
    wait_for("connected", || {
        supervisor
            .status("home")
            .is_some_and(|runtime| runtime.state == "connected")
    })
    .await;

    // The fake ssh drops after 200 ms; the supervisor notices and backs off.
    tokio::time::sleep(Duration::from_millis(350)).await;
    supervisor.tick().await.expect("tick");
    let dropped = supervisor.status("home").expect("status");
    assert_eq!(dropped.state, "error");
    assert!(dropped.last_drop_ms.is_some());
    assert_eq!(dropped.error.as_deref(), Some("ssh exited"));

    // The first retry is ~10 ms away; the next tick clears again and reconnects.
    tokio::time::sleep(Duration::from_millis(40)).await;
    supervisor.tick().await.expect("tick");
    wait_for("the reconnect", || args_log(dir.path()).len() >= 6).await;
    let args = args_log(dir.path());
    assert!(
        args[3].contains("sudo ss") && args[4].ends_with(" kill 2222") && args[5].contains("-N"),
        "every reconnect clears the stale port again: {args:?}"
    );
    wait_for("connected again", || {
        supervisor
            .status("home")
            .is_some_and(|runtime| runtime.state == "connected")
    })
    .await;
}

#[tokio::test]
async fn an_option_injection_alias_never_starts_ssh() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    store
        .upsert_egress_tunnel(&tunnel(
            "bad",
            "use",
            "-oProxyCommand=touch /tmp/pwned",
            None,
            Some(20193),
        ))
        .expect("tunnel");
    let supervisor = Supervisor::new(
        store,
        TunnelConfig {
            ssh_bin: fake_ssh(dir.path()),
            ip_qos: true,
            tick: Duration::from_millis(20),
            backoff_base_ms: 10,
        },
    );

    supervisor.tick().await.expect("tick");
    assert!(
        args_log(dir.path()).is_empty(),
        "an invalid alias must never reach ssh"
    );
    let status = supervisor.status("bad").expect("status");
    assert_eq!(status.state, "error");
    assert!(status.error.expect("error").contains("ssh_host"));
}

#[tokio::test]
async fn a_use_tunnel_connects_with_a_local_socks_forward() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = store(dir.path());
    store
        .upsert_egress_tunnel(&tunnel("work", "use", "fake-peer", None, Some(20194)))
        .expect("tunnel");
    let supervisor = Supervisor::new(
        store,
        TunnelConfig {
            ssh_bin: fake_ssh(dir.path()),
            ip_qos: false,
            tick: Duration::from_millis(20),
            backoff_base_ms: 10,
        },
    );
    supervisor.tick().await.expect("tick");
    wait_for("the connect", || !args_log(dir.path()).is_empty()).await;
    let args = args_log(dir.path());
    assert_eq!(
        args.len(),
        1,
        "a use tunnel never clears a remote port: {args:?}"
    );
    assert!(
        args[0].contains("-D 127.0.0.1:20194"),
        "the tunnel forwards a local SOCKS port: {}",
        args[0]
    );
    assert!(
        !args[0].contains("IPQoS"),
        "the flag is off when configured off: {}",
        args[0]
    );
}

#[test]
fn only_sshd_listeners_are_stale() {
    let output = "LISTEN 0 128 127.0.0.1:20192 0.0.0.0:* users:((\"nginx\",pid=1111,fd=6))\n\
                  LISTEN 0 128 127.0.0.1:20192 0.0.0.0:* users:((\"sshd\",pid=2222,fd=4))\n\
                  LISTEN 0 128 127.0.0.1:20192 0.0.0.0:* users:((\"sshd\",pid=2222,fd=5))\n\
                  LISTEN 0 128 127.0.0.1:20192 0.0.0.0:* users:((\"sshd\",pid=0,fd=4))\n";
    assert_eq!(
        stale_sshd_pids(output),
        vec![2222],
        "only positive sshd pids, deduplicated, never another process"
    );
    assert!(stale_sshd_pids("").is_empty());
}
