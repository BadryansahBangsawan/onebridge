//! gsb's conversation continuation cache (`internal/server/cache.go`).
//!
//! Gemini Web keeps a conversation between turns: the client sends the previous `cid` and
//! context token in `inner[71]` and only the new turn's text. gsb keys that state by a hash of
//! the history plus tools and account, keeps 256 entries for 30 minutes, and evicts on any
//! failed continuation. This module ports that contract; the provider never persists it to
//! disk, because a restart only costs a fresh conversation.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use ob_core::Message;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The wire values one completed turn leaves behind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Continuation {
    pub cid: String,
    pub rid: String,
    pub rcid: String,
    pub context_token: String,
    /// Number of history messages the cached conversation already contains.
    pub history_len: usize,
}

impl Continuation {
    /// The 10-slot metadata gsb sends as `inner[2]`: `[cid, rid, rcid, null×5, context]`.
    pub fn metadata(&self) -> Value {
        json!([
            self.cid,
            self.rid,
            self.rcid,
            null,
            null,
            null,
            null,
            null,
            null,
            self.context_token
        ])
    }

    pub fn usable(&self) -> bool {
        !self.cid.is_empty() && !self.context_token.is_empty()
    }
}

struct Entry {
    at: Instant,
    value: Continuation,
}

/// Bounded LRU with a hard TTL. Every method is O(1) except eviction.
pub struct SessionCache {
    ttl: Duration,
    max_entries: usize,
    entries: Mutex<HashMap<String, Entry>>,
    order: Mutex<Vec<String>>,
}

impl SessionCache {
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries: max_entries.max(1),
            entries: Mutex::new(HashMap::new()),
            order: Mutex::new(Vec::new()),
        }
    }

    pub fn get(&self, key: &str) -> Option<Continuation> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get(key)?;
        if entry.at.elapsed() >= self.ttl {
            entries.remove(key);
            drop(entries);
            self.forget(key);
            return None;
        }
        let value = entry.value.clone();
        drop(entries);
        self.promote(key);
        Some(value)
    }

    /// gsb's `consumeSessionCacheForGeneration`: scan the newest prefix down to 2 messages and
    /// return the first live entry. Shorter prefixes are not continuations of a real turn.
    pub fn find(
        &self,
        account: &str,
        model: &str,
        messages: &[Message],
        tools: Option<&[Value]>,
        tool_choice: Option<&Value>,
    ) -> Option<(String, Continuation)> {
        if messages.len() < 3 {
            return None;
        }
        for split in (2..=messages.len() - 1).rev() {
            let key = prefix_key(account, model, messages, split, tools, tool_choice);
            if let Some(mut continuation) = self.get(&key) {
                continuation.history_len = split;
                return Some((key, continuation));
            }
        }
        None
    }

    pub fn put(&self, key: String, value: Continuation) {
        if key.is_empty() || !value.usable() {
            return;
        }
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.insert(
            key.clone(),
            Entry {
                at: Instant::now(),
                value,
            },
        );
        drop(entries);
        self.promote(&key);
        self.trim();
    }

    pub fn remove(&self, key: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
        self.forget(key);
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn promote(&self, key: &str) {
        let mut order = self.order.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(position) = order.iter().position(|entry| entry == key) {
            order.remove(position);
        }
        order.push(key.to_string());
    }

    fn forget(&self, key: &str) {
        let mut order = self.order.lock().unwrap_or_else(|e| e.into_inner());
        order.retain(|entry| entry != key);
    }

    fn trim(&self) {
        let mut order = self.order.lock().unwrap_or_else(|e| e.into_inner());
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        while order.len() > self.max_entries {
            let oldest = order.remove(0);
            entries.remove(&oldest);
        }
    }
}

/// The hashed conversation identity: account + model + normalised history + tools + choice.
/// `reasoning_content` is excluded, as gsb excludes it, so replaying a turn does not split the
/// cache on text the upstream already forgot.
pub fn history_key(
    account: &str,
    model: &str,
    messages: &[Message],
    tools: Option<&[Value]>,
    tool_choice: Option<&Value>,
) -> String {
    let history = messages.iter().map(normalise_message).collect::<Vec<_>>();
    let payload = json!([
        account,
        model,
        history,
        strip_server_tools(tools),
        tool_choice.cloned().unwrap_or(Value::Null)
    ]);
    let mut hasher = Sha256::new();
    hasher.update(payload.to_string().as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The key for `messages[..split]`, used to find the continuation that already contains that
/// prefix. gsb scans from the newest split down to 2.
pub fn prefix_key(
    account: &str,
    model: &str,
    messages: &[Message],
    split: usize,
    tools: Option<&[Value]>,
    tool_choice: Option<&Value>,
) -> String {
    let end = split.min(messages.len());
    history_key(account, model, &messages[..end], tools, tool_choice)
}

fn normalise_message(message: &Message) -> Value {
    let role = match message.role {
        ob_core::Role::Developer => ob_core::Role::System,
        role => role,
    };
    let text = message_text(&message.content);
    let mut entry = json!({ "role": role, "text": text });
    if message.role == ob_core::Role::Tool {
        if let Some(id) = &message.tool_call_id {
            entry["tool_call_id"] = json!(id);
        }
        if let Some(name) = &message.name {
            entry["name"] = json!(name);
        }
    }
    if let Some(calls) = &message.tool_calls
        && !calls.is_empty()
    {
        let normalised = calls
            .iter()
            .map(|call| {
                let function = call.get("function").unwrap_or(call);
                let arguments = match function.get("arguments") {
                    Some(Value::String(text)) => {
                        serde_json::from_str(text).unwrap_or_else(|_| json!({}))
                    }
                    Some(value) if !value.is_null() => value.clone(),
                    _ => json!({}),
                };
                json!({
                    "id": call.get("id").and_then(Value::as_str).unwrap_or_default(),
                    "name": function.get("name").and_then(Value::as_str).unwrap_or_default(),
                    "args": arguments,
                })
            })
            .collect::<Vec<_>>();
        entry["tools"] = Value::Array(normalised);
    }
    entry
}

fn message_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        let kind = part.get("type").and_then(Value::as_str)?;
                        matches!(kind, "image_url" | "input_image" | "image")
                            .then(|| "[image]".to_string())
                    })
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Server-injected tools (`generate_media`) must not split the cache when the injection
/// appears or disappears between turns (gsb `StripServerInjectedTools`).
fn strip_server_tools(tools: Option<&[Value]>) -> Value {
    let Some(tools) = tools else {
        return Value::Null;
    };
    Value::Array(
        tools
            .iter()
            .filter(|tool| {
                let function = tool.get("function").unwrap_or(tool);
                function.get("name").and_then(Value::as_str) != Some("generate_media")
            })
            .cloned()
            .collect(),
    )
}

/// Turns one completed answer into the cache entry the next turn looks up. It owns the exact
/// request history and tools so the saved key is the same key the next request will hash.
pub struct SessionSaver {
    cache: std::sync::Arc<SessionCache>,
    account: String,
    model: String,
    messages: Vec<Message>,
    tools: Option<Vec<Value>>,
    tool_choice: Option<Value>,
    /// The entry consumed by this turn, if any. A failed continuation evicts it so later
    /// turns start a fresh conversation instead of retrying a broken thread.
    lookup_key: Option<String>,
}

impl SessionSaver {
    pub fn new(
        cache: std::sync::Arc<SessionCache>,
        account: impl Into<String>,
        model: impl Into<String>,
        messages: Vec<Message>,
        tools: Option<Vec<Value>>,
        tool_choice: Option<Value>,
        lookup_key: Option<String>,
    ) -> Self {
        Self {
            cache,
            account: account.into(),
            model: model.into(),
            messages,
            tools,
            tool_choice,
            lookup_key,
        }
    }

    pub fn save(
        &self,
        continuation: &Continuation,
        text: &str,
        calls: &[crate::toolbridge::ToolCall],
    ) {
        let mut history = self.messages.clone();
        let tool_calls = (!calls.is_empty()).then(|| {
            calls
                .iter()
                .enumerate()
                .map(|(index, call)| {
                    json!({
                        "id": format!("call_{index}"),
                        "type": "function",
                        "function": {
                            "name": call.name,
                            "arguments": call.arguments.to_string(),
                        }
                    })
                })
                .collect::<Vec<_>>()
        });
        history.push(Message {
            role: ob_core::Role::Assistant,
            content: Value::String(text.to_string()),
            name: None,
            tool_calls,
            tool_call_id: None,
            reasoning_content: None,
        });
        let mut next = continuation.clone();
        next.history_len = history.len();
        if !next.usable() {
            return;
        }
        let key = history_key(
            &self.account,
            &self.model,
            &history,
            self.tools.as_deref(),
            self.tool_choice.as_ref(),
        );
        self.cache.put(key, next);
    }

    pub fn fail(&self) {
        if let Some(key) = &self.lookup_key {
            self.cache.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use ob_core::Role;

    fn message(role: Role, text: &str) -> Message {
        Message {
            role,
            content: Value::String(text.to_string()),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }

    fn continuation(cid: &str) -> Continuation {
        Continuation {
            cid: cid.to_string(),
            rid: "r".to_string(),
            rcid: "rc".to_string(),
            context_token: "ctx".to_string(),
            history_len: 2,
        }
    }

    #[test]
    fn keys_are_stable_and_depend_on_account_model_history_and_tools() {
        let messages = vec![message(Role::User, "hi")];
        let tools = vec![json!({"function": {"name": "read_file"}})];
        let base = history_key("a", "m", &messages, Some(&tools), None);
        assert_eq!(base, history_key("a", "m", &messages, Some(&tools), None));
        assert_ne!(base, history_key("b", "m", &messages, Some(&tools), None));
        assert_ne!(base, history_key("a", "n", &messages, Some(&tools), None));
        assert_ne!(base, history_key("a", "m", &messages, None, None));
        assert_ne!(
            base,
            history_key(
                "a",
                "m",
                &messages,
                Some(&[json!({"function": {"name": "other"}})]),
                None
            )
        );
        let mut with_reasoning = messages.clone();
        with_reasoning[0].reasoning_content = Some("internal".to_string());
        assert_eq!(
            base,
            history_key("a", "m", &with_reasoning, Some(&tools), None),
            "reasoning is not part of the cache identity"
        );
    }

    #[test]
    fn prefix_keys_match_the_full_history_when_split_is_the_length() {
        let messages = vec![message(Role::User, "one"), message(Role::Assistant, "two")];
        assert_eq!(
            prefix_key("a", "m", &messages, 2, None, None),
            history_key("a", "m", &messages, None, None)
        );
        assert_ne!(
            prefix_key("a", "m", &messages, 1, None, None),
            prefix_key("a", "m", &messages, 2, None, None)
        );
    }

    #[test]
    fn cache_is_bounded_lru_and_expires() {
        let cache = SessionCache::new(Duration::from_millis(30), 2);
        cache.put("a".into(), continuation("c1"));
        cache.put("b".into(), continuation("c2"));
        assert!(cache.get("a").is_some());
        cache.put("c".into(), continuation("c3"));
        assert!(cache.get("b").is_none(), "least recently used is evicted");
        assert_eq!(cache.len(), 2);
        std::thread::sleep(Duration::from_millis(40));
        assert!(cache.get("a").is_none());
        assert!(cache.get("c").is_none());
        assert!(cache.is_empty());
    }

    #[test]
    fn failed_continuation_evicts_the_entry_and_successful_reply_saves_the_next_key() {
        let cache = std::sync::Arc::new(SessionCache::new(Duration::from_secs(60), 4));
        let messages = vec![message(Role::User, "one")];
        let key = prefix_key("a", "m", &messages, 1, None, None);
        cache.put(key.clone(), continuation("c1"));
        let saver = SessionSaver::new(
            std::sync::Arc::clone(&cache),
            "a",
            "m",
            messages.clone(),
            None,
            None,
            Some(key.clone()),
        );
        saver.fail();
        assert!(cache.get(&key).is_none());

        let mut reply = continuation("c2");
        reply.history_len = 1;
        saver.save(&reply, "answer", &[]);
        let next = history_key(
            "a",
            "m",
            &[
                message(Role::User, "one"),
                message(Role::Assistant, "answer"),
            ],
            None,
            None,
        );
        assert!(cache.get(&next).is_some());
    }

    #[test]
    fn unusable_continuations_are_not_stored() {
        let cache = SessionCache::new(Duration::from_secs(60), 4);
        cache.put("a".into(), Continuation::default());
        assert!(cache.is_empty());
        let mut no_context = continuation("c");
        no_context.context_token.clear();
        cache.put("b".into(), no_context);
        assert!(cache.is_empty());
    }
}
