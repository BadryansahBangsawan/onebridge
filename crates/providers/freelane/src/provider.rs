//! `FreelaneProvider`: one shared account over OpenCode and Kilo (PRD §5.6).

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use futures::StreamExt;
use ob_core::{
    Account, AccountId, AccountStatus, ChatError, ChatEvent, ChatRequest, EventStream, Kind,
    Message, Model, Provider, Quota, Role, Secret, http::HttpOpts, provider::Loginer,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{catalog, config::FreelaneConfig, eac};

/// Result of one availability probe for one model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeState {
    Available,
    /// The upstream named the model as unroutable; hide it until a later probe passes.
    Unavailable,
    /// No answer about the model itself (5xx, transport, throttling); keep it visible.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProbeReport {
    pub model: String,
    pub state: ProbeState,
    /// Unix milliseconds.
    pub checked_at_ms: i64,
    pub detail: Option<String>,
}

#[derive(Default)]
struct CatalogCache {
    opencode: Option<Vec<Model>>,
    kilo: Option<Vec<Model>>,
    kilo_etag: Option<String>,
    eac: Option<Vec<Model>>,
    probes: HashMap<String, ProbeReport>,
}

pub(crate) struct Inner {
    pub(crate) cfg: FreelaneConfig,
    default_client: reqwest::Client,
    clients: StdMutex<HashMap<String, reqwest::Client>>,
    eac_default_client: Option<reqwest::Client>,
    eac_clients: StdMutex<HashMap<String, reqwest::Client>>,
    catalog: StdMutex<CatalogCache>,
    pub(crate) sessions: StdMutex<HashMap<String, String>>,
    live_user_tokens: StdMutex<Vec<String>>,
    pub(crate) eac_login: eac::EacLoginStore,
    probe_enabled: AtomicBool,
}

/// The free lane provider. Cloning is cheap; every clone shares catalog and sessions.
#[derive(Clone)]
pub struct FreelaneProvider {
    pub(crate) inner: Arc<Inner>,
}

impl FreelaneProvider {
    pub fn new(config: FreelaneConfig) -> Result<Self, ChatError> {
        let default_client = ob_core::http::client(&config.http).map_err(|error| {
            ChatError::new(
                Kind::BadRequest,
                format!("free lane HTTP client could not be built: {error}"),
            )
            .with_code("bad_http_config")
        })?;
        let eac_default_client = if config.eac.is_some() {
            Some(eac::build_eac_client(&config.http, config.eac_pin_root_ca)?)
        } else {
            None
        };
        let probe_enabled = AtomicBool::new(config.probe_enabled);
        Ok(Self {
            inner: Arc::new(Inner {
                cfg: config,
                default_client,
                clients: StdMutex::new(HashMap::new()),
                eac_default_client,
                eac_clients: StdMutex::new(HashMap::new()),
                catalog: StdMutex::new(CatalogCache::default()),
                sessions: StdMutex::new(HashMap::new()),
                live_user_tokens: StdMutex::new(Vec::new()),
                eac_login: eac::EacLoginStore::default(),
                probe_enabled,
            }),
        })
    }

    /// The owner's probe toggle (Settings). The schedule itself lives in the job runner.
    pub fn set_probe_enabled(&self, enabled: bool) {
        self.inner.probe_enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn probe_enabled(&self) -> bool {
        self.inner.probe_enabled.load(Ordering::Relaxed)
    }

    /// Runs a tiny request per catalog model and records the verdict in memory. The server
    /// persists [`Self::probe_reports`]; scheduling is not this crate's job.
    pub async fn probe_all(&self) -> Result<Vec<ProbeReport>, ChatError> {
        let account = self
            .shared_account()
            .ok_or_else(|| ChatError::new(Kind::Upstream, "free lane has no shared account"))?;
        let models = self.inner.catalog_models(&account).await?;
        let mut reports = Vec::with_capacity(models.len());
        for model in models {
            let report = self.probe_model(&account, &model.id).await;
            self.inner
                .catalog
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .probes
                .insert(model.id.clone(), report.clone());
            reports.push(report);
        }
        Ok(reports)
    }

    /// Loads persisted probe verdicts at startup, so a model hidden before a restart stays
    /// hidden until a probe passes again (PRD §5.6.1).
    pub fn set_probe_reports(&self, reports: Vec<ProbeReport>) {
        let mut catalog = self
            .inner
            .catalog
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        catalog.probes = reports
            .into_iter()
            .map(|report| (report.model.clone(), report))
            .collect();
    }

    /// Probes kept in memory, for the server to persist after `probe_all`.
    pub fn probe_reports(&self) -> Vec<ProbeReport> {
        self.inner
            .catalog
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .probes
            .values()
            .cloned()
            .collect()
    }

    async fn probe_model(&self, account: &Account, model: &str) -> ProbeReport {
        let request = ChatRequest {
            model: model.to_string(),
            messages: vec![Message {
                role: Role::User,
                content: Value::String("ping".to_string()),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            }],
            tools: None,
            tool_choice: None,
            max_tokens: Some(16),
            temperature: None,
            top_p: None,
            stop: None,
            response_format: None,
            reasoning_effort: None,
            extra: Default::default(),
            allow_model_fallback: false,
            conversation_key: None,
        };
        let started = now_ms();
        let verdict = match self.chat(account, request).await {
            Err(error) => probe_state(&error),
            Ok(mut events) => {
                let mut error = None;
                let mut answered = false;
                let drained = async {
                    while let Some(item) = events.next().await {
                        match item {
                            Ok(ChatEvent::Start { .. }) => {}
                            Ok(_) => {
                                answered = true;
                                break;
                            }
                            Err(failure) => {
                                error = Some(failure);
                                break;
                            }
                        }
                    }
                };
                match tokio::time::timeout(Duration::from_secs(45), drained).await {
                    Ok(()) => match error {
                        Some(error) if !answered => probe_state(&error),
                        _ if answered => (ProbeState::Available, None),
                        _ => (
                            ProbeState::Unknown,
                            Some("probe stream ended without a delta".to_string()),
                        ),
                    },
                    Err(_) => (ProbeState::Unknown, Some("probe timed out".to_string())),
                }
            }
        };
        ProbeReport {
            model: model.to_string(),
            state: verdict.0,
            checked_at_ms: started,
            detail: verdict.1,
        }
    }
}

/// Which errors say something about the model: only a bad-request answer or a named region
/// refusal. 5xx, transport, and throttling are the gateway's own trouble (probe.js rule).
fn probe_state(error: &ChatError) -> (ProbeState, Option<String>) {
    let detail = Some(error.message.clone());
    if error.kind == Kind::BadRequest || error.code.as_deref() == Some("region_unavailable") {
        (ProbeState::Unavailable, detail)
    } else {
        (ProbeState::Unknown, detail)
    }
}

impl Inner {
    /// A pooled client for this account's egress. An invalid proxy never falls back to direct.
    pub(crate) fn client_for(&self, acc: &Account) -> Result<reqwest::Client, ChatError> {
        let Some(proxy) = acc
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|proxy| !proxy.is_empty())
        else {
            return Ok(self.default_client.clone());
        };
        if let Some(client) = self
            .clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(proxy)
            .cloned()
        {
            return Ok(client);
        }
        let options = HttpOpts {
            proxy: Some(proxy.to_string()),
            ..self.cfg.http.clone()
        };
        let client = ob_core::http::client(&options).map_err(|_| {
            // The account's egress is broken, not the client's request: Upstream lets
            // the router fail over instead of answering 400 (PRD §5.5).
            ChatError::new(Kind::Upstream, "free lane proxy URL is invalid").with_code("bad_proxy")
        })?;
        self.clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(proxy.to_string(), client.clone());
        Ok(client)
    }

    /// A pooled EAC client with no-redirect policy and pinned Caddy root CA.
    pub(crate) fn eac_client_for_proxy(
        &self,
        proxy: Option<&str>,
    ) -> Result<reqwest::Client, ChatError> {
        let Some(proxy) = proxy.map(str::trim).filter(|proxy| !proxy.is_empty()) else {
            if let Some(client) = &self.eac_default_client {
                return Ok(client.clone());
            }
            return eac::build_eac_client(&self.cfg.http, self.cfg.eac_pin_root_ca);
        };
        if let Some(client) = self
            .eac_clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(proxy)
            .cloned()
        {
            return Ok(client);
        }
        let options = HttpOpts {
            proxy: Some(proxy.to_string()),
            ..self.cfg.http.clone()
        };
        let client = eac::build_eac_client(&options, self.cfg.eac_pin_root_ca)?;
        self.eac_clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(proxy.to_string(), client.clone());
        Ok(client)
    }

    pub(crate) fn eac_user_token_for(&self, acc: &Account) -> Option<String> {
        if let Some(token) = acc
            .secret
            .expose_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            return Some(token.to_string());
        }
        if let Some(token) = self
            .live_user_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .first()
            .cloned()
        {
            return Some(token);
        }
        if let Some(eac::EacCredential::Worker {
            user_token: Some(token),
            ..
        }) = &self.cfg.eac
            && !token.trim().is_empty()
        {
            return Some(token.trim().to_string());
        }
        self.cfg
            .eac_user_file
            .as_deref()
            .and_then(eac::read_eac_user_file)
    }

    /// Catalog with the last-good cache: an upstream failure never empties the picker.
    pub(crate) async fn catalog_models(&self, acc: &Account) -> Result<Vec<Model>, ChatError> {
        let client = self.client_for(acc)?;
        let header_timeout = self.cfg.http.header_timeout;
        let opencode_url = self.cfg.opencode_models_url();
        let kilo_url = self.cfg.kilo_url("models");
        let kilo_etag = {
            let cache = self
                .catalog
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache
                .kilo
                .as_ref()
                .and(cache.kilo_etag.as_deref())
                .map(str::to_string)
        };
        let eac_cred = self.cfg.eac.as_ref();
        let eac_client = match eac_cred {
            Some(_) => Some(self.eac_client_for_proxy(acc.proxy_url.as_deref())?),
            None => None,
        };
        let eac_user_token = self.eac_user_token_for(acc);

        let eac_fut = async {
            match (eac_cred, eac_client.as_ref()) {
                (Some(cred), Some(client)) => Some(
                    eac::fetch_eac(client, cred, eac_user_token.as_deref(), header_timeout).await,
                ),
                _ => None,
            }
        };

        let (opencode, kilo, eac_res) = tokio::join!(
            catalog::fetch_opencode(&client, &opencode_url, header_timeout),
            catalog::fetch_kilo(&client, &kilo_url, header_timeout, kilo_etag.as_deref()),
            eac_fut,
        );

        let mut error = None;
        let mut models = Vec::new();
        let mut seen = std::collections::HashSet::new();
        {
            let mut cache = self
                .catalog
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut extend_unique = |list: Vec<Model>| {
                for model in list {
                    if seen.insert(model.id.clone()) {
                        models.push(model);
                    }
                }
            };
            match opencode {
                Ok(models_now) => {
                    cache.opencode = Some(models_now.clone());
                    extend_unique(models_now);
                }
                Err(failure) => {
                    if let Some(cached) = cache.opencode.clone() {
                        extend_unique(cached);
                    }
                    error = Some(failure);
                }
            }
            if let Some(eac_outcome) = eac_res {
                match eac_outcome {
                    Ok(models_now) => {
                        cache.eac = Some(models_now.clone());
                        extend_unique(models_now);
                    }
                    Err(failure) => {
                        if failure.kind == Kind::Auth
                            && failure.code.as_deref() != Some("authorization_required")
                        {
                            cache.eac = None;
                        } else if let Some(cached) = cache.eac.clone() {
                            extend_unique(cached);
                        }
                        error = error.or(Some(failure));
                    }
                }
            }
            match kilo {
                Ok(catalog::KiloFetch::Fresh { models: now, etag }) => {
                    cache.kilo = Some(now.clone());
                    cache.kilo_etag = etag;
                    extend_unique(now);
                }
                Ok(catalog::KiloFetch::NotModified) => {
                    if let Some(cached) = cache.kilo.clone() {
                        extend_unique(cached);
                    }
                }
                Err(failure) => {
                    if let Some(cached) = cache.kilo.clone() {
                        extend_unique(cached);
                    }
                    error = error.or(Some(failure));
                }
            }
        }
        if models.is_empty()
            && let Some(error) = error
        {
            return Err(error);
        }
        Ok(models)
    }

    pub(crate) fn is_cached_eac(&self, id: &str) -> bool {
        self.catalog
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .eac
            .as_ref()
            .is_some_and(|list| list.iter().any(|model| model.id == id))
    }

    pub(crate) fn is_cached_kilo(&self, id: &str) -> bool {
        self.catalog
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .kilo
            .as_ref()
            .is_some_and(|list| list.iter().any(|model| model.id == id))
    }

    pub(crate) fn is_cached_opencode(&self, bare: &str) -> bool {
        let prefixed = format!("opencode/{bare}");
        self.catalog
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .opencode
            .as_ref()
            .is_some_and(|list| list.iter().any(|model| model.id == prefixed))
    }

    /// Models the picker shows: probe failures are hidden only while probing is enabled.
    pub(crate) fn visible_models(&self, models: Vec<Model>) -> Vec<Model> {
        if !self.probe_enabled.load(Ordering::Relaxed) {
            return models;
        }
        let cache = self
            .catalog
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        models
            .into_iter()
            .filter(|model| {
                cache
                    .probes
                    .get(&model.id)
                    .is_none_or(|report| report.state != ProbeState::Unavailable)
            })
            .collect()
    }
}

#[async_trait]
impl Provider for FreelaneProvider {
    fn id(&self) -> &str {
        "free"
    }

    fn apply_settings(&self, settings: &serde_json::Value) {
        if let Some(enabled) = settings
            .get("probe_enabled")
            .and_then(serde_json::Value::as_bool)
        {
            self.set_probe_enabled(enabled);
        }
    }

    async fn models(&self, acc: &Account) -> Result<Vec<Model>, ChatError> {
        let models = self.inner.catalog_models(acc).await?;
        Ok(self.inner.visible_models(models))
    }

    async fn chat(&self, acc: &Account, request: ChatRequest) -> Result<EventStream, ChatError> {
        self.inner.start_chat(acc, request).await
    }

    async fn quota(&self, _acc: &Account) -> Result<Quota, ChatError> {
        // The free lane has no quota of its own; upstream throttling arrives as errors.
        Ok(Quota::default())
    }

    fn retain_accounts(&self, live: &[Account]) {
        let tokens: Vec<String> = live
            .iter()
            .filter_map(|acc| acc.secret.expose_str().map(str::trim))
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .collect();
        *self
            .inner
            .live_user_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = tokens;
    }

    fn login(&self) -> Option<&dyn Loginer> {
        self.inner
            .cfg
            .eac
            .as_ref()
            .filter(|cred| cred.is_worker())
            .map(|_| self as &dyn Loginer)
    }

    fn shared_account(&self) -> Option<Account> {
        Some(Account {
            id: AccountId("free".to_string()),
            provider: "free".to_string(),
            name: "Free lane".to_string(),
            label: None,
            group: None,
            plan: Some("free".to_string()),
            priority: 0,
            status: AccountStatus::Active,
            proxy_url: None,
            secret: Secret::new(Vec::new()),
            meta: Value::Null,
        })
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str) -> Model {
        Model {
            id: id.to_string(),
            display: None,
            context: None,
            caps: Default::default(),
        }
    }

    #[test]
    fn stored_probe_reports_hide_models_before_the_first_probe_round() {
        let provider = FreelaneProvider::new(FreelaneConfig::default()).expect("provider");
        provider.set_probe_enabled(true);
        provider.set_probe_reports(vec![ProbeReport {
            model: "bad-free".to_string(),
            state: ProbeState::Unavailable,
            checked_at_ms: 1,
            detail: Some("404".to_string()),
        }]);
        let visible = provider
            .inner
            .visible_models(vec![model("good-free"), model("bad-free")]);
        assert_eq!(visible.len(), 1, "{visible:?}");
        assert_eq!(visible[0].id, "good-free");
    }
}
