//! The `/app` handshake and batchexecute transport.
//!
//! `/app` is the only place Google hands out the XSRF token (`SNlM0e`), the build label
//! (`cfb2h`) and `f.sid`. StreamGenerate carries `at` as a form field and the rest in the
//! query; catalog and quota calls use batchexecute with a `SAPISIDHASH` header instead.
//!
//! Sources: gsb `client.go:695` (bootstrap) and `client.go:1110` (BatchExec).

use ob_core::{ChatError, Kind};
use serde_json::{Value, json};
use wreq::Client;

use crate::{
    client::{
        ACCEPT_LANGUAGE_VALUE, SEC_CH_UA, SEC_CH_UA_FULL_VERSION_LIST, SEC_CH_UA_PLATFORM,
        USER_AGENT,
    },
    config::GeminiConfig,
    cookies::{Jar, Tokens, sapisid_hash},
    error::{classify_http_status, classify_rpc_code},
    request::{encode_component, encode_query},
    rotate::Rotator,
};

const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

/// Values from one `/app` load.
#[derive(Clone, Debug)]
pub struct Bootstrap {
    pub tokens: Tokens,
    pub email: Option<String>,
    /// Extracted `qKIAYe`/`q2k` upload push id (`feeds/<id>`), when advertised on `/app`.
    pub push_id: Option<String>,
    /// Extracted `Ylro7b` client context token for resumable uploads.
    pub pctx: Option<String>,
    /// Set when `/app` or its fallback rotation updated a cookie, so the caller can persist the jar.
    pub cookies_changed: bool,
}

/// Optional cookie-rotation fallback during `/app` bootstrap (gsb `client.go:818-851`).
pub struct BootstrapRotate<'a> {
    pub rotator: &'a Rotator,
    pub account_id: &'a str,
}

/// Loads `/app` over the account's client, following only safe same-origin redirects.
/// When `/app` returns non-200 or omits `SNlM0e` (and status is not 429), optionally runs one
/// cookie rotation and retries `/app` before declaring `Kind::Auth`.
pub async fn bootstrap(
    client: &Client,
    config: &GeminiConfig,
    jar: &mut Jar,
    auth_user: u32,
    bl_override: Option<&str>,
) -> Result<Bootstrap, ChatError> {
    bootstrap_with_rotate(client, config, jar, auth_user, bl_override, None).await
}

pub async fn bootstrap_with_rotate(
    client: &Client,
    config: &GeminiConfig,
    jar: &mut Jar,
    auth_user: u32,
    bl_override: Option<&str>,
    rotate: Option<BootstrapRotate<'_>>,
) -> Result<Bootstrap, ChatError> {
    let mut changed = false;
    let (mut status, mut body) =
        fetch_app_page(client, config, jar, auth_user, &mut changed).await?;
    let mut at = if status == 200 {
        extract_json_string(&body, "SNlM0e").unwrap_or_default()
    } else {
        String::new()
    };

    if (status != 200 || at.is_empty())
        && status != 429
        && let Some(rotate) = rotate
    {
        let before = jar.header();
        if let Ok(rot) = rotate
            .rotator
            .rotate(
                client,
                &config.rotate_post_url,
                &config.rotate_page_url,
                rotate.account_id,
                jar,
                std::time::Instant::now(),
            )
            .await
        {
            if rot.status == Some(429) {
                let mut err = ChatError::new(
                    Kind::RateLimit,
                    "cookie rotation rate limited during bootstrap (HTTP 429)",
                )
                .with_code("rate_limit_error")
                .with_status(429);
                if let Some(retry_after) = rot.retry_after {
                    err = err.with_retry_after(retry_after);
                }
                return Err(err);
            }
            if rot.rotated || jar.header() != before {
                changed = true;
                let (retry_status, retry_body) =
                    fetch_app_page(client, config, jar, auth_user, &mut changed).await?;
                status = retry_status;
                body = retry_body;
                at = if status == 200 {
                    extract_json_string(&body, "SNlM0e").unwrap_or_default()
                } else {
                    String::new()
                };
            }
        }
    }

    if status != 200 {
        return Err(classify_http_status(status, &body));
    }
    let bl = extract_json_string(&body, "cfb2h")
        .filter(|value| !value.is_empty())
        .or_else(|| bl_override.map(str::to_string))
        .unwrap_or_else(|| config.default_bl.clone());
    let fsid = extract_json_string(&body, "FdrFJe").unwrap_or_default();

    if at.is_empty() {
        let lower = body.to_ascii_lowercase();
        if lower.contains("tos_violation") || lower.contains("permission_denied") {
            return Err(ChatError::new(
                Kind::Banned,
                "gemini rejected the account (TOS_VIOLATION / PERMISSION_DENIED)",
            )
            .with_code("upstream_account_banned")
            .with_status(403));
        }
        return Err(expired(
            "could not extract SNlM0e (at token); the saved session is expired or incomplete",
        ));
    }

    let push_id = extract_push_id(&body);
    let pctx = extract_json_string(&body, "Ylro7b").filter(|v| (4..=400).contains(&v.len()));

    Ok(Bootstrap {
        tokens: Tokens { at, bl, fsid },
        email: extract_json_string(&body, "oPEP7c")
            .or_else(|| extract_json_string(&body, "email"))
            .or_else(|| extract_json_string(&body, "userEmail")),
        push_id,
        pctx,
        cookies_changed: changed,
    })
}

async fn fetch_app_page(
    client: &Client,
    config: &GeminiConfig,
    jar: &mut Jar,
    auth_user: u32,
    changed: &mut bool,
) -> Result<(u16, String), ChatError> {
    let mut url = config.app_url(auth_user);
    let mut response = None;
    for hop in 0..=config.max_bootstrap_redirects {
        let request = client
            .get(&url)
            .orig_headers(crate::client::orig_headers_for(
                crate::client::RequestKind::Navigate,
            ))
            .header("cookie", jar.header())
            .header("user-agent", USER_AGENT)
            .header("accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7")
            .header("accept-language", ACCEPT_LANGUAGE_VALUE)
            .header("accept-encoding", "gzip, deflate, br, zstd")
            .header("sec-ch-ua", SEC_CH_UA)
            .header("sec-ch-ua-mobile", "?0")
            .header("sec-ch-ua-platform", SEC_CH_UA_PLATFORM)
            .header("upgrade-insecure-requests", "1")
            .header("sec-fetch-site", "none")
            .header("sec-fetch-mode", "navigate")
            .header("sec-fetch-user", "?1")
            .header("sec-fetch-dest", "document")
            .header("priority", "u=0, i")
            .timeout(config.header_timeout);
        let next = match tokio::time::timeout(config.header_timeout, request.send()).await {
            Ok(Ok(next)) => next,
            Ok(Err(error)) => {
                return Err(ChatError::new(
                    Kind::Upstream,
                    format!("gemini /app request failed: {error}"),
                )
                .with_code("upstream_transport_error"));
            }
            Err(_) => {
                return Err(ChatError::new(
                    Kind::Upstream,
                    "gemini /app did not answer before the header timeout",
                )
                .with_code("header_timeout"));
            }
        };
        let status = next.status().as_u16();
        *changed |= jar.absorb_set_cookie(&set_cookies(&next), std::time::SystemTime::now());
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = next
                .headers()
                .get(wreq::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .trim()
                .to_string();
            if location.is_empty() {
                return Err(classify_http_status(status, ""));
            }
            if is_sign_in_location(&location) {
                return Err(expired("gemini redirected /app to the Google sign-in page"));
            }
            let Some(target) = safe_redirect(&url, &location, config, auth_user) else {
                return Err(ChatError::new(
                    Kind::Upstream,
                    format!("gemini /app redirected to an unexpected location: {location}"),
                )
                .with_code("unsafe_redirect"));
            };
            if hop == config.max_bootstrap_redirects {
                break;
            }
            url = target;
            continue;
        }
        response = Some(next);
        break;
    }

    let Some(response) = response else {
        return Err(
            ChatError::new(Kind::Upstream, "gemini /app redirected too many times")
                .with_code("upstream_redirect_loop"),
        );
    };
    let status = response.status().as_u16();
    let body = bounded_body(response).await?;
    Ok((status, body))
}

/// Parameters for one batchexecute RPC.
pub struct BatchRequest<'a> {
    pub rpc_id: &'a str,
    pub payload: &'a str,
    pub auth_user: u32,
    pub req_id: i64,
    /// Optional `source-path` override (used by `hNvQHb` async video polls to send `/app/<cid>`).
    pub source_path: Option<&'a str>,
}

/// One batchexecute RPC. Absorbs any `Set-Cookie` headers into `jar` and returns the decoded
/// `wrb.fr` payload for `req.rpc_id`.
pub async fn batch_call(
    client: &Client,
    config: &GeminiConfig,
    jar: &mut Jar,
    tokens: &Tokens,
    req: BatchRequest<'_>,
) -> Result<Value, ChatError> {
    let default_source = config.source_path(req.auth_user);
    let source_path = req.source_path.unwrap_or(&default_source);
    let req_id_str = req.req_id.to_string();
    let auth_user_str = req.auth_user.to_string();
    let mut params: Vec<(&str, &str)> = vec![
        ("rpcids", req.rpc_id),
        ("source-path", source_path),
        ("hl", &config.locale),
        ("_reqid", &req_id_str),
        ("rt", "c"),
    ];
    if !tokens.bl.is_empty() {
        params.push(("bl", &tokens.bl));
    }
    if !tokens.fsid.is_empty() {
        params.push(("f.sid", &tokens.fsid));
    }
    if req.auth_user > 0 {
        params.push(("authuser", &auth_user_str));
    }
    let query = encode_query(&params);
    let f_req = json!([[[req.rpc_id, req.payload, null, "generic"]]]).to_string();
    let body = format!(
        "at={}&f.req={}",
        encode_component(&tokens.at),
        encode_component(&f_req)
    );
    let model_header = json!([
        1,
        null,
        null,
        null,
        null,
        null,
        null,
        null,
        [4, 5, 6, 8],
        null,
        null,
        null,
        null,
        null,
        null,
        null,
        tokens.fsid
    ])
    .to_string();

    let mut request = client
        .post(format!("{}?{query}", config.batch_url()))
        .orig_headers(crate::client::orig_headers_for(
            crate::client::RequestKind::Cors,
        ))
        .header(
            "content-type",
            "application/x-www-form-urlencoded;charset=utf-8",
        )
        .header("x-same-domain", "1")
        .header("x-goog-ext-525001261-jspb", model_header.trim())
        .header("x-goog-ext-73010989-jspb", "[0]")
        .header("cookie", jar.header())
        .header("user-agent", USER_AGENT)
        .header("accept", "*/*")
        .header("origin", config.base_url.clone())
        .header("referer", format!("{}{}", config.base_url, default_source))
        .header("sec-ch-ua", SEC_CH_UA)
        .header("sec-ch-ua-mobile", "?0")
        .header("sec-ch-ua-full-version-list", SEC_CH_UA_FULL_VERSION_LIST)
        .header("sec-ch-ua-arch", crate::client::SEC_CH_UA_ARCH)
        .header(
            "sec-ch-ua-platform-version",
            crate::client::SEC_CH_UA_PLATFORM_VERSION,
        )
        .header("sec-ch-ua-model", "\"\"")
        .header("sec-ch-ua-bitness", crate::client::SEC_CH_UA_BITNESS)
        .header("sec-ch-ua-wow64", "?0")
        .header("sec-ch-ua-platform", SEC_CH_UA_PLATFORM)
        .header("sec-fetch-site", "same-origin")
        .header("sec-fetch-mode", "cors")
        .header("sec-fetch-dest", "empty")
        .header("accept-language", ACCEPT_LANGUAGE_VALUE)
        .header("accept-encoding", "gzip, deflate, br, zstd")
        .header("priority", "u=1, i")
        .timeout(config.header_timeout)
        .body(body);
    if let Some(hash) = sapisid_hash(jar, &config.base_url, unix_now()) {
        request = request.header("authorization", hash);
    }
    let response = match tokio::time::timeout(config.header_timeout, request.send()).await {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            return Err(ChatError::new(
                Kind::Upstream,
                format!("gemini batchexecute failed: {error}"),
            )
            .with_code("upstream_transport_error"));
        }
        Err(_) => {
            return Err(ChatError::new(
                Kind::Upstream,
                "gemini batchexecute did not answer before the header timeout",
            )
            .with_code("header_timeout"));
        }
    };
    let status = response.status().as_u16();
    jar.absorb_set_cookie(&set_cookies(&response), std::time::SystemTime::now());
    let body = bounded_body(response).await?;
    if status != 200 {
        return Err(classify_http_status(status, &body));
    }
    parse_batch_payload(&body, req.rpc_id)
}

/// Parses batchexecute envelopes and returns the first payload for `rpc_id`, classifying any
/// `["er", ...]` or `part[5]` error extension via `classify_rpc_code`.
pub fn parse_batch_payload(body: &str, rpc_id: &str) -> Result<Value, ChatError> {
    let mut text = body.trim_start();
    if text.starts_with(")]}'") {
        text = &text[4..];
    }
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let Some(entries) = value.as_array() else {
            continue;
        };
        for entry in entries {
            let Some(parts) = entry.as_array() else {
                continue;
            };
            let tag = parts.first().and_then(Value::as_str).unwrap_or_default();
            if tag == "er" {
                let code = parts
                    .iter()
                    .rev()
                    .find_map(|v| {
                        v.as_i64()
                            .or_else(|| v.as_f64().map(|n| n as i64))
                            .filter(|n| *n > 0)
                    })
                    .unwrap_or(502);
                return Err(classify_rpc_code(
                    code,
                    &Value::Array(parts.clone()).to_string(),
                ));
            }
            if tag != "wrb.fr" {
                continue;
            }
            let id = parts.get(1).and_then(Value::as_str).unwrap_or_default();
            if id != rpc_id {
                continue;
            }
            if let Some(error) = batch_error_extension(parts) {
                return Err(error);
            }
            let Some(payload) = parts.get(2).filter(|value| !value.is_null()) else {
                return Err(protocol_error(
                    "gemini returned an empty batchexecute payload",
                ));
            };
            return match payload {
                Value::String(raw) => serde_json::from_str(raw).map_err(|error| {
                    protocol_error(&format!("gemini batchexecute payload is not JSON: {error}"))
                }),
                other => Ok(other.clone()),
            };
        }
    }
    Err(protocol_error(&format!(
        "gemini batchexecute returned no {rpc_id} entry"
    )))
}

fn batch_error_extension(parts: &[Value]) -> Option<ChatError> {
    let extension = parts.get(5)?.as_array()?;
    let list = extension.get(2)?.as_array()?;
    for item in list {
        let Some(item) = item.as_array() else {
            continue;
        };
        if let Some(sub) = item.get(1).and_then(Value::as_array)
            && let Some(code) = sub.first().and_then(|value| {
                value.as_i64().or_else(|| {
                    value
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(Value::as_i64)
                })
            })
            && code > 0
        {
            return Some(classify_rpc_code(
                code,
                &Value::Array(parts.to_vec()).to_string(),
            ));
        }
    }
    None
}

/// Extracts the first non-empty `"key":"value"` from a page (matching gsb's `"([^"]+)"`).
pub fn extract_json_string(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let mut rest = body;
    while let Some(pos) = rest.find(&needle) {
        let after = &rest[pos + needle.len()..];
        let end = after.find('"')?;
        if end > 0 {
            return Some(after[..end].to_string());
        }
        rest = &after[end + 1..];
    }
    None
}

fn extract_push_id(body: &str) -> Option<String> {
    for key in ["qKIAYe", "q2k"] {
        if let Some(val) = extract_json_string(body, key)
            && let Some(suffix) = val.strip_prefix("feeds/")
            && !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        {
            return Some(val);
        }
    }
    None
}

pub fn expired(message: &str) -> ChatError {
    ChatError::new(Kind::Auth, message.to_string())
        .with_code("upstream_auth_error")
        .with_status(401)
}

fn protocol_error(message: &str) -> ChatError {
    ChatError::new(Kind::Upstream, message.to_string()).with_code("upstream_parse_error")
}

fn is_sign_in_location(location: &str) -> bool {
    let lower = location.to_ascii_lowercase();
    lower.contains("accounts.google.com")
        || lower.contains("servicelogin")
        || lower.contains("/v3/signin")
        || lower.contains("consent")
        || lower.contains("youtube.com/accounts")
}

/// Only same-origin paths under `/u/<n>/` when a secondary account is pinned. gsb refuses a
/// redirect to another host for the same reason: it would drop the session cookies.
fn safe_redirect(
    current: &str,
    location: &str,
    config: &GeminiConfig,
    auth_user: u32,
) -> Option<String> {
    let resolved = if location.starts_with("http://") || location.starts_with("https://") {
        if !location.starts_with(&format!("{}/", config.base_url.trim_end_matches('/'))) {
            return None;
        }
        location.to_string()
    } else if let Some(path) = location.strip_prefix('/') {
        format!("{}/{}", config.base_url.trim_end_matches('/'), path)
    } else {
        let base = current.rsplit_once('/')?.0;
        format!("{base}/{location}")
    };
    if auth_user > 0 {
        let prefix = format!("/u/{auth_user}/");
        let rest = resolved.strip_prefix(&config.base_url)?;
        if !rest.starts_with(&prefix) && rest != format!("/u/{auth_user}") {
            return None;
        }
    }
    Some(resolved)
}

async fn bounded_body(response: wreq::Response) -> Result<String, ChatError> {
    let bytes = response.bytes().await.map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("gemini response body failed: {error}"),
        )
        .with_code("upstream_transport_error")
    })?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(protocol_error("gemini response exceeds the 8 MiB limit"));
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|_| protocol_error("gemini response body is not UTF-8"))
}

fn set_cookies(response: &wreq::Response) -> Vec<String> {
    response
        .headers()
        .get_all(wreq::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok().map(str::to_string))
        .collect()
}

pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::test_support::full_cookie;

    #[test]
    fn extracts_tokens_from_the_embedded_page_json() {
        let body = r#"<script>window.WIZ_global_data = {"SNlM0e":"tok_at","cfb2h":"build_1","FdrFJe":"12345","oPEP7c":"a@b.test","Ylro7b":"pctx"};</script>"#;
        assert_eq!(
            extract_json_string(body, "SNlM0e").as_deref(),
            Some("tok_at")
        );
        assert_eq!(
            extract_json_string(body, "cfb2h").as_deref(),
            Some("build_1")
        );
        assert_eq!(
            extract_json_string(body, "FdrFJe").as_deref(),
            Some("12345")
        );
        assert_eq!(extract_json_string(body, "email"), None);
        assert_eq!(extract_json_string("nothing", "SNlM0e"), None);
    }

    #[test]
    fn parses_length_prefixed_batchexecute_envelopes() {
        let body = ")]}'\n\n42\n[[\"wrb.fr\",\"otAQ7b\",\"[[null,null,null]]\",null,null,null,\"generic\"]]\n";
        let payload = parse_batch_payload(body, "otAQ7b").unwrap();
        assert_eq!(payload, json!([[null, null, null]]));
        assert!(parse_batch_payload(body, "qpEbW").is_err());
    }

    #[test]
    fn parse_batch_payload_classifies_er_and_error_extension_as_rpc_errors() {
        let er_body = ")]}'\n\n[[\"er\",1016,null,null]]\n";
        let err = parse_batch_payload(er_body, "otAQ7b").unwrap_err();
        assert_eq!(err.kind, Kind::Auth);
        assert_eq!(err.code.as_deref(), Some("1016"));

        let ext_body =
            ")]}'\n\n[[\"wrb.fr\",\"otAQ7b\",null,null,null,[null,null,[[null,[1016]]]]]]\n";
        let err = parse_batch_payload(ext_body, "otAQ7b").unwrap_err();
        assert_eq!(err.kind, Kind::Auth);
        assert_eq!(err.code.as_deref(), Some("1016"));
    }

    #[test]
    fn extract_json_string_skips_empty_values() {
        let body = r#"{"SNlM0e":"","other":1,"SNlM0e":"real_at"}"#;
        assert_eq!(
            extract_json_string(body, "SNlM0e").as_deref(),
            Some("real_at")
        );
    }

    #[test]
    fn extract_push_id_matches_the_gsb_pattern() {
        assert_eq!(
            extract_push_id(r#""qKIAYe":"feeds/abc123def""#).as_deref(),
            Some("feeds/abc123def")
        );
        assert_eq!(
            extract_push_id(r#""q2k":"feeds/x9""#).as_deref(),
            Some("feeds/x9")
        );
        assert_eq!(extract_push_id(r#""qKIAYe":"feeds/UPPER""#), None);
        assert_eq!(extract_push_id(r#""qKIAYe":""#), None);
    }

    #[test]
    fn sign_in_locations_are_recognised() {
        assert!(is_sign_in_location(
            "https://accounts.google.com/ServiceLogin?continue=x"
        ));
        assert!(is_sign_in_location("/v3/signin/identifier"));
        assert!(!is_sign_in_location("/app?hl=en"));
    }

    #[test]
    fn safe_redirect_rejects_other_hosts_and_keeps_the_account_slot() {
        let config = GeminiConfig::default();
        assert_eq!(
            safe_redirect(
                "https://gemini.google.com/u/2/app",
                "/u/2/app?hl=en",
                &config,
                2
            )
            .as_deref(),
            Some("https://gemini.google.com/u/2/app?hl=en")
        );
        assert!(
            safe_redirect(
                "https://gemini.google.com/app",
                "https://evil.test/app",
                &config,
                0
            )
            .is_none()
        );
        assert!(
            safe_redirect("https://gemini.google.com/u/2/app", "/u/1/app", &config, 2).is_none()
        );
    }

    #[test]
    fn full_cookie_helper_is_parseable() {
        assert!(Jar::parse(&full_cookie()).require_core().is_ok());
    }
}
