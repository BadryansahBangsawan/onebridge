//! What the dashboard registers for one OpenAI-compatible upstream (PRD §5.6.2, table
//! `provider_instances`).

use std::collections::BTreeMap;

use ob_core::{Model, Secret};

/// How the instance authenticates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthKind {
    /// `Authorization: Bearer <key>`.
    Bearer,
    /// The key goes into [`InstanceConfig::auth_header`] verbatim (`x-api-key: <key>`).
    Header,
    /// The upstream needs no credential.
    #[default]
    None,
}

/// Where the model catalog comes from.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ModelSource {
    /// `GET <base>/models` on every catalog sync.
    #[default]
    Fetch,
    /// A list managed by the dashboard; `models()` never touches the network.
    Static(Vec<Model>),
}

/// What an unknown model id means for this instance (PRD §5.6.2). The router enforces it;
/// the provider only carries the setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Forward the request; a successful answer adds the model to the catalog.
    #[default]
    Passthrough,
    /// Refuse with `model_not_found`.
    Strict,
}

/// One registered upstream. Field names follow `provider_instances` so the server maps a row
/// without renaming anything.
#[derive(Clone, Debug)]
pub struct InstanceConfig {
    /// Provider id / model prefix, e.g. `nexa`. Must not contain `/`.
    pub id: String,
    /// API root, e.g. `https://api.example.com/v1`. The chat and models routes are derived
    /// from it (`InstanceConfig::url`).
    pub base_url: String,
    pub auth: AuthKind,
    /// Header name for [`AuthKind::Header`]; ignored otherwise.
    pub auth_header: Option<String>,
    /// Unsealed credential. `None` falls back to the account's secret.
    pub secret: Option<Secret>,
    /// Extra request headers, sent before the auth header so auth always wins.
    pub headers: BTreeMap<String, String>,
    pub model_source: ModelSource,
    pub mode: Mode,
    /// Egress proxy (`socks5h://…`, `http://…`). `None` is direct.
    pub egress: Option<String>,
    pub user_agent: Option<String>,
}

impl InstanceConfig {
    /// An unauthenticated instance that discovers its models from `/models`.
    pub fn new(id: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into(),
            auth: AuthKind::None,
            auth_header: None,
            secret: None,
            headers: BTreeMap::new(),
            model_source: ModelSource::Fetch,
            mode: Mode::Passthrough,
            egress: None,
            user_agent: None,
        }
    }

    pub fn with_bearer(mut self, secret: Secret) -> Self {
        self.auth = AuthKind::Bearer;
        self.secret = Some(secret);
        self
    }

    pub fn with_header_auth(mut self, header: impl Into<String>, secret: Secret) -> Self {
        self.auth = AuthKind::Header;
        self.auth_header = Some(header.into());
        self.secret = Some(secret);
        self
    }

    pub fn with_static_models(mut self, models: Vec<Model>) -> Self {
        self.model_source = ModelSource::Static(models);
        self
    }
}
