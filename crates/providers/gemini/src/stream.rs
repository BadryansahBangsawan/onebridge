//! `StreamGenerate` JSPB parser and the `ChatEvent` state machine.
//!
//! gsb reads a length-prefixed sequence of JSON envelopes (`internal/gemini/parser.go:728`,
//! `stream.go:736`). Each `wrb.fr` envelope carries an inner JSPB array: ids at `[1]`, a
//! context token at `[25]`, the answered model at `[39]/[42]`, tool activity at `[6]` and the
//! candidates at `[4]`. Candidate text and thoughts are **cumulative**, so the stream emits
//! only the suffix (gsb `remainingStreamTail`).

use std::{
    collections::VecDeque,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use futures::Stream;
use ob_core::{ChatError, ChatEvent, EventStream, FinishReason, Kind, stages};
use serde_json::Value;
use tokio::time::{Instant, Sleep, sleep_until};

use crate::{
    canned,
    catalog::ModelInfo,
    error::classify_rpc_code,
    grounding::{self, GroundingSource},
    media::GeneratedMedia,
    session::{Continuation, SessionSaver},
    toolbridge::{self, Contract},
};

const MAX_BUFFER_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedFrame {
    pub rcid: String,
    pub text: String,
    pub thoughts: String,
    pub done: bool,
    pub grounding: Vec<GroundingSource>,
    pub media: Vec<GeneratedMedia>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedLine {
    pub cid: String,
    pub grounding: Vec<GroundingSource>,
    pub rid: String,
    pub context_token: String,
    pub answered_model_id: String,
    pub answered_model_label: String,
    pub activity: String,
    pub stream_end: bool,
    pub frames: Vec<ParsedFrame>,
}

/// Parses one line of the response into the values OneBridge uses.
pub fn parse_line(line: &str) -> Result<Option<ParsedLine>, ChatError> {
    let line = line.trim();
    if line.is_empty()
        || line == ")]}'"
        || line == ")]}"
        || line.chars().all(|c| c.is_ascii_digit())
    {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(line)
        .map_err(|error| protocol(&format!("malformed gemini stream frame: {error}")))?;
    parse_value(&value)
}

/// Parses an already-decoded envelope.
pub fn parse_value(value: &Value) -> Result<Option<ParsedLine>, ChatError> {
    let Some(parts) = value.as_array() else {
        return Err(protocol("gemini stream frame is not an array"));
    };
    let mut result = ParsedLine::default();
    for part in parts {
        let Some(part) = part.as_array() else {
            continue;
        };
        let tag = part.first().and_then(Value::as_str).unwrap_or_default();
        match tag {
            "er" => {
                let code = last_positive_int(part).unwrap_or(502);
                return Err(classify_rpc_code(code, &snippet(part)));
            }
            "e" | "di" | "af.httprm" => {
                result.stream_end = true;
                continue;
            }
            "wrb.fr" => {}
            _ => continue,
        }
        if let Some(error) = error_extension(part) {
            return Err(error);
        }
        let Some(inner) = part.get(2).filter(|value| !value.is_null()) else {
            continue;
        };
        let pj: Value = match inner {
            Value::String(raw) => serde_json::from_str(raw)
                .map_err(|error| protocol(&format!("malformed gemini frame payload: {error}")))?,
            other => other.clone(),
        };
        let Some(pj) = pj.as_array() else {
            return Err(protocol("gemini frame payload is not an array"));
        };
        if let Some(ids) = pj.get(1).and_then(Value::as_array) {
            if let Some(cid) = ids.first().and_then(Value::as_str) {
                result.cid = cid.to_string();
            }
            if let Some(rid) = ids.get(1).and_then(Value::as_str) {
                result.rid = rid.to_string();
            }
        }
        if let Some(token) = jspb_field(pj, 25).and_then(Value::as_str) {
            result.context_token = token.to_string();
        }
        if let Some(id) = jspb_field(pj, 39).and_then(Value::as_str)
            && is_hex_id(id)
        {
            result.answered_model_id = id.to_string();
            if let Some(label) = jspb_field(pj, 42).and_then(Value::as_str) {
                result.answered_model_label = label.to_string();
            }
        }
        if let Some(tool_status) = jspb_field(pj, 6).and_then(Value::as_array)
            && let Some(activity) = tool_status.first().and_then(Value::as_str)
        {
            result.activity = activity.to_string();
        }
        if let Some(candidates) = jspb_field(pj, 4).and_then(Value::as_array) {
            for candidate in candidates {
                if let Some(candidate) = candidate.as_array()
                    && let Some(frame) = parse_candidate(candidate)
                {
                    result.grounding = grounding::merge(result.grounding, frame.grounding.clone());
                    result.frames.push(frame);
                }
            }
        }
    }
    Ok(Some(result))
}

fn parse_candidate(candidate: &[Value]) -> Option<ParsedFrame> {
    let mut frame = ParsedFrame::default();
    if let Some(rcid) = candidate.first().and_then(Value::as_str) {
        frame.rcid = rcid.to_string();
    }
    if let Some(text) = candidate
        .get(1)
        .and_then(Value::as_array)
        .and_then(|parts| parts.first())
        .and_then(Value::as_str)
    {
        frame.text = text.to_string();
    }
    if let Some(thoughts) = jspb_field(candidate, 37)
        .and_then(Value::as_array)
        .and_then(|outer| outer.first())
        .and_then(Value::as_array)
        .and_then(|inner| inner.first())
        .and_then(Value::as_str)
    {
        frame.thoughts = thoughts.to_string();
    }
    if let Some(status) = candidate.get(8).and_then(Value::as_array)
        && let Some(code) = status.first().and_then(Value::as_i64)
        && code == 2
    {
        frame.done = true;
    }
    frame.grounding = grounding::from_candidate(candidate);
    frame.media = crate::media::from_candidate(candidate);
    let (text, extra_thoughts) = sanitize_inline_thinking(&frame.text);
    frame.text = text;
    if !extra_thoughts.is_empty() {
        if frame.thoughts.is_empty() {
            frame.thoughts = extra_thoughts;
        } else {
            frame.thoughts.push('\n');
            frame.thoughts.push_str(&extra_thoughts);
        }
    }
    Some(frame)
}

/// Removes inline `<think>` / `<thinking>` / `<thought>` blocks (and fenced ```thinking
/// blocks) from answer text and returns their contents as reasoning. An unclosed block is
/// treated as reasoning from its start: Gemini sometimes withholds the closing tag until the
/// answer is complete, and leaking it would put the thought process in the answer.
pub fn sanitize_inline_thinking(text: &str) -> (String, String) {
    let mut answer = String::with_capacity(text.len());
    let mut thoughts = String::new();
    let mut rest = text;
    loop {
        let lower = rest.to_ascii_lowercase();
        let open = ["<think", "<thinking", "<thought"]
            .iter()
            .filter_map(|tag| lower.find(tag))
            .min();
        let fence = lower.find("```thinking");
        let (start, marker_len, is_fence) = match (open, fence) {
            (Some(open), Some(fence)) if fence < open => (fence, "```thinking".len(), true),
            (Some(open), _) => {
                let tag_end = lower[open..].find('>').map(|end| open + end + 1);
                match tag_end {
                    Some(end) => (open, end - open, false),
                    None => break,
                }
            }
            (None, Some(fence)) => (fence, "```thinking".len(), true),
            (None, None) => break,
        };
        answer.push_str(&rest[..start]);
        let after_open = &rest[start + marker_len..];
        if is_fence {
            // ```thinking [label]\n ... ```
            let content_start = after_open.find('\n').map(|index| index + 1).unwrap_or(0);
            let close = after_open[content_start..].find("```");
            match close {
                Some(close) => {
                    thoughts.push_str(after_open[content_start..content_start + close].trim());
                    thoughts.push('\n');
                    rest = &after_open[content_start + close + 3..];
                }
                None => {
                    thoughts.push_str(after_open[content_start..].trim());
                    rest = "";
                    break;
                }
            }
            continue;
        }
        // Find the matching close tag for this open tag family.
        let family = ["think", "thinking", "thought"]
            .iter()
            .find(|tag| lower[start..].starts_with(&format!("<{tag}")))
            .copied()
            .unwrap_or("think");
        let close_tag = format!("</{family}");
        if let Some(close) = after_open.to_ascii_lowercase().find(&close_tag) {
            thoughts.push_str(after_open[..close].trim());
            thoughts.push('\n');
            let after_close = &after_open[close..];
            rest = after_close
                .find('>')
                .map(|end| &after_close[end + 1..])
                .unwrap_or("");
        } else {
            thoughts.push_str(after_open.trim());
            rest = "";
            break;
        }
    }
    answer.push_str(rest);
    (
        answer.trim().to_string(),
        thoughts.trim_end_matches('\n').to_string(),
    )
}

fn jspb_field(array: &[Value], index: usize) -> Option<&Value> {
    if array.is_empty() {
        return None;
    }
    if let Some(value) = array.get(index)
        && !value.is_null()
        && (index < array.len() - 1 || !value.is_object())
    {
        return Some(value);
    }
    // Sparse JSPB turns trailing nulls into a map keyed by 1-based index.
    if let Some(Value::Object(map)) = array.last() {
        return map.get(&(index + 1).to_string());
    }
    None
}

fn is_hex_id(id: &str) -> bool {
    (14..=16).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn last_positive_int(part: &[Value]) -> Option<i64> {
    part.iter().rev().find_map(|value| {
        value
            .as_i64()
            .or_else(|| value.as_f64().map(|number| number as i64))
            .filter(|number| *number > 0)
    })
}

fn error_extension(part: &[Value]) -> Option<ChatError> {
    let extension = part.get(5)?.as_array()?;
    let list = extension.get(2)?.as_array()?;
    for item in list {
        let Some(item) = item.as_array() else {
            continue;
        };
        if let Some(sub) = item.get(1).and_then(Value::as_array)
            && let Some(code) = sub.first().and_then(|value| {
                value.as_i64().or_else(|| {
                    value
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(Value::as_i64)
                })
            })
            && code > 0
        {
            return Some(classify_rpc_code(code, &snippet(part)));
        }
    }
    None
}

fn snippet(part: &[Value]) -> String {
    let raw = Value::Array(part.to_vec()).to_string();
    let mut out: String = raw.chars().take(200).collect();
    if raw.chars().count() > 200 {
        out.push('…');
    }
    out
}

fn protocol(message: &str) -> ChatError {
    ChatError::new(Kind::Upstream, message.to_string()).with_code("upstream_parse_error")
}

/// Incremental envelope scanner: strips `)]}'`, length lines and whitespace, then decodes every
/// complete JSON value. A value that is not complete yet stays buffered. Bytes are buffered,
/// not strings: a wreq chunk can split a multi-byte character, and a `String` buffer would
/// reject the whole reply for one emoji on a chunk boundary.
#[derive(Default)]
pub struct Scanner {
    buffer: Vec<u8>,
}

impl Scanner {
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Value>, ChatError> {
        self.buffer.extend_from_slice(chunk);
        if self.buffer.len() > MAX_BUFFER_BYTES {
            self.buffer.clear();
            return Err(protocol("gemini stream frame exceeds 16 MiB"));
        }
        self.drain(false)
    }

    pub fn finish(&mut self) -> Result<Vec<Value>, ChatError> {
        let values = self.drain(true)?;
        if !self.buffer.trim_ascii().is_empty() {
            return Err(protocol("gemini stream ended inside a frame"));
        }
        Ok(values)
    }

    fn drain(&mut self, flush: bool) -> Result<Vec<Value>, ChatError> {
        let valid_len = match std::str::from_utf8(&self.buffer) {
            Ok(text) => text.len(),
            Err(error) if error.error_len().is_none() && !flush => error.valid_up_to(),
            Err(_) => {
                self.buffer.clear();
                return Err(protocol("gemini stream chunk is not UTF-8"));
            }
        };
        let text = std::str::from_utf8(&self.buffer[..valid_len])
            .map_err(|_| protocol("gemini stream chunk is not UTF-8"))?;
        let mut cursor = 0usize;
        let mut values = Vec::new();
        loop {
            let rest = &text[cursor..];
            let trimmed = rest.trim_start();
            cursor += rest.len() - trimmed.len();
            if cursor >= valid_len {
                break;
            }
            let rest = &text[cursor..];
            if rest.starts_with(")]}'") {
                cursor += 4;
                continue;
            }
            if rest.starts_with(")]}") {
                if rest.len() == 3 && !flush {
                    break;
                }
                cursor += 3;
                continue;
            }
            // A chunk boundary can split the XSSI prefix; wait for the rest.
            if !flush && ")]}'".starts_with(rest) {
                break;
            }
            if rest.starts_with(|c: char| c.is_ascii_digit()) {
                let Some(newline) = rest.find('\n') else {
                    if flush && rest.chars().all(|c| c.is_ascii_digit()) {
                        cursor = valid_len;
                    }
                    break;
                };
                let head = rest[..newline].trim();
                if !head.is_empty() && head.chars().all(|c| c.is_ascii_digit()) {
                    cursor += newline + 1;
                    continue;
                }
            }
            let mut deserializer = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
            match deserializer.next() {
                Some(Ok(value)) => {
                    cursor += deserializer.byte_offset();
                    values.push(value);
                }
                Some(Err(error)) if error.is_eof() => break,
                Some(Err(error)) => {
                    self.buffer.drain(..cursor);
                    self.buffer.clear();
                    return Err(protocol(&format!("malformed gemini stream frame: {error}")));
                }
                None => break,
            }
        }
        self.buffer.drain(..cursor);
        Ok(values)
    }
}

/// Bytes held back while tool-turn prose streams before the 2000-byte gate. A refusal whose
/// first tool word arrives within this many bytes of the text is still a pre-commit error.
const EARLY_TAIL: usize = 512;

/// Builds the event stream from the response body. `Start` is emitted only once the answered
/// model is known and accepted, so a downgrade fails before the router commits.
// The turn needs its model identity, tool contract, response format, continuation saver and
// grounding handles; bundling them would add a struct used once and hide the call sites.
#[allow(clippy::too_many_arguments)]
pub fn events(
    body: Pin<Box<dyn Stream<Item = Result<Bytes, ChatError>> + Send>>,
    model: ModelInfo,
    requested: String,
    no_frame_timeout: Duration,
    tools: Option<Contract>,
    json_object: bool,
    saver: Option<Arc<SessionSaver>>,
    grounding_out: Option<Arc<std::sync::Mutex<Vec<GroundingSource>>>>,
    append_citations: bool,
    media_out: Option<Arc<std::sync::Mutex<Vec<GeneratedMedia>>>>,
    continuation_out: Option<Arc<std::sync::Mutex<Continuation>>>,
) -> EventStream {
    let buffered = tools.as_ref().is_some_and(Contract::enabled) || json_object;
    Box::pin(Events {
        body,
        scanner: Scanner::default(),
        model,
        requested,
        started: false,
        finished: false,
        pending: VecDeque::new(),
        pending_text: String::new(),
        pending_reasoning: String::new(),
        emitted_text: String::new(),
        emitted_reasoning: String::new(),
        saw_frame: false,
        upstream_chars: 0,
        saw_done: false,
        watchdog: Box::pin(sleep_until(Instant::now() + no_frame_timeout)),
        no_frame_timeout,
        tools,
        json_object,
        buffered,
        gate_buffer: String::new(),
        text_hold: String::new(),
        text_released: false,
        gate_emitted: 0,
        gate_released: false,
        done_emitted: false,
        continuation: Continuation::default(),
        saver,
        session_failed: false,
        grounding: Vec::new(),
        grounding_out,
        append_citations,
        media: Vec::new(),
        media_out,
        continuation_out,
    })
}

struct Events {
    body: Pin<Box<dyn Stream<Item = Result<Bytes, ChatError>> + Send>>,
    scanner: Scanner,
    model: ModelInfo,
    requested: String,
    started: bool,
    finished: bool,
    pending: VecDeque<Result<ChatEvent, ChatError>>,
    pending_text: String,
    pending_reasoning: String,
    emitted_text: String,
    emitted_reasoning: String,
    saw_frame: bool,
    /// Longest answer (text plus thoughts) the upstream has sent so far, released or not.
    upstream_chars: usize,
    saw_done: bool,
    watchdog: Pin<Box<Sleep>>,
    no_frame_timeout: Duration,
    tools: Option<Contract>,
    json_object: bool,
    /// Text cannot be forwarded until it is known not to be a tool envelope (tools) or a
    /// fenced JSON answer (`response_format`). gsb holds the first 2000 bytes for the same
    /// reason: an emitted byte commits the attempt.
    buffered: bool,
    gate_buffer: String,
    gate_emitted: usize,
    /// Unbuffered text held back while it reads as one of Gemini's canned apologies
    /// (`canned::error_reply`); released at the first byte that is not.
    text_hold: String,
    text_released: bool,
    gate_released: bool,
    done_emitted: bool,
    continuation: Continuation,
    saver: Option<Arc<SessionSaver>>,
    session_failed: bool,
    grounding: Vec<GroundingSource>,
    grounding_out: Option<Arc<std::sync::Mutex<Vec<GroundingSource>>>>,
    append_citations: bool,
    media: Vec<GeneratedMedia>,
    media_out: Option<Arc<std::sync::Mutex<Vec<GeneratedMedia>>>>,
    continuation_out: Option<Arc<std::sync::Mutex<Continuation>>>,
}

impl Events {
    fn handle(&mut self, value: &Value) {
        let line = match parse_value(value) {
            Ok(Some(line)) => line,
            Ok(None) => return,
            Err(error) => {
                self.pending.push_back(Err(error));
                self.finished = true;
                return;
            }
        };
        if !line.cid.is_empty() {
            self.continuation.cid = line.cid.clone();
        }
        if !line.rid.is_empty() {
            self.continuation.rid = line.rid.clone();
        }
        if !line.context_token.is_empty() {
            self.continuation.context_token = line.context_token.clone();
        }
        if let Some(frame) = line
            .frames
            .iter()
            .rev()
            .find(|frame| !frame.rcid.is_empty())
        {
            self.continuation.rcid = frame.rcid.clone();
        }
        self.grounding = grounding::merge(self.grounding.clone(), line.grounding.clone());
        let meaningful = !line.answered_model_id.is_empty()
            || !line.frames.is_empty()
            || !line.activity.is_empty();
        if meaningful {
            stages::mark("first_frame_ms");
            self.saw_frame = true;
            let deadline = Instant::now() + self.no_frame_timeout;
            self.watchdog.as_mut().reset(deadline);
        }
        // Frames are cumulative: growth means the upstream is writing the answer, even while
        // the identity check or a gate still holds it back from the client.
        let upstream_chars = line
            .frames
            .iter()
            .map(|frame| frame.text.len() + frame.thoughts.len())
            .max()
            .unwrap_or(0);
        if upstream_chars > self.upstream_chars {
            self.upstream_chars = upstream_chars;
            stages::mark("first_text_ms");
            stages::progress();
        }
        if !self.started {
            if line.answered_model_id.is_empty() && line.answered_model_label.is_empty() {
                for frame in &line.frames {
                    self.pending_reasoning = frame.thoughts.clone();
                    self.pending_text = frame.text.clone();
                    if frame.done {
                        self.saw_done = true;
                    }
                }
                if line.stream_end {
                    self.pending.push_back(Err(self.identity_unknown()));
                    self.finished = true;
                }
                return;
            }
            if let Err(error) = self.verify_identity(&line) {
                self.pending.push_back(Err(error));
                self.finished = true;
                return;
            }
            let served = self.served_model(&line);
            self.started = true;
            self.pending.push_back(Ok(ChatEvent::Start {
                served_model: served,
            }));
            if !self.pending_reasoning.is_empty() {
                self.emitted_reasoning = self.pending_reasoning.clone();
                self.pending
                    .push_back(Ok(ChatEvent::Reasoning(self.pending_reasoning.clone())));
            }
            if !self.pending_text.is_empty() {
                self.emitted_text = self.pending_text.clone();
                if self.buffered {
                    // The prefix arrived before identity; it is still the opening of the
                    // tool envelope or fenced JSON answer, so it enters the same gate as
                    // every later suffix instead of becoming a public delta.
                    self.gate_buffer.push_str(&self.pending_text);
                    self.emit_gate();
                } else {
                    let text = self.pending_text.clone();
                    self.push_text(text);
                }
            }
        }
        for frame in &line.frames {
            self.media.extend(frame.media.iter().cloned());
            if let Err(error) = self.frame_delta(frame) {
                self.pending.push_back(Err(error));
                self.finished = true;
                return;
            }
        }
        if line.stream_end || self.saw_done {
            if self.buffered {
                self.finish_buffered();
            } else {
                self.finish(FinishReason::Stop);
            }
        }
    }

    fn frame_delta(&mut self, frame: &ParsedFrame) -> Result<(), ChatError> {
        if !frame.thoughts.is_empty() {
            let suffix = delta(&self.emitted_reasoning, &frame.thoughts)?;
            if !suffix.is_empty() {
                self.emitted_reasoning = frame.thoughts.clone();
                self.pending.push_back(Ok(ChatEvent::Reasoning(suffix)));
            }
        }
        if !frame.text.is_empty() {
            let suffix = delta(&self.emitted_text, &frame.text)?;
            if !suffix.is_empty() {
                self.emitted_text = frame.text.clone();
                if self.buffered {
                    self.gate_buffer.push_str(&suffix);
                    self.emit_gate();
                } else {
                    self.push_text(suffix);
                }
            }
        }
        if frame.done {
            self.saw_done = true;
        }
        Ok(())
    }

    /// Forward unbuffered text, holding it back only while the whole answer so far is one of
    /// Gemini's canned apologies (gsb `chat.go:557-560`): an emitted byte commits the attempt.
    fn push_text(&mut self, suffix: String) {
        if self.text_released {
            self.pending.push_back(Ok(ChatEvent::Delta(suffix)));
            return;
        }
        self.text_hold.push_str(&suffix);
        if canned::error_reply(&self.text_hold).is_none()
            && !canned::may_become_error_reply(&self.text_hold)
        {
            self.text_released = true;
            let held = std::mem::take(&mut self.text_hold);
            self.pending.push_back(Ok(ChatEvent::Delta(held)));
        }
    }

    /// Forward the safe prefix of buffered text. The gate opens for good after 2000 bytes
    /// without a tool marker or refusal; after that the last 140 bytes are always held back so
    /// a tool envelope or refusal that starts late is not split into a public answer.
    ///
    /// Before 2000 bytes, prose may stream early, checked again on every frame: only while the
    /// whole text so far [`toolbridge::opens_as_prose`] (no tool or function word, so no
    /// envelope and no refusal yet), never when the request requires a call (a reply without
    /// one is a retryable error), and holding back the last [`EARLY_TAIL`] bytes. A refusal
    /// whose first tool word lands within those bytes therefore still fails before any text
    /// reaches the client, so the router can retry it.
    fn emit_gate(&mut self) {
        let Some(contract) = self.tools.as_ref().filter(|contract| contract.enabled()) else {
            return;
        };
        if toolbridge::has_tool_marker(&self.gate_buffer)
            || toolbridge::is_tool_protocol_refusal(&self.gate_buffer)
        {
            return;
        }
        if self.gate_buffer.len() > 2000 {
            self.gate_released = true;
        }
        let early = !self.gate_released;
        if early && (contract.choice.needs_call() || !toolbridge::opens_as_prose(&self.gate_buffer))
        {
            return;
        }
        let mut safe = toolbridge::safe_streamable_prefix(&self.gate_buffer);
        if early {
            let mut end = self
                .gate_buffer
                .len()
                .saturating_sub(EARLY_TAIL)
                .min(safe.len());
            while !safe.is_char_boundary(end) {
                end -= 1;
            }
            safe = &safe[..end];
        }
        // Any code fence may hold a call list (`[{"name", "arguments"}]` needs no tool
        // word), so nothing from a fence on is streamed before the turn ends.
        if let Some(fence) = safe.find("```") {
            safe = &safe[..fence];
        }
        if safe.len() > self.gate_emitted {
            let suffix = safe[self.gate_emitted..].to_string();
            self.gate_emitted = safe.len();
            self.pending.push_back(Ok(ChatEvent::Delta(suffix)));
        }
    }

    /// Parse the buffered reply into tool calls or a final answer, then close the turn.
    fn finish_buffered(&mut self) {
        let buffer = std::mem::take(&mut self.gate_buffer);
        if let Some(contract) = self.tools.clone().filter(Contract::enabled) {
            match toolbridge::interpret(&buffer, &contract) {
                Ok(Some(interpreted)) => {
                    // The preamble is the reply up to the envelope, trimmed. If it no longer
                    // starts with what already streamed, nothing more of it is sent.
                    let streamed = &buffer[..self.gate_emitted];
                    if let Some(rest) = interpreted.text.strip_prefix(streamed)
                        && !rest.is_empty()
                    {
                        self.pending
                            .push_back(Ok(ChatEvent::Delta(rest.to_string())));
                    }
                    for (index, call) in interpreted.calls.iter().enumerate() {
                        let id = tool_call_id(index);
                        self.pending.push_back(Ok(ChatEvent::ToolCall {
                            index: index as u32,
                            id: Some(id),
                            name: Some(call.name.clone()),
                            arguments: String::new(),
                        }));
                        self.pending.push_back(Ok(ChatEvent::ToolCall {
                            index: index as u32,
                            id: None,
                            name: None,
                            arguments: call.arguments.to_string(),
                        }));
                    }
                    let reply = interpreted.text.clone();
                    self.persist_session(&reply, &interpreted.calls);
                    self.finish(FinishReason::ToolCalls);
                    return;
                }
                Ok(None) => {}
                Err(error) => {
                    self.fail_session();
                    self.pending.push_back(Err(error));
                    self.finished = true;
                    return;
                }
            }
        }
        let mut text = toolbridge::strip_guard(&buffer);
        if self.json_object {
            text = json_object_text(&text);
        }
        if self.append_citations {
            text = grounding::append_citations(&text, &self.grounding);
        }
        let streamed = &buffer[..self.gate_emitted];
        let suffix = match text.strip_prefix(streamed) {
            Some(rest) => rest.to_string(),
            None => {
                // The cleanup removed something that already streamed (a budget line), so the
                // final text no longer starts with it: an offset into it would skip or repeat
                // text, or split a character. Clean only what has not been sent.
                let rest = &buffer[self.gate_emitted..];
                let lead = &rest[..rest.len() - rest.trim_start().len()];
                let mut rest = format!("{lead}{}", toolbridge::strip_guard(rest));
                if self.append_citations {
                    rest = grounding::append_citations(&rest, &self.grounding);
                }
                rest
            }
        };
        if !suffix.is_empty() {
            self.pending.push_back(Ok(ChatEvent::Delta(suffix)));
        }
        self.persist_session(&text, &[]);
        self.finish(FinishReason::Stop);
    }

    fn persist_session(&mut self, text: &str, calls: &[toolbridge::ToolCall]) {
        if let Some(saver) = &self.saver {
            saver.save(&self.continuation, text, calls);
        }
    }

    fn fail_session(&mut self) {
        if !self.session_failed
            && let Some(saver) = &self.saver
        {
            saver.fail();
            self.session_failed = true;
        }
    }

    fn finish(&mut self, reason: FinishReason) {
        if self.done_emitted {
            return;
        }
        self.done_emitted = true;
        if self.started
            && !self.buffered
            && !self.text_released
            && let Some(apology) = canned::error_reply(&self.text_hold)
        {
            // gsb `chat.go:1417`: the turn ended on a stock apology, so it is an error before
            // any delta and the router fails over.
            self.fail_session();
            self.pending.push_back(Err(ChatError::new(
                Kind::Upstream,
                format!("gemini returned an error message instead of a reply: {apology:?}"),
            )
            .with_code("upstream_error_reply")
            .with_status(502)));
            self.finished = true;
            return;
        }
        if self.started {
            if let Some(out) = &self.grounding_out {
                *out.lock().unwrap_or_else(|e| e.into_inner()) = self.grounding.clone();
            }
            if let Some(out) = &self.media_out {
                *out.lock().unwrap_or_else(|e| e.into_inner()) = self.media.clone();
            }
            if let Some(out) = &self.continuation_out {
                *out.lock().unwrap_or_else(|e| e.into_inner()) = self.continuation.clone();
            }
            if !self.buffered {
                let text = self.emitted_text.clone();
                self.persist_session(&text, &[]);
                if self.append_citations && !self.grounding.is_empty() {
                    self.pending
                        .push_back(Ok(ChatEvent::Delta(grounding::append_citations(
                            "",
                            &self.grounding,
                        ))));
                }
            }
            self.pending.push_back(Ok(ChatEvent::Done(reason)));
        } else {
            self.fail_session();
            self.pending.push_back(Err(self.identity_unknown()));
        }
        self.finished = true;
    }

    fn verify_identity(&self, line: &ParsedLine) -> Result<(), ChatError> {
        if self.model.is_router_tier() {
            return Ok(());
        }
        let id_matches = !line.answered_model_id.is_empty()
            && line.answered_model_id.eq_ignore_ascii_case(&self.model.id);
        if id_matches {
            return Ok(());
        }
        if !line.answered_model_label.is_empty() {
            let served =
                strip_effort_suffix(&ModelInfo::served_label_id(&line.answered_model_label));
            let mut names = vec![strip_effort_suffix(&self.model.name)];
            names.extend(
                self.model
                    .aliases
                    .iter()
                    .map(|alias| strip_effort_suffix(alias)),
            );
            if names.iter().any(|name| name.eq_ignore_ascii_case(&served)) {
                return Ok(());
            }
        }
        let served = if !line.answered_model_label.is_empty() {
            line.answered_model_label.clone()
        } else {
            line.answered_model_id.clone()
        };
        Err(ChatError::new(
            Kind::Quota,
            format!(
                "quota exceeded: requested {} is unavailable on this account; served {}",
                self.requested, served
            ),
        )
        .with_code("model_substitution")
        .with_status(429))
    }

    fn served_model(&self, line: &ParsedLine) -> String {
        if !self.model.is_router_tier() && line.answered_model_label.is_empty() {
            return self.model.name.clone();
        }
        if !line.answered_model_label.is_empty() {
            return ModelInfo::served_label_id(&line.answered_model_label);
        }
        self.model.name.clone()
    }

    fn identity_unknown(&self) -> ChatError {
        ChatError::new(
            Kind::Upstream,
            "gemini did not identify the served model before the answer",
        )
        .with_code("model_identity_unknown")
        .with_status(502)
    }

    fn finalize(&mut self) {
        if self.finished {
            return;
        }
        match self.scanner.finish() {
            Ok(values) => {
                for value in values {
                    self.handle(&value);
                    if self.finished {
                        break;
                    }
                }
                if !self.finished {
                    if !self.saw_done {
                        self.fail_session();
                        self.pending.push_back(Err(if self.started {
                            ChatError::new(
                                Kind::Upstream,
                                "gemini ended the stream before the turn completed",
                            )
                            .with_code("incomplete_upstream_response")
                            .with_status(502)
                        } else {
                            self.identity_unknown()
                        }));
                        self.finished = true;
                    } else if self.buffered {
                        self.finish_buffered();
                    } else {
                        self.finish(FinishReason::Stop);
                    }
                }
            }
            Err(error) => {
                self.fail_session();
                self.pending.push_back(Err(error));
                self.finished = true;
            }
        }
    }
}

/// gsb's `stripThinkingSuffix`: upstream labels a tier "4 Hydrogen Thinking" while the
/// registry entry is "4 Hydrogen".
fn strip_effort_suffix(slug: &str) -> String {
    for suffix in ["-low", "-medium", "-high", "-thinking"] {
        if let Some(stripped) = slug.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    slug.to_string()
}

fn tool_call_id(index: usize) -> String {
    format!(
        "call_{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0)
            + index as u128
    )
}

/// gsb `jsonObjectText`: a client that asked for JSON cannot parse Gemini's markdown fence.
pub fn json_object_text(text: &str) -> String {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("```json") else {
        return trimmed.to_string();
    };
    let Some(end) = rest.rfind("```") else {
        return trimmed.to_string();
    };
    rest[..end].trim().to_string()
}

fn delta(previous: &str, current: &str) -> Result<String, ChatError> {
    if let Some(suffix) = current.strip_prefix(previous) {
        return Ok(suffix.to_string());
    }
    if previous.starts_with(current) {
        // A shrink is a late revision of a shorter cumulative frame; nothing new to send.
        return Ok(String::new());
    }
    Err(
        ChatError::new(Kind::Upstream, "gemini revised an already streamed answer")
            .with_code("upstream_revision")
            .with_status(502),
    )
}

impl Stream for Events {
    type Item = Result<ChatEvent, ChatError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.as_mut().get_mut();
        loop {
            if let Some(item) = this.pending.pop_front() {
                return Poll::Ready(Some(released(item)));
            }
            if this.finished {
                return Poll::Ready(None);
            }
            match this.body.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => match this.scanner.push(&chunk) {
                    Ok(values) => {
                        // Every line of the chunk is handled: a later line can carry the
                        // rest of the answer and its done marker. Only a finished turn stops.
                        for value in values {
                            this.handle(&value);
                            if this.finished {
                                break;
                            }
                        }
                        if this.pending.is_empty() && !this.finished {
                            continue;
                        }
                    }
                    Err(error) => {
                        this.fail_session();
                        this.pending.push_back(Err(error));
                        this.finished = true;
                    }
                },
                Poll::Ready(Some(Err(error))) => {
                    this.fail_session();
                    this.pending.push_back(Err(error));
                    this.finished = true;
                }
                Poll::Ready(None) => this.finalize(),
                Poll::Pending => {
                    if this.watchdog.as_mut().poll(cx).is_ready() && !this.saw_frame {
                        this.pending.push_back(Err(ChatError::new(
                            Kind::Upstream,
                            "gemini sent no answer frame before the watchdog deadline",
                        )
                        .with_code("upstream_stalled")
                        .with_status(504)));
                        this.finished = true;
                        continue;
                    }
                    return Poll::Pending;
                }
            }
            if let Some(item) = this.pending.pop_front() {
                return Poll::Ready(Some(released(item)));
            }
            if this.finished {
                return Poll::Ready(None);
            }
        }
    }
}

/// Marks the first answer event that passed every gate (`released_ms`).
fn released(item: Result<ChatEvent, ChatError>) -> Result<ChatEvent, ChatError> {
    if matches!(
        item,
        Ok(ChatEvent::Delta(_) | ChatEvent::Reasoning(_) | ChatEvent::ToolCall { .. })
    ) {
        stages::mark("released_ms");
    }
    item
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use futures::StreamExt;
    use serde_json::json;

    fn model() -> ModelInfo {
        ModelInfo {
            id: "954c0abcba24364".to_string(),
            name: "gemini-4-hydrogen".to_string(),
            display: "4 Hydrogen".to_string(),
            description: "4 Hydrogen".to_string(),
            aliases: vec!["gemini-hydrogen".to_string()],
            model_number: 4,
            capacity: 2,
            capacity_field: 12,
            thinking_levels: Some(vec!["low".into()]),
        }
    }

    fn inner(answered: &str, label: &str, text: &str, thoughts: &str, done: bool) -> String {
        let value = json!([
            null,
            ["c_123", "r_456"],
            null,
            null,
            [["rc_789", [text], null, null, null, null, null, null, if done { json!([2]) } else { json!([]) }, {"38": [[thoughts]]}]],
            {"26": "ctx_tok_1", "40": answered, "43": label}
        ]);
        value.to_string()
    }

    fn line(inner_json: &str) -> String {
        let quoted = serde_json::to_string(inner_json).unwrap();
        format!("[[\"wrb.fr\",null,{quoted}]]")
    }

    #[test]
    fn keepalive_and_metadata_frames_parse() {
        let keepalive = r#"[["wrb.fr",null,null,null,null,[3]]]"#;
        assert!(parse_line(keepalive).unwrap().unwrap().frames.is_empty());
        let parsed = parse_line(&line(&inner(
            "954c0abcba24364",
            "4 Hydrogen",
            "Hello",
            "thinking",
            true,
        )))
        .unwrap()
        .unwrap();
        assert_eq!(parsed.cid, "c_123");
        assert_eq!(parsed.rid, "r_456");
        assert_eq!(parsed.context_token, "ctx_tok_1");
        assert_eq!(parsed.answered_model_id, "954c0abcba24364");
        assert_eq!(parsed.answered_model_label, "4 Hydrogen");
        assert_eq!(
            parsed.frames,
            vec![ParsedFrame {
                rcid: "rc_789".into(),
                text: "Hello".into(),
                thoughts: "thinking".into(),
                done: true,
                grounding: Vec::new(),
                media: Vec::new(),
            }]
        );
    }

    #[test]
    fn rpc_errors_are_classified() {
        let error = parse_line(r#"[["er",1016,null,null]]"#).unwrap_err();
        assert_eq!(error.kind, Kind::Auth);
        let quota = parse_line(r#"[["er",1037,null,null]]"#).unwrap_err();
        assert_eq!(quota.kind, Kind::RateLimit);
    }

    #[test]
    fn inline_thinking_is_moved_out_of_the_answer() {
        let (answer, thoughts) =
            sanitize_inline_thinking("before <thinking>secret plan</thinking> after");
        assert_eq!(answer, "before  after");
        assert_eq!(thoughts, "secret plan");
        let (answer, thoughts) = sanitize_inline_thinking("answer <thought>unclosed");
        assert_eq!(answer, "answer");
        assert_eq!(thoughts, "unclosed");
        let (answer, thoughts) = sanitize_inline_thinking("```thinking\nplan\n```\nanswer");
        assert_eq!(answer, "answer");
        assert_eq!(thoughts, "plan");
    }

    #[test]
    fn scanner_handles_length_lines_and_split_chunks() {
        let body = ")]}'\n\n42\n[[\"wrb.fr\",null,null]]\n7\n[[\"wrb.fr\",null,null]]\n";
        let mut scanner = Scanner::default();
        let mut values = Vec::new();
        for chunk in body.as_bytes().chunks(3) {
            values.extend(scanner.push(chunk).unwrap());
        }
        values.extend(scanner.finish().unwrap());
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn scanner_keeps_a_multibyte_character_split_across_chunks() {
        let inner = inner("954c0abcba24364", "4 Hydrogen", "halo 👋 dunia", "", true);
        let body = format!("{}\n", line(&inner));
        let bytes = body.as_bytes();
        let split = body.find('👋').unwrap() + 2; // inside the 4-byte emoji
        let mut scanner = Scanner::default();
        let mut values = Vec::new();
        values.extend(scanner.push(&bytes[..split]).unwrap());
        values.extend(scanner.push(&bytes[split..]).unwrap());
        values.extend(scanner.finish().unwrap());
        assert_eq!(values.len(), 1);
        let parsed = parse_value(&values[0]).unwrap().unwrap();
        assert_eq!(parsed.frames[0].text, "halo 👋 dunia");
    }

    #[test]
    fn scanner_accepts_one_outer_array() {
        let mut scanner = Scanner::default();
        let values = scanner
            .push(br#"[["wrb.fr",null,"[]"],["wrb.fr",null,"[]"]]"#)
            .unwrap();
        assert_eq!(values.len(), 1);
        assert_eq!(values[0].as_array().unwrap().len(), 2);
    }

    async fn collect(events: EventStream) -> Vec<Result<ChatEvent, ChatError>> {
        events.collect().await
    }

    fn body(chunks: Vec<String>) -> Pin<Box<dyn Stream<Item = Result<Bytes, ChatError>> + Send>> {
        Box::pin(futures::stream::iter(
            chunks.into_iter().map(|chunk| Ok(Bytes::from(chunk))),
        ))
    }

    /// Two JSPB lines can arrive in one network chunk. The line after the one that produced
    /// an event must still be handled: here it carries the rest of the answer and the done
    /// marker, and dropping it truncated the answer and failed the turn after the commit.
    #[tokio::test]
    async fn two_frames_in_one_chunk_are_both_handled() {
        let chunk = format!(
            "{}\n{}\n",
            line(&inner("954c0abcba24364", "4 Hydrogen", "Hel", "", false)),
            line(&inner("954c0abcba24364", "4 Hydrogen", "Hello", "", true)),
        );
        let events = collect(events(
            body(vec![chunk]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            None,
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
        assert_eq!(
            events,
            vec![
                ChatEvent::Start {
                    served_model: "gemini-4-hydrogen".into()
                },
                ChatEvent::Delta("Hel".into()),
                ChatEvent::Delta("lo".into()),
                ChatEvent::Done(FinishReason::Stop),
            ]
        );
    }

    #[tokio::test]
    async fn stream_emits_start_then_deltas_and_done() {
        let first = format!(
            "{}\n",
            line(&inner(
                "954c0abcba24364",
                "4 Hydrogen",
                "Hel",
                "thin",
                false
            ))
        );
        let second = format!(
            "{}\n",
            line(&inner(
                "954c0abcba24364",
                "4 Hydrogen",
                "Hello",
                "thinking",
                true
            ))
        );
        let events = events(
            body(vec![first, second]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            None,
            false,
            None,
            None,
            true,
            None,
            None,
        );
        let events = collect(events).await;
        let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
        assert_eq!(
            events,
            vec![
                ChatEvent::Start {
                    served_model: "gemini-4-hydrogen".into()
                },
                ChatEvent::Reasoning("thin".into()),
                ChatEvent::Delta("Hel".into()),
                ChatEvent::Reasoning("king".into()),
                ChatEvent::Delta("lo".into()),
                ChatEvent::Done(FinishReason::Stop),
            ]
        );
    }

    /// gsb `chat.go:1417`: Google's HTTP-200 apology is an error, raised before any delta so
    /// the router fails over instead of returning it as the answer.
    #[tokio::test]
    async fn a_canned_apology_fails_before_any_delta() {
        let apology = "Sorry, something went wrong. Please try your request again.";
        let only = format!(
            "{}\n",
            line(&inner("954c0abcba24364", "4 Hydrogen", apology, "", true))
        );
        let events = collect(events(
            body(vec![only]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            None,
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Ok(ChatEvent::Delta(_)))),
            "{events:?}"
        );
        let error = events
            .iter()
            .find_map(|event| event.as_ref().err())
            .expect("an error");
        assert_eq!(error.code.as_deref(), Some("upstream_error_reply"));
        assert_eq!(error.kind, Kind::Upstream);
    }

    /// Gemini's text is cumulative and may arrive in pieces: an apology split over two frames
    /// is still held and turned into an error.
    #[tokio::test]
    async fn an_apology_split_over_frames_still_fails() {
        let first = format!(
            "{}\n",
            line(&inner(
                "954c0abcba24364",
                "4 Hydrogen",
                "Sorry, some",
                "",
                false
            ))
        );
        let second = format!(
            "{}\n",
            line(&inner(
                "954c0abcba24364",
                "4 Hydrogen",
                "Sorry, something went wrong. Please try your request again.",
                "",
                true
            ))
        );
        let events = collect(events(
            body(vec![first, second]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            None,
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Ok(ChatEvent::Delta(_)))),
            "{events:?}"
        );
        let error = events
            .iter()
            .find_map(|event| event.as_ref().err())
            .expect("an error");
        assert_eq!(error.code.as_deref(), Some("upstream_error_reply"));
    }

    /// A real answer still streams as it arrives; only a text that is (so far) an apology is
    /// held back.
    #[tokio::test]
    async fn a_real_answer_after_a_held_prefix_streams_normally() {
        let first = format!(
            "{}\n",
            line(&inner(
                "954c0abcba24364",
                "4 Hydrogen",
                "Sorry, something went wrong.",
                "",
                false
            ))
        );
        let second = format!(
            "{}\n",
            line(&inner(
                "954c0abcba24364",
                "4 Hydrogen",
                "Sorry, something went wrong. Here is how to fix it: restart.",
                "",
                true
            ))
        );
        let events = collect(events(
            body(vec![first, second]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            None,
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
        let text: String = events
            .iter()
            .filter_map(|event| match event {
                ChatEvent::Delta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            text,
            "Sorry, something went wrong. Here is how to fix it: restart."
        );
        assert_eq!(events.last(), Some(&ChatEvent::Done(FinishReason::Stop)));
    }

    #[tokio::test]
    async fn downgrade_is_rejected_before_start() {
        let frame = format!(
            "{}\n",
            line(&inner("1111222233334444", "3.5 Flash-Lite", "Hi", "", true))
        );
        let events = events(
            body(vec![frame]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            None,
            false,
            None,
            None,
            true,
            None,
            None,
        );
        let events = collect(events).await;
        match events.into_iter().next().unwrap() {
            Err(error) => {
                assert_eq!(error.kind, Kind::Quota);
                assert_eq!(error.code.as_deref(), Some("model_substitution"));
                assert_eq!(error.upstream_status, Some(429));
            }
            other => panic!("expected a downgrade error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_thinking_label_suffix_still_identifies_the_tier() {
        let frame = format!(
            "{}\n",
            line(&inner(
                "954c0abcba24364",
                "4 Hydrogen Thinking",
                "Hi",
                "",
                true
            ))
        );
        let events = collect(events(
            body(vec![frame]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            None,
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        assert!(events.into_iter().next().unwrap().is_ok());
    }

    #[tokio::test]
    async fn router_tier_accepts_any_served_label() {
        let mut auto = model();
        auto.name = "gemini-auto".into();
        auto.display = "Auto".into();
        let frame = format!(
            "{}\n",
            line(&inner("1111222233334444", "3.5 Flash-Lite", "Hi", "", true))
        );
        let events = collect(events(
            body(vec![frame]),
            auto,
            "gemini-auto".into(),
            Duration::from_secs(5),
            None,
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        assert_eq!(
            events.into_iter().next().unwrap().unwrap(),
            ChatEvent::Start {
                served_model: "gemini-3.5-flash-lite".into()
            }
        );
    }

    fn tool_contract() -> Contract {
        Contract::parse(
            Some(&[json!({
                "type": "function",
                "function": {
                    "name": "read_file",
                    "parameters": {
                        "type": "object",
                        "properties": {"path": {"type": "string"}},
                        "required": ["path"]
                    }
                }
            })]),
            None,
        )
        .unwrap()
    }

    /// Round 6 (F2): with tools the gate holds every byte until the turn ends, so the router
    /// sees no delta while the upstream writes. Each new upstream text frame must still be
    /// reported as progress, so the first-byte budget does not kill a live answer.
    #[tokio::test(start_paused = true)]
    async fn held_tool_turn_text_is_reported_as_upstream_progress() {
        let frames: Vec<String> = [
            "Let me think",
            "Let me think about it.",
            "Let me think about it. Done.",
        ]
        .iter()
        .enumerate()
        .map(|(index, text)| {
            format!(
                "{}\n",
                line(&inner(
                    "954c0abcba24364",
                    "4 Hydrogen",
                    text,
                    "",
                    index == 2
                ))
            )
        })
        .collect();
        // One frame every 20 s: the whole turn takes 60 s, longer than the 30 s budget.
        let paced = futures::StreamExt::then(futures::stream::iter(frames), |frame| async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            Ok::<Bytes, ChatError>(Bytes::from(frame))
        });
        let mut stream = events(
            Box::pin(paced),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(180),
            Some(tool_contract()),
            false,
            None,
            None,
            true,
            None,
            None,
        );
        let begin = Instant::now();
        let stages = ob_core::stages::Stages::new(begin);
        let mut progress = Vec::new();
        let first_answer = stages
            .scope(async {
                loop {
                    let item = futures::StreamExt::next(&mut stream)
                        .await
                        .unwrap()
                        .unwrap();
                    progress.push(stages.last_progress().map(|at| at - begin));
                    if !matches!(item, ChatEvent::Start { .. }) {
                        return (item, begin.elapsed());
                    }
                }
            })
            .await;
        assert!(
            matches!(first_answer.0, ChatEvent::Delta(_)),
            "{first_answer:?}"
        );
        assert_eq!(
            first_answer.1,
            Duration::from_secs(60),
            "the gate held the text to the end"
        );
        // Start came with the first frame at 20 s and already counted as progress; the last
        // progress is the final frame at 60 s.
        assert_eq!(
            progress.first().copied().flatten(),
            Some(Duration::from_secs(20))
        );
        assert_eq!(
            stages.last_progress().map(|at| at - begin),
            Some(Duration::from_secs(60))
        );
        let names: Vec<&str> = stages.marks().into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            vec!["first_frame_ms", "first_text_ms", "released_ms"]
        );
    }

    #[tokio::test]
    async fn tool_envelope_becomes_tool_call_events_not_deltas() {
        let reply = r#"Preamble ignored because tools are active.
{"tool_calls":[{"name":"read_file","arguments":{"path":"/tmp/a"}}]}"#;
        // The gate holds text until the end when tools are active.
        let frame = format!(
            "{}\n",
            line(&inner("954c0abcba24364", "4 Hydrogen", reply, "", true))
        );
        let events = collect(events(
            body(vec![frame]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            Some(tool_contract()),
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
        assert_eq!(
            events[0],
            ChatEvent::Start {
                served_model: "gemini-4-hydrogen".into()
            }
        );
        let calls: Vec<&ChatEvent> = events
            .iter()
            .filter(|event| matches!(event, ChatEvent::ToolCall { .. }))
            .collect();
        assert_eq!(calls.len(), 2);
        assert!(matches!(
            calls[0],
            ChatEvent::ToolCall {
                index: 0,
                id: Some(_),
                name: Some(name),
                ..
            } if name == "read_file"
        ));
        assert!(matches!(
            calls[1],
            ChatEvent::ToolCall { index: 0, id: None, name: None, arguments } if arguments == r#"{"path":"/tmp/a"}"#
        ));
        assert_eq!(
            events.last().unwrap(),
            &ChatEvent::Done(FinishReason::ToolCalls)
        );
        assert!(
            !events.iter().any(
                |event| matches!(event, ChatEvent::Delta(text) if text.contains("tool_calls"))
            )
        );
    }

    #[tokio::test]
    async fn json_object_unwraps_the_code_fence_once_complete() {
        let frame = format!(
            "{}\n",
            line(&inner(
                "954c0abcba24364",
                "4 Hydrogen",
                "```json\n{\"ok\":true}\n```",
                "",
                true
            ))
        );
        let events = collect(events(
            body(vec![frame]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            None,
            true,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
        assert_eq!(
            events,
            vec![
                ChatEvent::Start {
                    served_model: "gemini-4-hydrogen".into()
                },
                ChatEvent::Delta("{\"ok\":true}".into()),
                ChatEvent::Done(FinishReason::Stop),
            ]
        );
    }

    fn grounded_inner(text: &str, url: &str) -> String {
        json!([
            null,
            ["c_123", "r_456"],
            null,
            null,
            [["rc_789", [text], [null, [[null, null, [[url, "Example", "favicon", "snippet"]]]]], null, null, null, null, null, [2]]],
            {"26": "ctx_tok_1", "40": "954c0abcba24364", "43": "4 Hydrogen"}
        ])
        .to_string()
    }

    #[tokio::test]
    async fn grounding_sources_are_parsed_deduplicated_and_appended() {
        let first = format!(
            "{}\n",
            line(&grounded_inner("answer", "https://example.com/a#:~:text=x"))
        );
        let second = format!(
            "{}\n",
            line(&grounded_inner("answer", "https://example.com/a"))
        );
        let events = collect(events(
            body(vec![first, second]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            None,
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
        let text = events
            .iter()
            .filter_map(|event| match event {
                ChatEvent::Delta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<String>();
        assert!(text.contains("answer"));
        assert_eq!(
            text.matches("example.com/a").count(),
            1,
            "one citation: {text}"
        );
    }

    #[tokio::test]
    async fn pre_identity_tool_text_goes_through_the_gate() {
        let envelope = r#"{"tool_calls":[{"name":"read_file","arguments":{"path":"/tmp/a"}}]}"#;
        // Upstream can split text and model identity into different frames. The text that
        // arrives before identity is still the opening of the buffered tool envelope.
        let first = format!("{}\n", line(&inner("", "", envelope, "", false)));
        let second = format!(
            "{}\n",
            line(&inner("954c0abcba24364", "4 Hydrogen", "", "", true))
        );
        let events = collect(events(
            body(vec![first, second]),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            Some(tool_contract()),
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
        assert!(
            !events.iter().any(|event| matches!(
                event,
                ChatEvent::Delta(text) if text.contains("tool_calls")
            )),
            "buffered tool text leaked as a delta: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ChatEvent::ToolCall { name: Some(name), .. } if name == "read_file")),
            "{events:?}"
        );
        assert_eq!(
            events.last(),
            Some(&ChatEvent::Done(FinishReason::ToolCalls))
        );
    }

    /// Cumulative text frames as the upstream sends them; the last one is `done`.
    fn cumulative_frames(parts: &[&str]) -> Vec<String> {
        let mut text = String::new();
        parts
            .iter()
            .enumerate()
            .map(|(index, part)| {
                text.push_str(part);
                format!(
                    "{}\n",
                    line(&inner(
                        "954c0abcba24364",
                        "4 Hydrogen",
                        &text,
                        "",
                        index + 1 == parts.len()
                    ))
                )
            })
            .collect()
    }

    fn prose(sentences: usize) -> String {
        "The river runs past the old mill and the bakery on the corner. ".repeat(sentences)
    }

    /// v0.1.21 (spec feature 6): with tools on, a plain answer starts streaming before the
    /// turn ends instead of waiting for 2000 bytes or the end.
    #[tokio::test]
    async fn a_plain_answer_with_tools_on_streams_before_the_end() {
        let parts = [prose(4), prose(4), prose(4), "The end.".to_string()];
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let mut frames = cumulative_frames(&parts).into_iter();
        let (tx, rx) = futures::channel::mpsc::unbounded::<Result<Bytes, ChatError>>();
        let mut stream = events(
            Box::pin(rx),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            Some(tool_contract()),
            false,
            None,
            None,
            true,
            None,
            None,
        );
        // Everything but the final frame: about 750 bytes of prose, no tool talk.
        for _ in 0..3 {
            tx.unbounded_send(Ok(Bytes::from(frames.next().unwrap())))
                .unwrap();
        }
        let mut early = String::new();
        loop {
            match tokio::time::timeout(Duration::from_millis(200), stream.next()).await {
                Ok(Some(Ok(ChatEvent::Delta(text)))) => early.push_str(&text),
                Ok(Some(Ok(_))) => {}
                Ok(other) => panic!("stream ended early: {other:?}"),
                Err(_) => break,
            }
        }
        assert!(
            !early.is_empty(),
            "no text was released before the final frame"
        );
        tx.unbounded_send(Ok(Bytes::from(frames.next().unwrap())))
            .unwrap();
        drop(tx);
        let rest: Vec<ChatEvent> = collect(stream)
            .await
            .into_iter()
            .map(Result::unwrap)
            .collect();
        let mut whole = early;
        for event in &rest {
            if let ChatEvent::Delta(text) = event {
                whole.push_str(text);
            }
        }
        assert_eq!(whole, parts.concat().trim());
        assert_eq!(rest.last(), Some(&ChatEvent::Done(FinishReason::Stop)));
    }

    /// An envelope that starts after prose was already released still never leaks: the
    /// 140-byte tail hold-back covers a marker split across frames.
    #[tokio::test]
    async fn a_tool_envelope_that_starts_late_never_leaks_as_text() {
        let opening = prose(8);
        let parts = [
            opening.as_str(),
            "Reading it now.\n```js",
            "on\n{\"tool_calls\":[{\"name\":\"read_file\",\"arguments\":{\"path\":\"/tmp/a\"}}]}\n```",
        ];
        let events = collect(events(
            body(cumulative_frames(&parts)),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            Some(tool_contract()),
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
        let text: String = events
            .iter()
            .filter_map(|event| match event {
                ChatEvent::Delta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            !text.contains("```") && !text.contains("tool_calls") && !text.contains('{'),
            "envelope leaked: {text:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ChatEvent::ToolCall { name: Some(name), .. } if name == "read_file")),
            "{events:?}"
        );
        assert_eq!(
            events.last(),
            Some(&ChatEvent::Done(FinishReason::ToolCalls))
        );
    }

    /// A plain code fence holding a call list carries no tool word; it must not stream either.
    #[tokio::test]
    async fn a_plain_fenced_call_list_that_starts_late_never_leaks_as_text() {
        let opening = prose(8);
        let path = "/tmp/".to_string() + &"long-directory-name/".repeat(12) + "a";
        let call = format!(r#"[{{"name":"read_file","arguments":{{"path":"{path}"}}}}]"#);
        let parts = [
            opening.as_str(),
            "Reading it now.\n``",
            &format!("`\n{call}"),
            "\n```",
        ];
        let events = collect(events(
            body(cumulative_frames(&parts)),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            Some(tool_contract()),
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        let events: Vec<ChatEvent> = events.into_iter().map(Result::unwrap).collect();
        let text: String = events
            .iter()
            .filter_map(|event| match event {
                ChatEvent::Delta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            !text.contains('`') && !text.contains("read_file") && !text.contains('['),
            "call list leaked: {text:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ChatEvent::ToolCall { name: Some(name), .. } if name == "read_file")),
            "{events:?}"
        );
    }

    /// A refusal of the tool protocol talks about tools from its first words, so it is never
    /// released early and still fails before any text reaches the client.
    #[tokio::test]
    async fn a_tool_refusal_is_not_released_early() {
        let refusal = format!(
            "I am sorry, but I have reached the limit of tool calls for this turn. {}",
            prose(6)
        );
        let events = collect(events(
            body(cumulative_frames(&[refusal.as_str(), " Bye."])),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            Some(tool_contract()),
            false,
            None,
            None,
            true,
            None,
            None,
        ))
        .await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Ok(ChatEvent::Delta(_)))),
            "{events:?}"
        );
        assert!(events.iter().any(Result::is_err), "{events:?}");
    }

    /// Sends every frame but the last, collects the text released before the last frame, then
    /// sends it and returns the early text plus everything that followed.
    async fn early_and_rest(
        contract: Contract,
        parts: &[&str],
    ) -> (String, Vec<Result<ChatEvent, ChatError>>) {
        let mut frames = cumulative_frames(parts).into_iter();
        let (tx, rx) = futures::channel::mpsc::unbounded::<Result<Bytes, ChatError>>();
        let mut stream = events(
            Box::pin(rx),
            model(),
            "gemini-4-hydrogen".into(),
            Duration::from_secs(5),
            Some(contract),
            false,
            None,
            None,
            true,
            None,
            None,
        );
        for _ in 1..parts.len() {
            tx.unbounded_send(Ok(Bytes::from(frames.next().unwrap())))
                .unwrap();
        }
        let mut early = String::new();
        loop {
            match tokio::time::timeout(Duration::from_millis(200), stream.next()).await {
                Ok(Some(Ok(ChatEvent::Delta(text)))) => early.push_str(&text),
                Ok(Some(Ok(_))) => {}
                Ok(other) => panic!("stream ended early: {other:?}"),
                Err(_) => break,
            }
        }
        tx.unbounded_send(Ok(Bytes::from(frames.next().unwrap())))
            .unwrap();
        drop(tx);
        (early, collect(stream).await)
    }

    fn deltas(items: &[Result<ChatEvent, ChatError>]) -> String {
        items
            .iter()
            .filter_map(|item| match item {
                Ok(ChatEvent::Delta(text)) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Review fix 1: with `tool_choice: required` a reply without a call is an error, so its
    /// prose must not stream: the failure stays pre-commit and the router can retry it.
    #[tokio::test]
    async fn a_required_tool_choice_never_streams_prose_early() {
        let required = Contract::parse(
            Some(&[json!({
                "type": "function",
                "function": {"name": "read_file", "parameters": {"type": "object"}}
            })]),
            Some(&json!("required")),
        )
        .unwrap();
        let parts = [prose(6), prose(6), "Done.".to_string()];
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let (early, rest) = early_and_rest(required, &parts).await;
        assert_eq!(early, "", "prose streamed before the turn ended");
        assert_eq!(deltas(&rest), "", "{rest:?}");
        assert!(rest.iter().any(Result::is_err), "{rest:?}");
    }

    /// Review fix 2: a refusal that starts after about 450 bytes of tool-free prose is still a
    /// pre-commit, retryable error: no text reaches the client.
    #[tokio::test]
    async fn a_refusal_after_some_prose_stays_a_pre_commit_error() {
        let opening = prose(7);
        assert!(opening.len() > 400, "{}", opening.len());
        let parts = [
            opening.as_str(),
            "However, I have reached the limit of tool calls for this turn, so I cannot go on.",
            " Sorry.",
        ];
        let (early, rest) = early_and_rest(tool_contract(), &parts).await;
        assert_eq!(early, "", "text streamed before the refusal was seen");
        assert_eq!(deltas(&rest), "", "{rest:?}");
        assert!(
            rest.iter()
                .any(|item| matches!(item, Err(error) if error.code.as_deref() == Some("tool_call_error"))),
            "{rest:?}"
        );
    }

    /// The early gate stays shut while the text mentions tools, even when it is no refusal:
    /// such a reply waits for the 2000-byte gate or the end, as before.
    #[tokio::test]
    async fn prose_that_mentions_tools_is_not_released_early() {
        let opening = format!("A hammer is the right tool for this job. {}", prose(10));
        let parts = [opening.as_str(), " The end."];
        let (early, rest) = early_and_rest(tool_contract(), &parts).await;
        assert_eq!(early, "", "a reply mentioning tools streamed early");
        assert_eq!(deltas(&rest), format!("{opening} The end.").trim());
    }

    /// Review fix 3: a budget line streamed past the gate and then stripped from the final
    /// answer must neither duplicate nor skip text, nor panic inside a multi-byte character.
    #[tokio::test]
    async fn a_stripped_budget_line_after_streaming_keeps_the_text_aligned() {
        let opening =
            "Sungai mengalir 🌊 melewati pasar dan rumah warga, kata Bu Siti. ".repeat(32);
        assert!(opening.len() > 2000);
        let budget = "\nNo remaining tool calls.\n";
        let middle = "Lalu hujan turun 🌧️ dan anak-anak berlari pulang ke rumah. ".repeat(4);
        let closing = "Selesai ✅.";
        let parts = [opening.as_str(), budget, middle.as_str(), closing];
        let (early, rest) = early_and_rest(tool_contract(), &parts).await;
        assert!(!early.is_empty(), "the 2000-byte gate opened");
        let whole = early + &deltas(&rest);
        assert_eq!(whole.matches(closing).count(), 1, "{whole:?}");
        assert!(
            whole.ends_with(&format!("{middle}{closing}")),
            "text after the budget line was skipped or repeated: {whole:?}"
        );
        assert!(whole.starts_with("Sungai mengalir"), "{whole:?}");
        assert!(
            rest.iter()
                .any(|item| matches!(item, Ok(ChatEvent::Done(FinishReason::Stop)))),
            "{rest:?}"
        );
    }
}
