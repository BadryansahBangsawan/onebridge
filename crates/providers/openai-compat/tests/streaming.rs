//! Stream mapping: chunks become events as they arrive, whole JSON answers still work, and an
//! error chunk ends the stream without a `Done`.

#![allow(clippy::unwrap_used)]

mod common;

use std::time::Duration;

use common::*;
use futures::StreamExt;
use ob_core::{
    ChatError, ChatEvent, FinishReason, Kind, Provider, Usage,
    testkit::{Fixture, contract_request},
};
use serde_json::Value;

async fn events_of(
    provider: &ob_openai_compat::OpenaiCompatProvider,
) -> Vec<Result<ChatEvent, ChatError>> {
    let mut events = provider
        .chat(&account("nexa"), contract_request("nexa-large"))
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(event) = events.next().await {
        out.push(event);
    }
    out
}

#[tokio::test]
async fn a_recorded_stream_maps_to_ordered_events() {
    let upstream = start(vec![sse_fixture(include_str!("fixtures/chat_stream.sse"))]).await;
    let provider = provider(&upstream);
    let events: Vec<ChatEvent> = events_of(&provider)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        events,
        vec![
            ChatEvent::Start {
                served_model: "nexa-large".to_string()
            },
            ChatEvent::Reasoning("think".to_string()),
            ChatEvent::Delta("Hel".to_string()),
            ChatEvent::Delta("lo".to_string()),
            ChatEvent::ToolCall {
                index: 0,
                id: Some("call_1".to_string()),
                name: Some("get_weather".to_string()),
                arguments: "{\"city\":".to_string(),
            },
            ChatEvent::ToolCall {
                index: 0,
                id: None,
                name: None,
                arguments: "\"Oslo\"}".to_string(),
            },
            ChatEvent::Usage(Usage {
                input: 12,
                output: 34,
                cached: 5,
                reasoning: 3,
            }),
            ChatEvent::Done(FinishReason::ToolCalls),
        ]
    );
}

#[tokio::test]
async fn a_whole_json_completion_is_still_a_stream() {
    let body = serde_json::json!({
        "model": "served-json",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "whole",
                "tool_calls": [{
                    "id": "call_9",
                    "type": "function",
                    "function": {"name": "f", "arguments": "{}"}
                }]
            },
            "finish_reason": "length"
        }],
        "usage": {"prompt_tokens": 1, "completion_tokens": 2}
    });
    let upstream = start(vec![
        Fixture::new("POST", "/v1/chat/completions", 200)
            .header("content-type", "application/json")
            .chunk(body.to_string(), 0),
    ])
    .await;
    let provider = provider(&upstream);
    let events: Vec<ChatEvent> = events_of(&provider)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        events,
        vec![
            ChatEvent::Start {
                served_model: "served-json".to_string()
            },
            ChatEvent::Delta("whole".to_string()),
            ChatEvent::ToolCall {
                index: 0,
                id: Some("call_9".to_string()),
                name: Some("f".to_string()),
                arguments: "{}".to_string(),
            },
            ChatEvent::Usage(Usage {
                input: 1,
                output: 2,
                ..Usage::default()
            }),
            ChatEvent::Done(FinishReason::Length),
        ]
    );
}

#[tokio::test]
async fn events_are_forwarded_before_the_next_upstream_chunk_arrives() {
    let upstream = start(vec![
        Fixture::new("POST", "/v1/chat/completions", 200)
            .header("content-type", "text/event-stream")
            .chunk(
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"first\"}}]}\n\n",
                0,
            )
            .chunk(
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"second\"}}]}\n\n",
                400,
            )
            .chunk("data: [DONE]\n\n", 0),
    ])
    .await;
    let provider = provider(&upstream);
    let mut events = provider
        .chat(&account("nexa"), contract_request("latency"))
        .await
        .unwrap();

    let start = tokio::time::timeout(Duration::from_millis(200), events.next())
        .await
        .expect("Start was buffered")
        .unwrap()
        .unwrap();
    assert!(matches!(start, ChatEvent::Start { .. }));
    let first = tokio::time::timeout(Duration::from_millis(200), events.next())
        .await
        .expect("the first delta waited for the second chunk")
        .unwrap()
        .unwrap();
    assert_eq!(first, ChatEvent::Delta("first".to_string()));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), events.next())
            .await
            .is_err(),
        "the second delta was already buffered"
    );
}

#[tokio::test]
async fn an_error_chunk_ends_the_stream_without_done() {
    let upstream = start(vec![sse_fixture(
        "data: {\"error\":{\"message\":\"overloaded\",\"code\":\"server_busy\"}}\n\ndata: [DONE]\n\n",
    )])
    .await;
    let provider = provider(&upstream);
    let events = events_of(&provider).await;
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(matches!(events[0], Ok(ChatEvent::Start { .. })));
    let error = events[1].as_ref().err().unwrap();
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("server_busy"));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Ok(ChatEvent::Done(_))))
    );
}

#[tokio::test]
async fn malformed_json_body_is_an_upstream_error() {
    let upstream = start(vec![
        Fixture::new("POST", "/v1/chat/completions", 200)
            .header("content-type", "application/json")
            .chunk("{not json", 0),
    ])
    .await;
    let provider = provider(&upstream);
    let error = provider
        .chat(&account("nexa"), contract_request("m"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, Kind::Upstream);
}

#[tokio::test]
async fn request_extra_fields_pass_through_but_stream_is_forced() {
    let upstream = start(vec![sse_fixture(CONTRACT_STREAM)]).await;
    let provider = provider(&upstream);
    let mut request = contract_request("contract");
    request
        .extra
        .insert("stream".to_string(), Value::Bool(false));
    request.extra.insert("seed".to_string(), Value::from(7));
    events_of_request(&provider, request).await;
    let body: Value = serde_json::from_slice(&upstream.requests().remove(0).body).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(body["seed"], 7);
}

async fn events_of_request(
    provider: &ob_openai_compat::OpenaiCompatProvider,
    request: ob_core::ChatRequest,
) {
    let mut events = provider.chat(&account("nexa"), request).await.unwrap();
    while events.next().await.is_some() {}
}

#[tokio::test]
async fn the_last_usage_frame_wins() {
    // A gateway may stream usage more than once: an early frame with
    // `completion_tokens: 0` and the totals in the final frame. Keeping the first frame
    // logged `output: 0` for a real answer.
    let upstream = start(vec![sse_fixture(concat!(
        "data: {\"model\":\"nexa-large\",\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":0}}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":340}}\n\n",
        "data: [DONE]\n\n",
    ))])
    .await;
    let provider = provider(&upstream);
    let events = events_of(&provider).await;
    let usage = events
        .iter()
        .find_map(|event| match event {
            Ok(ChatEvent::Usage(usage)) => Some((usage.input, usage.output)),
            _ => None,
        })
        .expect("one usage event");
    assert_eq!(usage, (120, 340), "{events:?}");
}

#[tokio::test]
async fn a_null_or_scalar_delta_falls_back_to_message() {
    // A gateway serializing both fields emits `"delta": null` (or a scalar). Reading
    // `.get("delta")` alone yields `Some(Null)`, so the `.or_else` never ran and the
    // message was dropped: `502 upstream_empty_stream`.
    let upstream = start(vec![sse_fixture(concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":null,\"message\":{\"role\":\"assistant\",\"content\":\"po\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":0,\"message\":{\"role\":\"assistant\",\"content\":\"ng\"}}]}\n\n",
        "data: [DONE]\n\n",
    ))])
    .await;
    let provider = provider(&upstream);
    let events = events_of(&provider).await;
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            Ok(ChatEvent::Delta(text)) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "pong", "{events:?}");
}

#[tokio::test]
async fn a_json_completion_with_a_null_message_falls_back_to_delta() {
    // The same gateway without streaming answers one JSON document whose `message` is
    // explicitly null and whose `delta` carries the answer.
    let body = serde_json::json!({
        "model": "served-json",
        "choices": [{
            "index": 0,
            "message": null,
            "delta": {"role": "assistant", "content": "whole"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 1, "completion_tokens": 2}
    });
    let upstream = start(vec![
        Fixture::new("POST", "/v1/chat/completions", 200)
            .header("content-type", "application/json")
            .chunk(body.to_string(), 0),
    ])
    .await;
    let provider = provider(&upstream);
    let events = events_of(&provider).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Ok(ChatEvent::Delta(text)) if text == "whole")),
        "{events:?}"
    );
}
