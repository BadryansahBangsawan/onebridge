//! OpenAI chunks to [`ChatEvent`]: one parse per chunk, emitted immediately.
//!
//! The event order (PRD §5.5) is enforced here: `Start` once, content only before `Usage`,
//! and `Done` only at `[DONE]`/EOF so a final usage chunk can still precede it.

use std::collections::VecDeque;

use ob_core::{
    ChatError,
    chat::{ChatEvent, FinishReason, Usage},
};
use serde_json::Value;

use crate::error;

pub(crate) struct EventBuilder {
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
    pub fn new(request_model: impl Into<String>) -> Self {
        Self {
            request_model: request_model.into(),
            started: false,
            pending_usage: None,
            finish: None,
            done: false,
            out: VecDeque::new(),
        }
    }

    pub fn take(&mut self) -> Option<Result<ChatEvent, ChatError>> {
        self.out.pop_front()
    }

    pub fn is_done(&self) -> bool {
        self.done && self.out.is_empty()
    }

    /// One `data:` payload of a streaming response.
    pub fn push_data(&mut self, data: &str) {
        if self.done {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            // A comment or an upstream event this protocol does not define; nothing to forward.
            return;
        };
        if value.get("error").is_some_and(|error| !error.is_null()) {
            let error = error::from_stream_error(&value);
            self.fail(error);
            return;
        }
        self.ensure_started(value.get("model").and_then(Value::as_str));
        if let Some(choice) = first_choice(&value) {
            // A gateway that ignores `stream: true` answers one frame with `message`
            // instead of `delta` (OFM wires.mjs reads `choice.delta ?? choice.message`).
            if let Some(delta) =
                object_field(choice, "delta").or_else(|| object_field(choice, "message"))
            {
                self.push_delta(delta);
            }
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finish = Some(finish_reason(reason));
            }
        }
        // Usage is held for `finish_stream`: a `Usage` followed by content would break
        // the wire order the SSE writer depends on, and dropping the content loses answers.
        self.buffer_usage(value.get("usage"));
    }

    /// The `[DONE]` sentinel, or the body ending without one.
    pub fn finish_stream(&mut self) {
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

    /// An error that ends the stream; no `Done` follows it.
    pub fn fail(&mut self, error: ChatError) {
        if self.done {
            return;
        }
        self.ensure_started(None);
        self.out.push_back(Err(error));
        self.done = true;
    }

    /// A whole non-streaming completion body (`application/json`).
    pub fn push_completion(&mut self, value: &Value) {
        if self.done {
            return;
        }
        if value.get("error").is_some_and(|error| !error.is_null()) {
            let error = error::from_stream_error(value);
            self.fail(error);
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

/// `arguments` is a JSON string in the protocol; a few upstreams send an object.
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
    fn a_frame_with_message_instead_of_delta_is_an_answer() {
        let mut builder = EventBuilder::new("m");
        builder.push_data(
            r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"pong"},"finish_reason":"stop"}]}"#,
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
    fn served_model_comes_from_the_first_chunk() {
        let mut builder = EventBuilder::new("requested");
        builder.push_data(r#"{"model":"served","choices":[{"index":0,"delta":{"content":"x"}}]}"#);
        builder.finish_stream();
        let events = drain(&mut builder);
        assert_eq!(
            events[0].as_ref().unwrap(),
            &ChatEvent::Start {
                served_model: "served".to_string()
            }
        );
    }

    #[test]
    fn content_after_an_early_usage_frame_is_kept_and_usage_moves_before_done() {
        let mut builder = EventBuilder::new("m");
        builder.push_data(
            r#"{"choices":[{"index":0,"delta":{"content":"a"},"finish_reason":"stop"}]}"#,
        );
        builder.push_data(r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":4}}"#);
        builder.push_data(r#"{"choices":[{"index":0,"delta":{"content":"late"}}]}"#);
        builder.finish_stream();
        let events: Vec<_> = drain(&mut builder)
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            events,
            vec![
                ChatEvent::Start {
                    served_model: "m".to_string()
                },
                ChatEvent::Delta("a".to_string()),
                ChatEvent::Delta("late".to_string()),
                ChatEvent::Usage(Usage {
                    input: 3,
                    output: 4,
                    ..Usage::default()
                }),
                ChatEvent::Done(FinishReason::Stop),
            ]
        );
    }
}
