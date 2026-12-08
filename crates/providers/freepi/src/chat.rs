//! One FreePi chat attempt: headers, gate, reactive retries, capacity fallback, and the
//! event stream.
//!
//! The upstream is OpenAI-shaped, so a stream is parsed only enough to turn it into
//! [`ob_core::ChatEvent`]s; payloads are not re-serialised per token. The one rewrite the
//! PRD asks for (the client's model name after a `default_model` fallback) is carried by
//! `ChatEvent::Start { served_model }`; chunks do not name a model.

use std::{
    collections::VecDeque,
    pin::Pin,
    time::{Duration, Instant},
};

use bytes::Bytes;
use futures::{Stream, StreamExt, stream};
use ob_core::{
    Account, ChatError, ChatEvent, ChatRequest, FinishReason, Kind, Usage,
    http::{send_with_header_timeout, with_idle_timeout},
    sse::{SseEvent, SseParser},
};
use serde_json::Value;
use tokio::sync::OwnedSemaphorePermit;
use uuid::Uuid;

use crate::{ads, error};

const MAX_CHAT_BODY: usize = 16 * 1024 * 1024;
const MAX_ERROR_BODY: usize = 64 * 1024;
const MAX_ATTEMPTS: usize = 8;

impl super::provider::Inner {
    pub(crate) async fn start_chat(
        &self,
        acc: &Account,
        mut request: ChatRequest,
    ) -> Result<ob_core::EventStream, ChatError> {
        // Stage marks for `RUST_LOG=ob_freepi=debug`: they split a live TTFT into the
        // crate's own work and the upstream's, with no allocation unless debug is on.
        let started = Instant::now();
        let mut last = started;
        let session = self.session_id(acc).await?;
        let session_us = lap(&mut last);
        let client = self.client_for(acc)?;
        let client_us = lap(&mut last);
        let permit = self.acquire(acc).await?;
        let gate_us = lap(&mut last);
        let token = acc
            .secret
            .expose_str()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                ChatError::new(Kind::Auth, "freepi account has no token").with_code("missing_token")
            })?;
        let requested = request.model.clone();
        let mut target = requested.clone();
        let mut ads_retried = false;
        let mut reset_retried = false;
        let mut capacity_retried = false;
        let mut fallback_used = false;
        let mut upgrade_retried = false;
        let mut last_error: Option<ChatError> = None;

        for attempt in 0..MAX_ATTEMPTS {
            let retry_us = if attempt == 0 { 0 } else { lap(&mut last) };
            let turn_id = Uuid::new_v4().to_string();
            request.model.clone_from(&target);
            self.version.spawn_refresh_if_stale();
            let version = self.version.current();

            let request_body = serde_json::to_vec(&request).map_err(|error| {
                ChatError::new(
                    Kind::BadRequest,
                    format!("request could not be encoded: {error}"),
                )
            })?;
            let encode_us = lap(&mut last);
            let upstream = client
                .post(format!(
                    "{}/v1/chat/completions",
                    self.cfg.base_url.trim_end_matches('/')
                ))
                .bearer_auth(token)
                .header("content-type", "application/json")
                .header("x-client-version", version.as_str())
                .header("x-session-id", session.clone())
                .header("x-turn-id", turn_id.clone())
                .body(request_body)
                .build()
                .map_err(|error| {
                    ChatError::new(
                        Kind::BadRequest,
                        format!("could not build the freepi request: {error}"),
                    )
                })?;
            let sent_at = Instant::now();
            let response =
                send_with_header_timeout(&client, upstream, self.cfg.http.header_timeout).await?;
            let headers_us = lap(&mut last);

            if response.status().is_success() {
                if tracing::enabled!(tracing::Level::DEBUG) {
                    tracing::debug!(
                        provider = "freepi",
                        model = %target,
                        attempt,
                        retry_us,
                        session_us,
                        client_us,
                        gate_us,
                        encode_us,
                        headers_us,
                        total_us = started.elapsed().as_micros() as u64,
                        client_version = %version,
                        version_warm = self.version.has_snapshot(),
                        "freepi chat request accepted"
                    );
                }
                return self
                    .success_stream(response, target, permit, sent_at, attempt)
                    .await;
            }

            let status = response.status().as_u16();
            let headers = response.headers().clone();
            let raw = read_limited(response, MAX_ERROR_BODY, self.cfg.http.idle_timeout)
                .await
                .unwrap_or_default();
            let code = error::error_code(&raw).map(|code| code.to_ascii_lowercase());
            let mapped = error::map_upstream(status, &headers, &raw, error::now_ms());
            last_error = Some(mapped.clone());

            if status == 426 || code.as_deref() == Some("upgrade_required") {
                if upgrade_retried {
                    return Err(mapped);
                }
                upgrade_retried = true;
                if let Ok(catalog) = self.version.force_refresh(Some(token)).await
                    && catalog.version != version
                {
                    continue;
                }
                return Err(mapped);
            }

            if status == 403
                && code.as_deref() == Some("ads_required")
                && !ads_retried
                && self.effective_auto_ad(acc)
            {
                ads_retried = true;
                self.report_ad(acc, &turn_id, ads::context_header(&request).as_deref())
                    .await;
                continue;
            }

            if status == 409 && code.as_deref() == Some("concurrent_session") && !reset_retried {
                reset_retried = true;
                if self.reset_session(acc).await {
                    continue;
                }
                return Err(mapped);
            }

            if status == 409 && code.as_deref() == Some("model_at_capacity") {
                if !capacity_retried {
                    capacity_retried = true;
                    if self.effective_auto_ad(acc) {
                        self.report_ad(acc, &turn_id, ads::context_header(&request).as_deref())
                            .await;
                    }
                    continue;
                }
                if request.allow_model_fallback && !fallback_used {
                    let default_model = match self.version.default_model() {
                        Some(model) => Some(model),
                        None => self
                            .version
                            .ensure(Some(token))
                            .await
                            .ok()
                            .and_then(|catalog| catalog.default_model),
                    };
                    if let Some(default_model) = default_model
                        && default_model != requested
                        && default_model != target
                    {
                        fallback_used = true;
                        target = default_model;
                        continue;
                    }
                }
                return Err(mapped);
            }

            return Err(mapped);
        }

        Err(last_error.unwrap_or_else(|| {
            ChatError::new(
                Kind::Capacity,
                "freepi did not settle after repeated model retries",
            )
            .with_code("model_at_capacity")
        }))
    }

    async fn success_stream(
        &self,
        response: reqwest::Response,
        sent_model: String,
        permit: Option<OwnedSemaphorePermit>,
        sent_at: Instant,
        attempt: usize,
    ) -> Result<ob_core::EventStream, ChatError> {
        let event_stream = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("text/event-stream")
            });
        if event_stream {
            return Ok(sse_stream(
                response,
                sent_model,
                permit,
                self.cfg.http.idle_timeout,
                sent_at,
                attempt,
            ));
        }

        let raw = read_limited(response, MAX_CHAT_BODY, self.cfg.http.idle_timeout).await?;
        let value: Value = serde_json::from_slice(&raw).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("freepi returned malformed JSON: {error}"),
            )
            .with_code("malformed_response")
        })?;
        if value.get("error").is_some_and(|error| !error.is_null()) {
            return Err(error::map_body_error(&value, error::now_ms()));
        }
        let served_model = value
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty())
            .map(str::to_string)
            .unwrap_or(sent_model);
        if tracing::enabled!(tracing::Level::DEBUG) {
            tracing::debug!(
                provider = "freepi",
                attempt,
                to_body_us = sent_at.elapsed().as_micros() as u64,
                "freepi upstream body complete"
            );
        }
        let events = json_events(&value, served_model)?;
        drop(permit);
        Ok(Box::pin(stream::iter(events.into_iter().map(Ok))))
    }
}

/// Closes the stage that began at the previous mark and returns it in microseconds.
fn lap(last: &mut Instant) -> u64 {
    let now = Instant::now();
    let us = now.duration_since(*last).as_micros() as u64;
    *last = now;
    us
}

/// Reads at most `limit` bytes of a body, failing when the upstream stalls past `idle`. The
/// caller may hold the router's and the account's permits, so a silent body must not wait
/// forever. A larger body is truncated; callers that need more treat the result as malformed.
pub(crate) async fn read_limited(
    response: reqwest::Response,
    limit: usize,
    idle: Duration,
) -> Result<Vec<u8>, ChatError> {
    let mut stream = Box::pin(with_idle_timeout(response.bytes_stream(), idle));
    let mut buffer = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        let remaining = limit.saturating_sub(buffer.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        buffer.extend_from_slice(&chunk[..take]);
        if take < chunk.len() {
            break;
        }
    }
    Ok(buffer)
}

fn sse_stream(
    response: reqwest::Response,
    served_model: String,
    permit: Option<OwnedSemaphorePermit>,
    idle_timeout: Duration,
    sent_at: Instant,
    attempt: usize,
) -> ob_core::EventStream {
    let inner: Pin<Box<dyn Stream<Item = Result<Bytes, ChatError>> + Send>> = Box::pin(
        with_idle_timeout(Box::pin(response.bytes_stream()), idle_timeout),
    );
    let state = SseState {
        inner,
        parser: SseParser::new(),
        pending: VecDeque::new(),
        served_model,
        started: false,
        saw_tool_calls: false,
        usage: None,
        finish: None,
        done: false,
        sent_at,
        attempt,
        first_byte_logged: false,
        guard: Some(String::new()),
        _permit: permit,
    };

    Box::pin(stream::unfold(state, |mut state| async move {
        loop {
            if let Some(item) = state.pending.pop_front() {
                return Some((item, state));
            }
            if state.done {
                return None;
            }
            match state.inner.as_mut().next().await {
                Some(Ok(chunk)) => {
                    if !state.first_byte_logged {
                        state.first_byte_logged = true;
                        if tracing::enabled!(tracing::Level::DEBUG) {
                            tracing::debug!(
                                provider = "freepi",
                                model = %state.served_model,
                                attempt = state.attempt,
                                to_first_byte_us = state.sent_at.elapsed().as_micros() as u64,
                                first_chunk_bytes = chunk.len(),
                                "freepi upstream first byte"
                            );
                        }
                    }
                    for event in state.parser.feed(&chunk) {
                        process_sse(event, &mut state);
                        if state.done {
                            break;
                        }
                    }
                }
                Some(Err(error)) => {
                    state.pending.clear();
                    state.done = true;
                    return Some((Err(error), state));
                }
                None => {
                    for event in state.parser.finish() {
                        process_sse(event, &mut state);
                        if state.done {
                            break;
                        }
                    }
                    if !state.done {
                        finish_stream(&mut state);
                    }
                }
            }
        }
    }))
}

struct SseState {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, ChatError>> + Send>>,
    parser: SseParser,
    pending: VecDeque<Result<ChatEvent, ChatError>>,
    served_model: String,
    started: bool,
    saw_tool_calls: bool,
    usage: Option<Usage>,
    finish: Option<FinishReason>,
    done: bool,
    sent_at: Instant,
    attempt: usize,
    first_byte_logged: bool,
    /// First assistant content, held back until it can be compared with the cross-account
    /// refusal. `None` once the text diverged from it and streams through unchanged.
    guard: Option<String>,
    _permit: Option<OwnedSemaphorePermit>,
}

/// The verbatim refusal FreePi sends as assistant text (HTTP 200, zero tokens) when the
/// conversation was created on another account. It is a routing fact, never an answer.
const FOREIGN_CONVERSATION: &str = "This conversation belongs to another Freepi account. Sharing or rotating accounts isn't allowed; use one account per person.";

fn foreign_error() -> ChatError {
    ChatError::new(
        Kind::Conversation,
        "freepi refused this conversation on this account",
    )
    .with_code("conversation_foreign")
}

/// Whitespace-insensitive form, so the guard survives chunk boundaries and a client that
/// re-wraps the text.
fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_foreign_refusal(text: &str) -> bool {
    normalize(text).eq_ignore_ascii_case(&normalize(FOREIGN_CONVERSATION))
}

/// Hold back the first content until it either matches the refusal in full (an error the
/// router can fail over from) or diverges from it (a real answer).
fn push_content(state: &mut SseState, content: String) {
    let Some(guard) = state.guard.as_mut() else {
        state.pending.push_back(Ok(ChatEvent::Delta(content)));
        return;
    };
    guard.push_str(&content);
    let seen = normalize(guard).to_ascii_lowercase();
    let expected = normalize(FOREIGN_CONVERSATION).to_ascii_lowercase();
    if seen == expected {
        state.guard = None;
        push_error(state, foreign_error());
        return;
    }
    if seen.len() < expected.len() && expected.starts_with(&seen) {
        return;
    }
    let held = state.guard.take().unwrap_or_default();
    if !held.is_empty() {
        state.pending.push_back(Ok(ChatEvent::Delta(held)));
    }
}

/// Flushes held content before an event that is not content (reasoning, a tool call, or the
/// end of the stream), so arrival order reaches the client unchanged. An empty guard stays
/// armed: no content has been seen yet, so later content is still checked against the refusal.
fn flush_guard(state: &mut SseState) {
    if state.guard.as_ref().is_none_or(String::is_empty) {
        return;
    }
    let held = state.guard.take().unwrap_or_default();
    state.pending.push_back(Ok(ChatEvent::Delta(held)));
}

fn ensure_started(state: &mut SseState, chunk_model: Option<&str>) {
    if state.started {
        return;
    }
    let served_model = chunk_model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| state.served_model.clone());
    state.started = true;
    state
        .pending
        .push_back(Ok(ChatEvent::Start { served_model }));
}

fn process_sse(event: SseEvent, state: &mut SseState) {
    match event {
        SseEvent::Done => finish_stream(state),
        SseEvent::Data(data) => {
            if data.trim().is_empty() {
                return;
            }
            let Ok(value) = serde_json::from_str::<Value>(&data) else {
                push_error(
                    state,
                    ChatError::new(Kind::Upstream, "freepi sent an SSE event that is not JSON")
                        .with_code("malformed_response"),
                );
                return;
            };
            if value.get("error").is_some_and(|error| !error.is_null()) {
                push_error(state, error::map_body_error(&value, error::now_ms()));
                return;
            }
            ensure_started(state, value.get("model").and_then(Value::as_str));
            if let Some(usage) = usage_from(value.get("usage")) {
                merge_usage(&mut state.usage, usage);
            }
            let Some(choice) = first_choice(&value) else {
                return;
            };
            if let Some(delta) = choice.get("delta") {
                if let Some(reasoning) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                    .filter(|reasoning| !reasoning.is_empty())
                {
                    flush_guard(state);
                    state
                        .pending
                        .push_back(Ok(ChatEvent::Reasoning(reasoning.to_string())));
                }
                if let Some(content) = content_text(delta.get("content"))
                    && !content.is_empty()
                {
                    push_content(state, content);
                    if state.done {
                        return;
                    }
                }
                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    flush_guard(state);
                    for (index, call) in calls.iter().enumerate() {
                        state.saw_tool_calls = true;
                        state.pending.push_back(Ok(ChatEvent::ToolCall {
                            index: call
                                .get("index")
                                .and_then(Value::as_u64)
                                .and_then(|index| u32::try_from(index).ok())
                                .unwrap_or(index as u32),
                            id: call
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|id| !id.is_empty())
                                .map(str::to_string),
                            name: call
                                .pointer("/function/name")
                                .and_then(Value::as_str)
                                .filter(|name| !name.is_empty())
                                .map(str::to_string),
                            arguments: call
                                .pointer("/function/arguments")
                                .map(arguments_text)
                                .unwrap_or_default(),
                        }));
                    }
                }
            }
            if let Some(reason) = choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .filter(|reason| !reason.is_empty())
            {
                state.finish = Some(finish_reason(reason));
            }
        }
    }
}

fn finish_stream(state: &mut SseState) {
    if state.done {
        return;
    }
    ensure_started(state, None);
    flush_guard(state);
    if let Some(usage) = state.usage.take() {
        state.pending.push_back(Ok(ChatEvent::Usage(usage)));
    }
    let default_finish = if state.saw_tool_calls {
        FinishReason::ToolCalls
    } else {
        FinishReason::Stop
    };
    state.pending.push_back(Ok(ChatEvent::Done(
        state.finish.take().unwrap_or(default_finish),
    )));
    state.done = true;
}

fn push_error(state: &mut SseState, error: ChatError) {
    state.pending.clear();
    state.done = true;
    state.pending.push_back(Err(error));
}

fn first_choice(value: &Value) -> Option<&Value> {
    let choices = value.get("choices")?.as_array()?;
    choices
        .iter()
        .find(|choice| choice.get("index").and_then(Value::as_u64).unwrap_or(0) == 0)
        .or_else(|| choices.first())
}

fn json_events(value: &Value, served_model: String) -> Result<Vec<ChatEvent>, ChatError> {
    let choice = first_choice(value).ok_or_else(|| {
        ChatError::new(Kind::Upstream, "freepi response has no choices")
            .with_code("malformed_response")
    })?;
    let message = choice.get("message").unwrap_or(&Value::Null);
    let mut events = vec![ChatEvent::Start { served_model }];
    if let Some(reasoning) = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str)
        .filter(|reasoning| !reasoning.is_empty())
    {
        events.push(ChatEvent::Reasoning(reasoning.to_string()));
    }
    if let Some(content) = content_text(message.get("content"))
        && !content.is_empty()
    {
        if is_foreign_refusal(&content) {
            return Err(foreign_error());
        }
        events.push(ChatEvent::Delta(content));
    }
    let mut saw_tool_calls = false;
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for (index, call) in calls.iter().enumerate() {
            saw_tool_calls = true;
            events.push(ChatEvent::ToolCall {
                index: call
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|index| u32::try_from(index).ok())
                    .unwrap_or(index as u32),
                id: call
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string),
                name: call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string),
                arguments: call
                    .pointer("/function/arguments")
                    .map(arguments_text)
                    .unwrap_or_default(),
            });
        }
    }
    if let Some(usage) = usage_from(value.get("usage")) {
        events.push(ChatEvent::Usage(usage));
    }
    let default_finish = if saw_tool_calls {
        FinishReason::ToolCalls
    } else {
        FinishReason::Stop
    };
    events.push(ChatEvent::Done(
        choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty())
            .map(finish_reason)
            .unwrap_or(default_finish),
    ));
    Ok(events)
}

fn content_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(""),
        ),
        _ => None,
    }
}

fn arguments_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn merge_usage(slot: &mut Option<Usage>, incoming: Usage) {
    match slot {
        Some(existing) => {
            if incoming.input > 0 {
                existing.input = incoming.input;
            }
            if incoming.output > 0 {
                existing.output = incoming.output;
            }
            if incoming.cached > 0 {
                existing.cached = incoming.cached;
            }
            if incoming.reasoning > 0 {
                existing.reasoning = incoming.reasoning;
            }
        }
        None => *slot = Some(incoming),
    }
}

fn usage_from(value: Option<&Value>) -> Option<Usage> {
    let usage = value?;
    let number = |path: &str| usage.pointer(path).and_then(Value::as_u64).unwrap_or(0);
    let mapped = Usage {
        input: number("/prompt_tokens").max(number("/input_tokens")),
        output: number("/completion_tokens").max(number("/output_tokens")),
        cached: number("/prompt_tokens_details/cached_tokens")
            .max(number("/prompt_cache_hit_tokens"))
            .max(number("/cache_read_input_tokens")),
        reasoning: number("/completion_tokens_details/reasoning_tokens"),
    };
    (mapped != Usage::default()).then_some(mapped)
}

fn finish_reason(reason: &str) -> FinishReason {
    match reason {
        "length" | "max_tokens" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "content_filter" => FinishReason::ContentFilter,
        _ => FinishReason::Stop,
    }
}
