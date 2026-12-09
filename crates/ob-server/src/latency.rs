//! Latency split (v0.1.21, spec feature 7): medians of the stage timings that every
//! `/v1/chat/completions` commit already records (`docs/behavior/server.md`, round 5).
//!
//! Per commit: `before_provider = parse_ms + resolve_ms + select_ms` (OneBridge before the
//! provider call, permit wait included), `provider = upstream_ms` (provider call to the first
//! committed event), `after_commit = route_ms − before − provider` (OneBridge between the
//! provider's first event and the commit), and `ttft = route_ms`. The client → OneBridge hop is
//! not measurable here.
//!
//! A failover commit (`attempts > 1`) spent part of its route time on failed earlier attempts,
//! which `select_ms` and `upstream_ms` (serving attempt only) do not cover. It counts toward
//! `ttft` and `provider` but not toward `before_provider` or `after_commit`, so failover time
//! is never reported as OneBridge time; those two are null when every sample failed over.

use std::collections::BTreeMap;

use ob_core::Event;
use serde_json::{Value, json};

struct Sample {
    ttft: u64,
    before: u64,
    provider: u64,
    after: u64,
    /// Served by the first attempt: the only samples for `before` and `after`.
    first_try: bool,
}

fn sample(event: &Event) -> Option<Sample> {
    let field = |name: &str| event.data.get(name).and_then(Value::as_u64);
    let ttft = field("route_ms")?;
    let provider = field("upstream_ms")?;
    let before = field("parse_ms").unwrap_or(0)
        + field("resolve_ms").unwrap_or(0)
        + field("select_ms").unwrap_or(0);
    Some(Sample {
        ttft,
        before,
        provider,
        after: ttft.saturating_sub(before + provider),
        first_try: field("attempts").unwrap_or(1) <= 1,
    })
}

/// The integer median; the mean of the two middle values (rounded down) for an even count.
fn median(mut values: Vec<u64>) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2
    })
}

/// The contract's JSON from the newest timed commits.
pub(crate) fn split(events: &[Event]) -> Value {
    let samples: Vec<(&str, Sample)> = events
        .iter()
        .filter_map(|event| Some((event.provider.as_deref().unwrap_or(""), sample(event)?)))
        .collect();
    let pick = |f: fn(&Sample) -> u64| median(samples.iter().map(|(_, s)| f(s)).collect());
    let first_try = |f: fn(&Sample) -> u64| {
        median(
            samples
                .iter()
                .filter(|(_, s)| s.first_try)
                .map(|(_, s)| f(s))
                .collect(),
        )
    };
    let mut groups: BTreeMap<&str, Vec<&Sample>> = BTreeMap::new();
    for (provider, sample) in &samples {
        groups.entry(provider).or_default().push(sample);
    }
    let per_provider: Vec<Value> = groups
        .into_iter()
        .map(|(provider, samples)| {
            json!({
                "provider": provider,
                "n": samples.len(),
                "ttft_ms": median(samples.iter().map(|s| s.ttft).collect()),
                "provider_ms": median(samples.iter().map(|s| s.provider).collect()),
            })
        })
        .collect();
    json!({
        "n": samples.len(),
        "ttft_ms": pick(|s| s.ttft),
        "before_provider_ms": first_try(|s| s.before),
        "provider_ms": pick(|s| s.provider),
        "after_commit_ms": first_try(|s| s.after),
        "per_provider": per_provider,
    })
}

#[cfg(test)]
mod tests {
    use super::{median, split};
    use ob_core::{Event, Level};
    use serde_json::{Value, json};

    fn commit(data: Value) -> Event {
        Event {
            ts_ms: 0,
            level: Level::Info,
            kind: "request.commit".into(),
            provider: Some("gemini".into()),
            account_id: None,
            request_id: None,
            message: String::new(),
            data,
        }
    }

    /// Review fix 4: a failover commit's route time includes the failed earlier attempts,
    /// which `select_ms` and `upstream_ms` (serving attempt only) do not cover. That time is
    /// not OneBridge's, so such commits count toward TTFT and provider time but never toward
    /// the before/after OneBridge buckets.
    #[test]
    fn failed_attempts_are_not_counted_as_onebridge_time() {
        let events = [
            commit(
                json!({"attempts": 1, "parse_ms": 1, "resolve_ms": 0, "select_ms": 1,
                          "upstream_ms": 100, "route_ms": 104}),
            ),
            commit(
                json!({"attempts": 3, "parse_ms": 1, "resolve_ms": 0, "select_ms": 1,
                          "upstream_ms": 100, "route_ms": 9000}),
            ),
            commit(
                json!({"attempts": 2, "parse_ms": 1, "resolve_ms": 0, "select_ms": 1,
                          "upstream_ms": 100, "route_ms": 7000}),
            ),
        ];
        let result = split(&events);
        assert_eq!(result["n"], 3, "{result}");
        assert_eq!(result["ttft_ms"], 7000, "{result}");
        assert_eq!(result["provider_ms"], 100, "{result}");
        assert_eq!(result["before_provider_ms"], 2, "{result}");
        assert_eq!(result["after_commit_ms"], 2, "{result}");
    }

    #[test]
    fn median_of_odd_even_and_empty_lists() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![7]), Some(7));
        assert_eq!(median(vec![9, 1, 5]), Some(5));
        assert_eq!(median(vec![4, 1, 3, 2]), Some(2));
    }
}
