//! Per-attempt stage clock. The router opens one around each provider attempt; a provider
//! marks where its time went (`headers_ms`, `first_text_ms`, ...) and reports upstream
//! progress, without a new field on every request or event. Outside an attempt (the stream
//! after the commit point, background jobs) every call is a no-op.

use std::{
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use tokio::time::Instant;

tokio::task_local! {
    static CURRENT: Arc<Stages>;
}

#[derive(Debug)]
pub struct Stages {
    start: Instant,
    marks: Mutex<Vec<(&'static str, u64)>>,
    /// Microseconds after `start` of the newest upstream progress, plus one (0 = none yet).
    progress: AtomicU64,
}

impl Stages {
    pub fn new(start: Instant) -> Arc<Self> {
        Arc::new(Self {
            start,
            marks: Mutex::new(Vec::new()),
            progress: AtomicU64::new(0),
        })
    }

    /// Run `future` with this clock as the current one.
    pub async fn scope<F: Future>(self: &Arc<Self>, future: F) -> F::Output {
        CURRENT.scope(Arc::clone(self), future).await
    }

    /// Stage marks in the order they were first reached, in milliseconds after the start.
    pub fn marks(&self) -> Vec<(&'static str, u64)> {
        self.marks.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// When the upstream last showed it is producing the answer, if it has.
    pub fn last_progress(&self) -> Option<Instant> {
        match self.progress.load(Ordering::Acquire) {
            0 => None,
            micros => Some(self.start + Duration::from_micros(micros - 1)),
        }
    }

    /// Record the first time this attempt reaches `stage`.
    pub fn record(&self, stage: &'static str) {
        let mut marks = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        if !marks.iter().any(|(name, _)| *name == stage) {
            marks.push((stage, self.start.elapsed().as_millis() as u64));
        }
    }

    fn progress(&self) {
        let micros = self.start.elapsed().as_micros() as u64 + 1;
        self.progress.fetch_max(micros, Ordering::AcqRel);
    }
}

/// Record the first time the current attempt reaches `stage`.
pub fn mark(stage: &'static str) {
    let _ = CURRENT.try_with(|stages| stages.record(stage));
}

/// The upstream sent new answer content (text or reasoning), even if the provider still
/// holds it back from the client. The router's first-byte budget counts from here.
pub fn progress() {
    let _ = CURRENT.try_with(|stages| stages.progress());
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[tokio::test]
    async fn marks_are_kept_once_and_only_inside_a_scope() {
        mark("outside");
        progress();
        let stages = Stages::new(Instant::now());
        stages
            .scope(async {
                mark("headers_ms");
                mark("headers_ms");
                progress();
            })
            .await;
        let names: Vec<_> = stages.marks().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, vec!["headers_ms"]);
        assert!(stages.last_progress().is_some());
        assert!(Stages::new(Instant::now()).last_progress().is_none());
    }
}
