//! Upstream error bodies to [`ChatError`] (PRD §5.5). Both a non-2xx response and an `error`
//! chunk inside a 200 stream land here, so the mapping is one rule.

use std::time::Duration;

use ob_core::{ChatError, Kind};
use serde_json::Value;

/// The code and message an OpenAI-compatible upstream reports.
#[derive(Debug, Default)]
pub(crate) struct BodyError {
    pub code: Option<String>,
    pub message: Option<String>,
}

impl BodyError {
    /// Reads `{"error":{"code","message","type"}}` and the flat `{"code","message"}` shape.
    pub fn parse(bytes: &[u8]) -> Self {
        let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
            let text = truncate(&String::from_utf8_lossy(bytes));
            return Self {
                code: None,
                message: (!text.is_empty()).then_some(text),
            };
        };
        Self::from_value(&value)
    }

    pub fn from_value(value: &Value) -> Self {
        let nested = value.get("error").filter(|error| error.is_object());
        let pick = |key: &str| -> Option<String> {
            nested
                .and_then(|error| error.get(key))
                .or_else(|| value.get(key))
                .and_then(as_text)
        };
        let message = pick("message").or_else(|| match value {
            Value::String(text) => Some(truncate(text)),
            _ => None,
        });
        Self {
            code: pick("code").or_else(|| pick("type")),
            message,
        }
    }

    fn quota_like(&self) -> bool {
        let text = match (&self.code, &self.message) {
            (Some(code), Some(message)) => format!("{code} {message}"),
            (Some(code), None) => code.clone(),
            (None, Some(message)) => message.clone(),
            (None, None) => String::new(),
        };
        let text = text.to_ascii_lowercase();
        text.contains("quota")
            || text.contains("insufficient_credits")
            || text.contains("billing")
            || text.contains("credit balance")
    }
}

fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(truncate(text)),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Keeps an upstream echo out of logs and error envelopes at a bounded size.
fn truncate(text: &str) -> String {
    const LIMIT: usize = 400;
    if text.chars().count() <= LIMIT {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(LIMIT).collect();
    cut.push('…');
    cut
}

/// Maps a failed response. `402`, and any status whose body names a quota, is `Quota`; `429`
/// is `RateLimit` with the upstream `Retry-After`; `5xx` is `Upstream`; `401`/`403` are
/// `Auth`; the remaining `4xx` are `BadRequest` (PRD §5.5, brief §build).
pub(crate) fn from_response(status: u16, retry_after: Option<Duration>, body: &[u8]) -> ChatError {
    let error = BodyError::parse(body);
    let mut kind = match status {
        401 | 403 => Kind::Auth,
        402 => Kind::Quota,
        429 => Kind::RateLimit,
        400 | 404 | 405 | 413 | 415 | 422 => Kind::BadRequest,
        _ => Kind::Upstream,
    };
    if kind != Kind::Auth && kind != Kind::BadRequest && error.quota_like() {
        kind = Kind::Quota;
    }
    let message = error
        .message
        .clone()
        .unwrap_or_else(|| format!("upstream responded {status}"));
    let mut chat_error =
        ChatError::new(kind, format!("upstream {status}: {message}")).with_status(status);
    if let Some(code) = error.code {
        chat_error = chat_error.with_code(code);
    }
    if let Some(delay) = retry_after {
        chat_error = chat_error.with_retry_after(delay);
    }
    chat_error
}

/// Maps an `error` object delivered inside a 200 stream, where there is no HTTP status.
pub(crate) fn from_stream_error(value: &Value) -> ChatError {
    let error = BodyError::from_value(value);
    let kind = if error.quota_like() {
        Kind::Quota
    } else {
        Kind::Upstream
    };
    let message = error
        .message
        .unwrap_or_else(|| "upstream reported an error mid-stream".to_string());
    let mut chat_error = ChatError::new(kind, format!("upstream stream: {message}"));
    if let Some(code) = error.code {
        chat_error = chat_error.with_code(code);
    }
    chat_error
}

/// `Retry-After` as seconds. An HTTP-date is ignored: the router falls back to its cooldown
/// ladder, which is safe, rather than trusting a clock we cannot parse.
pub(crate) fn retry_after(value: Option<&str>) -> Option<Duration> {
    let seconds = value?.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_maps_to_kind() {
        assert_eq!(from_response(401, None, b"").kind, Kind::Auth);
        assert_eq!(from_response(403, None, b"").kind, Kind::Auth);
        assert_eq!(from_response(402, None, b"").kind, Kind::Quota);
        assert_eq!(from_response(500, None, b"").kind, Kind::Upstream);
        assert_eq!(from_response(400, None, b"").kind, Kind::BadRequest);
    }

    #[test]
    fn quota_body_wins_over_rate_limit_status() {
        let body = br#"{"error":{"message":"You exceeded your current quota","code":"insufficient_quota"}}"#;
        let error = from_response(429, None, body);
        assert_eq!(error.kind, Kind::Quota);
        assert_eq!(error.code.as_deref(), Some("insufficient_quota"));
    }

    #[test]
    fn upstream_code_and_retry_after_are_kept() {
        let error = from_response(
            429,
            Some(Duration::from_secs(8)),
            br#"{"error":{"message":"slow down","code":"hourly_ceiling"}}"#,
        );
        assert_eq!(error.kind, Kind::RateLimit);
        assert_eq!(error.code.as_deref(), Some("hourly_ceiling"));
        assert_eq!(error.retry_after, Some(Duration::from_secs(8)));
        assert_eq!(error.upstream_status, Some(429));
    }

    #[test]
    fn plain_text_body_still_reaches_the_message() {
        let error = from_response(502, None, b"bad gateway");
        assert_eq!(error.kind, Kind::Upstream);
        assert!(error.message.contains("bad gateway"));
    }

    #[test]
    fn retry_after_only_reads_seconds() {
        assert_eq!(retry_after(Some("12")), Some(Duration::from_secs(12)));
        assert_eq!(retry_after(Some("Wed, 21 Oct 2015 07:28:00 GMT")), None);
        assert_eq!(retry_after(None), None);
    }
}
