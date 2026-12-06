//! Upstream status and RPC codes, classified for the router (PRD §5.5).
//!
//! Borrowed from gsb `classifyRPCErrorCode` and `classifyUpstreamAuthOrBan`: the numeric code
//! is kept in `ChatError::code` so the dashboard can show what Google actually said.

use ob_core::{ChatError, Kind};
use serde_json::Value;

/// Google's `StreamGenerate` / batchexecute error codes (`parser.go:1261`).
pub fn classify_rpc_code(code: i64, snippet: &str) -> ChatError {
    let message = if snippet.is_empty() {
        format!("upstream error code {code}")
    } else {
        format!("upstream error code {code}: {snippet}")
    };
    match code {
        // Temporary access restriction: another attempt later usually works.
        1014 => ChatError::new(Kind::Upstream, message)
            .with_code("upstream_degraded")
            .with_status(503),
        // Session unauthenticated or cookies expired: the account needs a fresh login.
        1016 => ChatError::new(Kind::Auth, message)
            .with_code("upstream_auth_error")
            .with_status(401),
        1037 | 1060 => ChatError::new(Kind::RateLimit, message)
            .with_code("rate_limit_error")
            .with_status(429),
        // Gemini Web failed the turn upstream; plenty of quota can remain.
        1185 => ChatError::new(Kind::Upstream, message)
            .with_code("upstream_degraded")
            .with_status(502),
        // Random model failure, gone on the next attempt.
        1013 => ChatError::new(Kind::Upstream, message)
            .with_code("upstream_transient")
            .with_status(503),
        1050 | 1052 => ChatError::new(Kind::BadRequest, message)
            .with_code("model_invalid")
            .with_status(400),
        400 => ChatError::new(Kind::BadRequest, message)
            .with_code("upstream_rpc_400")
            .with_status(400),
        401 | 403 => ChatError::new(Kind::Auth, message)
            .with_code("upstream_auth_error")
            .with_status(code as u16),
        _ => ChatError::new(Kind::Upstream, message)
            .with_code("upstream_error")
            .with_status(502),
    }
}

/// An HTTP status from /app, StreamGenerate or batchexecute. An explicit `TOS_VIOLATION` is
/// the only signal that quarantines an account; a plain 403 is an expired session.
pub fn classify_http_status(status: u16, body: &str) -> ChatError {
    let body_lower = body.to_ascii_lowercase();
    if body_lower.contains("tos_violation") {
        return ChatError::new(
            Kind::Banned,
            format!("gemini rejected the account with TOS_VIOLATION (HTTP {status})"),
        )
        .with_code("upstream_account_banned")
        .with_status(status);
    }
    let snippet = snippet(body);
    match status {
        401 | 403 => ChatError::new(
            Kind::Auth,
            format!("gemini session was rejected (HTTP {status})"),
        )
        .with_code("upstream_auth_error")
        .with_status(status),
        429 => ChatError::new(
            Kind::RateLimit,
            format!("gemini rate limited the request (HTTP {status})"),
        )
        .with_code("rate_limit_error")
        .with_status(status),
        400 => ChatError::new(
            Kind::BadRequest,
            format!("gemini rejected the request: {snippet}"),
        )
        .with_code("upstream_rpc_400")
        .with_status(status),
        500..=599 => ChatError::new(
            Kind::Upstream,
            format!("gemini upstream failed (HTTP {status})"),
        )
        .with_code("upstream_error")
        .with_status(status),
        _ => ChatError::new(
            Kind::Upstream,
            format!("gemini returned HTTP {status}: {snippet}"),
        )
        .with_code("upstream_http_error")
        .with_status(status),
    }
}

/// The numeric status field of an `otAQ7b` payload (`p[14]`). `0` and `1000` mean authorized.
pub fn account_status_code(payload: &Value) -> i64 {
    payload
        .as_array()
        .and_then(|array| array.get(14))
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// Classifies an account-level verdict from `otAQ7b`. Every recognized non-1014/1016 code is
/// a permanent verdict, matching gsb's `accountStatusCodes` table.
pub fn classify_account_status(code: i64) -> Option<ChatError> {
    if code == 0 || code == 1000 {
        return None;
    }
    match code {
        1014 => Some(
            ChatError::new(
                Kind::Upstream,
                "gemini temporarily restricted this account (code 1014); retrying later usually succeeds",
            )
            .with_code("upstream_degraded")
            .with_status(503),
        ),
        1016 => Some(
            ChatError::new(
                Kind::Auth,
                "gemini session is unauthenticated or the saved cookies expired (code 1016)",
            )
            .with_code("upstream_auth_error")
            .with_status(401),
        ),
        _ => Some(
            ChatError::new(
                Kind::Banned,
                format!("gemini rejected this account (code {code})"),
            )
            .with_code("upstream_account_banned")
            .with_status(403),
        ),
    }
}

fn snippet(body: &str) -> String {
    let trimmed = body.trim();
    let mut out: String = trimmed.chars().take(200).collect();
    if trimmed.chars().count() > 200 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn rpc_codes_map_to_router_kinds_and_keep_the_code_in_the_message() {
        let cases = [
            (1014, Kind::Upstream, "upstream_degraded", 503),
            (1016, Kind::Auth, "upstream_auth_error", 401),
            (1037, Kind::RateLimit, "rate_limit_error", 429),
            (1060, Kind::RateLimit, "rate_limit_error", 429),
            (1185, Kind::Upstream, "upstream_degraded", 502),
            (1013, Kind::Upstream, "upstream_transient", 503),
            (1050, Kind::BadRequest, "model_invalid", 400),
            (400, Kind::BadRequest, "upstream_rpc_400", 400),
            (401, Kind::Auth, "upstream_auth_error", 401),
            (777, Kind::Upstream, "upstream_error", 502),
        ];
        for (code, kind, envelope, status) in cases {
            let error = classify_rpc_code(code, "");
            assert_eq!(error.kind, kind, "code {code}");
            assert_eq!(error.code.as_deref(), Some(envelope), "code {code}");
            assert_eq!(error.upstream_status, Some(status), "code {code}");
            assert!(error.message.contains(&code.to_string()));
        }
    }

    #[test]
    fn tos_violation_quarantines_and_plain_403_is_auth() {
        assert_eq!(
            classify_http_status(403, "{\"error\":\"TOS_VIOLATION\"}").kind,
            Kind::Banned
        );
        assert_eq!(classify_http_status(403, "forbidden").kind, Kind::Auth);
        assert_eq!(classify_http_status(429, "").kind, Kind::RateLimit);
        assert_eq!(classify_http_status(502, "").kind, Kind::Upstream);
    }

    #[test]
    fn account_status_keeps_permanent_verdicts_apart_from_retries() {
        assert!(classify_account_status(1000).is_none());
        assert_eq!(classify_account_status(1014).unwrap().kind, Kind::Upstream);
        assert_eq!(classify_account_status(1016).unwrap().kind, Kind::Auth);
        assert_eq!(classify_account_status(1021).unwrap().kind, Kind::Banned);
    }
}
