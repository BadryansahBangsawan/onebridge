//! The `request.commit` event says where a failover request's routing time went: every
//! attempt's admission (`select_ms`, its queue part `queued_ms`), the attempts that failed over
//! (`failed_attempts_ms`) and the serving provider call (`upstream_ms`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    net::SocketAddr,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
};
use ob_core::{
    Account, ChatError, ChatEvent, ChatRequest, EventStream, FinishReason, Kind, Model, Provider,
    Quota, Secret,
};
use ob_router::{ProviderPolicy, RouterConfig, Strategy};
use ob_server::{
    AppState, EventBus, ServerConfig,
    surface::{Assembly, BuiltinProvider, Surface},
};
use ob_store::{MasterKey, MasterKeySource, NewAccount, Scope, Store};
use serde_json::json;
use tower::ServiceExt;

const FAILED_ATTEMPT: Duration = Duration::from_millis(60);

/// Account `first` fails after a short wait; `second` answers.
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
        if account.name == "first" {
            tokio::time::sleep(FAILED_ATTEMPT).await;
            return Err(ChatError::new(Kind::Upstream, "upstream answered 502")
                .with_code("upstream_error")
                .with_status(502));
        }
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(ChatEvent::Start {
                served_model: request.model,
            }),
            Ok(ChatEvent::Delta("hi".to_string())),
            Ok(ChatEvent::Done(FinishReason::Stop)),
        ])))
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

#[tokio::test]
async fn a_failover_commit_reports_select_queue_and_failed_attempt_time() {
    let dir = tempfile::tempdir().unwrap();
    let key =
        MasterKey::load_or_create(MasterKeySource::File(&dir.path().join("master.key"))).unwrap();
    let store = Store::open(&dir.path().join("onebridge.db"), key).unwrap();
    for name in ["first", "second"] {
        store.upsert_account(new_account(name)).unwrap();
    }
    let config = RouterConfig::default().with_policy(
        "fake",
        ProviderPolicy {
            strategy: Strategy::FillFirst,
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
    let (_, token) = store.create_api_key("test", vec![Scope::Pool]).unwrap();
    let events = EventBus::new(store.clone(), 64);
    let mut commits = events.subscribe();
    let app = ob_server::app(AppState {
        store: store.clone(),
        events,
        config: Arc::new(ServerConfig {
            bind: "127.0.0.1:20140".parse().unwrap(),
            admin_key: None,
            cf_access: None,
            body_limit: 1024 * 1024,
            browser_login: false,
            host_name: "test-host".to_string(),
            public_api: false,
        }),
        ready: Arc::new(AtomicBool::new(true)),
        surface,
    });

    let body = json!({
        "model": "fake/m",
        "stream": false,
        "messages": [{"role": "user", "content": "hi"}],
    });
    let mut request = Request::post("/v1/chat/completions")
        .header(header::HOST, "127.0.0.1:20140")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", token.expose_str().unwrap()),
        )
        .body(Body::from(body.to_string()))
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5000".parse::<SocketAddr>().unwrap()));
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let commit = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = commits.recv().await.expect("the bus stays open");
            if event.kind == "request.commit" {
                break event;
            }
        }
    })
    .await
    .expect("a request.commit event");
    let field = |name: &str| {
        commit.data[name]
            .as_u64()
            .unwrap_or_else(|| panic!("commit lacks {name}: {}", commit.data))
    };
    assert_eq!(field("attempts"), 2, "{}", commit.data);
    let failed = field("failed_attempts_ms");
    assert!(
        failed >= FAILED_ATTEMPT.as_millis() as u64,
        "{}",
        commit.data
    );
    assert!(field("queued_ms") <= field("select_ms"));
    assert!(
        field("select_ms") + failed + field("upstream_ms") <= field("route_ms"),
        "the parts cannot exceed the routing time: {}",
        commit.data
    );
}
