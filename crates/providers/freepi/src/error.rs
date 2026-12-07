//! Structured upstream errors (PRD §5.6.1): branch on `code`, never on message text.
//!
//! Reset time precedence is `clears_at`, then `refill_at`, then `retry_after_seconds`, then
//! the `Retry-After` header (and `retry-after-ms` before it, as the reference proxy does).
//! The cooldown ladder belongs to the router; this module only supplies the time upstream
//! explicitly named, plus FreePi's defaults where the PRD states one.

use std::time::Duration;

use ob_core::{ChatError, Kind};
use reqwest::header::HeaderMap;
use serde_json::Value;

const HOURLY: &[&str] = &["hourly_ceiling", "rolling_cap", "rate_limit_exceeded"];
const DAILY: &[&str] = &["daily_cap"];
const DAILY_PROXY: &[&str] = &[
    "creditlimitexceeded",
    "insufficient_quota",
    "billing_error",
    "budgetlimiterror",
    "gousagelimiterror",
];
const CREDITS: &[&str] = &[
    "premium_allowance",
    "model_requires_credits",
    "insufficient_credits",
    "reward_required",
];
const CLIENT: &[&str] = &[
    "context_ceiling",
    "image_input_not_allowed",
    "payload_too_large",
    "bad_request",
    "not_found",
];

/// Unix milliseconds now. Failures (a clock before the epoch) become zero.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Maps a non-2xx upstream response to the router's vocabulary.
pub(crate) fn map_upstream(status: u16, headers: &HeaderMap, body: &[u8], now: i64) -> ChatError {
    let value = serde_json::from_slice::<Value>(body).unwrap_or(Value::Null);
    let code = extract_code(&value);
    let message = field_str(&value, "message")
        .or_else(|| {
            value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| format!("freepi upstream returned HTTP {status}"));

    let kind = kind_for(status, code.as_deref());
    let mut error = ChatError::new(kind, message).with_status(status);
    if let Some(code) = code.clone() {
        error = error.with_code(code);
    }
    if let Some(retry_after) =
        reset_after(headers, &value, now).or_else(|| default_retry(kind, code.as_deref(), now))
    {
        error = error.with_retry_after(retry_after);
    }
    error
}

/// Maps an error object carried inside a 200 SSE/JSON body.
pub(crate) fn map_body_error(value: &Value, now: i64) -> ChatError {
    let status = value
        .pointer("/error/status")
        .or_else(|| value.get("status"))
        .and_then(Value::as_u64)
        .and_then(|status| u16::try_from(status).ok())
        .unwrap_or(502);
    let body = serde_json::to_vec(value).unwrap_or_default();
    map_upstream(status, &HeaderMap::new(), &body, now)
}

/// The upstream `code` (or structured `type` fallback) of a JSON error body, if any.
pub(crate) fn error_code(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    extract_code(&value)
}

fn extract_code(value: &Value) -> Option<String> {
    field_str(value, "code").or_else(|| field_str(value, "type"))
}

fn field_str(value: &Value, name: &str) -> Option<String> {
    field_value(value, name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Upstream puts the same fields either at the top level or inside `error`.
fn field_value<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value
        .get(name)
        .or_else(|| value.get("error").and_then(|error| error.get(name)))
}

fn kind_for(status: u16, code: Option<&str>) -> Kind {
    if let Some(code) = code {
        let lower = code.to_ascii_lowercase();
        let normalized = lower.as_str();
        if HOURLY.contains(&normalized)
            || normalized == "concurrent"
            || normalized == "global_cap"
            || normalized == "queue_wait"
        {
            return Kind::RateLimit;
        }
        if DAILY.contains(&normalized) || DAILY_PROXY.contains(&normalized) {
            return Kind::Quota;
        }
        if CREDITS.contains(&normalized) {
            return Kind::Quota;
        }
        if CLIENT.contains(&normalized) {
            return Kind::BadRequest;
        }
        match normalized {
            "ads_required" | "concurrent_session" => return Kind::RateLimit,
            "model_at_capacity" => return Kind::Capacity,
            "ip_blocked" | "region_unavailable" => return Kind::RateLimit,
            "upgrade_required" => return Kind::Upstream,
            "account_review" => return Kind::Banned,
            "401" | "expired" | "expired_token" | "consent_required" => return Kind::Auth,
            _ => {}
        }
    }
    match status {
        401 | 403 => Kind::Auth,
        402 => Kind::Quota,
        400 | 404 | 413 | 422 => Kind::BadRequest,
        429 => Kind::RateLimit,
        500..=599 => Kind::Upstream,
        _ => Kind::Upstream,
    }
}

/// FreePi defaults the PRD names where upstream gave no explicit reset.
fn default_retry(kind: Kind, code: Option<&str>, now: i64) -> Option<Duration> {
    let lower = code.map(str::to_ascii_lowercase);
    match lower.as_deref() {
        Some("ads_required") => Some(Duration::from_secs(300)),
        Some("concurrent") => Some(Duration::from_secs(5)),
        Some("daily_cap") => Some(duration_until(next_utc_midnight_ms(now), now)),
        Some(code) if DAILY_PROXY.contains(&code) => {
            Some(duration_until(next_utc_midnight_ms(now), now))
        }
        Some(code) if CREDITS.contains(&code) => Some(Duration::from_secs(24 * 60 * 60)),
        Some("concurrent_session") => None,
        _ if kind == Kind::Quota => Some(duration_until(next_utc_midnight_ms(now), now)),
        _ => None,
    }
}

fn duration_until(target_ms: i64, now_ms: i64) -> Duration {
    Duration::from_millis(target_ms.saturating_sub(now_ms).max(0) as u64)
}

/// The first explicit reset upstream named, in the PRD's precedence order.
fn reset_after(headers: &HeaderMap, value: &Value, now: i64) -> Option<Duration> {
    let body_time = ["clears_at", "refill_at", "reset_at"]
        .iter()
        .find_map(|field| field_value(value, field).and_then(parse_timestamp_ms))
        .filter(|target| *target > now)
        .map(|target| duration_until(target, now));
    if body_time.is_some() {
        return body_time;
    }
    if let Some(seconds) = ["retry_after_seconds", "retry_after"]
        .iter()
        .find_map(|field| field_value(value, field).and_then(number))
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
    {
        return Some(Duration::from_millis((seconds * 1000.0).round() as u64));
    }
    if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|ms| ms.is_finite() && *ms >= 0.0)
    {
        return Some(Duration::from_millis(ms.round() as u64));
    }
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)?;
    if let Ok(seconds) = raw.parse::<f64>()
        && seconds.is_finite()
        && seconds >= 0.0
    {
        return Some(Duration::from_millis((seconds * 1000.0).round() as u64));
    }
    parse_http_date_ms(raw)
        .filter(|target| *target > now)
        .map(|target| duration_until(target, now))
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// Accepts unix seconds, unix milliseconds, numeric strings, or an RFC 3339 timestamp.
pub(crate) fn parse_timestamp_ms(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_f64().and_then(unix_to_ms),
        Value::String(text) => {
            let trimmed = text.trim();
            if let Ok(number) = trimmed.parse::<f64>()
                && let Some(ms) = unix_to_ms(number)
            {
                return Some(ms);
            }
            parse_rfc3339_ms(trimmed)
        }
        _ => None,
    }
}

fn unix_to_ms(number: f64) -> Option<i64> {
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    Some(if number >= 1_000_000_000_000.0 {
        number as i64
    } else {
        (number * 1000.0) as i64
    })
}

/// Parses an RFC 7231 IMF-fixdate (`Thu, 01 Jan 2026 00:05:00 GMT`).
fn parse_http_date_ms(text: &str) -> Option<i64> {
    let (_, rest) = text.split_once(',')?;
    let mut parts = rest.split_whitespace();
    let day: i64 = parts.next()?.parse().ok()?;
    let month = match parts.next()? {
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
    let time = parts.next()?;
    let tz = parts.next()?;
    if parts.next().is_some() || !tz.eq_ignore_ascii_case("GMT") {
        return None;
    }
    let mut hms = time.split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;
    if hms.next().is_some() || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second;
    Some(seconds * 1000)
}

/// Minimal RFC 3339 parser: `YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)`.
fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T') | Some(b't') | Some(b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: i64 = text.get(5..7)?.parse().ok()?;
    let day: i64 = text.get(8..10)?.parse().ok()?;
    let hour: i64 = text.get(11..13)?.parse().ok()?;
    let minute: i64 = text.get(14..16)?.parse().ok()?;
    let second: i64 = text.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = &text[19..];
    let mut millis = 0i64;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits: String = fraction.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        let padded = format!("{digits:0<3}");
        millis = padded.get(0..3)?.parse().ok()?;
        rest = &fraction[digits.len()..];
    }
    let offset_seconds = match rest.as_bytes().first() {
        Some(b'Z') | Some(b'z') if rest.len() == 1 => 0,
        Some(sign @ (b'+' | b'-')) if rest.len() == 6 && rest.as_bytes().get(3) == Some(&b':') => {
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6)?.parse().ok()?;
            let total = hours * 3600 + minutes * 60;
            if *sign == b'-' { -total } else { total }
        }
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset_seconds;
    Some(seconds * 1000 + millis)
}

/// Howard Hinnant's `days_from_civil`: days since 1970-01-01.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub(crate) fn next_utc_midnight_ms(now_ms: i64) -> i64 {
    (now_ms.div_euclid(86_400_000) + 1) * 86_400_000
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    #[test]
    fn timestamps_are_seconds_millis_or_rfc3339() {
        assert_eq!(
            parse_timestamp_ms(&json!(1_767_225_600)),
            Some(1_767_225_600_000)
        );
        assert_eq!(
            parse_timestamp_ms(&json!(1_767_225_600_000i64)),
            Some(1_767_225_600_000)
        );
        assert_eq!(
            parse_timestamp_ms(&json!("2026-01-01T00:00:00Z")),
            Some(1_767_225_600_000)
        );
        assert_eq!(
            parse_timestamp_ms(&json!("2026-01-01T07:00:00.250+07:00")),
            Some(1_767_225_600_250)
        );
        assert_eq!(parse_timestamp_ms(&json!("not a time")), None);
    }

    #[test]
    fn entries_map_codes_to_kinds() {
        let body = serde_json::to_vec(&json!({
            "code": "hourly_ceiling",
            "message": "hourly cap",
            "clears_at": "2026-01-01T01:00:00Z"
        }))
        .unwrap();
        let error = map_upstream(429, &HeaderMap::new(), &body, 1_767_225_600_000);
        assert_eq!(error.kind, Kind::RateLimit);
        assert_eq!(error.code.as_deref(), Some("hourly_ceiling"));
        assert_eq!(error.retry_after, Some(Duration::from_secs(3600)));

        let body = serde_json::to_vec(&json!({"code": "account_review"})).unwrap();
        assert_eq!(
            map_upstream(403, &HeaderMap::new(), &body, 0).kind,
            Kind::Banned
        );

        let body = serde_json::to_vec(&json!({"code": "context_ceiling"})).unwrap();
        assert_eq!(
            map_upstream(400, &HeaderMap::new(), &body, 0).kind,
            Kind::BadRequest
        );

        let body = serde_json::to_vec(&json!({"code": "insufficient_quota"})).unwrap();
        let error = map_upstream(429, &HeaderMap::new(), &body, 0);
        assert_eq!(error.kind, Kind::Quota);
        assert_eq!(error.retry_after, Some(Duration::from_secs(86_400)));
    }

    #[test]
    fn retry_after_precedence() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "120".parse().unwrap());
        headers.insert("retry-after-ms", "1500".parse().unwrap());
        let body = serde_json::to_vec(&json!({
            "code": "rate_limit_exceeded",
            "retry_after_seconds": 42,
            "clears_at": 1_767_225_700
        }))
        .unwrap();
        let error = map_upstream(429, &headers, &body, 1_767_225_600_000);
        assert_eq!(error.retry_after, Some(Duration::from_secs(100)));
    }

    #[test]
    fn reset_time_inside_the_error_object_is_read() {
        let now = 1_767_225_600_000i64;
        let body = serde_json::to_vec(&json!({
            "error": {"code": "hourly_ceiling", "clears_at": now + 90_000}
        }))
        .unwrap();
        let error = map_upstream(429, &HeaderMap::new(), &body, now);
        assert_eq!(error.code.as_deref(), Some("hourly_ceiling"));
        assert_eq!(error.retry_after, Some(Duration::from_secs(90)));
    }

    #[test]
    fn codes_match_case_insensitively_and_fall_back_to_structured_type() {
        let now = 1_767_225_600_000i64;
        for code in [
            "CreditLimitExceeded",
            "BudgetLimitError",
            "GoUsageLimitError",
            "INSUFFICIENT_QUOTA",
        ] {
            let body = serde_json::to_vec(&json!({"code": code})).unwrap();
            let error = map_upstream(429, &HeaderMap::new(), &body, now);
            assert_eq!(error.kind, Kind::Quota, "code {code}");
            assert_eq!(
                error.retry_after,
                Some(Duration::from_secs(86_400)),
                "code {code}"
            );
        }

        let typed = serde_json::to_vec(&json!({
            "error": {"type": "insufficient_quota", "message": "daily budget spent"}
        }))
        .unwrap();
        let error = map_upstream(429, &HeaderMap::new(), &typed, now);
        assert_eq!(error.kind, Kind::Quota);
        assert_eq!(error.code.as_deref(), Some("insufficient_quota"));

        let payment = map_upstream(402, &HeaderMap::new(), b"{}", now);
        assert_eq!(payment.kind, Kind::Quota);
    }

    #[test]
    fn retry_after_handles_floats_http_dates_aliases_and_past_timestamps() {
        let now = 1_767_225_600_000i64; // 2026-01-01T00:00:00Z

        let mut float_headers = HeaderMap::new();
        float_headers.insert("retry-after", "2.5".parse().unwrap());
        let error = map_upstream(429, &float_headers, b"{}", now);
        assert_eq!(error.retry_after, Some(Duration::from_millis(2500)));

        let mut date_headers = HeaderMap::new();
        date_headers.insert(
            "retry-after",
            "Thu, 01 Jan 2026 00:05:00 GMT".parse().unwrap(),
        );
        let error = map_upstream(429, &date_headers, b"{}", now);
        assert_eq!(error.retry_after, Some(Duration::from_secs(300)));

        let body = serde_json::to_vec(&json!({
            "code": "rate_limit_exceeded",
            "retry_after": 15
        }))
        .unwrap();
        assert_eq!(
            map_upstream(429, &HeaderMap::new(), &body, now).retry_after,
            Some(Duration::from_secs(15))
        );

        let body = serde_json::to_vec(&json!({
            "code": "hourly_ceiling",
            "clears_at": "1767225700"
        }))
        .unwrap();
        assert_eq!(
            map_upstream(429, &HeaderMap::new(), &body, now).retry_after,
            Some(Duration::from_secs(100))
        );

        // A stale clears_at in the past falls through to retry_after_seconds instead of 0 s.
        let body = serde_json::to_vec(&json!({
            "code": "hourly_ceiling",
            "clears_at": now - 5_000,
            "retry_after_seconds": 45
        }))
        .unwrap();
        assert_eq!(
            map_upstream(429, &HeaderMap::new(), &body, now).retry_after,
            Some(Duration::from_secs(45))
        );
    }
}
