//! Errors from upstream, and what the router and API do with each kind (PRD §5.5).

use std::time::Duration;

/// What went wrong, as far as routing is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Credential rejected or expired. The account becomes `expired`.
    Auth,
    /// The account or model is out of quota.
    Quota,
    RateLimit,
    /// The model is busy upstream for everyone; another account will not help.
    Capacity,
    /// Upstream failed: 5xx, transport error, malformed answer.
    Upstream,
    BadRequest,
    Unsupported,
    /// Upstream flagged the account (`403 TOS_VIOLATION`, FreePi `account_review`).
    /// The account becomes `quarantined` until the owner clears it.
    Banned,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{kind:?}: {message}")]
pub struct ChatError {
    pub kind: Kind,
    pub message: String,
    /// Upstream error code, kept verbatim (`ads_required`, `hourly_ceiling`, …).
    pub code: Option<String>,
    pub retry_after: Option<Duration>,
    pub upstream_status: Option<u16>,
}

impl ChatError {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            code: None,
            retry_after: None,
            upstream_status: None,
        }
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    pub fn with_retry_after(mut self, d: Duration) -> Self {
        self.retry_after = Some(d);
        self
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.upstream_status = Some(status);
        self
    }

    /// May the router retry this request on another account of the same provider?
    /// `sticky` routing narrows this further for RateLimit and Upstream (PRD §5.9).
    pub fn fails_over_account(&self) -> bool {
        matches!(
            self.kind,
            Kind::Auth | Kind::Quota | Kind::RateLimit | Kind::Upstream | Kind::Banned
        )
    }

    /// May a combo or `auto/*` move on to its next step?
    pub fn fails_over_step(&self) -> bool {
        !matches!(self.kind, Kind::BadRequest | Kind::Unsupported)
    }

    /// HTTP status when every attempt failed before response headers were sent.
    /// Auth maps to 502, never 401: a 401 would tell the client its own key is wrong.
    pub fn http_status(&self) -> u16 {
        match self.kind {
            Kind::Auth | Kind::Upstream | Kind::Banned => 502,
            Kind::Quota | Kind::RateLimit => 429,
            Kind::Capacity => 503,
            Kind::BadRequest | Kind::Unsupported => 400,
        }
    }

    /// The `code` OneBridge puts in its error envelope.
    pub fn envelope_code(&self) -> String {
        if let Some(c) = &self.code {
            return c.clone();
        }
        match self.kind {
            Kind::Auth => "upstream_auth",
            Kind::Quota => "quota_exhausted",
            Kind::RateLimit => "rate_limited",
            Kind::Capacity => "model_at_capacity",
            Kind::Upstream => "upstream_error",
            Kind::BadRequest => "bad_request",
            Kind::Unsupported => "unsupported_input",
            Kind::Banned => "upstream_account_banned",
        }
        .to_string()
    }
}

/// Keys whose value is a credential when they appear in an error body.
const SENSITIVE_KEYS: &[&str] = &[
    "authorization",
    "access_token",
    "refresh_token",
    "id_token",
    "api_key",
    "apikey",
    "x-api-key",
    "secret",
    "password",
    "signature",
    "cookie",
    "token",
];

/// Upstream error text made safe for an event row or a log line: credential-shaped
/// values are masked, whitespace is collapsed, and the result is capped at `limit`
/// characters without splitting one. Status and code stay in their own fields, so
/// nothing needed for diagnosis is lost.
pub fn redact_message(message: &str, limit: usize) -> String {
    let mut out = String::with_capacity(message.len().min(4096));
    let mut mask_next = false;
    for word in message.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&redact_word(word, &mut mask_next));
    }
    truncate_chars(&out, limit)
}

fn redact_word(word: &str, mask_next: &mut bool) -> String {
    let lower = word.to_ascii_lowercase();
    if matches!(lower.trim_matches(is_punctuation), "bearer" | "dpop") {
        *mask_next = true;
        return word.to_string();
    }
    if *mask_next {
        *mask_next = false;
        return "[redacted]".to_string();
    }
    let bytes = word.as_bytes();
    for key in SENSITIVE_KEYS {
        let Some(position) = lower.find(key) else {
            continue;
        };
        let boundary = position == 0
            || !(lower.as_bytes()[position - 1].is_ascii_alphanumeric()
                || lower.as_bytes()[position - 1] == b'_');
        if !boundary {
            continue;
        }
        let mut index = position + key.len();
        while index < bytes.len() && matches!(bytes[index], b'"' | b'\'') {
            index += 1;
        }
        if index >= bytes.len() || !matches!(bytes[index], b':' | b'=') {
            continue;
        }
        let mut start = index + 1;
        while start < bytes.len() && matches!(bytes[start], b'"' | b'\'') {
            start += 1;
        }
        let mut end = start;
        while end < bytes.len() && !matches!(bytes[end], b'"' | b'\'' | b',' | b'}' | b']') {
            end += 1;
        }
        if end > start {
            // `start` and `end` land on an ASCII delimiter or the end of the word,
            // so both slices are valid UTF-8 boundaries even when the masked value
            // held multi-byte characters.
            let mut masked = String::with_capacity(word.len());
            masked.push_str(&word[..start]);
            masked.push_str("[redacted]");
            masked.push_str(&word[end..]);
            return masked;
        }
    }
    if looks_like_a_token(word) {
        return "[redacted]".to_string();
    }
    word.to_string()
}

fn is_punctuation(c: char) -> bool {
    matches!(c, '"' | '\'' | ',' | ';' | ':' | '{' | '}' | '[' | ']')
}

/// A JWT or an opaque credential run. Request ids are shorter than 40 characters
/// and stay readable so a support ticket can quote them.
fn looks_like_a_token(word: &str) -> bool {
    let core = word.trim_matches(is_punctuation);
    let tokenish = core
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '/' | '='));
    tokenish && ((core.starts_with("eyJ") && core.len() >= 20) || core.len() >= 40)
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_never_surfaces_as_401() {
        assert_eq!(ChatError::new(Kind::Auth, "x").http_status(), 502);
    }

    #[test]
    fn capacity_moves_combo_but_not_account() {
        let e = ChatError::new(Kind::Capacity, "busy");
        assert!(!e.fails_over_account());
        assert!(e.fails_over_step());
    }

    #[test]
    fn bad_request_stops_everything() {
        let e = ChatError::new(Kind::BadRequest, "bad");
        assert!(!e.fails_over_account());
        assert!(!e.fails_over_step());
        assert_eq!(e.http_status(), 400);
    }

    #[test]
    fn upstream_code_wins_in_envelope() {
        let e = ChatError::new(Kind::Quota, "x").with_code("hourly_ceiling");
        assert_eq!(e.envelope_code(), "hourly_ceiling");
    }

    #[test]
    fn redacted_messages_keep_the_diagnosis_and_drop_the_credentials() {
        let body = r#"{"refresh_token":"rt_live_secret","error_type":"invalid_grant"}"#;
        let redacted = redact_message(body, 300);
        assert!(!redacted.contains("rt_live_secret"), "{redacted}");
        assert!(redacted.contains("invalid_grant"), "{redacted}");
        assert!(redacted.contains("[redacted]"), "{redacted}");

        assert_eq!(
            redact_message("Authorization: Bearer abc.def-ghi", 300),
            "Authorization: Bearer [redacted]"
        );
        assert_eq!(redact_message("api_key=k_123", 300), "api_key=[redacted]");
        assert_eq!(
            redact_message("token expired, log in again", 300),
            "token expired, log in again"
        );
        // A 64-character opaque run is a credential shape, a 32-hex request id is not.
        assert_eq!(redact_message(&"a".repeat(64), 300), "[redacted]");
        assert_eq!(
            redact_message("req-0123456789abcdef0123456789abcdef", 300),
            "req-0123456789abcdef0123456789abcdef"
        );
    }

    #[test]
    fn redacted_messages_are_capped_without_splitting_a_character() {
        let long = format!("{}é", "x".repeat(500));
        let capped = redact_message(&long, 20);
        assert_eq!(capped.chars().count(), 20);
        assert!(capped.ends_with('…'));
    }
}
