//! Google session keepalive, borrowed from gsb `internal/cookies/rotate.go`.
//!
//! Two paths keep a browser session alive without a browser:
//!
//! 1. `POST https://accounts.google.com/RotateCookies` with the literal sentinel
//!    `[000,"-0000000000000000000"]`, renewing `__Secure-1PSIDTS` / `__Secure-3PSIDTS`.
//!    Calling it twice inside one minute makes Google answer 429, so the account is gated
//!    for 60 s and the second call returns without touching the network.
//! 2. `GET .../RotateCookiesPage?og_pid=658` → `POST /RotateCookies` with
//!    `[658,"<id>"]`, renewing `SIDCC` / `__Secure-*PSIDCC`.
//!
//! The page's `init('<id>', <x>, <interval>)` also carries the next rotation interval. It is
//! clamped to 60 s – 1 h, defaulting to 9 minutes.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

use ob_core::{ChatError, Kind};
use wreq::Client;

use crate::{
    client::{
        ACCEPT_LANGUAGE_VALUE, RequestKind, SEC_CH_UA, SEC_CH_UA_ARCH, SEC_CH_UA_BITNESS,
        SEC_CH_UA_FULL_VERSION_LIST, SEC_CH_UA_PLATFORM, SEC_CH_UA_PLATFORM_VERSION, USER_AGENT,
        orig_headers_for,
    },
    cookies::Jar,
};

pub const ROTATE_POST_URL: &str = "https://accounts.google.com/RotateCookies";
pub const ROTATE_PAGE_URL: &str = "https://accounts.google.com/RotateCookiesPage?og_pid=658&rot=3&origin=https%3A%2F%2Fgemini.google.com&exp_id=0";
/// Must go on the wire verbatim, leading zeros included: Google parses the padded branch.
pub const SENTINEL_BODY: &str = r#"[000,"-0000000000000000000"]"#;
pub const MIN_SENTINEL_INTERVAL: Duration = Duration::from_secs(60);
pub const DEFAULT_ROTATE_INTERVAL: Duration = Duration::from_secs(9 * 60);
pub const MAX_ROTATE_INTERVAL: Duration = Duration::from_secs(60 * 60);
const ROTATE_TIMEOUT: Duration = Duration::from_secs(20);

/// One rotation attempt. `status` is the last HTTP status observed through either path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rotation {
    pub status: Option<u16>,
    pub rotated: bool,
    pub next_interval: Duration,
    pub retry_after: Option<Duration>,
}

/// Per-account 60 s sentinel gate (gsb `lastPSIDTSAt`).
#[derive(Default)]
pub struct Rotator {
    last_sentinel: Mutex<HashMap<String, Instant>>,
}

impl Rotator {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when the sentinel path may run for `account_id` at `now`.
    pub fn sentinel_due(&self, account_id: &str, now: Instant) -> bool {
        let last = self
            .last_sentinel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(account_id)
            .copied();
        last.is_none_or(|last| now.saturating_duration_since(last) >= MIN_SENTINEL_INTERVAL)
    }

    /// Clears the 60 s gate so a manual rotation runs immediately.
    pub fn allow_now(&self, account_id: &str) {
        self.last_sentinel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(account_id);
    }

    pub async fn rotate(
        &self,
        client: &Client,
        post_url: &str,
        page_url: &str,
        account_id: &str,
        jar: &mut Jar,
        now: Instant,
    ) -> Result<Rotation, ChatError> {
        let mut next_interval = DEFAULT_ROTATE_INTERVAL;

        // The sentinel path is gated. Returning here is deliberate: falling through to the
        // iframe path would call /RotateCookies anyway and provoke the same 429.
        if !self.sentinel_due(account_id, now) {
            return Ok(Rotation {
                status: None,
                rotated: false,
                next_interval: clamp_rotate_interval(next_interval),
                retry_after: None,
            });
        }

        let mut rotated = false;
        let mut last_status = None;
        let mut retry_after = None;
        let cookie = jar.header();

        if cookie.is_empty() {
            return Err(ChatError::new(
                Kind::Auth,
                "gemini cookie jar is empty; nothing to rotate",
            )
            .with_code("missing_core_cookies"));
        }

        let sentinel = client
            .post(post_url)
            .orig_headers(orig_headers_for(RequestKind::Cors))
            .header("x-same-domain", "1")
            .header("content-type", "application/json")
            .header("origin", "https://accounts.google.com")
            .header("referer", "https://accounts.google.com/")
            .header("sec-fetch-site", "same-origin")
            .header("sec-fetch-mode", "cors")
            .header("sec-fetch-dest", "empty")
            .header("cookie", cookie.clone())
            .header("user-agent", USER_AGENT)
            .header("sec-ch-ua", SEC_CH_UA)
            .header("sec-ch-ua-mobile", "?0")
            .header("sec-ch-ua-full-version-list", SEC_CH_UA_FULL_VERSION_LIST)
            .header("sec-ch-ua-arch", SEC_CH_UA_ARCH)
            .header("sec-ch-ua-platform-version", SEC_CH_UA_PLATFORM_VERSION)
            .header("sec-ch-ua-model", "\"\"")
            .header("sec-ch-ua-bitness", SEC_CH_UA_BITNESS)
            .header("sec-ch-ua-wow64", "?0")
            .header("sec-ch-ua-platform", SEC_CH_UA_PLATFORM)
            .header("accept", "*/*")
            .header("accept-language", ACCEPT_LANGUAGE_VALUE)
            .header("accept-encoding", "gzip, deflate, br, zstd")
            .header("priority", "u=1, i")
            .timeout(ROTATE_TIMEOUT)
            .body(SENTINEL_BODY)
            .send()
            .await;

        if let Ok(response) = sentinel {
            let status = response.status().as_u16();
            last_status = Some(status);
            retry_after = retry_after_of(&response);
            self.note_sentinel(account_id, now, status);
            if status == 200 {
                let set_cookies = set_cookies(&response);
                let now_wall = SystemTime::now();
                if jar.absorb_set_cookie(&set_cookies, now_wall) {
                    rotated = Jar::has_essential_update(&set_cookies, now_wall);
                }
                return Ok(Rotation {
                    status: Some(200),
                    rotated,
                    next_interval: clamp_rotate_interval(next_interval),
                    retry_after,
                });
            }
            if matches!(status, 401 | 403 | 429) {
                return Ok(Rotation {
                    status: Some(status),
                    rotated: false,
                    next_interval: clamp_rotate_interval(next_interval),
                    retry_after,
                });
            }
        }

        // Fallback path: the iframe page hands out the short-lived SIDCC rotation id.
        let page = client
            .get(page_url)
            .orig_headers(orig_headers_for(RequestKind::Iframe))
            .header("cookie", cookie.clone())
            .header("user-agent", USER_AGENT)
            .header("accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7")
            .header("accept-language", ACCEPT_LANGUAGE_VALUE)
            .header("accept-encoding", "gzip, deflate, br, zstd")
            .header("sec-ch-ua", SEC_CH_UA)
            .header("sec-ch-ua-mobile", "?0")
            .header("sec-ch-ua-platform", SEC_CH_UA_PLATFORM)
            .header("upgrade-insecure-requests", "1")
            .header("sec-fetch-site", "same-site")
            .header("sec-fetch-mode", "navigate")
            .header("sec-fetch-user", "?1")
            .header("sec-fetch-dest", "iframe")
            .header("referer", "https://gemini.google.com/")
            .header("priority", "u=0, i")
            .timeout(ROTATE_TIMEOUT)
            .send()
            .await;

        let page = match page {
            Ok(page) => page,
            Err(error) => {
                return Err(ChatError::new(
                    Kind::Upstream,
                    format!("gemini cookie rotation failed: {error}"),
                )
                .with_code("rotate_transport_error"));
            }
        };
        let page_status = page.status().as_u16();
        if last_status.is_none() || matches!(page_status, 401 | 403 | 429) {
            last_status = Some(page_status);
            retry_after = retry_after_of(&page);
        }
        if page_status != 200 {
            return Ok(Rotation {
                status: last_status,
                rotated: false,
                next_interval: clamp_rotate_interval(next_interval),
                retry_after,
            });
        }

        let page_set_cookies = set_cookies(&page);
        let page_body = page.text().await.unwrap_or_default();
        let before = jar.clone();
        let now_wall = SystemTime::now();
        if jar.absorb_set_cookie(&page_set_cookies, now_wall) {
            rotated |= Jar::has_essential_update(&page_set_cookies, now_wall);
        }

        if let Some((rot_id, interval)) = parse_rotate_init(&page_body) {
            if let Some(interval) = interval {
                next_interval = interval;
            }
            let body = format!("[658,{rot_id:?}]");
            let post = client
                .post(post_url)
                .orig_headers(orig_headers_for(RequestKind::Cors))
                .header("x-same-domain", "1")
                .header("content-type", "application/json")
                .header("origin", "https://accounts.google.com")
                .header("referer", page_url)
                .header("sec-fetch-site", "same-origin")
                .header("sec-fetch-mode", "same-origin")
                .header("sec-fetch-dest", "empty")
                .header("cookie", jar.header())
                .header("user-agent", USER_AGENT)
                .header("sec-ch-ua", SEC_CH_UA)
                .header("sec-ch-ua-mobile", "?0")
                .header("sec-ch-ua-full-version-list", SEC_CH_UA_FULL_VERSION_LIST)
                .header("sec-ch-ua-arch", SEC_CH_UA_ARCH)
                .header("sec-ch-ua-platform-version", SEC_CH_UA_PLATFORM_VERSION)
                .header("sec-ch-ua-model", "\"\"")
                .header("sec-ch-ua-bitness", SEC_CH_UA_BITNESS)
                .header("sec-ch-ua-wow64", "?0")
                .header("sec-ch-ua-platform", SEC_CH_UA_PLATFORM)
                .header("accept", "*/*")
                .header("accept-language", ACCEPT_LANGUAGE_VALUE)
                .header("accept-encoding", "gzip, deflate, br, zstd")
                .header("priority", "u=1, i")
                .timeout(ROTATE_TIMEOUT)
                .body(body)
                .send()
                .await;
            let post = match post {
                Ok(post) => post,
                Err(error) => {
                    return Err(ChatError::new(
                        Kind::Upstream,
                        format!("gemini cookie rotation failed: {error}"),
                    )
                    .with_code("rotate_transport_error"));
                }
            };
            let post_status = post.status().as_u16();
            last_status = Some(post_status);
            retry_after = retry_after_of(&post);
            if post_status == 200 {
                let set_cookies = set_cookies(&post);
                let now_wall = SystemTime::now();
                if jar.absorb_set_cookie(&set_cookies, now_wall) {
                    rotated |= Jar::has_essential_update(&set_cookies, now_wall);
                }
            } else {
                // gsb restores the pre-page jar: a rejected POST must not keep a
                // half-applied rotation.
                *jar = before;
                rotated = false;
            }
        }

        if last_status != Some(200) {
            rotated = false;
        }
        Ok(Rotation {
            status: last_status,
            rotated,
            next_interval: clamp_rotate_interval(next_interval),
            retry_after,
        })
    }

    fn note_sentinel(&self, account_id: &str, now: Instant, status: u16) {
        if matches!(status, 200 | 401 | 403 | 429) {
            self.last_sentinel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(account_id.to_string(), now);
        }
    }
}

/// Clamps a rotation interval into [60 s, 1 h]; defaults to 9 minutes (`rotate.go:45`).
pub fn clamp_rotate_interval(interval: Duration) -> Duration {
    if interval.is_zero() {
        return DEFAULT_ROTATE_INTERVAL;
    }
    interval.clamp(MIN_SENTINEL_INTERVAL, MAX_ROTATE_INTERVAL)
}

/// Parses `init('<id>', <x>, <interval>)`. The third number is the server's next interval;
/// the middle one is ignored like gsb does.
pub fn parse_rotate_init(body: &str) -> Option<(String, Option<Duration>)> {
    let start = body.find("init('")? + "init('".len();
    let id_len = body[start..].find('\'')?;
    if !(4..=64).contains(&id_len) {
        return None;
    }
    let id = &body[start..start + id_len];
    if id.chars().any(char::is_control) {
        return None;
    }
    let rest = &body[start + id_len..];
    let end = rest.find(')')?;
    let mut numbers = Vec::new();
    let mut current = String::new();
    for ch in rest[..end].chars() {
        if ch.is_ascii_digit() || ch == '.' {
            current.push(ch);
        } else if !current.is_empty() {
            numbers.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        numbers.push(current);
    }
    let interval = numbers
        .last()
        .and_then(|raw| raw.parse::<f64>().ok())
        .filter(|seconds| *seconds > 0.0)
        .map(Duration::from_secs_f64);
    Some((id.to_string(), interval))
}

fn set_cookies(response: &wreq::Response) -> Vec<String> {
    response
        .headers()
        .get_all(wreq::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok().map(str::to_string))
        .collect()
}

fn retry_after_of(response: &wreq::Response) -> Option<Duration> {
    response
        .headers()
        .get(wreq::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::test_support::{fixture, full_cookie};
    use ob_core::testkit::FakeUpstream;

    fn jar() -> Jar {
        Jar::parse(&full_cookie())
    }

    #[tokio::test]
    async fn clamp_and_init_parsing_follow_gsb() {
        assert_eq!(
            clamp_rotate_interval(Duration::ZERO),
            DEFAULT_ROTATE_INTERVAL
        );
        assert_eq!(
            clamp_rotate_interval(Duration::from_secs(5)),
            MIN_SENTINEL_INTERVAL
        );
        assert_eq!(
            clamp_rotate_interval(Duration::from_secs(7200)),
            MAX_ROTATE_INTERVAL
        );
        let page = "<script>init('AB12cd34', 1.5, 1200.0)</script>";
        assert_eq!(
            parse_rotate_init(page),
            Some(("AB12cd34".to_string(), Some(Duration::from_secs(1200))))
        );
        assert_eq!(parse_rotate_init("<script>nothing</script>"), None);
        assert_eq!(parse_rotate_init("init('ab',1,2)"), None);
    }

    #[tokio::test]
    async fn sentinel_path_rotates_and_saves_the_canonical_jar() {
        let upstream = FakeUpstream::start(vec![fixture("POST", "/RotateCookies", 200).header(
            "set-cookie",
            "__Secure-1PSIDTS=fresh; Path=/; Secure; HttpOnly",
        )])
        .await
        .unwrap();
        let client = crate::client::Clients::new().get(None).unwrap();
        let rotator = Rotator::new();
        let mut jar = jar();
        let before = jar.header();
        let now = Instant::now();
        let rotation = rotator
            .rotate(
                &client,
                &format!("{}/RotateCookies", upstream.base_url()),
                &format!("{}/RotateCookiesPage", upstream.base_url()),
                "acct",
                &mut jar,
                now,
            )
            .await
            .unwrap();
        assert_eq!(rotation.status, Some(200));
        assert!(rotation.rotated);
        assert_eq!(jar.get("__Secure-1PSIDTS"), Some("fresh"));
        let request = upstream.requests().remove(0);
        assert_eq!(request.method, "POST");
        assert_eq!(String::from_utf8(request.body).unwrap(), SENTINEL_BODY);
        assert_eq!(
            request.headers.get("cookie").unwrap(),
            &before,
            "rotation sends the canonical jar, not the raw import"
        );
        assert_eq!(
            request.headers.get("content-type").unwrap(),
            "application/json"
        );
        assert_eq!(
            request.headers.get("origin").unwrap(),
            "https://accounts.google.com"
        );
        assert!(request.headers.contains_key("sec-ch-ua"));
        assert_eq!(request.headers.get("sec-fetch-mode").unwrap(), "cors");
    }

    #[tokio::test]
    async fn second_call_within_sixty_seconds_touches_no_network() {
        let upstream = FakeUpstream::start(vec![
            fixture("POST", "/RotateCookies", 200).header("set-cookie", "__Secure-1PSIDTS=one"),
        ])
        .await
        .unwrap();
        let client = crate::client::Clients::new().get(None).unwrap();
        let rotator = Rotator::new();
        let mut jar = jar();
        let now = Instant::now();
        let post = format!("{}/RotateCookies", upstream.base_url());
        let page = format!("{}/RotateCookiesPage", upstream.base_url());
        rotator
            .rotate(&client, &post, &page, "acct", &mut jar, now)
            .await
            .unwrap();
        let second = rotator
            .rotate(
                &client,
                &post,
                &page,
                "acct",
                &mut jar,
                now + Duration::from_secs(30),
            )
            .await
            .unwrap();
        assert_eq!(second.status, None);
        assert!(!second.rotated);
        assert_eq!(upstream.requests().len(), 1);
        assert!(rotator.sentinel_due("acct", now + Duration::from_secs(61)));
    }

    #[tokio::test]
    async fn sentinel_401_403_429_stop_without_the_iframe_path() {
        for status in [401, 403, 429] {
            let upstream = FakeUpstream::start(vec![fixture("POST", "/RotateCookies", status)])
                .await
                .unwrap();
            let client = crate::client::Clients::new().get(None).unwrap();
            let rotator = Rotator::new();
            let mut jar = jar();
            let rotation = rotator
                .rotate(
                    &client,
                    &format!("{}/RotateCookies", upstream.base_url()),
                    &format!("{}/RotateCookiesPage", upstream.base_url()),
                    "acct",
                    &mut jar,
                    Instant::now(),
                )
                .await
                .unwrap();
            assert_eq!(rotation.status, Some(status));
            assert!(!rotation.rotated);
            assert_eq!(upstream.requests().len(), 1);
        }
    }

    #[tokio::test]
    async fn iframe_path_posts_the_658_id_and_honours_the_page_interval() {
        let upstream = FakeUpstream::start(vec![
            fixture("POST", "/RotateCookies", 500),
            fixture("GET", "/RotateCookiesPage", 200)
                .chunk(r#"<script>init('AB12cd34', 1.5, 1800.0)</script>"#, 0),
            fixture("POST", "/RotateCookies", 200).header("set-cookie", "__Secure-1PSIDCC=freshcc"),
        ])
        .await
        .unwrap();
        let client = crate::client::Clients::new().get(None).unwrap();
        let rotator = Rotator::new();
        let mut jar = jar();
        let rotation = rotator
            .rotate(
                &client,
                &format!("{}/RotateCookies", upstream.base_url()),
                &format!("{}/RotateCookiesPage", upstream.base_url()),
                "acct",
                &mut jar,
                Instant::now(),
            )
            .await
            .unwrap();
        assert_eq!(rotation.status, Some(200));
        assert!(rotation.rotated);
        assert_eq!(rotation.next_interval, Duration::from_secs(1800));
        let requests = upstream.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2].method, "POST");
        assert_eq!(
            String::from_utf8(requests[2].body.clone()).unwrap(),
            r#"[658,"AB12cd34"]"#
        );
    }

    #[tokio::test]
    async fn rejected_iframe_post_restores_the_pre_page_jar() {
        let upstream = FakeUpstream::start(vec![
            fixture("POST", "/RotateCookies", 500),
            fixture("GET", "/RotateCookiesPage", 200)
                .header("set-cookie", "SIDCC=page-value")
                .chunk("<script>init('AB12cd34', 1.5, 1200.0)</script>", 0),
            fixture("POST", "/RotateCookies", 429),
        ])
        .await
        .unwrap();
        let client = crate::client::Clients::new().get(None).unwrap();
        let rotator = Rotator::new();
        let mut jar = jar();
        let before = jar.header();
        let rotation = rotator
            .rotate(
                &client,
                &format!("{}/RotateCookies", upstream.base_url()),
                &format!("{}/RotateCookiesPage", upstream.base_url()),
                "acct",
                &mut jar,
                Instant::now(),
            )
            .await
            .unwrap();
        assert_eq!(rotation.status, Some(429));
        assert!(!rotation.rotated);
        assert_eq!(jar.header(), before, "a rejected POST keeps the old jar");
    }

    #[tokio::test]
    async fn deletion_only_200_is_not_reported_as_rotated() {
        let upstream = FakeUpstream::start(vec![
            fixture("POST", "/RotateCookies", 200).header("set-cookie", "SIDCC=; Max-Age=0"),
        ])
        .await
        .unwrap();
        let client = crate::client::Clients::new().get(None).unwrap();
        let rotator = Rotator::new();
        let mut jar = jar();
        let rotation = rotator
            .rotate(
                &client,
                &format!("{}/RotateCookies", upstream.base_url()),
                &format!("{}/RotateCookiesPage", upstream.base_url()),
                "acct",
                &mut jar,
                Instant::now(),
            )
            .await
            .unwrap();
        assert_eq!(rotation.status, Some(200));
        assert!(!rotation.rotated);
        assert_eq!(jar.get("SIDCC"), None);
    }

    #[test]
    fn rotate_never_logs_cookie_values() {
        let jar = jar();
        let text = format!("{jar:?}");
        assert!(!text.contains("v-secure-1psidts"));
        assert!(text.contains("__Secure-1PSIDTS"));
    }
}
