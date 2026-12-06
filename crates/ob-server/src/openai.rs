//! The OpenAI-compatible surface (PRD §6, §5.8): `/v1/*` and `/p/<provider>/v1/*`.
//!
//! Authentication and failures before the router's commit point happen here as a JSON error;
//! after that, a stream is written chunk by chunk. Non-stream clients get the collected answer.

use std::{
    collections::VecDeque,
    convert::Infallible,
    pin::Pin,
    task::{Context, Poll},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
};
use futures::{Stream, StreamExt};
use ob_core::{
    ChatError, ChatEvent, ChatRequest, EventSink, EventStream, FinishReason, Role, Usage,
};
use ob_router::{Entry, Target};
use ob_store::RequestLog;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Ctx, auth,
    http_error::envelope,
    surface::{ApiError, Principal, now_ms},
};

const STREAM_IDLE_PING: Duration = Duration::from_secs(10);

// --- authentication -----------------------------------------------------------------------

fn authorize(ctx: &Ctx, headers: &HeaderMap, uri: &Uri) -> Result<Principal, Response> {
    // `/v1`, `/p/*` and `/mcp` are loopback-only on the server (PRD §8): anything that came
    // through the Cloudflare tunnel is not a route here.
    if auth::has_tunnel_header(headers) {
        return Err(envelope(
            StatusCode::NOT_FOUND,
            "unknown route",
            "invalid_request_error",
            "not_found",
        ));
    }
    if uri
        .query()
        .is_some_and(|query| query.split('&').any(|pair| pair.starts_with("key=")))
    {
        return Err(envelope(
            StatusCode::UNAUTHORIZED,
            "send the API key in the Authorization header, never in the query",
            "authentication_error",
            "api_key_in_query",
        ));
    }
    let token = auth::bearer(headers).ok_or_else(|| {
        envelope(
            StatusCode::UNAUTHORIZED,
            "an API key is required",
            "authentication_error",
            "invalid_api_key",
        )
    })?;
    ctx.surface.principal(token).map_err(api_error_response)
}

fn api_error_response(error: ApiError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    envelope(status, &error.message, error_type(status), &error.code)
}

fn error_type(status: StatusCode) -> &'static str {
    match status.as_u16() {
        401 | 403 => "authentication_error",
        429 => "rate_limit_error",
        status if status >= 500 => "upstream_error",
        _ => "invalid_request_error",
    }
}

fn chat_error_response(error: &ChatError) -> Response {
    let status = if error.envelope_code() == "model_not_found" {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::from_u16(error.http_status()).unwrap_or(StatusCode::BAD_GATEWAY)
    };
    let mut response = envelope(
        status,
        &error.message,
        error_type(status),
        &error.envelope_code(),
    );
    if let Some(retry_after) = error.retry_after {
        let seconds = retry_after.as_secs().max(1).to_string();
        if let Ok(value) = HeaderValue::from_str(&seconds) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

// --- models -------------------------------------------------------------------------------

pub(crate) async fn list_models(State(ctx): State<Ctx>, headers: HeaderMap, uri: Uri) -> Response {
    if let Err(response) = authorize(&ctx, &headers, &uri) {
        return response;
    }
    models_response(ctx.surface.router().catalog(), None)
}

pub(crate) async fn provider_models(
    State(ctx): State<Ctx>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(response) = authorize(&ctx, &headers, &uri) {
        return response;
    }
    if !ctx.surface.live_providers().contains(&provider) {
        return envelope(
            StatusCode::NOT_FOUND,
            "provider is not available on this instance",
            "invalid_request_error",
            "provider_not_available",
        );
    }
    models_response(ctx.surface.router().catalog(), Some(&provider))
}

fn models_response(catalog: Vec<ob_router::CatalogEntry>, provider: Option<&str>) -> Response {
    let data: Vec<Value> = catalog
        .into_iter()
        .filter(|entry| provider.is_none_or(|id| entry.provider == id))
        .map(|entry| {
            let id = provider.map_or(entry.public_id.clone(), |_| entry.model.id.clone());
            json!({
                "id": id,
                "object": "model",
                "created": 0,
                "owned_by": entry.provider,
            })
        })
        .collect();
    Json(json!({"object": "list", "data": data})).into_response()
}

// --- chat ---------------------------------------------------------------------------------

pub(crate) async fn chat(
    State(ctx): State<Ctx>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let principal = match authorize(&ctx, &headers, &uri) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    chat_with(&ctx, Entry::V1, principal, body).await
}

pub(crate) async fn provider_chat(
    State(ctx): State<Ctx>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let principal = match authorize(&ctx, &headers, &uri) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    chat_with(&ctx, Entry::Provider(provider), principal, body).await
}

struct Incoming {
    request: ChatRequest,
    stream: bool,
    include_usage: bool,
    /// What the client typed in `model`; the response and log keep it (PRD §6).
    client_model: String,
}

async fn chat_with(ctx: &Ctx, entry: Entry, principal: Principal, body: Bytes) -> Response {
    let started = Instant::now();
    let request_id = uuid::Uuid::new_v4().to_string();
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(error) => {
            return api_error_response(ApiError::invalid(format!("invalid JSON body: {error}")));
        }
    };
    let incoming = match parse_incoming(value) {
        Ok(incoming) => incoming,
        Err(error) => {
            log_failed(
                ctx,
                &request_id,
                &principal,
                None,
                None,
                "",
                error.status,
                &error.code,
                started.elapsed(),
            );
            return api_error_response(error);
        }
    };
    let client_model = incoming.client_model.clone();
    let mut request = incoming.request;
    request.conversation_key = conversation_key(&request);
    request.allow_model_fallback = true;

    // Resolve after the alias pass; the router owns aliases now (PRD §5.6.2).
    let target = match resolve_target(ctx, &entry, &client_model) {
        Ok(target) => target,
        Err(error) => {
            log_failed(
                ctx,
                &request_id,
                &principal,
                None,
                None,
                &client_model,
                chat_error_status(&error),
                &error.envelope_code(),
                started.elapsed(),
            );
            return chat_error_response(&error);
        }
    };

    // System prompts are applied after model resolution and before the provider (PRD §5.16).
    let prompt_meta = match ctx
        .surface
        .apply_prompt(&mut request, &client_model, &target)
    {
        Ok(applied) => applied,
        Err(error) => {
            log_failed(
                ctx,
                &request_id,
                &principal,
                Some(&target.provider),
                None,
                &client_model,
                error.status,
                &error.code,
                started.elapsed(),
            );
            return api_error_response(error);
        }
    };

    let router = ctx.surface.router();
    request.extra.insert(
        crate::surface::REQUEST_ID_EXTRA.to_string(),
        json!(request_id.clone()),
    );
    let routed = match router.chat(&target, &principal.filter, request).await {
        Ok(routed) => routed,
        Err(error) => {
            log_failed(
                ctx,
                &request_id,
                &principal,
                Some(&target.provider),
                None,
                &client_model,
                chat_error_status(&error),
                &error.envelope_code(),
                started.elapsed(),
            );
            return chat_error_response(&error);
        }
    };
    let ttft_ms = started.elapsed().as_millis() as u64;
    let provider = routed.provider.clone();
    // The answer to `auto/<name>` names the model that actually served it (PRD §5.16).
    let served_model = routed.model.clone();
    let account = routed.account.clone();
    let attempts = routed.attempts;
    request_event(
        &ctx.events,
        &request_id,
        "request.commit",
        ob_core::Level::Info,
        Some(&provider),
        Some(&account.0),
        format!("committed after {attempts} attempt(s)"),
        json!({"attempts": attempts}),
    );

    let mut meta = LogMeta {
        store: ctx.store.clone(),
        events: ctx.events.clone(),
        id: request_id.clone(),
        key_id: principal.key_id.clone(),
        model: client_model.clone(),
        provider: provider.clone(),
        account: account.0.clone(),
        attempts,
        started,
        logged: false,
        prompt_id: prompt_meta.as_ref().map(|(id, _)| id.clone()),
        prompt_version: prompt_meta.as_ref().map(|(_, version)| *version),
    };

    if incoming.stream {
        let stream = ChatSse::new(
            routed.stream,
            client_model.clone(),
            incoming.include_usage,
            meta,
            ttft_ms,
        );
        let mut response = Sse::new(stream)
            .keep_alive(KeepAlive::new().interval(STREAM_IDLE_PING).text("ping"))
            .into_response();
        headers_for(&mut response, &request_id, &provider, &account.0);
        auto_model_header(&mut response, &client_model, &provider, &served_model);
        return response;
    }

    // Non-stream: collect the answer, then answer once with the regular JSON shape.
    let mut collected = crate::surface::Collected::new();
    let mut stream = routed.stream;
    let mut failure = None;
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => {
                let done = matches!(event, ChatEvent::Done(_));
                collected.push(event);
                if done {
                    break;
                }
            }
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    let latency_ms = started.elapsed().as_millis() as u64;
    if let Some(error) = failure {
        request_event(
            &ctx.events,
            &request_id,
            "request.error",
            ob_core::Level::Warn,
            Some(&provider),
            Some(&account.0),
            format!("request failed after commit: {}", error.message),
            json!({"code": error.envelope_code()}),
        );
        meta.log(
            chat_error_status(&error),
            Some(error.envelope_code()),
            Some(ttft_ms),
            latency_ms,
            collected.usage,
            collected.served_model.clone(),
        );
        return chat_error_response(&error);
    }
    request_event(
        &ctx.events,
        &request_id,
        "request.done",
        ob_core::Level::Info,
        Some(&provider),
        Some(&account.0),
        "answer complete".to_string(),
        json!({"status": 200}),
    );
    meta.log(
        200,
        None,
        Some(ttft_ms),
        latency_ms,
        collected.usage,
        collected.served_model.clone(),
    );
    let mut message = json!({
        "role": "assistant",
        "content": if collected.content.is_empty() {
            Value::Null
        } else {
            json!(collected.content)
        },
    });
    if !collected.reasoning.is_empty() {
        message["reasoning_content"] = json!(collected.reasoning);
    }
    let tool_calls = collected.tool_calls_json();
    if !tool_calls.as_array().is_some_and(Vec::is_empty) {
        message["tool_calls"] = tool_calls;
    }
    let body = json!({
        "id": completion_id(&meta.id),
        "object": "chat.completion",
        "created": unix_secs(),
        "model": client_model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": collected.finish_reason(),
            "logprobs": Value::Null,
        }],
        "usage": usage_json(collected.usage),
    });
    let mut response = Json(body).into_response();
    headers_for(&mut response, &request_id, &provider, &account.0);
    auto_model_header(&mut response, &client_model, &provider, &served_model);
    response
}

fn parse_incoming(value: Value) -> Result<Incoming, ApiError> {
    let request: ChatRequest = serde_json::from_value(value)
        .map_err(|error| ApiError::invalid(format!("invalid chat request: {error}")))?;
    if request.model.trim().is_empty() {
        return Err(ApiError::new(400, "model_required", "model is required"));
    }
    if request.messages.is_empty() {
        return Err(ApiError::new(
            400,
            "invalid_request",
            "messages must not be empty",
        ));
    }
    if let Some(n) = request.extra.get("n").and_then(Value::as_u64)
        && n != 1
    {
        return Err(ApiError::new(
            400,
            "unsupported_input",
            "n must be 1; OneBridge does not multiplex one request",
        ));
    }
    let stream = request
        .extra
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_usage = request
        .extra
        .get("stream_options")
        .and_then(|options| options.get("include_usage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let client_model = request.model.trim().to_string();
    Ok(Incoming {
        request,
        stream,
        include_usage,
        client_model,
    })
}

fn resolve_target(ctx: &Ctx, entry: &Entry, client_model: &str) -> Result<Target, ChatError> {
    ctx.surface.router().resolve(entry.clone(), client_model)
}

fn chat_error_status(error: &ChatError) -> u16 {
    if error.envelope_code() == "model_not_found" {
        404
    } else {
        error.http_status()
    }
}

fn conversation_key(request: &ChatRequest) -> Option<String> {
    if let Some(user) = request.extra.get("user").and_then(Value::as_str)
        && !user.trim().is_empty()
    {
        return Some(format!("user:{}", user.trim()));
    }
    let first = request
        .messages
        .iter()
        .find(|message| message.role == Role::User)?;
    let text = message_text(&first.content)?;
    if text.trim().is_empty() {
        return None;
    }
    let digest = Sha256::digest(text.as_bytes());
    Some(format!(
        "conv:{}",
        digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

fn message_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    out.push_str(text);
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn auto_model_header(response: &mut Response, client_model: &str, provider: &str, model: &str) {
    if !client_model.starts_with("auto/") {
        return;
    }
    if let Ok(value) = HeaderValue::from_str(&format!("{provider}/{model}")) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-onebridge-model"), value);
    }
}

fn headers_for(response: &mut Response, request_id: &str, provider: &str, account: &str) {
    if let Ok(value) = HeaderValue::from_str(request_id) {
        response.headers_mut().insert(
            header::HeaderName::from_static("x-onebridge-request-id"),
            value,
        );
    }
    if let Ok(value) = HeaderValue::from_str(provider) {
        response.headers_mut().insert(
            header::HeaderName::from_static("x-onebridge-provider"),
            value,
        );
    }
    if let Ok(value) = HeaderValue::from_str(account) {
        response.headers_mut().insert(
            header::HeaderName::from_static("x-onebridge-account-id"),
            value,
        );
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

// --- streaming ----------------------------------------------------------------------------

struct LogMeta {
    store: ob_store::Store,
    events: crate::EventBus,
    id: String,
    key_id: String,
    model: String,
    provider: String,
    account: String,
    attempts: usize,
    started: Instant,
    logged: bool,
    prompt_id: Option<String>,
    prompt_version: Option<i64>,
}

impl LogMeta {
    fn event(&self, kind: &str, level: ob_core::Level, message: String, data: Value) {
        request_event(
            &self.events,
            &self.id,
            kind,
            level,
            Some(&self.provider),
            Some(&self.account),
            message,
            data,
        );
    }

    fn log(
        &mut self,
        status: u16,
        error_code: Option<String>,
        ttft_ms: Option<u64>,
        duration_ms: u64,
        usage: Usage,
        served_model: Option<String>,
    ) {
        if self.logged {
            return;
        }
        self.logged = true;
        let row = RequestLog {
            id: self.id.clone(),
            ts_ms: now_ms(),
            key_id: Some(self.key_id.clone()),
            model: self.model.clone(),
            served_model,
            provider: Some(self.provider.clone()),
            account_id: Some(ob_core::AccountId(self.account.clone())),
            prompt_id: self.prompt_id.clone(),
            prompt_version: self.prompt_version,
            status,
            error_code,
            ttft_ms: ttft_ms.map(|value| value.min(u32::MAX as u64) as u32),
            duration_ms: duration_ms.min(u32::MAX as u64) as u32,
            tokens_in: usage.input,
            tokens_out: usage.output,
            tokens_cached: usage.cached,
            tokens_reasoning: usage.reasoning,
            failovers: self.attempts.saturating_sub(1).min(255) as u8,
        };
        // The dashboard's live tail (`request.logged`) gets the contract row. Names stay
        // unknown here; the store join fills them in the list route.
        let payload =
            crate::surface::request_row_json(&row, &Default::default(), &Default::default());
        self.events.publish(ob_core::Event {
            ts_ms: row.ts_ms,
            level: ob_core::Level::Info,
            kind: "request.logged".to_string(),
            provider: row.provider.clone(),
            account_id: row.account_id.clone(),
            request_id: Some(row.id.clone()),
            message: format!("request {} logged", row.id),
            data: payload,
        });
        let _ = self.store.log_request(row);
    }
}

struct ChatSse {
    inner: EventStream,
    queue: VecDeque<Result<SseEvent, Infallible>>,
    include_usage: bool,
    meta: LogMeta,
    id: String,
    model: String,
    created: i64,
    ttft_ms: u64,
    usage: Usage,
    served_model: Option<String>,
    finish_reason: FinishReason,
    done: bool,
    sent_role: bool,
}

impl ChatSse {
    fn new(
        inner: EventStream,
        model: String,
        include_usage: bool,
        meta: LogMeta,
        ttft_ms: u64,
    ) -> Self {
        let mut sse = Self {
            inner,
            queue: VecDeque::new(),
            include_usage,
            meta,
            id: completion_id(&uuid::Uuid::new_v4().to_string()),
            model,
            created: unix_secs(),
            ttft_ms,
            usage: Usage::default(),
            served_model: None,
            finish_reason: FinishReason::Stop,
            done: false,
            sent_role: false,
        };
        sse.push_role();
        sse
    }

    fn push_role(&mut self) {
        if self.sent_role {
            return;
        }
        self.sent_role = true;
        self.push_delta(json!({"role": "assistant", "content": ""}), None);
    }

    fn push_delta(&mut self, delta: Value, finish_reason: Option<&str>) {
        let chunk = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{
                "index": 0,
                "delta": delta,
                "finish_reason": finish_reason,
                "logprobs": Value::Null,
            }],
        });
        self.push_data(&chunk.to_string());
    }

    fn push_usage(&mut self) {
        let chunk = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [],
            "usage": usage_json(self.usage),
        });
        self.push_data(&chunk.to_string());
    }

    fn push_data(&mut self, data: &str) {
        self.queue.push_back(Ok(SseEvent::default().data(data)));
    }

    fn push_done(&mut self) {
        self.queue.push_back(Ok(SseEvent::default().data("[DONE]")));
    }

    fn finish_success(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        self.queue.clear();
        self.push_delta(json!({}), Some(finish_name(self.finish_reason)));
        if self.include_usage {
            self.push_usage();
        }
        self.push_done();
        self.meta.event(
            "request.done",
            ob_core::Level::Info,
            "stream finished".to_string(),
            json!({"status": 200}),
        );
        self.meta.log(
            200,
            None,
            Some(self.ttft_ms),
            self.meta.started.elapsed().as_millis() as u64,
            self.usage,
            self.served_model.clone(),
        );
    }

    fn finish_error(&mut self, error: &ChatError) {
        if self.done {
            return;
        }
        self.done = true;
        self.queue.clear();
        let body = json!({
            "error": {
                "message": error.message,
                "type": "upstream_error",
                "code": error.envelope_code(),
            }
        });
        self.push_data(&body.to_string());
        self.push_done();
        self.meta.event(
            "request.error",
            ob_core::Level::Warn,
            format!("stream failed: {}", error.message),
            json!({"code": error.envelope_code()}),
        );
        self.meta.log(
            chat_error_status(error),
            Some(error.envelope_code()),
            Some(self.ttft_ms),
            self.meta.started.elapsed().as_millis() as u64,
            self.usage,
            self.served_model.clone(),
        );
    }

    fn finish_aborted(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        self.meta.event(
            "request.error",
            ob_core::Level::Warn,
            "client disconnected".to_string(),
            json!({"code": "client_disconnected"}),
        );
        self.meta.log(
            499,
            Some("client_disconnected".to_string()),
            Some(self.ttft_ms),
            self.meta.started.elapsed().as_millis() as u64,
            self.usage,
            self.served_model.clone(),
        );
    }
}

impl Stream for ChatSse {
    type Item = Result<SseEvent, Infallible>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(item) = this.queue.pop_front() {
                return Poll::Ready(Some(item));
            }
            if this.done {
                return Poll::Ready(None);
            }
            match this.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(event))) => match event {
                    ChatEvent::Start { served_model } => {
                        this.served_model = Some(served_model);
                    }
                    ChatEvent::Reasoning(text) => {
                        this.push_delta(json!({"reasoning_content": text}), None);
                    }
                    ChatEvent::Delta(text) => {
                        this.push_delta(json!({"content": text}), None);
                    }
                    ChatEvent::ToolCall {
                        index,
                        id,
                        name,
                        arguments,
                    } => {
                        let mut call = json!({
                            "index": index,
                            "type": "function",
                            "function": {"arguments": arguments},
                        });
                        if let Some(id) = id {
                            call["id"] = json!(id);
                        }
                        if let Some(name) = name {
                            call["function"]["name"] = json!(name);
                        }
                        this.push_delta(json!({"tool_calls": [call]}), None);
                    }
                    ChatEvent::Usage(usage) => {
                        // OpenAI sends usage in the last chunk, after the finish chunk and
                        // only when `stream_options.include_usage` asked for it (PRD §6).
                        this.usage = usage;
                    }
                    ChatEvent::Done(reason) => {
                        this.finish_reason = reason;
                        this.finish_success();
                    }
                },
                Poll::Ready(Some(Err(error))) => this.finish_error(&error),
                Poll::Ready(None) => {
                    this.done = true;
                    this.push_done();
                    this.meta.event(
                        "request.done",
                        ob_core::Level::Info,
                        "upstream stream ended".to_string(),
                        json!({"status": 200}),
                    );
                    this.meta.log(
                        200,
                        None,
                        Some(this.ttft_ms),
                        this.meta.started.elapsed().as_millis() as u64,
                        this.usage,
                        this.served_model.clone(),
                    );
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl Drop for ChatSse {
    fn drop(&mut self) {
        self.finish_aborted();
    }
}

fn finish_name(reason: FinishReason) -> &'static str {
    match reason {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::ContentFilter => "content_filter",
    }
}

fn usage_json(usage: Usage) -> Value {
    json!({
        "prompt_tokens": usage.input,
        "completion_tokens": usage.output,
        "total_tokens": usage.input + usage.output,
        "prompt_tokens_details": {"cached_tokens": usage.cached},
        "completion_tokens_details": {"reasoning_tokens": usage.reasoning},
    })
}

fn completion_id(request_id: &str) -> String {
    format!("chatcmpl-{request_id}")
}

fn unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[expect(
    clippy::too_many_arguments,
    reason = "one call writes every metadata field of a failed request row"
)]
fn log_failed(
    ctx: &Ctx,
    request_id: &str,
    principal: &Principal,
    provider: Option<&str>,
    account: Option<&str>,
    model: &str,
    status: u16,
    error_code: &str,
    elapsed: Duration,
) {
    let _ = ctx.store.log_request(RequestLog {
        id: request_id.to_string(),
        ts_ms: now_ms(),
        key_id: Some(principal.key_id.clone()),
        model: model.to_string(),
        served_model: None,
        provider: provider.map(str::to_string),
        account_id: account.map(|id| ob_core::AccountId(id.to_string())),
        prompt_id: None,
        prompt_version: None,
        status,
        error_code: Some(error_code.to_string()),
        ttft_ms: None,
        duration_ms: elapsed.as_millis().min(u32::MAX as u128) as u32,
        tokens_in: 0,
        tokens_out: 0,
        tokens_cached: 0,
        tokens_reasoning: 0,
        failovers: 0,
    });
    request_event(
        &ctx.events,
        request_id,
        "request.error",
        ob_core::Level::Warn,
        provider,
        account,
        format!("request failed: {error_code}"),
        json!({"code": error_code, "status": status}),
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "one call names every field of a timeline event"
)]
fn request_event(
    events: &crate::EventBus,
    request_id: &str,
    kind: &str,
    level: ob_core::Level,
    provider: Option<&str>,
    account: Option<&str>,
    message: String,
    data: Value,
) {
    events.emit(ob_core::Event {
        ts_ms: now_ms(),
        level,
        kind: kind.to_string(),
        provider: provider.map(str::to_string),
        account_id: account.map(|id| ob_core::AccountId(id.to_string())),
        request_id: Some(request_id.to_string()),
        message,
        data,
    });
}
