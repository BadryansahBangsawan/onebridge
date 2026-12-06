//! One in-process scheduler for every background job (PRD §5.10): per-run timeout, ±10%
//! jitter, one run per job at a time, and a failing job never stops another.

use std::{
    future::Future,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use jiff::{Timestamp, civil::Time, tz::TimeZone};
use ob_core::{Event, EventSink, Job, JobSpec, Level};
use tokio::{sync::watch, task::JoinSet};
use tracing::{debug, warn};

/// A daily job would drift by over two hours at ±10% of a day; keep it near its wall-clock.
const DAILY_JITTER_MAX: Duration = Duration::from_secs(15 * 60);

enum Trigger {
    #[allow(dead_code, reason = "providers register their jobs in M1")]
    Every(Duration),
    Daily {
        hour: u8,
        minute: u8,
    },
}

struct Entry {
    name: &'static str,
    trigger: Trigger,
    timeout: Duration,
    job: Arc<dyn Job>,
}

pub struct Scheduler {
    events: Arc<dyn EventSink>,
    tz: TimeZone,
    entries: Vec<Entry>,
}

impl Scheduler {
    pub fn new(events: Arc<dyn EventSink>, tz: &str) -> anyhow::Result<Self> {
        let tz = TimeZone::get(tz)?;
        Ok(Self {
            events,
            tz,
            entries: Vec::new(),
        })
    }

    /// A provider's interval job (cookie rotation, ad reports, …).
    #[allow(dead_code, reason = "providers register their jobs in M1")]
    pub fn add(&mut self, spec: JobSpec) {
        self.entries.push(Entry {
            name: spec.name,
            trigger: Trigger::Every(spec.every),
            timeout: spec.timeout,
            job: spec.job,
        });
    }

    /// A built-in job at a wall-clock time in `ONEBRIDGE_TZ`.
    pub fn add_daily(
        &mut self,
        name: &'static str,
        hour: u8,
        minute: u8,
        timeout: Duration,
        job: Arc<dyn Job>,
    ) {
        self.entries.push(Entry {
            name,
            trigger: Trigger::Daily { hour, minute },
            timeout,
            job,
        });
    }

    /// Runs every job until `shutdown` resolves. Running jobs are cancelled at that point.
    pub async fn run(self, shutdown: impl Future<Output = ()> + Send) {
        let (stop_tx, stop_rx) = watch::channel(false);
        let mut tasks = JoinSet::new();
        for entry in self.entries {
            tasks.spawn(run_job(
                entry,
                self.events.clone(),
                self.tz.clone(),
                stop_rx.clone(),
            ));
        }
        shutdown.await;
        let _ = stop_tx.send(true);
        while tasks.join_next().await.is_some() {}
    }
}

async fn run_job(
    entry: Entry,
    events: Arc<dyn EventSink>,
    tz: TimeZone,
    mut stop: watch::Receiver<bool>,
) {
    loop {
        let delay = match next_delay(&entry.trigger, &tz, Timestamp::now().as_second()) {
            Ok(d) => d,
            Err(e) => {
                emit_error(&events, entry.name, format!("schedule: {e}"));
                Duration::from_secs(24 * 60 * 60)
            }
        };
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            _ = stop.changed() => break,
        }

        let started = std::time::Instant::now();
        let outcome = tokio::select! {
            result = tokio::time::timeout(entry.timeout, entry.job.run()) => result,
            _ = stop.changed() => break,
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match outcome {
            Ok(Ok(())) => debug!(job = entry.name, elapsed_ms, "job finished"),
            Ok(Err(e)) => emit_error(&events, entry.name, format!("failed: {e}")),
            Err(_) => emit_error(
                &events,
                entry.name,
                format!("timed out after {} s", entry.timeout.as_secs()),
            ),
        }
    }
}

fn emit_error(events: &Arc<dyn EventSink>, name: &'static str, message: String) {
    warn!(job = name, %message, "job failed");
    events.emit(Event {
        ts_ms: now_ms(),
        level: Level::Error,
        kind: "job.failed".to_string(),
        provider: None,
        account_id: None,
        request_id: None,
        message: format!("{name}: {message}"),
        data: serde_json::json!({ "job": name }),
    });
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// How long the next run of `trigger` waits, measured from `now_secs`.
fn next_delay(trigger: &Trigger, tz: &TimeZone, now_secs: i64) -> anyhow::Result<Duration> {
    match trigger {
        Trigger::Every(period) => Ok(jitter(*period, period.mul_f64(1.1))),
        Trigger::Daily { hour, minute } => Ok(daily_jitter(next_daily_delay(
            now_secs, tz, *hour, *minute,
        )?)),
    }
}

/// ±10% around `period`, capped at `max` so an interval job never drifts far.
fn jitter(period: Duration, max: Duration) -> Duration {
    let factor = 0.9 + rand::random::<f64>() * 0.2;
    period.mul_f64(factor).min(max)
}

/// A daily job waits until its wall-clock time plus up to `DAILY_JITTER_MAX`: late, never
/// early, so it runs once on the right day instead of hours before its hour.
fn daily_jitter(until: Duration) -> Duration {
    until + DAILY_JITTER_MAX.mul_f64(rand::random::<f64>())
}

/// Seconds from `now_secs` to the next `hour:minute` wall-clock time in `tz`.
pub fn next_daily_delay(
    now_secs: i64,
    tz: &TimeZone,
    hour: u8,
    minute: u8,
) -> anyhow::Result<Duration> {
    let now = Timestamp::from_second(now_secs)?;
    let zoned = now.to_zoned_datetime(tz.clone());
    let time = Time::new(hour.min(23) as i8, minute.min(59) as i8, 0, 0)?;
    let mut next = zoned
        .date()
        .to_datetime(time)
        .to_zoned_datetime(tz.clone())?;
    if next.timestamp() <= now {
        next = zoned
            .date()
            .tomorrow()?
            .to_datetime(time)
            .to_zoned_datetime(tz.clone())?;
    }
    let secs = (next.timestamp().as_second() - now.as_second()).max(0) as u64;
    Ok(Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use async_trait::async_trait;
    use ob_core::ChatError;

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<Event>>);

    impl EventSink for Recorder {
        fn emit(&self, event: Event) {
            self.0.lock().unwrap().push(event);
        }
    }

    struct Count(Arc<AtomicUsize>);

    #[async_trait]
    impl Job for Count {
        async fn run(&self) -> Result<(), ChatError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct Slow(Arc<AtomicUsize>);

    #[async_trait]
    impl Job for Slow {
        async fn run(&self) -> Result<(), ChatError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(())
        }
    }

    struct Fail;

    #[async_trait]
    impl Job for Fail {
        async fn run(&self) -> Result<(), ChatError> {
            Err(ChatError::new(ob_core::Kind::Upstream, "boom"))
        }
    }

    fn spec(name: &'static str, every: Duration, timeout: Duration, job: Arc<dyn Job>) -> JobSpec {
        JobSpec {
            name,
            every,
            timeout,
            job,
        }
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn interval_job_runs_once_per_period() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut scheduler = Scheduler::new(Arc::new(Recorder::default()), "UTC").unwrap();
        scheduler.add(spec(
            "tick",
            Duration::from_secs(1),
            Duration::from_secs(5),
            Arc::new(Count(count.clone())),
        ));
        let run = tokio::spawn(scheduler.run(std::future::pending::<()>()));
        settle().await;

        tokio::time::sleep(Duration::from_millis(3_500)).await;
        settle().await;
        assert_eq!(count.load(Ordering::SeqCst), 3);
        run.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_run_is_cancelled_at_the_timeout() {
        let started = Arc::new(AtomicUsize::new(0));
        let events = Arc::new(Recorder::default());
        let mut scheduler = Scheduler::new(events.clone(), "UTC").unwrap();
        scheduler.add(spec(
            "slow",
            Duration::from_secs(1),
            Duration::from_millis(20),
            Arc::new(Slow(started.clone())),
        ));
        let run = tokio::spawn(scheduler.run(std::future::pending::<()>()));
        settle().await;

        tokio::time::sleep(Duration::from_millis(3_500)).await;
        settle().await;
        assert_eq!(started.load(Ordering::SeqCst), 3);
        let failures = events.0.lock().unwrap();
        assert_eq!(failures.len(), 3);
        assert!(failures.iter().all(|e| e.message.contains("timed out")));
        run.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_failing_job_does_not_stop_others() {
        let count = Arc::new(AtomicUsize::new(0));
        let events = Arc::new(Recorder::default());
        let mut scheduler = Scheduler::new(events.clone(), "UTC").unwrap();
        scheduler.add(spec(
            "broken",
            Duration::from_secs(1),
            Duration::from_secs(5),
            Arc::new(Fail),
        ));
        scheduler.add(spec(
            "healthy",
            Duration::from_secs(1),
            Duration::from_secs(5),
            Arc::new(Count(count.clone())),
        ));
        let run = tokio::spawn(scheduler.run(std::future::pending::<()>()));
        settle().await;

        tokio::time::sleep(Duration::from_millis(3_500)).await;
        settle().await;
        assert_eq!(count.load(Ordering::SeqCst), 3);
        let failures = events.0.lock().unwrap();
        assert_eq!(failures.len(), 3);
        assert!(failures.iter().all(|e| e.kind == "job.failed"));
        run.abort();
    }

    #[test]
    fn jitter_stays_within_ten_percent_or_the_cap() {
        let period = Duration::from_secs(600);
        for _ in 0..200 {
            let d = jitter(period, period.mul_f64(1.1));
            assert!(d >= Duration::from_secs(540), "{d:?}");
            assert!(d <= Duration::from_secs(660), "{d:?}");
        }
        let day = Duration::from_secs(24 * 60 * 60);
        for _ in 0..200 {
            let d = daily_jitter(day);
            assert!(d >= day, "daily jitter fired early: {d:?}");
            assert!(d <= day + DAILY_JITTER_MAX, "{d:?}");
        }
    }

    #[test]
    fn a_daily_trigger_never_fires_before_its_wall_clock() {
        let tz = TimeZone::get("UTC").unwrap();
        // 2026-12-06T17:00:00Z: the next 03:00 in UTC is ten hours away.
        let now = Timestamp::from_second(1_796_576_400).unwrap().as_second();
        let trigger = Trigger::Daily { hour: 3, minute: 0 };
        let until = Duration::from_secs(10 * 60 * 60);
        for _ in 0..200 {
            let delay = next_delay(&trigger, &tz, now).unwrap();
            assert!(delay >= until, "fired {until:?} early: {delay:?}");
            assert!(delay <= until + DAILY_JITTER_MAX, "{delay:?}");
        }
    }

    #[test]
    fn daily_job_rolls_to_tomorrow_after_its_time() {
        let tz = TimeZone::get("Asia/Jayapura").unwrap();
        // 2026-12-07T00:00:00Z = 09:00 in Jayapura (UTC+9): next 03:00 is tomorrow 03:00.
        let now = Timestamp::from_second(1_796_601_600).unwrap();
        let delay = next_daily_delay(now.as_second(), &tz, 3, 0).unwrap();
        assert_eq!(delay, Duration::from_secs(18 * 60 * 60));

        // 2026-12-06T17:00:00Z = 02:00 in Jayapura: next 03:00 is in one hour.
        let now = Timestamp::from_second(1_796_576_400).unwrap();
        let delay = next_daily_delay(now.as_second(), &tz, 3, 0).unwrap();
        assert_eq!(delay, Duration::from_secs(60 * 60));
    }

    #[test]
    fn daily_job_uses_the_zone_it_is_given() {
        let utc = TimeZone::get("UTC").unwrap();
        let now = Timestamp::from_second(1_796_601_600).unwrap();
        let delay = next_daily_delay(now.as_second(), &utc, 3, 0).unwrap();
        assert_eq!(delay, Duration::from_secs(3 * 60 * 60));
    }
}
