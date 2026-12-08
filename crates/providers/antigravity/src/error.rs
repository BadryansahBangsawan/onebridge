//! Upstream error mapping (PRD §5.6.1): ToS bans, validation, quota resets, thought signatures.
//!
//! Appeal links carry a continuation token that can resume a banned account's appeal, so they
//! are extracted only from allowlisted Google hosts and never written into messages or logs;
//! the body text is redacted instead.

use std::time::Duration;

use ob_core::{ChatError, Kind};
use serde_json::Value;

/// Google RPC answer of the Cloud Code endpoints.
pub fn from_upstream(status: u16, body: &[u8]) -> ChatError {
    let text = String::from_utf8_lossy(body);
    let parsed: Option<Value> = serde_json::from_slice(body).ok();
    let error = parsed.as_ref().and_then(|value| value.get("error"));
    let rpc_status = error
        .and_then(|value| value.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if status == 403 && is_tos_violation(body) {
        // The appeal link carries a single-use continuation token, and the router copies
        // `envelope_code()` into client error envelopes, the event log and the persisted
        // account status. Only a redacted marker may travel there: the owner still sees in
        // the status reason / Telegram that Google offered an appeal, without the token
        // (PRD §5.6.1 antigravity safeguard 7).
        let mut message = "Antigravity account disabled for a ToS violation".to_string();
        let mut code = "TOS_VIOLATION".to_string();
        if extract_appeal_url(body).is_some() {
            message.push_str("; Google offered an appeal link ([verification-url])");
            code.push_str("::[verification-url]");
        }
        return ChatError::new(Kind::Banned, message)
            .with_code(code)
            .with_status(status);
    }

    if status == 401 {
        return ChatError::new(Kind::Auth, "Antigravity access token was rejected")
            .with_code("invalid_token")
            .with_status(status);
    }
    if status == 403 {
        let reason = detail_reason(body).unwrap_or_else(|| "PERMISSION_DENIED".to_string());
        if reason == "VALIDATION_REQUIRED" || text.contains("VALIDATION_REQUIRED") {
            // The account needs the owner to verify it; a refresh cannot fix this (M0 spike b).
            return ChatError::new(
                Kind::Auth,
                "Antigravity account needs verification in the owner's browser",
            )
            .with_code("VALIDATION_REQUIRED")
            .with_status(status);
        }
        return ChatError::new(
            Kind::Auth,
            redact(&message_of(&text, "Antigravity refused the request")),
        )
        .with_code(reason)
        .with_status(status);
    }

    if status == 404 {
        return ChatError::new(Kind::BadRequest, "Antigravity does not serve this model")
            .with_code("model_not_found")
            .with_status(status);
    }

    if status == 429 {
        let quota = has_quota_marker(&text);
        let kind = if quota { Kind::Quota } else { Kind::RateLimit };
        let code = if quota {
            "QUOTA_EXHAUSTED"
        } else {
            "RESOURCE_EXHAUSTED"
        };
        let mut mapped = ChatError::new(
            kind,
            redact(&message_of(&text, "Antigravity quota exhausted")),
        )
        .with_code(code)
        .with_status(status);
        if let Some(delay) = retry_delay(&text) {
            mapped = mapped.with_retry_after(delay);
        }
        return mapped;
    }

    if status >= 500 {
        return ChatError::new(
            Kind::Upstream,
            format!("Antigravity upstream returned {status}"),
        )
        .with_status(status);
    }

    if status == 400 || status == 422 {
        return ChatError::new(
            Kind::BadRequest,
            redact(&message_of(&text, "Antigravity rejected the request")),
        )
        .with_code("INVALID_ARGUMENT")
        .with_status(status);
    }
    let _ = rpc_status;
    ChatError::new(
        Kind::Upstream,
        format!("Antigravity returned unexpected status {status}"),
    )
    .with_status(status)
}

/// Whether a 429 body carries an explicit quota or reset marker rather than a bare
/// `RESOURCE_EXHAUSTED` rejection of the request shape.
fn has_quota_marker(text: &str) -> bool {
    text.contains("QUOTA_EXHAUSTED")
        || text.contains("RATE_LIMIT_EXCEEDED")
        || text.contains("Individual quota reached")
        || text.contains("quotaResetDelay")
        || text.contains("quotaResetTimeStamp")
        || text.to_ascii_lowercase().contains("quota will reset after")
}

/// A bare `RESOURCE_EXHAUSTED` with no quota marker means the backend objected to the request
/// shape (the systemInstruction), not the account's quota; one retry with the instruction folded
/// into `contents` is the upstream fix.
pub fn is_bare_resource_exhausted(status: u16, body: &[u8]) -> bool {
    if status != 429 {
        return false;
    }
    let text = String::from_utf8_lossy(body);
    text.contains("RESOURCE_EXHAUSTED") && !has_quota_marker(&text)
}

/// Whether an error body names the thought signature, whatever its status.
pub fn mentions_thought_signature(body: &[u8]) -> bool {
    let lower = String::from_utf8_lossy(body).to_ascii_lowercase();
    lower.contains("thought signature") || lower.contains("thought_signature")
}

/// A 400 naming the thought signature: replace it with the known-valid default, then strip.
pub fn is_thought_signature_error(status: u16, body: &[u8]) -> bool {
    status == 400 && mentions_thought_signature(body)
}

/// Whether a 403 is Google's permanent ToS ban (never a transient permission error).
pub fn is_tos_violation(body: &[u8]) -> bool {
    let lower = String::from_utf8_lossy(body).to_ascii_lowercase();
    if lower.contains("disabled in this account for violation") {
        return true;
    }
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let Some(error) = value.get("error") else {
        return false;
    };
    let status = error.get("status").and_then(Value::as_str).unwrap_or("");
    let reason = detail_reason(body);
    if reason.as_deref() == Some("TOS_VIOLATION") {
        return true;
    }
    // An explicit verification demand is never a ban, even though it also arrives as
    // `PERMISSION_DENIED` from `cloudcode-pa` (M0 spike b).
    if reason.as_deref() == Some("VALIDATION_REQUIRED") || lower.contains("validation_required") {
        return false;
    }
    if status == "PERMISSION_DENIED" {
        // Only a detail that names the Cloud Code service, or the ban sentence, is a ban.
        return std::str::from_utf8(body)
            .map(|text| text.contains("cloudcode-pa"))
            .unwrap_or(false);
    }
    false
}

fn detail_reason(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let details = value.get("error")?.get("details")?.as_array()?;
    let mut first: Option<String> = None;
    let mut validation = false;
    for detail in details {
        if let Some(reason) = detail.get("reason").and_then(Value::as_str) {
            if reason == "TOS_VIOLATION" {
                return Some(reason.to_string());
            }
            if reason == "VALIDATION_REQUIRED" {
                validation = true;
            }
            if first.is_none() {
                first = Some(reason.to_string());
            }
        }
        if let Some(reasons) = detail.get("violations").and_then(Value::as_array) {
            for violation in reasons {
                if let Some(reason) = violation.get("type").and_then(Value::as_str) {
                    if reason == "TOS_VIOLATION" {
                        return Some(reason.to_string());
                    }
                    if reason == "VALIDATION_REQUIRED" {
                        validation = true;
                    }
                    if first.is_none() {
                        first = Some(reason.to_string());
                    }
                }
            }
        }
    }
    if validation {
        return Some("VALIDATION_REQUIRED".to_string());
    }
    first
}

/// The appeal link Google shipped, restricted to the hosts the PRD allows.
pub fn extract_appeal_url(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let error = value.get("error")?;
    let mut candidates = Vec::new();
    if let Some(details) = error.get("details").and_then(Value::as_array) {
        for detail in details {
            let Some(metadata) = detail.get("metadata") else {
                continue;
            };
            for key in ["appeal_url", "appealUrl", "validation_url", "validationUrl"] {
                if let Some(url) = metadata.get(key).and_then(Value::as_str) {
                    candidates.push(url.to_string());
                }
            }
        }
    }
    for key in ["appeal_url", "appealUrl", "message"] {
        if let Some(url) = error.get(key).and_then(Value::as_str) {
            candidates.push(url.to_string());
        }
    }
    candidates.into_iter().find_map(|raw| {
        let mut rest = raw.as_str();
        while let Some(start) = rest.find("https://") {
            let slice = &rest[start..];
            let end = slice
                .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '\\')
                .unwrap_or(slice.len());
            let url = slice[..end].trim_end_matches(['.', ',', ';', ')', ']']);
            if is_google_appeal_url(url) {
                return Some(url.to_string());
            }
            rest = &slice["https://".len()..];
        }
        None
    })
}

fn is_google_appeal_url(url: &str) -> bool {
    let rest = url.strip_prefix("https://").unwrap_or("");
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host.contains('@') || host.contains(':') {
        return false;
    }
    match host {
        "forms.gle" | "accounts.google.com" => true,
        "docs.google.com" => path.starts_with("forms/"),
        _ => false,
    }
}

/// Masks every Google appeal link in text with `[verification-url]`.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    const HOSTS: [&str; 3] = ["accounts.google.com", "forms.gle", "docs.google.com"];
    while let Some(start) = rest.find("https://") {
        let after = &rest[start + "https://".len()..];
        let matched = HOSTS.iter().any(|host| after.starts_with(host));
        if !matched {
            out.push_str(&rest[..start + "https://".len()]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..start]);
        out.push_str("[verification-url]");
        let end = after
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\\' || c == '<')
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

pub fn retry_delay(text: &str) -> Option<Duration> {
    for key in ["retryDelay", "quotaResetDelay"] {
        if let Some(value) = json_string(text, key)
            && let Some(delay) = parse_duration(&value)
        {
            return Some(delay);
        }
    }
    if let Some(value) = json_string(text, "quotaResetTimeStamp")
        && let Some(reset_ms) = crate::time::rfc3339_ms(&value)
    {
        let diff = reset_ms - crate::credential::now_ms();
        if diff > 0 {
            return Some(Duration::from_millis(diff as u64));
        }
    }
    if let Some(seconds) = json_retry_after(text) {
        return Some(seconds);
    }
    if let Some(index) = text.find("reset after ") {
        let tail = &text[index + "reset after ".len()..];
        let tail = tail
            .split(['"', '\\', ' ', '\n', '\r'])
            .next()
            .unwrap_or("");
        return parse_duration(tail);
    }
    None
}

fn json_retry_after(text: &str) -> Option<Duration> {
    let value: Value = serde_json::from_str(text).ok()?;
    fn find(value: &Value) -> Option<Duration> {
        match value {
            Value::Object(map) => {
                if let Some(found) = map.get("retry_after") {
                    if let Some(s) = found.as_str()
                        && let Ok(seconds) = s.trim().parse::<u64>()
                    {
                        return Some(Duration::from_secs(seconds));
                    }
                    if let Some(seconds) = found.as_u64() {
                        return Some(Duration::from_secs(seconds));
                    }
                    if let Some(seconds) = found.as_f64()
                        && seconds.is_finite()
                        && seconds >= 0.0
                    {
                        return Some(Duration::from_secs_f64(seconds));
                    }
                }
                map.values().find_map(find)
            }
            Value::Array(items) => items.iter().find_map(find),
            _ => None,
        }
    }
    find(&value)
}

fn json_string(text: &str, key: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    fn find(value: &Value, key: &str) -> Option<String> {
        match value {
            Value::Object(map) => {
                if let Some(found) = map.get(key).and_then(Value::as_str) {
                    return Some(found.to_string());
                }
                map.values().find_map(|child| find(child, key))
            }
            Value::Array(items) => items.iter().find_map(|child| find(child, key)),
            _ => None,
        }
    }
    find(&value, key)
}

fn parse_duration(value: &str) -> Option<Duration> {
    let value = value.trim().trim_end_matches(['.', ',', ';', ')']);
    if value.is_empty() {
        return None;
    }
    if let Some(ms) = value.strip_suffix("ms")
        && let Ok(amount) = ms.trim().parse::<f64>()
        && amount.is_finite()
        && amount >= 0.0
    {
        return Some(Duration::from_secs_f64(amount / 1000.0));
    }
    if let Some(seconds) = value.strip_suffix('s')
        && !seconds.is_empty()
        && let Ok(amount) = seconds.trim().parse::<f64>()
        && amount.is_finite()
        && amount >= 0.0
    {
        return Some(Duration::from_secs_f64(amount));
    }
    let mut total = 0.0;
    let mut rest = value;
    while !rest.is_empty() {
        let unit_index = rest.find(|c: char| c.is_alphabetic())?;
        let (number, tail) = rest.split_at(unit_index);
        let end = tail
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(tail.len());
        let (unit, next) = tail.split_at(end);
        let amount: f64 = number.trim().parse().ok()?;
        if !amount.is_finite() || amount < 0.0 {
            return None;
        }
        total += match unit {
            "d" => amount * 86_400.0,
            "h" => amount * 3600.0,
            "m" => amount * 60.0,
            "s" => amount,
            "ms" => amount / 1000.0,
            _ => return None,
        };
        rest = next.trim();
    }
    (total.is_finite() && total > 0.0).then(|| Duration::from_secs_f64(total))
}

fn message_of(text: &str, fallback: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|message| !message.trim().is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appeal_url_is_allowlisted_and_redacted() {
        let body = br#"{"error":{"status":"PERMISSION_DENIED","details":[{"reason":"TOS_VIOLATION","domain":"cloudcode-pa.googleapis.com","metadata":{"appeal_url":"https://forms.gle/abc123"}}]}}"#;
        assert!(is_tos_violation(body));
        assert_eq!(
            extract_appeal_url(body).as_deref(),
            Some("https://forms.gle/abc123")
        );
        assert_eq!(
            redact("see https://forms.gle/abc123 now"),
            "see [verification-url] now"
        );
        let hostile =
            br#"{"error":{"details":[{"metadata":{"appeal_url":"https://evil.example/x"}}]}}"#;
        assert_eq!(extract_appeal_url(hostile), None);
    }

    #[test]
    fn tos_ban_keeps_the_appeal_url_out_of_the_error_envelope() {
        let body = br#"{"error":{"status":"PERMISSION_DENIED","details":[{"reason":"TOS_VIOLATION","domain":"cloudcode-pa.googleapis.com","metadata":{"appeal_url":"https://forms.gle/single-use-token"}}]}}"#;
        let error = from_upstream(403, body);
        assert_eq!(error.kind, Kind::Banned);
        // The router copies `envelope_code()` into the client envelope, the event log and
        // the stored account status, so the single-use continuation token cannot live there.
        assert_eq!(
            error.code.as_deref(),
            Some("TOS_VIOLATION::[verification-url]")
        );
        assert_eq!(error.envelope_code(), "TOS_VIOLATION::[verification-url]");
        // The owner still learns that Google offered an appeal link, in redacted form.
        assert!(
            error.message.contains("[verification-url]"),
            "{}",
            error.message
        );
        assert!(!error.message.contains("forms.gle"));
        assert!(!error.message.contains("single-use-token"));
    }

    #[test]
    fn validation_required_is_not_a_ban() {
        let body = br#"{"error":{"status":"PERMISSION_DENIED","details":[{"reason":"VALIDATION_REQUIRED","domain":"cloudcode-pa.googleapis.com"}]}}"#;
        assert!(!is_tos_violation(body));
        let error = from_upstream(403, body);
        assert_eq!(error.kind, Kind::Auth);
        assert_eq!(error.code.as_deref(), Some("VALIDATION_REQUIRED"));
    }

    #[test]
    fn retry_delay_parses_composite_durations_ms_numeric_and_quota_reset_metadata() {
        assert_eq!(
            retry_delay(r#"{"error":{"message":"Quota will reset after 1h2m3s."}}"#),
            Some(Duration::from_secs(3723))
        );
        assert_eq!(
            retry_delay(r#"{"error":{"details":[{"retryDelay":"2m30s"}]}}"#),
            Some(Duration::from_secs(150))
        );
        assert_eq!(
            retry_delay(r#"{"error":{"details":[{"retryDelay":"500ms"}]}}"#),
            Some(Duration::from_millis(500))
        );
        assert_eq!(
            retry_delay(r#"{"error":{"details":[{"metadata":{"quotaResetDelay":"4m5s"}}]}}"#),
            Some(Duration::from_secs(245))
        );
        assert_eq!(
            retry_delay(r#"{"retry_after":42}"#),
            Some(Duration::from_secs(42))
        );
        // Must never panic on non-finite floats.
        assert_eq!(
            retry_delay(r#"{"error":{"details":[{"retryDelay":"NaNs"}]}}"#),
            None
        );
        assert_eq!(
            retry_delay(r#"{"error":{"details":[{"retryDelay":"infs"}]}}"#),
            None
        );
    }

    #[test]
    fn appeal_url_extracted_without_details_and_from_message_and_multi_detail_tos() {
        let top_level = br#"{"error":{"status":"PERMISSION_DENIED","message":"disabled in this account for violation","appeal_url":"https://forms.gle/top123"}}"#;
        assert_eq!(
            extract_appeal_url(top_level).as_deref(),
            Some("https://forms.gle/top123")
        );
        let in_message = br#"{"error":{"status":"PERMISSION_DENIED","message":"This service has been disabled in this account for violation of Terms of Service. Appeal at https://docs.google.com/forms/d/e/abc123/viewform."}}"#;
        assert_eq!(
            extract_appeal_url(in_message).as_deref(),
            Some("https://docs.google.com/forms/d/e/abc123/viewform")
        );
        let err = from_upstream(403, in_message);
        assert_eq!(err.kind, Kind::Banned);
        assert_eq!(
            err.code.as_deref(),
            Some("TOS_VIOLATION::[verification-url]")
        );

        // Second detail carries TOS_VIOLATION after an earlier non-ban detail.
        let multi = br#"{"error":{"status":"PERMISSION_DENIED","details":[{"reason":"SOME_INFO"},{"reason":"TOS_VIOLATION"}]}}"#;
        assert!(is_tos_violation(multi));
        assert_eq!(from_upstream(403, multi).kind, Kind::Banned);
    }

    #[test]
    fn validation_required_in_message_with_cloudcode_domain_is_auth_not_banned() {
        let body = br#"{"error":{"code":403,"status":"PERMISSION_DENIED","message":"VALIDATION_REQUIRED: please verify your account on cloudcode-pa.googleapis.com","details":[{"domain":"cloudcode-pa.googleapis.com"}]}}"#;
        assert!(
            !is_tos_violation(body),
            "VALIDATION_REQUIRED in message must never trigger permanent ToS ban"
        );
        let err = from_upstream(403, body);
        assert_eq!(err.kind, Kind::Auth);
        assert_eq!(err.code.as_deref(), Some("VALIDATION_REQUIRED"));
    }

    #[test]
    fn retry_delay_parses_days_unit() {
        assert_eq!(
            retry_delay(r#"{"error":{"message":"Quota will reset after 2d3h4m5s."}}"#),
            Some(Duration::from_secs(2 * 86_400 + 3 * 3600 + 4 * 60 + 5))
        );
        assert_eq!(
            retry_delay(r#"{"error":{"details":[{"metadata":{"quotaResetDelay":"1d"}}]}}"#),
            Some(Duration::from_secs(86_400))
        );
    }
}
