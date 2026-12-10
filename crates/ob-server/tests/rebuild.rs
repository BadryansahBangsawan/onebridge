//! Router runtime state survives a surface rebuild (an admin change to an account, provider,
//! setting or egress). Every rebuild used to start a fresh router: a running stream kept the
//! old account permit, so a concurrency-1 account admitted a second request, and cooldowns,
//! pins and pauses were forgotten.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use futures::StreamExt;
use ob_core::{
    Account, AccountId, ChatError, ChatEvent, ChatRequest, EventStream, Kind, Model, Provider,
    Quota, Secret, testkit::contract_request,
};
use ob_router::{AccountFilter, ProviderPolicy, RouterConfig, Target};
use ob_server::{
    EventBus,
    surface::{Assembly, BuiltinProvider, Surface},
};
use ob_store::{MasterKey, MasterKeySource, NewAccount, Store};
use serde_json::json;
use tempfile::TempDir;

/// Account `slow` answers once and keeps its stream open; `cooling` answers 429.
struct Upstream;

#[async_trait]
impl Provider for Upstream {
    fn id(&self) -> &str {
        "fake"
    }

    async fn models(&self, _account: &Account) -> Result<Vec<Model>, ChatError> {
        Ok(Vec::new())
    }

    async fn chat(
        &self,
        account: &Account,
        request: ChatRequest,
    ) -> Result<EventStream, ChatError> {
        if account.name == "cooling" {
            return Err(ChatError::new(Kind::RateLimit, "slow down")
                .with_code("rate_limited")
                .with_retry_after(Duration::from_secs(600)));
        }
        Ok(Box::pin(
            futures::stream::iter(vec![
                Ok(ChatEvent::Start {
                    served_model: request.model,
                }),
                Ok(ChatEvent::Delta("hi".to_string())),
            ])
            .chain(futures::stream::pending()),
        ))
    }

    async fn quota(&self, _account: &Account) -> Result<Quota, ChatError> {
        Ok(Quota::default())
    }
}

fn new_account(name: &str) -> NewAccount {
    NewAccount {
        provider: "fake".to_string(),
        name: name.to_string(),
        identity: None,
        label: None,
        group: None,
        plan: None,
        proxy_url: None,
        secret: Secret::new(format!("secret-{name}").into_bytes()),
        meta: json!({}),
    }
}

async fn surface(names: &[&str]) -> (Surface, Store, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let key =
        MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key"))).unwrap();
    let store = Store::open(&dir.path().join("onebridge.db"), key).unwrap();
    for name in names {
        store.upsert_account(new_account(name)).unwrap();
    }
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            concurrency: 1,
            queue_wait: Duration::from_millis(200),
            ..ProviderPolicy::default()
        },
    );
    let surface = Surface::assemble(Assembly {
        store: store.clone(),
        events: Arc::new(EventBus::new(store.clone(), 64)),
        router_config: config,
        providers: vec![BuiltinProvider {
            provider: Arc::new(Upstream),
            kind: "fake".to_string(),
            display: "fake".to_string(),
        }],
        enabled: vec!["fake".to_string()],
        instance_factory: None,
        importers: Default::default(),
        session_reset: None,
        notifier: None,
        media: None,
        lease: None,
        utc_offset_minutes: 0,
        live_catalog_ttl: ob_server::surface::LIVE_CATALOG_TTL,
        server: Default::default(),
        importer: None,
    })
    .await
    .expect("surface");
    (surface, store, dir)
}

fn account_id(store: &Store, name: &str) -> AccountId {
    store
        .list_accounts()
        .unwrap()
        .into_iter()
        .find(|row| row.name == name)
        .unwrap()
        .id
}

fn target() -> Target {
    Target {
        provider: "fake".to_string(),
        model: "m".to_string(),
    }
}

#[tokio::test]
async fn a_rebuild_during_an_open_stream_keeps_the_concurrency_slot_taken() {
    let (surface, store, _dir) = surface(&["slow", "other"]).await;
    let slow = account_id(&store, "slow");
    let other = account_id(&store, "other");
    let only_slow = AccountFilter::Account(slow.clone());

    let open = surface
        .router()
        .chat(&target(), &only_slow, contract_request("m"))
        .await
        .unwrap();
    assert_eq!(open.account, slow);

    // An admin edit of another account rebuilds the router.
    surface
        .patch_account(&other.0, json!({"label": "renamed"}))
        .await
        .unwrap();

    let second = surface
        .router()
        .chat(&target(), &only_slow, contract_request("m"))
        .await;
    let error = second
        .map(|routed| routed.account)
        .expect_err("a concurrency-1 account served two requests at once after a rebuild");
    assert_eq!(error.code.as_deref(), Some("account_busy"), "{error:?}");

    // The slot frees when the open stream ends, on the rebuilt router too.
    drop(open);
    let third = surface
        .router()
        .chat(&target(), &only_slow, contract_request("m"))
        .await
        .unwrap();
    assert_eq!(third.account, slow);
}

#[tokio::test]
async fn a_cooldown_survives_a_rebuild() {
    let (surface, store, _dir) = surface(&["cooling", "other"]).await;
    let cooling = account_id(&store, "cooling");
    let other = account_id(&store, "other");

    let error = surface
        .router()
        .chat(
            &target(),
            &AccountFilter::Account(cooling.clone()),
            contract_request("m"),
        )
        .await
        .map(|routed| routed.account)
        .unwrap_err();
    assert_eq!(error.kind, Kind::RateLimit);
    assert!(surface.router().cooldown(&cooling).is_some());

    surface
        .patch_account(&other.0, json!({"label": "renamed"}))
        .await
        .unwrap();

    assert!(
        surface.router().cooldown(&cooling).is_some(),
        "the rebuild forgot the account's cooldown"
    );
}
