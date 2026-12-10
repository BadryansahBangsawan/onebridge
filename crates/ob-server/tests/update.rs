//! Self-update through `GET`/`POST /api/admin/update` against a fake GitHub on 127.0.0.1
//! (`docs/specs/self-update.md`). The binary, the home folder and the restart are test-owned:
//! nothing touches the real install or exits the test process.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, State},
    http::{Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use ob_core::{Event, EventSink};
use ob_server::{
    AppState, EventBus, ServerConfig,
    surface::Surface,
    update::{Host, Updater, UpdaterConfig},
};
use ob_store::{MasterKey, MasterKeySource, Store};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::sync::{Semaphore, broadcast};
use tower::ServiceExt;

const CURRENT: &str = "0.1.27";
const LATEST: &str = "0.1.28";
const TARGET: &str = "x86_64-unknown-linux-gnu";

/// What the fake GitHub serves. `release_ok = false` answers the API with 500.
struct Fake {
    release_ok: AtomicBool,
    api_hits: AtomicUsize,
    archive: Vec<u8>,
    sums: Mutex<String>,
    /// Holds the archive download until the test adds a permit.
    gate: Semaphore,
    base: Mutex<String>,
}

async fn latest_release(State(fake): State<Arc<Fake>>) -> Response {
    fake.api_hits.fetch_add(1, Ordering::SeqCst);
    if !fake.release_ok.load(Ordering::SeqCst) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let base = fake.base.lock().unwrap().clone();
    axum::Json(json!({
        "tag_name": format!("v{LATEST}"),
        "html_url": format!("https://github.com/BadryansahBangsawan/onebridge/releases/tag/v{LATEST}"),
        "published_at": "2026-12-12T02:00:00Z",
        "assets": [
            {"name": format!("onebridge-{TARGET}.tar.gz"),
             "browser_download_url": format!("{base}/download/archive")},
            {"name": "SHA256SUMS", "browser_download_url": format!("{base}/download/sums")},
        ],
    }))
    .into_response()
}

async fn serve_archive(State(fake): State<Arc<Fake>>) -> Vec<u8> {
    let _permit = fake.gate.acquire().await.unwrap();
    fake.archive.clone()
}

async fn serve_sums(State(fake): State<Arc<Fake>>) -> String {
    fake.sums.lock().unwrap().clone()
}

/// A release archive whose `onebridge` is a shell script that prints `version`.
fn build_archive(version: &str) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("onebridge");
    std::fs::write(&bin, format!("#!/bin/sh\necho \"onebridge {version}\"\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = dir.path().join("out.tar.gz");
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&out)
        .arg("-C")
        .arg(dir.path())
        .arg("onebridge")
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read(out).unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn start_fake(gated: bool) -> Arc<Fake> {
    start_fake_with(gated, build_archive(LATEST)).await
}

/// An archive whose `onebridge` is a symlink to `target`, a script outside the archive that
/// prints the right version, so only the symlink check can refuse it.
fn build_symlink_archive(target: &Path) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, dir.path().join("onebridge")).unwrap();
    let out = dir.path().join("out.tar.gz");
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&out)
        .arg("-C")
        .arg(dir.path())
        .arg("onebridge")
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read(out).unwrap()
}

async fn start_fake_with(gated: bool, archive: Vec<u8>) -> Arc<Fake> {
    let sums = format!(
        "{}  onebridge-{TARGET}.tar.gz\n{}  onebridge-aarch64-apple-darwin.tar.gz\n",
        sha256_hex(&archive),
        "0".repeat(64)
    );
    let fake = Arc::new(Fake {
        release_ok: AtomicBool::new(true),
        api_hits: AtomicUsize::new(0),
        archive,
        sums: Mutex::new(sums),
        gate: Semaphore::new(if gated { 0 } else { 1_000 }),
        base: Mutex::new(String::new()),
    });
    let router = Router::new()
        .route(
            "/repos/BadryansahBangsawan/onebridge/releases/latest",
            get(latest_release),
        )
        .route("/download/archive", get(serve_archive))
        .route("/download/sums", get(serve_sums))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    *fake.base.lock().unwrap() = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    fake
}

struct Harness {
    _data: TempDir,
    apps: TempDir,
    home: PathBuf,
    app: Router,
    updater: Arc<Updater>,
    events: broadcast::Receiver<Event>,
    store: Store,
    bus: EventBus,
}

impl Harness {
    fn binary(&self) -> PathBuf {
        self.apps.path().join("onebridge")
    }

    async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "127.0.0.1:20140");
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let mut request = request
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo("127.0.0.1:5000".parse::<SocketAddr>().unwrap()));
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn status(&self) -> Value {
        self.call("GET", "/api/admin/update", None).await.1
    }

    /// Polls the status until `state` is not `downloading`.
    async fn settled(&self) -> Value {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let status = self.status().await;
                if status["state"] != "downloading" {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the install settles")
    }

    async fn event(&mut self, kind: &str) -> Event {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = self.events.recv().await.unwrap();
                if event.kind == kind {
                    return event;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {kind} event"))
    }
}

fn open_store(dir: &Path) -> Store {
    let key = MasterKey::load_or_create(MasterKeySource::File(&dir.join("master.key"))).unwrap();
    Store::open(&dir.join("onebridge.db"), key).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn updater_for(
    fake_base: &str,
    binary: &Path,
    home: &Path,
    current: &str,
    host: Host,
    enabled: bool,
    store: &Store,
    bus: &EventBus,
) -> Arc<Updater> {
    Updater::new(
        UpdaterConfig {
            api_base: fake_base.to_string(),
            repo: "BadryansahBangsawan/onebridge".to_string(),
            current: current.to_string(),
            binary: binary.to_path_buf(),
            home: home.to_path_buf(),
            enabled,
            host,
        },
        store.clone(),
        Arc::new(bus.clone()) as Arc<dyn EventSink>,
    )
}

fn service_host(service_manager: bool) -> Host {
    Host {
        service_manager,
        target: Some(TARGET),
        deploy_target: "bbserver",
    }
}

async fn harness(fake: &Arc<Fake>, host: Host, enabled: bool) -> Harness {
    let data = tempfile::tempdir().unwrap();
    let apps = tempfile::tempdir().unwrap();
    let home = data.path().to_path_buf();
    let store = open_store(&home);
    let binary = apps.path().join("onebridge");
    std::fs::write(&binary, b"old binary").unwrap();
    let bus = EventBus::new(store.clone(), 256);
    let events = bus.subscribe();
    let base = fake.base.lock().unwrap().clone();
    let updater = updater_for(&base, &binary, &home, CURRENT, host, enabled, &store, &bus);
    let surface = Surface::for_test(
        store.clone(),
        Arc::new(bus.clone()),
        ob_router::RouterConfig::default(),
    );
    let app = ob_server::app_with_updater(
        AppState {
            store: store.clone(),
            events: bus.clone(),
            config: Arc::new(ServerConfig {
                bind: "127.0.0.1:20140".parse().unwrap(),
                admin_key: None,
                cf_access: None,
                body_limit: 1024 * 1024,
                browser_login: false,
                host_name: "test-host".to_string(),
                public_api: false,
            }),
            ready: Arc::new(AtomicBool::new(true)),
            surface,
        },
        updater.clone(),
    );
    Harness {
        _data: data,
        apps,
        home,
        app,
        updater,
        events,
        store,
        bus,
    }
}

#[tokio::test]
async fn a_newer_release_is_reported_and_a_failed_check_keeps_it() {
    let fake = start_fake(false).await;
    let mut h = harness(&fake, service_host(true), true).await;

    let before = h.status().await;
    assert_eq!(before["current"], CURRENT);
    assert_eq!(before["latest"], Value::Null);
    assert_eq!(before["checked_at_ms"], Value::Null);
    assert_eq!(before["has_update"], false);

    let (status, body) = h.call("GET", "/api/admin/update?refresh=1", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["latest"], LATEST);
    assert_eq!(body["has_update"], true);
    assert_eq!(
        body["release_url"],
        format!("https://github.com/BadryansahBangsawan/onebridge/releases/tag/v{LATEST}")
    );
    assert_eq!(body["published_at"], "2026-12-12T02:00:00Z");
    assert!(body["checked_at_ms"].as_i64().unwrap() > 0);
    assert_eq!(body["check_error"], Value::Null);
    assert_eq!(body["install"]["supported"], true);
    assert_eq!(body["state"], "idle");
    assert_eq!(body["state_error"], Value::Null);
    let available = h.event("update.available").await;
    assert_eq!(available.data["to"], LATEST);

    // A second forced check inside 60 s answers from the cache.
    h.call("GET", "/api/admin/update?refresh=1", None).await;
    assert_eq!(fake.api_hits.load(Ordering::SeqCst), 1);

    fake.release_ok.store(false, Ordering::SeqCst);
    assert!(h.updater.check().await.is_err());
    let after = h.status().await;
    assert_eq!(after["latest"], LATEST);
    assert_eq!(after["has_update"], true);
    assert_eq!(after["checked_at_ms"], body["checked_at_ms"]);
    assert!(after["check_error"].as_str().unwrap().contains("500"));
}

#[tokio::test]
async fn the_running_version_or_an_older_one_is_not_an_update() {
    let fake = start_fake(false).await;
    let data = tempfile::tempdir().unwrap();
    let store = open_store(data.path());
    let bus = EventBus::new(store.clone(), 16);
    let base = fake.base.lock().unwrap().clone();
    let binary = data.path().join("onebridge");
    let updater = updater_for(
        &base,
        &binary,
        data.path(),
        LATEST,
        service_host(true),
        true,
        &store,
        &bus,
    );
    updater.check().await.unwrap();
    let status = updater.status();
    assert_eq!(status["latest"], LATEST);
    assert_eq!(status["has_update"], false);
}

#[tokio::test]
async fn a_checksum_mismatch_aborts_and_leaves_the_binary_unchanged() {
    let fake = start_fake(false).await;
    *fake.sums.lock().unwrap() = format!("{}  onebridge-{TARGET}.tar.gz\n", "ab".repeat(32));
    let mut h = harness(&fake, service_host(true), true).await;
    h.updater.check().await.unwrap();

    let (status, body) = h
        .call(
            "POST",
            "/api/admin/update",
            Some(json!({"version": LATEST})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body, json!({"state": "downloading", "to": LATEST}));

    let settled = h.settled().await;
    assert_eq!(settled["state"], "failed");
    assert!(
        settled["state_error"]
            .as_str()
            .unwrap()
            .contains("checksum"),
        "{settled}"
    );
    let failed = h.event("update.failed").await;
    assert_eq!(failed.data["to"], LATEST);
    assert_eq!(std::fs::read(h.binary()).unwrap(), b"old binary");
    let left: Vec<_> = std::fs::read_dir(h.apps.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, vec!["onebridge".to_string()], "nothing else is left");
    assert!(!h.home.join("update.json").exists());
}

#[tokio::test]
async fn an_install_swaps_the_binary_keeps_prev_writes_the_marker_and_asks_for_a_restart() {
    let fake = start_fake(false).await;
    let mut h = harness(&fake, service_host(true), true).await;
    h.updater.check().await.unwrap();

    let (status, body) = h
        .call(
            "POST",
            "/api/admin/update",
            Some(json!({"version": LATEST})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    tokio::time::timeout(Duration::from_secs(20), h.updater.restart_requested())
        .await
        .expect("the install asks for a restart");

    let swapped = std::fs::read_to_string(h.binary()).unwrap();
    assert!(
        swapped.contains(&format!("onebridge {LATEST}")),
        "{swapped}"
    );
    assert_eq!(
        std::fs::read(h.apps.path().join("onebridge.prev")).unwrap(),
        b"old binary"
    );
    assert!(!h.apps.path().join("onebridge.new").exists());
    let marker: Value =
        serde_json::from_slice(&std::fs::read(h.home.join("update.json")).unwrap()).unwrap();
    assert_eq!(
        marker,
        json!({"from": CURRENT, "to": LATEST, "attempts": 0})
    );
    let snapshots = std::fs::read_dir(h.home.join("backups")).unwrap().count();
    assert_eq!(snapshots, 1, "one database snapshot before the swap");
    assert_eq!(h.status().await["state"], "restarting");

    // The new version reaches ready: the marker ends and `update.applied` names both versions.
    let base = fake.base.lock().unwrap().clone();
    let next = updater_for(
        &base,
        &h.binary(),
        &h.home,
        LATEST,
        service_host(true),
        true,
        &h.store,
        &h.bus,
    );
    next.reached_ready();
    let applied = h.event("update.applied").await;
    assert_eq!(applied.data, json!({"from": CURRENT, "to": LATEST}));
    assert!(!h.home.join("update.json").exists());
}

#[tokio::test]
async fn a_rolled_back_start_that_reaches_ready_reports_the_rollback() {
    let fake = start_fake(false).await;
    let mut h = harness(&fake, service_host(true), true).await;
    std::fs::write(
        h.home.join("update.json"),
        json!({"from": CURRENT, "to": LATEST, "attempts": 3}).to_string(),
    )
    .unwrap();
    h.updater.reached_ready();
    let rolled = h.event("update.rolled_back").await;
    assert_eq!(rolled.data, json!({"from": LATEST, "to": CURRENT}));
    assert!(!h.home.join("update.json").exists());
}

#[tokio::test]
async fn a_second_post_while_one_runs_gets_409() {
    let fake = start_fake(true).await;
    let h = harness(&fake, service_host(true), true).await;
    h.updater.check().await.unwrap();

    let (first, _) = h
        .call(
            "POST",
            "/api/admin/update",
            Some(json!({"version": LATEST})),
        )
        .await;
    assert_eq!(first, StatusCode::ACCEPTED);
    let (second, body) = h
        .call(
            "POST",
            "/api/admin/update",
            Some(json!({"version": LATEST})),
        )
        .await;
    assert_eq!(second, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "update_in_progress");
    assert_eq!(h.status().await["state"], "downloading");
    fake.gate.add_permits(10);
}

#[tokio::test]
async fn only_the_latest_newer_release_can_be_installed() {
    let fake = start_fake(false).await;
    let h = harness(&fake, service_host(true), true).await;
    // Before any check there is nothing to install.
    let (status, body) = h
        .call(
            "POST",
            "/api/admin/update",
            Some(json!({"version": LATEST})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "update_not_available");

    h.updater.check().await.unwrap();
    let (status, body) = h
        .call(
            "POST",
            "/api/admin/update",
            Some(json!({"version": "0.1.29"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "update_not_available");
    assert_eq!(std::fs::read(h.binary()).unwrap(), b"old binary");
}

#[tokio::test]
async fn install_is_refused_outside_a_service_manager_and_with_the_switch_off() {
    let fake = start_fake(false).await;
    for (host, enabled, reason) in [
        (service_host(false), true, "systemd or launchd"),
        (service_host(true), false, "ONEBRIDGE_SELF_UPDATE"),
    ] {
        let h = harness(&fake, host, enabled).await;
        h.updater.check().await.unwrap();
        let status = h.status().await;
        assert_eq!(status["install"]["supported"], false);
        assert!(
            status["install"]["reason"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{status}"
        );
        assert_eq!(
            status["install"]["command"],
            format!("deploy/deploy.sh bbserver v{LATEST}")
        );
        let (code, body) = h
            .call(
                "POST",
                "/api/admin/update",
                Some(json!({"version": LATEST})),
            )
            .await;
        assert_eq!(code, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "self_update_unsupported");
        assert!(
            body["error"]["message"].as_str().unwrap().contains(reason),
            "{body}"
        );
        assert_eq!(std::fs::read(h.binary()).unwrap(), b"old binary");
    }
}

#[tokio::test]
async fn a_marker_that_cannot_be_written_leaves_the_binary_untouched() {
    let fake = start_fake(false).await;
    let h = harness(&fake, service_host(true), true).await;
    // A folder where the marker's temp file goes makes the marker write fail.
    std::fs::create_dir(h.home.join("update.json.tmp")).unwrap();
    h.updater.check().await.unwrap();

    let (status, body) = h
        .call(
            "POST",
            "/api/admin/update",
            Some(json!({"version": LATEST})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let settled = h.settled().await;
    assert_eq!(settled["state"], "failed");
    assert!(
        settled["state_error"].as_str().unwrap().contains("marker"),
        "{settled}"
    );
    assert_eq!(std::fs::read(h.binary()).unwrap(), b"old binary");
    assert!(!h.home.join("update.json").exists());
    // The marker comes first: nothing next to the binary was touched yet.
    let left: Vec<_> = std::fs::read_dir(h.apps.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, vec!["onebridge".to_string()]);
}

#[tokio::test]
async fn a_symlinked_binary_in_the_archive_is_refused() {
    let outside = tempfile::tempdir().unwrap();
    let script = outside.path().join("real");
    std::fs::write(&script, format!("#!/bin/sh\necho \"onebridge {LATEST}\"\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let fake = start_fake_with(false, build_symlink_archive(&script)).await;
    let h = harness(&fake, service_host(true), true).await;
    *fake.sums.lock().unwrap() =
        format!("{}  onebridge-{TARGET}.tar.gz\n", sha256_hex(&fake.archive));
    h.updater.check().await.unwrap();

    let (status, _) = h
        .call(
            "POST",
            "/api/admin/update",
            Some(json!({"version": LATEST})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let settled = h.settled().await;
    assert_eq!(settled["state"], "failed", "{settled}");
    assert_eq!(std::fs::read(h.binary()).unwrap(), b"old binary");
    assert!(!h.home.join("update.json").exists());
}

#[tokio::test]
async fn a_rollback_that_could_not_restore_the_old_binary_is_reported() {
    let fake = start_fake(false).await;
    let data = tempfile::tempdir().unwrap();
    let apps = tempfile::tempdir().unwrap();
    let store = open_store(data.path());
    let bus = EventBus::new(store.clone(), 16);
    let mut events = bus.subscribe();
    let binary = apps.path().join("onebridge");
    std::fs::write(&binary, b"new binary").unwrap();
    std::fs::write(
        data.path().join("update.json"),
        json!({"from": CURRENT, "to": LATEST, "attempts": 3}).to_string(),
    )
    .unwrap();
    // No onebridge.prev: the rollback cannot happen.
    let action = ob_server::update::on_start(data.path(), &binary, LATEST).unwrap();
    assert!(
        matches!(action, ob_server::update::StartAction::RollbackFailed(ref error) if error.contains("onebridge.prev")),
        "{action:?}"
    );
    assert_eq!(std::fs::read(&binary).unwrap(), b"new binary");

    let base = fake.base.lock().unwrap().clone();
    let updater = updater_for(
        &base,
        &binary,
        data.path(),
        LATEST,
        service_host(true),
        true,
        &store,
        &bus,
    );
    let status = updater.status();
    assert_eq!(status["state"], "failed");
    assert!(
        status["state_error"].as_str().unwrap().contains("rollback"),
        "{status}"
    );
    let failed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.kind == "update.failed" {
                return event;
            }
        }
    })
    .await
    .expect("an update.failed event");
    assert_eq!(failed.data["to"], LATEST);
    assert!(failed.data["error"].as_str().unwrap().contains("rollback"));
}
