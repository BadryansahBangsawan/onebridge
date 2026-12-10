//! Gemini SSE → `ChatEvent` (PRD §5.5 event order; `testkit::contract` pins it).

use std::collections::{HashMap, VecDeque};

use bytes::Bytes;
use futures::Stream;
use ob_core::{
    ChatError, ChatEvent, FinishReason, Kind, Usage,
    sse::{SseEvent, SseParser},
};
use serde_json::Value;

use crate::translate::uncloak;

pub fn pump<S>(
    body: S,
    served_model: String,
    tool_names: HashMap<String, String>,
) -> StreamWithState<S>
where
    S: Stream<Item = Result<Bytes, ChatError>> + Send + 'static,
{
    StreamWithState {
        body: Box::pin(body),
        parser: SseParser::new(),
        started: false,
        pending: VecDeque::new(),
        tool_names,
        served_model,
        tool_calls: 0,
        usage: None,
        finish: None,
        done: false,
        failed: false,
        error: None,
    }
}

pub struct StreamWithState<S> {
    body: std::pin::Pin<Box<S>>,
    parser: SseParser,
    started: bool,
    pending: VecDeque<ChatEvent>,
    tool_names: HashMap<String, String>,
    served_model: String,
    tool_calls: u32,
    usage: Option<Usage>,
    finish: Option<FinishReason>,
    done: bool,
    failed: bool,
    error: Option<ChatError>,
}

impl<S> Stream for StreamWithState<S>
where
    S: Stream<Item = Result<Bytes, ChatError>> + Send,
{
    type Item = Result<ChatEvent, ChatError>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use std::task::Poll;
        let this = self.get_mut();
        loop {
            if this.failed {
                return Poll::Ready(None);
            }
            if let Some(event) = this.pending.pop_front() {
                return Poll::Ready(Some(Ok(event)));
            }
            if this.done {
                return Poll::Ready(None);
            }
            if !this.started {
                this.started = true;
                return Poll::Ready(Some(Ok(ChatEvent::Start {
                    served_model: this.served_model.clone(),
                })));
            }
            match this.body.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(bytes))) => {
                    let events = this.parser.feed(&bytes);
                    for event in events {
                        this.handle(event);
                        if this.failed {
                            break;
                        }
                    }
                    if this.failed {
                        this.pending.clear();
                        return Poll::Ready(Some(Err(this.take_error())));
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    this.failed = true;
                    this.pending.clear();
                    return Poll::Ready(Some(Err(error)));
                }
                Poll::Ready(None) => {
                    for event in this.parser.finish() {
                        this.handle(event);
                        if this.failed {
                            break;
                        }
                    }
                    if this.error.is_some() {
                        this.failed = true;
                    }
                    if this.failed {
                        this.pending.clear();
                        return Poll::Ready(Some(Err(this.take_error())));
                    }
                    this.finish_stream();
                }
            }
        }
    }
}

impl<S> StreamWithState<S> {
    fn handle(&mut self, event: SseEvent) {
        match event {
            SseEvent::Done => self.finish_stream(),
            SseEvent::Data(data) => {
                let Ok(value) = serde_json::from_str::<Value>(&data) else {
                    return;
                };
                // Frames come bare or wrapped in `response`; an error may be either (a wrapped
                // `TOS_VIOLATION` must still classify as a ban).
                let payload = value.get("response").cloned().unwrap_or(value);
                if payload.get("error").is_some() {
                    let status = payload
                        .pointer("/error/code")
                        .and_then(Value::as_u64)
                        .unwrap_or(500) as u16;
                    let body = payload.to_string();
                    self.error = Some(crate::error::from_upstream(status, body.as_bytes()));
                    // An error frame ends the turn even when upstream keeps the SSE
                    // connection open for keepalives; poll_next must not process more.
                    self.failed = true;
                    return;
                }
                self.handle_chunk(&payload);
            }
        }
    }

    fn handle_chunk(&mut self, chunk: &Value) {
        if let Some(reason) = chunk
            .pointer("/candidates/0/finishReason")
            .and_then(Value::as_str)
        {
            self.finish = Some(parse_finish_reason(reason));
        }
        if let Some(parts) = chunk
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        self.pending
                            .push_back(ChatEvent::Reasoning(text.to_string()));
                    } else if !text.is_empty() {
                        self.pending.push_back(ChatEvent::Delta(text.to_string()));
                    }
                }
                if let Some(call) = part.get("functionCall") {
                    let name = call.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = call
                        .get("args")
                        .cloned()
                        .unwrap_or_else(|| Value::Object(Default::default()));
                    let id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{}", self.tool_calls));
                    let index = self.tool_calls;
                    self.tool_calls += 1;
                    self.pending.push_back(ChatEvent::ToolCall {
                        index,
                        id: Some(id),
                        name: Some(uncloak(name, &self.tool_names)),
                        arguments: args.to_string(),
                    });
                }
            }
        }
        if let Some(metadata) = chunk.get("usageMetadata") {
            self.usage = Some(parse_usage(metadata));
        }
    }

    fn finish_stream(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        if let Some(usage) = self.usage.take() {
            self.pending.push_back(ChatEvent::Usage(usage));
        }
        let finish = if self.tool_calls > 0 {
            FinishReason::ToolCalls
        } else {
            self.finish.unwrap_or(FinishReason::Stop)
        };
        self.pending.push_back(ChatEvent::Done(finish));
    }

    fn take_error(&mut self) -> ChatError {
        self.error
            .take()
            .unwrap_or_else(|| ChatError::new(Kind::Upstream, "Antigravity stream failed"))
    }
}

fn parse_finish_reason(reason: &str) -> FinishReason {
    match reason {
        "MAX_TOKENS" => FinishReason::Length,
        "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" => FinishReason::ContentFilter,
        _ => FinishReason::Stop,
    }
}

fn parse_usage(metadata: &Value) -> Usage {
    let number = |key: &str| metadata.get(key).and_then(Value::as_u64).unwrap_or(0);
    let mut reasoning = number("thoughtsTokenCount");
    if reasoning == 0 {
        reasoning = metadata
            .get("candidatesTokenDetails")
            .and_then(Value::as_array)
            .map(|details| {
                details
                    .iter()
                    .filter_map(|detail| detail.get("reasoningTokens").and_then(Value::as_u64))
                    .sum()
            })
            .unwrap_or(0);
    }
    Usage {
        input: number("promptTokenCount"),
        output: number("candidatesTokenCount"),
        cached: number("cachedContentTokenCount"),
        reasoning,
    }
}
