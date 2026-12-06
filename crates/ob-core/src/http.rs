//! The HTTP client every `reqwest` provider uses, and header redaction for logs.

use std::{
    fmt::Display,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use futures::Stream;
use tokio::time::{Instant, Sleep, sleep};

use crate::error::{ChatError, Kind};

/// Per-phase timeouts (PRD §5.9). First-byte is adaptive and enforced by the router.
#[derive(Clone, Debug)]
pub struct HttpOpts {
    /// `socks5h://…`, `http://…`, or `None` for direct.
    pub proxy: Option<String>,
    pub connect_timeout: Duration,
    /// Time to response headers.
    pub header_timeout: Duration,
    /// Longest silence while reading a body.
    pub idle_timeout: Duration,
    pub user_agent: Option<String>,
}

impl Default for HttpOpts {
    fn default() -> Self {
        Self {
            proxy: None,
            connect_timeout: Duration::from_secs(10),
            header_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(120),
            user_agent: None,
        }
    }
}

/// Builds a pooled client (HTTP/2 when the server offers it, keep-alive, TCP_NODELAY).
/// Fails when the proxy URL is invalid; never falls back to a direct connection.
pub fn client(opts: &HttpOpts) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(opts.connect_timeout)
        .tcp_nodelay(true)
        // Keep-alive is on by default; pin the idle window so a warm connection survives
        // the gap between requests without lingering forever.
        .pool_idle_timeout(Duration::from_secs(90));

    if let Some(user_agent) = &opts.user_agent {
        builder = builder.user_agent(user_agent);
    }
    match &opts.proxy {
        Some(proxy) => {
            // `Proxy::all` also disables the system proxy. An invalid URL returns the error
            // here, so a configured proxy can never silently degrade to a direct connection.
            builder = builder.proxy(reqwest::Proxy::all(proxy)?);
        }
        // `None` means direct: do not pick up `HTTP_PROXY` from the environment.
        None => builder = builder.no_proxy(),
    }
    builder.build()
}

/// Sends `request` and fails when response headers do not arrive within `header_timeout`.
/// reqwest has no header-only timeout (its `timeout` covers the whole body), so the wait is
/// bounded here; the body is then governed by [`with_idle_timeout`].
pub async fn send_with_header_timeout(
    client: &reqwest::Client,
    request: reqwest::Request,
    header_timeout: Duration,
) -> Result<reqwest::Response, ChatError> {
    match tokio::time::timeout(header_timeout, client.execute(request)).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(error)) => Err(from_reqwest_error(error)),
        Err(_) => Err(ChatError::new(
            Kind::Upstream,
            format!(
                "upstream sent no response headers within {}ms",
                header_timeout.as_millis()
            ),
        )),
    }
}

/// Maps a reqwest transport error to `Kind::Upstream`, dropping the URL so a token in a
/// query string can never reach a log line or an error envelope.
pub fn from_reqwest_error(error: reqwest::Error) -> ChatError {
    let what = if error.is_timeout() {
        "upstream request timed out"
    } else if error.is_connect() {
        "upstream connect failed"
    } else if error.is_decode() {
        "upstream response could not be decoded"
    } else if error.is_body() {
        "upstream body failed"
    } else {
        "upstream request failed"
    };
    ChatError::new(Kind::Upstream, format!("{what}: {}", error.without_url()))
}

/// Wraps a body stream so that silence longer than `idle` becomes a `Kind::Upstream` error
/// instead of a request that hangs until the client gives up. The timer starts when the
/// consumer waits for the next chunk and resets on every chunk.
pub fn with_idle_timeout<S, E>(
    stream: S,
    idle: Duration,
) -> impl Stream<Item = Result<Bytes, ChatError>> + Send
where
    S: Stream<Item = Result<Bytes, E>> + Unpin + Send,
    E: Display + Send,
{
    IdleTimeout {
        inner: stream,
        idle,
        timer: None,
        done: false,
    }
}

struct IdleTimeout<S> {
    inner: S,
    idle: Duration,
    timer: Option<Pin<Box<Sleep>>>,
    done: bool,
}

impl<S> IdleTimeout<S> {
    fn timer(&mut self) -> &mut Pin<Box<Sleep>> {
        self.timer.get_or_insert_with(|| Box::pin(sleep(self.idle)))
    }

    fn reset_timer(&mut self) {
        let idle = self.idle;
        self.timer().as_mut().reset(Instant::now() + idle);
    }
}

impl<S, E> Stream for IdleTimeout<S>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
    E: Display,
{
    type Item = Result<Bytes, ChatError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Every field is `Unpin` (the timer is boxed), so this is safe and no pin projection
        // machinery is needed.
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        this.timer();
        match Pin::new(&mut this.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                this.reset_timer();
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(error))) => {
                this.done = true;
                Poll::Ready(Some(Err(ChatError::new(
                    Kind::Upstream,
                    format!("upstream body failed: {error}"),
                ))))
            }
            Poll::Ready(None) => {
                this.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => {
                let idle = this.idle;
                let timer = this.timer();
                match timer.as_mut().poll(cx) {
                    Poll::Ready(()) => {
                        this.done = true;
                        Poll::Ready(Some(Err(ChatError::new(
                            Kind::Upstream,
                            format!("upstream body idle for {}ms", idle.as_millis()),
                        ))))
                    }
                    Poll::Pending => Poll::Pending,
                }
            }
        }
    }
}

/// Header names whose values never reach logs or fixtures.
pub const SECRET_HEADERS: &[&str] = &[
    "authorization",
    "cookie",
    "set-cookie",
    "dpop",
    "x-api-key",
    "proxy-authorization",
    "cf-access-client-secret",
];

/// Returns `value` unchanged for safe headers and `"[redacted]"` for secret ones.
pub fn redact_header<'a>(name: &str, value: &'a str) -> &'a str {
    if SECRET_HEADERS.iter().any(|h| name.eq_ignore_ascii_case(h)) {
        "[redacted]"
    } else {
        value
    }
}

/// Masks the values of query parameters that carry credentials. Everything else is kept so
/// the URL still identifies the upstream call in a log or fixture.
pub fn redact_url(url: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(url) else {
        // Fail closed: an unparseable URL still cannot leak its query string.
        return match url.split_once('?') {
            Some((head, _)) => format!("{head}?[redacted]"),
            None => url.to_string(),
        };
    };
    if parsed.query().is_none() {
        return url.to_string();
    }
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(name, value)| {
            let name = name.into_owned();
            let value = if is_secret_param(&name) {
                "[redacted]".to_string()
            } else {
                value.into_owned()
            };
            (name, value)
        })
        .collect();
    parsed.query_pairs_mut().clear().extend_pairs(
        pairs
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str())),
    );
    parsed.to_string()
}

fn is_secret_param(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "key" | "sig" | "signature" | "code" | "password" | "secret" | "auth" | "apikey"
    ) || name.contains("token")
        || name.contains("secret")
        || name.ends_with("_key")
        || name.ends_with("-key")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use futures::StreamExt;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn opts() -> HttpOpts {
        HttpOpts {
            connect_timeout: Duration::from_secs(2),
            header_timeout: Duration::from_millis(100),
            idle_timeout: Duration::from_millis(100),
            ..Default::default()
        }
    }

    /// Loopback server: reads the request, then either stalls before headers or sends
    /// headers plus a partial body and stalls.
    async fn stall_server(stall_headers: bool) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    if !stall_headers {
                        let _ = socket
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
                            .await;
                    }
                    // Hold the connection open without sending anything else.
                    tokio::time::sleep(Duration::from_secs(30)).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn header_timeout_ends_a_stalled_request() {
        let base = stall_server(true).await;
        let client = client(&opts()).unwrap();
        let request = client.get(format!("{base}/stall")).build().unwrap();
        let error = send_with_header_timeout(&client, request, opts().header_timeout)
            .await
            .unwrap_err();
        assert_eq!(error.kind, Kind::Upstream);
        assert!(error.message.contains("no response headers"));
    }

    #[tokio::test]
    async fn idle_timeout_ends_a_silent_body() {
        let base = stall_server(false).await;
        let client = client(&opts()).unwrap();
        let response = client.get(format!("{base}/stall")).send().await.unwrap();
        let mut body = with_idle_timeout(response.bytes_stream(), opts().idle_timeout);
        let error = loop {
            match tokio::time::timeout(Duration::from_secs(2), body.next())
                .await
                .unwrap()
            {
                Some(Ok(_partial)) => continue,
                Some(Err(error)) => break error,
                None => panic!("body ended without the idle error"),
            }
        };
        assert_eq!(error.kind, Kind::Upstream);
        assert!(error.message.contains("idle"));
    }

    #[tokio::test]
    async fn invalid_proxy_url_is_rejected() {
        let opts = HttpOpts {
            proxy: Some("socks5h://not a url".to_string()),
            ..Default::default()
        };
        assert!(client(&opts).is_err());
    }

    #[tokio::test]
    async fn configured_proxy_never_falls_back_to_direct() {
        let base = stall_server(false).await;
        let opts = HttpOpts {
            proxy: Some("http://127.0.0.1:1".to_string()),
            connect_timeout: Duration::from_millis(300),
            ..Default::default()
        };
        let client = client(&opts).unwrap();
        // If reqwest silently went direct, the stall server would answer with headers and
        // this request would succeed.
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            client.get(format!("{base}/through-proxy")).send(),
        )
        .await
        .unwrap();
        assert!(result.is_err());
    }

    #[test]
    fn redact_url_masks_credentials_and_keeps_the_rest() {
        assert_eq!(
            redact_url("https://x.test/a?key=abc&model=gemini&access_token=t&sig=s&page=2"),
            "https://x.test/a?key=%5Bredacted%5D&model=gemini&access_token=%5Bredacted%5D&sig=%5Bredacted%5D&page=2"
        );
        assert_eq!(
            redact_url("https://x.test/a?model=gemini"),
            "https://x.test/a?model=gemini"
        );
        assert_eq!(redact_url("https://x.test/a"), "https://x.test/a");
        assert_eq!(redact_url("not a url?token=abc"), "not a url?[redacted]");
    }

    #[test]
    fn redact_header_covers_the_secret_headers() {
        assert_eq!(redact_header("Authorization", "Bearer x"), "[redacted]");
        assert_eq!(redact_header("x-api-key", "k"), "[redacted]");
        assert_eq!(
            redact_header("content-type", "application/json"),
            "application/json"
        );
    }
}
