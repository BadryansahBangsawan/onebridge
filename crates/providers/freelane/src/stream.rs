//! Turns an OpenCode/Kilo response body into [`ChatEvent`]s.
//!
//! Both upstreams speak OpenAI Chat Completions: SSE `data:` frames, or one JSON document
//! when a gateway ignores `stream: true`. The body shape is decided from its first
//! non-whitespace byte, so a gateway that omits or lies about `Content-Type` still works.

use std::{collections::VecDeque, pin::Pin, time::Duration};

use bytes::Bytes;
use futures::{Stream, StreamExt, stream};
use ob_core::{
    ChatError, ChatEvent, EventStream, FinishReason, Kind, Usage,
    http::with_idle_timeout,
    sse::{SseEvent, SseParser},
};
use serde_json::Value;

use crate::error;

const MAX_JSON_BODY: usize = 16 * 1024 * 1024;

/// A lazily-fed event stream over one successful upstream response.
pub(crate) fn events_from_response(
    response: reqwest::Response,
    request_model: String,
    idle_timeout: Duration,
) -> EventStream {
    let bytes = with_idle_timeout(response.bytes_stream(), idle_timeout);
    let state = State {
        bytes: Box::pin(bytes),
        builder: EventBuilder::new(request_model),
        mode: Mode::Unknown(Vec::new()),
        finished: false,
    };
    Box::pin(stream::unfold(state, |mut state| async move {
        loop {
            if let Some(event) = state.builder.take() {
                return Some((event, state));
            }
            if state.finished {
                return None;
            }
            match state.bytes.next().await {
                Some(Ok(chunk)) => state.feed(chunk),
                Some(Err(error)) => {
                    state.builder.fail(error);
                    state.finished = true;
                }
                None => {
                    state.finish();
                    state.finished = true;
                }
            }
        }
    }))
}

struct State {
    bytes: Pin<Box<dyn Stream<Item = Result<Bytes, ChatError>> + Send>>,
    builder: EventBuilder,
    mode: Mode,
    finished: bool,
}

enum Mode {
    /// Bytes seen so far, until the shape is known (whitespace and a BOM are skipped).
    Unknown(Vec<u8>),
    Sse(SseParser),
    Json(Vec<u8>),
}

impl State {
    fn feed(&mut self, chunk: Bytes) {
        match &mut self.mode {
            Mode::Unknown(buffer) => {
                if buffer.len() + chunk.len() > MAX_JSON_BODY {
                    self.builder.fail(ChatError::new(
                        Kind::Upstream,
                        "free lane response body exceeded the size limit",
                    ));
                    self.finished = true;
                    return;
                }
                buffer.extend_from_slice(&chunk);
                let Some(first) = buffer.iter().find(|byte| !byte.is_ascii_whitespace()) else {
                    return;
                };
                if *first == b'{' || *first == b'[' {
                    let taken = std::mem::take(buffer);
                    self.mode = Mode::Json(taken);
                } else {
                    let taken = std::mem::take(buffer);
                    let mut parser = SseParser::new();
                    self.dispatch_sse(&mut parser, &taken);
                    self.mode = Mode::Sse(parser);
                }
            }
            Mode::Sse(parser) => {
                let events = parser.feed(&chunk);
                self.handle_sse(events);
            }
            Mode::Json(buffer) => {
                if buffer.len() + chunk.len() > MAX_JSON_BODY {
                    self.builder.fail(ChatError::new(
                        Kind::Upstream,
                        "free lane response body exceeded the size limit",
                    ));
                    self.finished = true;
                    return;
                }
                buffer.extend_from_slice(&chunk);
            }
        }
    }

    fn dispatch_sse(&mut self, parser: &mut SseParser, bytes: &[u8]) {
        let events = parser.feed(bytes);
        self.handle_sse(events);
    }

    fn handle_sse(&mut self, events: Vec<SseEvent>) {
        for event in events {
            match event {
                SseEvent::Data(data) => self.builder.push_data(&data),
                SseEvent::Done => {
                    self.builder.finish_stream();
                    self.finished = true;
                    return;
                }
            }
        }
    }

    fn finish(&mut self) {
        match &mut self.mode {
            Mode::Sse(parser) => {
                let events = parser.finish();
                self.handle_sse(events);
                if !self.finished {
                    self.builder.finish_stream();
                }
            }
            Mode::Json(buffer) => {
                if buffer.is_empty() {
                    self.builder.finish_stream();
                } else {
                    match serde_json::from_slice::<Value>(buffer) {
                        Ok(value) => self.builder.push_completion(&value),
                        Err(error) => self.builder.fail(ChatError::new(
                            Kind::Upstream,
                            format!("free lane returned malformed JSON: {error}"),
                        )),
                    }
                }
            }
            Mode::Unknown(_) => self.builder.finish_stream(),
        }
    }
}

/// OpenAI chunks to events. Same ordering rules as the generic OpenAI-compatible provider:
/// `Start` once, content before `Usage`, `Done` last, `[DONE]`/EOF closes the stream.
struct EventBuilder {
    request_model: String,
    started: bool,
    /// Parsed usage is held until `Done` so content that follows an early usage frame is
    /// not dropped, while the wire order stays content-then-usage (PRD §5.5).
    pending_usage: Option<Usage>,
    finish: Option<FinishReason>,
    done: bool,
    out: VecDeque<Result<ChatEvent, ChatError>>,
}

impl EventBuilder {
    fn new(request_model: impl Into<String>) -> Self {
        Self {
            request_model: request_model.into(),
            started: false,
            pending_usage: None,
            finish: None,
            done: false,
            out: VecDeque::new(),
        }
    }

    fn take(&mut self) -> Option<Result<ChatEvent, ChatError>> {
        self.out.pop_front()
    }

    fn push_data(&mut self, data: &str) {
        if self.done {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return;
        };
        if value.get("error").is_some_and(|error| !error.is_null()) {
            self.fail(error::map_stream_error(&value));
            return;
        }
        self.ensure_started(value.get("model").and_then(Value::as_str));
        if let Some(choice) = first_choice(&value) {
            // A gateway that ignores `stream: true` answers one frame with `message`
            // instead of `delta`; Kilo forwards such upstreams (OFM wires.mjs reads
            // `choice.delta ?? choice.message`). Dropping it turns a real answer into an
            // empty stream.
            if let Some(delta) =
                object_field(choice, "delta").or_else(|| object_field(choice, "message"))
            {
                self.push_delta(delta);
            }
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finish = Some(finish_reason(reason));
            }
        }
        self.buffer_usage(value.get("usage"));
    }

    fn finish_stream(&mut self) {
        if self.done {
            return;
        }
        self.ensure_started(None);
        if let Some(usage) = self.pending_usage.take() {
            self.out.push_back(Ok(ChatEvent::Usage(usage)));
        }
        let reason = self.finish.unwrap_or(FinishReason::Stop);
        self.out.push_back(Ok(ChatEvent::Done(reason)));
        self.done = true;
    }

    fn fail(&mut self, error: ChatError) {
        if self.done {
            return;
        }
        self.ensure_started(None);
        self.out.push_back(Err(error));
        self.done = true;
    }

    fn push_completion(&mut self, value: &Value) {
        if self.done {
            return;
        }
        if value.get("error").is_some_and(|error| !error.is_null()) {
            self.fail(error::map_stream_error(value));
            return;
        }
        self.ensure_started(value.get("model").and_then(Value::as_str));
        if let Some(choice) = first_choice(value) {
            let message = object_field(choice, "message")
                .or_else(|| object_field(choice, "delta"))
                .cloned()
                .unwrap_or(Value::Null);
            self.push_delta(&message);
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finish = Some(finish_reason(reason));
            }
        }
        self.buffer_usage(value.get("usage"));
        self.finish_stream();
    }

    fn ensure_started(&mut self, chunk_model: Option<&str>) {
        if self.started {
            return;
        }
        let served_model = chunk_model
            .filter(|model| !model.is_empty())
            .unwrap_or(&self.request_model)
            .to_string();
        self.started = true;
        self.out.push_back(Ok(ChatEvent::Start { served_model }));
    }

    /// The last usage frame wins: gateways send an early frame with partial counts and the
    /// final totals in a later one.
    fn buffer_usage(&mut self, usage: Option<&Value>) {
        let Some(usage) = usage.filter(|usage| usage.is_object()) else {
            return;
        };
        self.pending_usage = Some(parse_usage(usage));
    }

    fn push_delta(&mut self, delta: &Value) {
        let reasoning = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str);
        if let Some(reasoning) = reasoning.filter(|text| !text.is_empty()) {
            self.out
                .push_back(Ok(ChatEvent::Reasoning(reasoning.to_string())));
        }
        if let Some(content) = delta.get("content").and_then(Value::as_str)
            && !content.is_empty()
        {
            self.out
                .push_back(Ok(ChatEvent::Delta(content.to_string())));
        }
        let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) else {
            return;
        };
        for (position, call) in calls.iter().enumerate() {
            let index = call
                .get("index")
                .and_then(Value::as_u64)
                .and_then(|index| u32::try_from(index).ok())
                .unwrap_or(position as u32);
            let id = call.get("id").and_then(Value::as_str).map(str::to_string);
            let function = call.get("function");
            let name = function
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let arguments = function
                .and_then(|function| function.get("arguments"))
                .map(arguments_text)
                .unwrap_or_default();
            self.out.push_back(Ok(ChatEvent::ToolCall {
                index,
                id,
                name,
                arguments,
            }));
        }
    }
}

/// A `delta`/`message` field is read only when it is an object: an explicit `null` (or a
/// scalar) counts as absent so the other field is used (`choice.delta ?? choice.message`).
fn object_field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|field| field.is_object())
}

fn first_choice(value: &Value) -> Option<&Value> {
    let choices = value.get("choices")?.as_array()?;
    choices
        .iter()
        .find(|choice| choice.get("index").and_then(Value::as_u64).unwrap_or(0) == 0)
        .or_else(|| choices.first())
}

fn arguments_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn parse_usage(usage: &Value) -> Usage {
    let number = |path: &[&str]| -> u64 {
        let mut current = usage;
        for key in path {
            let Some(next) = current.get(key) else {
                return 0;
            };
            current = next;
        }
        current.as_u64().unwrap_or(0)
    };
    Usage {
        input: number(&["prompt_tokens"]).max(number(&["input_tokens"])),
        output: number(&["completion_tokens"]).max(number(&["output_tokens"])),
        cached: number(&["prompt_tokens_details", "cached_tokens"]),
        reasoning: number(&["completion_tokens_details", "reasoning_tokens"]),
    }
}

fn finish_reason(reason: &str) -> FinishReason {
    match reason {
        "length" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "content_filter" => FinishReason::ContentFilter,
        _ => FinishReason::Stop,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn drain(builder: &mut EventBuilder) -> Vec<Result<ChatEvent, ChatError>> {
        let mut events = Vec::new();
        while let Some(event) = builder.take() {
            events.push(event);
        }
        events
    }

    #[test]
    fn unbounded_leading_whitespace_is_a_protocol_error() {
        let mut state = State {
            bytes: Box::pin(stream::empty::<Result<Bytes, ChatError>>()),
            builder: EventBuilder::new("m"),
            mode: Mode::Unknown(Vec::new()),
            finished: false,
        };
        state.feed(Bytes::from(vec![b' '; MAX_JSON_BODY + 1]));
        assert!(state.finished);
        let events = drain(&mut state.builder);
        assert!(
            matches!(events.last(), Some(Err(error)) if error.kind == Kind::Upstream),
            "{events:?}"
        );
    }

    #[test]
    fn a_chunk_becomes_events_immediately() {
        let mut builder = EventBuilder::new("opencode/big-pickle");
        builder.push_data(r#"{"choices":[{"delta":{"content":"hi"}}]}"#);
        let events = drain(&mut builder);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0].as_ref().unwrap(),
            &ChatEvent::Start {
                served_model: "opencode/big-pickle".to_string()
            }
        );
        assert_eq!(
            events[1].as_ref().unwrap(),
            &ChatEvent::Delta("hi".to_string())
        );
    }

    #[test]
    fn a_frame_with_message_instead_of_delta_is_an_answer() {
        // Kilo forwards upstreams that ignore `stream: true`: the answer arrives as one
        // frame carrying `message` (OFM wires.mjs reads `choice.delta ?? choice.message`).
        let mut builder = EventBuilder::new("stealth/tinsel-alpha");
        builder.push_data(
            r#"{"model":"stealth/tinsel-alpha","choices":[{"index":0,"message":{"role":"assistant","content":"pong"},"finish_reason":"stop"}]}"#,
        );
        builder.finish_stream();
        let events = drain(&mut builder);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Ok(ChatEvent::Delta(text)) if text == "pong")),
            "{events:?}"
        );
    }

    #[test]
    fn content_after_an_early_usage_frame_is_kept_before_one_usage() {
        let mut builder = EventBuilder::new("m");
        builder.push_data(r#"{"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":0}}"#);
        builder.push_data(r#"{"choices":[{"delta":{"content":"pong"}}]}"#);
        builder.finish_stream();
        let events: Vec<_> = drain(&mut builder)
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ChatEvent::Delta(text) if text == "pong")),
            "{events:?}"
        );
        let usage = events
            .iter()
            .position(|event| matches!(event, ChatEvent::Usage(_)))
            .expect("one usage event");
        let done = events
            .iter()
            .position(|event| matches!(event, ChatEvent::Done(_)))
            .expect("one done event");
        assert!(usage < done, "usage must precede done: {events:?}");
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ChatEvent::Usage(_)))
                .count(),
            1
        );
    }

    #[test]
    fn usage_precedes_done_and_nothing_follows_it() {
        let mut builder = EventBuilder::new("m");
        builder.push_data(r#"{"choices":[{"delta":{"content":"a"}}],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#);
        builder.finish_stream();
        builder.push_data(r#"{"choices":[{"delta":{"content":"late"}}]}"#);
        let events = drain(&mut builder);
        assert!(matches!(events.last(), Some(Ok(ChatEvent::Done(_)))));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Ok(ChatEvent::Usage(_))))
                .count(),
            1
        );
    }
}
