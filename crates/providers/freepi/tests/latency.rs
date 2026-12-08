#![allow(clippy::unwrap_used)]
//! Round-trip accounting and TTFT for the FreePi request path (PRD §10: overhead < 5 ms).
//!
//! Every scenario runs against a fake upstream with an injected 40 ms per call, so one
//! removed (or added) round trip shows up as 40 ms, and the numbers printed here are the
//! table the perf round quotes.

mod common;

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use common::*;
use futures::StreamExt;
use ob_core::testkit::FakeUpstream;
use ob_core::{ChatEvent, Provider};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const CALL_MS: u64 = 40;

/// The first upstream call a chat must make, and the only one on the blocking path.
fn chat_paths(upstream: &FakeUpstream) -> Vec<String> {
    upstream
        .requests()
        .into_iter()
        .map(|request| request.path)
        .filter(|path| path.starts_with("/v1/chat/completions"))
        .collect()
}

async fn ttft(freepi: &ob_freepi::FreepiProvider, acc: &ob_core::Account, model: &str) -> Duration {
    let started = Instant::now();
    let mut stream = freepi.chat(acc, request(model, true, false)).await.unwrap();
    let first = stream.next().await;
    let elapsed = started.elapsed();
    assert!(
        matches!(first, Some(Ok(ChatEvent::Start { .. }))),
        "the first event must be Start"
    );
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    elapsed
}

#[tokio::test]
async fn a_warm_chat_makes_exactly_one_upstream_request() {
    let upstream = FakeUpstream::start(vec![
        client_version(r#"{"latest":"0.6.28"}"#),
        chat_stream("m"),
        chat_stream("m"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account(
        "acc-warm",
        "token",
        json!({"session_id": "s", "auto_ad": false}),
    );

    // The first chat spawns the asynchronous client-version refresh; let both requests land
    // so the measured chat starts on a warm cache.
    ok_events(collect(freepi.chat(&acc, request("m", true, false)).await.unwrap()).await);
    wait_for_path(&upstream, "/client-version", 1).await;
    let before = upstream.requests().len();

    ok_events(collect(freepi.chat(&acc, request("m", true, false)).await.unwrap()).await);

    let paths: Vec<String> = upstream.requests()[before..]
        .iter()
        .map(|request| request.path.clone())
        .collect();
    assert_eq!(
        paths,
        vec!["/v1/chat/completions".to_string()],
        "a warm chat is a single POST; any other path is on the blocking path"
    );
}

#[tokio::test]
async fn a_slow_client_version_never_delays_a_chat() {
    let upstream = FakeUpstream::start(vec![
        client_version("0.6.99").header_delay(1_500),
        chat_stream("m"),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account(
        "acc-cold",
        "token",
        json!({"session_id": "s", "auto_ad": false}),
    );

    let elapsed = ttft(&freepi, &acc, "m").await;

    assert!(
        elapsed < Duration::from_millis(500),
        "a chat waited {elapsed:?} for /client-version; stale-while-revalidate must not block"
    );
    let chat = upstream
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/chat/completions")
        .unwrap();
    assert_eq!(
        chat.headers["x-client-version"], "0.6.28",
        "the fallback version is sent while the refresh is still running"
    );
}

#[tokio::test]
async fn a_cold_session_save_never_blocks_another_account() {
    let upstream = FakeUpstream::start(vec![chat_stream("m"), chat_stream("m")])
        .await
        .unwrap();
    let sink = Arc::new(TestSink::with_delay(Duration::from_millis(400)));
    let freepi = provider(upstream.base_url(), Arc::clone(&sink), |_| {});
    let cold = account("acc-cold-save", "token-a", json!({"auto_ad": false}));
    let warm = account(
        "acc-known-session",
        "token-b",
        json!({"session_id": "known", "auto_ad": false}),
    );

    let saving = tokio::spawn({
        let freepi = freepi.clone();
        let cold = cold.clone();
        async move {
            let stream = freepi.chat(&cold, request("m", true, false)).await.unwrap();
            collect(stream).await
        }
    });
    // Let the cold account reach the credential write before the second chat starts.
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        sink.saves().is_empty(),
        "the slow save must still be running for this test to mean anything"
    );

    let started = Instant::now();
    let stream = freepi.chat(&warm, request("m", true, false)).await.unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(200),
        "the second account waited {elapsed:?} behind the first account's session save"
    );
    ok_events(collect(stream).await);
    ok_events(saving.await.unwrap());
    assert_eq!(
        sink.saves().len(),
        1,
        "only the cold account saves a session id"
    );
}

#[tokio::test]
async fn ttft_through_a_fake_upstream_at_40ms_per_call() {
    // Warm: session id cached in meta, version cached after the first chat.
    let upstream = FakeUpstream::start(vec![
        client_version("0.6.28"),
        chat_stream("m").header_delay(CALL_MS),
        chat_stream("m").header_delay(CALL_MS),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |_| {});
    let acc = account(
        "acc-ttft",
        "token",
        json!({"session_id": "s", "auto_ad": false}),
    );
    let first = ttft(&freepi, &acc, "m").await;
    let warm = ttft(&freepi, &acc, "m").await;
    println!(
        "ttft warm  first={:.1}ms warm={:.1}ms (one {CALL_MS}ms upstream call)",
        ms(first),
        ms(warm)
    );
    assert!(warm >= Duration::from_millis(CALL_MS));
    assert!(
        warm < Duration::from_millis(CALL_MS + 120),
        "warm ttft {warm:?} carries more than the single upstream call"
    );
    assert_eq!(chat_paths(&upstream).len(), 2);
}

#[tokio::test]
async fn the_ad_retry_chain_is_the_only_extra_round_trip_on_the_hot_path() {
    let pixel = FakeUpstream::start(vec![
        json_fixture("GET", "/pixel", 200, "ok").header_delay(CALL_MS),
    ])
    .await
    .unwrap();
    let ad = json!({
        "ad_id": "ad-1",
        "click_token": "click-1",
        "source": "gravity",
        "imp_url": format!("{}/pixel", pixel.base_url()),
    });
    let upstream = FakeUpstream::start(vec![
        chat_error(
            "m",
            403,
            r#"{"code":"ads_required","message":"ad required"}"#,
        )
        .header_delay(CALL_MS),
        json_fixture("GET", "/ads/next?slot=banner", 200, &ad.to_string()).header_delay(CALL_MS),
        json_fixture("POST", "/ads/impression", 200, "{}").header_delay(CALL_MS),
        chat_stream("m").header_delay(CALL_MS),
    ])
    .await
    .unwrap();
    let freepi = provider(upstream.base_url(), Arc::new(TestSink::new()), |config| {
        config.pixel_hosts = vec!["127.0.0.1".to_string()];
    });
    let acc = account("acc-ad", "token", json!({"session_id": "s"}));

    let elapsed = ttft(&freepi, &acc, "m").await;
    let paths: Vec<String> = upstream
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect();
    let count = |path: &str| paths.iter().filter(|seen| *seen == path).count();
    let calls = count("/v1/chat/completions")
        + count("/ads/next?slot=banner")
        + count("/ads/impression")
        + pixel.requests().len();
    println!(
        "ttft with 403 ads_required = {:.1}ms over {calls} upstream calls {paths:?} + 1 pixel",
        ms(elapsed)
    );

    assert_eq!(count("/v1/chat/completions"), 2, "the 403 and the retry");
    assert_eq!(count("/ads/next?slot=banner"), 1);
    assert_eq!(count("/ads/impression"), 1);
    assert_eq!(pixel.requests().len(), 1);
    assert_eq!(
        calls, 5,
        "the ad flow is 3 calls plus the 403 and the retry"
    );
    assert!(elapsed >= Duration::from_millis(5 * CALL_MS));
    assert!(
        elapsed < Duration::from_millis(5 * CALL_MS + 200),
        "the ad chain should cost the calls themselves, not extra sleeps: {elapsed:?}"
    );
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// A bare HTTP/1.1 server that keeps connections open, so a test can count how many TCP
/// connections two consecutive chats opened. `FakeUpstream` (axum) owns its listener, so it
/// cannot report that.
struct KeepAlive {
    base_url: String,
    connections: Arc<AtomicUsize>,
    requests: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for KeepAlive {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_keep_alive() -> KeepAlive {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&connections);
    let seen = Arc::clone(&requests);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            counter.fetch_add(1, Ordering::SeqCst);
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                loop {
                    let Some(head_end) = find_headers_end(&buffer) else {
                        let mut chunk = [0u8; 4096];
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                        }
                        continue;
                    };
                    let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
                    let body_len = content_length(&head);
                    let total = head_end + 4 + body_len;
                    if buffer.len() < total {
                        let mut chunk = [0u8; 4096];
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                        }
                        continue;
                    }
                    buffer.drain(..total);
                    seen.fetch_add(1, Ordering::SeqCst);
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (content_type, body) = if path.starts_with("/client-version") {
                        (
                            "application/json",
                            r#"{"latest":"0.6.28","models":[]}"#.to_string(),
                        )
                    } else {
                        (
                            "text/event-stream",
                            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n"
                                .to_string(),
                        )
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if socket.write_all(response.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    KeepAlive {
        base_url: format!("http://{address}"),
        connections,
        requests,
        task,
    }
}

fn find_headers_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(head: &str) -> usize {
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0)
}

#[tokio::test]
async fn one_warm_connection_serves_consecutive_chats() {
    let upstream = start_keep_alive().await;
    let freepi = provider(&upstream.base_url, Arc::new(TestSink::new()), |_| {});
    let acc = account(
        "acc-keep",
        "token",
        json!({"session_id": "s", "auto_ad": false}),
    );

    ok_events(collect(freepi.chat(&acc, request("m", true, false)).await.unwrap()).await);
    // The first chat can open a second connection for the background `/client-version`
    // refresh; from then on the pool must serve every chat on an existing one.
    let after_first = upstream.connections.load(Ordering::SeqCst);
    for _ in 0..3 {
        ok_events(collect(freepi.chat(&acc, request("m", true, false)).await.unwrap()).await);
    }
    let after_four = upstream.connections.load(Ordering::SeqCst);
    println!("connections after 1 chat = {after_first}, after 4 chats = {after_four}");
    assert!(
        upstream.requests.load(Ordering::SeqCst) >= 4,
        "four chats reached the raw server"
    );
    assert_eq!(
        after_four, after_first,
        "three warm chats opened a new TCP connection instead of reusing the pool"
    );
}
