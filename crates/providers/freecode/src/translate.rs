//! OpenAI Chat Completions ⇄ Anthropic Messages translation.
//!
//! Anything the Anthropic surface cannot represent faithfully is rejected with a
//! structured error instead of being dropped: a silently ignored image or `n=2`
//! would produce an answer the client did not ask for.

use std::collections::HashMap;

use ob_core::{ChatError, ChatEvent, ChatRequest, FinishReason, Kind, Message, Role, Usage};
use serde_json::{Map, Value, json};

pub const DEFAULT_MAX_TOKENS: u32 = 4096;

fn bad_request(code: &str, message: impl Into<String>) -> ChatError {
    let kind = if code == "unsupported_input" {
        Kind::Unsupported
    } else {
        Kind::BadRequest
    };
    ChatError::new(kind, message).with_code(code)
}

/// Builds the upstream Messages body for a request. `model` is the upstream id
/// after alias resolution; the caller decides it before any network call.
pub fn anthropic_request(req: &ChatRequest, model: &str) -> Result<Value, ChatError> {
    if model.trim().is_empty() {
        return Err(bad_request("invalid_request_error", "model is required"));
    }
    if req.messages.is_empty() {
        return Err(bad_request("invalid_request_error", "messages is required"));
    }
    if let Some(n) = req.extra.get("n").filter(|value| !value.is_null()) {
        let n = n
            .as_u64()
            .ok_or_else(|| bad_request("invalid_request_error", "n must be a positive integer"))?;
        if n != 1 {
            return Err(bad_request(
                "unsupported_input",
                format!("n = {n} is not supported: the upstream returns a single completion"),
            ));
        }
    }

    let max_tokens = match req
        .extra
        .get("max_completion_tokens")
        .filter(|value| !value.is_null())
    {
        Some(value) => value.as_u64().filter(|v| *v >= 1).ok_or_else(|| {
            bad_request(
                "invalid_request_error",
                "max_completion_tokens must be at least 1",
            )
        })?,
        None => req.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS) as u64,
    };
    if max_tokens < 1 {
        return Err(bad_request(
            "invalid_request_error",
            "max_tokens must be at least 1",
        ));
    }

    let mut body = Map::new();
    body.insert("model".into(), Value::String(model.to_string()));
    body.insert("max_tokens".into(), Value::from(max_tokens));
    body.insert("stream".into(), Value::Bool(true));
    if let Some(temperature) = req.temperature {
        body.insert("temperature".into(), json!(temperature));
    }
    if let Some(top_p) = req.top_p {
        body.insert("top_p".into(), json!(top_p));
    }

    let stop = stop_sequences(req.stop.as_ref())?;
    if !stop.is_empty() {
        body.insert("stop_sequences".into(), json!(stop));
    }

    populate_messages(req, &mut body)?;
    populate_tools(req, &mut body)?;

    if let Some(format) = req.response_format.as_ref() {
        let object = format.as_object().ok_or_else(|| {
            bad_request("invalid_request_error", "response_format must be an object")
        })?;
        let kind = match object.get("type") {
            None | Some(Value::Null) => "text",
            Some(Value::String(kind)) => kind.as_str(),
            Some(_) => {
                return Err(bad_request(
                    "invalid_request_error",
                    "response_format.type must be a string",
                ));
            }
        };
        if !matches!(kind, "text" | "") {
            return Err(bad_request(
                "unsupported_input",
                format!("response_format {kind:?} is not supported by the freecode provider"),
            ));
        }
    }
    Ok(Value::Object(body))
}

fn stop_sequences(raw: Option<&Value>) -> Result<Vec<String>, ChatError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    match raw {
        Value::Null => Ok(Vec::new()),
        Value::String(text) if text.is_empty() => Ok(Vec::new()),
        Value::String(text) => Ok(vec![text.clone()]),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let text = item.as_str().ok_or_else(|| {
                    bad_request(
                        "invalid_request_error",
                        "stop must be a string or an array of strings",
                    )
                })?;
                if !text.is_empty() {
                    out.push(text.to_string());
                }
            }
            Ok(out)
        }
        _ => Err(bad_request(
            "invalid_request_error",
            "stop must be a string or an array of strings",
        )),
    }
}

fn populate_messages(req: &ChatRequest, body: &mut Map<String, Value>) -> Result<(), ChatError> {
    let mut system: Vec<Value> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    let mut pending_tool_results: Vec<Value> = Vec::new();

    let flush_tool_results = |messages: &mut Vec<Value>, pending: &mut Vec<Value>| {
        if pending.is_empty() {
            return;
        }
        // Anthropic wants tool results inside a user turn; when the assistant answered the
        // preceding user turn directly, merge into it instead of adding a second user turn.
        append_message(messages, "user", std::mem::take(pending));
    };

    for (index, message) in req.messages.iter().enumerate() {
        match message.role {
            Role::System | Role::Developer => {
                flush_tool_results(&mut messages, &mut pending_tool_results);
                let text = content_text(message.content.clone())
                    .map_err(|error| with_message_index(index, error))?;
                if !text.is_empty() {
                    system.push(json!({"type": "text", "text": text}));
                }
            }
            Role::User => {
                flush_tool_results(&mut messages, &mut pending_tool_results);
                let blocks = user_blocks(message.content.clone())
                    .map_err(|error| with_message_index(index, error))?;
                append_message(&mut messages, "user", blocks);
            }
            Role::Assistant => {
                flush_tool_results(&mut messages, &mut pending_tool_results);
                let blocks =
                    assistant_blocks(message).map_err(|error| with_message_index(index, error))?;
                if blocks.is_empty() {
                    continue;
                }
                append_message(&mut messages, "assistant", blocks);
            }
            Role::Tool => {
                let call_id = message.tool_call_id.as_deref().filter(|id| !id.is_empty());
                let Some(call_id) = call_id else {
                    return Err(with_message_index(
                        index,
                        bad_request(
                            "invalid_request_error",
                            "tool messages require tool_call_id",
                        ),
                    ));
                };
                let text = content_text(message.content.clone())
                    .map_err(|error| with_message_index(index, error))?;
                pending_tool_results.push(json!({
                    "type": "tool_result",
                    "tool_use_id": call_id,
                    "content": [{"type": "text", "text": text}],
                }));
            }
        }
    }
    flush_tool_results(&mut messages, &mut pending_tool_results);

    if messages.is_empty() {
        return Err(bad_request(
            "invalid_request_error",
            "messages must contain at least one user or assistant turn",
        ));
    }
    if !system.is_empty() {
        body.insert("system".into(), Value::Array(system));
    }
    body.insert("messages".into(), Value::Array(messages));
    Ok(())
}

fn with_message_index(index: usize, error: ChatError) -> ChatError {
    let mut prefixed = ChatError::new(error.kind, format!("messages[{index}]: {}", error.message));
    prefixed.code = error.code;
    prefixed.upstream_status = error.upstream_status;
    prefixed.retry_after = error.retry_after;
    prefixed
}

/// Adjacent same-role turns are merged, matching what the Messages API accepts.
fn append_message(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut()
        && last.get("role").and_then(Value::as_str) == Some(role)
        && let Some(content) = last.get_mut("content").and_then(Value::as_array_mut)
    {
        content.extend(blocks);
        return;
    }
    messages.push(json!({"role": role, "content": blocks}));
}

fn assistant_blocks(message: &Message) -> Result<Vec<Value>, ChatError> {
    let mut blocks = Vec::new();
    let text = content_text(message.content.clone())?;
    if !text.is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    for call in message.tool_calls.iter().flatten() {
        let name = call
            .pointer("/function/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if name.is_empty() {
            return Err(bad_request(
                "invalid_request_error",
                "assistant tool_calls entries require function.name",
            ));
        }
        let id = call
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let arguments = tool_arguments(call.get("function").and_then(|f| f.get("arguments")))?;
        blocks.push(json!({
            "type": "tool_use",
            "id": id,
            "name": name,
            "input": arguments,
        }));
    }
    Ok(blocks)
}

/// OpenAI sends arguments as a JSON string that itself contains JSON; some
/// clients send the object directly. Both are accepted, and both must be an
/// object so the upstream can read it as a tool input.
fn tool_arguments(raw: Option<&Value>) -> Result<Value, ChatError> {
    let parsed = match raw {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed == "null" {
                Value::Object(Map::new())
            } else {
                serde_json::from_str(trimmed).map_err(|_| {
                    bad_request(
                        "invalid_request_error",
                        "tool call arguments are not valid JSON",
                    )
                })?
            }
        }
        Some(value) => value.clone(),
    };
    if !parsed.is_object() {
        return Err(bad_request(
            "invalid_request_error",
            "tool call arguments must be a JSON object",
        ));
    }
    Ok(parsed)
}

fn user_blocks(content: Value) -> Result<Vec<Value>, ChatError> {
    match content {
        Value::Null => Err(bad_request(
            "invalid_request_error",
            "message content is required",
        )),
        Value::String(text) => Ok(vec![json!({"type": "text", "text": text})]),
        Value::Array(parts) => {
            let mut blocks = Vec::with_capacity(parts.len());
            for part in parts {
                let kind = part.get("type").and_then(Value::as_str).unwrap_or_default();
                match kind {
                    "text" | "input_text" => blocks.push(json!({
                        "type": "text",
                        "text": part.get("text").and_then(Value::as_str).unwrap_or_default(),
                    })),
                    "image_url" | "image" | "input_image" => {
                        return Err(bad_request(
                            "unsupported_input",
                            "image input is not supported by the freecode provider",
                        ));
                    }
                    "input_audio" | "audio" => {
                        return Err(bad_request(
                            "unsupported_input",
                            "audio input is not supported by the freecode provider",
                        ));
                    }
                    "file" => {
                        return Err(bad_request(
                            "unsupported_input",
                            "file input is not supported by the freecode provider",
                        ));
                    }
                    other => {
                        return Err(bad_request(
                            "invalid_request_error",
                            format!("unsupported content part type {other:?}"),
                        ));
                    }
                }
            }
            if blocks.is_empty() {
                return Err(bad_request(
                    "invalid_request_error",
                    "message content has no text parts",
                ));
            }
            Ok(blocks)
        }
        _ => Err(bad_request(
            "invalid_request_error",
            "message content must be a string or an array of content parts",
        )),
    }
}

fn content_text(content: Value) -> Result<String, ChatError> {
    match content {
        Value::Null => Ok(String::new()),
        Value::String(text) => Ok(text),
        Value::Array(parts) => {
            let mut text = String::new();
            for part in parts {
                let kind = part.get("type").and_then(Value::as_str).unwrap_or_default();
                match kind {
                    "text" | "input_text" => {
                        text.push_str(part.get("text").and_then(Value::as_str).unwrap_or_default());
                    }
                    "image_url" | "image" | "input_image" | "input_audio" | "audio" | "file" => {
                        return Err(bad_request(
                            "unsupported_input",
                            format!("{kind} content is not supported by the freecode provider"),
                        ));
                    }
                    _ => {}
                }
            }
            Ok(text)
        }
        _ => Err(bad_request(
            "invalid_request_error",
            "content must be a string or an array of text parts",
        )),
    }
}

fn populate_tools(req: &ChatRequest, body: &mut Map<String, Value>) -> Result<(), ChatError> {
    let mut tools = Vec::new();
    for (index, tool) in req.tools.iter().flatten().enumerate() {
        let kind = tool
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("function");
        if !kind.is_empty() && kind != "function" {
            return Err(bad_request(
                "unsupported_input",
                format!("tools[{index}]: only function tools are supported, got {kind:?}"),
            ));
        }
        let function = tool.get("function").cloned().unwrap_or(Value::Null);
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if name.is_empty() {
            return Err(bad_request(
                "invalid_request_error",
                format!("tools[{index}]: function.name is required"),
            ));
        }
        let schema = function
            .get("parameters")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        let mut converted = Map::new();
        converted.insert("name".into(), Value::String(name.to_string()));
        if let Some(description) = function
            .get("description")
            .and_then(Value::as_str)
            .filter(|description| !description.is_empty())
        {
            converted.insert("description".into(), Value::String(description.to_string()));
        }
        converted.insert("input_schema".into(), schema);
        tools.push(Value::Object(converted));
    }

    let (mut choice, cleared) = tool_choice(req.tool_choice.as_ref())?;
    if cleared {
        // `tool_choice: "none"` is expressed by not offering any tools.
        return Ok(());
    }
    let parallel = req
        .extra
        .get("parallel_tool_calls")
        .and_then(Value::as_bool);
    if parallel == Some(false) && !tools.is_empty() {
        let choice = choice.get_or_insert_with(|| json!({"type": "auto"}));
        if let Value::Object(map) = choice {
            map.insert("disable_parallel_tool_use".into(), Value::Bool(true));
        }
    }
    if !tools.is_empty() {
        body.insert("tools".into(), Value::Array(tools));
    }
    if let Some(choice) = choice {
        body.insert("tool_choice".into(), choice);
    }
    Ok(())
}

fn tool_choice(raw: Option<&Value>) -> Result<(Option<Value>, bool), ChatError> {
    let Some(raw) = raw else {
        return Ok((None, false));
    };
    match raw {
        Value::Null => Ok((None, false)),
        Value::String(text) => match text.as_str() {
            "auto" | "" => Ok((Some(json!({"type": "auto"})), false)),
            "required" | "any" => Ok((Some(json!({"type": "any"})), false)),
            "none" => Ok((None, true)),
            other => Err(bad_request(
                "invalid_request_error",
                format!("tool_choice {other:?} is not supported"),
            )),
        },
        Value::Object(map) => {
            let name = map
                .get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if name.is_empty() {
                return Err(bad_request(
                    "invalid_request_error",
                    "tool_choice.function.name is required",
                ));
            }
            Ok((Some(json!({"type": "tool", "name": name})), false))
        }
        _ => Err(bad_request(
            "invalid_request_error",
            "tool_choice must be a string or an object",
        )),
    }
}

/// Turns Anthropic stream events into `ChatEvent`s. Anthropic interleaves text
/// and `tool_use` blocks, so tool calls are renumbered into the contiguous
/// indexes `ChatEvent::ToolCall` expects.
#[derive(Debug, Default)]
pub struct StreamTranslator {
    tool_index: HashMap<i64, u32>,
    next_tool: u32,
    saw_tool: bool,
    stop_reason: String,
    usage: Usage,
    done: bool,
}

impl StreamTranslator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn handle(&mut self, event: &Value) -> Result<Vec<ChatEvent>, ChatError> {
        if self.done {
            return Ok(Vec::new());
        }
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut out = Vec::new();
        match kind {
            "message_start" => {
                if let Some(message) = event.get("message") {
                    self.take_usage(message);
                }
            }
            "content_block_start" => {
                let Some(block) = event.get("content_block") else {
                    return Ok(out);
                };
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") => {
                        let upstream_index =
                            event.get("index").and_then(Value::as_i64).unwrap_or(0);
                        let index = self.next_tool;
                        self.tool_index.insert(upstream_index, index);
                        self.next_tool += 1;
                        self.saw_tool = true;
                        out.push(ChatEvent::ToolCall {
                            index,
                            id: block.get("id").and_then(Value::as_str).map(str::to_string),
                            name: block
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            arguments: String::new(),
                        });
                    }
                    Some("redacted_thinking") => {
                        // The upstream returns the whole redacted block at once;
                        // its opaque data is the only reasoning content there is.
                        if let Some(data) = block.get("data").and_then(Value::as_str)
                            && !data.is_empty()
                        {
                            out.push(ChatEvent::Reasoning(data.to_string()));
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let Some(delta) = event.get("delta") else {
                    return Ok(out);
                };
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            out.push(ChatEvent::Delta(text.to_string()));
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta.get("thinking").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            out.push(ChatEvent::Reasoning(text.to_string()));
                        }
                    }
                    Some("input_json_delta") => {
                        let upstream_index =
                            event.get("index").and_then(Value::as_i64).unwrap_or(0);
                        if let Some(index) = self.tool_index.get(&upstream_index).copied() {
                            let partial = delta
                                .get("partial_json")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            if !partial.is_empty() {
                                out.push(ChatEvent::ToolCall {
                                    index,
                                    id: None,
                                    name: None,
                                    arguments: partial.to_string(),
                                });
                            }
                        }
                    }
                    // signatures and citations have no ChatEvent equivalent.
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(reason) = event
                    .pointer("/delta/stop_reason")
                    .and_then(Value::as_str)
                    .filter(|r| !r.is_empty())
                {
                    self.stop_reason = reason.to_string();
                }
                if let Some(usage) = event.get("usage") {
                    self.take_usage(usage);
                }
            }
            "message_stop" => out.extend(self.finish()),
            "error" => {
                // A failed stream must not end with a normal Usage/Done pair afterwards.
                self.done = true;
                return Err(stream_error(event));
            }
            _ => {}
        }
        Ok(out)
    }

    fn take_usage(&mut self, source: &Value) {
        let usage = source.get("usage").unwrap_or(source);
        let input = usage
            .get("input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_read = usage
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cache_write = usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output = usage
            .get("output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if input + cache_write > 0 {
            self.usage.input = input + cache_write;
        }
        if cache_read > 0 {
            self.usage.cached = cache_read;
        }
        if output > 0 {
            self.usage.output = output;
        }
    }

    /// Usage then Done. Called on `message_stop`, and by the provider when the
    /// upstream body ends without one.
    pub fn finish(&mut self) -> Vec<ChatEvent> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        let mut out = vec![ChatEvent::Usage(self.usage)];
        out.push(ChatEvent::Done(self.finish_reason()));
        out
    }

    fn finish_reason(&self) -> FinishReason {
        match self.stop_reason.as_str() {
            "max_tokens" => FinishReason::Length,
            "refusal" => FinishReason::ContentFilter,
            "tool_use" => FinishReason::ToolCalls,
            "end_turn" | "stop_sequence" | "" => {
                if self.saw_tool {
                    FinishReason::ToolCalls
                } else {
                    FinishReason::Stop
                }
            }
            _ => {
                if self.saw_tool {
                    FinishReason::ToolCalls
                } else {
                    FinishReason::Stop
                }
            }
        }
    }
}

fn stream_error(event: &Value) -> ChatError {
    let error = event.get("error").cloned().unwrap_or(Value::Null);
    let kind = error
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("api_error");
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("upstream stream failed");
    ChatError::new(classify_stream_error(kind), message).with_code(kind)
}

pub fn classify_stream_error(kind: &str) -> Kind {
    match kind {
        "overloaded_error" => Kind::Capacity,
        "rate_limit_error" => Kind::RateLimit,
        "insufficient_quota" | "credit_limit_exceeded" | "out_of_credits" => Kind::Quota,
        // A mid-stream API error is never proof that the refresh grant was rejected: only
        // `refresh` turns `invalid_grant`/`access_denied`/`device_revoked` into `Kind::Auth`.
        // Mapping 401/403 bodies to `Kind::Auth` here would mark a healthy account `expired`.
        "authentication_error" | "permission_error" => Kind::Upstream,
        "invalid_request_error" | "not_found_error" => Kind::BadRequest,
        _ => Kind::Upstream,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn request(raw: Value) -> ChatRequest {
        let mut req: ChatRequest = serde_json::from_value(raw).unwrap();
        req.allow_model_fallback = false;
        req
    }

    #[test]
    fn converts_a_tool_conversation_the_way_the_api_expects() {
        let req = request(json!({
            "model": "some-model",
            "temperature": 0.2,
            "top_p": 0.9,
            "stop": ["END"],
            "messages": [
                {"role": "system", "content": "be brief"},
                {"role": "user", "content": "what is 2+2?"},
                {"role": "assistant", "content": "calling a tool", "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "add", "arguments": "{\"a\":2,\"b\":2}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "4"},
                {"role": "user", "content": [{"type": "text", "text": "thanks"}]}
            ],
            "tools": [{"type": "function", "function": {"name": "add", "description": "add numbers", "parameters": {"type": "object", "properties": {"a": {"type": "number"}}}}}],
            "tool_choice": "auto",
            "stream": true
        }));
        let body = anthropic_request(&req, "some-model").unwrap();
        assert_eq!(body["model"], "some-model");
        assert_eq!(body["max_tokens"], 4096);
        assert_eq!(body["stream"], true);
        assert_eq!(body["temperature"], 0.2);
        assert_eq!(body["top_p"], 0.9);
        assert_eq!(body["stop_sequences"], json!(["END"]));
        assert_eq!(
            body["system"],
            json!([{"type": "text", "text": "be brief"}])
        );
        assert_eq!(body["tools"][0]["name"], "add");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(body["tool_choice"], json!({"type": "auto"}));

        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["content"][0]["text"], "what is 2+2?");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"][1]["type"], "tool_use");
        assert_eq!(messages[1]["content"][1]["input"], json!({"a": 2, "b": 2}));
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"][0]["type"], "tool_result");
        assert_eq!(messages[2]["content"][0]["tool_use_id"], "call_1");
        assert_eq!(messages[2]["content"][0]["content"][0]["text"], "4");
        assert_eq!(messages[2]["content"][1]["text"], "thanks");
    }

    #[test]
    fn an_absent_tool_choice_is_not_serialized() {
        let req = request(json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}));
        let body = anthropic_request(&req, "m").unwrap();
        assert!(body.get("tool_choice").is_none());
        assert!(body.get("tools").is_none());
        assert!(body.get("system").is_none());
    }

    #[test]
    fn tool_choice_none_drops_the_tools_entirely() {
        let req = request(json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"type": "function", "function": {"name": "ping", "parameters": {"type": "object"}}}],
            "tool_choice": "none"
        }));
        let body = anthropic_request(&req, "m").unwrap();
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
    }

    #[test]
    fn parallel_tool_calls_false_becomes_auto_without_parallel_use() {
        let req = request(json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"type": "function", "function": {"name": "ping", "parameters": {"type": "object"}}}],
            "parallel_tool_calls": false
        }));
        let body = anthropic_request(&req, "m").unwrap();
        assert_eq!(
            body["tool_choice"],
            json!({"type": "auto", "disable_parallel_tool_use": true})
        );
    }

    #[test]
    fn rejects_counts_it_cannot_honour() {
        // PRD §6: `n != 1` is `unsupported_input`, not a generic bad request.
        for raw in [
            json!({"model": "m", "n": 2, "messages": [{"role": "user", "content": "hi"}]}),
            json!({"model": "m", "n": 0, "messages": [{"role": "user", "content": "hi"}]}),
        ] {
            let req = request(raw.clone());
            let error = anthropic_request(&req, "m").unwrap_err();
            assert_eq!(error.kind, Kind::Unsupported, "{raw}");
            assert_eq!(error.code.as_deref(), Some("unsupported_input"), "{raw}");
        }
        for raw in [
            json!({"model": "m", "n": "two", "messages": [{"role": "user", "content": "hi"}]}),
            json!({"model": "m", "max_tokens": 0, "messages": [{"role": "user", "content": "hi"}]}),
            json!({"model": "m", "max_completion_tokens": 0, "messages": [{"role": "user", "content": "hi"}]}),
            json!({"model": "m", "messages": []}),
        ] {
            let req = request(raw.clone());
            let error = anthropic_request(&req, "m").unwrap_err();
            assert_eq!(error.kind, Kind::BadRequest, "{raw}");
        }
    }

    #[test]
    fn max_completion_tokens_wins_over_max_tokens() {
        let req = request(json!({
            "model": "m",
            "max_tokens": 10,
            "max_completion_tokens": 99,
            "messages": [{"role": "user", "content": "hi"}]
        }));
        let body = anthropic_request(&req, "m").unwrap();
        assert_eq!(body["max_tokens"], 99);
    }

    #[test]
    fn image_audio_and_file_input_are_unsupported_not_dropped() {
        for part in [
            json!({"type": "image_url", "image_url": {"url": "https://x.test/a.png"}}),
            json!({"type": "input_audio", "input_audio": {"data": ""}}),
            json!({"type": "file", "file": {"id": "f"}}),
        ] {
            let req = request(json!({
                "model": "m",
                "messages": [{"role": "user", "content": [part]}]
            }));
            let error = anthropic_request(&req, "m").unwrap_err();
            assert_eq!(error.kind, Kind::Unsupported);
            assert_eq!(error.code.as_deref(), Some("unsupported_input"));
        }
    }

    #[test]
    fn unsupported_response_format_is_rejected() {
        let req = request(json!({
            "model": "m",
            "response_format": {"type": "json_schema"},
            "messages": [{"role": "user", "content": "hi"}]
        }));
        assert_eq!(
            anthropic_request(&req, "m").unwrap_err().kind,
            Kind::Unsupported
        );
        let ok = request(json!({
            "model": "m",
            "response_format": {"type": "text"},
            "messages": [{"role": "user", "content": "hi"}]
        }));
        assert!(anthropic_request(&ok, "m").is_ok());
    }

    fn feed(translator: &mut StreamTranslator, raw: Value) -> Vec<ChatEvent> {
        translator.handle(&raw).unwrap()
    }

    #[test]
    fn stream_maps_thinking_text_and_renumbered_tools() {
        let mut translator = StreamTranslator::new();
        let events = feed(
            &mut translator,
            json!({"type": "message_start", "message": {"id": "msg_9", "usage": {"input_tokens": 5, "cache_read_input_tokens": 3, "output_tokens": 1}}}),
        );
        assert!(events.is_empty());
        assert!(
            feed(
                &mut translator,
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hmm"}})
            ) == vec![ChatEvent::Reasoning("hmm".into())]
        );
        assert!(
            feed(
                &mut translator,
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Hel"}})
            ) == vec![ChatEvent::Delta("Hel".into())]
        );
        assert!(
            feed(
                &mut translator,
                json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_9", "name": "lookup"}})
            ) == vec![ChatEvent::ToolCall {
                index: 0,
                id: Some("toolu_9".into()),
                name: Some("lookup".into()),
                arguments: String::new(),
            }]
        );
        assert!(
            feed(
                &mut translator,
                json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"q\":\"x\"}"}})
            ) == vec![ChatEvent::ToolCall {
                index: 0,
                id: None,
                name: None,
                arguments: "{\"q\":\"x\"}".into(),
            }]
        );
        assert!(
            feed(
                &mut translator,
                json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "toolu_10", "name": "other"}})
            )[0] == ChatEvent::ToolCall {
                index: 1,
                id: Some("toolu_10".into()),
                name: Some("other".into()),
                arguments: String::new(),
            }
        );
        assert!(feed(
            &mut translator,
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 9}})
        )
        .is_empty());
        let finished = feed(&mut translator, json!({"type": "message_stop"}));
        assert_eq!(
            finished,
            vec![
                ChatEvent::Usage(Usage {
                    input: 5,
                    output: 9,
                    cached: 3,
                    reasoning: 0
                }),
                ChatEvent::Done(FinishReason::ToolCalls),
            ]
        );
        // Everything after Done is ignored.
        assert!(feed(&mut translator, json!({"type": "message_stop"})).is_empty());
    }

    #[test]
    fn redacted_thinking_surfaces_as_reasoning() {
        let mut translator = StreamTranslator::new();
        let events = feed(
            &mut translator,
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "redacted_thinking", "data": "opaque"}}),
        );
        assert_eq!(events, vec![ChatEvent::Reasoning("opaque".into())]);
    }

    #[test]
    fn upstream_stream_errors_map_to_kinds() {
        let mut translator = StreamTranslator::new();
        let error = translator
            .handle(
                &json!({"type": "error", "error": {"type": "overloaded_error", "message": "busy"}}),
            )
            .unwrap_err();
        assert_eq!(error.kind, Kind::Capacity);
        assert_eq!(error.code.as_deref(), Some("overloaded_error"));
        // A translator that saw an error is terminal; a new stream starts a new translator.
        let mut translator = StreamTranslator::new();
        assert_eq!(
            translator
                .handle(&json!({"type": "error", "error": {"type": "rate_limit_error", "message": "slow"}}))
                .unwrap_err()
                .kind,
            Kind::RateLimit
        );
        // An `error` event after a 2xx is an API failure, not a rejected refresh grant.
        // `Kind::Auth` would make the router mark the account `expired` (v0.1.9 rule).
        for code in ["authentication_error", "permission_error"] {
            let mut translator = StreamTranslator::new();
            let error = translator
                .handle(&json!({"type": "error", "error": {"type": code, "message": "nope"}}))
                .unwrap_err();
            assert_eq!(error.kind, Kind::Upstream, "{code}");
            assert_eq!(error.code.as_deref(), Some(code));
        }
    }

    #[test]
    fn finish_without_upstream_stop_reason_is_stop() {
        let mut translator = StreamTranslator::new();
        let finished = translator.finish();
        assert_eq!(finished.len(), 2);
        assert_eq!(finished[1], ChatEvent::Done(FinishReason::Stop));
    }

    #[test]
    fn null_optional_counts_are_ignored_like_absent_fields() {
        let req = request(json!({
            "model": "m",
            "n": null,
            "max_completion_tokens": null,
            "max_tokens": 128,
            "messages": [{"role": "user", "content": "hi"}]
        }));
        let body = anthropic_request(&req, "m").unwrap();
        assert_eq!(body["max_tokens"], 128);
    }

    #[test]
    fn non_object_response_format_is_rejected() {
        for raw in [
            json!({"model": "m", "response_format": "json_object", "messages": [{"role": "user", "content": "hi"}]}),
            json!({"model": "m", "response_format": 42, "messages": [{"role": "user", "content": "hi"}]}),
            json!({"model": "m", "response_format": {"type": 123}, "messages": [{"role": "user", "content": "hi"}]}),
        ] {
            let err = anthropic_request(&request(raw.clone()), "m").unwrap_err();
            assert_eq!(err.kind, Kind::BadRequest, "{raw}");
            assert_eq!(err.code.as_deref(), Some("invalid_request_error"), "{raw}");
        }
    }

    #[test]
    fn tool_results_merge_into_a_preceding_user_turn_and_empty_tool_type_is_accepted() {
        let req = request(json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": "before"},
                {"role": "tool", "tool_call_id": "call_1", "content": "result"}
            ],
            "tools": [{"type": "", "function": {"name": "ping", "description": "", "parameters": {"type": "object"}}}]
        }));
        let body = anthropic_request(&req, "m").unwrap();
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1, "adjacent user and tool turns must merge");
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"].as_array().unwrap().len(), 2);
        assert_eq!(body["tools"][0]["name"], "ping");
        assert!(
            body["tools"][0].get("description").is_none(),
            "empty tool description should be omitted"
        );
    }

    #[test]
    fn stream_error_maps_quota_and_suppresses_later_finish() {
        let mut translator = StreamTranslator::new();
        let err = translator
            .handle(&json!({
                "type": "error",
                "error": {"type": "insufficient_quota", "message": "out of credits"}
            }))
            .unwrap_err();
        assert_eq!(err.kind, Kind::Quota);
        assert!(
            translator.finish().is_empty(),
            "finish after a stream error must be a no-op"
        );
    }
}
