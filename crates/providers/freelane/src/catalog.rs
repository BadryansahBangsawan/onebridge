//! Model discovery for both free pools (PRD §5.6.2).
//!
//! OpenCode's listing has no free marker, so its free pool is recognised by a built-in id
//! set plus any entry that marks itself `isFree`; Kilo's listing carries `isFree` and is
//! filtered by it.

use std::time::Duration;

use ob_core::{ChatError, Kind, Model, http::send_with_header_timeout};
use serde_json::Value;

use crate::chat::read_limited;

const MAX_LISTING_BODY: usize = 8 * 1024 * 1024;

/// OpenCode ids the free tier serves anonymously. The listing is the source of truth for
/// what exists; this set only separates free from paid, which the listing does not say.
pub(crate) const OPENCODE_FREE_FALLBACK: &[&str] = &[
    // PRD §6.1 snapshot.
    "big-pickle",
    "flint-40b-free",
    "hy4-flash-free",
    "iceman-free",
    // The bridge's current warning list (dsh-our-free-model channel pack).
    "space-bunny-free",
    "longcat-2.5-preview-free",
    "mimo-v2.6-flash-free",
    "mimo-v2.5-free",
    "deepseek-v4.1-flash-free",
    "glm-5.3-flash-free",
    "nemotron-3-ultra-free",
    "nemotron-3.5-lightning-free",
];

pub(crate) async fn fetch_opencode(
    client: &reqwest::Client,
    url: &str,
    header_timeout: Duration,
) -> Result<Vec<Model>, ChatError> {
    let entries = fetch_listing(client, url, header_timeout).await?;
    let mut models = Vec::new();
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        let free = entry.get("isFree").and_then(Value::as_bool) == Some(true)
            || OPENCODE_FREE_FALLBACK.contains(&id);
        if !free {
            continue;
        }
        models.push(model(
            format!("opencode/{id}"),
            &entry,
            entry.get("name").and_then(Value::as_str),
        ));
    }
    Ok(models)
}

pub(crate) async fn fetch_kilo(
    client: &reqwest::Client,
    url: &str,
    header_timeout: Duration,
) -> Result<Vec<Model>, ChatError> {
    let entries = fetch_listing(client, url, header_timeout).await?;
    let mut models = Vec::new();
    for entry in entries {
        if entry.get("isFree").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        models.push(model(
            id.to_string(),
            &entry,
            entry
                .get("name")
                .or_else(|| entry.get("display_name"))
                .and_then(Value::as_str),
        ));
    }
    Ok(models)
}

fn model(id: String, entry: &Value, display: Option<&str>) -> Model {
    let context = ["context_window", "context_length", "max_context_length"]
        .iter()
        .find_map(|field| entry.get(*field).and_then(Value::as_u64))
        .or_else(|| {
            entry
                .get("limit")
                .and_then(|limit| limit.get("context"))
                .and_then(Value::as_u64)
        })
        .and_then(|context| u32::try_from(context).ok());
    let mut caps = ob_core::Caps::default();
    caps.flags.insert("free".to_string(), Value::Bool(true));
    Model {
        id,
        display: display.map(str::to_string),
        context,
        caps,
    }
}

async fn fetch_listing(
    client: &reqwest::Client,
    url: &str,
    header_timeout: Duration,
) -> Result<Vec<Value>, ChatError> {
    let request = client
        .get(url)
        .header("accept", "application/json")
        .build()
        .map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("could not build the free lane catalog request: {error}"),
            )
        })?;
    let response = send_with_header_timeout(client, request, header_timeout).await?;
    let status = response.status().as_u16();
    let raw = read_limited(response, MAX_LISTING_BODY).await?;
    if !(200..300).contains(&status) {
        return Err(crate::error::map_upstream(
            status,
            &reqwest::header::HeaderMap::new(),
            &raw,
        ));
    }
    let value: Value = serde_json::from_slice(&raw).map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("free lane catalog returned malformed JSON: {error}"),
        )
        .with_code("malformed_response")
    })?;
    let entries = value
        .get("data")
        .or_else(|| value.get("models"))
        .unwrap_or(&value);
    Ok(entries.as_array().cloned().unwrap_or_default())
}
