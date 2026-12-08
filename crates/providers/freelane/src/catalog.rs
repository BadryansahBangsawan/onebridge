//! Model discovery and capability baseline for the free lane (PRD §5.6.2).
//!
//! OpenCode's listing has no free marker, so its free pool is recognised by OFM's
//! `isFreeLane` rule (`ALWAYS_FREE` + `(?:^|[-_])free(?:$|[-_.])`) plus any entry marked
//! `isFree`; Kilo's listing carries `isFree` and supports conditional `ETag`/`304` rounds.

use std::{collections::HashSet, time::Duration};

use ob_core::{Cap, ChatError, Kind, Model, http::send_with_header_timeout};
use serde_json::Value;

use crate::{
    chat::read_limited,
    opencode::{ANONYMOUS_KEY, sanitized_user_agent},
};

const MAX_LISTING_BODY: usize = 8 * 1024 * 1024;

/// Free-tier OpenCode ids that do not carry a `-free` token (`src/catalog.js:24`).
const ALWAYS_FREE: &[&str] = &["big-pickle", "union-alpha", "space-bunny-free"];

/// Strips a trailing `(<level>)` thinking suffix (OFM `baseModelId`, `src/upstream.js:200`).
pub(crate) fn split_effort_suffix(model: &str) -> (&str, Option<&str>) {
    let trimmed = model.trim();
    if let Some(without_close) = trimmed.strip_suffix(')')
        && let Some(open) = without_close.rfind('(')
    {
        let level = without_close[open + 1..].trim();
        let base = without_close[..open].trim();
        if !base.is_empty() && !level.is_empty() && !level.contains(['(', ')']) {
            return (base, Some(level));
        }
    }
    (trimmed, None)
}

/// Returns true when a bare model id (no `/`) belongs to OpenCode's anonymous free pool
/// (OFM `isFreeLane`, `src/catalog.js:291-295`).
pub(crate) fn is_opencode_free_id(id: &str) -> bool {
    let (base, _) = split_effort_suffix(id);
    if base.is_empty() || base.contains('/') {
        return false;
    }
    ALWAYS_FREE.contains(&base) || has_free_token(base)
}

/// Returns true when a namespaced (`org/model`) id carries Kilo's free suffix (`:free` or
/// `/free`, e.g. `kilo-auto/free`, `openrouter/free`, `nvidia/nemotron-3-ultra-550b-a55b:free`).
pub(crate) fn is_kilo_free_id(id: &str) -> bool {
    let (base, _) = split_effort_suffix(id);
    base.contains('/') && (base.ends_with(":free") || base.ends_with("/free"))
}

/// Matches OFM's `/(?:^|[-_])free(?:$|[-_.])/` without pulling in a regex engine.
fn has_free_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    let needle = b"free";
    if bytes.len() < needle.len() {
        return false;
    }
    for start in 0..=bytes.len() - needle.len() {
        if &bytes[start..start + needle.len()] != needle {
            continue;
        }
        let left_ok = start == 0 || matches!(bytes[start - 1], b'-' | b'_');
        let end = start + needle.len();
        let right_ok = end == bytes.len() || matches!(bytes[end], b'-' | b'_' | b'.');
        if left_ok && right_ok {
            return true;
        }
    }
    false
}

/// Whether `id` carries a `-vl` / `_vl` vision-language segment (`src/catalog.js:380`).
fn has_vl_token(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    for start in 0..=bytes.len() - 2 {
        if &bytes[start..start + 2] != b"vl" {
            continue;
        }
        let left_ok = start == 0 || matches!(bytes[start - 1], b'-' | b'_');
        let end = start + 2;
        let right_ok = end == bytes.len() || matches!(bytes[end], b'-' | b'_' | b'.');
        if left_ok && right_ok {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy)]
struct LocalCaps {
    vision: bool,
    reasoning: bool,
    context_window: u32,
    max_output: u32,
    /// When true, `context_window` is a continuity ceiling (`min`, not `max`; OFM #744).
    ceiling: bool,
}

fn opencode_local_caps(base: &str) -> Option<LocalCaps> {
    // Exact-id overrides (`FREE_ID_OVERRIDES` in `src/catalog.js:178-263`).
    let exact = match base {
        "deepseek-v4.1-flash-free" | "glm-5.3-flash-free" => Some(LocalCaps {
            vision: true,
            reasoning: true,
            context_window: 200_000,
            max_output: 32_000,
            ceiling: true,
        }),
        "nemotron-3.5-super-vl-free" | "pulse-alpha-free" => Some(LocalCaps {
            vision: true,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 131_072,
            ceiling: false,
        }),
        "beam-free" | "tidepool-alpha-free" | "longcat-2.5-preview-free" => Some(LocalCaps {
            vision: false,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 131_072,
            ceiling: false,
        }),
        "longcat-2.5-free" => Some(LocalCaps {
            vision: false,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 262_144,
            ceiling: false,
        }),
        "crouton-alpha-free" => Some(LocalCaps {
            vision: true,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 262_144,
            ceiling: false,
        }),
        "flint-40b-free" => Some(LocalCaps {
            vision: false,
            reasoning: true,
            context_window: 262_144,
            max_output: 65_536,
            ceiling: false,
        }),
        "nemotron-3.5-lightning-free" => Some(LocalCaps {
            vision: false,
            reasoning: true,
            context_window: 262_144,
            max_output: 262_144,
            ceiling: false,
        }),
        "big-pickle" => Some(LocalCaps {
            vision: true,
            reasoning: true,
            context_window: 262_144,
            max_output: 131_072,
            ceiling: false,
        }),
        "hy4-flash-free" => Some(LocalCaps {
            vision: true,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 65_536,
            ceiling: false,
        }),
        "iceman-free" => Some(LocalCaps {
            vision: false,
            reasoning: true,
            context_window: 262_144,
            max_output: 131_072,
            ceiling: false,
        }),
        _ => None,
    };
    if exact.is_some() {
        return exact;
    }

    // Family patterns (`CAPABILITIES` in `src/catalog.js:120-131`).
    let mut family = if base.starts_with("mimo") && (base.contains("v2.6") || base.contains("v2.5"))
    {
        Some(LocalCaps {
            vision: true,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 131_072,
            ceiling: false,
        })
    } else if base.starts_with("mimo") {
        Some(LocalCaps {
            vision: true,
            reasoning: true,
            context_window: 262_144,
            max_output: 131_072,
            ceiling: false,
        })
    } else if base.starts_with("muse-spark")
        || base.starts_with("muse_spark")
        || base.starts_with("musespark")
    {
        Some(LocalCaps {
            vision: true,
            reasoning: true,
            context_window: 1_048_576,
            max_output: 131_072,
            ceiling: false,
        })
    } else if base.starts_with("nemotron") || base.starts_with("ling") {
        Some(LocalCaps {
            vision: false,
            reasoning: true,
            context_window: 128_000,
            max_output: 32_768,
            ceiling: false,
        })
    } else if base.starts_with("space-bunny")
        || base.starts_with("space_bunny")
        || base.starts_with("spacebunny")
    {
        Some(LocalCaps {
            vision: true,
            reasoning: true,
            context_window: 262_144,
            max_output: 65_536,
            ceiling: false,
        })
    } else if base.starts_with("union") {
        Some(LocalCaps {
            vision: true,
            reasoning: false,
            context_window: 262_144,
            max_output: 131_072,
            ceiling: false,
        })
    } else if base.starts_with("deepseek") {
        Some(LocalCaps {
            vision: false,
            reasoning: true,
            context_window: 128_000,
            max_output: 64_000,
            ceiling: false,
        })
    } else if base.starts_with("jev") {
        Some(LocalCaps {
            vision: false,
            reasoning: false,
            context_window: 32_768,
            max_output: 4_096,
            ceiling: false,
        })
    } else {
        None
    };

    if let Some(ref mut caps) = family
        && !caps.vision
        && has_vl_token(base)
    {
        caps.vision = true;
    }
    family
}

fn opencode_display_name(base: &str) -> Option<&'static str> {
    match base {
        "mimo-v2.6-flash-free" => Some("MiMo V2.6 Flash"),
        "beam-free" => Some("Beam Free"),
        "flint-40b-free" => Some("Flint 40B Free"),
        "pulse-alpha-free" => Some("Pulse Alpha Free"),
        "crouton-alpha-free" => Some("Crouton Alpha Free"),
        "nemotron-3.5-lightning-free" => Some("Nemotron 3.5 Lightning"),
        "deepseek-v4.1-flash-free" => Some("DeepSeek V4.1 Flash"),
        "glm-5.3-flash-free" => Some("GLM 5.3 Flash"),
        "big-pickle" => Some("Big Pickle"),
        "hy4-flash-free" => Some("Hy4 Flash"),
        "iceman-free" => Some("Iceman"),
        "longcat-2.5-free" | "longcat-2.5-preview-free" => Some("LongCat 2.5"),
        "tidepool-alpha-free" => Some("Tidepool Alpha"),
        _ => None,
    }
}

/// One OpenCode listing round. `paid` keeps the ids the listing names but this lane cannot
/// serve keyless, so a request can tell a paid row from a mistyped one without guessing.
pub(crate) struct OpenCodeFetch {
    pub models: Vec<Model>,
    pub paid: HashSet<String>,
}

pub(crate) enum KiloFetch {
    NotModified,
    Fresh {
        models: Vec<Model>,
        paid: HashSet<String>,
        etag: Option<String>,
    },
}

pub(crate) async fn fetch_opencode(
    client: &reqwest::Client,
    url: &str,
    user_agent: &str,
    header_timeout: Duration,
) -> Result<OpenCodeFetch, ChatError> {
    let auth = format!("Bearer {ANONYMOUS_KEY}");
    let ua = sanitized_user_agent(user_agent);
    let entries = fetch_listing(
        client,
        url,
        header_timeout,
        &[("authorization", &auth), ("user-agent", &ua)],
    )
    .await?;
    let mut models = Vec::new();
    let mut paid = HashSet::new();
    let mut seen = HashSet::new();
    for entry in entries {
        let Some(raw_id) = entry.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let (base, _) = split_effort_suffix(raw_id);
        let base = base.strip_prefix("opencode/").unwrap_or(base);
        if base.is_empty() {
            continue;
        }
        let explicit_free = entry.get("isFree").and_then(Value::as_bool);
        let free = explicit_free != Some(false)
            && (explicit_free == Some(true) || is_opencode_free_id(base));
        if !free || base.contains('/') {
            paid.insert(base.to_string());
            continue;
        }
        if !seen.insert(base.to_string()) {
            continue;
        }
        models.push(opencode_model(base, &entry));
    }
    Ok(OpenCodeFetch { models, paid })
}

pub(crate) async fn fetch_kilo(
    client: &reqwest::Client,
    url: &str,
    header_timeout: Duration,
    etag: Option<&str>,
) -> Result<KiloFetch, ChatError> {
    let mut builder = client
        .get(url)
        .header("accept", "application/json")
        .header("user-agent", "onebridge")
        .header("http-referer", "https://kilo.ai/")
        .header("x-title", "OneBridge");
    if let Some(etag) = etag.filter(|value| !value.is_empty()) {
        builder = builder.header("if-none-match", etag);
    }
    let request = builder.build().map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("could not build the kilo catalog request: {error}"),
        )
    })?;
    let response = send_with_header_timeout(client, request, header_timeout).await?;
    let status = response.status().as_u16();
    if status == 304 && etag.is_some() {
        return Ok(KiloFetch::NotModified);
    }
    let next_etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let headers = response.headers().clone();
    let raw = read_limited(response, MAX_LISTING_BODY).await?;
    if !(200..300).contains(&status) {
        return Err(crate::error::map_kilo(status, &headers, &raw));
    }
    let entries = parse_listing_entries(&raw)?;
    let mut models = Vec::new();
    let mut paid = HashSet::new();
    let mut seen = HashSet::new();
    for entry in entries {
        let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if entry.get("isFree").and_then(Value::as_bool) != Some(true) {
            paid.insert(id.to_string());
            continue;
        }
        if !seen.insert(id.to_string()) {
            continue;
        }
        models.push(kilo_model(id, &entry));
    }
    Ok(KiloFetch::Fresh {
        models,
        paid,
        etag: next_etag,
    })
}

fn opencode_model(base: &str, entry: &Value) -> Model {
    let upstream_context = extract_context(entry);
    let upstream_vision = extract_vision(entry);
    let upstream_reasoning = entry.get("reasoning").and_then(Value::as_bool);
    let local = opencode_local_caps(base);

    let context = match (upstream_context, local) {
        (Some(up), Some(loc)) if loc.ceiling => Some(up.min(loc.context_window)),
        (Some(up), Some(loc)) => Some(up.max(loc.context_window)),
        (Some(up), None) => Some(up),
        (None, Some(loc)) => Some(loc.context_window),
        (None, None) => None,
    };

    let mut caps = ob_core::Caps {
        vision: match (upstream_vision, local) {
            (Some(v), _) => cap_from_bool(v),
            (None, Some(loc)) => cap_from_bool(loc.vision),
            (None, None) => Cap::Unknown,
        },
        reasoning: match (upstream_reasoning, local) {
            (Some(r), _) => cap_from_bool(r),
            (None, Some(loc)) => cap_from_bool(loc.reasoning),
            (None, None) => Cap::Unknown,
        },
        ..Default::default()
    };
    caps.flags.insert("free".to_string(), Value::Bool(true));
    caps.flags
        .insert("channel".to_string(), Value::String("opencode".to_string()));
    if let Some(max_output) = extract_max_output(entry).or(local.map(|l| l.max_output)) {
        let clamped = match local {
            Some(loc) if loc.ceiling => max_output.min(loc.max_output),
            Some(loc) => max_output.max(loc.max_output),
            None => max_output,
        };
        caps.flags
            .insert("max_output".to_string(), Value::from(clamped));
    }

    let display = entry
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| opencode_display_name(base).map(str::to_string));

    Model {
        id: format!("opencode/{base}"),
        display,
        context,
        caps,
    }
}

fn kilo_model(id: &str, entry: &Value) -> Model {
    let context = extract_context(entry);
    let mut caps = ob_core::Caps::default();
    if let Some(vision) = extract_vision(entry) {
        caps.vision = cap_from_bool(vision);
    }
    if let Some(params) = entry.get("supported_parameters").and_then(Value::as_array) {
        if params.iter().any(|p| p.as_str() == Some("reasoning")) {
            caps.reasoning = Cap::Yes;
        }
        if params.iter().any(|p| p.as_str() == Some("tools")) {
            caps.tools = Cap::Yes;
        }
    }
    caps.flags.insert("free".to_string(), Value::Bool(true));
    caps.flags
        .insert("channel".to_string(), Value::String("kilo".to_string()));
    if let Some(max_output) = extract_max_output(entry) {
        caps.flags
            .insert("max_output".to_string(), Value::from(max_output));
    }

    let display = entry
        .get("name")
        .or_else(|| entry.get("display_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string);

    Model {
        id: id.to_string(),
        display,
        context,
        caps,
    }
}

pub(crate) fn extract_context(entry: &Value) -> Option<u32> {
    ["context_window", "context_length", "max_context_length"]
        .iter()
        .find_map(|field| entry.get(*field).and_then(Value::as_u64))
        .or_else(|| {
            entry
                .get("top_provider")
                .and_then(|tp| tp.get("context_length"))
                .and_then(Value::as_u64)
        })
        .or_else(|| {
            entry
                .get("limit")
                .and_then(|limit| limit.get("context"))
                .and_then(Value::as_u64)
        })
        .filter(|&n| n > 0)
        .and_then(|context| u32::try_from(context).ok())
}

pub(crate) fn extract_max_output(entry: &Value) -> Option<u32> {
    ["max_output", "max_completion_tokens"]
        .iter()
        .find_map(|field| entry.get(*field).and_then(Value::as_u64))
        .or_else(|| {
            entry
                .get("top_provider")
                .and_then(|tp| tp.get("max_completion_tokens"))
                .and_then(Value::as_u64)
        })
        .or_else(|| {
            entry
                .get("limit")
                .and_then(|limit| limit.get("output"))
                .and_then(Value::as_u64)
        })
        .filter(|&n| n > 0)
        .and_then(|out| u32::try_from(out).ok())
}

pub(crate) fn extract_vision(entry: &Value) -> Option<bool> {
    let inputs = entry
        .get("modalities")
        .and_then(|m| m.get("input"))
        .or_else(|| {
            entry
                .get("metadata")
                .and_then(|m| m.get("input_modalities"))
        })
        .or_else(|| {
            entry
                .get("architecture")
                .and_then(|a| a.get("input_modalities"))
        })
        .and_then(Value::as_array)?;
    Some(inputs.iter().any(|item| item.as_str() == Some("image")))
}

pub(crate) fn cap_from_bool(value: bool) -> Cap {
    if value { Cap::Yes } else { Cap::No }
}

/// The top-level listing fields the extractors read; everything else (descriptions,
/// pricing, endpoints) is skipped while parsing, so a sync never holds the whole listing as
/// a `Value` tree (about 0.8 MB of JSON grew the heap by ~13 MB that was never returned).
#[derive(serde::Deserialize)]
struct ListingEntry {
    id: Option<Value>,
    #[serde(rename = "isFree")]
    is_free: Option<Value>,
    name: Option<Value>,
    display_name: Option<Value>,
    reasoning: Option<Value>,
    supported_parameters: Option<Value>,
    context_window: Option<Value>,
    context_length: Option<Value>,
    max_context_length: Option<Value>,
    max_output: Option<Value>,
    max_completion_tokens: Option<Value>,
    top_provider: Option<Value>,
    limit: Option<Value>,
    modalities: Option<Value>,
    metadata: Option<Value>,
    architecture: Option<Value>,
}

impl ListingEntry {
    fn into_value(self) -> Value {
        let mut map = serde_json::Map::new();
        for (key, value) in [
            ("id", self.id),
            ("isFree", self.is_free),
            ("name", self.name),
            ("display_name", self.display_name),
            ("reasoning", self.reasoning),
            ("supported_parameters", self.supported_parameters),
            ("context_window", self.context_window),
            ("context_length", self.context_length),
            ("max_context_length", self.max_context_length),
            ("max_output", self.max_output),
            ("max_completion_tokens", self.max_completion_tokens),
            ("top_provider", self.top_provider),
            ("limit", self.limit),
            ("modalities", self.modalities),
            ("metadata", self.metadata),
            ("architecture", self.architecture),
        ] {
            if let Some(value) = value {
                map.insert(key.to_string(), value);
            }
        }
        Value::Object(map)
    }
}

/// `{"data": [...]}`, `{"models": [...]}` or a bare array; any other shape is an empty list.
#[derive(serde::Deserialize)]
struct WrappedListing {
    data: Option<Vec<ListingEntry>>,
    models: Option<Vec<ListingEntry>>,
}

pub(crate) fn parse_listing_entries(raw: &[u8]) -> Result<Vec<Value>, ChatError> {
    let malformed = |error: serde_json::Error| {
        ChatError::new(
            Kind::Upstream,
            format!("free lane catalog returned malformed JSON: {error}"),
        )
        .with_code("malformed_response")
    };
    let first = raw.iter().find(|byte| !byte.is_ascii_whitespace());
    let entries = if first == Some(&b'[') {
        serde_json::from_slice::<Vec<ListingEntry>>(raw).map_err(malformed)?
    } else {
        let listing: WrappedListing = serde_json::from_slice(raw).map_err(malformed)?;
        listing.data.or(listing.models).unwrap_or_default()
    };
    Ok(entries.into_iter().map(ListingEntry::into_value).collect())
}

async fn fetch_listing(
    client: &reqwest::Client,
    url: &str,
    header_timeout: Duration,
    extra_headers: &[(&str, &str)],
) -> Result<Vec<Value>, ChatError> {
    let mut builder = client.get(url).header("accept", "application/json");
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let request = builder.build().map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("could not build the free lane catalog request: {error}"),
        )
    })?;
    let response = send_with_header_timeout(client, request, header_timeout).await?;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let raw = read_limited(response, MAX_LISTING_BODY).await?;
    if !(200..300).contains(&status) {
        return Err(crate::error::map_upstream(status, &headers, &raw));
    }
    parse_listing_entries(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Listings carry long descriptions and pricing the catalog never reads; parsing keeps
    /// only the fields the extractors use, so a sync does not balloon the heap.
    #[test]
    fn listing_entries_keep_only_the_fields_the_catalog_reads() {
        let raw = br#"{"data":[{"id":"m-free","isFree":true,"name":"M","description":"long text","pricing":{"prompt":"0"},"top_provider":{"context_length":8192},"architecture":{"input_modalities":["text","image"]}}],"meta":{"count":1}}"#;
        let entries = parse_listing_entries(raw).expect("wrapped listing parses");
        assert_eq!(entries.len(), 1);
        let entry = entries[0].as_object().expect("entry is an object");
        assert!(!entry.contains_key("description"), "{entry:?}");
        assert!(!entry.contains_key("pricing"), "{entry:?}");
        assert_eq!(entry["id"], "m-free");
        assert_eq!(entry["isFree"], true);
        assert_eq!(extract_context(&entries[0]), Some(8192));
        assert_eq!(extract_vision(&entries[0]), Some(true));

        let bare = br#"[{"id":"a","context_length":4096,"summary":"x"}]"#;
        let entries = parse_listing_entries(bare).expect("bare listing parses");
        assert_eq!(extract_context(&entries[0]), Some(4096));
        assert!(entries[0].get("summary").is_none());
        assert!(
            parse_listing_entries(br#"{"other":[]}"#)
                .expect("unknown wrapper parses")
                .is_empty()
        );
        assert!(parse_listing_entries(b"not json").is_err());
    }

    #[test]
    fn effort_suffix_is_split_cleanly() {
        assert_eq!(
            split_effort_suffix("iceman-free(high)"),
            ("iceman-free", Some("high"))
        );
        assert_eq!(
            split_effort_suffix("moonshotai/kimi-k3.1-pro(max) "),
            ("moonshotai/kimi-k3.1-pro", Some("max"))
        );
        assert_eq!(
            split_effort_suffix("kilo-auto/free"),
            ("kilo-auto/free", None)
        );
    }

    #[test]
    fn is_opencode_free_id_matches_ofm_rules() {
        for id in [
            "big-pickle",
            "union-alpha",
            "space-bunny-free",
            "iceman-free",
            "flint-40b-free",
            "hy4-flash-free",
            "deepseek-v4.1-flash-free",
            "brand_free.v2",
            "free",
            "iceman-free(high)",
        ] {
            assert!(is_opencode_free_id(id), "expected free: {id}");
        }
        for id in [
            "kilo-auto/free",
            "nvidia/nemotron:free",
            "moonshotai/kimi-k3.1-pro",
            "freedom",
            "carefree",
            "drop-model",
            "paid-model",
        ] {
            assert!(!is_opencode_free_id(id), "expected non-opencode-free: {id}");
        }
    }
}
