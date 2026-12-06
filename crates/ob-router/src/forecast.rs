//! Quota burn forecast (PRD §5.16): an EWMA of the last hour's burn rate projected onto the
//! remaining fraction of a bucket.
//!
//! Pure and clock-injected so `onebridge` can call it from a background job and tests can pin
//! the arithmetic without a runtime. Readings stay in memory; nothing here touches disk.

use std::time::Duration;

use tokio::time::Instant;

/// One quota reading for a bucket, in the unit the router already carries: remaining fraction
/// (0.0–1.0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub at: Instant,
    pub remaining: f64,
}

/// How far back a reading still counts; older samples describe a rate that has already changed.
const WINDOW: Duration = Duration::from_secs(60 * 60);

/// Estimated instant the bucket reaches zero, from an EWMA of the last hour's burn rate.
///
/// `None` when there is nothing to project: fewer than two in-window readings, no time between
/// them, or a non-positive rate (flat or refilled). A bucket already at zero is exhausted now,
/// which is `Some(now)` — the caller still decides what to do with that.
pub fn eta_exhausted(samples: &[Sample], now: Instant) -> Option<Instant> {
    let mut window: Vec<&Sample> = samples
        .iter()
        .filter(|sample| {
            sample.at <= now
                && now.duration_since(sample.at) <= WINDOW
                && sample.remaining.is_finite()
        })
        .collect();
    if window.len() < 2 {
        return None;
    }
    window.sort_by_key(|sample| sample.at);

    let last = window[window.len() - 1];
    if last.remaining <= 0.0 {
        return Some(now);
    }

    // Time-decayed EWMA: each observed rate is weighted by how recent its interval is, with a
    // one-hour time constant, so a spike an hour ago counts `e^-1` as much as a fresh one.
    let mut rate: Option<f64> = None;
    let mut previous = window[0];
    for sample in &window[1..] {
        let dt = sample.at.duration_since(previous.at).as_secs_f64();
        if dt > 0.0 {
            let observed = (previous.remaining - sample.remaining) / dt;
            rate = Some(match rate {
                None => observed,
                Some(mean) => {
                    let decay = (-dt / WINDOW.as_secs_f64()).exp();
                    mean * decay + observed * (1.0 - decay)
                }
            });
        }
        previous = sample;
    }

    let rate = rate.filter(|rate| *rate > 0.0)?;
    let eta = Duration::from_secs_f64(last.remaining / rate);
    Some(now + eta)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn a_falling_bucket_has_an_eta_from_its_average_rate() {
        let base = Instant::now();
        let samples = [
            Sample {
                at: base,
                remaining: 1.0,
            },
            Sample {
                at: at(base, 600),
                remaining: 0.9,
            },
        ];
        let eta = eta_exhausted(&samples, at(base, 600)).expect("eta");
        // 0.1 of the bucket per 600 s → 0.9 left takes 5400 s.
        assert_eq!(eta.duration_since(at(base, 600)), Duration::from_secs(5400));
    }

    #[test]
    fn a_flat_or_refilled_bucket_has_no_eta() {
        let base = Instant::now();
        let flat = [
            Sample {
                at: base,
                remaining: 0.5,
            },
            Sample {
                at: at(base, 300),
                remaining: 0.5,
            },
        ];
        assert_eq!(eta_exhausted(&flat, at(base, 300)), None);

        let refilled = [
            Sample {
                at: base,
                remaining: 0.2,
            },
            Sample {
                at: at(base, 300),
                remaining: 0.8,
            },
        ];
        assert_eq!(eta_exhausted(&refilled, at(base, 300)), None);
    }

    #[test]
    fn an_empty_bucket_is_exhausted_now() {
        let base = Instant::now();
        let samples = [
            Sample {
                at: base,
                remaining: 0.1,
            },
            Sample {
                at: at(base, 60),
                remaining: 0.0,
            },
        ];
        assert_eq!(eta_exhausted(&samples, at(base, 120)), Some(at(base, 120)));
    }

    #[test]
    fn readings_older_than_an_hour_do_not_set_the_rate() {
        let base = Instant::now();
        let samples = [
            Sample {
                at: base,
                remaining: 1.0,
            },
            Sample {
                at: at(base, 3600),
                remaining: 0.2,
            },
            // Both later readings are flat and recent; the old burn is out of the window.
            Sample {
                at: at(base, 7200),
                remaining: 0.2,
            },
            Sample {
                at: at(base, 9000),
                remaining: 0.2,
            },
        ];
        assert_eq!(eta_exhausted(&samples, at(base, 9000)), None);
    }
}
