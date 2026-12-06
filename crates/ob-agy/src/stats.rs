//! Cached quota statistics: persists snapshots, ranks profiles, aggregates pools.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::clock::{iso_from_ms, parse_rfc3339_ms};
use crate::usage::{ModelQuota, Snapshot, usage_score};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCacheFile {
    pub version: u32,
    pub last_updated: String,
    pub snapshots: BTreeMap<String, Snapshot>,
    /// Per-account fetch time; absent in caches written by older versions.
    #[serde(default)]
    pub fetched_at: BTreeMap<String, String>,
}

impl UsageCacheFile {
    fn fresh(now_ms: i64) -> Self {
        Self {
            version: 1,
            last_updated: iso_from_ms(now_ms),
            snapshots: BTreeMap::new(),
            fetched_at: BTreeMap::new(),
        }
    }
}

pub fn usage_cache_path(vault_dir: &Path) -> PathBuf {
    vault_dir.join("usage_stats.json")
}

pub fn load_usage_cache(vault_dir: &Path, now_ms: i64) -> UsageCacheFile {
    let default = UsageCacheFile::fresh(now_ms);
    let Ok(text) = std::fs::read_to_string(usage_cache_path(vault_dir)) else {
        return default;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return default;
    };
    let mut snapshots = BTreeMap::new();
    if let Some(entries) = value
        .get("snapshots")
        .and_then(serde_json::Value::as_object)
    {
        for (email, entry) in entries {
            let Some(object) = entry.as_object() else {
                continue;
            };
            if object
                .get("email")
                .and_then(serde_json::Value::as_str)
                .is_none()
            {
                continue;
            }
            if let Ok(snapshot) = serde_json::from_value::<Snapshot>(entry.clone()) {
                snapshots.insert(email.clone(), snapshot);
            }
        }
    }
    let mut fetched_at = BTreeMap::new();
    if let Some(entries) = value
        .get("fetchedAt")
        .and_then(serde_json::Value::as_object)
    {
        for (email, stamp) in entries {
            if let Some(stamp) = stamp.as_str() {
                fetched_at.insert(email.clone(), stamp.to_string());
            }
        }
    }
    UsageCacheFile {
        version: 1,
        last_updated: value
            .get("lastUpdated")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or(default.last_updated),
        snapshots,
        fetched_at,
    }
}

fn write_cache(vault_dir: &Path, cache: &UsageCacheFile) {
    crate::vault::create_private_dir_public(vault_dir);
    let Ok(data) = serde_json::to_string_pretty(cache) else {
        return;
    };
    let _ = write_private(&usage_cache_path(vault_dir), format!("{data}\n").as_bytes());
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)
}

pub fn record_usage_snapshot(vault_dir: &Path, snapshot: &Snapshot, now_ms: i64) {
    record_usage_snapshots(vault_dir, std::slice::from_ref(snapshot), now_ms);
}

pub fn record_usage_snapshots(vault_dir: &Path, snapshots: &[Snapshot], now_ms: i64) {
    if snapshots.is_empty() {
        return;
    }
    let mut cache = load_usage_cache(vault_dir, now_ms);
    let stamp = iso_from_ms(now_ms);
    cache.last_updated = stamp.clone();
    for snapshot in snapshots {
        cache
            .snapshots
            .insert(snapshot.email.clone(), snapshot.clone());
        cache
            .fetched_at
            .insert(snapshot.email.clone(), stamp.clone());
    }
    write_cache(vault_dir, &cache);
}

/// A cached snapshot and its age, or None when missing/older than `max_age_ms`.
/// A 0% entry also expires once its bucket's reset time has passed (PRD §5.7).
pub fn cached_snapshot(
    vault_dir: &Path,
    email: &str,
    max_age_ms: i64,
    now_ms: i64,
) -> Option<Snapshot> {
    let cache = load_usage_cache(vault_dir, now_ms);
    let snapshot = cache.snapshots.get(email)?.clone();
    let fetched_at = cache
        .fetched_at
        .get(email)
        .map(String::as_str)
        .unwrap_or(&cache.last_updated);
    let fetched_ms = parse_rfc3339_ms(fetched_at)?;
    let age = now_ms - fetched_ms;
    if age < 0 || age > max_age_ms {
        return None;
    }
    if let Some(score) = usage_score(&snapshot)
        && score.fraction <= 0.0
        && let Some(reset_ms) = score.reset_ms
        && fetched_ms.saturating_add(reset_ms) <= now_ms
    {
        return None;
    }
    Some(snapshot)
}

pub fn remove_usage_snapshot(vault_dir: &Path, email: &str, now_ms: i64) {
    let mut cache = load_usage_cache(vault_dir, now_ms);
    if cache.snapshots.remove(email).is_some() {
        cache.fetched_at.remove(email);
        cache.last_updated = iso_from_ms(now_ms);
        write_cache(vault_dir, &cache);
    }
}

pub fn clear_usage_cache(vault_dir: &Path, now_ms: i64) {
    write_cache(vault_dir, &UsageCacheFile::fresh(now_ms));
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentPool {
    pub name: String,
    /// Lowest live bucket (weekly or 5h), already folded in by usage_score.
    pub fraction: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_until_reset_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HealthiestProfileResult {
    pub email: String,
    pub avg_quota_percentage: i64,
    pub exhausted_count: usize,
    pub total_buckets: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_pool: Option<AgentPool>,
    /// Average remaining across buckets outside the binding group.
    pub other_fraction: f64,
}

fn frac_of(model: &ModelQuota) -> f64 {
    model
        .remaining_percentage
        .unwrap_or(if model.is_exhausted { 0.0 } else { 1.0 })
}

fn bucket_fractions(snapshot: &Snapshot) -> Vec<f64> {
    snapshot
        .quota_groups
        .as_deref()
        .unwrap_or_default()
        .iter()
        .flat_map(|group| group.buckets.iter())
        .filter(|bucket| !bucket.disabled)
        .filter_map(|bucket| bucket.remaining_fraction)
        .collect()
}

fn average(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

pub fn rank_profile_health(snapshot: &Snapshot) -> HealthiestProfileResult {
    let score = usage_score(snapshot);
    let grouped = bucket_fractions(snapshot);
    let all: Vec<f64> = if !grouped.is_empty() {
        grouped.clone()
    } else {
        snapshot.models.iter().map(frac_of).collect()
    };
    let avg = average(&all);
    let grouped_others: Vec<f64> = match (&score, snapshot.quota_groups.as_ref()) {
        (Some(score), Some(groups)) if !groups.is_empty() => groups
            .iter()
            .filter(|group| Some(group.display_name.as_str()) != score.group.as_deref())
            .flat_map(|group| group.buckets.iter())
            .filter(|bucket| !bucket.disabled)
            .filter_map(|bucket| bucket.remaining_fraction)
            .collect(),
        _ => all.clone(),
    };
    let model_others: Vec<f64> = snapshot
        .models
        .iter()
        .filter(|model| {
            model.group_name.as_deref().or(Some(model.label.as_str()))
                != score.as_ref().and_then(|s| s.group.as_deref())
        })
        .map(frac_of)
        .collect();
    let others = if !grouped_others.is_empty() {
        grouped_others
    } else if !model_others.is_empty() {
        model_others
    } else {
        all.clone()
    };

    HealthiestProfileResult {
        email: snapshot.email.clone(),
        avg_quota_percentage: (avg * 100.0).round() as i64,
        exhausted_count: all.iter().filter(|fraction| **fraction <= 0.0).count(),
        total_buckets: all.len(),
        agent_pool: score.map(|score| AgentPool {
            name: score.group.unwrap_or_else(|| "Quota".to_string()),
            fraction: score.fraction,
            window: score.window,
            time_until_reset_ms: score.reset_ms,
        }),
        other_fraction: average(&others),
    }
}

fn primary(result: &HealthiestProfileResult) -> f64 {
    result
        .agent_pool
        .as_ref()
        .map_or(result.other_fraction, |pool| pool.fraction)
}

/// Best account = most left in its lowest live bucket. With `sticky`, the active
/// account stays selected while it has any capacity.
pub fn find_healthiest_profile(
    snapshots: &[Snapshot],
    active_email: Option<&str>,
    sticky: bool,
) -> Option<HealthiestProfileResult> {
    if snapshots.is_empty() {
        return None;
    }
    let mut ranked: Vec<HealthiestProfileResult> =
        snapshots.iter().map(rank_profile_health).collect();
    ranked.sort_by(|a, b| {
        let primary_a = primary(a);
        let primary_b = primary(b);
        if primary_a != primary_b {
            return primary_b.total_cmp(&primary_a);
        }
        if primary_a == 0.0 {
            let reset_a = a
                .agent_pool
                .as_ref()
                .and_then(|pool| pool.time_until_reset_ms)
                .unwrap_or(i64::MAX);
            let reset_b = b
                .agent_pool
                .as_ref()
                .and_then(|pool| pool.time_until_reset_ms)
                .unwrap_or(i64::MAX);
            if reset_a != reset_b {
                return reset_a.cmp(&reset_b);
            }
        }
        if b.other_fraction != a.other_fraction {
            return b.other_fraction.total_cmp(&a.other_fraction);
        }
        if let Some(active) = active_email {
            if a.email == active {
                return std::cmp::Ordering::Less;
            }
            if b.email == active {
                return std::cmp::Ordering::Greater;
            }
        }
        a.email.cmp(&b.email)
    });

    if sticky
        && let Some(active) = active_email
        && let Some(current) = ranked.iter().find(|result| result.email == active)
        && primary(current) > 0.0
    {
        return Some(current.clone());
    }
    ranked.into_iter().next()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelStat {
    pub total_remaining_frac: f64,
    pub count: usize,
    pub exhausted_count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BestProfileForUse {
    pub email: String,
    pub avg_quota_percentage: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_pool: Option<AgentPool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanStatistics {
    pub total_profiles: usize,
    pub plans: BTreeMap<String, usize>,
    pub total_available_credits: f64,
    pub total_monthly_credits: f64,
    pub model_stats: BTreeMap<String, ModelStat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_profile_for_use: Option<BestProfileForUse>,
}

pub fn calculate_plan_stats(snapshots: &[Snapshot], min_remaining: Option<f64>) -> PlanStatistics {
    let mut stats = PlanStatistics::default();
    for snapshot in snapshots {
        let plan = snapshot
            .plan_type
            .clone()
            .unwrap_or_else(|| "Unknown".to_string());
        *stats.plans.entry(plan).or_insert(0) += 1;

        if let Some(credits) = &snapshot.prompt_credits {
            stats.total_available_credits += credits.available;
            stats.total_monthly_credits += credits.monthly;
        }

        let mut add = |key: String, fraction: f64| {
            let entry = stats.model_stats.entry(key).or_default();
            entry.total_remaining_frac += fraction;
            entry.count += 1;
            if fraction <= 0.0 {
                entry.exhausted_count += 1;
            }
        };
        for group in snapshot.quota_groups.as_deref().unwrap_or_default() {
            for bucket in &group.buckets {
                if bucket.disabled {
                    continue;
                }
                let Some(fraction) = bucket.remaining_fraction else {
                    continue;
                };
                add(
                    format!(
                        "{} · {}",
                        group.display_name,
                        bucket
                            .window
                            .clone()
                            .unwrap_or_else(|| bucket.display_name.clone())
                    ),
                    fraction,
                );
            }
        }
        for model in &snapshot.models {
            if model.group_name.is_none() {
                add(model.label.clone(), frac_of(model));
            }
        }
    }

    stats.total_profiles = snapshots.len();
    let eligible: Vec<Snapshot> = match min_remaining {
        None => snapshots.to_vec(),
        Some(min) => snapshots
            .iter()
            .filter(|snapshot| {
                (usage_score(snapshot).map_or(0.0, |score| score.fraction)) > min / 100.0
            })
            .cloned()
            .collect(),
    };
    if let Some(best) = find_healthiest_profile(&eligible, None, false) {
        stats.best_profile_for_use = Some(BestProfileForUse {
            email: best.email,
            avg_quota_percentage: best.avg_quota_percentage,
            agent_pool: best.agent_pool,
        });
    }
    stats
}
