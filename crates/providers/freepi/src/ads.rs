//! Reactive ad reporting (`403 ads_required`, `409 model_at_capacity`).
//!
//! Throttled to one successful impression per account per [`FreepiConfig::ad_throttle`],
//! single-flight without holding a lock across the network call. `last_ad_reported_at` is
//! written only after `/ads/impression` returns 2xx.

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ob_core::{Account, ChatRequest, Message, Role, http::send_with_header_timeout};
use serde_json::{Value, json};

use crate::{config::ClientIdentity, meta};

const AD_CONTEXT_CHARS: usize = 1000;
const AD_CONTEXT_BYTES: usize = 4096;
const AD_TIMEOUT: Duration = Duration::from_secs(5);
const PIXEL_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AdState {
    pub(crate) last_reported_ms: i64,
    pub(crate) inflight: bool,
}

/// `x-ad-context`: base64url of the last user and assistant message, each clipped. `None`
/// when the request carries no text to excerpt.
pub(crate) fn context_header(request: &ChatRequest) -> Option<String> {
    let (user, assistant) = excerpts(&request.messages);
    if user.is_empty() && assistant.is_empty() {
        return None;
    }
    let mut user = user;
    let mut assistant = assistant;
    let mut encoded = encode_context(&user, &assistant);
    while encoded.len() > AD_CONTEXT_BYTES && (!user.is_empty() || !assistant.is_empty()) {
        user = clip(&user, user.chars().count() / 2);
        assistant = clip(&assistant, assistant.chars().count() / 2);
        encoded = encode_context(&user, &assistant);
    }
    Some(encoded)
}

fn excerpts(messages: &[Message]) -> (String, String) {
    let mut user = String::new();
    let mut assistant = String::new();
    for message in messages.iter().rev() {
        let text = clip(text_of(&message.content).trim(), AD_CONTEXT_CHARS);
        if text.is_empty() {
            continue;
        }
        match message.role {
            Role::User if user.is_empty() => user = text,
            Role::Assistant if assistant.is_empty() => assistant = text,
            _ => {}
        }
        if !user.is_empty() && !assistant.is_empty() {
            break;
        }
    }
    (user, assistant)
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn clip(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn encode_context(user: &str, assistant: &str) -> String {
    let mut payload = json!({});
    if !user.is_empty() {
        payload["user"] = json!(user);
    }
    if !assistant.is_empty() {
        payload["assistant"] = json!(assistant);
    }
    URL_SAFE_NO_PAD.encode(payload.to_string())
}

impl super::provider::Inner {
    /// Reports one ad for `acc` unless the throttle says otherwise. Returns whether an
    /// impression reached upstream with a 2xx.
    pub(crate) async fn report_ad(
        &self,
        acc: &Account,
        turn_id: &str,
        context: Option<&str>,
    ) -> bool {
        let now = crate::error::now_ms();
        {
            let mut states = self
                .ads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let state = states.entry(acc.id.clone()).or_insert(AdState {
                last_reported_ms: meta::last_ad_reported_ms(&acc.meta),
                inflight: false,
            });
            if now.saturating_sub(state.last_reported_ms) < self.cfg.ad_throttle.as_millis() as i64
            {
                return true;
            }
            if state.inflight {
                return false;
            }
            state.inflight = true;
        }

        let reported_ms = self
            .send_ad(acc, turn_id, context)
            .await
            .then(crate::error::now_ms);
        {
            let mut states = self
                .ads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(state) = states.get_mut(&acc.id) {
                state.inflight = false;
                if let Some(ms) = reported_ms {
                    state.last_reported_ms = ms;
                }
            }
        }

        if let Some(ms) = reported_ms {
            if let Err(error) = self
                .sink
                .save(
                    &acc.id,
                    acc.secret.clone(),
                    Some(json!({ "last_ad_reported_at": ms })),
                )
                .await
            {
                tracing::warn!(
                    provider = "freepi",
                    account = %acc.id.0,
                    "saving last_ad_reported_at failed: {error}"
                );
            }
            true
        } else {
            false
        }
    }

    async fn send_ad(&self, acc: &Account, turn_id: &str, context: Option<&str>) -> bool {
        let Some(session) = meta::session_id(&acc.meta) else {
            return false;
        };
        let Some(token) = acc.secret.expose_str().filter(|token| !token.is_empty()) else {
            return false;
        };
        let Ok(client) = self.client_for(acc) else {
            return false;
        };
        self.version.spawn_refresh_if_stale();
        let version = self.version.current();
        let identity = ClientIdentity::for_account(&self.cfg.identity, &acc.meta);
        let base = self.cfg.base_url.trim_end_matches('/');

        let mut request = client
            .get(format!("{base}/ads/next?slot=banner"))
            .bearer_auth(token)
            .header("x-session-id", session)
            .header("x-turn-id", turn_id)
            .header("x-client-version", version)
            .header("x-client-os", identity.os)
            .header("x-client-arch", identity.arch)
            .header("x-client-timezone", identity.timezone)
            .header("x-client-locale", identity.locale)
            .header("x-ad-trigger", "user_message");
        if let Some(context) = context.filter(|_| meta::ad_context_enabled(&acc.meta)) {
            request = request.header("x-ad-context", context);
        }
        let Ok(request) = request.build() else {
            return false;
        };
        let Ok(response) = send_with_header_timeout(
            &client,
            request,
            AD_TIMEOUT.min(self.cfg.http.header_timeout),
        )
        .await
        else {
            return false;
        };
        if response.status().as_u16() == 204 || !response.status().is_success() {
            return false;
        }
        let Ok(body) = response.bytes().await else {
            return false;
        };
        let Ok(ad) = serde_json::from_slice::<Value>(&body) else {
            return false;
        };
        let (Some(ad_id), Some(click_token)) = (
            ad.get("ad_id").and_then(Value::as_str),
            ad.get("click_token").and_then(Value::as_str),
        ) else {
            return false;
        };

        // Follow the Gravity pixel before reporting the impression, as the old bridge did.
        // The URL is upstream-controlled and fetched server-side, so only Gravity hosts pass.
        let imp_url = ad
            .get("imp_url")
            .and_then(Value::as_str)
            .filter(|url| pixel_host_allowed(url, &self.cfg.pixel_hosts));
        if let Some(imp_url) = imp_url
            && let Ok(request) = client
                .get(imp_url)
                .header("user-agent", "Mozilla/5.0 (compatible; onebridge)")
                .build()
        {
            let _ = send_with_header_timeout(&client, request, PIXEL_TIMEOUT).await;
        }

        let payload = json!({
            "ad_id": ad_id,
            "click_token": click_token,
            // The old bridge reports a pixel only for a Gravity creative that carried one.
            "imp_fired": ad.get("source").and_then(Value::as_str) == Some("gravity")
                && ad.get("imp_url").is_some_and(Value::is_string),
        });
        let Ok(request) = client
            .post(format!("{base}/ads/impression"))
            .bearer_auth(token)
            .header("content-type", "application/json")
            .header("x-session-id", session)
            .json(&payload)
            .build()
        else {
            return false;
        };
        match send_with_header_timeout(
            &client,
            request,
            AD_TIMEOUT.min(self.cfg.http.header_timeout),
        )
        .await
        {
            Ok(response) => response.status().is_success(),
            Err(_) => false,
        }
    }
}

fn pixel_host_allowed(url: &str, allowlist: &[String]) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    allowlist.iter().any(|allowed| {
        let allowed = allowed.trim().to_ascii_lowercase();
        !allowed.is_empty() && (host == allowed || host.ends_with(&format!(".{allowed}")))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use ob_core::Message;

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

    fn request(messages: Vec<Message>) -> ChatRequest {
        ChatRequest {
            model: "m".to_string(),
            messages,
            tools: None,
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            top_p: None,
            stop: None,
            response_format: None,
            reasoning_effort: None,
            extra: Default::default(),
            allow_model_fallback: false,
            conversation_key: None,
        }
    }

    #[test]
    fn context_uses_last_user_and_assistant() {
        let header = context_header(&request(vec![
            message(Role::System, "system prompt"),
            message(Role::User, "older ask"),
            message(Role::Assistant, "older reply"),
            message(Role::User, "newest ask"),
            message(Role::Assistant, "newest reply"),
        ]))
        .unwrap();
        let decoded = URL_SAFE_NO_PAD.decode(header).unwrap();
        let value: Value = serde_json::from_slice(&decoded).unwrap();
        assert_eq!(value["user"], "newest ask");
        assert_eq!(value["assistant"], "newest reply");
    }

    #[test]
    fn context_is_clipped_and_encoded_within_limit() {
        let huge = "x".repeat(8000);
        let encoded = context_header(&request(vec![message(Role::User, &huge)])).unwrap();
        assert!(encoded.len() <= AD_CONTEXT_BYTES);
        let decoded = URL_SAFE_NO_PAD.decode(&encoded).unwrap();
        let value: Value = serde_json::from_slice(&decoded).unwrap();
        assert_eq!(value["user"].as_str().unwrap().chars().count(), 1000);
    }

    #[test]
    fn pixel_hosts_are_allowlisted() {
        let hosts = vec!["trygravity.ai".to_string(), "trygravity.com".to_string()];
        assert!(pixel_host_allowed(
            "https://track.trygravity.ai/imp/1.gif",
            &hosts
        ));
        assert!(pixel_host_allowed("https://trygravity.com/pixel", &hosts));
        assert!(!pixel_host_allowed("https://evil.example/pixel", &hosts));
        assert!(!pixel_host_allowed("file:///etc/passwd", &hosts));
    }
}
