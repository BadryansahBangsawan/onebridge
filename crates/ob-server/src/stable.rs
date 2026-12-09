//! Which models clients see in `/v1/models` (docs/specs/stable-models.md).
//!
//! In `stable` mode (the default) a model is listed only while its last health check passed
//! and its real traffic of the last 24 hours holds up; `all` lists every model the health
//! sweep keeps listed, as before. The mode never changes routing: a client that names an
//! unstable model is still served.

use std::collections::{HashMap, HashSet};

use ob_store::{ModelRow, Store};
use serde_json::{Value, json};

/// The settings key holding `{"mode": "stable" | "all"}`.
pub const SETTING: &str = "model-listing";

/// Fewest requests in the window before real traffic counts against a model: a minimum
/// request volume, as Envoy's success-rate outlier detection uses, so one unlucky request
/// does not hide a model.
const MIN_REQUESTS: u64 = 5;
const MIN_SUCCESS_RATE: f64 = 0.9;
const MAX_TTFT_P50_MS: f64 = 10_000.0;
const WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListingMode {
    Stable,
    All,
}

impl ListingMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "stable" => Some(Self::Stable),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    /// The stored mode; `stable` when nothing readable is stored.
    pub fn load(store: &Store) -> Self {
        store
            .setting(SETTING)
            .ok()
            .flatten()
            .and_then(|value| {
                value
                    .get("mode")
                    .and_then(Value::as_str)
                    .and_then(Self::parse)
            })
            .unwrap_or(Self::Stable)
    }

    pub fn json(self) -> Value {
        json!({"mode": match self {
            Self::Stable => "stable",
            Self::All => "all",
        }})
    }
}

/// One model's real traffic in the window.
struct Traffic {
    requests: u64,
    ok: u64,
    ttft_p50_ms: Option<f64>,
}

/// The stable models among `rows`, judged on the request log of the last 24 hours.
pub fn stable_models(
    store: &Store,
    rows: &[ModelRow],
    now_ms: i64,
) -> ob_store::Result<HashSet<(String, String)>> {
    let traffic = traffic_by_model(store, now_ms)?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let key = (row.provider.clone(), row.id.clone());
            is_stable(row, traffic.get(&key)).then_some(key)
        })
        .collect())
}

fn traffic_by_model(
    store: &Store,
    now_ms: i64,
) -> ob_store::Result<HashMap<(String, String), Traffic>> {
    let mut acc: HashMap<(String, String), (u64, u64, Vec<u32>)> = HashMap::new();
    for row in store.request_stats_since(now_ms - WINDOW_MS)? {
        let entry = acc.entry((row.provider, row.model)).or_default();
        entry.0 += 1;
        if row.ok {
            entry.1 += 1;
        }
        if let Some(ttft) = row.ttft_ms {
            entry.2.push(ttft);
        }
    }
    Ok(acc
        .into_iter()
        .map(|(key, (requests, ok, mut ttft))| {
            ttft.sort_unstable();
            let ttft_p50_ms = median(&ttft);
            (
                key,
                Traffic {
                    requests,
                    ok,
                    ttft_p50_ms,
                },
            )
        })
        .collect())
}

fn median(sorted: &[u32]) -> Option<f64> {
    let middle = sorted.len() / 2;
    match sorted.len() {
        0 => None,
        len if len % 2 == 0 => {
            Some((f64::from(sorted[middle - 1]) + f64::from(sorted[middle])) / 2.0)
        }
        _ => Some(f64::from(sorted[middle])),
    }
}

fn is_stable(row: &ModelRow, traffic: Option<&Traffic>) -> bool {
    // A listed model with no verdict yet sits on a lane without health checks (Antigravity
    // probes nothing, to keep its ban risk low): its traffic decides alone.
    let checked = row.health == "healthy" || row.health == "unknown";
    if !row.offered() || !row.listed || !checked {
        return false;
    }
    match traffic {
        Some(traffic) if traffic.requests >= MIN_REQUESTS => {
            traffic.ok as f64 / traffic.requests as f64 >= MIN_SUCCESS_RATE
                && traffic.ttft_p50_ms.is_none_or(|p50| p50 <= MAX_TTFT_P50_MS)
        }
        _ => true,
    }
}
