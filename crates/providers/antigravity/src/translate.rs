//! OpenAI ⇄ Gemini (Antigravity flavour) translation (PRD §5.6.1).
//!
//! The request keeps the quirks the backend checks: the `AntigravityRequest` envelope with no
//! `requestType`, a deterministic numeric `sessionId`, the Antigravity identity in
//! `systemInstruction`, client tool names suffixed `_ide` (and restored in the answer), a cap on
//! `maxOutputTokens`, and `requestId` in the `agent/<conversation>/<ts>/<trajectory>/<step>` shape.

use std::collections::{HashMap, VecDeque};

use ob_core::{ChatRequest, Role};
use serde_json::{Map, Value, json};

use crate::model;

pub const MAX_OUTPUT_TOKENS: u64 = 65_536;
pub const MAX_HYDROGEN_OUTPUT_TOKENS: u64 = 256_000;

/// Identity the official Antigravity 2.33.0 CLI sends ahead of every generation request.
pub const DEFAULT_SYSTEM: &str = "You are Antigravity Agent, a powerful agentic AI coding assistant designed by the Google engineering team.\nYou are pair programming with a USER to solve their coding task. The task may require creating a new codebase, modifying or debugging an existing codebase, or simply answering a question.\nThe USER will send you requests, which you must always prioritize addressing. User requests are enclosed within <USER_REQUEST> tags.";

/// Native Antigravity tool names that must not be suffixed.
pub const NATIVE_TOOL_NAMES: &[&str] = &[
    "browser_subagent",
    "command_status",
    "find_by_name",
    "generate_image",
    "grep_search",
    "list_dir",
    "list_resources",
    "mcp_sequential-thinking_sequentialthinking",
    "multi_replace_file_content",
    "notify_user",
    "read_resource",
    "read_terminal",
    "read_url_content",
    "replace_file_content",
    "run_command",
    "search_web",
    "send_command_input",
    "task_boundary",
    "view_content_chunk",
    "view_file",
    "write_to_file",
];

/// Root fields Google rejects when present (set by clients for other Gemini endpoints).
const BLACKLISTED_ROOT_FIELDS: &[&str] = &[
    "output_config",
    "thinking",
    "reasoning_effort",
    "reasoning",
    "enable_thinking",
    "thinking_budget",
    "thinkingConfig",
];

pub struct Built {
    pub body: Value,
    /// Cloaked name → client name, for restoring tool calls in the answer.
    pub tool_names: HashMap<String, String>,
}

/// Builds the `AntigravityRequest` envelope for one chat request.
pub fn build(req: &ChatRequest, upstream_model: &str, project: &str, now_ms: i64) -> Built {
    let session = req
        .conversation_key
        .as_deref()
        .map(numeric_session_id)
        .filter(|id| !id.is_empty());

    let mut contents: Vec<Value> = Vec::new();
    let mut system_parts: Vec<Value> = Vec::new();
    let mut has_antigravity_identity = false;
    let mut tool_names: HashMap<String, String> = HashMap::new();
    let mut id_map: HashMap<String, VecDeque<String>> = HashMap::new();
    let mut used_ids: HashMap<String, u32> = HashMap::new();
    let mut tool_names_by_call: HashMap<String, VecDeque<String>> = HashMap::new();
    let mut cursor: HashMap<String, usize> = HashMap::new();

    let names = cloaked_names(req.tools.as_deref(), &mut tool_names);

    for message in &req.messages {
        match message.role {
            Role::System | Role::Developer => {
                if let Some(text) = content_text(&message.content)
                    && !text.trim().is_empty()
                {
                    if text.to_ascii_lowercase().contains("you are antigravity") {
                        has_antigravity_identity = true;
                    }
                    system_parts.push(json!({"text": text}));
                }
            }
            Role::User => {
                let parts = content_parts(&message.content);
                if !parts.is_empty() {
                    push_content(&mut contents, "user", parts);
                }
            }
            Role::Assistant => {
                let mut parts = Vec::new();
                let mut has_text = false;
                if let Some(text) = content_text(&message.content)
                    && !text.is_empty()
                {
                    parts.push(json!({"text": text}));
                    has_text = true;
                }
                let calls = message.tool_calls.as_deref().unwrap_or_default();
                if !has_text
                    && calls.is_empty()
                    && let Some(reasoning) = message.reasoning_content.as_deref()
                    && !reasoning.is_empty()
                {
                    parts.push(json!({"text": reasoning}));
                }
                let mut first = true;
                for call in calls {
                    let name = call
                        .get("function")
                        .and_then(|function| function.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let original_args = call
                        .get("function")
                        .and_then(|function| function.get("arguments"))
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    let args: Value = match serde_json::from_str::<Value>(original_args) {
                        Ok(value) if value.is_object() => value,
                        _ => json!({}),
                    };
                    let raw_id = call.get("id").and_then(Value::as_str).unwrap_or("");
                    let clean = clean_tool_id(raw_id, name);
                    let emitted = unique_id(&clean, &mut used_ids);
                    id_map
                        .entry(raw_id.to_string())
                        .or_default()
                        .push_back(emitted.clone());
                    if clean != raw_id {
                        id_map
                            .entry(clean.clone())
                            .or_default()
                            .push_back(emitted.clone());
                    }
                    tool_names_by_call
                        .entry(raw_id.to_string())
                        .or_default()
                        .push_back(name.to_string());
                    let mut part = json!({
                        "functionCall": {
                            "name": names.get(name).cloned().unwrap_or_else(|| name.to_string()),
                            "args": args,
                            "id": emitted,
                        }
                    });
                    if first {
                        part["thoughtSignature"] =
                            Value::String(crate::signature::DEFAULT.to_string());
                        first = false;
                    }
                    parts.push(part);
                }
                if !parts.is_empty() {
                    push_content(&mut contents, "model", parts);
                }
            }
            Role::Tool => {
                let text = content_text(&message.content).unwrap_or_default();
                let raw_id = message.tool_call_id.as_deref().unwrap_or("");
                let clean = clean_tool_id(raw_id, "");
                let emitted = take_tool_id(&id_map, &mut cursor, raw_id, &clean);
                let name = next_tool_name(&tool_names_by_call, &mut cursor, raw_id)
                    .or_else(|| {
                        message
                            .name
                            .as_deref()
                            .map(str::trim)
                            .filter(|n| !n.is_empty())
                            .map(str::to_string)
                    })
                    .unwrap_or(clean);
                let result = serde_json::from_str::<Value>(&text)
                    .unwrap_or_else(|_| json!({"output": text}));
                let parts = vec![json!({
                    "functionResponse": {
                        "name": names.get(&name).cloned().unwrap_or(name),
                        "id": emitted,
                        "response": {"result": result},
                    }
                })];
                push_content(&mut contents, "user", parts);
            }
        }
    }

    if !has_antigravity_identity {
        system_parts.insert(0, json!({"text": DEFAULT_SYSTEM}));
    }

    let mut inner = Map::new();
    inner.insert("contents".into(), Value::Array(contents.clone()));
    inner.insert(
        "systemInstruction".into(),
        json!({"role": "user", "parts": system_parts}),
    );
    if let Some(session) = session {
        inner.insert("sessionId".into(), Value::String(session));
    }
    if let Some((tools, calling_config)) = build_tools(req, &names) {
        inner.insert("tools".into(), tools);
        inner.insert(
            "toolConfig".into(),
            json!({"functionCallingConfig": calling_config}),
        );
    }
    if let Some(config) = generation_config(req, upstream_model) {
        inner.insert("generationConfig".into(), config);
    }
    for field in BLACKLISTED_ROOT_FIELDS {
        inner.remove(*field);
    }

    let step = contents.len().saturating_mul(2).saturating_sub(1).max(1);
    let conversation = uuid_from_seed(&format!(
        "antigravity:conversation:{}",
        req.conversation_key.as_deref().unwrap_or("anonymous")
    ));
    let trajectory = uuid_from_seed(&format!(
        "antigravity:trajectory:{}:{}:agent",
        req.conversation_key.as_deref().unwrap_or("anonymous"),
        upstream_model
    ));
    let request_id = format!("agent/{conversation}/{now_ms}/{trajectory}/{step}");

    let body = json!({
        "project": project,
        "model": upstream_model,
        "userAgent": "antigravity",
        "requestId": request_id,
        "request": Value::Object(inner),
    });
    Built { body, tool_names }
}

/// Deterministic RFC-4122-shaped id from a seed (v5-like).
pub fn uuid_from_seed(seed: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(seed.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Numeric session id the CLI sends: integral ids pass through, anything else becomes
/// `-<decimal>` of the first 63 bits of its SHA-256. Blank input omits the field.
pub fn numeric_session_id(session: &str) -> String {
    let session = session.trim();
    if session.is_empty() || session.len() > 256 {
        return String::new();
    }
    if session.parse::<i64>().is_ok() {
        return session.to_string();
    }
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(session.as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    let number = u64::from_be_bytes(bytes) & 0x7fff_ffff_ffff_ffff;
    format!("-{number}")
}

/// Replaces every thought signature with the known-valid default.
pub fn replace_thought_signatures(body: &Value) -> Value {
    fn walk(value: &mut Value, replacement: &str) {
        match value {
            Value::Object(map) => {
                for key in ["thoughtSignature", "thought_signature"] {
                    if map.contains_key(key) {
                        map.insert(key.into(), Value::String(replacement.into()));
                    }
                }
                for child in map.values_mut() {
                    walk(child, replacement);
                }
            }
            Value::Array(items) => {
                for child in items {
                    walk(child, replacement);
                }
            }
            _ => {}
        }
    }
    let mut body = body.clone();
    walk(&mut body, crate::signature::DEFAULT);
    body
}

/// Removes every thought signature (last-resort retry when the backend rejects history).
pub fn strip_thought_signatures(body: &Value) -> Value {
    fn walk(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.remove("thoughtSignature");
                map.remove("thought_signature");
                for child in map.values_mut() {
                    walk(child);
                }
            }
            Value::Array(items) => {
                for child in items {
                    walk(child);
                }
            }
            _ => {}
        }
    }
    let mut body = body.clone();
    walk(&mut body);
    body
}

fn cloaked_names(
    tools: Option<&[Value]>,
    map: &mut HashMap<String, String>,
) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for tool in tools.unwrap_or_default() {
        let Some(name) = tool
            .get("function")
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if NATIVE_TOOL_NAMES.contains(&name) {
            continue;
        }
        let cloaked = format!("{name}_ide");
        map.insert(cloaked.clone(), name.to_string());
        names.insert(name.to_string(), cloaked);
    }
    names
}

fn build_tools(req: &ChatRequest, names: &HashMap<String, String>) -> Option<(Value, Value)> {
    let tools = req.tools.as_deref()?;
    let mut declarations = Vec::new();
    for tool in tools {
        let Some(function) = tool.get("function") else {
            continue;
        };
        let Some(name) = function.get("name").and_then(Value::as_str) else {
            continue;
        };
        let mut parameters = function
            .get("parameters")
            .cloned()
            .map(clean_schema)
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        if let Some(obj) = parameters.as_object_mut()
            && !obj.contains_key("type")
        {
            obj.insert("type".into(), json!("object"));
        }
        declarations.push(json!({
            "name": names.get(name).cloned().unwrap_or_else(|| name.to_string()),
            "description": function.get("description").cloned().unwrap_or(Value::Null),
            "parameters": parameters,
        }));
    }
    if declarations.is_empty() {
        return None;
    }
    let calling_config = match req.tool_choice.as_ref() {
        Some(Value::String(choice)) if choice == "none" => json!({"mode": "NONE"}),
        Some(Value::String(choice)) if choice == "required" => json!({"mode": "ANY"}),
        Some(Value::Object(obj)) => {
            if let Some(name) = obj
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty())
            {
                let cloaked = names.get(name).cloned().unwrap_or_else(|| name.to_string());
                json!({"mode": "ANY", "allowedFunctionNames": [cloaked]})
            } else {
                json!({"mode": "VALIDATED"})
            }
        }
        _ => json!({"mode": "VALIDATED"}),
    };
    Some((
        json!([{"functionDeclarations": declarations}]),
        calling_config,
    ))
}

fn generation_config(req: &ChatRequest, upstream_model: &str) -> Option<Value> {
    let mut config = Map::new();
    let gemini4 = upstream_model.contains("gemini-4");
    if !gemini4 {
        if let Some(temperature) = req.temperature {
            config.insert("temperature".into(), json!(temperature));
        }
        if let Some(top_p) = req.top_p {
            config.insert("topP".into(), json!(top_p));
        }
        if let Some(top_k) = req.extra.get("top_k").and_then(Value::as_u64) {
            config.insert("topK".into(), json!(top_k));
        }
    }
    if let Some(stop) = req.stop.as_ref() {
        let sequences: Vec<String> = match stop {
            Value::String(s) if !s.is_empty() => vec![s.clone()],
            Value::Array(items) => items
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        if !sequences.is_empty() {
            config.insert("stopSequences".into(), json!(sequences));
        }
    }
    let mut max_tokens = req.max_tokens.map(u64::from).or_else(|| {
        req.extra
            .get("max_completion_tokens")
            .and_then(Value::as_u64)
    });
    let cap = if upstream_model.contains("hydrogen") {
        MAX_HYDROGEN_OUTPUT_TOKENS
    } else {
        MAX_OUTPUT_TOKENS
    };
    if let Some(tokens) = max_tokens.as_mut() {
        *tokens = (*tokens).min(cap);
    }
    let thinking_budget = req
        .extra
        .get("thinking_budget")
        .and_then(Value::as_u64)
        .filter(|&budget| budget > 0);
    if let Some(budget) = thinking_budget {
        let needed = (budget + 8192).min(cap);
        if max_tokens.is_none_or(|current| current <= budget) {
            max_tokens = Some(needed);
        }
    }
    if let Some(tokens) = max_tokens {
        config.insert("maxOutputTokens".into(), json!(tokens));
    }
    // A client that asks for reasoning gets the thoughts back: without `includeThoughts`
    // the upstream thinks but returns no reasoning parts.
    if let Some(effort) = req.reasoning_effort.as_deref() {
        let level = match effort.trim().to_ascii_lowercase().as_str() {
            "" | "none" | "off" | "disabled" => None,
            "minimal" | "low" => Some("LOW"),
            "medium" => Some("MEDIUM"),
            "high" | "xhigh" | "max" => Some("HIGH"),
            _ => Some("HIGH"),
        };
        if let Some(level) = level {
            config.insert(
                "thinkingConfig".into(),
                json!({"thinkingLevel": level, "includeThoughts": true}),
            );
        }
    } else if let Some(budget) = thinking_budget {
        config.insert(
            "thinkingConfig".into(),
            json!({"thinkingBudget": budget, "includeThoughts": true}),
        );
    }
    if let Some(format) = req.response_format.as_ref() {
        let kind = format.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "json_object" || kind == "json_schema" {
            config.insert("responseMimeType".into(), json!("application/json"));
            if let Some(json_schema) = format.get("json_schema") {
                let inner_schema = json_schema.get("schema").unwrap_or(json_schema).clone();
                config.insert("responseJsonSchema".into(), clean_schema(inner_schema));
            }
        }
    }
    (!config.is_empty()).then_some(Value::Object(config))
}

/// Drops JSON-Schema keys Gemini's function declarations reject.
fn clean_schema(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, child) in map {
                if matches!(
                    key.as_str(),
                    "$schema"
                        | "additionalProperties"
                        | "strict"
                        | "definitions"
                        | "$defs"
                        | "nullable"
                ) {
                    continue;
                }
                let child = if key == "properties" {
                    match child {
                        Value::Object(props) => Value::Object(
                            props
                                .into_iter()
                                .map(|(prop_name, prop_schema)| {
                                    (prop_name, clean_schema(prop_schema))
                                })
                                .collect(),
                        ),
                        other => clean_schema(other),
                    }
                } else {
                    clean_schema(child)
                };
                out.insert(key, child);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(clean_schema).collect()),
        other => other,
    }
}

fn push_content(contents: &mut Vec<Value>, role: &str, parts: Vec<Value>) {
    if parts.is_empty() {
        return;
    }
    if let Some(last) = contents.last_mut()
        && last.get("role").and_then(Value::as_str) == Some(role)
        && let Some(existing) = last.get_mut("parts").and_then(Value::as_array_mut)
    {
        existing.extend(parts);
        return;
    }
    contents.push(json!({"role": role, "parts": parts}));
}

fn content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
            let mut text = String::new();
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(chunk) = part.get("text").and_then(Value::as_str)
                {
                    text.push_str(chunk);
                }
            }
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    }
}

fn content_parts(content: &Value) -> Vec<Value> {
    match content {
        Value::String(text) => {
            if text.is_empty() {
                vec![]
            } else {
                vec![json!({"text": text})]
            }
        }
        Value::Array(parts) => {
            let mut out = Vec::new();
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            out.push(json!({"text": text}));
                        }
                    }
                    Some("image_url") => {
                        let url = part
                            .get("image_url")
                            .and_then(|image| image.get("url"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if let Some((mime, data)) = parse_data_url(url) {
                            out.push(json!({"inlineData": {"mimeType": mime, "data": data}}));
                        } else if url.starts_with("http") {
                            out.push(
                                json!({"fileData": {"mimeType": "image/jpeg", "fileUri": url}}),
                            );
                        }
                    }
                    _ => {}
                }
            }
            out
        }
        _ => vec![],
    }
}

fn parse_data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.split(';').next().unwrap_or("image/jpeg");
    Some((mime, data))
}

fn clean_tool_id(id: &str, name: &str) -> String {
    let cleaned: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('_').to_string();
    if cleaned.is_empty() {
        format!("call_{}", if name.is_empty() { "tool" } else { name })
    } else {
        cleaned
    }
}

fn unique_id(id: &str, used: &mut HashMap<String, u32>) -> String {
    let count = used.entry(id.to_string()).or_insert(0);
    *count += 1;
    if *count == 1 {
        id.to_string()
    } else {
        format!("{id}-{count}")
    }
}

fn take_tool_id(
    map: &HashMap<String, VecDeque<String>>,
    cursor: &mut HashMap<String, usize>,
    raw: &str,
    clean: &str,
) -> String {
    for key in [raw, clean] {
        if let Some(queue) = map.get(key) {
            let index = cursor.entry(key.to_string()).or_insert(0);
            if *index < queue.len() {
                let id = queue[*index].clone();
                *index += 1;
                return id;
            }
        }
    }
    clean.to_string()
}

fn next_tool_name(
    map: &HashMap<String, VecDeque<String>>,
    cursor: &mut HashMap<String, usize>,
    raw: &str,
) -> Option<String> {
    let queue = map.get(raw)?;
    let index = cursor.entry(format!("name:{raw}")).or_insert(0);
    if *index < queue.len() {
        let name = queue[*index].clone();
        *index += 1;
        Some(name)
    } else {
        None
    }
}

/// Restores the client tool name in a response.
pub fn uncloak(name: &str, map: &HashMap<String, String>) -> String {
    if let Some(original) = map.get(name) {
        return original.clone();
    }
    if let Some(stripped) = name.strip_suffix("_ide") {
        return stripped.to_string();
    }
    name.strip_prefix("proxy_").unwrap_or(name).to_string()
}

/// Maps an OpenAI model id to the id Cloud Code serves for it.
pub fn upstream_model(requested: &str, effort: Option<&str>) -> String {
    let (bare, inline_effort) = model::split_suffix(requested);
    let chosen_effort = effort
        .filter(|e| !e.trim().is_empty())
        .or(inline_effort.as_deref());
    if let Some(tier) = chosen_effort
        .map(model::tier)
        .filter(|tier| !tier.is_empty())
        && let Some(resolved) = model::tier_variant(&bare, tier.as_str())
    {
        return resolved;
    }
    model::resolve(&bare)
}

#[cfg(test)]
mod tests {
    use ob_core::{Message, Role};
    use serde_json::json;

    use super::*;

    fn request() -> ChatRequest {
        ChatRequest {
            model: "gemini-4-hydrogen".to_string(),
            messages: vec![Message {
                role: Role::User,
                content: json!("hi"),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            }],
            tools: None,
            tool_choice: None,
            max_tokens: Some(64),
            temperature: None,
            top_p: None,
            stop: None,
            response_format: None,
            reasoning_effort: None,
            extra: Default::default(),
            allow_model_fallback: false,
            conversation_key: None,
        }
    }

    fn thinking(req: &ChatRequest) -> Option<Value> {
        generation_config(req, "gemini-4-hydrogen")
            .and_then(|config| config.get("thinkingConfig").cloned())
    }

    /// A client that asks for reasoning always gets the thoughts back, also when it sends
    /// `include_thoughts: false`; without reasoning params nothing changes.
    #[test]
    fn reasoning_params_always_include_thoughts() {
        let mut effort = request();
        effort.reasoning_effort = Some("high".to_string());
        effort.extra.insert("include_thoughts".into(), json!(false));
        assert_eq!(
            thinking(&effort),
            Some(json!({"thinkingLevel": "HIGH", "includeThoughts": true}))
        );

        let mut budget = request();
        budget.extra.insert("thinking_budget".into(), json!(1024));
        budget.extra.insert("include_thoughts".into(), json!(false));
        assert_eq!(
            thinking(&budget),
            Some(json!({"thinkingBudget": 1024, "includeThoughts": true}))
        );

        let mut off = request();
        off.reasoning_effort = Some("none".to_string());
        assert_eq!(thinking(&off), None);
        assert_eq!(thinking(&request()), None);
    }
}
