//! Quota data from the official `agy usage --json` command. This module never
//! calls Google with an OAuth credential; it only maps what the unmodified CLI prints.

use serde::{Deserialize, Serialize};

use crate::clock::{iso_from_ms, parse_rfc3339_ms};
use crate::error::{Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PromptCredits {
    pub available: f64,
    pub monthly: f64,
    pub remaining_percentage: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelQuota {
    pub label: String,
    #[serde(default)]
    pub model_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_percentage: Option<f64>,
    #[serde(default)]
    pub is_exhausted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_until_reset_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QuotaBucket {
    pub bucket_id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(
        default,
        rename = "remainingFraction",
        alias = "remaining_fraction",
        skip_serializing_if = "Option::is_none"
    )]
    pub remaining_fraction: Option<f64>,
    #[serde(
        default,
        rename = "resetTime",
        alias = "reset_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub reset_time: Option<String>,
    #[serde(
        default,
        rename = "timeUntilResetMs",
        alias = "time_until_reset_ms",
        skip_serializing_if = "Option::is_none"
    )]
    pub time_until_reset_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub disabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QuotaGroup {
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub buckets: Vec<QuotaBucket>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_credits: Option<PromptCredits>,
    #[serde(default)]
    pub models: Vec<ModelQuota>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_groups: Option<Vec<QuotaGroup>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model_id: Option<String>,
    /// Where the data came from; legacy cached snapshots omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Deserialize)]
struct RawUsage {
    #[serde(default)]
    command: Option<RawCommand>,
    #[serde(default)]
    data: Option<RawData>,
    #[serde(default)]
    groups: Option<Vec<RawGroup>>,
}

#[derive(Debug, Deserialize)]
struct RawCommand {
    #[serde(default)]
    data: Option<RawData>,
}

#[derive(Debug, Deserialize)]
struct RawData {
    #[serde(default)]
    groups: Option<Vec<RawGroup>>,
}

#[derive(Debug, Deserialize)]
struct RawGroup {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    buckets: Option<Vec<RawBucket>>,
}

#[derive(Debug, Deserialize)]
struct RawBucket {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    remaining_fraction: Option<f64>,
    #[serde(default)]
    reset_time: Option<String>,
}

fn text(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.is_empty())
}

/// Proto3 JSON omits zero values, so a spent bucket usually arrives with only a
/// future reset time. A bucket with neither field is unmetered.
pub fn fraction_of(
    remaining_fraction: Option<f64>,
    reset_time: Option<&str>,
    now_ms: i64,
) -> Option<f64> {
    if let Some(fraction) = remaining_fraction {
        return Some(fraction);
    }
    if let Some(reset) = reset_time
        && parse_rfc3339_ms(reset).is_some_and(|reset_ms| reset_ms > now_ms)
    {
        return Some(0.0);
    }
    None
}

/// `agy usage --json` can be preceded/followed by log chatter. This finds the
/// balanced object whose schema is a usage payload, not just any braces.
pub fn extract_usage_json(output: &str) -> Option<serde_json::Value> {
    for (start, _) in output.char_indices().filter(|(_, ch)| *ch == '{') {
        let Some(end) = matching_brace(output, start) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&output[start..=end]) else {
            continue;
        };
        if looks_like_usage(&value) {
            return Some(value);
        }
    }
    None
}

fn matching_brace(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else {
            match byte {
                b'"' => in_string = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(index);
                    }
                }
                _ => {}
            }
        }
        index += 1;
    }
    None
}

fn looks_like_usage(value: &serde_json::Value) -> bool {
    let groups =
        |value: &serde_json::Value| value.get("groups").is_some_and(serde_json::Value::is_array);
    value
        .get("command")
        .and_then(|command| command.get("data"))
        .is_some_and(groups)
        || value.get("data").is_some_and(groups)
        || groups(value)
}

/// Map the official command's JSON into the shape the renderer/stats use.
pub fn parse_agy_usage(output: &str, email: &str, now_ms: i64) -> Result<Snapshot> {
    let value =
        extract_usage_json(output).ok_or_else(|| Error::user("agy usage did not print JSON"))?;
    let raw: RawUsage = serde_json::from_value(value)
        .map_err(|err| Error::user(format!("agy usage printed an unexpected schema: {err}")))?;
    let data = raw.command.and_then(|command| command.data).or(raw.data);
    let raw_groups = data
        .and_then(|data| data.groups)
        .or(raw.groups)
        .unwrap_or_default();

    let mut groups = Vec::new();
    for raw_group in raw_groups {
        let mut buckets = Vec::new();
        for raw_bucket in raw_group.buckets.unwrap_or_default() {
            let reset_time = text(&raw_bucket.reset_time).map(str::to_string);
            let reset_ms = reset_time.as_deref().and_then(parse_rfc3339_ms);
            let fraction =
                fraction_of(raw_bucket.remaining_fraction, reset_time.as_deref(), now_ms);
            let time_until_reset_ms = reset_ms
                .filter(|reset| *reset > now_ms)
                .map(|reset| reset - now_ms);
            buckets.push(QuotaBucket {
                bucket_id: text(&raw_bucket.id)
                    .or(text(&raw_bucket.name))
                    .unwrap_or("quota-bucket")
                    .to_string(),
                display_name: text(&raw_bucket.name)
                    .or(text(&raw_bucket.id))
                    .unwrap_or("Quota Limit")
                    .to_string(),
                window: text(&raw_bucket.window).map(str::to_string),
                remaining_fraction: fraction,
                reset_time: if time_until_reset_ms.is_some() {
                    reset_time
                } else {
                    None
                },
                time_until_reset_ms,
                description: text(&raw_bucket.description).map(str::to_string),
                disabled: false,
            });
        }
        groups.push(QuotaGroup {
            display_name: text(&raw_group.name).unwrap_or("Quota Group").to_string(),
            description: text(&raw_group.description).map(str::to_string),
            buckets,
        });
    }

    Ok(Snapshot {
        email: email.to_string(),
        plan_type: None,
        prompt_credits: None,
        models: Vec::new(),
        quota_groups: if groups.is_empty() {
            None
        } else {
            Some(groups)
        },
        default_model_id: None,
        source: Some("agy-usage".to_string()),
        fetched_at: Some(iso_from_ms(now_ms)),
    })
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageScore {
    /// Lowest live bucket; the account can run while this is > 0.
    pub fraction: f64,
    pub reset_ms: Option<i64>,
    pub window: Option<String>,
    pub group: Option<String>,
}

/// The binding bucket across every group. A group without a fraction is
/// unmetered and does not constrain the score.
pub fn usage_score(snapshot: &Snapshot) -> Option<UsageScore> {
    let mut worst: Option<(&QuotaGroup, &QuotaBucket)> = None;
    for group in snapshot.quota_groups.as_deref().unwrap_or_default() {
        for bucket in &group.buckets {
            if bucket.disabled {
                continue;
            }
            let Some(fraction) = bucket.remaining_fraction else {
                continue;
            };
            if worst.is_none_or(|(_, current)| {
                fraction < current.remaining_fraction.unwrap_or(f64::INFINITY)
            }) {
                worst = Some((group, bucket));
            }
        }
    }
    if let Some((group, bucket)) = worst {
        let model = snapshot
            .models
            .iter()
            .find(|model| model.group_name.as_deref() == Some(group.display_name.as_str()));
        return Some(UsageScore {
            fraction: bucket.remaining_fraction.unwrap_or(0.0),
            reset_ms: bucket
                .time_until_reset_ms
                .or_else(|| model.and_then(|m| m.time_until_reset_ms)),
            window: bucket.window.clone(),
            group: Some(group.display_name.clone()),
        });
    }

    let models: Vec<&ModelQuota> = snapshot
        .models
        .iter()
        .filter(|model| model.remaining_percentage.is_some())
        .collect();
    if let Some(min) = models.into_iter().min_by(|a, b| {
        a.remaining_percentage
            .unwrap_or(1.0)
            .total_cmp(&b.remaining_percentage.unwrap_or(1.0))
    }) {
        return Some(UsageScore {
            fraction: min.remaining_percentage.unwrap_or(0.0),
            reset_ms: min.time_until_reset_ms,
            window: None,
            group: min.group_name.clone(),
        });
    }

    if snapshot
        .quota_groups
        .as_ref()
        .is_some_and(|groups| !groups.is_empty())
    {
        return Some(UsageScore {
            fraction: 1.0,
            ..UsageScore::default()
        });
    }
    None
}
