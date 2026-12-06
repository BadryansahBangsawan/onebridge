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
}
