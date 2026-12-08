//! Lane-wide circuit breaker (round 6 ban-risk pass).
//!
//! The first `TOS_VIOLATION` or `VALIDATION_REQUIRED` answer on any account pauses the whole
//! Antigravity lane: every later chat, catalog, quota, refresh and onboarding call is refused
//! locally, on every account, before anything reaches Google. Only the owner resumes the lane
//! (the binary's [`LaneSwitch`] reads that decision); nothing resets it on a timer.

use std::sync::{Arc, Mutex};

use ob_core::{AccountId, ChatError, Kind};

/// Why and when the lane was paused. Never carries a token or an appeal URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneTrip {
    pub account: AccountId,
    /// The upstream code that tripped the breaker (`TOS_VIOLATION…` or `VALIDATION_REQUIRED`).
    pub code: String,
    pub at_ms: i64,
}

/// Where the pause is kept and announced. The binary persists it (the lane switch in
/// Settings), alerts the owner, and reports the owner's explicit resume.
pub trait LaneSwitch: Send + Sync {
    /// The lane was just paused. Persist it and alert the owner. Called once per pause.
    fn paused(&self, trip: &LaneTrip);
    /// Whether the owner has turned the lane back on since the pause.
    fn resumed(&self) -> bool;
}

/// Shared by every call of the provider; one per process.
#[derive(Default)]
pub struct LaneBreaker {
    trip: Mutex<Option<LaneTrip>>,
    switch: Option<Arc<dyn LaneSwitch>>,
}

impl LaneBreaker {
    /// `initial` is a pause persisted before a restart that the owner has not resumed yet.
    pub fn new(switch: Option<Arc<dyn LaneSwitch>>, initial: Option<LaneTrip>) -> Self {
        Self {
            trip: Mutex::new(initial),
            switch,
        }
    }

    /// The active pause, if any.
    pub fn tripped(&self) -> Option<LaneTrip> {
        self.trip
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// `Ok` while the lane is open. A paused lane stays closed until the owner resumes it.
    pub fn check(&self) -> Result<(), ChatError> {
        let mut trip = self
            .trip
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(active) = trip.as_ref() else {
            return Ok(());
        };
        if self.switch.as_ref().is_some_and(|switch| switch.resumed()) {
            *trip = None;
            return Ok(());
        }
        Err(ChatError::new(
            Kind::Capacity,
            format!(
                "the Antigravity lane is paused after `{}`; only the owner can turn it back on",
                active.code
            ),
        )
        .with_code("lane_paused"))
    }

    /// Trips the breaker when `error` is a lane-wide ban signal. The first signal wins; later
    /// ones while paused are not announced again.
    pub fn observe(&self, account: &AccountId, error: &ChatError) {
        if !is_lane_stop(error) {
            return;
        }
        let trip = LaneTrip {
            account: account.clone(),
            code: error
                .code
                .clone()
                .unwrap_or_else(|| "TOS_VIOLATION".to_string()),
            at_ms: crate::credential::now_ms(),
        };
        {
            let mut current = self
                .trip
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if current.is_some() {
                return;
            }
            *current = Some(trip.clone());
        }
        if let Some(switch) = &self.switch {
            switch.paused(&trip);
        }
    }
}

/// `TOS_VIOLATION` (any `Kind::Banned`) or `VALIDATION_REQUIRED`.
pub fn is_lane_stop(error: &ChatError) -> bool {
    error.kind == Kind::Banned
        || error
            .code
            .as_deref()
            .is_some_and(|code| code.eq_ignore_ascii_case("VALIDATION_REQUIRED"))
}
