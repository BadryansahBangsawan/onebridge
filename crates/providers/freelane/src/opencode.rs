//! OpenCode's anonymous free tier: session fingerprint, tool gate and User-Agent rule
//! (PRD §5.6.1).

use std::{collections::HashMap, time::Duration};

use serde_json::{Value, json};

/// Per-upstream pacing gate for OpenCode (matches OFM's `ModelGate` / `runtime.js`):
/// bounds concurrent dispatches and enforces a minimum gap between consecutive starts so
/// bursts (such as "Test all") do not slam OpenCode into 429s.
pub(crate) struct OpencodePacer {
    permits: tokio::sync::Semaphore,
    min_interval: Duration,
    next_dispatch: tokio::sync::Mutex<Option<tokio::time::Instant>>,
}

impl OpencodePacer {
    pub(crate) fn new(max_concurrency: usize, min_interval: Duration) -> Self {
        Self {
            permits: tokio::sync::Semaphore::new(max_concurrency.max(1)),
            min_interval,
            next_dispatch: tokio::sync::Mutex::new(None),
        }
    }

    pub(crate) async fn acquire(&self) -> tokio::sync::SemaphorePermit<'_> {
        // The provider owns the only handle to this semaphore and never closes it, so the
        // wait cannot fail.
        let Ok(permit) = self.permits.acquire().await else {
            unreachable!("the opencode pacing semaphore is never closed")
        };
        if !self.min_interval.is_zero() {
            let wait_until = {
                let mut next = self.next_dispatch.lock().await;
                let now = tokio::time::Instant::now();
                let dispatch_at = match *next {
                    Some(earliest) if earliest > now => earliest,
                    _ => now,
                };
                *next = Some(dispatch_at + self.min_interval);
                dispatch_at
            };
            if wait_until > tokio::time::Instant::now() {
                tokio::time::sleep_until(wait_until).await;
            }
        }
        permit
    }
}

/// The literal anonymous credential the official CLI sends when it has no key.
pub(crate) const ANONYMOUS_KEY: &str = "public";

/// Conversations kept in memory. Far more than one instance talks to at a time.
const MAX_SESSIONS: usize = 512;

/// Mints `ses_` + 12 hex. The upstream checks the shape, never a login.
pub(crate) fn mint_session_id() -> String {
    let random = uuid::Uuid::new_v4().as_u128();
    format!("ses_{:012x}", (random & 0xffff_ffff_ffff) as u64)
}

/// One session per conversation so quota counts follow the conversation, as upstream
/// expects; requests without a conversation key get a fresh session.
pub(crate) fn session_for(
    sessions: &mut HashMap<String, String>,
    conversation_key: Option<&str>,
) -> String {
    match conversation_key.filter(|key| !key.is_empty()) {
        Some(key) => {
            // Conversations are unbounded upstream; the map must not be. Evicting one
            // only costs that conversation a fresh session on its next request.
            if !sessions.contains_key(key)
                && sessions.len() >= MAX_SESSIONS
                && let Some(evicted) = sessions.keys().next().cloned()
            {
                sessions.remove(&evicted);
            }
            sessions
                .entry(key.to_string())
                .or_insert_with(mint_session_id)
                .clone()
        }
        None => mint_session_id(),
    }
}

/// Rewrites the attribution token the upstream rejects, keeping the rest of the UA.
pub(crate) fn sanitized_user_agent(user_agent: &str) -> String {
    let lower = user_agent.to_ascii_lowercase();
    let needle = "deepseek-harness";
    if !lower.contains(needle) {
        return user_agent.to_string();
    }
    let mut out = String::with_capacity(user_agent.len());
    let mut rest = user_agent;
    while let Some(index) = rest.to_ascii_lowercase().find(needle) {
        out.push_str(&rest[..index]);
        out.push_str("dsh");
        rest = &rest[index + needle.len()..];
    }
    out.push_str(rest);
    out
}

/// Adds the two tools the upstream requires and gives each at least one schema property
/// (PRD §5.6.1). An existing declaration is completed, never replaced.
pub(crate) fn ensure_required_tools(tools: Option<&[Value]>) -> Vec<Value> {
    let mut tools: Vec<Value> = tools.map(|tools| tools.to_vec()).unwrap_or_default();
    ensure_tool(&mut tools, "bash", "command", "Run a shell command.");
    ensure_tool(&mut tools, "read", "path", "Read a file.");
    tools
}

fn ensure_tool(tools: &mut Vec<Value>, name: &str, property: &str, description: &str) {
    let existing = tools.iter_mut().find(|tool| {
        tool.get("function")
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
            == Some(name)
    });
    match existing {
        Some(tool) => {
            if let Some(function) = tool.get_mut("function") {
                let parameters = function
                    .as_object_mut()
                    .and_then(|function| function.get_mut("parameters"))
                    .and_then(Value::as_object_mut);
                let has_property = parameters
                    .as_ref()
                    .and_then(|parameters| parameters.get("properties"))
                    .and_then(Value::as_object)
                    .is_some_and(|properties| !properties.is_empty());
                if !has_property && let Some(parameters) = parameters {
                    parameters.insert("type".to_string(), Value::String("object".to_string()));
                    parameters.insert(
                        "properties".to_string(),
                        json!({ property: { "type": "string" } }),
                    );
                }
            }
        }
        None => tools.push(json!({
            "type": "function",
            "function": {
                "name": name,
                "description": description,
                "parameters": {
                    "type": "object",
                    "properties": { property: { "type": "string" } }
                }
            }
        })),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn session_ids_have_the_minted_shape() {
        let id = mint_session_id();
        let tail = id.strip_prefix("ses_").unwrap();
        assert_eq!(tail.len(), 12);
        assert!(tail.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn a_conversation_keeps_one_session() {
        let mut sessions = HashMap::new();
        let first = session_for(&mut sessions, Some("conv"));
        let second = session_for(&mut sessions, Some("conv"));
        let other = session_for(&mut sessions, Some("other"));
        assert_eq!(first, second);
        assert_ne!(first, other);
    }

    #[test]
    fn the_session_map_stays_bounded() {
        let mut sessions = HashMap::new();
        for index in 0..(MAX_SESSIONS * 2) {
            session_for(&mut sessions, Some(&format!("conv-{index}")));
        }
        assert_eq!(sessions.len(), MAX_SESSIONS);
        // A conversation already known keeps its session across calls.
        let mut small = HashMap::new();
        let first = session_for(&mut small, Some("conv"));
        let again = session_for(&mut small, Some("conv"));
        assert_eq!(first, again);
    }

    #[test]
    fn the_rejected_user_agent_token_is_rewritten() {
        assert_eq!(
            sanitized_user_agent("omp/1.0 DeepSeek-Harness (deepseek-harness)"),
            "omp/1.0 dsh (dsh)"
        );
        assert_eq!(
            sanitized_user_agent("opencode/latest/2.0.26/cli"),
            "opencode/latest/2.0.26/cli"
        );
    }

    #[test]
    fn required_tools_get_a_property_even_when_the_caller_supplied_none() {
        let tools = ensure_required_tools(None);
        assert_eq!(tools.len(), 2);
        for tool in &tools {
            let properties = tool.pointer("/function/parameters/properties").unwrap();
            assert!(properties.as_object().is_some_and(|p| !p.is_empty()));
        }

        let caller = vec![json!({
            "type": "function",
            "function": { "name": "bash", "parameters": { "type": "object", "properties": {} } }
        })];
        let tools = ensure_required_tools(Some(&caller));
        let bash = tools
            .iter()
            .find(|tool| tool.pointer("/function/name") == Some(&json!("bash")))
            .unwrap();
        assert!(
            bash.pointer("/function/parameters/properties/command")
                .is_some()
        );
        assert_eq!(tools.len(), 2);
    }
}
