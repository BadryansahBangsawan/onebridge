//! The live model registry (`otAQ7b`) and quota (`qpEbW` + the usage GraphQL pools).
//!
//! Sources: gsb `client.go:1266` (`AvailableModels`), `client.go:1434` (`GetQuota`) and
//! `models.go:142` (thinking policy). Capabilities the registry does not publish stay
//! `Cap::Unknown`; PRD §5.6.2 forbids guessing them from a model name.

use std::{
    sync::atomic::{AtomicI64, Ordering},
    time::Duration,
};

use ob_core::{Cap, Caps, ChatError, Kind, Model, Quota, QuotaBucket};
use serde_json::Value;
use wreq::Client;

use crate::{
    bootstrap::{BatchRequest, batch_call},
    client::{
        ACCEPT_LANGUAGE_VALUE, RequestKind, SEC_CH_UA, SEC_CH_UA_ARCH, SEC_CH_UA_BITNESS,
        SEC_CH_UA_FULL_VERSION_LIST, SEC_CH_UA_PLATFORM, SEC_CH_UA_PLATFORM_VERSION, USER_AGENT,
        orig_headers_for,
    },
    config::GeminiConfig,
    cookies::{Jar, Tokens},
    error::{account_status_code, classify_account_status},
    time::parse_rfc3339_ms,
};

pub const MODELS_RPC: &str = "otAQ7b";
pub const QUOTA_RPC: &str = "qpEbW";
/// gsb's Flash and Advanced quota payloads (`client.go:38`).
pub const QUOTA_PAYLOAD_FLASH: &str = "[[[1,11],[2,11],[6,11]]]";
pub const QUOTA_PAYLOAD_ADVANCED: &str = "[[[1,4],[6,6],[1,15]]]";
const FIVE_HOURS_DEFAULT_TOTAL: f64 = 2400.0;
const WEEKLY_DEFAULT_TOTAL: f64 = 48_384.0;
const GRAPHQL_SIGNATURE: &str = "2/eV2urSc0npZclHCYNGf6nOVD14WHCs52VfsJoHiZgEs=";
const GRAPHQL_VARIABLES: &str = r#"{"g1Request":{"entrypoints":["GEMINI_USAGE_SETTINGS_UPGRADE_BANNER","GEMINI_USAGE_SETTINGS_AI_CREDITS_UPSELL_CARD","GEMINI_USAGE_SETTINGS_UPGRADE_AND_CREDITS_BANNER"]},"workspaceRequest":{"surface":"GEMINI_CHAT_USAGE_LIMITS_UPSELL"}}"#;

/// One registry entry. Kept beyond the public [`Model`] because `StreamGenerate` needs the
/// registry id, capacity and model number to build its model header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub display: String,
    pub description: String,
    pub aliases: Vec<String>,
    pub model_number: i32,
    pub capacity: i32,
    pub capacity_field: i32,
    /// `Some(vec![])` means the registry published a policy and left this model out (it
    /// cannot think); `None` means the registry carried no policy at all.
    pub thinking_levels: Option<Vec<String>>,
}

impl ModelInfo {
    pub fn to_model(&self) -> Model {
        let caps = Caps {
            // The registry publishes thinking levels, not a tools/vision flag. Unknown stays
            // unknown (PRD §5.6.2).
            tools: Cap::Unknown,
            vision: Cap::Unknown,
            reasoning: match &self.thinking_levels {
                Some(levels) if levels.is_empty() => Cap::No,
                Some(_) => Cap::Yes,
                None => Cap::Unknown,
            },
            flags: Default::default(),
        };
        Model {
            id: self.name.clone(),
            display: Some(self.display.clone()),
            context: None,
            caps,
        }
    }

    /// Case-insensitive match against every name a client may use (`MatchesModel`).
    pub fn matches(&self, wanted: &str) -> bool {
        let wanted = wanted.trim();
        self.name.eq_ignore_ascii_case(wanted)
            || self.id.eq_ignore_ascii_case(wanted)
            || self.display.eq_ignore_ascii_case(wanted)
            || self
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(wanted))
    }

    /// `gemini-auto` picks a backing model per request; that is its documented behaviour, not
    /// a downgrade.
    pub fn is_router_tier(&self) -> bool {
        std::iter::once(&self.name)
            .chain(std::iter::once(&self.display))
            .chain(self.aliases.iter())
            .any(|name| {
                name.to_ascii_lowercase()
                    .split('-')
                    .any(|segment| segment == "auto")
            })
    }

    /// The served model label normalized to a OneBridge model id (`"4 Argon"` →
    /// `"gemini-4-argon"`). Used for `ChatEvent::Start` and identity checks.
    pub fn served_label_id(label: &str) -> String {
        let slug = label
            .trim()
            .to_ascii_lowercase()
            .replace(char::is_whitespace, "-");
        format!("gemini-{slug}")
    }
}

/// Fetches and parses the registry. A 1016 refresh is handled by the caller (it re-bootstraps
/// and calls again), matching gsb's one retry.
pub async fn fetch_models(
    client: &Client,
    config: &GeminiConfig,
    jar: &mut Jar,
    tokens: &Tokens,
    auth_user: u32,
    req_id: i64,
) -> Result<Vec<ModelInfo>, ChatError> {
    let payload = batch_call(
        client,
        config,
        jar,
        tokens,
        BatchRequest {
            rpc_id: MODELS_RPC,
            payload: "[]",
            auth_user,
            req_id,
            source_path: None,
        },
    )
    .await?;
    if let Some(error) = classify_account_status(account_status_code(&payload)) {
        return Err(error);
    }
    parse_models(&payload)
}

/// Derives `(capacity, capacity_field)` from `otAQ7b` field 16 (`tierFlags`) and field 17
/// (`capFlags`), matching gsb `ComputeCapacity` (`internal/gemini/models.go:329`).
pub fn compute_capacity(tier_flags: &[i32], cap_flags: &[i32]) -> (i32, i32) {
    if tier_flags.contains(&21) {
        return (1, 13);
    }
    if tier_flags.contains(&22) {
        return (2, 13);
    }
    if cap_flags.contains(&115) {
        return (4, 12);
    }
    if tier_flags.contains(&16) || cap_flags.contains(&106) {
        return (3, 12);
    }
    if tier_flags.contains(&8) || cap_flags.contains(&19) {
        return (2, 12);
    }
    (1, 12)
}

/// Parses the `otAQ7b` payload. `p[15]` is the model list, `p[16]/p[17]` the tier flags and
/// `p[24]` the thinking policy (`client.go:1360`).
pub fn parse_models(payload: &Value) -> Result<Vec<ModelInfo>, ChatError> {
    let array = payload
        .as_array()
        .ok_or_else(|| malformed("model registry is not an array"))?;
    if array.len() <= 15 {
        return Err(malformed("model registry has no model list"));
    }
    let raw_models = array[15]
        .as_array()
        .ok_or_else(|| malformed("model registry list is not an array"))?;
    if raw_models.is_empty() {
        return Err(malformed("model registry list is empty"));
    }
    if let Some(v) = array.get(16)
        && !v.is_null()
        && !v.is_array()
    {
        return Err(malformed("model registry tier flags are not an array"));
    }
    if let Some(v) = array.get(17)
        && !v.is_null()
        && !v.is_array()
    {
        return Err(malformed("model registry cap flags are not an array"));
    }
    let tier_flags = ints(array.get(16));
    let cap_flags = ints(array.get(17));
    let (capacity, capacity_field) = compute_capacity(&tier_flags, &cap_flags);
    let policy = parse_thinking_policy(array.get(24));
    let policy_known = !policy.is_empty();

    let mut models = Vec::with_capacity(raw_models.len());
    for raw in raw_models {
        let md = raw
            .as_array()
            .ok_or_else(|| malformed("model registry entry is not an array"))?;
        let id = md
            .first()
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| malformed("model registry entry has no id"))?
            .to_string();
        let category = string_at(md, 1)
            .or_else(|| string_at(md, 10))
            .unwrap_or_default();
        let display = string_at(md, 11)
            .or_else(|| string_at(md, 19))
            .or_else(|| string_at(md, 1))
            .unwrap_or_default();
        let description = string_at(md, 12)
            .or_else(|| string_at(md, 2))
            .unwrap_or_default();
        let model_number = int_at(md, 17).or_else(|| int_at(md, 9)).unwrap_or(1);
        let (name, mut aliases) = registry_names(&id, &category, &display, &description);
        // The bare registry id stays reachable as `gemini-<id>` too (the id itself already
        // matches through `ModelInfo::id`).
        let registry_alias = format!("gemini-{id}");
        if registry_alias != name && !aliases.contains(&registry_alias) {
            aliases.push(registry_alias);
        }
        let thinking_levels = if policy_known {
            Some(policy.get(&model_number).cloned().unwrap_or_default())
        } else {
            None
        };
        models.push(ModelInfo {
            id,
            name,
            display: if display.is_empty() {
                category.clone()
            } else {
                display
            },
            description,
            aliases,
            model_number,
            capacity,
            capacity_field,
            thinking_levels,
        });
    }
    Ok(models)
}

/// `ParseThinkingPolicy`: `policy[1]` is `[[[?, modelNumber], [levels]]]`, enum 1=low,
/// 4=medium, 2=high.
fn parse_thinking_policy(policy: Option<&Value>) -> std::collections::HashMap<i32, Vec<String>> {
    let mut out = std::collections::HashMap::new();
    let Some(rows) = policy.and_then(Value::as_array) else {
        return out;
    };
    if rows.len() < 2 {
        return out;
    }
    let Some(entries) = rows[1].as_array() else {
        return out;
    };
    for entry in entries {
        let Some(entry) = entry.as_array() else {
            continue;
        };
        let Some(descriptor) = entry.first().and_then(Value::as_array) else {
            continue;
        };
        let Some(model_number) = int_at(descriptor, 1) else {
            continue;
        };
        let Some(level_rows) = entry.get(1).and_then(Value::as_array) else {
            continue;
        };
        let mut levels = Vec::new();
        for row in level_rows {
            let Some(row) = row.as_array() else {
                continue;
            };
            match int_at(row, 0) {
                Some(1) => levels.push("low".to_string()),
                Some(4) => levels.push("medium".to_string()),
                Some(2) => levels.push("high".to_string()),
                _ => {}
            }
        }
        if !levels.is_empty() {
            out.insert(model_number, levels);
        }
    }
    out
}

/// A qpEbW bucket before it is folded into the 5 h / weekly windows.
#[derive(Clone, Debug, Default)]
struct ExactBucket {
    total: f64,
    remaining: f64,
    reset_at_ms: Option<i64>,
}

/// Quota from qpEbW, then the usage GraphQL pools when they answer. A failure of the
/// GraphQL enrichment keeps the qpEbW buckets, exactly as gsb does.
pub async fn fetch_quota(
    client: &Client,
    config: &GeminiConfig,
    jar: &mut Jar,
    tokens: &Tokens,
    auth_user: u32,
    req_counter: &AtomicI64,
) -> Result<Quota, ChatError> {
    let mut exact_5h = ExactBucket::default();
    let mut exact_week = ExactBucket::default();
    let mut saw_base = false;
    let mut last_error = None;

    for payload in [QUOTA_PAYLOAD_FLASH, QUOTA_PAYLOAD_ADVANCED] {
        let req_id = req_counter.fetch_add(100_000, Ordering::Relaxed) + 100_000;
        match batch_call(
            client,
            config,
            jar,
            tokens,
            BatchRequest {
                rpc_id: QUOTA_RPC,
                payload,
                auth_user,
                req_id,
                source_path: None,
            },
        )
        .await
        {
            Ok(value) => {
                saw_base = true;
                absorb_quota_items(&value, &mut exact_5h, &mut exact_week);
            }
            Err(error) => last_error = Some(error),
        }
    }
    let pools = fetch_usage_pools(client, config, jar, auth_user).await;

    if pools.is_none() && !saw_base {
        if let Some(error) = last_error {
            return Err(error);
        }
        return Ok(Quota::default());
    }

    let mut buckets = Vec::new();
    if let Some((five_h_used, five_h_reset)) = pools.as_ref().and_then(|p| p.five_h.as_ref()) {
        let total = if exact_5h.total > 0.0 {
            exact_5h.total
        } else {
            FIVE_HOURS_DEFAULT_TOTAL
        };
        let remaining = (1.0 - five_h_used).clamp(0.0, 1.0);
        buckets.push(QuotaBucket {
            bucket: "5h".to_string(),
            group: None,
            remaining,
            total: Some(total),
            reset_at_ms: five_h_reset.or(exact_5h.reset_at_ms),
            synthetic: false,
        });
    } else if exact_5h.total > 0.0 {
        buckets.push(QuotaBucket {
            bucket: "5h".to_string(),
            group: None,
            remaining: (exact_5h.remaining / exact_5h.total).clamp(0.0, 1.0),
            total: Some(exact_5h.total),
            reset_at_ms: exact_5h.reset_at_ms,
            synthetic: false,
        });
    }
    if let Some((week_used, week_reset)) = pools.as_ref().and_then(|p| p.week.as_ref()) {
        let total = if exact_week.total > 0.0 {
            exact_week.total
        } else {
            WEEKLY_DEFAULT_TOTAL
        };
        let remaining = (1.0 - week_used).clamp(0.0, 1.0);
        buckets.push(QuotaBucket {
            bucket: "week".to_string(),
            group: None,
            remaining,
            total: Some(total),
            reset_at_ms: week_reset.or(exact_week.reset_at_ms),
            synthetic: false,
        });
    } else if exact_week.total > 0.0 {
        buckets.push(QuotaBucket {
            bucket: "week".to_string(),
            group: None,
            remaining: (exact_week.remaining / exact_week.total).clamp(0.0, 1.0),
            total: Some(exact_week.total),
            reset_at_ms: exact_week.reset_at_ms,
            synthetic: false,
        });
    }
    // The weekly pool also caps the 5 h window: gsb lowers the 5 h remaining to it.
    if buckets.len() == 2 && buckets[1].remaining < buckets[0].remaining {
        buckets[0].remaining = buckets[1].remaining;
    }
    Ok(Quota { buckets })
}

fn absorb_quota_items(value: &Value, exact_5h: &mut ExactBucket, exact_week: &mut ExactBucket) {
    let Some(items) = value
        .as_array()
        .and_then(|array| array.first())
        .and_then(Value::as_array)
    else {
        return;
    };
    for item in items {
        let Some(item) = item.as_array() else {
            continue;
        };
        if item.len() < 6 {
            continue;
        }
        let total = item[4].as_f64().unwrap_or(0.0);
        let remaining = item[5].as_f64().unwrap_or(0.0);
        if total <= 0.0 {
            // total 0 / remaining 0 means unlimited in gsb; nothing to gate.
            continue;
        }
        let reset_at_ms = item
            .get(3)
            .and_then(Value::as_array)
            .and_then(|reset| reset.first())
            .and_then(Value::as_f64)
            .filter(|seconds| *seconds > 0.0)
            .map(|seconds| (seconds * 1000.0) as i64);
        // gsb classifies a bucket by its total: > 5000 is the weekly pool.
        let target = if total > 5000.0 {
            &mut *exact_week
        } else {
            &mut *exact_5h
        };
        if target.total == 0.0 || remaining < target.remaining {
            *target = ExactBucket {
                total,
                remaining,
                reset_at_ms,
            };
        }
    }
}

#[derive(Default)]
struct Pools {
    five_h: Option<(f64, Option<i64>)>,
    week: Option<(f64, Option<i64>)>,
}

/// The usage GraphQL query behind the Settings → Usage banner. It is the only source of the
/// true 5 h / weekly percentages; without it, quota falls back to the rounded qpEbW counts.
async fn fetch_usage_pools(
    client: &Client,
    config: &GeminiConfig,
    jar: &mut Jar,
    auth_user: u32,
) -> Option<Pools> {
    let auth_user_str = auth_user.to_string();
    let mut params = vec![
        ("query_signature", GRAPHQL_SIGNATURE),
        ("variables", GRAPHQL_VARIABLES),
    ];
    if auth_user > 0 {
        params.push(("authuser", &auth_user_str));
    }
    let url = format!(
        "{}?{}",
        config.graphql_url(),
        crate::request::encode_query(&params)
    );
    let request = client
        .get(url)
        .orig_headers(orig_headers_for(RequestKind::Cors))
        .header("x-same-domain", "1")
        .header("cookie", jar.header())
        .header("accept", "application/json")
        .header("user-agent", USER_AGENT)
        .header("origin", config.base_url.clone())
        .header("accept-language", ACCEPT_LANGUAGE_VALUE)
        .header("accept-encoding", "gzip, deflate, br, zstd")
        .header("sec-ch-ua", SEC_CH_UA)
        .header("sec-ch-ua-mobile", "?0")
        .header("sec-ch-ua-full-version-list", SEC_CH_UA_FULL_VERSION_LIST)
        .header("sec-ch-ua-arch", SEC_CH_UA_ARCH)
        .header("sec-ch-ua-platform-version", SEC_CH_UA_PLATFORM_VERSION)
        .header("sec-ch-ua-model", "\"\"")
        .header("sec-ch-ua-bitness", SEC_CH_UA_BITNESS)
        .header("sec-ch-ua-wow64", "?0")
        .header("sec-ch-ua-platform", SEC_CH_UA_PLATFORM)
        .header("sec-fetch-site", "same-origin")
        .header("sec-fetch-mode", "cors")
        .header("sec-fetch-dest", "empty")
        .header(
            "referer",
            format!("{}{}", config.base_url, config.source_path(auth_user)),
        )
        .header("priority", "u=1, i")
        .timeout(Duration::from_secs(10));
    let response = request.send().await.ok()?;
    let set_cookies: Vec<String> = response
        .headers()
        .get_all(wreq::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok().map(str::to_string))
        .collect();
    if !set_cookies.is_empty() {
        jar.absorb_set_cookie(&set_cookies, std::time::SystemTime::now());
    }
    if response.status().as_u16() != 200 {
        return None;
    }
    let body = response.text().await.ok()?;
    parse_usage_pools(&body)
}

fn parse_usage_pools(body: &str) -> Option<Pools> {
    let body = body.trim();
    let body = body.strip_prefix(")]}'").unwrap_or(body).trim();
    let value: Value = serde_json::from_str(body).ok()?;
    let chunks: Vec<&Value> = match &value {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut pools = Pools::default();
    for chunk in chunks {
        let Some(list) = chunk
            .pointer("/data/viewer/rpcs/getUsageInfo/pools")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for pool in list {
            let kind = pool
                .get("poolType")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let used = pool
                .get("percentageUsed")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                / 100.0;
            let reset = pool
                .pointer("/gxu/windowRefreshesAt")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_ms);
            match kind {
                "GXU_FIVE_HOURLY" => pools.five_h = Some((used, reset)),
                "GXU_WEEKLY" => pools.week = Some((used, reset)),
                _ => {}
            }
        }
    }
    if pools.five_h.is_none() && pools.week.is_none() {
        return None;
    }
    Some(pools)
}

fn malformed(message: &str) -> ChatError {
    ChatError::new(Kind::Upstream, format!("gemini {message}"))
        .with_code("model_discovery_error")
        .with_status(502)
}

fn string_at(array: &[Value], index: usize) -> Option<String> {
    array
        .get(index)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn int_at(array: &[Value], index: usize) -> Option<i32> {
    array.get(index).and_then(|value| {
        value
            .as_i64()
            .or_else(|| value.as_f64().map(|number| number as i64))
            .map(|number| number as i32)
    })
}

fn ints(value: Option<&Value>) -> Vec<i32> {
    value
        .and_then(Value::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(|value| value.as_i64().map(|number| number as i32))
                .collect()
        })
        .unwrap_or_default()
}

/// The published id and aliases of one registry entry, as gsb derives them
/// (`client.go` `registryModelNames`). The category holds the short tier name ("Carbon") and
/// the description the versioned product name ("4 Carbon"); the versioned spelling is the id,
/// because 9router and omp call `gsb/gemini-4-carbon` (PRD §6.1), and the short spelling stays
/// an alias. The display slug ("gemini-most-complex-work") is an alias as well.
fn registry_names(
    id: &str,
    category: &str,
    display: &str,
    description: &str,
) -> (String, Vec<String>) {
    let category_slug = slug(category);
    let mut name = if category_slug.is_empty() {
        format!("gemini-{id}")
    } else {
        format!("gemini-{category_slug}")
    };
    let mut aliases = Vec::new();
    let registry_key = format!("gemini-{id}");
    // gsb `DocumentedModelKeys`: description, display, then the name; the first usable key wins.
    let documented = [description, display, name.as_str()]
        .into_iter()
        .filter_map(documented_key)
        .find(|key| *key != registry_key);
    if let Some(key) = documented
        && key != name
    {
        aliases.push(std::mem::replace(&mut name, key));
    }
    let display_slug = slug(display);
    if !display_slug.is_empty() {
        let alias = format!("gemini-{display_slug}");
        if alias != name && !aliases.contains(&alias) {
            aliases.push(alias);
        }
    }
    (name, aliases)
}

/// `"4 Carbon"` → `gemini-4-carbon`; a leading "gemini" is not repeated.
fn documented_key(raw: &str) -> Option<String> {
    let slug = slug(raw);
    let slug = slug
        .strip_prefix("gemini")
        .unwrap_or(&slug)
        .trim_start_matches('-');
    (!slug.is_empty()).then(|| format!("gemini-{slug}"))
}

fn slug(value: &str) -> String {
    value
        .trim()
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    fn registry_payload() -> Value {
        let models = json!([
            [
                "954c0abcba24364",
                "4 Hydrogen",
                "",
                "",
                "",
                "",
                "",
                "",
                "",
                4,
                "",
                "4 Hydrogen",
                "4 Hydrogen",
                "",
                "",
                "",
                "",
                4
            ],
            [
                "1111222233334444",
                "Auto",
                "",
                "",
                "",
                "",
                "",
                "",
                "",
                1,
                "",
                "Auto — adapts to your needs",
                "",
                "",
                "",
                "",
                "",
                1
            ],
            [
                "aaaabbbbccccdddd",
                "Lite",
                "",
                "",
                "",
                "",
                "",
                "",
                "",
                2,
                "",
                "Lite",
                "",
                "",
                "",
                "",
                "",
                2
            ]
        ]);
        let policy = json!([null, [[[0, 4], [[1], [4], [2]]], [[0, 2], [[1]]]]]);
        let mut array = vec![Value::Null; 25];
        array[14] = json!(1000);
        array[15] = models;
        array[16] = json!([]);
        array[17] = json!([]);
        array[24] = policy;
        Value::Array(array)
    }

    #[test]
    fn registry_entries_become_onebridge_models() {
        let models = parse_models(&registry_payload()).unwrap();
        assert_eq!(models.len(), 3);
        let hydrogen = &models[0];
        assert_eq!(hydrogen.id, "954c0abcba24364");
        assert_eq!(hydrogen.name, "gemini-4-hydrogen");
        assert_eq!(hydrogen.display, "4 Hydrogen");
        assert!(!hydrogen.matches("gsb/gemini-4-hydrogen"));
        assert!(hydrogen.matches("gemini-4-hydrogen"));
        assert!(hydrogen.matches("954c0abcba24364"));
        assert_eq!(
            hydrogen.thinking_levels,
            Some(vec!["low".into(), "medium".into(), "high".into()])
        );
        let model = hydrogen.to_model();
        assert_eq!(model.id, "gemini-4-hydrogen");
        assert_eq!(model.caps.reasoning, Cap::Yes);
        assert_eq!(model.caps.tools, Cap::Unknown);

        let lite = &models[2];
        assert_eq!(lite.thinking_levels, Some(vec!["low".into()]));
        let auto = &models[1];
        assert!(auto.is_router_tier());
        assert!(!hydrogen.is_router_tier());
    }

    /// gsb `registry_names_test.go`: the category keeps the short tier name ("Carbon") while the
    /// description carries the versioned product name ("4 Carbon"). gsb publishes the versioned
    /// spelling as the id and keeps the short one as an alias; 9router and omp call
    /// `gsb/gemini-4-carbon` (PRD §6.1), so OneBridge must resolve the same ids.
    /// (registry id, category, display, description, expected name, expected aliases)
    type NameCase = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static [&'static str],
    );

    #[test]
    fn registry_names_follow_gsb_versioned_ids() {
        let cases: [NameCase; 6] = [
            (
                "95a4c0abcba24364",
                "Carbon",
                "Most complex work",
                "4 Carbon",
                "gemini-4-carbon",
                &["gemini-carbon", "gemini-most-complex-work"],
            ),
            (
                "56fdd199312815e2",
                "4 Hydrogen",
                "Everyday help",
                "4 Hydrogen",
                "gemini-4-hydrogen",
                &["gemini-everyday-help"],
            ),
            (
                "e6fa609c3fa255c0",
                "Pro",
                "Detailed research",
                "3.1 Pro",
                "gemini-3.1-pro",
                &["gemini-pro", "gemini-detailed-research"],
            ),
            (
                "8c46e95b1a07cecc",
                "Flash-Lite",
                "Quick answers",
                "3.5 Flash-Lite",
                "gemini-3.5-flash-lite",
                &["gemini-flash-lite", "gemini-quick-answers"],
            ),
            (
                "abc123",
                "3.7 Flash",
                "3.7 Flash",
                "",
                "gemini-3.7-flash",
                &[],
            ),
            ("deadbeef", "", "", "", "gemini-deadbeef", &[]),
        ];
        for (id, category, display, description, want_name, want_aliases) in cases {
            let (name, aliases) = registry_names(id, category, display, description);
            assert_eq!(name, want_name, "{category:?}/{description:?}");
            assert_eq!(
                aliases,
                want_aliases.to_vec(),
                "{category:?}/{description:?}"
            );
        }
    }

    #[test]
    fn a_versioned_entry_parses_and_still_matches_its_short_name() {
        let mut entry = vec![Value::String(String::new()); 18];
        entry[0] = json!("95a4c0abcba24364");
        entry[1] = json!("Carbon");
        entry[11] = json!("Most complex work");
        entry[12] = json!("4 Carbon");
        entry[17] = json!(3);
        let mut array = vec![Value::Null; 25];
        array[15] = json!([entry]);
        let models = parse_models(&Value::Array(array)).unwrap();
        let carbon = &models[0];
        assert_eq!(carbon.name, "gemini-4-carbon");
        assert_eq!(carbon.to_model().id, "gemini-4-carbon");
        for wanted in [
            "gemini-4-carbon",
            "gemini-carbon",
            "gemini-most-complex-work",
            "95a4c0abcba24364",
        ] {
            assert!(carbon.matches(wanted), "{wanted}");
        }
    }

    #[test]
    fn the_auto_tier_stays_a_router_tier_under_its_versioned_name() {
        let (name, aliases) = registry_names("auto1", "Auto", "Auto", "Adapts to your needs");
        assert_eq!(name, "gemini-adapts-to-your-needs");
        let auto = ModelInfo {
            id: "auto1".into(),
            name,
            display: "Auto".into(),
            description: "Adapts to your needs".into(),
            aliases,
            model_number: 1,
            capacity: 1,
            capacity_field: 12,
            thinking_levels: None,
        };
        assert!(auto.matches("gemini-auto"));
        assert!(auto.is_router_tier());
    }

    #[test]
    fn missing_or_empty_registry_is_a_clean_error() {
        let mut payload = registry_payload();
        payload.as_array_mut().unwrap()[15] = json!([]);
        assert_eq!(
            parse_models(&payload).unwrap_err().code.as_deref(),
            Some("model_discovery_error")
        );
        assert!(parse_models(&json!({})).is_err());
    }

    #[test]
    fn account_verdicts_stop_a_registry_sync() {
        let mut payload = registry_payload();
        payload.as_array_mut().unwrap()[14] = json!(1016);
        assert_eq!(
            parse_models(&payload).unwrap().len(),
            3,
            "parse_models itself does not classify; fetch_models does"
        );
        assert_eq!(classify_account_status(1016).unwrap().kind, Kind::Auth);
    }

    #[test]
    fn quota_pools_parse_percentages_and_resets() {
        let body = r#")]}'
[{"data":{"viewer":{"rpcs":{"getUsageInfo":{"pools":[
 {"poolType":"GXU_FIVE_HOURLY","percentageUsed":25,"gxu":{"windowRefreshesAt":"2026-12-07T12:00:00Z"}},
 {"poolType":"GXU_WEEKLY","percentageUsed":80,"gxu":{"windowRefreshesAt":"2026-12-08T12:00:00Z"}}
]}}}}}]"#;
        let pools = parse_usage_pools(body).unwrap();
        assert_eq!(pools.five_h.as_ref().unwrap().0, 0.25);
        assert_eq!(pools.five_h.as_ref().unwrap().1, Some(1_796_644_800_000));
        assert_eq!(pools.week.as_ref().unwrap().0, 0.8);
        assert!(parse_usage_pools("no pools").is_none());
    }

    #[test]
    fn quota_items_are_classified_by_total_size() {
        let payload = json!([[
            [["a", 11], null, 20.0, [1_796_644_800], 2400, 500],
            [["a", 4], null, 10.0, [1_796_644_800], 48384, 40000],
            [["a", 15], null, 0.0, null, 0, 0]
        ]]);
        let mut five = ExactBucket::default();
        let mut week = ExactBucket::default();
        absorb_quota_items(&payload, &mut five, &mut week);
        assert_eq!(five.total, 2400.0);
        assert_eq!(five.remaining, 500.0);
        assert_eq!(week.total, 48384.0);
        assert_eq!(week.remaining, 40000.0);
    }

    #[test]
    fn compute_capacity_maps_every_gsb_tier_and_cap_flag() {
        let cases: &[(&[i32], &[i32], i32, i32)] = &[
            (&[21], &[115], 1, 13),
            (&[22], &[115], 2, 13),
            (&[16], &[115], 4, 12),
            (&[16], &[], 3, 12),
            (&[], &[106], 3, 12),
            (&[8], &[], 2, 12),
            (&[], &[19], 2, 12),
            (&[], &[], 1, 12),
        ];
        for (tier_flags, cap_flags, want_cap, want_field) in cases {
            let mut payload = registry_payload();
            payload.as_array_mut().unwrap()[16] = json!(tier_flags);
            payload.as_array_mut().unwrap()[17] = json!(cap_flags);
            let models = parse_models(&payload).unwrap();
            assert_eq!(
                (models[0].capacity, models[0].capacity_field),
                (*want_cap, *want_field),
                "tier={tier_flags:?} cap={cap_flags:?}"
            );
        }
    }
}
