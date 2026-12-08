//! One free lane attempt: request shaping, upstream call and event stream.

use std::time::Duration;

use futures::StreamExt;
use ob_core::{
    Account, ChatError, ChatRequest, EventStream, Kind,
    http::{from_reqwest_error, send_with_header_timeout},
};
use serde_json::Value;

use crate::{
    catalog::{is_kilo_free_id, is_opencode_free_id, split_effort_suffix},
    error,
    opencode::{ANONYMOUS_KEY, ensure_required_tools, sanitized_user_agent},
    stream,
};

pub(crate) const MAX_ERROR_BODY: usize = 64 * 1024;
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// Which pool serves a OneBridge model id. `opencode/…` and bare OpenCode free ids
/// (`iceman-free`, `big-pickle`, …) route to OpenCode; Kilo free ids (`kilo-auto/free`,
/// `org/model:free`, …) route to Kilo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    OpenCode,
    Kilo,
}

impl Target {
    pub(crate) fn for_model(model: &str) -> Option<(Self, &str)> {
        let (base, _) = split_effort_suffix(model);
        let base = base
            .strip_prefix("free/")
            .or_else(|| base.strip_prefix("ofm/"))
            .unwrap_or(base);
        if let Some(upstream) = base.strip_prefix("opencode/") {
            return is_opencode_free_id(upstream).then_some((Target::OpenCode, upstream));
        }
        if is_kilo_free_id(base) {
            return Some((Target::Kilo, base));
        }
        is_opencode_free_id(base).then_some((Target::OpenCode, base))
    }
}

fn paid_model_error(model: &str) -> ChatError {
    ChatError::new(
        Kind::BadRequest,
        format!("model `{model}` is not on the free lane (paid/EAC models are not served keyless)"),
    )
    .with_code("paid_model_auth_required")
    .with_status(400)
}

fn model_not_found_error(model: &str) -> ChatError {
    ChatError::new(
        Kind::BadRequest,
        format!("model `{model}` is not in the free lane catalog"),
    )
    .with_code("model_not_found")
    .with_status(404)
}

impl super::provider::Inner {
    fn resolve_target<'a>(
        &self,
        model: &'a str,
    ) -> Result<(Target, &'a str, Option<&'a str>), ChatError> {
        let (trimmed, effort) = split_effort_suffix(model);
        if trimmed.is_empty() {
            return Err(ChatError::new(Kind::BadRequest, "model id is required")
                .with_code("model_required")
                .with_status(400));
        }
        if self.is_cached_kilo(trimmed) {
            return Ok((Target::Kilo, trimmed, effort));
        }
        let base = trimmed
            .strip_prefix("free/")
            .or_else(|| trimmed.strip_prefix("ofm/"))
            .unwrap_or(trimmed);
        if base.is_empty() {
            return Err(ChatError::new(Kind::BadRequest, "model id is required")
                .with_code("model_required")
                .with_status(400));
        }
        if self.is_cached_kilo(base) {
            return Ok((Target::Kilo, base, effort));
        }
        // The OpenCode cache/prefix decides before Kilo's `:free` suffix heuristic: a listed
        // `opencode/foo:free` is an OpenCode model even though it ends in `:free`.
        if let Some(upstream) = base.strip_prefix("opencode/") {
            return self.resolve_opencode(base, upstream, effort);
        }
        if !base.contains('/') {
            return self.resolve_bare(base, effort);
        }
        self.resolve_kilo(base, effort)
    }

    fn resolve_opencode<'a>(
        &self,
        full: &'a str,
        upstream: &'a str,
        effort: Option<&'a str>,
    ) -> Result<(Target, &'a str, Option<&'a str>), ChatError> {
        if self.is_cached_opencode(upstream) {
            return Ok((Target::OpenCode, upstream, effort));
        }
        if self.has_opencode_catalog() {
            return if self.is_known_paid_opencode(upstream) {
                Err(paid_model_error(full))
            } else {
                Err(model_not_found_error(full))
            };
        }
        if is_opencode_free_id(upstream) {
            return Ok((Target::OpenCode, upstream, effort));
        }
        Err(paid_model_error(full))
    }

    fn resolve_bare<'a>(
        &self,
        base: &'a str,
        effort: Option<&'a str>,
    ) -> Result<(Target, &'a str, Option<&'a str>), ChatError> {
        if self.is_cached_opencode(base) {
            return Ok((Target::OpenCode, base, effort));
        }
        if self.has_opencode_catalog() {
            return if self.is_known_paid_opencode(base) {
                Err(paid_model_error(base))
            } else {
                Err(model_not_found_error(base))
            };
        }
        Target::for_model(base)
            .map(|(target, id)| (target, id, effort))
            .ok_or_else(|| paid_model_error(base))
    }

    /// Namespaced ids without `:free` stay Kilo's (the stealth/contributor free rows look
    /// like `org/model`). Without a loaded catalog the id is let through to the upstream, so
    /// a persisted catalog's rows keep working after a restart where the fetch failed.
    fn resolve_kilo<'a>(
        &self,
        id: &'a str,
        effort: Option<&'a str>,
    ) -> Result<(Target, &'a str, Option<&'a str>), ChatError> {
        if !self.has_kilo_catalog() {
            return Ok((Target::Kilo, id, effort));
        }
        if self.is_known_paid_kilo(id) {
            Err(paid_model_error(id))
        } else {
            Err(model_not_found_error(id))
        }
    }

    pub(crate) async fn start_chat(
        &self,
        acc: &Account,
        mut request: ChatRequest,
    ) -> Result<EventStream, ChatError> {
        let client = self.client_for(acc)?;
        let (target, upstream_model, suffix_effort) = self.resolve_target(&request.model)?;
        let upstream_model = upstream_model.to_string();
        if request.reasoning_effort.is_none()
            && let Some(effort) = suffix_effort
        {
            request.reasoning_effort = Some(effort.to_string());
        }
        let body = self.request_body(&request, target, &upstream_model)?;

        let mut builder = client.post(match target {
            Target::OpenCode => self.cfg.opencode_chat_url.clone(),
            Target::Kilo => self.cfg.kilo_url("chat/completions"),
        });
        builder = builder
            .header("content-type", "application/json")
            .header("accept", "text/event-stream");
        builder = match target {
            Target::OpenCode => self.opencode_auth(builder, &request),
            Target::Kilo => builder
                .header("user-agent", "onebridge")
                .header("http-referer", "https://kilo.ai/")
                .header("x-title", "OneBridge"),
        };
        let upstream = builder.body(body).build().map_err(|error| {
            ChatError::new(
                Kind::BadRequest,
                format!("could not build the free lane request: {error}"),
            )
        })?;

        let pace_permit = if target == Target::OpenCode {
            Some(self.opencode_pacer.acquire().await)
        } else {
            None
        };
        let response =
            send_with_header_timeout(&client, upstream, self.cfg.http.header_timeout).await?;
        drop(pace_permit);
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let headers = response.headers().clone();
            let raw = read_limited(response, MAX_ERROR_BODY)
                .await
                .unwrap_or_default();
            return Err(match target {
                Target::OpenCode => error::map_upstream(status, &headers, &raw),
                Target::Kilo => error::map_kilo(status, &headers, &raw),
            });
        }
        Ok(stream::events_from_response(
            response,
            request.model,
            self.cfg.http.idle_timeout,
        ))
    }

    fn request_body(
        &self,
        request: &ChatRequest,
        target: Target,
        upstream_model: &str,
    ) -> Result<Vec<u8>, ChatError> {
        let mut body = serde_json::to_value(request).map_err(|error| {
            ChatError::new(
                Kind::BadRequest,
                format!("request could not be encoded: {error}"),
            )
        })?;
        let Some(body) = body.as_object_mut() else {
            return Err(ChatError::new(
                Kind::BadRequest,
                "request must encode as a JSON object",
            ));
        };
        body.insert(
            "model".to_string(),
            Value::String(upstream_model.to_string()),
        );
        body.insert("stream".to_string(), Value::Bool(true));
        body.entry("stream_options")
            .or_insert_with(|| serde_json::json!({ "include_usage": true }));
        if target == Target::OpenCode {
            body.insert(
                "tools".to_string(),
                Value::Array(ensure_required_tools(request.tools.as_deref())),
            );
            // v2 refuses `tool_choice: "none"` outright.
            if body.get("tool_choice") == Some(&Value::String("none".to_string())) {
                body.remove("tool_choice");
            }
        }
        serde_json::to_vec(body).map_err(|error| {
            ChatError::new(
                Kind::BadRequest,
                format!("request could not be encoded: {error}"),
            )
        })
    }

    fn opencode_auth(
        &self,
        builder: reqwest::RequestBuilder,
        request: &ChatRequest,
    ) -> reqwest::RequestBuilder {
        let session = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            crate::opencode::session_for(&mut sessions, request.conversation_key.as_deref())
        };
        builder
            .header("authorization", format!("Bearer {ANONYMOUS_KEY}"))
            .header("user-agent", sanitized_user_agent(&self.cfg.user_agent))
            .header("x-opencode-client", "cli")
            .header("x-opencode-session", &session)
            .header("x-opencode-session-id", &session)
            .header("x-session-affinity", &session)
            .header("x-session-id", &session)
    }
}

/// Reads at most `limit` bytes of an error body, so a hostile or broken upstream cannot
/// make the bridge allocate without bound.
pub(crate) async fn read_limited(
    response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, ChatError> {
    let read = async {
        let mut out = Vec::new();
        let mut bytes = response.bytes_stream();
        while let Some(chunk) = bytes.next().await {
            let chunk = chunk.map_err(from_reqwest_error)?;
            let room = limit.saturating_sub(out.len());
            if room == 0 {
                break;
            }
            let take = room.min(chunk.len());
            out.extend_from_slice(&chunk[..take]);
            if take < chunk.len() {
                break;
            }
        }
        Ok::<_, ChatError>(out)
    };
    match tokio::time::timeout(ERROR_BODY_TIMEOUT, read).await {
        Ok(result) => result,
        Err(_) => Err(ChatError::new(
            Kind::Upstream,
            "free lane error body did not finish within the read timeout",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_pick_the_right_pool() {
        assert_eq!(
            Target::for_model("opencode/big-pickle"),
            Some((Target::OpenCode, "big-pickle"))
        );
        assert_eq!(
            Target::for_model("iceman-free"),
            Some((Target::OpenCode, "iceman-free"))
        );
        assert_eq!(
            Target::for_model("big-pickle(high)"),
            Some((Target::OpenCode, "big-pickle"))
        );
        assert_eq!(
            Target::for_model("kilo-auto/free"),
            Some((Target::Kilo, "kilo-auto/free"))
        );
        assert_eq!(
            Target::for_model("nvidia/nemotron-3-ultra-550b-a55b:free"),
            Some((Target::Kilo, "nvidia/nemotron-3-ultra-550b-a55b:free"))
        );
        assert_eq!(Target::for_model("nvidia/nemotron-3-ultra-550b-a55b"), None);
        assert_eq!(Target::for_model("moonshotai/kimi-k3.1-pro"), None);
        assert_eq!(Target::for_model("opencode/claude-opus-4-6"), None);
    }
}
