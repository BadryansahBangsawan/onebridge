//! Failover policy shared by the router and the dashboard (dashboard v3 contract A1, A3).
//!
//! Two different questions, two different lists:
//! - a combo step-over decision ([`ErrorClass::STEPS`]) is per combo;
//! - a failover-to-another-account decision is global ([`FailoverPolicy::failover_on`]).

use ob_core::{ChatError, Kind};

/// The contract's error classes, in the order the API lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    Quota,
    RateLimit,
    Capacity,
    ServerError,
    Auth,
}

impl ErrorClass {
    /// The four classes a combo can step over. `Auth` is deliberately absent: a rejected
    /// credential is a per-account fact, not a reason to leave the combo's step.
    pub const STEPS: [ErrorClass; 4] = [
        ErrorClass::Quota,
        ErrorClass::RateLimit,
        ErrorClass::Capacity,
        ErrorClass::ServerError,
    ];

    /// The five classes the global failover policy may name.
    pub const ALL: [ErrorClass; 5] = [
        ErrorClass::Quota,
        ErrorClass::RateLimit,
        ErrorClass::Capacity,
        ErrorClass::ServerError,
        ErrorClass::Auth,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorClass::Quota => "quota",
            ErrorClass::RateLimit => "rate_limit",
            ErrorClass::Capacity => "capacity",
            ErrorClass::ServerError => "server_error",
            ErrorClass::Auth => "auth",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|class| class.as_str() == value)
    }

    /// Whether a combo's step-over list governs this class.
    pub const fn is_step_over(self) -> bool {
        !matches!(self, ErrorClass::Auth)
    }
}

/// The class of an error as the dashboard API names it. `None` when the error is not a
/// routing class (bad request, unsupported input).
pub fn class_of(error: &ChatError) -> Option<ErrorClass> {
    match error.kind {
        Kind::Quota => Some(ErrorClass::Quota),
        Kind::RateLimit => Some(ErrorClass::RateLimit),
        Kind::Capacity => Some(ErrorClass::Capacity),
        Kind::Upstream => Some(ErrorClass::ServerError),
        Kind::Auth | Kind::Banned => Some(ErrorClass::Auth),
        // A conversation refusal (FreePi `conversation_foreign`) is not a class the owner can
        // switch off: it always moves to the next account (round 5, `docs/behavior/router.md`).
        Kind::BadRequest | Kind::Unsupported | Kind::Conversation => None,
    }
}

/// The global failover policy (dashboard v3 contract A3). It only narrows today's behaviour:
/// a class the router would not retry on another account anyway (`Capacity`, `BadRequest`)
/// stays non-retryable even when listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailoverPolicy {
    /// Total attempts per request, first account included.
    pub max_attempts: usize,
    /// Classes that may move to another account for the same model.
    pub failover_on: Vec<ErrorClass>,
}

impl FailoverPolicy {
    /// Today's defaults: the configured attempt budget, every class listed.
    pub fn new(max_attempts: usize, failover_on: Vec<ErrorClass>) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            failover_on,
        }
    }

    /// May the router try another account for `error`? Eligibility is today's rule
    /// (`ChatError::fails_over_account`) narrowed by the owner's class list.
    pub fn allows(&self, error: &ChatError) -> bool {
        error.fails_over_account()
            && class_of(error).is_none_or(|class| self.failover_on.contains(&class))
    }
}

impl Default for FailoverPolicy {
    fn default() -> Self {
        Self::new(1, ErrorClass::ALL.to_vec())
    }
}
