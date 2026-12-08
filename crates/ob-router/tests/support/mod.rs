//! Shared test helpers. Not a test binary: `tests/support/mod.rs`.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::StreamExt;
use ob_core::{
    Account, AccountId, AccountStatus, ChatEvent, ChatRequest, Event, EventSink, Kind, Model,
    Provider, Quota, Secret,
};
use ob_router::{Router, RouterConfig};

pub fn account(id: &str, provider: &str) -> Account {
    Account {
        id: AccountId(id.to_string()),
        provider: provider.to_string(),
        name: id.to_string(),
        label: None,
        group: None,
        plan: None,
        priority: 0,
        status: AccountStatus::Active,
        proxy_url: None,
        secret: Secret::new(format!("secret-{id}")),
        meta: serde_json::Value::Null,
    }
}

#[derive(Default)]
pub struct RecordingSink {
    events: Mutex<Vec<Event>>,
}

impl EventSink for RecordingSink {
    fn emit(&self, event: Event) {
        lock(&self.events).push(event);
    }
}

impl RecordingSink {
    pub fn events(&self) -> Vec<Event> {
        lock(&self.events).clone()
    }

    pub fn status_events(&self) -> Vec<Event> {
        self.events()
            .into_iter()
            .filter(|e| e.kind == "account.status")
            .collect()
    }
}

#[derive(Clone)]
pub struct Counting {
    inner: ob_core::testkit::FakeProvider,
    calls: Arc<Mutex<Vec<(AccountId, String)>>>,
}

impl Counting {
    pub fn new(id: &str) -> Self {
        Self {
            inner: ob_core::testkit::FakeProvider::new(id),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn fake(&self) -> &ob_core::testkit::FakeProvider {
        &self.inner
    }

    pub fn calls(&self) -> Vec<(AccountId, String)> {
        lock(&self.calls).clone()
    }

    pub fn called_accounts(&self) -> Vec<AccountId> {
        self.calls().into_iter().map(|(id, _)| id).collect()
    }
}

#[async_trait]
impl Provider for Counting {
    fn id(&self) -> &str {
        self.inner.id()
    }

    async fn models(&self, acc: &Account) -> Result<Vec<Model>, ob_core::ChatError> {
        self.inner.models(acc).await
    }

    async fn chat(
        &self,
        acc: &Account,
        req: ChatRequest,
    ) -> Result<ob_core::EventStream, ob_core::ChatError> {
        lock(&self.calls).push((acc.id.clone(), req.model.clone()));
        self.inner.chat(acc, req).await
    }

    async fn quota(&self, acc: &Account) -> Result<Quota, ob_core::ChatError> {
        self.inner.quota(acc).await
    }
}

pub fn router(
    providers: Vec<Arc<dyn Provider>>,
    accounts: Vec<Account>,
) -> (Arc<Router>, Arc<RecordingSink>) {
    router_with(RouterConfig::default(), providers, accounts)
}

pub fn router_with(
    config: RouterConfig,
    providers: Vec<Arc<dyn Provider>>,
    accounts: Vec<Account>,
) -> (Arc<Router>, Arc<RecordingSink>) {
    let sink = Arc::new(RecordingSink::default());
    let events: Arc<dyn EventSink> = Arc::clone(&sink) as Arc<dyn EventSink>;
    let router = Arc::new(Router::new(config, providers, events, None));
    router.set_accounts(accounts);
    (router, sink)
}

pub async fn collect(
    mut stream: ob_core::EventStream,
) -> Vec<Result<ChatEvent, ob_core::ChatError>> {
    use futures::StreamExt;
    let mut items = Vec::new();
    while let Some(item) = stream.next().await {
        items.push(item);
    }
    items
}

pub fn kinds(items: &[Result<ChatEvent, ob_core::ChatError>]) -> Vec<Kind> {
    items
        .iter()
        .filter_map(|i| i.as_ref().err().map(|e| e.kind))
        .collect()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// One account's scripted answer.
type Script = Vec<Result<ChatEvent, ob_core::ChatError>>;

/// A provider that lets every test script a different outcome per account. The router is the
/// seam under test, so the upstream fake only needs to produce events and errors on demand.
#[derive(Clone)]
pub struct Scripted {
    id: String,
    scripts: Arc<Mutex<std::collections::HashMap<AccountId, Script>>>,
    held: Arc<Mutex<std::collections::HashSet<AccountId>>>,
    delays: Arc<Mutex<std::collections::HashMap<AccountId, std::time::Duration>>>,
    shared: Arc<Mutex<Option<Account>>>,
    calls: Arc<Mutex<Vec<(AccountId, String)>>>,
}

impl Scripted {
    pub fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            scripts: Arc::new(Mutex::new(std::collections::HashMap::new())),
            held: Arc::new(Mutex::new(std::collections::HashSet::new())),
            delays: Arc::new(Mutex::new(std::collections::HashMap::new())),
            shared: Arc::new(Mutex::new(None)),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Spend time inside the provider call itself, as a slow upstream does.
    pub fn delay(&self, account: &str, delay: std::time::Duration) {
        lock(&self.delays).insert(AccountId(account.to_string()), delay);
    }

    /// Keep the account's stream open after its scripted events, holding its slot.
    pub fn hold(&self, account: &str) {
        lock(&self.held).insert(AccountId(account.to_string()));
    }

    pub fn release(&self, account: &str) {
        lock(&self.held).remove(&AccountId(account.to_string()));
    }

    /// The free lane serves without account rows; the provider hands the router one account.
    pub fn with_shared(mut self, account: Account) -> Self {
        self.shared = Arc::new(Mutex::new(Some(account)));
        self
    }

    /// Replace the account's answer. `Err` items are yielded on the stream (pre-commit when
    /// no delta came before them).
    pub fn script(&self, account: &str, items: Script) {
        lock(&self.scripts).insert(AccountId(account.to_string()), items);
    }

    pub fn ok(&self, account: &str) {
        self.script(
            account,
            vec![
                Ok(ChatEvent::Start {
                    served_model: "m".to_string(),
                }),
                Ok(ChatEvent::Delta("hi".to_string())),
                Ok(ChatEvent::Done(ob_core::FinishReason::Stop)),
            ],
        );
    }

    pub fn error(&self, account: &str, error: ob_core::ChatError) {
        self.script(
            account,
            vec![
                Ok(ChatEvent::Start {
                    served_model: "m".to_string(),
                }),
                Err(error),
            ],
        );
    }

    pub fn called_accounts(&self) -> Vec<AccountId> {
        lock(&self.calls)
            .clone()
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    }

    /// Every `(account, requested model)` the router dialled, in order.
    pub fn calls(&self) -> Vec<(AccountId, String)> {
        lock(&self.calls).clone()
    }
}

#[async_trait]
impl Provider for Scripted {
    fn id(&self) -> &str {
        &self.id
    }

    async fn models(&self, _acc: &Account) -> Result<Vec<Model>, ob_core::ChatError> {
        Ok(Vec::new())
    }

    async fn chat(
        &self,
        acc: &Account,
        req: ChatRequest,
    ) -> Result<ob_core::EventStream, ob_core::ChatError> {
        lock(&self.calls).push((acc.id.clone(), req.model.clone()));
        let delay = lock(&self.delays).get(&acc.id).copied();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        let items = lock(&self.scripts)
            .get(&acc.id)
            .cloned()
            .unwrap_or_else(|| {
                vec![
                    Ok(ChatEvent::Start {
                        served_model: req.model,
                    }),
                    Ok(ChatEvent::Delta("hi".to_string())),
                    Ok(ChatEvent::Done(ob_core::FinishReason::Stop)),
                ]
            });
        if lock(&self.held).contains(&acc.id) {
            return Ok(Box::pin(
                futures::stream::iter(items).chain(futures::stream::pending()),
            ));
        }
        Ok(Box::pin(futures::stream::iter(items)))
    }

    async fn quota(&self, _acc: &Account) -> Result<Quota, ob_core::ChatError> {
        Ok(Quota::default())
    }

    fn shared_account(&self) -> Option<Account> {
        lock(&self.shared).clone()
    }
}
