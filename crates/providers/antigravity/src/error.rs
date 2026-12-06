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
        let quota = text.contains("QUOTA_EXHAUSTED")
            || text.contains("RATE_LIMIT_EXCEEDED")
            || text.contains("Individual quota reached");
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

/// A bare `RESOURCE_EXHAUSTED` with no quota marker means the backend objected to the request
/// shape (the systemInstruction), not the account's quota; one retry with the instruction folded
/// into `contents` is the upstream fix.
pub fn is_bare_resource_exhausted(status: u16, body: &[u8]) -> bool {
    if status != 429 {
        return false;
    }
    let text = String::from_utf8_lossy(body);
    text.contains("RESOURCE_EXHAUSTED")
        && !text.contains("QUOTA_EXHAUSTED")
        && !text.contains("RATE_LIMIT_EXCEEDED")
        && !text.contains("Individual quota reached")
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
    if reason.as_deref() == Some("VALIDATION_REQUIRED") {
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
    for detail in details {
        if let Some(reason) = detail.get("reason").and_then(Value::as_str) {
            return Some(reason.to_string());
        }
        if let Some(reasons) = detail.get("violations").and_then(Value::as_array) {
            for violation in reasons {
                if let Some(reason) = violation.get("type").and_then(Value::as_str) {
                    return Some(reason.to_string());
                }
            }
        }
    }
    None
}

/// The appeal link Google shipped, restricted to the hosts the PRD allows.
pub fn extract_appeal_url(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let error = value.get("error")?;
    let mut candidates = Vec::new();
    for detail in error.get("details")?.as_array()? {
        let Some(metadata) = detail.get("metadata") else {
            continue;
        };
        for key in ["appeal_url", "appealUrl", "validation_url", "validationUrl"] {
            if let Some(url) = metadata.get(key).and_then(Value::as_str) {
                candidates.push(url.to_string());
            }
        }
    }
    for key in ["appeal_url", "appealUrl"] {
        if let Some(url) = error.get(key).and_then(Value::as_str) {
            candidates.push(url.to_string());
        }
    }
    candidates.into_iter().find_map(|raw| {
        let start = raw.find("https://")?;
        let url = &raw[start..];
        let url = url
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '\\')
            .map_or(url, |end| &url[..end]);
        is_google_appeal_url(url).then(|| url.to_string())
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
    if let Some(value) = json_string(text, "retryDelay")
        && let Some(delay) = parse_duration(&value)
    {
        return Some(delay);
    }
    if let Some(value) = json_string(text, "retry_after")
        && let Ok(seconds) = value.trim().parse::<u64>()
    {
        return Some(Duration::from_secs(seconds));
    }
    if let Some(index) = text.find("reset after ") {
        let tail = &text[index + "reset after ".len()..];
        let tail = tail.split(['"', '\\']).next().unwrap_or("");
        return parse_duration(tail);
    }
    None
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
    let value = value.trim();
    if let Some(seconds) = value.strip_suffix('s') {
        return seconds.apply_fallback(value).and_then(|seconds| {
            seconds
                .parse::<f64>()
                .ok()
                .map(|seconds| Duration::from_secs_f64(seconds.max(0.0)))
        });
    }
    let mut total = 0.0;
    let mut rest = value;
    while let Some(unit_index) = rest.find(|c: char| c.is_alphabetic()) {
        let (number, tail) = rest.split_at(unit_index);
        let end = tail
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(tail.len());
        let (unit, next) = tail.split_at(end);
        let amount: f64 = number.trim().parse().ok()?;
        total += match unit {
            "h" => amount * 3600.0,
            "m" => amount * 60.0,
            "s" => amount,
            _ => return None,
        };
        rest = next;
    }
    (total > 0.0).then(|| Duration::from_secs_f64(total))
}

trait Fallback {
    fn apply_fallback<'a>(&'a self, value: &'a str) -> Option<&'a str>;
}
impl Fallback for str {
    fn apply_fallback<'a>(&'a self, value: &'a str) -> Option<&'a str> {
        if self.trim().is_empty() {
            Some(value)
        } else {
            Some(self)
        }
    }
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
}
