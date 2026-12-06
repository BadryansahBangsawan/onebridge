#![allow(dead_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use ob_core::{
    Account, AccountId, AccountStatus, CredentialSink, Secret, http::HttpOpts, testkit::Fixture,
};
use ob_freecode::{FreecodeConfig, FreecodeProvider};
use serde_json::{Value, json};

pub const VERSION: &str = "0.1.0-rc.1944";
pub const INSTALLATION: &str =
    "h1_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub fn config(base_url: &str) -> FreecodeConfig {
    FreecodeConfig {
        auth_url: base_url.to_string(),
        api_url: base_url.to_string(),
        http: HttpOpts {
            proxy: None,
            connect_timeout: std::time::Duration::from_secs(3),
            header_timeout: std::time::Duration::from_secs(3),
            idle_timeout: std::time::Duration::from_secs(3),
            user_agent: None,
        },
        client_version: VERSION.to_string(),
    }
}

pub fn provider(base_url: &str, sink: Arc<dyn CredentialSink>) -> FreecodeProvider {
    FreecodeProvider::new(config(base_url), sink)
}

pub fn fixture(name: &str) -> Fixture {
    let path: PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests", "fixtures", name]
        .iter()
        .collect();
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read fixture {}: {error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("parse fixture {}: {error}", path.display()))
}

fn dpop_jwk() -> String {
    let raw = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dpop_jwk.json"),
    )
    .expect("read test DPoP key");
    let jwk: Value = serde_json::from_str(&raw).expect("test DPoP key is JSON");
    jwk.to_string()
}

/// Account with a credential document. `expires_at` is a fixed RFC3339 instant so
/// the test controls freshness without sleeping.
pub fn account(id: &str, access_token: &str, refresh_token: &str, expires_at: &str) -> Account {
    let secret = json!({
        "clientID": "freecode-cli",
        "dpopPrivJWK": dpop_jwk(),
        "accessToken": access_token,
        "refreshToken": refresh_token,
        "expiresAt": expires_at,
    });
    Account {
        id: AccountId(id.to_string()),
        provider: "freecode".into(),
        name: id.to_string(),
        label: None,
        group: None,
        plan: None,
        priority: 0,
        status: AccountStatus::Active,
        proxy_url: None,
        secret: Secret::new(serde_json::to_vec(&secret).unwrap()),
        meta: json!({
            "installation": INSTALLATION,
            "machine_identity": "payload-1",
        }),
    }
}

pub const FRESH: &str = "2030-01-01T00:00:00Z";
pub const EXPIRED: &str = "2000-01-01T00:00:00Z";

#[derive(Default)]
pub struct RecordingSink {
    pub saves: Mutex<Vec<(AccountId, Secret, Option<Value>)>>,
}

impl RecordingSink {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn saved_refresh_tokens(&self) -> Vec<String> {
        self.saves
            .lock()
            .unwrap()
            .iter()
            .map(|(_, secret, _)| {
                let raw = secret.expose_str().unwrap_or_default().to_string();
                let parsed: Value = serde_json::from_str(&raw).unwrap();
                parsed["refreshToken"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect()
    }
}

#[async_trait]
impl CredentialSink for RecordingSink {
    async fn save(
        &self,
        account: &AccountId,
        secret: Secret,
        meta_patch: Option<Value>,
    ) -> Result<(), ob_core::ChatError> {
        self.saves
            .lock()
            .unwrap()
            .push((account.clone(), secret, meta_patch));
        Ok(())
    }
}

pub fn body_of(request: &ob_core::testkit::RecordedRequest) -> Value {
    serde_json::from_slice(&request.body).expect("recorded request body is JSON")
}
