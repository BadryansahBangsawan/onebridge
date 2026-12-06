#![allow(clippy::unwrap_used)]
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use ob_antigravity::{AntigravityConfig, AntigravityProvider};
use ob_core::{
    Account, AccountId, AccountStatus, ChatError, CredentialSink, Secret, http::HttpOpts,
};
use serde_json::{Value, json};

pub async fn provider(upstream: &ob_core::testkit::FakeUpstream) -> AntigravityProvider {
    let base = upstream.base_url().to_string();
    let config = AntigravityConfig {
        chat_base: base.clone(),
        prod_base: base.clone(),
        oauth_authorization_url: format!("{base}/auth"),
        oauth_token_url: format!("{base}/token"),
        client_secret: "test-client-secret".to_string(),
        egress: Some("direct".to_string()),
        allow_direct: true,
        onboard_delay_ms: 0,
        browser_command: Some("true".to_string()),
        http: HttpOpts {
            header_timeout: std::time::Duration::from_secs(2),
            idle_timeout: std::time::Duration::from_secs(2),
            ..HttpOpts::default()
        },
        ..AntigravityConfig::default()
    };
    AntigravityProvider::new(config).expect("provider")
}

pub fn account(secret: &str) -> Account {
    let mut meta = json!({"project_id": "proj-test", "email": "owner@example.com"});
    if secret.contains("\"no_project\"") {
        meta = json!({"email": "owner@example.com"});
    }
    Account {
        id: AccountId("acc-1".to_string()),
        provider: "antigravity".to_string(),
        name: "Antigravity".to_string(),
        label: None,
        group: None,
        plan: None,
        priority: 0,
        status: AccountStatus::Active,
        proxy_url: None,
        secret: Secret::new(secret.as_bytes().to_vec()),
        meta,
    }
}

pub fn credential(token: &str, expires_in_ms: i64) -> String {
    json!({
        "access_token": token,
        "refresh_token": "refresh-token-1",
        "expires_at_ms": ob_antigravity::now_ms_for_tests() + expires_in_ms,
        "email": "owner@example.com",
        "project_id": "proj-test",
    })
    .to_string()
}

#[derive(Default)]
pub struct Sink {
    pub saved: Mutex<Vec<(AccountId, String, Option<Value>)>>,
}

#[async_trait::async_trait]
impl CredentialSink for Sink {
    async fn save(
        &self,
        account: &AccountId,
        secret: Secret,
        meta_patch: Option<Value>,
    ) -> Result<(), ChatError> {
        self.saved.lock().unwrap().push((
            account.clone(),
            secret.expose_str().unwrap_or("").to_string(),
            meta_patch,
        ));
        Ok(())
    }
}

pub fn shared_sink() -> Arc<Sink> {
    Arc::new(Sink::default())
}
