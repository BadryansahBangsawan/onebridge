//! Catalog and quota from `fetchAvailableModels`, with `retrieveUserQuotaSummary` as the
//! weekly fallback (PRD §5.6.1). The catalog is advisory: a missing model costs one 404, not a
//! permanent block (`internal/handlers/chat/antigravity_quota.go`).

use ob_core::{Cap, Caps, ChatError, Kind, Model, Quota, QuotaBucket};
use serde_json::{Value, json};

use crate::{config::AntigravityConfig, model};

#[derive(Default)]
pub struct Available {
    pub models: Vec<Model>,
    pub quota: Vec<QuotaBucket>,
}

pub async fn fetch_available(
    client: &reqwest::Client,
    config: &AntigravityConfig,
    token: &str,
    project: &str,
    include_weekly_fallback: bool,
) -> Result<Available, ChatError> {
    let url = format!("{}/v1internal:fetchAvailableModels", config.prod_base);
    let mut body = serde_json::Map::new();
    if !project.is_empty() {
        body.insert("project".into(), Value::String(project.to_string()));
    }
    let (status, raw, value) = post(client, config, &url, token, Value::Object(body)).await?;
    if status != 200 {
        return Err(crate::error::from_upstream(status, raw.as_bytes()));
    }

    let mut available = Available::default();
    let mut quota_seen = 0usize;
    if let Some(models) = value.get("models").and_then(Value::as_object) {
        for (id, entry) in models {
            if !model::discoverable(id)
                || entry.get("isInternal").and_then(Value::as_bool) == Some(true)
                || entry.get("disabled").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            let display = entry
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::to_string);
            let vision = match entry.get("supportsImages").and_then(Value::as_bool) {
                Some(true) => Cap::Yes,
                Some(false) => Cap::No,
                None => Cap::Unknown,
            };
            let reasoning = match entry.get("supportsThinking").and_then(Value::as_bool) {
                Some(true) => Cap::Yes,
                Some(false) => Cap::No,
                None => Cap::Unknown,
            };
            available.models.push(Model {
                id: id.clone(),
                display,
                context: entry
                    .get("maxInputTokens")
                    .and_then(Value::as_u64)
                    .and_then(|tokens| u32::try_from(tokens).ok()),
                caps: Caps {
                    tools: Cap::Yes,
                    reasoning,
                    vision,
                    flags: Default::default(),
                },
            });
            if let Some(quota) = entry.get("quotaInfo")
                && let Some(bucket) = quota_bucket(id, quota, crate::credential::now_ms())
            {
                available.quota.push(bucket);
                quota_seen += 1;
            }
        }
    }
    available
        .models
        .sort_by(|left, right| left.id.cmp(&right.id));

    if include_weekly_fallback && quota_seen == 0 {
        match weekly_quota(client, config, token, project).await {
            Ok(weekly) => available.quota.extend(weekly),
            Err(error)
                if error.kind == Kind::Banned
                    || error.upstream_status == Some(401)
                    || error.code.as_deref() == Some("VALIDATION_REQUIRED") =>
            {
                return Err(error);
            }
            Err(_) => {}
        }
    }
    Ok(available)
}

pub async fn weekly_quota(
    client: &reqwest::Client,
    config: &AntigravityConfig,
    token: &str,
    project: &str,
) -> Result<Vec<QuotaBucket>, ChatError> {
    let url = format!("{}/v1internal:retrieveUserQuotaSummary", config.prod_base);
    let mut body = serde_json::Map::new();
    if !project.is_empty() {
        body.insert("project".into(), Value::String(project.to_string()));
    }
    let (status, raw, value) = post(client, config, &url, token, Value::Object(body)).await?;
    if status != 200 {
        if status == 401 || status == 403 {
            let mapped = crate::error::from_upstream(status, raw.as_bytes());
            if mapped.kind == Kind::Banned
                || status == 401
                || mapped.code.as_deref() == Some("VALIDATION_REQUIRED")
            {
                return Err(mapped);
            }
        }
        return Ok(Vec::new());
    }
    let groups = value.get("groups").and_then(Value::as_array).or_else(|| {
        value
            .get("quotaSummary")
            .and_then(|summary| summary.get("groups"))
            .and_then(Value::as_array)
    });
    let Some(groups) = groups else {
        return Ok(Vec::new());
    };
    let now_ms = crate::credential::now_ms();
    let mut buckets = Vec::new();
    for group in groups {
        let group_name = group
            .get("displayName")
            .or_else(|| group.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        for bucket in group
            .get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let window = bucket
                .get("window")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let label = format!(
                "{} {}",
                bucket
                    .get("bucketId")
                    .or_else(|| bucket.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                bucket
                    .get("displayName")
                    .or_else(|| bucket.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
            )
            .to_ascii_lowercase();
            let weekly = window == "weekly" || label.contains("weekly");
            let session = window == "5h"
                || window == "daily"
                || label.contains("five hour")
                || label.contains("5h")
                || label.contains("daily");
            if !weekly && !session {
                continue;
            }
            let disabled = bucket
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if disabled && weekly {
                continue;
            }
            let reset_at_ms = bucket
                .get("resetTime")
                .or_else(|| bucket.get("reset_time"))
                .and_then(Value::as_str)
                .and_then(crate::time::rfc3339_ms);
            let remaining = if disabled {
                0.0
            } else {
                match bucket
                    .get("remainingFraction")
                    .or_else(|| bucket.get("remaining_fraction"))
                    .and_then(Value::as_f64)
                {
                    Some(value) => value.clamp(0.0, 1.0),
                    None => match reset_at_ms {
                        // Proto3 JSON omits 0.0 float values: missing fraction with a future
                        // reset means exhausted, whereas neither means unmetered.
                        Some(reset) if reset > now_ms => 0.0,
                        _ => continue,
                    },
                }
            };
            buckets.push(QuotaBucket {
                bucket: if weekly { "week" } else { "5h" }.to_string(),
                group: (!group_name.is_empty()).then(|| group_name.clone()),
                remaining,
                total: None,
                reset_at_ms,
                synthetic: false,
            });
        }
    }
    Ok(buckets)
}

pub fn quota_from(available: Available) -> Quota {
    Quota {
        buckets: available.quota,
    }
}

fn quota_bucket(id: &str, quota: &Value, now_ms: i64) -> Option<QuotaBucket> {
    let reset_at_ms = quota
        .get("resetTime")
        .or_else(|| quota.get("reset_time"))
        .and_then(Value::as_str)
        .and_then(crate::time::rfc3339_ms);
    let fraction = quota
        .get("remainingFraction")
        .or_else(|| quota.get("remaining_fraction"))
        .and_then(Value::as_f64);
    // A missing fraction with a reset still in the future means zero: this is how the backend
    // reports an exhausted model (9router `RefreshAntigravityQuota`).
    let remaining = match fraction {
        Some(value) => value.clamp(0.0, 1.0),
        None => match reset_at_ms {
            Some(reset) if reset > now_ms => 0.0,
            _ => return None,
        },
    };
    Some(QuotaBucket {
        bucket: id.to_string(),
        group: None,
        remaining,
        total: None,
        reset_at_ms,
        synthetic: false,
    })
}

async fn post(
    client: &reqwest::Client,
    config: &AntigravityConfig,
    url: &str,
    token: &str,
    body: Value,
) -> Result<(u16, String, Value), ChatError> {
    let request = client
        .post(url)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::USER_AGENT, config.user_agent())
        .header("X-Client-Name", "antigravity")
        .header("X-Client-Version", &config.version)
        .json(&body)
        .build()
        .map_err(ob_core::http::from_reqwest_error)?;
    let response =
        ob_core::http::send_with_header_timeout(client, request, config.http.header_timeout)
            .await?;
    let status = response.status().as_u16();
    let text = tokio::time::timeout(config.http.idle_timeout, response.text())
        .await
        .map_err(|_| ChatError::new(Kind::Upstream, "Antigravity catalog body timed out"))?
        .map_err(ob_core::http::from_reqwest_error)?;
    let value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "body": text }));
    Ok((status, text, value))
}
