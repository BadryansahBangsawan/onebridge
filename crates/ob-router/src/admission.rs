//! Admission gates: RPM token bucket, concurrency slot with bounded queue wait, and
//! `min_interval` (PRD §5.9). Local rejections never touch account health.

use std::{sync::Arc, time::Duration};

use ob_core::Kind;
use tokio::{
    sync::OwnedSemaphorePermit,
    time::{Instant, sleep, timeout_at},
};

use crate::{config::ProviderPolicy, runtime::Runtime};

/// A request that holds an account's concurrency slot. Dropping it releases the slot.
pub(crate) struct Admission {
    pub runtime: Arc<Runtime>,
    /// Time spent waiting in the account's queue; zero when admitted without waiting.
    pub queued: Duration,
    _permit: OwnedSemaphorePermit,
}

impl Admission {
    /// Hand the slot to the stream the client reads; dropping that stream releases it.
    pub(crate) fn into_permit(self) -> OwnedSemaphorePermit {
        self._permit
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdmitError {
    /// Slot busy, queue full, or `min_interval` not elapsed.
    Busy { retry_after: Duration },
    /// RPM bucket empty. Waiting is not the concurrency queue's job.
    Rpm { retry_after: Duration },
}

impl AdmitError {
    pub(crate) fn retry_after(self) -> Duration {
        match self {
            Self::Busy { retry_after } | Self::Rpm { retry_after } => retry_after,
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Busy { .. } => "account_busy",
            Self::Rpm { .. } => "rpm_limit",
        }
    }

    pub(crate) fn kind(self) -> Kind {
        Kind::RateLimit
    }
}

/// One non-blocking attempt. Used for every ready account in strategy order; a provider with
/// concurrency 1 therefore lands on an idle account instead of queueing behind a busy one.
pub(crate) fn try_admit(
    runtime: &Arc<Runtime>,
    policy: &ProviderPolicy,
) -> Result<Admission, AdmitError> {
    let permit = match Arc::clone(&runtime.permits).try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            return Err(AdmitError::Busy {
                retry_after: Duration::from_secs(1),
            });
        }
    };
    match commit(runtime, policy, permit) {
        Ok(admission) => Ok(admission),
        Err((permit, error)) => {
            drop(permit);
            Err(error)
        }
    }
}

/// Wait for one account up to `deadline` for a slot and the minimum gap. `waiting` is capped
/// by `max_queue`, so a flood of requests cannot build an unbounded queue.
pub(crate) async fn queue_admit(
    runtime: &Arc<Runtime>,
    policy: &ProviderPolicy,
    deadline: Instant,
) -> Result<Admission, AdmitError> {
    let started = Instant::now();
    {
        let mut state = runtime.lock_state();
        if state.waiting >= policy.max_queue {
            return Err(AdmitError::Busy {
                retry_after: Duration::from_secs(1),
            });
        }
        state.waiting += 1;
    }
    let _waiting = WaitingGuard {
        runtime: Arc::clone(runtime),
    };

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(AdmitError::Busy {
                retry_after: Duration::from_secs(1),
            });
        }
        let remaining = deadline.saturating_duration_since(now);
        let interval_left = {
            let state = runtime.lock_state();
            state.last_admit.map_or(Duration::ZERO, |last| {
                policy.min_interval.saturating_sub(now.duration_since(last))
            })
        };
        if interval_left > Duration::ZERO {
            // Sleep before competing for a slot: an account is not busier for being early.
            sleep(interval_left.min(remaining)).await;
            continue;
        }
        let acquired =
            match timeout_at(deadline, Arc::clone(&runtime.permits).acquire_owned()).await {
                Err(_) => {
                    return Err(AdmitError::Busy {
                        retry_after: Duration::from_secs(1),
                    });
                }
                Ok(Ok(permit)) => permit,
                Ok(Err(_closed)) => {
                    // The semaphore is never closed; treat an impossible close as busy.
                    return Err(AdmitError::Busy {
                        retry_after: Duration::from_secs(1),
                    });
                }
            };
        match commit(runtime, policy, acquired) {
            Ok(mut admission) => {
                admission.queued = started.elapsed();
                return Ok(admission);
            }
            // Lost the min_interval race to a request that was just admitted: wait again.
            Err((permit, AdmitError::Busy { .. })) => {
                drop(permit);
                continue;
            }
            Err((permit, error)) => {
                drop(permit);
                return Err(error);
            }
        }
    }
}

/// Check the slot-adjacent gates and start the request. `min_interval` and the RPM token are
/// checked under the account lock so two concurrent admissions cannot both pass.
fn commit(
    runtime: &Arc<Runtime>,
    policy: &ProviderPolicy,
    permit: OwnedSemaphorePermit,
) -> Result<Admission, (OwnedSemaphorePermit, AdmitError)> {
    let now = Instant::now();
    let mut state = runtime.lock_state();
    if let Some(last) = state.last_admit {
        let elapsed = now.duration_since(last);
        if elapsed < policy.min_interval {
            return Err((
                permit,
                AdmitError::Busy {
                    retry_after: policy.min_interval - elapsed,
                },
            ));
        }
    }
    // RPM 0 is "no limit": a zero-capacity bucket would never refill.
    if let Some(rpm) = policy.rpm.filter(|rpm| *rpm > 0) {
        let capacity = f64::from(rpm);
        let elapsed = now.duration_since(state.tokens_at).as_secs_f64();
        state.tokens = (state.tokens + elapsed * (capacity / 60.0)).min(capacity);
        state.tokens_at = now;
        if state.tokens < 1.0 {
            let seconds = (1.0 - state.tokens) / (capacity / 60.0);
            return Err((
                permit,
                AdmitError::Rpm {
                    retry_after: Duration::from_secs_f64(seconds.max(0.001)),
                },
            ));
        }
        state.tokens -= 1.0;
    }
    state.last_admit = Some(now);
    Ok(Admission {
        runtime: Arc::clone(runtime),
        queued: Duration::ZERO,
        _permit: permit,
    })
}

struct WaitingGuard {
    runtime: Arc<Runtime>,
}

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        let mut state = self.runtime.lock_state();
        state.waiting = state.waiting.saturating_sub(1);
    }
}
