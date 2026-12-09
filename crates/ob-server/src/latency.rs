//! Latency split (v0.1.21, spec feature 7): medians of the stage timings that every
//! `/v1/chat/completions` commit already records (`docs/behavior/server.md`, round 5).
//!
//! Per commit: `before_provider = parse_ms + resolve_ms + select_ms` (OneBridge before the
//! provider call, permit wait included), `provider = upstream_ms` (provider call to the first
//! committed event), `after_commit = route_ms − before − provider` (OneBridge between the
//! provider's first event and the commit), and `ttft = route_ms`. The client → OneBridge hop is
//! not measurable here.

use std::collections::BTreeMap;

use ob_core::Event;
use serde_json::{Value, json};

struct Sample {
    ttft: u64,
    before: u64,
    provider: u64,
    after: u64,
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
        "before_provider_ms": pick(|s| s.before),
        "provider_ms": pick(|s| s.provider),
        "after_commit_ms": pick(|s| s.after),
        "per_provider": per_provider,
    })
}

#[cfg(test)]
mod tests {
    use super::median;

    #[test]
    fn median_of_odd_even_and_empty_lists() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![7]), Some(7));
        assert_eq!(median(vec![9, 1, 5]), Some(5));
        assert_eq!(median(vec![4, 1, 3, 2]), Some(2));
    }
}
