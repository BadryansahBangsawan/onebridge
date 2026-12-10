//! Account verification stores what the provider holds after verifying, not only what was
//! pasted. Live bbserver evidence: Gemini's `/app` rotates `__Secure-1PSIDTS` during verify,
//! and the store kept the stale pasted jar. Every verify also used the one id `pending`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use ob_core::{
    Account, ChatError, ChatRequest, EventStream, Model, Provider, Quota, Secret, model::Caps,
};
use ob_router::RouterConfig;
use ob_server::{AppState, EventBus, ServerConfig, surface::Assembly};
use ob_store::{MasterKey, MasterKeySource, Store};
use serde_json::{Value, json};
use tower::ServiceExt;

const ADMIN_KEY: &str = "admin-test-key";

/// A provider whose verification renews the credential, the way Gemini's `/app` does.
#[derive(Default)]
struct RotatingProvider {
    verified_ids: Mutex<Vec<String>>,
}

#[async_trait]
impl Provider for RotatingProvider {
    fn id(&self) -> &str {
        "rotating"
    }

    async fn models(&self, acc: &Account) -> Result<Vec<Model>, ChatError> {
        self.verified_ids.lock().unwrap().push(acc.id.0.clone());
        Ok(vec![Model {
            id: "m".to_string(),
            display: None,
            context: None,
            caps: Caps::default(),
        }])
    }

    async fn chat(&self, _acc: &Account, _req: ChatRequest) -> Result<EventStream, ChatError> {
        Err(ChatError::new(ob_core::Kind::Unsupported, "not used"))
    }

    async fn quota(&self, _acc: &Account) -> Result<Quota, ChatError> {
        Ok(Quota::default())
    }

    fn verified_secret(&self, acc: &Account) -> Option<Secret> {
        let pasted = acc.secret.expose_str().unwrap_or_default();
        Some(Secret::new(format!("{pasted}; rotated").into_bytes()))
    }
}

/// Pasted credentials reach `verify_and_upsert` through an importer, as Gemini's do.
struct PasteImporter;

impl ob_server::surface::AccountImporter for PasteImporter {
    fn inspect(
        &self,
        _provider: &str,
        _secret: &Secret,
    ) -> Result<ob_server::surface::ImportedAccount, ChatError> {
        Ok(ob_server::surface::ImportedAccount {
            meta: json!({}),
            ..Default::default()
        })
    }
}

async fn add_account(
    provider: Arc<RotatingProvider>,
    names: &[&str],
) -> (Store, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let key =
        MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key"))).unwrap();
    let store = Store::open(&dir.path().join("onebridge.db"), key).unwrap();
    let surface = ob_server::surface::Surface::assemble(Assembly {
        store: store.clone(),
        events: Arc::new(EventBus::new(store.clone(), 64)),
        router_config: RouterConfig::default(),
        providers: vec![ob_server::surface::BuiltinProvider {
            provider: provider as Arc<dyn Provider>,
            kind: "rotating".to_string(),
            display: "Rotating".to_string(),
        }],
        enabled: vec!["rotating".to_string()],
        instance_factory: None,
        importers: BTreeMap::from([(
            "rotating".to_string(),
            Arc::new(PasteImporter) as Arc<dyn ob_server::surface::AccountImporter>,
        )]),
        session_reset: None,
        notifier: None,
        media: None,
        lease: None,
        importer: None,
        utc_offset_minutes: 0,
        live_catalog_ttl: ob_server::surface::LIVE_CATALOG_TTL,
        server: ob_server::surface::ServerInfo {
            bind: "127.0.0.1".to_string(),
            port: 20193,
            admin_key_set: true,
            admin_key_origin: "config".to_string(),
            master_key_source: "file".to_string(),
            master_key_file: None,
            egress_env: Vec::new(),
        },
    })
    .await
    .expect("surface");
    let router = ob_server::app(AppState {
        store: store.clone(),
        events: EventBus::new(store.clone(), 64),
        config: Arc::new(ServerConfig {
            bind: "127.0.0.1:20193".parse().unwrap(),
            admin_key: Some(Secret::new(ADMIN_KEY.as_bytes().to_vec())),
            cf_access: None,
            body_limit: 1024 * 1024,
            browser_login: false,
            host_name: "test-host".to_string(),
            public_api: false,
        }),
        ready: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        surface,
    });
    for name in names {
        let body =
            json!({"provider": "rotating", "name": name, "secret": format!("pasted-{name}")});
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/admin/accounts")
            .header(header::HOST, "127.0.0.1:20193")
            .header(header::AUTHORIZATION, format!("Bearer {ADMIN_KEY}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = router.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }
    (store, dir)
}

#[tokio::test]
async fn adding_an_account_stores_the_providers_verified_secret() {
    let provider = Arc::new(RotatingProvider::default());
    let (store, _dir) = add_account(Arc::clone(&provider), &["one"]).await;
    let account = store
        .load_accounts()
        .unwrap()
        .into_iter()
        .find(|account| account.name == "one")
        .expect("stored");
    assert_eq!(
        account.secret.expose_str(),
        Some("pasted-one; rotated"),
        "the credential the provider holds after verify is stored"
    );
}

#[tokio::test]
async fn every_verification_uses_its_own_temporary_account_id() {
    let provider = Arc::new(RotatingProvider::default());
    let _harness = add_account(Arc::clone(&provider), &["one", "two"]).await;
    let ids: Vec<String> = provider
        .verified_ids
        .lock()
        .unwrap()
        .iter()
        .filter(|id| id.starts_with("pending"))
        .cloned()
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert!(ids.iter().all(|id| id.starts_with("pending-")), "{ids:?}");
    assert_ne!(ids[0], ids[1], "two verifications share no state key");
}
