//! Global `x-client-version` snapshot: 60 s cache, single-flight refresh, stale while
//! revalidate (PRD §5.6.1). A request never waits for this endpoint; the login and catalog
//! paths may.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};

use ob_core::{Cap, Caps, ChatError, Kind, Model, http::send_with_header_timeout};
use serde_json::Value;

const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_VERSION_BODY: usize = 256 * 1024;

#[derive(Clone, Debug, Default)]
pub(crate) struct Catalog {
    pub version: String,
    pub default_model: Option<String>,
    pub models: Vec<Model>,
}

struct State {
    catalog: Option<Catalog>,
    fetched_at: Option<Instant>,
    refreshing: bool,
}

pub(crate) struct VersionCache {
    client: reqwest::Client,
    base_url: String,
    ttl: Duration,
    fallback: String,
    header_timeout: Duration,
    idle_timeout: Duration,
    state: StdMutex<State>,
    refresh_lock: tokio::sync::Mutex<()>,
}

impl VersionCache {
    pub(crate) fn new(
        client: reqwest::Client,
        base_url: String,
        ttl: Duration,
        fallback: String,
        header_timeout: Duration,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            client,
            base_url,
            ttl,
            fallback,
            header_timeout,
            idle_timeout,
            state: StdMutex::new(State {
                catalog: None,
                fetched_at: None,
                refreshing: false,
            }),
            refresh_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// The version to send right now. Never waits.
    pub(crate) fn current(&self) -> String {
        self.lock()
            .catalog
            .as_ref()
            .map(|catalog| catalog.version.clone())
            .unwrap_or_else(|| self.fallback.clone())
    }

    /// Whether a real snapshot has been fetched (otherwise `current` is the fallback).
    pub(crate) fn has_snapshot(&self) -> bool {
        self.lock().catalog.is_some()
    }

    pub(crate) fn default_model(&self) -> Option<String> {
        self.lock()
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.default_model.clone())
    }

    /// Starts one background refresh when the snapshot is stale. Called on the request path;
    /// callers keep using the cached (or fallback) value.
    pub(crate) fn spawn_refresh_if_stale(self: &Arc<Self>) {
        {
            let mut state = self.lock();
            if state.refreshing || !is_stale(&state, self.ttl) {
                return;
            }
            state.refreshing = true;
        }
        let cache = Arc::clone(self);
        tokio::spawn(async move {
            // Not `force`: a refresh that finished while this task waited already satisfied
            // the staleness, and re-fetching would flip the version back.
            if let Err(error) = cache.refresh(false, None).await {
                tracing::warn!(
                    provider = "freepi",
                    "client-version refresh failed: {error}"
                );
            }
        });
    }

    /// Returns a fresh catalog, refreshing when needed. A failed refresh keeps serving the
    /// last snapshot; only a caller with no snapshot at all gets the error.
    pub(crate) async fn ensure(&self, token: Option<&str>) -> Result<Catalog, ChatError> {
        if !is_stale(&self.lock(), self.ttl)
            && let Some(catalog) = self.lock().catalog.clone()
        {
            return Ok(catalog);
        }
        match self.refresh(false, token).await {
            Ok(catalog) => Ok(catalog),
            Err(error) => self.lock().catalog.clone().ok_or(error),
        }
    }

    /// Forces a fetch, ignoring the TTL. Used by the `upgrade_required` retry.
    pub(crate) async fn force_refresh(&self, token: Option<&str>) -> Result<Catalog, ChatError> {
        self.refresh(true, token).await
    }

    async fn refresh(&self, force: bool, token: Option<&str>) -> Result<Catalog, ChatError> {
        let _single_flight = self.refresh_lock.lock().await;
        if !force {
            let mut state = self.lock();
            if !is_stale(&state, self.ttl)
                && let Some(catalog) = state.catalog.clone()
            {
                state.refreshing = false;
                return Ok(catalog);
            }
        }

        let result = self.fetch(token).await;
        let mut state = self.lock();
        state.refreshing = false;
        match result {
            Ok(catalog) => {
                state.catalog = Some(catalog.clone());
                state.fetched_at = Some(Instant::now());
                Ok(catalog)
            }
            Err(error) => Err(error),
        }
    }

    async fn fetch(&self, token: Option<&str>) -> Result<Catalog, ChatError> {
        let url = format!("{}/client-version", self.base_url.trim_end_matches('/'));
        let mut builder = self.client.get(url);
        if let Some(token) = token.filter(|token| !token.is_empty()) {
            builder = builder.bearer_auth(token);
        }
        let request = builder.build().map_err(|error| {
            ChatError::new(Kind::Upstream, format!("client-version request: {error}"))
        })?;
        let response = send_with_header_timeout(
            &self.client,
            request,
            VERSION_TIMEOUT.min(self.header_timeout),
        )
        .await?;
        let status = response.status();
        if !status.is_success() {
            return Err(ChatError::new(
                Kind::Upstream,
                format!("client-version returned HTTP {}", status.as_u16()),
            )
            .with_status(status.as_u16())
            .with_code("client_version_failed"));
        }
        let body = crate::chat::read_limited(response, MAX_VERSION_BODY, self.idle_timeout).await?;
        let value: Value = serde_json::from_slice(&body).map_err(|error| {
            ChatError::new(
                Kind::Upstream,
                format!("client-version returned malformed JSON: {error}"),
            )
            .with_code("client_version_failed")
        })?;
        Ok(parse_catalog(&value, &self.fallback))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn is_stale(state: &State, ttl: Duration) -> bool {
    match (state.catalog.as_ref(), state.fetched_at) {
        (Some(_), Some(fetched_at)) => fetched_at.elapsed() >= ttl,
        _ => true,
    }
}

fn non_empty_str<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn parse_catalog(value: &Value, fallback: &str) -> Catalog {
    let version = non_empty_str(value, "latest")
        .or_else(|| non_empty_str(value, "min"))
        .unwrap_or(fallback)
        .to_string();

    let mut seen = HashSet::new();
    let models: Vec<Model> = value
        .get("models")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(parse_model)
                .filter(|model| seen.insert(model.id.clone()))
                .collect()
        })
        .unwrap_or_default();

    let default_model = non_empty_str(value, "default_model")
        .or_else(|| non_empty_str(value, "model"))
        .or_else(|| models.first().map(|model| model.id.as_str()))
        .map(str::to_string);

    Catalog {
        version,
        default_model,
        models,
    }
}

fn parse_model(entry: &Value) -> Option<Model> {
    if let Some(id) = entry.as_str().map(str::trim).filter(|id| !id.is_empty()) {
        return Some(Model {
            id: id.to_string(),
            display: None,
            context: None,
            caps: Caps::default(),
        });
    }
    let id = entry.get("id")?.as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let context = entry
        .get("context_window")
        .or_else(|| entry.get("context"))
        .or_else(|| entry.pointer("/limits/context_window"))
        .and_then(Value::as_u64)
        .and_then(|context| u32::try_from(context).ok());

    let cap_flag = |name: &str| {
        entry
            .get(name)
            .or_else(|| entry.pointer(&format!("/caps/{name}")))
            .and_then(Value::as_bool)
    };
    let mut flags = serde_json::Map::new();
    for flag in ["free_unlimited", "requires_credits"] {
        if let Some(value) = cap_flag(flag) {
            flags.insert(flag.to_string(), Value::Bool(value));
        }
    }

    Some(Model {
        id: id.to_string(),
        display: entry
            .get("name")
            .or_else(|| entry.get("display"))
            .and_then(Value::as_str)
            .map(str::to_string),
        context,
        caps: Caps {
            tools: cap_flag("tools").map_or(
                Cap::Unknown,
                |value| {
                    if value { Cap::Yes } else { Cap::No }
                },
            ),
            vision: cap_flag("vision").map_or(
                Cap::Unknown,
                |value| {
                    if value { Cap::Yes } else { Cap::No }
                },
            ),
            reasoning: cap_flag("reasoning")
                .map_or(Cap::Unknown, |value| if value { Cap::Yes } else { Cap::No }),
            flags,
        },
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_reads_version_models_and_flags() {
        let value = json!({
            "min": "0.6.20",
            "latest": "0.6.28",
            "model": "fallback-model",
            "models": [
                {"id": "free-a", "name": "Free A", "context_window": 128000, "free_unlimited": true},
                {"id": "credit-b", "requires_credits": true, "caps": {"tools": true, "vision": false}},
                {"id": ""}
            ]
        });
        let catalog = parse_catalog(&value, "0.0.1");
        assert_eq!(catalog.version, "0.6.28");
        assert_eq!(catalog.default_model.as_deref(), Some("fallback-model"));
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.models[0].context, Some(128_000));
        assert_eq!(catalog.models[0].caps.flags["free_unlimited"], json!(true));
        assert_eq!(catalog.models[1].caps.tools, Cap::Yes);
        assert_eq!(catalog.models[1].caps.vision, Cap::No);
        assert_eq!(
            catalog.models[1].caps.flags["requires_credits"],
            json!(true)
        );
    }

    #[test]
    fn missing_version_falls_back() {
        let catalog = parse_catalog(&json!({"models": []}), "0.6.28");
        assert_eq!(catalog.version, "0.6.28");
        assert_eq!(catalog.models.len(), 0);
    }

    #[test]
    fn empty_version_or_model_fields_fall_back_and_string_models_dedupe() {
        let value = json!({
            "latest": "",
            "min": "",
            "default_model": "",
            "model": "",
            "models": [
                "deepseek-v4.1-flash",
                {"id": "deepseek-v4.1-flash", "name": "dup"},
                {"id": "qwen3.7-flash"}
            ]
        });
        let catalog = parse_catalog(&value, "0.6.28");
        assert_eq!(catalog.version, "0.6.28");
        assert_eq!(
            catalog.default_model.as_deref(),
            Some("deepseek-v4.1-flash")
        );
        let ids: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["deepseek-v4.1-flash", "qwen3.7-flash"]);
    }
}
