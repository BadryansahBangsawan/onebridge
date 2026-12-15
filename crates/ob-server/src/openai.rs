//! The OpenAI-compatible surface (PRD §6, §5.8): `/v1/*` and `/p/<provider>/v1/*`.
//!
//! Authentication and failures before the router's commit point happen here as a JSON error;
//! after that, a stream is written chunk by chunk. Non-stream clients get the collected answer.

use std::{
    collections::VecDeque,
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    task::{Context, Poll},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json,
    body::Bytes,
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
};
use base64::Engine as _;
use futures::{Stream, StreamExt};
use ob_core::{
    ChatError, ChatEvent, ChatRequest, EventSink, EventStream, FinishReason, Role, Usage,
    provider::MediaKind,
};
use ob_router::{Entry, Target};
use ob_store::RequestLog;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Ctx, access, auth,
    http_error::envelope,
    surface::{ApiError, Principal, now_ms},
};

const STREAM_IDLE_PING: Duration = Duration::from_secs(10);

// --- authentication -----------------------------------------------------------------------

/// Admits a request that came through the Cloudflare tunnel only when `ONEBRIDGE_PUBLIC_API`
/// is on (ADR 0008); otherwise `/v1` and `/p/*` are loopback-only and a tunnel request is not a
/// route here (PRD §8). A tunnel client answers for its own address: `Cf-Connecting-IP`,
/// trusted only from a loopback peer (`cloudflared`), so a stranger guessing keys locks out
/// itself and not omp. Loopback stays unlimited, as it is for the admin API.
fn tunnel_gate(
    ctx: &Ctx,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: &HeaderMap,
) -> Result<Option<IpAddr>, Response> {
    if !auth::has_tunnel_header(headers) {
        return Ok(None);
    }
    if !ctx.config.public_api {
        return Err(envelope(
            StatusCode::NOT_FOUND,
            "unknown route",
            "invalid_request_error",
            "not_found",
        ));
    }
    let from_cloudflared = auth::peer_ip(peer).is_some_and(|ip| ip.is_loopback());
    let ip = auth::client_ip(peer, headers, from_cloudflared);
    if let Some(wait) = ctx.limiter.blocked_for(ip) {
        return Err(crate::http_error::too_many_key_failures(wait));
    }
    Ok(Some(ip))
}

/// Resolves a presented key; a rejected one counts against the tunnel client's address.
fn principal_for(ctx: &Ctx, token: &str, limited: Option<IpAddr>) -> Result<Principal, Response> {
    ctx.surface.principal(token).map_err(|error| {
        if error.status == 401
            && let Some(ip) = limited
        {
            ctx.limiter.record_failure(ip);
        }
        api_error_response(error)
    })
}

fn authorize(
    ctx: &Ctx,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<Principal, Response> {
    let limited = tunnel_gate(ctx, peer, headers)?;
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
    principal_for(ctx, token, limited)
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

pub(crate) async fn list_models(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let principal = match authorize(&ctx, peer, &headers, &uri) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    ctx.surface.refresh_stale_catalogs(None);
    models_response(ctx.surface.router().listed_catalog(), None, &principal)
}

pub(crate) async fn provider_models(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    Path(provider): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let principal = match authorize(&ctx, peer, &headers, &uri) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    if !ctx.surface.live_providers().contains(&provider) {
        return envelope(
            StatusCode::NOT_FOUND,
            "provider is not available on this instance",
            "invalid_request_error",
            "provider_not_available",
        );
    }
    ctx.surface.refresh_stale_catalogs(Some(&provider));
    models_response(
        ctx.surface.router().listed_catalog(),
        Some(&provider),
        &principal,
    )
}

fn models_response(
    catalog: Vec<ob_router::CatalogEntry>,
    provider: Option<&str>,
    principal: &Principal,
) -> Response {
    let data: Vec<Value> = catalog
        .into_iter()
        .filter(|entry| provider.is_none_or(|id| entry.provider == id))
        // A limited key lists only what it may call (spec `key-model-access.md`).
        .filter(|entry| {
            principal.allowed_models.is_empty()
                || access::allowed(&principal.allowed_models, &access::entry_candidates(entry))
        })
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

// --- media --------------------------------------------------------------------------------

pub(crate) async fn images(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    media_generation(ctx, peer, headers, uri, body, MediaKind::Image).await
}

pub(crate) async fn videos(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    media_generation(ctx, peer, headers, uri, body, MediaKind::Video).await
}

async fn media_generation(
    ctx: Ctx,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
    kind: MediaKind,
) -> Response {
    let principal = match authorize(&ctx, peer, &headers, &uri) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(error) => {
            return api_error_response(ApiError::invalid(format!("invalid JSON: {error}")));
        }
    };
    let Some(model) = value.get("model").and_then(Value::as_str) else {
        return api_error_response(ApiError::new(400, "model_required", "model is required"));
    };
    let Some(prompt) = value
        .get("prompt")
        .and_then(Value::as_str)
        .filter(|prompt| !prompt.trim().is_empty())
    else {
        return api_error_response(ApiError::invalid("prompt is required"));
    };
    if value
        .get("n")
        .and_then(Value::as_u64)
        .is_some_and(|n| n != 1)
    {
        return api_error_response(ApiError::new(
            400,
            "unsupported_input",
            "n must be 1; OneBridge does not multiplex one request",
        ));
    }
    let response_format = value
        .get("response_format")
        .and_then(Value::as_str)
        .unwrap_or("url");
    if !matches!(response_format, "url" | "b64_json") {
        return api_error_response(ApiError::new(
            400,
            "unsupported_input",
            "response_format must be url or b64_json",
        ));
    }
    let target = match resolve_target(&ctx, &Entry::V1, model) {
        Ok(target) => target,
        Err(_) if !model_permitted(&principal, &Entry::V1, model, None) => {
            return model_not_allowed(model);
        }
        Err(error) => return chat_error_response(&error),
    };
    if !model_permitted(&principal, &Entry::V1, model, Some(&target)) {
        return model_not_allowed(model);
    }
    if target.provider != "gemini" {
        return api_error_response(ApiError::new(
            400,
            "unsupported_input",
            "media generation is only available for gemini models",
        ));
    }
    let Some(provider) = ctx.surface.provider_handle(&target.provider) else {
        return api_error_response(ApiError::not_found("gemini provider is not enabled"));
    };
    let Some(maker) = provider.media() else {
        return api_error_response(ApiError::new(
            400,
            "unsupported_input",
            "this provider has no media generation",
        ));
    };
    let account = match ctx.surface.ready_account(&target.provider) {
        Ok(account) => account,
        Err(error) => return api_error_response(error),
    };
    let mut options = serde_json::Map::new();
    options.insert("model".to_string(), json!(target.model));
    for key in ["aspect_ratio", "size", "format", "duration"] {
        if let Some(value) = value.get(key).filter(|value| !value.is_null()) {
            options.insert(key.to_string(), value.clone());
        }
    }
    let outputs = match maker
        .generate(&account, kind.clone(), prompt, Value::Object(options))
        .await
    {
        Ok(outputs) => outputs,
        Err(error) => return chat_error_response(&error),
    };
    if outputs.is_empty() {
        return api_error_response(ApiError::new(
            502,
            "media_generation_failed",
            "the upstream returned no media",
        ));
    }
    let Some(store) = ctx.surface.media() else {
        return api_error_response(ApiError::new(
            503,
            "media_unavailable",
            "this server has no media store",
        ));
    };
    let kind_label = match kind {
        MediaKind::Image => "image",
        MediaKind::Video => "video",
    };
    let mut data = Vec::with_capacity(outputs.len());
    for output in outputs {
        let id = match store.save(kind_label, &output.mime, &output.bytes) {
            Ok(id) => id,
            Err(error) => {
                return api_error_response(ApiError::new(
                    507,
                    "media_store_full",
                    error.to_string(),
                ));
            }
        };
        let mut item = json!({
            "revised_prompt": prompt,
            "mime_type": output.mime,
        });
        if response_format == "b64_json" {
            item["b64_json"] =
                json!(base64::engine::general_purpose::STANDARD.encode(output.bytes.as_ref()));
        } else {
            item["url"] = json!(format!("/v1/media/{id}"));
        }
        data.push(item);
    }
    Json(json!({"created": unix_secs(), "data": data})).into_response()
}

pub(crate) async fn media(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    Path(id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(response) = media_access(&ctx, peer, &headers, &uri, &id) {
        return response;
    }
    let Some(store) = ctx.surface.media() else {
        return envelope(
            StatusCode::NOT_FOUND,
            "media is not configured on this server",
            "invalid_request_error",
            "not_found",
        );
    };
    let blob = match store.load(&id) {
        Ok(Some(blob)) => blob,
        Ok(None) => {
            return envelope(
                StatusCode::NOT_FOUND,
                "media not found or expired",
                "invalid_request_error",
                "not_found",
            );
        }
        Err(error) => {
            return envelope(
                StatusCode::INTERNAL_SERVER_ERROR,
                &error.to_string(),
                "server_error",
                "internal_error",
            );
        }
    };
    let mut response = Response::new(axum::body::Body::from(blob.bytes));
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&blob.mime) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// An API key, an admin session cookie or a signed URL. The tunnel is never a route, and a
/// query-string key is refused exactly like `/v1` (PRD §6, §8).
fn media_access(
    ctx: &Ctx,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: &HeaderMap,
    uri: &Uri,
    id: &str,
) -> Result<(), Response> {
    let limited = tunnel_gate(ctx, peer, headers)?;
    let query = uri.query().unwrap_or("");
    if query.split('&').any(|pair| pair.starts_with("key=")) {
        return Err(envelope(
            StatusCode::UNAUTHORIZED,
            "send the API key in the Authorization header, never in the query",
            "authentication_error",
            "api_key_in_query",
        ));
    }
    if let Some(token) = auth::bearer(headers) {
        return principal_for(ctx, token, limited).map(|_| ());
    }
    if let Some(session) = auth::session_id(headers)
        && ctx.sessions.valid(session)
    {
        return Ok(());
    }
    let exp = query_param(query, "exp").and_then(|value| value.parse::<i64>().ok());
    let sig = query_param(query, "sig");
    let (Some(exp), Some(sig)) = (exp, sig) else {
        return Err(envelope(
            StatusCode::UNAUTHORIZED,
            "a media URL needs an API key, an admin session or a signature",
            "authentication_error",
            "invalid_api_key",
        ));
    };
    let Some(store) = ctx.surface.media() else {
        return Err(envelope(
            StatusCode::NOT_FOUND,
            "media is not configured on this server",
            "invalid_request_error",
            "not_found",
        ));
    };
    if store.signature_valid(id, exp, &sig) {
        Ok(())
    } else {
        Err(envelope(
            StatusCode::UNAUTHORIZED,
            "the media signature is missing, expired or wrong",
            "authentication_error",
            "invalid_signature",
        ))
    }
}

fn query_param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name && !value.is_empty()).then(|| value.to_string())
    })
}

// --- responses ----------------------------------------------------------------------------

/// OpenAI's Responses API. Gemini exposes no native responder yet, so the request is adapted
/// to the internal Chat shape and answered through the same router, failover and request log
/// as `/v1/chat/completions` (PRD §6).
pub(crate) async fn responses(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let principal = match authorize(&ctx, peer, &headers, &uri) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let started = Instant::now();
    let request_id = uuid::Uuid::new_v4().to_string();
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(error) => {
            return api_error_response(ApiError::invalid(format!("invalid JSON body: {error}")));
        }
    };
    let incoming = match parse_responses(value) {
        Ok(incoming) => incoming,
        Err(error) => {
            log_failed(
                &ctx,
                &request_id,
                &principal,
                None,
                None,
                "",
                error.status,
                &error.code,
                started.elapsed(),
                0,
            );
            return api_error_response(error);
        }
    };
    let client_model = incoming.client_model.clone();
    let mut request = incoming.request;
    request.conversation_key = conversation_key(&request, &principal.key_id);
    request.allow_model_fallback = true;
    let target = match resolve_permitted(
        &ctx,
        &request_id,
        &principal,
        &Entry::V1,
        &client_model,
        started,
    ) {
        Ok(target) => target,
        Err(response) => return response,
    };
    request.extra.insert(
        crate::surface::REQUEST_ID_EXTRA.to_string(),
        json!(request_id.clone()),
    );
    let mut attempts_seen = ctx.events.subscribe();
    let routed = match ctx
        .surface
        .router()
        .chat(&target, &principal.filter, request)
        .await
    {
        Ok(routed) => routed,
        Err(error) => {
            log_failed(
                &ctx,
                &request_id,
                &principal,
                Some(&target.provider),
                None,
                &client_model,
                chat_error_status(&error),
                &error.envelope_code(),
                started.elapsed(),
                failed_attempts(&mut attempts_seen, &request_id),
            );
            return chat_error_response(&error);
        }
    };
    let ttft_ms = started.elapsed().as_millis() as u64;
    let provider = routed.provider.clone();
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
        prompt_id: routed.prompt.as_ref().map(|(id, _)| id.clone()),
        prompt_version: routed.prompt.as_ref().map(|(_, version)| *version),
        served_model: None,
        routed_model: Some(routed.model.clone()),
    };
    if incoming.stream {
        let stream = ResponseSse::new(routed.stream, client_model, meta, ttft_ms);
        let mut response = Sse::new(stream)
            .keep_alive(KeepAlive::new().interval(STREAM_IDLE_PING).text("ping"))
            .into_response();
        headers_for(&mut response, &request_id, &provider, &account.0);
        return response;
    }
    let response_id = response_id();
    let created = unix_secs();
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
    let body = response_object(
        &response_id,
        created,
        &client_model,
        "completed",
        output_items(&collected.content, collected.tool_calls_json()),
        Some(collected.usage),
    );
    let mut response = Json(body).into_response();
    headers_for(&mut response, &request_id, &provider, &account.0);
    response
}

struct ResponsesIncoming {
    request: ChatRequest,
    stream: bool,
    client_model: String,
}

fn parse_responses(value: Value) -> Result<ResponsesIncoming, ApiError> {
    if value
        .get("previous_response_id")
        .is_some_and(|id| !id.is_null())
    {
        return Err(ApiError::new(
            400,
            "unsupported_input",
            "previous_response_id is not supported; send the full input",
        ));
    }
    let model = value
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .ok_or_else(|| ApiError::new(400, "model_required", "model is required"))?;
    let input = value.get("input").cloned().unwrap_or(Value::Null);
    let mut messages = Vec::new();
    if let Some(instructions) = value
        .get("instructions")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
    {
        messages.push(ob_core::Message {
            role: Role::System,
            content: json!(instructions),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        });
    }
    messages.extend(responses_messages(&input)?);
    if messages.iter().all(|message| message.role == Role::System) {
        return Err(ApiError::invalid("input must contain at least one message"));
    }
    let tools = responses_tools(value.get("tools"))?;
    let tool_choice = responses_tool_choice(value.get("tool_choice"))?;
    let max_tokens = value
        .get("max_output_tokens")
        .and_then(Value::as_u64)
        .map(|tokens| tokens.min(u32::MAX as u64) as u32);
    let temperature = value.get("temperature").and_then(Value::as_f64);
    let top_p = value.get("top_p").and_then(Value::as_f64);
    let stream = value
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut extra = serde_json::Map::new();
    if let Some(user) = value.get("user").filter(|user| !user.is_null()) {
        extra.insert("user".to_string(), user.clone());
    }
    let client_model = model.to_string();
    Ok(ResponsesIncoming {
        request: ChatRequest {
            model: client_model.clone(),
            messages,
            tools,
            tool_choice,
            max_tokens,
            temperature,
            top_p,
            stop: None,
            response_format: None,
            reasoning_effort: value
                .get("reasoning")
                .and_then(|reasoning| reasoning.get("effort"))
                .and_then(Value::as_str)
                .map(str::to_string),
            extra,
            allow_model_fallback: true,
            conversation_key: None,
        },
        stream,
        client_model,
    })
}

fn responses_messages(input: &Value) -> Result<Vec<ob_core::Message>, ApiError> {
    match input {
        Value::String(text) => Ok(vec![message(Role::User, json!(text))]),
        Value::Array(items) => {
            let mut messages = Vec::new();
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("function_call") => {
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .ok_or_else(|| ApiError::invalid("function_call needs a call_id"))?;
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .ok_or_else(|| ApiError::invalid("function_call needs a name"))?;
                        let arguments = item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("{}");
                        messages.push(ob_core::Message {
                            role: Role::Assistant,
                            content: Value::Null,
                            name: None,
                            tool_calls: Some(vec![json!({
                                "id": call_id,
                                "type": "function",
                                "function": {"name": name, "arguments": arguments},
                            })]),
                            tool_call_id: None,
                            reasoning_content: None,
                        });
                    }
                    Some("function_call_output") => {
                        let call_id =
                            item.get("call_id").and_then(Value::as_str).ok_or_else(|| {
                                ApiError::invalid("function_call_output needs a call_id")
                            })?;
                        messages.push(ob_core::Message {
                            role: Role::Tool,
                            content: json!(content_text(
                                item.get("output").unwrap_or(&Value::Null)
                            )),
                            name: None,
                            tool_calls: None,
                            tool_call_id: Some(call_id.to_string()),
                            reasoning_content: None,
                        });
                    }
                    Some("reasoning") => {}
                    _ => {
                        let role = match item.get("role").and_then(Value::as_str) {
                            Some("assistant") => Role::Assistant,
                            Some("system") => Role::System,
                            Some("developer") => Role::Developer,
                            Some("tool") => Role::Tool,
                            _ => Role::User,
                        };
                        let content =
                            responses_content(item.get("content").unwrap_or(&Value::Null));
                        let mut message = message(role, content);
                        if let Some(call_id) = item.get("call_id").and_then(Value::as_str) {
                            message.tool_call_id = Some(call_id.to_string());
                        }
                        messages.push(message);
                    }
                }
            }
            Ok(messages)
        }
        Value::Null => Ok(Vec::new()),
        _ => Err(ApiError::invalid(
            "input must be a string or an array of items",
        )),
    }
}

fn message(role: Role, content: Value) -> ob_core::Message {
    ob_core::Message {
        role,
        content,
        name: None,
        tool_calls: None,
        tool_call_id: None,
        reasoning_content: None,
    }
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Responses content parts are adapted to the Chat content kinds the providers already read.
fn responses_content(content: &Value) -> Value {
    match content {
        Value::String(text) => json!(text),
        Value::Array(parts) => {
            let mut out = Vec::new();
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("input_image") => {
                        if let Some(url) = part.get("image_url").and_then(Value::as_str) {
                            out.push(json!({"type": "image_url", "image_url": {"url": url}}));
                        }
                    }
                    _ => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            out.push(json!({"type": "text", "text": text}));
                        }
                    }
                }
            }
            Value::Array(out)
        }
        other => other.clone(),
    }
}

fn responses_tools(tools: Option<&Value>) -> Result<Option<Vec<Value>>, ApiError> {
    let Some(tools) = tools.filter(|tools| !tools.is_null()) else {
        return Ok(None);
    };
    let Some(tools) = tools.as_array() else {
        return Err(ApiError::invalid("tools must be an array"));
    };
    let mut out = Vec::with_capacity(tools.len());
    for tool in tools {
        if tool.get("function").is_some() {
            out.push(tool.clone());
            continue;
        }
        if tool.get("type").and_then(Value::as_str) != Some("function") {
            return Err(ApiError::new(
                400,
                "unsupported_input",
                "only function tools are supported",
            ));
        }
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            return Err(ApiError::invalid("a function tool needs a name"));
        };
        let mut function = json!({"name": name});
        if let Some(description) = tool.get("description") {
            function["description"] = description.clone();
        }
        if let Some(parameters) = tool.get("parameters") {
            function["parameters"] = parameters.clone();
        }
        out.push(json!({"type": "function", "function": function}));
    }
    Ok(Some(out))
}

fn responses_tool_choice(choice: Option<&Value>) -> Result<Option<Value>, ApiError> {
    let Some(choice) = choice.filter(|choice| !choice.is_null()) else {
        return Ok(None);
    };
    Ok(Some(match choice {
        Value::String(kind) => json!(kind),
        Value::Object(map) => {
            if let Some(function) = map.get("function") {
                json!({"type": "function", "function": function})
            } else if map.get("type").and_then(Value::as_str) == Some("function") {
                let name = map
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ApiError::invalid("a function tool_choice needs a name"))?;
                json!({"type": "function", "function": {"name": name}})
            } else {
                return Err(ApiError::new(
                    400,
                    "unsupported_input",
                    "tool_choice must be auto, none, required or a function",
                ));
            }
        }
        _ => {
            return Err(ApiError::new(
                400,
                "unsupported_input",
                "tool_choice must be auto, none, required or a function",
            ));
        }
    }))
}

fn response_id() -> String {
    format!("resp_{}", uuid::Uuid::new_v4().simple())
}

fn output_items(content: &str, tool_calls: Value) -> Vec<Value> {
    let calls: Vec<&Value> = tool_calls
        .as_array()
        .map(|calls| calls.iter().collect())
        .unwrap_or_default();
    let mut output = Vec::new();
    if !content.is_empty() || calls.is_empty() {
        output.push(json!({
            "id": format!("msg_{}", uuid::Uuid::new_v4().simple()),
            "type": "message",
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": content, "annotations": []}],
        }));
    }
    for call in calls {
        let call_id = call.get("id").and_then(Value::as_str).unwrap_or("");
        output.push(function_call_item(
            call_id,
            call["function"]["name"].as_str().unwrap_or(""),
            call["function"]["arguments"].as_str().unwrap_or(""),
        ));
    }
    output
}

fn function_call_item(call_id: &str, name: &str, arguments: &str) -> Value {
    json!({
        "id": format!("fc_{}", uuid::Uuid::new_v4().simple()),
        "type": "function_call",
        "status": "completed",
        "call_id": call_id,
        "name": name,
        "arguments": arguments,
    })
}

fn usage_json_responses(usage: Usage) -> Value {
    json!({
        "input_tokens": usage.input,
        "output_tokens": usage.output,
        "total_tokens": usage.input + usage.output,
        "input_tokens_details": {"cached_tokens": usage.cached},
        "output_tokens_details": {"reasoning_tokens": usage.reasoning},
    })
}

fn response_object(
    id: &str,
    created: i64,
    model: &str,
    status: &str,
    output: Vec<Value>,
    usage: Option<Usage>,
) -> Value {
    let mut body = json!({
        "id": id,
        "object": "response",
        "created_at": created,
        "status": status,
        "model": model,
        "output": output,
        "parallel_tool_calls": true,
        "tool_choice": "auto",
        "tools": [],
    });
    if let Some(usage) = usage {
        body["usage"] = usage_json_responses(usage);
    }
    body
}

/// SSE carrying the Responses event names. The inner stream is the same one
/// `/v1/chat/completions` reads, so a stream error is a `response.failed` object.
struct ResponseSse {
    inner: EventStream,
    queue: VecDeque<Result<SseEvent, Infallible>>,
    meta: LogMeta,
    id: String,
    item_id: String,
    model: String,
    created: i64,
    ttft_ms: u64,
    usage: Usage,
    content: String,
    /// Chat-shaped tool calls accumulated by index; the item id is stable per index.
    tool_calls: Vec<Value>,
    tool_events: Vec<bool>,
    sequence: u64,
    done: bool,
    failed: bool,
}

impl ResponseSse {
    fn new(inner: EventStream, model: String, meta: LogMeta, ttft_ms: u64) -> Self {
        let mut sse = Self {
            inner,
            queue: VecDeque::new(),
            meta,
            id: response_id(),
            item_id: format!("msg_{}", uuid::Uuid::new_v4().simple()),
            model,
            created: unix_secs(),
            ttft_ms,
            usage: Usage::default(),
            content: String::new(),
            tool_calls: Vec::new(),
            tool_events: Vec::new(),
            sequence: 0,
            done: false,
            failed: false,
        };
        sse.created_event();
        sse
    }

    fn push(&mut self, event: &str, mut data: Value) {
        data["sequence_number"] = json!(self.sequence);
        self.sequence += 1;
        self.queue
            .push_back(Ok(SseEvent::default().event(event).data(data.to_string())));
    }

    fn created_event(&mut self) {
        let body = response_object(
            &self.id,
            self.created,
            &self.model,
            "in_progress",
            vec![],
            None,
        );
        self.push(
            "response.created",
            json!({"type": "response.created", "response": body}),
        );
    }

    fn completed_event(&mut self) {
        let calls = Value::Array(
            self.tool_calls
                .iter()
                .filter_map(|call| {
                    let id = call.get("id").and_then(Value::as_str)?;
                    Some(json!({"id": id, "function": call["function"].clone()}))
                })
                .collect(),
        );
        let output = output_items(&self.content, calls);
        let body = response_object(
            &self.id,
            self.created,
            &self.model,
            "completed",
            output,
            Some(self.usage),
        );
        self.push(
            "response.completed",
            json!({"type": "response.completed", "response": body}),
        );
    }

    fn failed_event(&mut self, code: &str, message: &str) {
        let body = response_object(
            &self.id,
            self.created,
            &self.model,
            "failed",
            vec![],
            Some(self.usage),
        );
        self.push(
            "response.failed",
            json!({
                "type": "response.failed",
                "response": body,
                "error": {"code": code, "message": message},
            }),
        );
    }

    fn finish_log(&mut self, status: u16, error: Option<String>) {
        let duration = self.meta.started.elapsed().as_millis() as u64;
        let served = self.meta.served_model.clone();
        self.meta.log(
            status,
            error,
            Some(self.ttft_ms),
            duration,
            self.usage,
            served,
        );
    }
}

impl Stream for ResponseSse {
    type Item = Result<SseEvent, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                return Poll::Ready(Some(event));
            }
            if self.done {
                return Poll::Ready(None);
            }
            match self.inner.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    if !self.failed {
                        self.completed_event();
                        self.finish_log(200, None);
                    }
                    self.done = true;
                }
                Poll::Ready(Some(Err(error))) => {
                    self.failed = true;
                    self.failed_event(&error.envelope_code(), &error.message);
                    self.finish_log(chat_error_status(&error), Some(error.envelope_code()));
                    self.done = true;
                }
                Poll::Ready(Some(Ok(event))) => match event {
                    ChatEvent::Start { served_model } => {
                        self.meta.served_model = Some(served_model);
                    }
                    ChatEvent::Reasoning(_) => {}
                    ChatEvent::Delta(text) => {
                        self.content.push_str(&text);
                        let item_id = self.item_id.clone();
                        self.push(
                            "response.output_text.delta",
                            json!({
                                "type": "response.output_text.delta",
                                "item_id": item_id,
                                "output_index": 0,
                                "content_index": 0,
                                "delta": text,
                            }),
                        );
                    }
                    ChatEvent::ToolCall {
                        index,
                        id,
                        name,
                        arguments,
                    } => {
                        let index = index as usize;
                        while self.tool_calls.len() <= index {
                            self.tool_calls.push(json!({
                                "id": Value::Null,
                                "type": "function",
                                "function": {"name": "", "arguments": ""}
                            }));
                            self.tool_events.push(false);
                        }
                        let call = &mut self.tool_calls[index];
                        if let Some(id) = id {
                            call["id"] = json!(id);
                        }
                        if let Some(name) = name {
                            call["function"]["name"] = json!(name);
                        }
                        let current = call["function"]["arguments"].as_str().unwrap_or("");
                        call["function"]["arguments"] = json!(format!("{current}{arguments}"));
                        if !self.tool_events[index] {
                            self.tool_events[index] = true;
                            let call_id = self.tool_calls[index]["id"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string();
                            let function = self.tool_calls[index]["function"].clone();
                            let output_index = self.tool_calls.len();
                            self.push(
                                "response.output_item.added",
                                json!({
                                    "type": "response.output_item.added",
                                    "output_index": output_index,
                                    "item": {
                                        "id": format!("fc_{}", uuid::Uuid::new_v4().simple()),
                                        "type": "function_call",
                                        "status": "in_progress",
                                        "call_id": call_id,
                                        "name": function["name"],
                                        "arguments": "",
                                    },
                                }),
                            );
                        }
                        if !arguments.is_empty() {
                            let call_id = self.tool_calls[index]["id"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string();
                            let output_index = self.tool_calls.len();
                            self.push(
                                "response.function_call_arguments.delta",
                                json!({
                                    "type": "response.function_call_arguments.delta",
                                    "item_id": call_id,
                                    "output_index": output_index,
                                    "delta": arguments,
                                }),
                            );
                        }
                    }
                    ChatEvent::Usage(usage) => self.usage = usage,
                    ChatEvent::Done(_) => {
                        self.completed_event();
                        self.finish_log(200, None);
                        self.done = true;
                    }
                },
            }
        }
    }
}

// --- chat ---------------------------------------------------------------------------------

pub(crate) async fn chat(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let principal = match authorize(&ctx, peer, &headers, &uri) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    chat_with(&ctx, Entry::V1, principal, body).await
}

pub(crate) async fn provider_chat(
    State(ctx): State<Ctx>,
    auth::Peer(peer): auth::Peer,
    Path(provider): Path<String>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let principal = match authorize(&ctx, peer, &headers, &uri) {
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
                0,
            );
            return api_error_response(error);
        }
    };
    let parsed = started.elapsed();
    let client_model = incoming.client_model.clone();
    let mut request = incoming.request;
    request.conversation_key = conversation_key(&request, &principal.key_id);
    request.allow_model_fallback = true;

    // Resolve after the alias pass; the router owns aliases now (PRD §5.6.2).
    let target =
        match resolve_permitted(ctx, &request_id, &principal, &entry, &client_model, started) {
            Ok(target) => target,
            Err(response) => return response,
        };
    let resolved = started.elapsed();

    let router = ctx.surface.router();
    request.extra.insert(
        crate::surface::REQUEST_ID_EXTRA.to_string(),
        json!(request_id.clone()),
    );
    let mut attempts_seen = ctx.events.subscribe();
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
                failed_attempts(&mut attempts_seen, &request_id),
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
    // PRD §5.9/§10 staging: where the pre-commit time went. `select_ms` is the router's
    // account selection plus permit waits summed over every attempt (`queued_ms` is the wait
    // part), `failed_attempts_ms` the attempts that failed over, `upstream_ms` the serving
    // provider call up to the first answer. Both are already measured by the router, so
    // the hot path pays no extra clock reads beyond the two above. The serving attempt's
    // provider stages (`call_ms`, Gemini's `headers_ms`, `first_text_ms`, `released_ms`, ...)
    // share `upstream_ms`'s origin: the start of the provider call.
    let mut data = json!({
        "attempts": attempts,
        "parse_ms": parsed.as_millis() as u64,
        "resolve_ms": resolved.saturating_sub(parsed).as_millis() as u64,
        "select_ms": routed.select_ms,
        "queued_ms": routed.queued_ms,
        "failed_attempts_ms": routed.failed_attempts_ms,
        "upstream_ms": routed.upstream_ms,
        "route_ms": ttft_ms,
    });
    for (stage, ms) in &routed.stages {
        data[*stage] = json!(ms);
    }
    request_event(
        &ctx.events,
        &request_id,
        "request.commit",
        ob_core::Level::Info,
        Some(&provider),
        Some(&account.0),
        format!("committed after {attempts} attempt(s)"),
        data,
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
        prompt_id: routed.prompt.as_ref().map(|(id, _)| id.clone()),
        prompt_version: routed.prompt.as_ref().map(|(_, version)| *version),
        served_model: None,
        routed_model: Some(routed.model.clone()),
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

/// Per-key model access (spec `key-model-access.md`): whether the key may call this model.
/// Before resolution (`target` is `None`) only the typed names count, so a limited key cannot
/// probe which models exist.
fn model_permitted(
    principal: &Principal,
    entry: &Entry,
    client_model: &str,
    target: Option<&Target>,
) -> bool {
    if principal.allowed_models.is_empty() {
        return true;
    }
    let provider = match entry {
        Entry::Provider(provider) => Some(provider.as_str()),
        Entry::V1 => None,
    };
    access::allowed(
        &principal.allowed_models,
        &access::request_candidates(client_model, provider, target),
    )
}

const MODEL_NOT_ALLOWED: &str = "model_not_allowed";

fn model_not_allowed(client_model: &str) -> Response {
    envelope(
        StatusCode::FORBIDDEN,
        &format!("This API key is not allowed to use model \"{client_model}\""),
        "permission_error",
        MODEL_NOT_ALLOWED,
    )
}

/// Resolves the request's model and checks the key may call it; `Err` is the logged refusal.
fn resolve_permitted(
    ctx: &Ctx,
    request_id: &str,
    principal: &Principal,
    entry: &Entry,
    client_model: &str,
    started: Instant,
) -> Result<Target, Response> {
    let refused = || {
        log_failed(
            ctx,
            request_id,
            principal,
            None,
            None,
            client_model,
            StatusCode::FORBIDDEN.as_u16(),
            MODEL_NOT_ALLOWED,
            started.elapsed(),
            0,
        );
        model_not_allowed(client_model)
    };
    let target = match resolve_target(ctx, entry, client_model) {
        Ok(target) => target,
        Err(error) => {
            if !model_permitted(principal, entry, client_model, None) {
                return Err(refused());
            }
            log_failed(
                ctx,
                request_id,
                principal,
                None,
                None,
                client_model,
                chat_error_status(&error),
                &error.envelope_code(),
                started.elapsed(),
                0,
            );
            return Err(chat_error_response(&error));
        }
    };
    if !model_permitted(principal, entry, client_model, Some(&target)) {
        return Err(refused());
    }
    Ok(target)
}

fn chat_error_status(error: &ChatError) -> u16 {
    if error.envelope_code() == "model_not_found" {
        404
    } else {
        error.http_status()
    }
}

/// Stable identity of one conversation for router affinity: a hash of the API key id, the
/// system prompt and the first user message. The api key keeps two clients with the same
/// opening message apart; the system prompt keeps two assistants apart. Only the digest is
/// kept, never the message text.
fn conversation_key(request: &ChatRequest, key_id: &str) -> Option<String> {
    let identity = match request.extra.get("user").and_then(Value::as_str) {
        Some(user) if !user.trim().is_empty() => normalize_text(user),
        _ => {
            let first = request
                .messages
                .iter()
                .find(|message| message.role == Role::User)?;
            let text = message_text(&first.content)?;
            let text = normalize_text(&text);
            if text.is_empty() {
                return None;
            }
            text
        }
    };
    let system = request
        .messages
        .iter()
        .find(|message| matches!(message.role, Role::System | Role::Developer))
        .and_then(|message| message_text(&message.content))
        .map(|text| normalize_text(&text))
        .unwrap_or_default();
    let seed = format!("{key_id}\u{1f}{system}\u{1f}{identity}");
    let digest = Sha256::digest(seed.as_bytes());
    Some(format!(
        "conv:{}",
        digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

/// Whitespace-insensitive form of prompt text, so the same conversation rebuilt by a client
/// with different line wrapping keeps one key.
fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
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
    /// Set by the stream reader when a provider starts; `log` also accepts one for the
    /// non-stream path.
    served_model: Option<String>,
    /// The catalog model id the router chose (`Routed.model`), the key for per-model stats.
    routed_model: Option<String>,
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
            routed_model: self.routed_model.clone(),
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

/// Failed attempts behind one request: the tracking provider emits a `request.attempt` event
/// before every account try, and the router's error carries no attempt count, so a request
/// that dies before the commit point counts its own timeline. Returns what the row stores as
/// `failovers`, the same `attempts - 1` the success path takes from `Routed::attempts`.
fn failed_attempts(
    tap: &mut tokio::sync::broadcast::Receiver<ob_core::Event>,
    request_id: &str,
) -> u8 {
    let mut attempts = 0u8;
    loop {
        match tap.try_recv() {
            Ok(event) => {
                if event.kind == "request.attempt"
                    && event.request_id.as_deref() == Some(request_id)
                {
                    attempts = attempts.saturating_add(1);
                }
            }
            // A lagged receiver skipped events; the count is a best effort under load.
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }
    attempts.saturating_sub(1)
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
    failovers: u8,
) {
    let _ = ctx.store.log_request(RequestLog {
        id: request_id.to_string(),
        ts_ms: now_ms(),
        key_id: Some(principal.key_id.clone()),
        model: model.to_string(),
        served_model: None,
        routed_model: None,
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
        failovers,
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

#[cfg(test)]
mod conversation_key_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn chat(system: &str, user: &str) -> ChatRequest {
        serde_json::from_value(json!({
            "model": "m",
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": user }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn two_api_keys_with_the_same_opening_message_get_different_keys() {
        let request = chat("be helpful", "hello");
        assert_eq!(
            conversation_key(&request, "key-1"),
            conversation_key(&request, "key-1")
        );
        assert_ne!(
            conversation_key(&request, "key-1"),
            conversation_key(&request, "key-2")
        );
    }

    #[test]
    fn the_system_prompt_is_part_of_the_key() {
        let first = chat("be helpful", "hello");
        let second = chat("be terse", "hello");
        assert_ne!(
            conversation_key(&first, "key-1"),
            conversation_key(&second, "key-1")
        );
    }

    #[test]
    fn the_key_holds_no_message_text_and_ignores_line_wrapping() {
        let key = conversation_key(&chat("be helpful", "hello there"), "key-1").unwrap();
        assert!(!key.contains("hello"), "{key}");
        assert!(!key.contains("helpful"), "{key}");
        assert_eq!(
            key,
            conversation_key(&chat("be   helpful", "hello\nthere"), "key-1").unwrap()
        );
    }
}
