//! Translation of an internal [`ChatRequest`] to the Command Code `alpha/generate` envelope
//! (old bridge `openai_request.go`).

use std::{
    collections::HashMap,
    time::{SystemTime, UNIX_EPOCH},
};

use ob_core::{ChatError, ChatRequest, Kind, Role};
use serde_json::{Map, Value, json};

/// `alpha/generate` is always streamed; `include_usage` decides whether the terminal event
/// carries a [`ob_core::ChatEvent::Usage`] (old bridge `terminalFrame`).
#[derive(Clone, Debug)]
pub struct Built {
    pub upstream_model: String,
    pub body: Value,
    pub include_usage: bool,
}

/// Builds the upstream body. Validation failures are `BadRequest`; features Command Code cannot
/// carry are `Unsupported`, both of which the router never fails over (PRD §5.5).
pub fn build(
    req: &ChatRequest,
    upstream_model: &str,
    now: SystemTime,
    thread_id: &str,
    environment: &str,
) -> Result<Built, ChatError> {
    if req.messages.is_empty() {
        return Err(invalid("messages are required"));
    }
    reject_unsupported(req)?;

    let mut system = Vec::new();
    let mut messages = Vec::with_capacity(req.messages.len());
    // tool call id -> function name, so a plain OpenAI tool message (which omits
    // `name`) still names its result (`openai_request.go:63-170`).
    let mut tool_names: HashMap<String, String> = HashMap::new();
    for message in &req.messages {
        match message.role {
            Role::System | Role::Developer => {
                let text = text_content(&message.content)?;
                if !text.is_empty() {
                    system.push(text);
                }
            }
            Role::User => {
                messages.push(json!({
                    "role": "user",
                    "content": text_blocks(&message.content)?,
                }));
            }
            Role::Assistant => {
                let mut blocks = text_blocks_optional(&message.content)?;
                for call in message.tool_calls.iter().flatten() {
                    if let (Some(id), Some(name)) = (
                        call.get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|id| !id.is_empty()),
                        call.get("function")
                            .and_then(|function| function.get("name"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|name| !name.is_empty()),
                    ) {
                        tool_names.insert(id.to_string(), name.to_string());
                    }
                    blocks.push(tool_call_block(call)?);
                }
                if blocks.is_empty() {
                    return Err(invalid("assistant message has no supported content"));
                }
                messages.push(json!({"role": "assistant", "content": blocks}));
            }
            Role::Tool => {
                let tool_call_id = message
                    .tool_call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| invalid("tool_call_id is required"))?;
                let text = text_content(&message.content)?;
                let name = message
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .or_else(|| tool_names.get(tool_call_id).map(String::as_str))
                    .unwrap_or("");
                messages.push(json!({
                    "role": "tool",
                    "content": [{
                        "type": "tool-result",
                        "toolCallId": tool_call_id,
                        "toolName": name,
                        "output": {"type": "text", "value": text},
                    }],
                }));
            }
        }
    }
    if messages.is_empty() {
        return Err(invalid(
            "messages contain no user, assistant, or tool content",
        ));
    }

    let mut params = Map::new();
    params.insert("model".into(), Value::String(upstream_model.to_string()));
    params.insert("messages".into(), Value::Array(messages));
    params.insert("stream".into(), Value::Bool(true));
    if !system.is_empty() {
        params.insert("system".into(), Value::String(system.join("\n\n")));
    }
    if let Some(max_tokens) = max_tokens(req) {
        params.insert("max_tokens".into(), Value::from(max_tokens));
    }
    if let Some(temperature) = req.temperature {
        params.insert("temperature".into(), Value::from(temperature));
    }
    if let Some(top_p) = req.top_p {
        params.insert("top_p".into(), Value::from(top_p));
    }
    if let Some(effort) = req
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
    {
        params.insert("reasoning_effort".into(), Value::String(effort.to_string()));
    }
    if let Some(tools) = &req.tools
        && !tools.is_empty()
    {
        params.insert("tools".into(), Value::Array(tools_of(tools)?));
    }

    let body = json!({
        "config": {
            "workingDir": "",
            "date": utc_date(now),
            "environment": environment,
            "structure": [],
            "isGitRepo": false,
            "currentBranch": "",
            "mainBranch": "",
            "gitStatus": "",
            "recentCommits": [],
        },
        "memory": "",
        "taste": Value::Null,
        "skills": Value::Null,
        "permissionMode": "standard",
        "threadId": thread_id,
        "params": Value::Object(params),
    });
    Ok(Built {
        upstream_model: upstream_model.to_string(),
        body,
        include_usage: include_usage(req),
    })
}

fn reject_unsupported(req: &ChatRequest) -> Result<(), ChatError> {
    if let Some(n) = req.extra.get("n") {
        let supported = n.is_null() || n.as_u64() == Some(1);
        if !supported {
            return Err(unsupported("n must be 1"));
        }
    }
    if req.response_format.is_some() {
        return Err(unsupported("response_format is not supported"));
    }
    if req.stop.is_some() {
        return Err(unsupported("stop is not supported"));
    }
    Ok(())
}

fn max_tokens(req: &ChatRequest) -> Option<u64> {
    req.extra
        .get("max_completion_tokens")
        .and_then(Value::as_u64)
        .or(req.max_tokens.map(u64::from))
}

fn include_usage(req: &ChatRequest) -> bool {
    req.extra
        .get("stream_options")
        .and_then(|value| value.get("include_usage"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn tool_call_block(call: &Value) -> Result<Value, ChatError> {
    let id = call
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| invalid("assistant tool call is invalid"))?;
    let kind = match call.get("type") {
        None | Some(Value::Null) => "function",
        Some(Value::String(kind)) => kind.as_str(),
        Some(_) => return Err(invalid("assistant tool call is invalid")),
    };
    let function = call
        .get("function")
        .ok_or_else(|| invalid("assistant tool call is invalid"))?;
    let name = function
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| invalid("assistant tool call is invalid"))?;
    if kind != "function" {
        return Err(invalid("assistant tool call is invalid"));
    }
    let input = parse_tool_arguments(function.get("arguments"))?;
    Ok(json!({
        "type": "tool-call",
        "toolCallId": id,
        "toolName": name,
        "input": input,
    }))
}

fn parse_tool_arguments(raw: Option<&Value>) -> Result<Value, ChatError> {
    let value = match raw {
        None | Some(Value::Null) => return Ok(json!({})),
        Some(Value::String(encoded)) => {
            serde_json::from_str::<Value>(encoded).map_err(|_| tool_arguments_error())?
        }
        Some(value) => value.clone(),
    };
    if value.is_object() {
        Ok(value)
    } else {
        Err(tool_arguments_error())
    }
}

fn tools_of(tools: &[Value]) -> Result<Vec<Value>, ChatError> {
    let mut out = Vec::with_capacity(tools.len());
    for tool in tools {
        if tool.get("type").and_then(Value::as_str) != Some("function") {
            return Err(invalid("only function tools are supported"));
        }
        let function = tool
            .get("function")
            .ok_or_else(|| invalid("only function tools are supported"))?;
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| invalid("only function tools are supported"))?;
        let description = function
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        let input_schema = match function.get("parameters") {
            None | Some(Value::Null) => json!({"type": "object"}),
            Some(Value::Object(_)) => function["parameters"].clone(),
            Some(_) => return Err(invalid("tool parameters must be valid JSON Schema")),
        };
        out.push(json!({
            "type": "function",
            "name": name,
            "description": description,
            "input_schema": input_schema,
        }));
    }
    Ok(out)
}

fn text_content(content: &Value) -> Result<String, ChatError> {
    let blocks = text_blocks(content)?;
    Ok(blocks
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<String>())
}

fn text_blocks_optional(content: &Value) -> Result<Vec<Value>, ChatError> {
    if content.is_null() {
        return Ok(Vec::new());
    }
    text_blocks(content)
}

fn text_blocks(content: &Value) -> Result<Vec<Value>, ChatError> {
    match content {
        Value::Null => Ok(vec![json!({"type": "text", "text": ""})]),
        Value::String(text) => Ok(vec![json!({"type": "text", "text": text})]),
        Value::Array(parts) => {
            let mut blocks = Vec::with_capacity(parts.len());
            for part in parts {
                let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
                let text = part.get("text").and_then(Value::as_str);
                match (kind, text) {
                    ("text" | "input_text", Some(text)) => {
                        blocks.push(json!({"type": "text", "text": text}));
                    }
                    _ => return Err(invalid("unsupported message content block")),
                }
            }
            if blocks.is_empty() {
                return Err(invalid("message content is empty"));
            }
            Ok(blocks)
        }
        _ => Err(invalid("message content must be text")),
    }
}

/// `YYYY-MM-DD` in UTC, from the civil-from-days algorithm. Avoids a date crate for one field.
pub fn utc_date(now: SystemTime) -> String {
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn invalid(message: &str) -> ChatError {
    ChatError::new(Kind::BadRequest, message)
        .with_code("invalid_request")
        .with_status(400)
}

fn unsupported(message: &str) -> ChatError {
    ChatError::new(Kind::Unsupported, message)
        .with_code("unsupported_input")
        .with_status(400)
}

fn tool_arguments_error() -> ChatError {
    invalid("assistant tool arguments must be a valid JSON object")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use ob_core::{Message, Role};

    fn request() -> ChatRequest {
        ChatRequest {
            model: "cc-pro".into(),
            messages: vec![Message {
                role: Role::User,
                content: Value::String("hi".into()),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            }],
            tools: None,
            tool_choice: None,
            max_tokens: Some(64),
            temperature: Some(0.2),
            top_p: None,
            stop: None,
            response_format: None,
            reasoning_effort: None,
            extra: Map::new(),
            allow_model_fallback: false,
            conversation_key: None,
        }
    }

    #[test]
    fn envelope_carries_config_and_params() {
        let built = build(
            &request(),
            "deepseek/deepseek-v4-pro",
            UNIX_EPOCH,
            "thread-1",
            "linux-amd64",
        )
        .expect("build");
        assert_eq!(built.body["config"]["date"], "1970-01-01");
        assert_eq!(built.body["config"]["environment"], "linux-amd64");
        assert_eq!(built.body["permissionMode"], "standard");
        assert_eq!(built.body["threadId"], "thread-1");
        assert_eq!(built.body["taste"], Value::Null);
        assert_eq!(built.body["params"]["model"], "deepseek/deepseek-v4-pro");
        assert_eq!(built.body["params"]["stream"], true);
        assert_eq!(built.body["params"]["max_tokens"], 64);
        assert_eq!(built.body["params"]["temperature"], 0.2);
        assert_eq!(
            built.body["params"]["messages"][0]["content"][0]["text"],
            "hi"
        );
    }

    #[test]
    fn system_messages_join_into_one_system_prompt() {
        let mut req = request();
        req.messages.insert(
            0,
            Message {
                role: Role::System,
                content: Value::String("one".into()),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
        );
        req.messages.insert(
            1,
            Message {
                role: Role::Developer,
                content: json!([{"type": "text", "text": "two"}]),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
        );
        let built = build(&req, "m", UNIX_EPOCH, "t", "linux-amd64").expect("build");
        assert_eq!(built.body["params"]["system"], "one\n\ntwo");
        assert_eq!(
            built.body["params"]["messages"].as_array().unwrap().len(),
            1
        );
    }

    #[test]
    fn assistant_tool_calls_become_tool_call_blocks() {
        let mut req = request();
        req.messages = vec![
            Message {
                role: Role::User,
                content: Value::String("look it up".into()),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
            Message {
                role: Role::Assistant,
                content: Value::Null,
                name: None,
                tool_calls: Some(vec![json!({
                    "id": "call_1",
                    "type": "function",
                    "function": {"name": "lookup", "arguments": "{\"q\":\"x\"}"},
                })]),
                tool_call_id: None,
                reasoning_content: None,
            },
            Message {
                role: Role::Tool,
                content: Value::String("result".into()),
                name: Some("lookup".into()),
                tool_calls: None,
                tool_call_id: Some("call_1".into()),
                reasoning_content: None,
            },
        ];
        let built = build(&req, "m", UNIX_EPOCH, "t", "linux-amd64").expect("build");
        let messages = built.body["params"]["messages"].as_array().unwrap();
        assert_eq!(messages[1]["content"][0]["type"], "tool-call");
        assert_eq!(messages[1]["content"][0]["input"]["q"], "x");
        assert_eq!(messages[2]["content"][0]["type"], "tool-result");
        assert_eq!(messages[2]["content"][0]["output"]["value"], "result");
    }

    #[test]
    fn tool_result_names_resolve_through_the_tool_call_id() {
        let mut req = request();
        req.messages = vec![
            Message {
                role: Role::Assistant,
                content: Value::Null,
                name: None,
                tool_calls: Some(vec![json!({
                    "id": " call_1 ",
                    "type": "function",
                    "function": {"name": " lookup ", "arguments": "{}"},
                })]),
                tool_call_id: None,
                reasoning_content: None,
            },
            // Standard OpenAI callers omit `name` on the tool message.
            Message {
                role: Role::Tool,
                content: Value::String("result".into()),
                name: None,
                tool_calls: None,
                tool_call_id: Some("call_1".into()),
                reasoning_content: None,
            },
        ];
        let built = build(&req, "m", UNIX_EPOCH, "t", "linux-amd64").expect("build");
        assert_eq!(
            built.body["params"]["messages"][1]["content"][0]["toolName"],
            "lookup"
        );
    }

    #[test]
    fn non_string_assistant_tool_call_type_is_rejected() {
        let mut req = request();
        req.messages = vec![Message {
            role: Role::Assistant,
            content: Value::Null,
            name: None,
            tool_calls: Some(vec![json!({
                "id": "call_1",
                "type": 123,
                "function": {"name": "lookup", "arguments": "{}"},
            })]),
            tool_call_id: None,
            reasoning_content: None,
        }];
        let error = build(&req, "m", UNIX_EPOCH, "t", "linux-amd64").expect_err("bad type");
        assert_eq!(error.kind, Kind::BadRequest);
        assert_eq!(error.code.as_deref(), Some("invalid_request"));
    }

    #[test]
    fn tools_are_function_schemas() {
        let mut req = request();
        req.tools = Some(vec![json!({
            "type": "function",
            "function": {"name": "lookup", "description": "d", "parameters": {"type": "object"}},
        })]);
        let built = build(&req, "m", UNIX_EPOCH, "t", "linux-amd64").expect("build");
        assert_eq!(built.body["params"]["tools"][0]["name"], "lookup");
        assert_eq!(
            built.body["params"]["tools"][0]["input_schema"]["type"],
            "object"
        );
    }

    #[test]
    fn unsupported_features_are_rejected_before_any_request() {
        for mutate in [
            (|r: &mut ChatRequest| {
                r.extra.insert("n".into(), json!(2));
            }) as fn(&mut ChatRequest),
            |r: &mut ChatRequest| r.response_format = Some(json!({"type": "json_object"})),
            |r: &mut ChatRequest| r.stop = Some(json!("END")),
        ] {
            let mut req = request();
            mutate(&mut req);
            let error = build(&req, "m", UNIX_EPOCH, "t", "linux-amd64").expect_err("rejected");
            assert_eq!(error.kind, Kind::Unsupported, "{error}");
            assert_eq!(error.code.as_deref(), Some("unsupported_input"));
        }
    }

    #[test]
    fn invalid_messages_stay_bad_requests() {
        let mut req = request();
        req.messages.clear();
        assert_eq!(
            build(&req, "m", UNIX_EPOCH, "t", "x")
                .expect_err("empty")
                .kind,
            Kind::BadRequest
        );
        let mut req = request();
        req.messages[0].content = json!([{"type": "image_url"}]);
        assert_eq!(
            build(&req, "m", UNIX_EPOCH, "t", "x")
                .expect_err("image")
                .kind,
            Kind::BadRequest
        );
    }

    #[test]
    fn max_completion_tokens_wins_over_max_tokens() {
        let mut req = request();
        req.extra.insert("max_completion_tokens".into(), json!(99));
        let built = build(&req, "m", UNIX_EPOCH, "t", "x").expect("build");
        assert_eq!(built.body["params"]["max_tokens"], 99);
    }

    #[test]
    fn usage_is_only_included_on_request() {
        assert!(
            !build(&request(), "m", UNIX_EPOCH, "t", "x")
                .unwrap()
                .include_usage
        );
        let mut req = request();
        req.extra
            .insert("stream_options".into(), json!({"include_usage": true}));
        assert!(
            build(&req, "m", UNIX_EPOCH, "t", "x")
                .unwrap()
                .include_usage
        );
    }

    #[test]
    fn utc_date_matches_known_days() {
        assert_eq!(utc_date(UNIX_EPOCH), "1970-01-01");
        assert_eq!(
            utc_date(UNIX_EPOCH + std::time::Duration::from_secs(1_796_601_600)),
            "2026-12-07"
        );
    }
}
