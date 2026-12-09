//! The `Provider` implementation for one registered OpenAI-compatible upstream.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use async_trait::async_trait;
use futures::{StreamExt, stream};
use ob_core::{
    Account, AccountId, AccountStatus, ChatError, ChatRequest, EventStream, Kind, Model, Quota,
    Secret,
    http::{self, HttpOpts},
    provider::Provider,
    sse::{self, SseEvent},
};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::{Value, json};

use crate::{
    config::{AuthKind, InstanceConfig, Mode, ModelSource},
    error,
    stream::EventBuilder,
    url,
};

/// Longest silence allowed while reading an upstream stream (PRD §5.9 default).
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

pub struct OpenaiCompatProvider {
    config: InstanceConfig,
    chat_url: String,
    models_url: String,
    /// One pooled client per effective proxy. Building per request would pay a TLS handshake
    /// on every call (PRD §5.9.1); the map is only touched off the byte path.
    clients: Mutex<HashMap<String, reqwest::Client>>,
}

impl OpenaiCompatProvider {
    /// Validates the registration and prepares a client, so an invalid egress or header is
    /// rejected before the instance is stored rather than on the first request.
    pub fn new(config: InstanceConfig) -> Result<Self, ChatError> {
        validate(&config)?;
        let provider = Self {
            chat_url: url::chat_completions(&config.base_url),
            models_url: url::models(&config.base_url),
            config,
            clients: Mutex::new(HashMap::new()),
        };
        // Fails now on an invalid proxy URL; never falls back to a direct connection.
        provider.client(None)?;
        Ok(provider)
    }

    pub fn config(&self) -> &InstanceConfig {
        &self.config
    }

    /// `passthrough` or `strict`, enforced by the router (PRD §5.6.2).
    pub fn mode(&self) -> Mode {
        self.config.mode
    }

    fn client(&self, proxy: Option<&str>) -> Result<reqwest::Client, ChatError> {
        let key = http::cache_key(proxy);
        if let Some(client) = lock(&self.clients).get(&key) {
            return Ok(client.clone());
        }
        let opts = HttpOpts {
            proxy: proxy.map(str::to_string),
            user_agent: self.config.user_agent.clone(),
            ..HttpOpts::default()
        };
        let client = http::client(&opts).map_err(http::from_reqwest_error)?;
        let mut clients = lock(&self.clients);
        http::prune_stale_clients(&mut clients);
        clients.insert(key, client.clone());
        Ok(client)
    }

    fn proxy_for(&self, acc: &Account) -> Option<String> {
        match acc.proxy_url.as_deref() {
            Some("direct") => None,
            Some(url) => Some(url.to_string()),
            None => self.config.egress.clone(),
        }
    }

    /// The instance's own sealed key wins; an account on the instance may carry it instead.
    fn key<'a>(&'a self, acc: &'a Account) -> Option<&'a str> {
        let secret = self.config.secret.as_ref().unwrap_or(&acc.secret);
        secret.expose_str().filter(|key| !key.is_empty())
    }

    fn request_headers(&self, acc: &Account, accept: &'static str) -> Result<HeaderMap, ChatError> {
        let mut headers = HeaderMap::new();
        for (name, value) in &self.config.headers {
            let value = HeaderValue::from_str(value).map_err(|_| {
                ChatError::new(
                    Kind::BadRequest,
                    format!(
                        "instance {} has an invalid header value for {name}",
                        self.config.id
                    ),
                )
            })?;
            // Both were validated at registration; a parse miss only drops the header.
            if let Ok(name) = reqwest::header::HeaderName::from_bytes(name.as_bytes()) {
                headers.insert(name, value);
            }
        }
        if let Some(key) = self.key(acc) {
            let parsed = match self.config.auth {
                AuthKind::Bearer => HeaderValue::from_str(&format!("Bearer {key}")),
                _ => HeaderValue::from_str(key),
            };
            let value = parsed.map_err(|_| {
                ChatError::new(
                    Kind::BadRequest,
                    format!(
                        "instance {} has a credential that is not a valid header",
                        self.config.id
                    ),
                )
            })?;
            match self.config.auth {
                AuthKind::Bearer => {
                    headers.insert(AUTHORIZATION, value);
                }
                AuthKind::Header => {
                    // Validated at registration, so a failed parse here cannot happen; the
                    // header is simply omitted rather than panicking on the request path.
                    if let Some(name) = self.config.auth_header.as_deref()
                        && let Ok(name) = reqwest::header::HeaderName::from_bytes(name.as_bytes())
                    {
                        headers.insert(name, value);
                    }
                }
                AuthKind::None => {}
            }
        }
        headers.insert(ACCEPT, HeaderValue::from_static(accept));
        Ok(headers)
    }

    async fn send(
        &self,
        client: &reqwest::Client,
        headers: &HeaderMap,
        body: &Value,
    ) -> Result<reqwest::Response, ChatError> {
        let request = client
            .post(&self.chat_url)
            .headers(headers.clone())
            .json(body)
            .build()
            .map_err(|error| {
                ChatError::new(
                    Kind::Upstream,
                    format!("could not build the upstream request: {error}"),
                )
            })?;
        http::send_with_header_timeout(client, request, HttpOpts::default().header_timeout).await
    }
}

#[async_trait]
impl Provider for OpenaiCompatProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn models(&self, acc: &Account) -> Result<Vec<Model>, ChatError> {
        let ModelSource::Fetch = self.config.model_source else {
            return match &self.config.model_source {
                ModelSource::Static(models) => Ok(models.clone()),
                ModelSource::Fetch => Ok(Vec::new()),
            };
        };
        let proxy = self.proxy_for(acc);
        let client = self.client(proxy.as_deref())?;
        let headers = self.request_headers(acc, "application/json")?;
        let request = client
            .get(&self.models_url)
            .headers(headers)
            .build()
            .map_err(|error| {
                ChatError::new(
                    Kind::Upstream,
                    format!("could not build the catalog request: {error}"),
                )
            })?;
        let response =
            http::send_with_header_timeout(&client, request, HttpOpts::default().header_timeout)
                .await?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let retry_after = retry_after(response.headers());
            let body = response.bytes().await.map_err(http::from_reqwest_error)?;
            return Err(error::from_response(status, retry_after, &body));
        }
        let body = response.bytes().await.map_err(http::from_reqwest_error)?;
        parse_models(&body)
    }

    async fn chat(&self, acc: &Account, request: ChatRequest) -> Result<EventStream, ChatError> {
        let proxy = self.proxy_for(acc);
        let client = self.client(proxy.as_deref())?;
        let headers = self.request_headers(acc, "text/event-stream")?;
        let mut body = chat_body(&request)?;
        let mut response = self.send(&client, &headers, &body).await?;

        // Some OpenAI-compatible servers reject `stream_options` outright. The field only
        // buys usage numbers, so drop it once and retry rather than fail the request.
        if response.status() == 400 && body.get("stream_options").is_some() {
            let retry = retry_after(response.headers());
            let bytes = response.bytes().await.map_err(http::from_reqwest_error)?;
            if String::from_utf8_lossy(&bytes)
                .to_ascii_lowercase()
                .contains("stream_options")
            {
                if let Some(object) = body.as_object_mut() {
                    object.remove("stream_options");
                }
                response = self.send(&client, &headers, &body).await?;
            } else {
                return Err(error::from_response(400, retry, &bytes));
            }
        }

        if !response.status().is_success() {
            let status = response.status().as_u16();
            let retry = retry_after(response.headers());
            let bytes = response.bytes().await.map_err(http::from_reqwest_error)?;
            return Err(error::from_response(status, retry, &bytes));
        }

        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if content_type.contains("application/json") {
            let bytes = response.bytes().await.map_err(http::from_reqwest_error)?;
            let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
                ChatError::new(
                    Kind::Upstream,
                    format!("upstream sent a malformed completion body: {error}"),
                )
            })?;
            let mut builder = EventBuilder::new(request.model);
            builder.push_completion(&value);
            let mut events = Vec::new();
            while let Some(event) = builder.take() {
                events.push(event);
            }
            return Ok(Box::pin(stream::iter(events)));
        }

        let sse = sse::from_bytes(http::with_idle_timeout(
            response.bytes_stream(),
            IDLE_TIMEOUT,
        ));
        let sse = Box::pin(sse);
        let builder = EventBuilder::new(request.model);
        Ok(Box::pin(stream::unfold(
            (sse, builder),
            |(mut sse, mut builder)| async move {
                loop {
                    if let Some(event) = builder.take() {
                        return Some((event, (sse, builder)));
                    }
                    if builder.is_done() {
                        return None;
                    }
                    match sse.next().await {
                        Some(Ok(SseEvent::Data(data))) => builder.push_data(&data),
                        Some(Ok(SseEvent::Done)) => builder.finish_stream(),
                        Some(Err(error)) => builder.fail(error),
                        None => builder.finish_stream(),
                    }
                }
            },
        )))
    }

    async fn quota(&self, _acc: &Account) -> Result<Quota, ChatError> {
        // An OpenAI-compatible upstream publishes no portable quota endpoint; unknown is
        // reported as no buckets, never guessed (PRD §5.6.2).
        Ok(Quota::default())
    }

    /// An instance that carries its own key (or needs none) is one shared upstream: it must
    /// be routable and syncable without account rows. Bearer/header auth without an instance
    /// key keeps using per-account keys, so it has no shared account.
    fn shared_account(&self) -> Option<Account> {
        let has_own_key = self
            .config
            .secret
            .as_ref()
            .and_then(Secret::expose_str)
            .is_some_and(|key| !key.is_empty());
        if self.config.auth != AuthKind::None && !has_own_key {
            return None;
        }
        Some(Account {
            id: AccountId(self.config.id.clone()),
            provider: self.config.id.clone(),
            name: self.config.id.clone(),
            label: None,
            group: None,
            plan: None,
            priority: 0,
            status: AccountStatus::Active,
            proxy_url: None,
            // The instance key is applied by `chat`/`models`; the shared account holds none.
            secret: Secret::new(Vec::new()),
            meta: Value::Null,
        })
    }
}

/// The request body: the internal `ChatRequest` is already OpenAI Chat Completions shape.
fn chat_body(request: &ChatRequest) -> Result<Value, ChatError> {
    let mut value = serde_json::to_value(request).map_err(|error| {
        ChatError::new(
            Kind::BadRequest,
            format!("could not encode the upstream request: {error}"),
        )
    })?;
    let Some(object) = value.as_object_mut() else {
        return Err(ChatError::new(
            Kind::BadRequest,
            "chat request did not encode as an object",
        ));
    };
    // The provider always streams upstream; ob-server collects non-stream clients.
    object.insert("stream".to_string(), Value::Bool(true));
    match object.get_mut("stream_options") {
        Some(Value::Object(options)) => {
            options.insert("include_usage".to_string(), Value::Bool(true));
        }
        _ => {
            object.insert(
                "stream_options".to_string(),
                json!({ "include_usage": true }),
            );
        }
    }
    Ok(value)
}

fn parse_models(body: &[u8]) -> Result<Vec<Model>, ChatError> {
    let value: Value = serde_json::from_slice(body).map_err(|error| {
        ChatError::new(
            Kind::Upstream,
            format!("upstream sent a malformed catalog body: {error}"),
        )
    })?;
    let entries = value
        .get("data")
        .or_else(|| value.get("models"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            ChatError::new(
                Kind::Upstream,
                "catalog response has neither a data nor a models array",
            )
        })?;
    let mut models = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let context = ["context_length", "contextLength", "context_window"]
            .iter()
            .find_map(|key| entry.get(*key).and_then(Value::as_u64))
            .and_then(|context| u32::try_from(context).ok());
        let display = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| *name != id)
            .map(str::to_string);
        models.push(Model {
            id: id.to_string(),
            display,
            context,
            caps: Default::default(),
        });
    }
    Ok(models)
}

fn validate(config: &InstanceConfig) -> Result<(), ChatError> {
    let id = &config.id;
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(ChatError::new(
            Kind::BadRequest,
            "an instance id must be 1-64 characters of ASCII letters, digits, '.', '-' or '_'",
        ));
    }
    let parsed = reqwest::Url::parse(&config.base_url)
        .map_err(|_| ChatError::new(Kind::BadRequest, "instance base_url is not a valid URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ChatError::new(
            Kind::BadRequest,
            "instance base_url must be an http(s) URL with a host",
        ));
    }
    for (name, value) in &config.headers {
        name.parse::<reqwest::header::HeaderName>().map_err(|_| {
            ChatError::new(
                Kind::BadRequest,
                format!("instance header name `{name}` is not a valid HTTP header"),
            )
        })?;
        HeaderValue::from_str(value).map_err(|_| {
            ChatError::new(
                Kind::BadRequest,
                format!("instance header `{name}` has an invalid value"),
            )
        })?;
    }
    if config.auth == AuthKind::Header {
        let name = config.auth_header.as_deref().ok_or_else(|| {
            ChatError::new(Kind::BadRequest, "auth kind `header` needs auth_header")
        })?;
        name.parse::<reqwest::header::HeaderName>().map_err(|_| {
            ChatError::new(
                Kind::BadRequest,
                format!("auth_header `{name}` is not a valid HTTP header"),
            )
        })?;
    }
    Ok(())
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    error::retry_after(
        headers
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
