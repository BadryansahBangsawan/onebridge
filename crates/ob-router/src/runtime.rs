//! Per-account in-memory state: status, quota, cooldowns, RPM tokens and TTFT EWMA.
//!
//! One small mutex per account, never one around the account list: a request locks the few
//! accounts it looks at, for microseconds, and never waits on disk (PRD §5.1, §5.9).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ob_core::{Account, AccountStatus, ChatError, Kind, Quota};
use tokio::{sync::Semaphore, time::Instant};

use crate::forecast::{self, Sample};

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        // A panic elsewhere while holding this lock must not take the router down.
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[derive(Clone, Debug)]
pub(crate) struct Cooldown {
    pub until: Instant,
    /// Ladder index already consumed; the next failure moves one step down.
    pub step: usize,
    /// False for a fixed pause that did not consume a ladder step: the next ladder failure
    /// uses `step` itself instead of the one after it.
    pub consumed: bool,
    /// Upstream error code that opened the cooldown, for the dashboard.
    pub reason: Option<String>,
    /// FreePi `daily_cap`: only paid models stop; `free_unlimited` models keep running
    /// (PRD §5.6.1).
    pub bypass_free_unlimited: bool,
}

/// How a failed attempt cools its account+model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cooling {
    /// No cooldown (the upstream was slow or silent); `last_fail` is still recorded.
    None,
    /// The next step of the cooldown ladder (or the upstream's `retry_after`).
    Ladder,
    /// A fixed pause that leaves the ladder step where it was.
    Fixed(Duration),
}

/// The ladder index the next failure uses. An entry whose cooldown ended more than its own
/// step length ago is history: the ladder starts over. Only a success cleared it before, so
/// one failure a day still climbed to the 24 h step.
fn next_step(previous: Option<&Cooldown>, ladder: &[Duration], now: Instant) -> usize {
    let Some(previous) = previous else {
        return 0;
    };
    let length = ladder
        .get(previous.step.min(ladder.len().saturating_sub(1)))
        .copied()
        .unwrap_or(Duration::from_secs(60));
    if previous.until + length <= now {
        0
    } else if previous.consumed {
        previous.step + 1
    } else {
        previous.step
    }
}

/// Upstream codes whose cooldown covers the whole account, not just the requested model.
const HOURLY_ACCOUNT_CODES: &[&str] = &["hourly_ceiling", "rolling_cap"];
/// Daily caps: the account is out of paid quota until reset, but free models still run.
const DAILY_ACCOUNT_CODES: &[&str] = &[
    "daily_cap",
    "creditlimitexceeded",
    "insufficient_quota",
    "billing_error",
    "budgetlimiterror",
    "gousagelimiterror",
];

pub(crate) struct State {
    pub account: Arc<Account>,
    pub status: AccountStatus,
    pub quota: Quota,
    /// Burn-rate readings per bucket, for the smooth-drain forecast (PRD §5.16).
    pub quota_samples: HashMap<String, Vec<Sample>>,
    pub cooldowns: HashMap<String, Cooldown>,
    /// Cooldown that covers every model of the account.
    pub account_cooldown: Option<Cooldown>,
    pub tokens: f64,
    pub tokens_at: Instant,
    pub last_admit: Option<Instant>,
    pub last_used: Option<Instant>,
    pub last_fail: Option<Instant>,
    /// Requests waiting for a concurrency slot; capped by `ProviderPolicy::max_queue`.
    pub waiting: usize,
    /// Slots the semaphore is sized for (`ProviderPolicy::concurrency`).
    pub concurrency: usize,
    /// Position in the account snapshot, used by fill-first and rotate.
    pub order: usize,
    /// Time-decayed EWMA of this account's time to first token (PRD §5.9.1).
    pub ttft: Option<TtftEwma>,
    /// Counted failed attempts since the last success, and when the newest one happened.
    /// Health only; selection never reads it.
    pub fail_streak: u32,
    pub fail_streak_at: Option<Instant>,
    /// Models this account refused as missing from its own catalog (`model_not_found` with
    /// `Kind::Conversation`), until when. Selection skips the account for them.
    pub misses: HashMap<String, Instant>,
}

/// Time constant of the TTFT EWMA: a sample an hour old weighs `e^-1` of a fresh one.
const TTFT_TAU_SECS: f64 = 3600.0;

/// Smooth drain (PRD §5.16): demote an account whose bucket is forecast to hit zero within
/// this horizon, so new requests leave before the hard limit.
const DRAIN_HORIZON: Duration = Duration::from_secs(15 * 60);
/// Forecast readings older than one hour no longer describe the current burn rate.
const SAMPLE_WINDOW: Duration = Duration::from_secs(60 * 60);
/// Hard cap per bucket; one reading a minute needs 60, the rest is headroom.
const MAX_SAMPLES: usize = 256;

/// Failed attempts in a row after which the account counts as failing for provider health.
const FAILING_STREAK: u32 = 3;
/// The streak stops counting once its newest failure is this old.
const FAILING_WINDOW: Duration = Duration::from_secs(15 * 60);

/// How long a per-account catalog miss keeps the account out of selection for that model.
/// The account may gain the model later (tier change, catalog rollout), so it is retried.
const MODEL_MISS_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// Upstream code of a per-account catalog miss.
const MODEL_NOT_FOUND: &str = "model_not_found";

#[derive(Clone, Copy, Debug)]
pub(crate) struct TtftEwma {
    mean_secs: f64,
    at: Instant,
}

pub(crate) struct Runtime {
    pub(crate) provider: String,
    pub(crate) permits: Arc<Semaphore>,
    state: Mutex<State>,
}

/// What the selection pass needs, read in one lock per account.
#[derive(Clone, Debug)]
pub(crate) struct View {
    pub order: usize,
    pub priority: i32,
    pub status: AccountStatus,
    pub last_used: Option<Instant>,
    pub cooldown_until: Option<Instant>,
    pub quota_reset_ms: Option<i64>,
    /// Lowest remaining fraction of the buckets that cover this model; `None` when nothing is
    /// known. Sticky routing switches at `ProviderPolicy::reserve`.
    pub quota_remaining: Option<f64>,
    /// Forecast instant a bucket covering this model reaches zero before its reset, when that
    /// is within 15 minutes (PRD §5.16 smooth drain); `None` when not draining.
    pub drain_eta: Option<Instant>,
    pub last_fail: Option<Instant>,
    /// A permit is free and `min_interval` has elapsed: the account can start a request now.
    pub startable: bool,
    /// Lowest 1 h time-to-first-token EWMA; `None` until the account commits an answer.
    pub ttft_ewma: Option<Duration>,
    /// The account refused this model as missing from its catalog within the last 6 h.
    pub misses_model: bool,
}

impl Runtime {
    pub(crate) fn new(account: Account, concurrency: usize, order: usize, now: Instant) -> Self {
        // Infinity means "full": the first refill clamps to the configured RPM capacity.
        let tokens = f64::INFINITY;
        Self {
            provider: account.provider.clone(),
            permits: Arc::new(Semaphore::new(concurrency.max(1))),
            state: Mutex::new(State {
                status: account.status,
                account: Arc::new(account),
                quota: Quota::default(),
                quota_samples: HashMap::new(),
                cooldowns: HashMap::new(),
                account_cooldown: None,
                tokens,
                tokens_at: now,
                last_admit: None,
                last_used: None,
                last_fail: None,
                waiting: 0,
                concurrency: concurrency.max(1),
                order,
                ttft: None,
                fail_streak: 0,
                fail_streak_at: None,
                misses: HashMap::new(),
            }),
        }
    }

    pub(crate) fn account(&self) -> Arc<Account> {
        Arc::clone(&lock(&self.state).account)
    }

    pub(crate) fn order(&self) -> usize {
        lock(&self.state).order
    }

    /// The store is the source of truth for identity fields and status; runtime gates
    /// (cooldowns, quota, tokens) survive an account refresh.
    pub(crate) fn update(&self, account: &Account) {
        let mut state = lock(&self.state);
        state.account = Arc::new(account.clone());
        state.status = account.status;
    }

    pub(crate) fn set_order(&self, order: usize) {
        lock(&self.state).order = order;
    }

    /// Resize the concurrency semaphore in place, so requests running on the old size keep
    /// their permits counted. Shrinking forgets free slots at once and takes the rest back as
    /// running requests release them (needs a Tokio runtime; without one the extra slots stay
    /// until the next resize).
    pub(crate) fn resize(&self, concurrency: usize) {
        let concurrency = concurrency.max(1);
        let current = {
            let mut state = lock(&self.state);
            std::mem::replace(&mut state.concurrency, concurrency)
        };
        if concurrency > current {
            self.permits.add_permits(concurrency - current);
            return;
        }
        let excess = current - concurrency;
        let owed = excess - self.permits.forget_permits(excess);
        if owed == 0 {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let permits = Arc::clone(&self.permits);
        handle.spawn(async move {
            if let Ok(permit) = permits.acquire_many_owned(owed as u32).await {
                permit.forget();
            }
        });
    }

    pub(crate) fn set_quota(&self, quota: Quota) {
        let now = Instant::now();
        let mut state = lock(&self.state);
        for bucket in &quota.buckets {
            let samples = state
                .quota_samples
                .entry(bucket.bucket.clone())
                .or_default();
            samples.push(Sample {
                at: now,
                remaining: bucket.remaining,
            });
            // One reading per minute per bucket fills the forecast window; the hard cap keeps
            // a misbehaving pusher from growing memory without bound.
            samples.retain(|sample| now.duration_since(sample.at) <= SAMPLE_WINDOW);
            let excess = samples.len().saturating_sub(MAX_SAMPLES);
            if excess > 0 {
                samples.drain(..excess);
            }
        }
        state.quota = quota;
    }

    /// Milliseconds until the bucket holds one token, or `None` when it can serve now.
    /// Read-only: the token is spent only by an admitted request. RPM 0 is "no limit".
    pub(crate) fn rpm_retry_after(&self, rpm: u32, now: Instant) -> Option<Duration> {
        if rpm == 0 {
            return None;
        }
        let state = lock(&self.state);
        let capacity = f64::from(rpm);
        let elapsed = now.duration_since(state.tokens_at).as_secs_f64();
        let tokens = (state.tokens + elapsed * (capacity / 60.0)).min(capacity);
        if tokens >= 1.0 {
            None
        } else {
            Some(Duration::from_secs_f64(
                ((1.0 - tokens) / (capacity / 60.0)).max(0.001),
            ))
        }
    }

    pub(crate) fn lock_state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    pub(crate) fn view(
        &self,
        model: &str,
        free_unlimited: bool,
        min_interval: Duration,
        now: Instant,
    ) -> View {
        let state = lock(&self.state);
        let model_until = state
            .cooldowns
            .get(model)
            .map(|c| c.until)
            .filter(|until| *until > now);
        let account_until = state
            .account_cooldown
            .as_ref()
            .filter(|cooldown| cooldown.until > now)
            .filter(|cooldown| !(free_unlimited && cooldown.bypass_free_unlimited))
            .map(|cooldown| cooldown.until);
        let cooldown_until = match (model_until, account_until) {
            (Some(model), Some(account)) => Some(model.max(account)),
            (model, account) => model.or(account),
        };
        let startable = self.permits.available_permits() > 0
            && state
                .last_admit
                .is_none_or(|last| now.duration_since(last) >= min_interval);
        View {
            order: state.order,
            priority: state.account.priority,
            status: state.status,
            last_used: state.last_used,
            cooldown_until,
            quota_reset_ms: quota_block(&state.quota, model, free_unlimited, now_ms()),
            quota_remaining: quota_remaining(&state.quota, model, free_unlimited, now_ms()),
            drain_eta: drain_eta(&state, model, free_unlimited, now_ms(), now),
            last_fail: state.last_fail,
            startable,
            ttft_ewma: state
                .ttft
                .map(|ttft| Duration::from_secs_f64(ttft.mean_secs)),
            misses_model: state.misses.get(model).is_some_and(|until| *until > now),
        }
    }

    /// Fold one commit-point time-to-first-token into the account's EWMA (PRD §5.9.1).
    /// Decay is per elapsed time, so a burst of samples does not outweigh an hour of silence.
    pub(crate) fn record_ttft(&self, sample: Duration, now: Instant) {
        let value = sample.as_secs_f64();
        let mut state = lock(&self.state);
        state.ttft = Some(match state.ttft {
            None => TtftEwma {
                mean_secs: value,
                at: now,
            },
            Some(previous) => {
                let dt = now.duration_since(previous.at).as_secs_f64();
                let decay = (-dt / TTFT_TAU_SECS).exp();
                TtftEwma {
                    mean_secs: previous.mean_secs * decay + value * (1.0 - decay),
                    at: now,
                }
            }
        });
    }

    /// Record one failed attempt. Returns the cooldown snapshot for stall rollback and the
    /// status change that must be emitted and persisted. `cooling` is [`Cooling::None`] for a
    /// failure that says nothing about the account (an empty stream): the attempt is still
    /// remembered in `last_fail`, but the model is not parked for the ladder.
    pub(crate) fn apply_failure(
        self: &Arc<Self>,
        model: &str,
        err: &ChatError,
        ladder: &[Duration],
        rate_limit_max: Duration,
        cooling: Cooling,
        now: Instant,
    ) -> (Option<FailureSnapshot>, Option<StatusChange>) {
        let mut state = lock(&self.state);
        // A conversation refusal says nothing about this account's health: it must not
        // demote the account in fill-first, touch a cooldown or change its status. A model
        // missing from this account's own catalog is remembered, so the next request for it
        // goes to an account that has it (live Gemini: one account refused a model 32 times).
        if err.kind == Kind::Conversation {
            if err
                .code
                .as_deref()
                .is_some_and(|code| code.eq_ignore_ascii_case(MODEL_NOT_FOUND))
            {
                state.misses.retain(|_, until| *until > now);
                state.misses.insert(model.to_string(), now + MODEL_MISS_TTL);
            }
            return (None, None);
        }
        let previous_fail = state.last_fail;
        state.last_fail = Some(now);
        let change = match err.kind {
            Kind::Auth => transition(&mut state.status, AccountStatus::Expired),
            Kind::Banned => transition(&mut state.status, AccountStatus::Quarantined),
            _ => None,
        };
        let snapshot = if matches!(err.kind, Kind::Quota | Kind::RateLimit | Kind::Upstream) {
            let previous = state.cooldowns.get(model).cloned();
            if let Cooling::Fixed(pause) = cooling {
                // Keep the step (and whether it was consumed) for the next ladder failure.
                let (step, consumed) = previous
                    .as_ref()
                    .filter(|_| next_step(previous.as_ref(), ladder, now) != 0)
                    .map_or((0, false), |c| (c.step, c.consumed));
                let until = previous
                    .as_ref()
                    .map_or(now + pause, |c| c.until.max(now + pause));
                state.cooldowns.insert(
                    model.to_string(),
                    Cooldown {
                        until,
                        step,
                        consumed,
                        reason: err.code.clone(),
                        bypass_free_unlimited: false,
                    },
                );
            }
            if cooling == Cooling::Ladder {
                let step = next_step(previous.as_ref(), ladder, now);
                let ladder_step = ladder
                    .get(step.min(ladder.len().saturating_sub(1)))
                    .copied()
                    .unwrap_or(Duration::from_secs(60));
                let mut duration = err.retry_after.unwrap_or(ladder_step);
                if err.kind == Kind::RateLimit {
                    duration = duration.min(rate_limit_max);
                }
                // The step is stored even when the cooldown is short: the ladder is per
                // account+model and only a successful answer resets it.
                state.cooldowns.insert(
                    model.to_string(),
                    Cooldown {
                        until: now + duration,
                        step,
                        consumed: true,
                        reason: err.code.clone(),
                        bypass_free_unlimited: false,
                    },
                );
                // FreePi hourly caps cover every model of the account; a daily cap covers
                // paid models only (PRD §5.6.1). Other providers' quota codes stay per
                // account+model. Both keep the model cooldown above as well, so the
                // account-limit ladder still advances on each failure.
                let code = err
                    .code
                    .as_deref()
                    .filter(|_| self.provider == crate::router::FREEPI)
                    .map(str::to_ascii_lowercase);
                let account_scope = code.as_deref().and_then(|code| {
                    if HOURLY_ACCOUNT_CODES.contains(&code) {
                        Some(false)
                    } else if DAILY_ACCOUNT_CODES.contains(&code) {
                        Some(true)
                    } else {
                        None
                    }
                });
                if let Some(bypass_free_unlimited) = account_scope {
                    state.account_cooldown = Some(Cooldown {
                        until: now + duration,
                        step,
                        consumed: true,
                        reason: err.code.clone(),
                        bypass_free_unlimited,
                    });
                }
            }
            // Even a failure that does not cool keeps its `last_fail`, and the snapshot lets
            // the stall tracker undo that when the whole conversation is at fault. It also
            // remembers whether a cooldown was installed, so the rollback never removes or
            // overwrites a cooldown another request installed afterwards.
            Some(FailureSnapshot {
                runtime: Arc::clone(self),
                model: model.to_string(),
                previous,
                previous_fail,
                cooled: cooling != Cooling::None,
            })
        } else {
            None
        };
        (snapshot, change)
    }

    /// Whether this account served a request inside the window (the ad job's 30 min rule).
    pub(crate) fn used_within(&self, window: Duration) -> bool {
        let state = lock(&self.state);
        state.last_used.is_some_and(|at| at.elapsed() <= window)
    }

    /// Whether a cooldown that covers every model of this account is active now. Per-model
    /// cooldowns do not count; one cooling model leaves the account usable. A paid-only
    /// daily cap does not count either: `free_unlimited` models keep running on the account.
    pub(crate) fn account_cooldown_active(&self, now: Instant) -> bool {
        let state = lock(&self.state);
        state
            .account_cooldown
            .as_ref()
            .is_some_and(|cooldown| !cooldown.bypass_free_unlimited && cooldown.until > now)
    }

    /// The live status. `apply_failure` transitions `state.status`; the snapshot in
    /// `account()` still says Active until the account list is reloaded.
    pub(crate) fn status(&self) -> AccountStatus {
        lock(&self.state).status
    }

    /// The active cooldown that clears last, so account JSON can show when the account is
    /// fully out of cooldown and which model holds it. `None` when nothing is cooling.
    pub(crate) fn cooldown_snapshot(&self, now: Instant) -> Option<crate::AccountCooldown> {
        let state = lock(&self.state);
        let (model, latest) = state
            .cooldowns
            .iter()
            .map(|(model, cooldown)| (Some(model), cooldown))
            .chain(
                state
                    .account_cooldown
                    .iter()
                    .map(|cooldown| (None, cooldown)),
            )
            .filter(|(_, cooldown)| cooldown.until > now)
            .max_by(|a, b| a.1.until.cmp(&b.1.until))?;
        Some(crate::AccountCooldown {
            until_ms: now_ms() + latest.until.duration_since(now).as_millis() as i64,
            reason: latest.reason.clone(),
            model: model.cloned(),
        })
    }

    /// Whether the account's recent attempts all failed (see [`FAILING_STREAK`]).
    pub(crate) fn failing(&self, now: Instant) -> bool {
        is_failing(&lock(&self.state), now)
    }

    /// Count one failed attempt toward the failing streak. Client errors and conversation
    /// refusals say nothing about the account and are ignored. Returns true when this
    /// attempt made the account failing.
    pub(crate) fn note_failure(&self, kind: Kind, now: Instant) -> bool {
        if matches!(
            kind,
            Kind::BadRequest | Kind::Unsupported | Kind::Conversation
        ) {
            return false;
        }
        let mut state = lock(&self.state);
        let before = is_failing(&state, now);
        // An expired streak starts over: only failures inside the window count together.
        if !state
            .fail_streak_at
            .is_some_and(|at| now.duration_since(at) < FAILING_WINDOW)
        {
            state.fail_streak = 0;
        }
        state.fail_streak = state.fail_streak.saturating_add(1);
        state.fail_streak_at = Some(now);
        !before && is_failing(&state, now)
    }

    /// The answer committed: this account serves the model again. Returns true when the
    /// account was failing until now.
    pub(crate) fn mark_served(&self, model: &str, now: Instant) -> bool {
        let mut state = lock(&self.state);
        let was_failing = is_failing(&state, now);
        state.fail_streak = 0;
        state.fail_streak_at = None;
        state.last_used = Some(now);
        state.cooldowns.remove(model);
        state.misses.remove(model);
        // A success ends the fill-first demotion window too; otherwise a healthy primary
        // keeps losing to idle siblings until the old failure ages out.
        state.last_fail = None;
        was_failing
    }
}

fn is_failing(state: &State, now: Instant) -> bool {
    state.fail_streak >= FAILING_STREAK
        && state
            .fail_streak_at
            .is_some_and(|at| now.duration_since(at) < FAILING_WINDOW)
}

pub(crate) struct FailureSnapshot {
    runtime: Arc<Runtime>,
    model: String,
    previous: Option<Cooldown>,
    previous_fail: Option<Instant>,
    /// Whether the failed attempt installed a cooldown of its own.
    cooled: bool,
}

impl FailureSnapshot {
    /// Undo the cooldown this failed attempt recorded (stall tracker).
    pub(crate) fn rollback(&self) {
        let mut state = lock(&self.runtime.state);
        state.last_fail = self.previous_fail;
        if !self.cooled {
            // An empty stream does not cool, and the account may have been cooled by another
            // request since: leave that cooldown alone.
            return;
        }
        match &self.previous {
            Some(cooldown) => {
                state.cooldowns.insert(self.model.clone(), cooldown.clone());
            }
            None => {
                state.cooldowns.remove(&self.model);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StatusChange {
    pub from: AccountStatus,
    pub to: AccountStatus,
}

fn transition(current: &mut AccountStatus, to: AccountStatus) -> Option<StatusChange> {
    if *current == to {
        return None;
    }
    let from = *current;
    *current = to;
    Some(StatusChange { from, to })
}

/// Lowest remaining fraction across the buckets that cover this model (same coverage rules as
/// [`quota_block`]).
fn quota_remaining(quota: &Quota, model: &str, free_unlimited: bool, now_ms: i64) -> Option<f64> {
    let model_bucket = format!("sub:{model}");
    let mut lowest: Option<f64> = None;
    for bucket in &quota.buckets {
        if bucket.reset_at_ms.is_some_and(|reset| reset <= now_ms) {
            continue;
        }
        let covers_model = bucket.bucket == model_bucket;
        let covers_account = !bucket.bucket.starts_with("sub:") && !free_unlimited;
        if !covers_model && !covers_account {
            continue;
        }
        lowest = Some(lowest.map_or(bucket.remaining, |value| value.min(bucket.remaining)));
    }
    lowest
}

/// Why the account cannot serve this model right now, as the upstream reset time when known.
/// `None` means it can.
fn quota_block(quota: &Quota, model: &str, free_unlimited: bool, now_ms: i64) -> Option<i64> {
    let model_bucket = format!("sub:{model}");
    for bucket in &quota.buckets {
        if bucket.remaining > 0.0 {
            continue;
        }
        if bucket.reset_at_ms.is_some_and(|reset| reset <= now_ms) {
            continue;
        }
        if bucket.bucket == model_bucket {
            return Some(bucket.reset_at_ms.unwrap_or(0));
        }
        if bucket.bucket.starts_with("sub:") {
            // Another model's synthetic bucket says nothing about this one.
            continue;
        }
        if free_unlimited {
            // FreePi models marked free keep working on an account out of paid credits.
            continue;
        }
        return Some(bucket.reset_at_ms.unwrap_or(0));
    }
    None
}

/// Earliest forecast exhaustion among the buckets that cover this model, when it lands within
/// the 15-minute horizon and before the bucket's own reset (PRD §5.16 smooth drain). `None`
/// also when a bucket is already empty: that is a quota block, not a drain.
fn drain_eta(
    state: &State,
    model: &str,
    free_unlimited: bool,
    now_ms: i64,
    now: Instant,
) -> Option<Instant> {
    let model_bucket = format!("sub:{model}");
    let mut earliest: Option<Instant> = None;
    for bucket in &state.quota.buckets {
        if bucket.remaining <= 0.0 {
            continue;
        }
        if bucket.reset_at_ms.is_some_and(|reset| reset <= now_ms) {
            continue;
        }
        let covers_model = bucket.bucket == model_bucket;
        let covers_account = !bucket.bucket.starts_with("sub:") && !free_unlimited;
        if !covers_model && !covers_account {
            continue;
        }
        let Some(samples) = state.quota_samples.get(&bucket.bucket) else {
            continue;
        };
        let Some(eta) = forecast::eta_exhausted(samples, now) else {
            continue;
        };
        let horizon = eta.saturating_duration_since(now);
        if eta <= now || horizon > DRAIN_HORIZON {
            continue;
        }
        if let Some(reset_ms) = bucket.reset_at_ms {
            // The reset refills the bucket before the forecast empties it.
            let reset_in = Duration::from_millis((reset_ms - now_ms).max(0) as u64);
            if eta >= now + reset_in {
                continue;
            }
        }
        earliest = Some(earliest.map_or(eta, |current| current.min(eta)));
    }
    earliest
}
