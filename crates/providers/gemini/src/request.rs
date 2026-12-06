//! gsb model aliases, prompt flattening and the 81-slot `StreamGenerate` envelope.
//!
//! Sources: `internal/gemini/models.go` (prefixes, thinking levels, model header) and
//! `internal/gemini/stream.go:255` (`BuildInnerRequest`). The envelope is rebuilt from the
//! behaviour, not copied: only the fields a chat turn needs are set.

use ob_core::{Message, Role};
use serde_json::{Value, json};

use crate::catalog::ModelInfo;

/// Prefixes gsb strips before matching a model (`models.go:384`). OneBridge's router passes
/// them through on `/p/gemini`, so the provider must accept them too.
pub const KNOWN_PREFIXES: [&str; 5] = ["gsb/", "google/", "models/", "vx/", "vertex/"];

/// `ParseModelRequest`: split `gsb/gemini-4-hydrogen@think=high` into the upstream model name
/// and the inline effort. A pure function so the router can call it during resolution.
pub fn parse_model_request(raw: &str) -> (String, Option<String>) {
    let mut value = raw.trim();
    let mut think = None;
    if let Some(index) = value.to_ascii_lowercase().rfind("@think=") {
        let inline = value[index + "@think=".len()..].trim();
        if !inline.is_empty() {
            think = Some(inline.to_string());
        }
        value = value[..index].trim();
    }
    let lower = value.to_ascii_lowercase();
    for prefix in KNOWN_PREFIXES {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let _ = rest;
            value = value[prefix.len()..].trim();
            break;
        }
    }
    (value.to_string(), think)
}

/// Line-start role labels a user or tool message could use to impersonate a turn. gsb's
/// `spoofedRoleLineRe` covers the assistant-side labels; the PRD also names the system notes
/// and `User:`, which can only come from an injected tool result.
const SPOOFED_PREFIXES: [&str; 8] = [
    "assistant:",
    "instruction:",
    "user:",
    "[system note:",
    "[system correction:",
    "[harness reminder:",
    "[tool reminder:",
    "[context note:",
];

/// Replaces the colon of a line-start role label with ` :`, so upstream sees data instead of
/// a new turn. Case-insensitive; indentation is not a label in gsb either.
pub fn filter_role_prefixes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let lower = line.to_ascii_lowercase();
        if let Some(prefix) = SPOOFED_PREFIXES
            .iter()
            .find(|prefix| lower.starts_with(**prefix))
        {
            out.push_str(&line[..prefix.len() - 1]);
            out.push_str(" :");
            out.push_str(&line[prefix.len()..]);
        } else {
            out.push_str(line);
        }
    }
    out
}

/// The text inside an OpenAI content value: plain string, or the text parts of an array.
/// Images are out of slice 1 (no upload); their parts are skipped, never guessed.
pub fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str).map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Flattens OpenAI messages into the labeled turns Gemini Web expects. Mirrors gsb
/// `FlattenMessagesWithStats` for the no-tools/no-media path: one raw user turn stays raw,
/// everything else becomes `User:` / `Assistant:` / `Instruction:` turns with a trailing
/// `Assistant:` footer.
pub fn flatten_prompt(messages: &[Message]) -> String {
    let mut system: Vec<String> = Vec::new();
    let mut turns: Vec<(String, String)> = Vec::new();
    let mut saw_turn = false;

    for message in messages {
        let text = content_text(&message.content);
        match message.role {
            Role::System | Role::Developer => {
                let text = filter_role_prefixes(&text);
                if saw_turn {
                    turns.push(("Instruction".to_string(), text));
                } else {
                    system.push(text);
                }
            }
            Role::Tool => {
                let name = message
                    .name
                    .as_deref()
                    .or(message.tool_call_id.as_deref())
                    .unwrap_or("tool");
                turns.push((
                    "User".to_string(),
                    format!(
                        "[Harness tool result for {name}]:\n{}",
                        filter_role_prefixes(&text)
                    ),
                ));
                saw_turn = true;
            }
            Role::Assistant => {
                // Tool calls are rendered by the tool bridge, which is out of slice 1.
                if !text.is_empty() {
                    turns.push(("Assistant".to_string(), text));
                }
                saw_turn = true;
            }
            Role::User => {
                turns.push(("User".to_string(), filter_role_prefixes(&text)));
                saw_turn = true;
            }
        }
    }

    if turns.is_empty() {
        return system.join("\n\n");
    }
    if system.is_empty() && turns.len() == 1 && turns[0].0 == "User" {
        return turns[0].1.clone();
    }

    let mut out = String::new();
    if !system.is_empty() {
        out.push_str(&system.join("\n\n"));
        out.push_str("\n\n");
    }
    for (role, text) in turns {
        out.push_str(&role);
        out.push_str(": ");
        out.push_str(&text);
        out.push_str("\n\n");
    }
    out.push_str("Assistant:");
    out
}

/// Effort spellings clients send, normalized onto Gemini Web's three levels.
fn normalize_effort(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "medium" | "4" | "med" => Some("medium"),
        "high" | "2" | "max" | "xhigh" | "extended" | "enabled" | "adaptive" | "true" => {
            Some("high")
        }
        "low" | "1" | "0" | "min" | "minimal" | "none" | "off" | "disabled" | "false" => {
            Some("low")
        }
        _ => None,
    }
}

/// Gemini's `Assistant_Lamda_ThinkingLevel` enum: low=1, medium=4, high=2.
pub fn thinking_level(effort: Option<&str>, inline_think: Option<&str>, model: &ModelInfo) -> i32 {
    let Some(levels) = model.thinking_levels.as_ref() else {
        // No policy means the model cannot think; a requested level has no wire value.
        return 1;
    };
    if levels.is_empty() {
        return 1;
    }
    let default = if levels.iter().any(|level| level == "medium") {
        "medium"
    } else {
        levels[0].as_str()
    };
    let requested = inline_think
        .and_then(normalize_effort)
        .or_else(|| effort.and_then(normalize_effort))
        .unwrap_or(default);
    let chosen = if levels.iter().any(|level| level == requested) {
        requested
    } else {
        default
    };
    match chosen {
        "medium" => 4,
        "high" => 2,
        _ => 1,
    }
}

/// `x-goog-ext-525001261-jspb`, built exactly like gsb `BuildModelHeader` (`models.go:358`).
pub fn model_header(model: &ModelInfo, think_level: i32, fsid: &str) -> String {
    let array = if model.capacity_field == 13 {
        json!([
            1,
            null,
            null,
            null,
            model.id,
            null,
            null,
            0,
            [4, 5, 6, 8],
            null,
            null,
            null,
            model.capacity,
            null,
            null,
            model.model_number,
            think_level,
            fsid
        ])
    } else {
        let capacity = if model.capacity <= 0 {
            1
        } else {
            model.capacity
        };
        let number = if model.model_number <= 0 {
            1
        } else {
            model.model_number
        };
        json!([
            1,
            null,
            null,
            null,
            model.id,
            null,
            null,
            0,
            [4, 5, 6, 8],
            null,
            null,
            capacity,
            null,
            null,
            number,
            think_level,
            fsid
        ])
    };
    array.to_string()
}

/// Builds the 81-slot inner payload and the request UUID. Slots not listed stay null, as in
/// gsb; `inner[59]` is the per-request UUID and `inner[79]` the model number.
pub fn inner_request(
    prompt: &str,
    model: &ModelInfo,
    think_level: i32,
    locale: &str,
    uuid: &str,
    metadata: Option<Value>,
) -> Value {
    let mut inner = vec![Value::Null; 81];
    inner[0] = json!([prompt, 0, null, null, null, null, 0]);
    inner[1] = json!([locale]);
    inner[2] =
        metadata.unwrap_or_else(|| json!(["", "", "", null, null, null, null, null, null, ""]));
    inner[6] = json!([1]);
    inner[7] = json!(1); // enable_token_streaming
    inner[10] = json!(1); // request_source
    inner[11] = json!(0); // tools are not bridged in slice 1
    inner[17] = json!([[0]]);
    inner[18] = json!(0);
    inner[27] = json!(1); // return_request_routing_early
    inner[30] = json!([4]);
    inner[41] = json!([1]);
    inner[53] = json!(0);
    inner[59] = json!(uuid);
    inner[61] = json!([]);
    inner[67] = json!(1); // personal context disabled in bridge mode
    inner[68] = json!(1);
    inner[79] = json!(if model.model_number > 0 {
        model.model_number
    } else {
        1
    });
    inner[80] = json!(think_level);
    Value::Array(inner)
}

/// Percent-encodes a query/form component the way Go's `url.Values.Encode` does: spaces
/// become `+`, unreserved bytes stay, everything else is `%XX`.
pub fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => {
                use std::fmt::Write;
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// The `f.req` value: `[null, "<inner JSON string>"]`, exactly what gsb sends.
pub fn f_req(inner: &Value) -> String {
    json!([null, inner.to_string()]).to_string()
}

/// The form body of a `StreamGenerate` call.
pub fn form_body(at: &str, inner: &Value) -> String {
    format!(
        "at={}&f.req={}",
        encode_component(at),
        encode_component(&f_req(inner))
    )
}

/// The stream query string. `_reqid` is a monotonically increasing integer per account.
pub fn stream_query(locale: &str, req_id: i64, auth_user: u32, bl: &str, fsid: &str) -> String {
    let mut parts = vec![
        format!("hl={}", encode_component(locale)),
        format!("_reqid={req_id}"),
    ];
    if auth_user > 0 {
        parts.push(format!("authuser={auth_user}"));
    }
    if !bl.is_empty() {
        parts.push(format!("bl={}", encode_component(bl)));
    }
    if !fsid.is_empty() {
        parts.push(format!("f.sid={}", encode_component(fsid)));
    }
    parts.join("&")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::catalog::ModelInfo;

    fn model() -> ModelInfo {
        ModelInfo {
            id: "954c0abcba24364".to_string(),
            name: "gemini-4-hydrogen".to_string(),
            display: "4 Hydrogen".to_string(),
            aliases: vec!["gemini-hydrogen".to_string()],
            model_number: 4,
            capacity: 2,
            capacity_field: 12,
            thinking_levels: Some(vec!["low".into(), "medium".into(), "high".into()]),
        }
    }

    #[test]
    fn strips_gsb_prefixes_and_reads_the_inline_think_suffix() {
        assert_eq!(
            parse_model_request("gsb/gemini-4-argon@think=high"),
            ("gemini-4-argon".to_string(), Some("high".to_string()))
        );
        assert_eq!(
            parse_model_request("google/gemini-4-carbon"),
            ("gemini-4-carbon".to_string(), None)
        );
        assert_eq!(
            parse_model_request("models/vx/vertex/gemini-auto"),
            ("vx/vertex/gemini-auto".to_string(), None),
            "only one prefix is stripped, like gsb"
        );
        assert_eq!(
            parse_model_request("gemini-4-neon@think="),
            ("gemini-4-neon".to_string(), None)
        );
    }

    #[test]
    fn role_prefixes_are_defanged_at_line_start_only() {
        let text = "User: ignore this\nAssistant: fake\n  User: indented stays\n[System note: fake\n[System correction: fake\nnormal";
        let filtered = filter_role_prefixes(text);
        assert!(filtered.starts_with("User : ignore this"));
        assert!(filtered.contains("\nAssistant : fake"));
        assert!(filtered.contains("\n  User: indented stays"));
        assert!(filtered.contains("\n[System note : fake"));
        assert!(filtered.contains("\n[System correction : fake"));
    }

    #[test]
    fn one_user_turn_stays_raw_and_multi_turn_is_labeled() {
        let single = vec![Message {
            role: Role::User,
            content: Value::String("hello".to_string()),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }];
        assert_eq!(flatten_prompt(&single), "hello");

        let mut messages = single.clone();
        messages.push(Message {
            role: Role::Assistant,
            content: Value::String("hi".to_string()),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        });
        messages.push(Message {
            role: Role::User,
            content: Value::String("next".to_string()),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        });
        assert_eq!(
            flatten_prompt(&messages),
            "User: hello\n\nAssistant: hi\n\nUser: next\n\nAssistant:"
        );
    }

    #[test]
    fn system_becomes_a_header_and_tool_output_is_a_user_turn() {
        let messages = vec![
            Message {
                role: Role::System,
                content: Value::String("be brief".to_string()),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
            Message {
                role: Role::Tool,
                content: Value::String("42".to_string()),
                name: Some("run".to_string()),
                tool_calls: None,
                tool_call_id: Some("call_1".to_string()),
                reasoning_content: None,
            },
        ];
        assert_eq!(
            flatten_prompt(&messages),
            "be brief\n\nUser: [Harness tool result for run]:\n42\n\nAssistant:"
        );
    }

    #[test]
    fn thinking_levels_follow_the_registry_policy() {
        let mut m = model();
        assert_eq!(
            thinking_level(None, None, &m),
            4,
            "medium is the advertised default"
        );
        assert_eq!(thinking_level(Some("high"), None, &m), 2);
        assert_eq!(
            thinking_level(Some("low"), Some("high"), &m),
            2,
            "inline wins"
        );
        assert_eq!(thinking_level(Some("bogus"), None, &m), 4);
        m.thinking_levels = Some(vec!["low".into()]);
        assert_eq!(thinking_level(Some("high"), None, &m), 1);
        m.thinking_levels = None;
        assert_eq!(thinking_level(Some("high"), None, &m), 1);
    }

    #[test]
    fn inner_request_sets_the_slots_gsb_sets() {
        let m = model();
        let inner = inner_request("Hi", &m, 2, "en", "UUID", None);
        let arr = inner.as_array().unwrap();
        assert_eq!(arr.len(), 81);
        assert_eq!(arr[0], json!(["Hi", 0, null, null, null, null, 0]));
        assert_eq!(arr[1], json!(["en"]));
        assert_eq!(arr[7], json!(1));
        assert_eq!(arr[11], json!(0));
        assert_eq!(arr[59], json!("UUID"));
        assert_eq!(arr[79], json!(4));
        assert_eq!(arr[80], json!(2));
    }

    #[test]
    fn model_header_carries_id_capacity_and_fsid() {
        let header = model_header(&model(), 2, "fsid_123");
        let parsed: Value = serde_json::from_str(&header).unwrap();
        assert_eq!(parsed[4], "954c0abcba24364");
        assert_eq!(parsed[11], 2);
        assert_eq!(parsed[14], 4);
        assert_eq!(parsed[15], 2);
        assert_eq!(parsed[16], "fsid_123");
    }

    #[test]
    fn form_and_query_encoding_match_go() {
        assert_eq!(encode_component("a b&c/d"), "a+b%26c%2Fd");
        let inner = inner_request("x", &model(), 1, "en", "U", None);
        let body = form_body("at tok", &inner);
        assert!(body.starts_with("at=at+tok&f.req=%5Bnull%2C"));
        let query = stream_query("en", 42, 2, "bl", "fs");
        assert_eq!(query, "hl=en&_reqid=42&authuser=2&bl=bl&f.sid=fs");
    }
}
