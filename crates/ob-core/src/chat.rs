//! The one internal format: OpenAI Chat Completions in, a stream of [`ChatEvent`] out.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    Developer,
    User,
    Assistant,
    Tool,
}

/// One chat message. `content` stays as JSON so text and multimodal parts pass through
/// unchanged; providers that need structure parse it themselves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub content: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
}

/// A request in OpenAI Chat Completions shape. Fields OneBridge does not model are kept in
/// `extra` and passed through by providers that speak OpenAI.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    /// Upstream model id after routing (no OneBridge prefix).
    pub model: String,
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,

    /// Not from the client. False when a combo or `auto/*` still has a next step, so a
    /// provider must return `Kind::Capacity` instead of silently switching model (PRD §5.6.1).
    #[serde(skip)]
    pub allow_model_fallback: bool,
    /// Not from the client. Stable key of the conversation, for session affinity and
    /// providers that derive session ids from it.
    #[serde(skip)]
    pub conversation_key: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub reasoning: u64,
}

/// Events of one answer, in this order: `Start`, then any of `Reasoning`/`Delta`/`ToolCall`,
/// then at most one `Usage`, then `Done`. Checked by `testkit::contract`.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatEvent {
    /// Sent once, before anything else. `served_model` differs from the request when the
    /// upstream answered with another model (e.g. FreePi `default_model` fallback).
    Start {
        served_model: String,
    },
    Reasoning(String),
    Delta(String),
    /// A piece of a tool call. `id` and `name` come on the first piece of each index.
    ToolCall {
        index: u32,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
    Usage(Usage),
    Done(FinishReason),
}
