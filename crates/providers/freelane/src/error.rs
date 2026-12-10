//! Upstream failures in the router's vocabulary (PRD §5.5, §5.6.1).
//!
//! Free lane has no credential, so its errors are about the model, the egress, or the
//! gateway — never a login. The cooldown ladder belongs to the router; this module only
//! supplies the time upstream named, clamped to 30 minutes.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    } else if lower.contains("freeusagelimiterror") {
        Kind::Quota
    } else if status == 429 {
        Kind::RateLimit
    } else if lower.contains("freetiererror") {
        Kind::Upstream
    } else if status == 402 {
        Kind::Quota
    } else if status == 401 || status == 403 {
        // No credential to expire: the lane's one shared account must stay usable. A 401/403
        // that is not about the region means the model needs a paid key (as `map_kilo`).
        Kind::BadRequest
    } else if matches!(status, 400 | 404 | 413 | 422) {
        Kind::BadRequest
    } else {
        Kind::Upstream
    };

    let paid_auth = kind == Kind::BadRequest && matches!(status, 401 | 403);
    let code = if region {
        Some("region_unavailable".to_string())
    } else if paid_auth {
        Some("paid_model_auth_required".to_string())
    } else if lower.contains("freeusagelimiterror") {
        code.or_else(|| Some("free_usage_limit".to_string()))
    } else if status == 429 {
        match code.as_deref() {
            Some(c) if !c.eq_ignore_ascii_case("error") => code,
            _ => Some("rate_limited".to_string()),
        }
    } else {
        code.or_else(|| {
            if lower.contains("freetiererror") {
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
                    // `"type":"error"` only says the body is an error; the nested
                    // `error.type`/`error.code` names which one.
                    .filter(|code| !code.is_empty() && !code.eq_ignore_ascii_case("error"))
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

/// `Retry-After` seconds or HTTP-date (RFC 7231 IMF-fixdate), clamped to 30 minutes.
/// `0` is a valid immediate-lift signal (`Some(Duration::ZERO)`), distinct from absent (`None`).
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
    {
        return Some(Duration::from_millis(ms).min(MAX_RETRY_AFTER));
    }
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    if let Ok(seconds) = raw.parse::<u64>() {
        return Some(Duration::from_secs(seconds).min(MAX_RETRY_AFTER));
    }
    parse_http_date_delay(raw).map(|delay| delay.min(MAX_RETRY_AFTER))
}

/// Parses RFC 7231 IMF-fixdate (`Wed, 21 Oct 2026 07:28:00 GMT`) into a delay from now.
fn parse_http_date_delay(raw: &str) -> Option<Duration> {
    let rest = match raw.split_once(',') {
        Some((_, after)) => after.trim(),
        None => raw,
    };
    let mut parts = rest.split_ascii_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let month: u32 = match parts.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = parts.next()?.parse().ok()?;
    let hms = parts.next()?;
    if parts.next()? != "GMT" || parts.next().is_some() {
        return None;
    }
    let mut time_parts = hms.split(':');
    let hour: u64 = time_parts.next()?.parse().ok()?;
    let minute: u64 = time_parts.next()?.parse().ok()?;
    let second: u64 = time_parts.next()?.parse().ok()?;
    if time_parts.next().is_some()
        || !(1..=31).contains(&day)
        || year < 1970
        || hour >= 24
        || minute >= 60
        || second > 60
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if days < 0 {
        return Some(Duration::ZERO);
    }
    let target_secs = (days as u64)
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?;
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    Some(Duration::from_secs(target_secs.saturating_sub(now_secs)))
}

/// Howard Hinnant's Gregorian civil date to Unix day count (`1970-01-01 == 0`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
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

    #[test]
    fn generic_429_is_rate_limit_not_quota_or_auth() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "5".parse().unwrap());
        let error = map_upstream(
            429,
            &headers,
            br#"{"error":{"type":"error","message":"Too many requests"}}"#,
        );
        assert_eq!(error.kind, Kind::RateLimit);
        assert_eq!(error.code.as_deref(), Some("rate_limited"));
        assert_eq!(error.retry_after, Some(Duration::from_secs(5)));
    }

    #[test]
    fn retry_after_parses_zero_and_http_date() {
        let mut zero = HeaderMap::new();
        zero.insert("retry-after", "0".parse().unwrap());
        let error = map_upstream(
            429,
            &zero,
            br#"{"error":{"type":"error","message":"try again"}}"#,
        );
        assert_eq!(error.retry_after, Some(Duration::ZERO));

        let mut past = HeaderMap::new();
        past.insert(
            "retry-after",
            "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap(),
        );
        let error = map_upstream(
            429,
            &past,
            br#"{"error":{"type":"error","message":"try again"}}"#,
        );
        assert_eq!(error.retry_after, Some(Duration::ZERO));

        // Far-future HTTP-date is parsed and clamped to MAX_RETRY_AFTER.
        let mut future = HeaderMap::new();
        future.insert(
            "retry-after",
            "Wed, 21 Oct 2099 07:28:00 GMT".parse().unwrap(),
        );
        let error = map_upstream(
            429,
            &future,
            br#"{"error":{"type":"error","message":"slow down"}}"#,
        );
        assert_eq!(error.retry_after, Some(MAX_RETRY_AFTER));
    }

    /// The free lane has one shared account and no credential: an OpenCode 401/403 that is
    /// not about the region means the model needs a paid key. As `Kind::Auth` it marked the
    /// lane's only account expired until the next rebuild.
    #[test]
    fn an_opencode_401_or_403_is_a_paid_model_not_an_expired_account() {
        for status in [401, 403] {
            let error = map_upstream(
                status,
                &HeaderMap::new(),
                br#"{"error":{"type":"AuthError","message":"api key required"}}"#,
            );
            assert_eq!(error.kind, Kind::BadRequest, "HTTP {status}");
            assert_eq!(error.code.as_deref(), Some("paid_model_auth_required"));
        }
    }

    /// Live free lane: the generic code `error` 8 times in three days. Anthropic-style bodies
    /// say `"type":"error"` at the top and the real type inside `error`.
    #[test]
    fn the_nested_error_type_wins_over_a_generic_top_level_error() {
        let error = map_upstream(
            500,
            &HeaderMap::new(),
            br#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        );
        assert_eq!(error.code.as_deref(), Some("overloaded_error"));

        let error = map_stream_error(&serde_json::json!({
            "type": "error",
            "error": {"code": "server_error", "message": "boom"},
        }));
        assert_eq!(error.code.as_deref(), Some("server_error"));
    }
}
