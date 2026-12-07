//! One free lane attempt: request shaping, upstream call and event stream.

use std::time::Duration;

use futures::StreamExt;
use ob_core::{
    Account, ChatError, ChatRequest, EventStream, Kind,
    http::{from_reqwest_error, send_with_header_timeout},
};
use serde_json::Value;

use crate::{
    catalog::{is_opencode_free_id, split_effort_suffix},
    eac, error,
    opencode::{ANONYMOUS_KEY, ensure_required_tools, sanitized_user_agent},
    stream,
};

pub(crate) const MAX_ERROR_BODY: usize = 64 * 1024;
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// Which pool serves a OneBridge model id. `opencode/…` and bare OpenCode free ids
/// (`iceman-free`, `big-pickle`, …) route to OpenCode; EAC / sealed models (`moonshotai/…`,
/// `deepseek-ai/…`, `z-ai/…`, `amd/…`, dynamic EAC catalog) route to EAC; Kilo free ids
/// (`kilo-auto/free`, `org/model:free`, …) route to Kilo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    OpenCode,
    Kilo,
    Eac,
}

impl Target {
    pub(crate) fn for_model(model: &str) -> (Self, &str) {
        let (base, _) = split_effort_suffix(model);
        if let Some(upstream) = base.strip_prefix("opencode/") {
            return (Target::OpenCode, upstream);
        }
        if is_opencode_free_id(base) {
            return (Target::OpenCode, base);
        }
        if eac::is_known_eac_model(base) {
            return (Target::Eac, base);
        }
        (Target::Kilo, base)
    }
}

impl super::provider::Inner {
    fn resolve_target<'a>(&self, model: &'a str) -> (Target, &'a str, Option<&'a str>) {
        let (base, effort) = split_effort_suffix(model);
        if self.is_cached_eac(base) {
            return (Target::Eac, base, effort);
        }
        if let Some(upstream) = base.strip_prefix("opencode/") {
            return (Target::OpenCode, upstream, effort);
        }
        if self.is_cached_kilo(base) {
            return (Target::Kilo, base, effort);
        }
        if !base.contains('/') && (self.is_cached_opencode(base) || is_opencode_free_id(base)) {
            return (Target::OpenCode, base, effort);
        }
        let (target, upstream) = Target::for_model(base);
        (target, upstream, effort)
    }

    pub(crate) async fn start_chat(
        &self,
        acc: &Account,
        mut request: ChatRequest,
    ) -> Result<EventStream, ChatError> {
        let (target, upstream_model, suffix_effort) = self.resolve_target(&request.model);
        let upstream_model = upstream_model.to_string();
        if request.reasoning_effort.is_none()
            && let Some(effort) = suffix_effort
        {
            request.reasoning_effort = Some(effort.to_string());
        }

        let (client, upstream) = if target == Target::Eac {
            let Some(cred) = self.cfg.eac.as_ref() else {
                return Err(ChatError::new(
                    Kind::Upstream,
                    "EAC model lane is not configured on this instance",
                )
                .with_code("lane_locked"));
            };
            let client = self.eac_client_for_proxy(acc.proxy_url.as_deref())?;
            let body = self.request_body(&request, target, &upstream_model)?;
            let url = format!("{}/chat/completions", cred.base());
            let user_token = self.eac_user_token_for(acc);
            let builder = eac::apply_eac_headers(
                client.post(&url),
                cred,
                "POST",
                &url,
                &body,
                user_token.as_deref(),
            );
            let req = builder.body(body).build().map_err(|error| {
                ChatError::new(
                    Kind::BadRequest,
                    format!("could not build the EAC request: {error}"),
                )
            })?;
            (client, req)
        } else {
            let client = self.client_for(acc)?;
            let body = self.request_body(&request, target, &upstream_model)?;
            let mut builder = client.post(match target {
                Target::OpenCode => self.cfg.opencode_chat_url.clone(),
                Target::Kilo => self.cfg.kilo_url("chat/completions"),
                Target::Eac => unreachable!(),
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
                Target::Eac => unreachable!(),
            };
            let req = builder.body(body).build().map_err(|error| {
                ChatError::new(
                    Kind::BadRequest,
                    format!("could not build the free lane request: {error}"),
                )
            })?;
            (client, req)
        };

        let response =
            send_with_header_timeout(&client, upstream, self.cfg.http.header_timeout).await?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let headers = response.headers().clone();
            let raw = read_limited(response, MAX_ERROR_BODY)
                .await
                .unwrap_or_default();
            return Err(match target {
                Target::OpenCode | Target::Eac => error::map_upstream(status, &headers, &raw),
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
        } else if target == Target::Eac {
            eac::apply_eac_body_shaping(body, upstream_model, request.reasoning_effort.as_deref());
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
            (Target::OpenCode, "big-pickle")
        );
        assert_eq!(
            Target::for_model("iceman-free"),
            (Target::OpenCode, "iceman-free")
        );
        assert_eq!(
            Target::for_model("big-pickle(high)"),
            (Target::OpenCode, "big-pickle")
        );
        assert_eq!(
            Target::for_model("kilo-auto/free"),
            (Target::Kilo, "kilo-auto/free")
        );
    }
}
