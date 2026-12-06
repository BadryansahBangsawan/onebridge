//! Upstream failures in the router's vocabulary (PRD §5.5, §5.6.1).
//!
//! Free lane has no credential, so its errors are about the model, the egress, or the
//! gateway — never a login. The cooldown ladder belongs to the router; this module only
//! supplies the time upstream named, clamped to 30 minutes.

use std::time::Duration;

use ob_core::{ChatError, Kind};
use reqwest::header::HeaderMap;
use serde_json::Value;

/// PRD §5.6.1: an explicit `Retry-After` is clamped, never trusted at face value.
pub(crate) const MAX_RETRY_AFTER: Duration = Duration::from_secs(30 * 60);

/// Maps a non-2xx response.
pub(crate) fn map_upstream(status: u16, headers: &HeaderMap, body: &[u8]) -> ChatError {
    let value = serde_json::from_slice::<Value>(body).unwrap_or(Value::Null);
    let text = String::from_utf8_lossy(body);
    let message =
        message_of(&value).unwrap_or_else(|| format!("free lane upstream returned HTTP {status}"));
    let code = code_of(&value);
    let lower = text.to_ascii_lowercase();

    let region = is_region_refusal(status, &lower, code.as_deref());
    let kind = if region {
        Kind::RateLimit
    } else if lower.contains("freeusagelimiterror") || status == 429 {
        Kind::Quota
    } else if lower.contains("freetiererror") {
        Kind::Upstream
    } else if status == 402 {
        Kind::Quota
    } else if status == 401 || status == 403 {
        Kind::Auth
    } else if matches!(status, 400 | 404 | 413 | 422) {
        Kind::BadRequest
    } else {
        Kind::Upstream
    };

    let code = if region {
        Some("region_unavailable".to_string())
    } else {
        code.or_else(|| {
            if lower.contains("freeusagelimiterror") {
                Some("free_usage_limit".to_string())
            } else if lower.contains("freetiererror") {
                Some("free_tier".to_string())
            } else {
                None
            }
        })
    };

    let mut error = ChatError::new(kind, message).with_status(status);
    if let Some(code) = code {
        error = error.with_code(code);
    }
    if (kind == Kind::Quota || kind == Kind::RateLimit || status == 429)
        && let Some(retry) = retry_after(headers)
    {
        error = error.with_retry_after(retry);
    }
    error
}

/// An error frame inside a 200 body.
pub(crate) fn map_stream_error(value: &Value) -> ChatError {
    let error = value.get("error").unwrap_or(value);
    let status = error
        .get("status")
        .or_else(|| value.get("status"))
        .and_then(Value::as_u64)
        .and_then(|status| u16::try_from(status).ok())
        .unwrap_or(502);
    let body = serde_json::to_vec(error).unwrap_or_default();
    map_upstream(status, &HeaderMap::new(), &body)
}

/// Kilo has no key: a 401/403 means the caller asked for a paid model.
pub(crate) fn map_kilo(status: u16, headers: &HeaderMap, body: &[u8]) -> ChatError {
    let value = serde_json::from_slice::<Value>(body).unwrap_or(Value::Null);
    let message =
        message_of(&value).unwrap_or_else(|| format!("kilo gateway returned HTTP {status}"));
    let code = code_of(&value);
    if status == 401 || status == 403 {
        return ChatError::new(Kind::BadRequest, message)
            .with_code("paid_model_auth_required")
            .with_status(status);
    }
    if status == 429 {
        let mut error = ChatError::new(Kind::RateLimit, message)
            .with_code(code.unwrap_or_else(|| "rate_limited".to_string()))
            .with_status(status);
        if let Some(retry) = retry_after(headers) {
            error = error.with_retry_after(retry);
        }
        return error;
    }
    map_upstream(status, headers, body)
}

fn message_of(value: &Value) -> Option<String> {
    [
        Some(value),
        value.get("error"),
        value.get("error").and_then(|error| error.get("error")),
    ]
    .into_iter()
    .flatten()
    .find_map(|node| {
        node.get("message")
            .or_else(|| node.get("detail"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    })
    .or_else(|| {
        value
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string)
    })
}

fn code_of(value: &Value) -> Option<String> {
    [
        Some(value),
        value.get("error"),
        value.get("error").and_then(|error| error.get("error")),
    ]
    .into_iter()
    .flatten()
    .find_map(|node| {
        ["code", "type", "error_type", "error"]
            .iter()
            .find_map(|field| {
                node.get(*field)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|code| !code.is_empty())
                    .map(str::to_string)
            })
    })
}

/// PRD §5.6.1: a 403 that names the region is an egress verdict, not a login problem.
fn is_region_refusal(status: u16, lower_body: &str, code: Option<&str>) -> bool {
    if status != 403 {
        return matches!(
            code,
            Some("region_unavailable") | Some("region_blocked") | Some("RegionError")
        );
    }
    let named_code = matches!(
        code,
        Some("region_unavailable") | Some("region_blocked") | Some("RegionError")
    );
    named_code || lower_body.contains("region") || lower_body.contains("country")
}

/// `Retry-After` seconds, clamped to 30 minutes. No header means the router's own ladder
/// (there is no fixed 6 h window).
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
    {
        return Some(Duration::from_millis(ms).min(MAX_RETRY_AFTER));
    }
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|seconds| Duration::from_secs(seconds).min(MAX_RETRY_AFTER))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn region_403_is_a_rate_limit_not_a_login_failure() {
        let body = br#"{"error":{"type":"RegionError","message":"not available in your region"}}"#;
        let error = map_upstream(403, &HeaderMap::new(), body);
        assert_eq!(error.kind, Kind::RateLimit);
        assert_eq!(error.code.as_deref(), Some("region_unavailable"));
    }

    #[test]
    fn retry_after_is_clamped_to_thirty_minutes() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "7200".parse().unwrap());
        let error = map_upstream(
            429,
            &headers,
            br#"{"error":{"type":"FreeUsageLimitError"}}"#,
        );
        assert_eq!(error.kind, Kind::Quota);
        assert_eq!(error.retry_after, Some(MAX_RETRY_AFTER));
    }

    #[test]
    fn a_429_without_retry_after_leaves_the_cooldown_to_the_router() {
        let error = map_upstream(
            429,
            &HeaderMap::new(),
            br#"{"error":{"type":"FreeUsageLimitError"}}"#,
        );
        assert_eq!(error.kind, Kind::Quota);
        assert_eq!(error.retry_after, None);
    }

    #[test]
    fn kilo_paid_model_is_a_bad_request() {
        let error = map_kilo(
            401,
            &HeaderMap::new(),
            br#"{"error":{"message":"key required"}}"#,
        );
        assert_eq!(error.kind, Kind::BadRequest);
        assert_eq!(error.code.as_deref(), Some("paid_model_auth_required"));
    }
}
