//! NDJSON decoder for `alpha/generate` (old bridge `openai_response.go`).
//!
//! Each line is one JSON event. The decoder turns them into [`ChatEvent`]s as soon as a line is
//! complete, so no token waits for the next upstream line. It never lets an upstream error
//! become assistant content, rejects a prematurely ended stream, and de-duplicates the
//! `tool-call` that repeats an incremental `tool-input-*` call.

use std::collections::HashMap;

use ob_core::{ChatError, ChatEvent, FinishReason, Kind, Secret, Usage};
use serde::Deserialize;
use serde_json::Value;

/// Old bridge limit (`openai_response.go:maxEventBytes`): one NDJSON line, 8 MiB.
pub const MAX_EVENT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct Decoder {
    buffer: Vec<u8>,
    api_key: Option<Secret>,
    /// A `finish-step` or `finish` was seen; the stream may now end.
    terminal_seen: bool,
    /// A terminal event (Done or an error) was emitted.
    terminal_sent: bool,
    failed: Option<ChatError>,
    finish_reason: Option<String>,
    usage: Option<Usage>,
    tools: HashMap<String, ToolState>,
    order: Vec<String>,
}

#[derive(Debug)]
struct ToolState {
    index: u32,
    name: String,
    incremental: bool,
}

#[derive(Debug, Deserialize)]
struct UpstreamEvent {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "toolCallId", default)]
    tool_call_id: Option<String>,
    #[serde(rename = "toolName", default)]
    tool_name: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    delta: Option<String>,
    #[serde(rename = "finishReason", default)]
    finish_reason: Option<String>,
    #[serde(default)]
    input: Option<Value>,
    #[serde(default)]
    usage: Option<Value>,
    #[serde(rename = "totalUsage", default)]
    total_usage: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
    #[serde(default)]
    message: Option<String>,
}

impl Decoder {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_api_key(api_key: &[u8]) -> Self {
        Self {
            api_key: Some(Secret::new(api_key.to_vec())),
            ..Self::default()
        }
    }

    /// Feeds transport bytes and returns every event they completed, in order.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Result<ChatEvent, ChatError>> {
        if self.failed.is_some() || self.terminal_sent {
            return Vec::new();
        }
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(index) = self.buffer.iter().position(|byte| *byte == b'\n') {
            if index > MAX_EVENT_BYTES {
                self.fail(protocol("CommandCode event exceeds size limit"));
                break;
            }
            let line: Vec<u8> = self.buffer.drain(..=index).collect();
            self.consume_line(&line[..index], &mut events);
            if self.failed.is_some() {
                break;
            }
        }
        if self.failed.is_none() && self.buffer.len() > MAX_EVENT_BYTES {
            self.fail(protocol("CommandCode event exceeds size limit"));
        }
        if let Some(error) = &self.failed
            && !events.iter().any(Result::is_err)
        {
            events.push(Err(error.clone()));
        }
        events
    }

    /// Ends the stream: flushes a final partial line and emits `Usage`/`Done` if the upstream
    /// terminated on `finish-step` only.
    pub fn finish(&mut self) -> Vec<Result<ChatEvent, ChatError>> {
        if self.failed.is_some() || self.terminal_sent {
            return Vec::new();
        }
        let mut events = Vec::new();
        if !self.buffer.iter().all(u8::is_ascii_whitespace) {
            let line: Vec<u8> = std::mem::take(&mut self.buffer);
            if line.len() > MAX_EVENT_BYTES {
                return vec![Err(protocol("CommandCode event exceeds size limit"))];
            }
            self.consume_line(&line, &mut events);
            if let Some(error) = &self.failed {
                return vec![Err(error.clone())];
            }
        }
        if !self.terminal_seen {
            return vec![Err(protocol(
                "CommandCode stream ended before a terminal event",
            ))];
        }
        self.emit_terminal(&mut events);
        events
    }

    fn consume_line(&mut self, line: &[u8], events: &mut Vec<Result<ChatEvent, ChatError>>) {
        if self.terminal_sent {
            return;
        }
        let trimmed = trim_ascii(line);
        if trimmed.is_empty() {
            return;
        }
        let payload = trimmed
            .strip_prefix(b"data:")
            .map(trim_ascii)
            .unwrap_or(trimmed);
        if payload.is_empty() || payload == b"[DONE]" {
            return;
        }
        let event: UpstreamEvent = match serde_json::from_slice::<UpstreamEvent>(payload) {
            Ok(event) if !event.kind.trim().is_empty() => event,
            _ => {
                self.fail(protocol("invalid CommandCode event"));
                return;
            }
        };
        self.consume_event(event, events);
    }

    fn consume_event(
        &mut self,
        event: UpstreamEvent,
        events: &mut Vec<Result<ChatEvent, ChatError>>,
    ) {
        if self.terminal_sent {
            return;
        }
        match event.kind.as_str() {
            "text-delta" => {
                if let Some(text) = event.text.or(event.delta).filter(|text| !text.is_empty()) {
                    events.push(Ok(ChatEvent::Delta(text)));
                }
            }
            "reasoning-delta" => {
                if let Some(text) = event.text.or(event.delta).filter(|text| !text.is_empty()) {
                    events.push(Ok(ChatEvent::Reasoning(text)));
                }
            }
            "tool-input-start" => {
                let id = first_non_empty([event.id.as_deref(), event.tool_call_id.as_deref()])
                    .map(str::to_string);
                let Some(id) = id else {
                    self.fail(protocol("tool input start is missing an id"));
                    return;
                };
                let name = event.tool_name.unwrap_or_default();
                let index = self.ensure_tool(&id, &name);
                if let Some(tool) = self.tools.get_mut(&id) {
                    tool.incremental = true;
                }
                events.push(Ok(ChatEvent::ToolCall {
                    index,
                    id: Some(id),
                    name: Some(name),
                    arguments: String::new(),
                }));
            }
            "tool-input-delta" => {
                let id = first_non_empty([event.id.as_deref(), event.tool_call_id.as_deref()])
                    .map(str::to_string);
                let Some(id) = id else {
                    self.fail(protocol("tool input delta references an unknown id"));
                    return;
                };
                let Some(tool) = self.tools.get_mut(&id) else {
                    self.fail(protocol("tool input delta references an unknown id"));
                    return;
                };
                let delta = event.delta.unwrap_or_default();
                if delta.is_empty() {
                    return;
                }
                let index = tool.index;
                events.push(Ok(ChatEvent::ToolCall {
                    index,
                    id: None,
                    name: None,
                    arguments: delta,
                }));
            }
            "tool-input-end" => {}
            "tool-call" => {
                let id = first_non_empty([event.tool_call_id.as_deref(), event.id.as_deref()])
                    .map(str::to_string);
                let Some(id) = id else {
                    self.fail(protocol("tool call is missing an id"));
                    return;
                };
                let name = event.tool_name.unwrap_or_default();
                if self.tools.get(&id).is_some_and(|tool| tool.incremental) {
                    let tool = self.tools.get_mut(&id).expect("checked above");
                    if tool.name.is_empty() && !name.is_empty() {
                        tool.name = name.clone();
                        let index = tool.index;
                        events.push(Ok(ChatEvent::ToolCall {
                            index,
                            id: None,
                            name: Some(name),
                            arguments: String::new(),
                        }));
                    }
                    return;
                }
                let arguments = match normalize_tool_input(event.input.as_ref()) {
                    Ok(arguments) => arguments,
                    Err(()) => {
                        self.fail(protocol("tool call input is invalid"));
                        return;
                    }
                };
                let index = self.ensure_tool(&id, &name);
                events.push(Ok(ChatEvent::ToolCall {
                    index,
                    id: Some(id),
                    name: Some(name),
                    arguments,
                }));
            }
            "finish-step" => {
                self.capture_finish(event.finish_reason.as_deref(), event.usage.as_ref());
                self.terminal_seen = true;
            }
            "finish" => {
                let usage = event.total_usage.as_ref().or(event.usage.as_ref());
                self.capture_finish(event.finish_reason.as_deref(), usage);
                self.terminal_seen = true;
                self.emit_terminal(events);
            }
            "error" => {
                let code = upstream_error_code(&event);
                let raw_message = upstream_error_message(&event);
                let message = match &self.api_key {
                    Some(secret) => crate::redact(&raw_message, secret.expose()),
                    None => raw_message,
                };
                self.terminal_seen = true;
                self.terminal_sent = true;
                let error = if crate::is_insufficient_credits(code.as_deref(), Some(&message)) {
                    ChatError::new(Kind::Quota, message)
                        .with_code("insufficient_credits")
                        .with_status(400)
                } else {
                    ChatError::new(Kind::Upstream, message)
                        .with_code("upstream_error")
                        .with_status(502)
                };
                self.failed = Some(error.clone());
                events.push(Err(error));
            }
            _ => {}
        }
    }

    fn ensure_tool(&mut self, id: &str, name: &str) -> u32 {
        if let Some(tool) = self.tools.get_mut(id) {
            if tool.name.is_empty() {
                tool.name = name.to_string();
            }
            return tool.index;
        }
        let index = u32::try_from(self.order.len()).unwrap_or(u32::MAX);
        self.order.push(id.to_string());
        self.tools.insert(
            id.to_string(),
            ToolState {
                index,
                name: name.to_string(),
                incremental: false,
            },
        );
        index
    }

    fn capture_finish(&mut self, reason: Option<&str>, usage: Option<&Value>) {
        if let Some(reason) = reason.map(str::trim).filter(|reason| !reason.is_empty()) {
            self.finish_reason = Some(reason.to_string());
        }
        if let Some(usage) = usage.and_then(parse_usage) {
            self.usage = Some(usage);
        }
    }

    fn emit_terminal(&mut self, events: &mut Vec<Result<ChatEvent, ChatError>>) {
        if self.terminal_sent {
            return;
        }
        // Always emit Usage when upstream reports it: non-stream JSON responses and SQLite
        // request logs both read it, while `ob-server` honours `stream_options.include_usage`
        // when formatting SSE chunks (PRD §5.6).
        if let Some(usage) = self.usage {
            events.push(Ok(ChatEvent::Usage(usage)));
        }
        events.push(Ok(ChatEvent::Done(self.finish_reason())));
        self.terminal_sent = true;
    }

    fn finish_reason(&self) -> FinishReason {
        match self
            .finish_reason
            .as_deref()
            .map(|reason| reason.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("tool-calls" | "tool_calls") => FinishReason::ToolCalls,
            Some("length" | "max_tokens" | "max-tokens" | "max_output_tokens") => {
                FinishReason::Length
            }
            _ => FinishReason::Stop,
        }
    }

    fn fail(&mut self, error: ChatError) {
        self.failed = Some(error);
    }
}

fn parse_usage(value: &Value) -> Option<Usage> {
    let object = value.as_object()?;
    let input = object.get("inputTokens").and_then(Value::as_u64);
    let output = object.get("outputTokens").and_then(Value::as_u64);
    let total = object.get("totalTokens").and_then(Value::as_u64);
    let cached = object
        .get("inputTokenDetails")
        .and_then(|details| details.get("cacheReadTokens"))
        .and_then(Value::as_u64);
    let reasoning = object
        .get("outputTokenDetails")
        .and_then(|details| details.get("reasoningTokens"))
        .and_then(Value::as_u64);
    if input.is_none()
        && output.is_none()
        && total.is_none()
        && cached.is_none()
        && reasoning.is_none()
    {
        return None;
    }
    Some(Usage {
        input: input.unwrap_or(0),
        output: output.unwrap_or(0),
        cached: cached.unwrap_or(0),
        reasoning: reasoning.unwrap_or(0),
    })
}

/// `tool-call.input` is either an object or a string holding one. The returned string is the
/// compact JSON the client's `arguments` field expects; `{}` when absent.
fn normalize_tool_input(raw: Option<&Value>) -> Result<String, ()> {
    let value = match raw {
        None | Some(Value::Null) => return Ok("{}".to_string()),
        Some(Value::String(encoded)) => {
            let parsed: Value = serde_json::from_str(encoded).map_err(|_| ())?;
            if !parsed.is_object() {
                return Err(());
            }
            parsed
        }
        Some(value) if value.is_object() => value.clone(),
        Some(_) => return Err(()),
    };
    serde_json::to_string(&value).map_err(|_| ())
}

fn upstream_error_code(event: &UpstreamEvent) -> Option<String> {
    event
        .error
        .as_ref()
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .map(str::to_string)
}

fn upstream_error_message(event: &UpstreamEvent) -> String {
    if let Some(error) = &event.error {
        if let Some(message) = error
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|message| !message.is_empty())
        {
            return message.to_string();
        }
        if let Some(message) = error
            .as_str()
            .map(str::trim)
            .filter(|message| !message.is_empty())
        {
            return message.to_string();
        }
    }
    event
        .message
        .as_deref()
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .unwrap_or("CommandCode upstream returned an error")
        .to_string()
}

fn first_non_empty<const N: usize>(values: [Option<&str>; N]) -> Option<&str> {
    values
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty())
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map(|index| index + 1)
        .unwrap_or(start);
    &bytes[start..end]
}

fn protocol(message: &str) -> ChatError {
    ChatError::new(Kind::Upstream, message)
        .with_code("protocol_error")
        .with_status(502)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const TEXT: &str = include_str!("../tests/fixtures/commandcode-text.ndjson");
    const REASONING: &str = include_str!("../tests/fixtures/commandcode-reasoning.ndjson");
    const TOOL: &str = include_str!("../tests/fixtures/commandcode-tool.ndjson");
    const ERROR: &str = include_str!("../tests/fixtures/commandcode-error.ndjson");

    fn decode(bytes: &[u8]) -> Vec<Result<ChatEvent, ChatError>> {
        let mut decoder = Decoder::new();
        let mut events = decoder.feed(bytes);
        events.extend(decoder.finish());
        events
    }

    fn ok(events: Vec<Result<ChatEvent, ChatError>>) -> Vec<ChatEvent> {
        events.into_iter().map(Result::unwrap).collect()
    }

    #[test]
    fn text_stream_maps_deltas_usage_and_done() {
        assert_eq!(
            ok(decode(TEXT.as_bytes())),
            vec![
                ChatEvent::Delta("Hel".into()),
                ChatEvent::Delta("lo".into()),
                ChatEvent::Usage(Usage {
                    input: 10,
                    output: 5,
                    cached: 2,
                    reasoning: 0,
                }),
                ChatEvent::Done(FinishReason::Stop),
            ]
        );
    }

    #[test]
    fn any_byte_split_produces_the_same_events() {
        let whole = ok(decode(TEXT.as_bytes()));
        let bytes = TEXT.as_bytes();
        for split in 0..=bytes.len() {
            let mut decoder = Decoder::new();
            let mut events = decoder.feed(&bytes[..split]);
            events.extend(decoder.feed(&bytes[split..]));
            events.extend(decoder.finish());
            assert_eq!(ok(events), whole, "split at {split}");
        }
    }

    #[test]
    fn reasoning_usage_and_length_finish_are_mapped() {
        assert_eq!(
            ok(decode(REASONING.as_bytes())),
            vec![
                ChatEvent::Reasoning("think".into()),
                ChatEvent::Delta("answer".into()),
                ChatEvent::Usage(Usage {
                    input: 4,
                    output: 7,
                    cached: 0,
                    reasoning: 3,
                }),
                ChatEvent::Done(FinishReason::Length),
            ]
        );
    }

    #[test]
    fn tool_stream_deduplicates_the_final_tool_call() {
        let events = ok(decode(TOOL.as_bytes()));
        assert_eq!(
            events,
            vec![
                ChatEvent::ToolCall {
                    index: 0,
                    id: Some("call_1".into()),
                    name: Some("lookup".into()),
                    arguments: String::new(),
                },
                ChatEvent::ToolCall {
                    index: 0,
                    id: None,
                    name: None,
                    arguments: "{\"q\":".into(),
                },
                ChatEvent::ToolCall {
                    index: 0,
                    id: None,
                    name: None,
                    arguments: "\"x\"}".into(),
                },
                ChatEvent::Usage(Usage {
                    input: 2,
                    output: 3,
                    cached: 0,
                    reasoning: 0,
                }),
                ChatEvent::Done(FinishReason::ToolCalls),
            ]
        );
    }

    #[test]
    fn usage_is_emitted_for_logging_and_non_stream_even_without_stream_options() {
        assert_eq!(
            ok(decode(TEXT.as_bytes())),
            vec![
                ChatEvent::Delta("Hel".into()),
                ChatEvent::Delta("lo".into()),
                ChatEvent::Usage(Usage {
                    input: 10,
                    output: 5,
                    cached: 2,
                    reasoning: 0,
                }),
                ChatEvent::Done(FinishReason::Stop),
            ]
        );
    }

    #[test]
    fn partial_usage_defaults_missing_counts_without_clobbering_earlier_usage() {
        let input = concat!(
            r#"{"type":"text-delta","text":"ok"}"#,
            "\n",
            r#"{"type":"finish-step","finishReason":"stop","usage":{"outputTokens":7}}"#,
            "\n",
            r#"{"type":"finish","totalUsage":{}}"#,
            "\n",
        );
        assert_eq!(
            ok(decode(input.as_bytes())),
            vec![
                ChatEvent::Delta("ok".into()),
                ChatEvent::Usage(Usage {
                    input: 0,
                    output: 7,
                    cached: 0,
                    reasoning: 0,
                }),
                ChatEvent::Done(FinishReason::Stop),
            ]
        );
    }

    #[test]
    fn upstream_error_becomes_an_error_never_content() {
        let events = decode(ERROR.as_bytes());
        assert_eq!(events.len(), 1);
        let error = events[0].as_ref().expect_err("error");
        assert_eq!(error.kind, Kind::Upstream);
        assert_eq!(error.code.as_deref(), Some("upstream_error"));
        assert_eq!(error.message, "safe failure");
    }

    #[test]
    fn malformed_oversized_and_premature_streams_are_protocol_errors() {
        let cases: Vec<Vec<u8>> = vec![
            b"{bad}\n".to_vec(),
            vec![b'x'; MAX_EVENT_BYTES + 1],
            br#"{"type":"text-delta","text":"partial"}
"#
            .to_vec(),
        ];
        for bytes in cases {
            let events = decode(&bytes);
            let error = events
                .iter()
                .find_map(|event| event.as_ref().err())
                .expect("protocol error");
            assert_eq!(error.code.as_deref(), Some("protocol_error"), "{error}");
            assert_eq!(error.kind, Kind::Upstream);
        }
    }

    #[test]
    fn terminal_that_precedes_content_stops_later_events() {
        let input = concat!(
            "{\"type\":\"finish\",\"finishReason\":\"stop\"}\n",
            "{\"type\":\"text-delta\",\"text\":\"late\"}\n",
        );
        assert_eq!(
            ok(decode(input.as_bytes())),
            vec![ChatEvent::Done(FinishReason::Stop)]
        );
    }

    #[test]
    fn data_prefix_and_unknown_events_are_tolerated() {
        let input = concat!(
            "data: {\"type\":\"future-event\",\"x\":1}\n",
            "data: {\"type\":\"text-delta\",\"delta\":\"ok\"}\n",
            "data: [DONE]\n",
            "{\"type\":\"finish-step\",\"finishReason\":\"stop\"}\n",
        );
        assert_eq!(
            ok(decode(input.as_bytes())),
            vec![
                ChatEvent::Delta("ok".into()),
                ChatEvent::Done(FinishReason::Stop)
            ]
        );
    }
}
