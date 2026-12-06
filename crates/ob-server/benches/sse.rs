//! M0 SSE parser throughput (PRD §5.9.1): one 1 MiB `text/event-stream` body split into
//! random chunk sizes (1..=8192 bytes), fed through `ob_core::sse::SseParser` exactly as a
//! transport would deliver it. Reports events/s and MB/s.
//!
//! Run: `cargo bench -p ob-server --bench sse`

#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use ob_core::sse::{SseEvent, SseParser};
use rand::{Rng, RngExt};

const ITERATIONS: usize = 2_000;
const WARMUP: usize = 50;
const TARGET_BYTES: usize = 1024 * 1024;

fn main() {
    let (payload, events) = payload();
    println!(
        "payload: {:.2} MiB, {events} events, chunks 1..=8192 B",
        payload.len() as f64 / (1024.0 * 1024.0)
    );

    let mut rng = rand::rng();
    for _ in 0..WARMUP {
        drain(&payload, &mut rng);
    }

    let mut samples = Vec::with_capacity(ITERATIONS);
    let mut total_time = Duration::ZERO;
    let mut total_events = 0usize;
    let mut total_bytes = 0usize;
    for _ in 0..ITERATIONS {
        let start = Instant::now();
        let parsed = drain(&payload, &mut rng);
        let elapsed = start.elapsed();
        assert_eq!(parsed, events, "every event is parsed");
        samples.push(elapsed.as_nanos() as u64);
        total_time += elapsed;
        total_events += parsed;
        total_bytes += payload.len();
    }

    let mut sorted = samples.clone();
    sorted.sort_unstable();
    println!(
        "iteration p50 {:>8.3} ms  p95 {:>8.3} ms  p99 {:>8.3} ms",
        ms(percentile(&sorted, 50.0)),
        ms(percentile(&sorted, 95.0)),
        ms(percentile(&sorted, 99.0)),
    );
    let seconds = total_time.as_secs_f64();
    println!(
        "throughput {:>10.1} events/s  {:>8.1} MiB/s  over {:.2} GiB",
        total_events as f64 / seconds,
        total_bytes as f64 / (1024.0 * 1024.0) / seconds,
        total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
    );
    println!("iterations: {ITERATIONS} (after {WARMUP} warm-up)");
    println!("load-average: {}", load_average());
}

/// Feeds the payload in random-sized chunks and returns the events produced.
fn drain(payload: &[u8], rng: &mut impl Rng) -> usize {
    let mut parser = SseParser::new();
    let mut events = 0usize;
    let mut offset = 0usize;
    while offset < payload.len() {
        let size = rng.random_range(1..=8192).min(payload.len() - offset);
        for event in parser.feed(&payload[offset..offset + size]) {
            debug_assert!(matches!(event, SseEvent::Data(_)));
            events += 1;
        }
        offset += size;
    }
    // The body always ends on an event boundary here; count whatever `finish` holds.
    events += parser.finish().len();
    events
}

/// A little under 1 MiB of realistic OpenAI-style events, cut on an event boundary.
fn payload() -> (Vec<u8>, usize) {
    let mut bytes = Vec::with_capacity(TARGET_BYTES + 512);
    let mut events = 0usize;
    while bytes.len() < TARGET_BYTES {
        bytes.extend_from_slice(
            format!(
                "data: {{\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"token {events}\"}},\"finish_reason\":null}}]}}\n\n"
            )
            .as_bytes(),
        );
        events += 1;
    }
    (bytes, events)
}

fn percentile(sorted: &[u64], p: f64) -> u64 {
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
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
