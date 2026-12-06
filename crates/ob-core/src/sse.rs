//! Incremental reader for upstream `text/event-stream` bodies.
//!
//! The parser accepts bytes in whatever chunks the transport delivers. An event is emitted
//! as soon as its payload is complete: at the blank line that terminates it, or earlier when
//! the payload is already a complete JSON value (`[DONE]` included), so a provider never
//! waits for the next upstream line to forward a token.

use std::{collections::VecDeque, fmt::Display};

use bytes::Bytes;
use futures::{Stream, StreamExt, stream};

use crate::error::{ChatError, Kind};

/// One server-sent event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SseEvent {
    /// The joined `data:` payload of one event.
    Data(String),
    /// The `[DONE]` sentinel that closes an OpenAI-style stream.
    Done,
}

/// Parses SSE bytes into events without buffering beyond the current line/event.
#[derive(Debug, Default)]
pub struct SseParser {
    /// Bytes of the line being read, including a trailing `\r` whose `\n` has not arrived.
    line: Vec<u8>,
    /// `data:` payload of the event being assembled.
    data: Option<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds a chunk and returns every event completed by it, in order.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        self.line.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some((end, terminator)) = find_line_end(&self.line) {
            let line = String::from_utf8_lossy(&self.line[..end]).into_owned();
            self.line.drain(..end + terminator);
            self.handle_line(&line, &mut events);
        }
        events
    }

    /// Flushes a final event when the body ends without a trailing blank line.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let mut events = Vec::new();
        if !self.line.is_empty() {
            let line = String::from_utf8_lossy(&self.line).into_owned();
            self.line.clear();
            self.handle_line(&line, &mut events);
        }
        self.dispatch(&mut events);
        events
    }

    fn handle_line(&mut self, line: &str, events: &mut Vec<SseEvent>) {
        if line.is_empty() {
            self.dispatch(events);
            return;
        }
        // A line starting with `:` is a comment (`: ping` keep-alives).
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        if field != "data" {
            return;
        }
        match &mut self.data {
            Some(data) => {
                data.push('\n');
                data.push_str(value);
            }
            None => self.data = Some(value.to_string()),
        }
        if self.data.as_deref().is_some_and(payload_complete) {
            self.dispatch(events);
        }
    }

    fn dispatch(&mut self, events: &mut Vec<SseEvent>) {
        let Some(data) = self.data.take() else {
            return;
        };
        if data.trim() == "[DONE]" {
            events.push(SseEvent::Done);
        } else {
            events.push(SseEvent::Data(data));
        }
    }
}

/// Whether a `data:` payload can be emitted before the event's blank line. Every upstream
/// OneBridge speaks to sends JSON per line; multi-line or plain-text payloads wait for the
/// blank line so they are not split.
fn payload_complete(data: &str) -> bool {
    data.trim() == "[DONE]" || serde_json::from_str::<serde_json::Value>(data).is_ok()
}

/// Returns `(line length, terminator length)`, or `None` while the line is still incomplete.
/// `\n`, `\r\n` and a lone `\r` are all line terminators; a trailing `\r` waits one byte so a
/// `\r\n` split across chunks is not read as two terminators.
fn find_line_end(bytes: &[u8]) -> Option<(usize, usize)> {
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'\n' => return Some((index, 1)),
            b'\r' => {
                return match bytes.get(index + 1) {
                    Some(b'\n') => Some((index, 2)),
                    Some(_) => Some((index, 1)),
                    None => None,
                };
            }
            _ => {}
        }
    }
    None
}

/// Turns a byte stream into a stream of SSE events.
pub fn from_bytes<S, E>(bytes: S) -> impl Stream<Item = Result<SseEvent, ChatError>> + Send
where
    S: Stream<Item = Result<Bytes, E>> + Unpin + Send + 'static,
    E: Display + Send + 'static,
{
    struct State<S> {
        bytes: S,
        parser: SseParser,
        ready: VecDeque<SseEvent>,
        ended: bool,
    }

    stream::unfold(
        State {
            bytes,
            parser: SseParser::new(),
            ready: VecDeque::new(),
            ended: false,
        },
        |mut state| async move {
            loop {
                if let Some(event) = state.ready.pop_front() {
                    return Some((Ok(event), state));
                }
                if state.ended {
                    return None;
                }
                match state.bytes.next().await {
                    Some(Ok(chunk)) => {
                        state.ready.extend(state.parser.feed(&chunk));
                    }
                    Some(Err(error)) => {
                        state.ended = true;
                        return Some((
                            Err(ChatError::new(
                                Kind::Upstream,
                                format!("upstream body failed: {error}"),
                            )),
                            state,
                        ));
                    }
                    None => {
                        state.ended = true;
                        state.ready.extend(state.parser.finish());
                    }
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use futures::stream;

    fn parse(chunks: &[&[u8]]) -> Vec<SseEvent> {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        for chunk in chunks {
            events.extend(parser.feed(chunk));
        }
        events.extend(parser.finish());
        events
    }

    #[test]
    fn reads_data_crlf_comments_and_done() {
        let wire = b"data: {\"a\":1}\r\n\r\n: ping\r\n\r\ndata: [DONE]\r\n\r\n";
        assert_eq!(
            parse(&[wire]),
            vec![SseEvent::Data("{\"a\":1}".into()), SseEvent::Done,]
        );
    }

    #[test]
    fn joins_multi_line_data() {
        assert_eq!(
            parse(&[b"data: {\"a\":\ndata: 1}\n\n"]),
            vec![SseEvent::Data("{\"a\":\n1}".into())]
        );
        assert_eq!(
            parse(&[b"data: one\ndata: two\n\n"]),
            vec![SseEvent::Data("one\ntwo".into())]
        );
    }

    #[test]
    fn emits_a_complete_json_line_without_waiting_for_the_blank_line() {
        let mut parser = SseParser::new();
        assert_eq!(
            parser.feed(b"data: {\"a\":1}\n"),
            vec![SseEvent::Data("{\"a\":1}".into())]
        );
        // The terminating blank line then yields nothing.
        assert!(parser.feed(b"\n").is_empty());
    }

    #[test]
    fn plain_text_waits_for_the_event_boundary() {
        let mut parser = SseParser::new();
        assert!(parser.feed(b"data: plain\n").is_empty());
        assert_eq!(parser.feed(b"\n"), vec![SseEvent::Data("plain".into())]);
    }

    #[test]
    fn every_byte_split_yields_the_same_events() {
        let wire: &[u8] =
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n";
        let whole = parse(&[wire]);
        assert_eq!(
            whole,
            vec![
                SseEvent::Data("{\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}".into()),
                SseEvent::Done,
            ]
        );

        for split in 0..=wire.len() {
            assert_eq!(
                parse(&[&wire[..split], &wire[split..]]),
                whole,
                "split at {split}"
            );
        }

        let one_byte_chunks: Vec<&[u8]> = wire.chunks(1).collect();
        assert_eq!(parse(&one_byte_chunks), whole);
    }

    #[tokio::test]
    async fn stream_adapter_reads_split_events() {
        let chunks = vec![
            Ok::<_, std::io::Error>(Bytes::from_static(b"data: {\"a\"")),
            Ok(Bytes::from_static(b":1}\n\ndata: [DONE]")),
            Ok(Bytes::from_static(b"\n\n")),
        ];
        let events: Vec<SseEvent> = from_bytes(stream::iter(chunks))
            .map(Result::unwrap)
            .collect()
            .await;
        assert_eq!(
            events,
            vec![SseEvent::Data("{\"a\":1}".into()), SseEvent::Done]
        );
    }

    #[test]
    fn ignores_lines_that_are_not_data() {
        assert_eq!(
            parse(&[b"event: message\nid: 4\nretry: 100\n\ndata: x\n\n"]),
            vec![SseEvent::Data("x".into())]
        );
    }
}
