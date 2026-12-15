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
    /// This account cannot serve this request, but another account may: the conversation was
    /// created on a different account (FreePi account pinning), or the model is missing from
    /// this account's own catalog (Gemini catalogs differ per account). The refusing account
    /// is healthy: never cool it, expire it or quarantine it, and do not spend an attempt.
    Conversation,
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
    /// Accounts tried for the request that gave up, the last one included. The router sets
    /// it on the way out of `Router::chat`; `None` when the error never reached routing.
    pub attempts: Option<usize>,
}

impl ChatError {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            code: None,
            retry_after: None,
            upstream_status: None,
            attempts: None,
        }
    }

    /// Record how many accounts the request tried before it failed.
    pub fn with_attempts(mut self, attempts: usize) -> Self {
        self.attempts = Some(attempts);
        self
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
            Kind::Auth
                | Kind::Quota
                | Kind::RateLimit
                | Kind::Upstream
                | Kind::Banned
                | Kind::Conversation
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
            Kind::Auth | Kind::Upstream | Kind::Banned | Kind::Conversation => 502,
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
            Kind::Conversation => "conversation_foreign",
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

/// Auth header schemes whose following credential value is always redacted.
const AUTH_SCHEMES: &[&str] = &["bearer", "dpop", "basic"];

/// Known secret token prefixes redacted regardless of length.
const SECRET_PREFIXES: &[&str] = &[
    "user_",
    "sk-",
    "AIza",
    "gho_",
    "ghp_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
];

/// Upstream error text made safe for an event row or a log line: credential-shaped
/// values are masked, whitespace is collapsed, and the result is capped at `limit`
/// characters without splitting one. Status and code stay in their own fields, so
/// nothing needed for diagnosis is lost.
pub fn redact_message(message: &str, limit: usize) -> String {
    let collapsed = collapse_whitespace(message);
    let pass1 = redact_sensitive_keys(&collapsed);
    let pass2 = redact_auth_schemes(&pass1);
    let pass3 = redact_token_runs(&pass2);
    truncate_chars(&pass3, limit)
}

fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(4096));
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_unquoted_value_stop(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'"' | b'\'' | b',' | b';' | b'{' | b'}' | b'[' | b']' | b')' | b'>' | b'&'
        )
}

fn match_auth_scheme(lower: &[u8], start: usize) -> Option<usize> {
    for scheme in AUTH_SCHEMES {
        let sb = scheme.as_bytes();
        let after = start + sb.len();
        if lower.get(start..after) == Some(sb) && lower.get(after) == Some(&b' ') {
            return Some(after + 1);
        }
    }
    None
}

/// Scans a quoted or unquoted value starting at `start`, returning `(val_start, val_end, next_cursor)`.
fn scan_value_span(bytes: &[u8], lower: &[u8], start: usize) -> (usize, usize, usize) {
    if start >= bytes.len() {
        return (start, start, start);
    }
    if matches!(bytes[start], b'"' | b'\'') {
        let quote = bytes[start];
        let mut val_start = start + 1;
        if let Some(after_scheme) = match_auth_scheme(lower, val_start) {
            val_start = after_scheme;
        }
        let mut end = val_start;
        while end < bytes.len() {
            if bytes[end] == b'\\' && end + 1 < bytes.len() {
                end += 2;
                continue;
            }
            if bytes[end] == quote {
                return (val_start, end, end + 1);
            }
            end += 1;
        }
        return (val_start, end, end);
    }
    let mut val_start = start;
    if let Some(after_scheme) = match_auth_scheme(lower, val_start) {
        val_start = after_scheme;
    }
    let mut end = val_start;
    while end < bytes.len() && !is_unquoted_value_stop(bytes[end]) {
        end += 1;
    }
    (val_start, end, end)
}

fn redact_sensitive_keys(text: &str) -> String {
    let bytes = text.as_bytes();
    let lower: Vec<u8> = bytes.iter().map(u8::to_ascii_lowercase).collect();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut i = 0;

    while i < bytes.len() {
        let boundary = i == 0 || !is_ident_byte(bytes[i - 1]);
        let matched = if boundary {
            SENSITIVE_KEYS.iter().find_map(|key| {
                let kb = key.as_bytes();
                (lower.get(i..i + kb.len()) == Some(kb)).then_some(kb.len())
            })
        } else {
            None
        };

        if let Some(key_len) = matched {
            let mut j = i + key_len;
            while j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                j += 1;
            }
            while j < bytes.len() && bytes[j] == b' ' {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b':' | b'=') {
                j += 1;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                let (val_start, val_end, next_i) = scan_value_span(bytes, &lower, j);
                if val_end > val_start {
                    out.push_str(&text[cursor..val_start]);
                    out.push_str("[redacted]");
                    cursor = val_end;
                    i = next_i;
                    continue;
                }
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }

    out.push_str(&text[cursor..]);
    out
}

fn redact_auth_schemes(text: &str) -> String {
    let bytes = text.as_bytes();
    let lower: Vec<u8> = bytes.iter().map(u8::to_ascii_lowercase).collect();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut i = 0;

    while i < bytes.len() {
        let boundary = i == 0 || !is_ident_byte(bytes[i - 1]);
        if boundary && let Some(after_scheme) = match_auth_scheme(&lower, i) {
            if text[after_scheme..].starts_with("[redacted]") {
                i = after_scheme + "[redacted]".len();
                continue;
            }
            let (val_start, val_end, next_i) = scan_value_span(bytes, &lower, after_scheme);
            if val_end > val_start {
                out.push_str(&text[cursor..val_start]);
                out.push_str("[redacted]");
                cursor = val_end;
                i = next_i;
                continue;
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }

    out.push_str(&text[cursor..]);
    out
}

fn is_token_core_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'/')
}

/// Masks known prefixed keys of any length, JWTs (`eyJ...`), and opaque runs ≥40 chars.
/// Request ids are shorter than 40 characters and stay readable for support tickets.
fn looks_like_secret_run(run: &str) -> bool {
    if SECRET_PREFIXES
        .iter()
        .any(|prefix| run.starts_with(prefix) && run.len() > prefix.len())
    {
        return true;
    }
    if run.starts_with("eyJ") && (run.len() >= 20 || run.contains('.')) {
        return true;
    }
    run.len() >= 40
}

fn redact_token_runs(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut i = 0;

    while i < bytes.len() {
        if !is_token_core_byte(bytes[i]) {
            i += text[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        let start = i;
        while i < bytes.len() && is_token_core_byte(bytes[i]) {
            i += 1;
        }
        // Attach trailing base64 `=` padding only when it does not precede another token run.
        let pad_start = i;
        while i < bytes.len() && bytes[i] == b'=' {
            i += 1;
        }
        if i > pad_start && i < bytes.len() && is_token_core_byte(bytes[i]) {
            i = pad_start;
        }
        let run = &text[start..i];
        if let Some(rest) = run.strip_prefix("//") {
            // Preserve URL paths while still masking any secret-shaped path segment.
            let mut seg_out = String::with_capacity(run.len());
            seg_out.push_str("//");
            let mut changed = false;
            for (idx, segment) in rest.split('/').enumerate() {
                if idx > 0 {
                    seg_out.push('/');
                }
                if looks_like_secret_run(segment) {
                    seg_out.push_str("[redacted]");
                    changed = true;
                } else {
                    seg_out.push_str(segment);
                }
            }
            if changed {
                out.push_str(&text[cursor..start]);
                out.push_str(&seg_out);
                cursor = i;
            }
        } else if looks_like_secret_run(run) {
            out.push_str(&text[cursor..start]);
            out.push_str("[redacted]");
            cursor = i;
        }
    }

    out.push_str(&text[cursor..]);
    out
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
    fn redacted_messages_mask_all_secret_shapes_without_leaking() {
        let aiza_key = format!("AIza{}", "A".repeat(35));
        let gho_key = format!("gho_{}", "b".repeat(32));
        let ghp_key = format!("ghp_{}", "c".repeat(12));
        let jwt = format!(
            "eyJ{}.{}.{}",
            "a".repeat(18),
            "b".repeat(12),
            "c".repeat(12)
        );
        let long_opaque = "z".repeat(48);

        let cases: &[(&str, String, &[&str])] = &[
            (
                "compact json with multiple sensitive keys",
                r#"{"access_token":"at_live_1234","refresh_token":"rt_live_5678","error":"bad"}"#
                    .to_string(),
                &["at_live_1234", "rt_live_5678"],
            ),
            (
                "pretty json with spaces after colon",
                "{\n  \"access_token\": \"rt_pretty_99\",\n  \"refresh_token\": \"rt_pretty_88\"\n}"
                    .to_string(),
                &["rt_pretty_99", "rt_pretty_88"],
            ),
            (
                "header with space after colon",
                "api_key: short_k1".to_string(),
                &["short_k1"],
            ),
            (
                "spaced assignment with equals",
                "refresh_token = rt_short_123".to_string(),
                &["rt_short_123"],
            ),
            (
                "authorization basic scheme",
                "Authorization: Basic dXNlcjpwYXNz".to_string(),
                &["dXNlcjpwYXNz"],
            ),
            (
                "bare basic scheme",
                "rejected Basic c2VjcmV0OnBhc3M=".to_string(),
                &["c2VjcmV0OnBhc3M"],
            ),
            (
                "same-key shadowing in one word",
                "x_token=ok,token=shadow_secret_99".to_string(),
                &["shadow_secret_99"],
            ),
            (
                "short user_ prefixed key",
                "invalid key user_abc99 for account".to_string(),
                &["user_abc99"],
            ),
            (
                "short sk- prefixed key",
                "invalid key sk-test99 rejected".to_string(),
                &["sk-test99"],
            ),
            (
                "AIza prefixed key",
                format!("upstream rejected {aiza_key}"),
                &[aiza_key.as_str()],
            ),
            (
                "gho_ prefixed key",
                format!("github rejected {gho_key}"),
                &[gho_key.as_str()],
            ),
            (
                "ghp_ prefixed key",
                format!("github rejected {ghp_key}"),
                &[ghp_key.as_str()],
            ),
            (
                "jwt wrapped in parentheses",
                format!("bad proof ({jwt})"),
                &[jwt.as_str(), "aaaaaaaaaaaa"],
            ),
            (
                "jwt wrapped in angle brackets",
                format!("bad proof <{jwt}>"),
                &[jwt.as_str(), "bbbbbbbbbbbb"],
            ),
            (
                "long opaque run inside wrapper",
                format!("rejected ({long_opaque})"),
                &[long_opaque.as_str()],
            ),
            (
                "non-sensitive key holding prefixed secret",
                "bad foo=sk-inline42 in query".to_string(),
                &["sk-inline42"],
            ),
            (
                "quoted authorization basic in json",
                r#"{"authorization": "Basic YWRtaW46c2VjcmV0"}"#.to_string(),
                &["YWRtaW46c2VjcmV0"],
            ),
            (
                "secret segment inside url path",
                "POST https://api.example.com/v1/keys/user_path99/verify failed".to_string(),
                &["user_path99"],
            ),
        ];

        for (label, input, secrets) in cases {
            let redacted = redact_message(input, 300);
            assert!(
                redacted.contains("[redacted]"),
                "case `{label}` did not redact anything: {redacted}"
            );
            for secret in *secrets {
                assert!(
                    !redacted.contains(secret),
                    "case `{label}` leaked `{secret}` in: {redacted}"
                );
            }
        }

        // Normal long URLs without secret segments stay readable for diagnosis.
        let url = "POST https://api.example.com/api/workspace/inference/v1/messages failed";
        assert_eq!(redact_message(url, 300), url);
    }

    #[test]
    fn redacted_messages_are_capped_without_splitting_a_character() {
        let long = "café ".repeat(20);
        let capped = redact_message(&long, 20);
        assert_eq!(capped.chars().count(), 20);
        assert!(capped.ends_with('…'));
    }
}
