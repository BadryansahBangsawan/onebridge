//! M0 server-stack latency (PRD §5.9.1, §10): every middleware layer a request pays for,
//! measured over a real loopback socket with a warm keep-alive client.
//!
//! Two servers run side by side on `127.0.0.1:0`: the real `ob_server::app` stack and a bare
//! axum router with the same handlers and no middleware. Overhead = stack latency minus bare
//! latency, for both `GET /health` and the authenticated `GET /api/admin/capabilities`
//! (authorized by loopback trust, which is how the Mac talks to its own instance).
//!
//! Run: `cargo bench -p ob-server --bench stack`

#![allow(clippy::unwrap_used)]

use std::{
    net::SocketAddr,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use axum::{Json, Router, routing::get};
use ob_core::Secret;
use ob_core::http::{HttpOpts, client as ob_client};
use ob_server::{AppState, EventBus, ServerConfig, app};
use ob_store::{MasterKey, MasterKeySource, Store};
use serde_json::{Value, json};

const ITERATIONS: usize = 2_000;
const WARMUP: usize = 300;

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(run());
}

async fn run() {
    let temp = tempfile::tempdir().unwrap();
    let key =
        MasterKey::load_or_create(MasterKeySource::File(&temp.path().join("master.key"))).unwrap();
    let store = Store::open(&temp.path().join("onebridge.db"), key).unwrap();

    let config = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        admin_key: Some(Secret::new(b"bench-admin-key".to_vec())),
        cf_access: None,
        body_limit: 8 * 1024 * 1024,
        browser_login: true,
        host_name: "test-host".to_string(),
        public_api: false,
    };
    let state = AppState {
        events: EventBus::new(store.clone(), 64),
        surface: ob_server::surface::Surface::for_test(
            store.clone(),
            Arc::new(EventBus::new(store.clone(), 64)),
            Default::default(),
        ),
        store,
        config: Arc::new(config),
        ready: Arc::new(AtomicBool::new(true)),
    };

    let full = serve(app(state)).await;
    let bare = serve(bare_router()).await;

    // One client for both cases, so connection pooling is identical on each side.
    let client = ob_client(&HttpOpts {
        connect_timeout: Duration::from_secs(5),
        header_timeout: Duration::from_secs(30),
        idle_timeout: Duration::from_secs(120),
        ..Default::default()
    })
    .unwrap();

    let health_full = measure(&client, &full, "/health", WARMUP, ITERATIONS).await;
    let health_bare = measure(&client, &bare, "/health", WARMUP, ITERATIONS).await;
    let caps_full = measure(
        &client,
        &full,
        "/api/admin/capabilities",
        WARMUP,
        ITERATIONS,
    )
    .await;
    let caps_bare = measure(
        &client,
        &bare,
        "/api/admin/capabilities",
        WARMUP,
        ITERATIONS,
    )
    .await;

    report("health", "full stack", &health_full);
    report("health", "bare axum", &health_bare);
    report("capabilities (authenticated)", "full stack", &caps_full);
    report("capabilities (authenticated)", "bare axum", &caps_bare);
    report_overhead(
        "health",
        percentile(&health_full, 50.0),
        percentile(&health_bare, 50.0),
        percentile(&health_full, 95.0),
        percentile(&health_bare, 95.0),
    );
    report_overhead(
        "capabilities",
        percentile(&caps_full, 50.0),
        percentile(&caps_bare, 50.0),
        percentile(&caps_full, 95.0),
        percentile(&caps_bare, 95.0),
    );
    verdict(
        "health",
        percentile(&health_full, 95.0),
        percentile(&health_bare, 95.0),
    );
    verdict(
        "capabilities",
        percentile(&caps_full, 95.0),
        percentile(&caps_bare, 95.0),
    );

    println!("iterations per case: {ITERATIONS} (after {WARMUP} warm-up)");
    println!("load-average: {}", load_average());
}

/// Bare equivalent: the same responses, no middleware, no auth.
fn bare_router() -> Router {
    Router::new()
        .route("/health", get(bare_health))
        .route("/api/admin/capabilities", get(bare_capabilities))
}

async fn bare_health() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

async fn bare_capabilities() -> Json<Value> {
    Json(json!({
        "browser_login": true,
        "version": env!("CARGO_PKG_VERSION"),
        "auth": "loopback",
        "api_base": "http://127.0.0.1:0/v1",
    }))
}

async fn serve(router: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    address
}

/// Sequentially sends `iterations` GETs on one warm connection, returning nanoseconds spent
/// per request (send + full body). Sequential by design: one request at a time is what a
/// single client sees, and it keeps the comparison free of queueing effects.
async fn measure(
    client: &reqwest::Client,
    address: &SocketAddr,
    path: &str,
    warmup: usize,
    iterations: usize,
) -> Vec<u64> {
    let url = format!("http://{address}{path}");
    for _ in 0..warmup {
        let response = client.get(&url).send().await.unwrap();
        assert!(response.status().is_success(), "{path} warm-up");
        let _ = response.bytes().await.unwrap();
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        let response = client.get(&url).send().await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let body = response.bytes().await.unwrap();
        let elapsed = start.elapsed().as_nanos() as u64;
        assert!(!body.is_empty(), "{path} body");
        samples.push(elapsed);
    }
    samples
}

fn sorted(samples: &[u64]) -> Vec<u64> {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    sorted
}

fn percentile(samples: &[u64], p: f64) -> u64 {
    let sorted = sorted(samples);
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn report(case: &str, variant: &str, samples: &[u64]) {
    println!(
        "{case:<34} {variant:<12} p50 {:>8.3} ms  p95 {:>8.3} ms  p99 {:>8.3} ms  max {:>8.3} ms",
        ms(percentile(samples, 50.0)),
        ms(percentile(samples, 95.0)),
        ms(percentile(samples, 99.0)),
        ms(*sorted(samples).last().unwrap()),
    );
}

fn report_overhead(case: &str, full_p50: u64, bare_p50: u64, full_p95: u64, bare_p95: u64) {
    println!(
        "{case:<34} overhead     p50 {:>8.3} ms  p95 {:>8.3} ms",
        ms(full_p50.saturating_sub(bare_p50)),
        ms(full_p95.saturating_sub(bare_p95)),
    );
}

fn verdict(case: &str, full_p95: u64, bare_p95: u64) {
    let overhead = full_p95.saturating_sub(bare_p95);
    let status = if overhead < 5_000_000 { "PASS" } else { "FAIL" };
    println!(
        "{case:<34} < 5 ms p95  {status}  (overhead p95 {:.3} ms)",
        ms(overhead)
    );
}

fn ms(nanos: u64) -> f64 {
    nanos as f64 / 1_000_000.0
}

fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .map(|text| text.trim().to_string())
        .or_else(|| {
            std::process::Command::new("sysctl")
                .arg("-n")
                .arg("vm.loadavg")
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        })
        .unwrap_or_else(|| "unknown".to_string())
}
