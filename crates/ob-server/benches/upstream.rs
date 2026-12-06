//! M0 upstream-path latency (PRD §5.9.1, §10): the cost OneBridge adds between taking a chat
//! request and forwarding the upstream stream, minus a raw `reqwest` client reading the same
//! bytes off the same socket.
//!
//! Full path: `ob_core::http::client` → `send_with_header_timeout` → `with_idle_timeout` →
//! `ob_core::sse::from_bytes`, against `ob_core::testkit::FakeUpstream` replaying a 200-event
//! chat stream. Raw path: a plain `reqwest::Client` posting the same body and draining the
//! response body.
//!
//! Run: `cargo bench -p ob-server --features ob-core/testkit --bench upstream`

#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use futures::StreamExt;
use ob_core::{
    http::{HttpOpts, client as ob_client, send_with_header_timeout, with_idle_timeout},
    sse,
    testkit::{FakeUpstream, Fixture},
};

const ITERATIONS: usize = 2_000;
const WARMUP: usize = 200;
const EVENTS: usize = 200;

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(run());
}

async fn run() {
    let body = serde_json::json!({
        "model": "bench",
        "stream": true,
        "messages": [{"role": "user", "content": "bench"}],
    });

    let mut fixture = Fixture::new("POST", "/v1/chat", 200)
        .header("content-type", "text/event-stream")
        .request_header("content-type", "application/json")
        .request_body(body.clone());
    for index in 0..EVENTS {
        fixture = fixture.chunk(
            format!("data: {{\"id\":\"c\",\"choices\":[{{\"delta\":{{\"content\":\"t{index}\"}}}}]}}\n\n"),
            0,
        );
    }
    fixture = fixture.chunk("data: [DONE]\n\n", 0);
    let upstream = FakeUpstream::start(vec![fixture]).await.unwrap();
    let url = format!("{}/v1/chat", upstream.base_url());

    let opts = HttpOpts {
        connect_timeout: Duration::from_secs(5),
        header_timeout: Duration::from_secs(30),
        idle_timeout: Duration::from_secs(120),
        ..Default::default()
    };
    let full_client = ob_client(&opts).unwrap();
    let raw_client = reqwest::Client::new();

    let full = measure_full(&full_client, &url, &body, &opts, WARMUP, ITERATIONS).await;
    let raw = measure_raw(&raw_client, &url, &body, WARMUP, ITERATIONS).await;

    report("full path (client+timeouts+SSE)", &full);
    report("raw reqwest (same bytes)", &raw);
    let ttfe_overhead = percentile(&full.ttfe, 95.0).saturating_sub(percentile(&raw.ttfe, 95.0));
    let total_overhead = percentile(&full.total, 95.0).saturating_sub(percentile(&raw.total, 95.0));
    println!(
        "overhead (full minus raw)         ttfe p50 {:>8.3} ms  p95 {:>8.3} ms  total p50 {:>8.3} ms  p95 {:>8.3} ms",
        ms(percentile(&full.ttfe, 50.0).saturating_sub(percentile(&raw.ttfe, 50.0))),
        ms(ttfe_overhead),
        ms(percentile(&full.total, 50.0).saturating_sub(percentile(&raw.total, 50.0))),
        ms(total_overhead),
    );
    println!(
        "TTFE overhead p95 < 5 ms  {}  ({:.3} ms)",
        if ttfe_overhead < 5_000_000 {
            "PASS"
        } else {
            "FAIL"
        },
        ms(ttfe_overhead),
    );
    println!(
        "full-stream overhead p95 < 5 ms  {}  ({:.3} ms)",
        if total_overhead < 5_000_000 {
            "PASS"
        } else {
            "FAIL"
        },
        ms(total_overhead),
    );
    println!("iterations per case: {ITERATIONS} (after {WARMUP} warm-up)");
    println!("load-average: {}", load_average());
}

struct Samples {
    ttfe: Vec<u64>,
    total: Vec<u64>,
}

async fn measure_full(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
    opts: &HttpOpts,
    warmup: usize,
    iterations: usize,
) -> Samples {
    for _ in 0..warmup {
        let request = client.post(url).json(body).build().unwrap();
        let response = send_with_header_timeout(client, request, opts.header_timeout)
            .await
            .unwrap();
        let stream = with_idle_timeout(response.bytes_stream(), opts.idle_timeout);
        let mut events = Box::pin(sse::from_bytes(stream));
        while let Some(item) = events.next().await {
            item.unwrap();
        }
    }

    let (mut ttfe, mut total) = (
        Vec::with_capacity(iterations),
        Vec::with_capacity(iterations),
    );
    for _ in 0..iterations {
        let request = client.post(url).json(body).build().unwrap();
        let start = Instant::now();
        let response = send_with_header_timeout(client, request, opts.header_timeout)
            .await
            .unwrap();
        let stream = with_idle_timeout(response.bytes_stream(), opts.idle_timeout);
        let mut events = Box::pin(sse::from_bytes(stream));
        let mut first = None;
        let mut seen = 0usize;
        let mut done = false;
        while let Some(item) = events.next().await {
            match item.unwrap() {
                sse::SseEvent::Data(_) => seen += 1,
                sse::SseEvent::Done => {
                    seen += 1;
                    done = true;
                }
            }
            if first.is_none() {
                first = Some(start.elapsed().as_nanos() as u64);
            }
        }
        let elapsed = start.elapsed().as_nanos() as u64;
        assert_eq!(seen, EVENTS + 1, "every event reaches the consumer");
        assert!(done, "the stream ends with [DONE]");
        ttfe.push(first.unwrap());
        total.push(elapsed);
    }
    Samples { ttfe, total }
}

async fn measure_raw(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
    warmup: usize,
    iterations: usize,
) -> Samples {
    for _ in 0..warmup {
        let mut stream = client
            .post(url)
            .json(body)
            .send()
            .await
            .unwrap()
            .bytes_stream();
        while let Some(chunk) = stream.next().await {
            chunk.unwrap();
        }
    }

    let (mut ttfe, mut total) = (
        Vec::with_capacity(iterations),
        Vec::with_capacity(iterations),
    );
    for _ in 0..iterations {
        let start = Instant::now();
        let response = client.post(url).json(body).send().await.unwrap();
        assert_eq!(response.status(), 200);
        let mut stream = response.bytes_stream();
        let mut first = None;
        let mut bytes = 0usize;
        while let Some(chunk) = stream.next().await {
            bytes += chunk.unwrap().len();
            if first.is_none() {
                first = Some(start.elapsed().as_nanos() as u64);
            }
        }
        let elapsed = start.elapsed().as_nanos() as u64;
        assert!(bytes > 0, "the raw reader received bytes");
        ttfe.push(first.unwrap());
        total.push(elapsed);
    }
    Samples { ttfe, total }
}

fn percentile(samples: &[u64], p: f64) -> u64 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn report(case: &str, samples: &Samples) {
    println!(
        "{case:<34} ttfe p50 {:>8.3} ms  p95 {:>8.3} ms  p99 {:>8.3} ms",
        ms(percentile(&samples.ttfe, 50.0)),
        ms(percentile(&samples.ttfe, 95.0)),
        ms(percentile(&samples.ttfe, 99.0)),
    );
    println!(
        "{:<34} total p50 {:>7.3} ms  p95 {:>8.3} ms  p99 {:>8.3} ms",
        "",
        ms(percentile(&samples.total, 50.0)),
        ms(percentile(&samples.total, 95.0)),
        ms(percentile(&samples.total, 99.0)),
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
