//! The router: resolve, select, admit, call, fail over (PRD §5.8, §5.9).
//!
//! Everything hot lives in memory behind atomic snapshots. `onebridge` owns persistence and
//! pushes account, quota and catalog snapshots in; status changes go back out as events.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use arc_swap::ArcSwap;
use futures::StreamExt;
use ob_core::{
    Account, AccountId, AccountLease, AccountStatus, ChatError, ChatEvent, ChatRequest, Event,
    EventSink, EventStream, Kind, Level, Model, Provider, Quota,
};
use serde_json::json;
use tokio::time::Instant;

use crate::{
    admission::{self, Admission, AdmitError},
    catalog::{Catalog, CatalogEntry},
    config::{ProviderPolicy, RouterConfig, Strategy},
    resolve::{self, Entry, ProviderIds, Target},
    runtime::{FailureSnapshot, Runtime, StatusChange, View, lock, now_ms},
    stream::{self, Routed},
};

/// Which accounts a request may use. `ob-server` maps API key scopes to this (PRD §5.8 step 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountFilter {
    Any,
    Group(String),
    Account(AccountId),
}

#[derive(Default)]
struct Snapshot {
    accounts: Vec<Arc<Runtime>>,
    by_id: HashMap<AccountId, Arc<Runtime>>,
}

struct ProviderEntry {
    provider: Arc<dyn Provider>,
}

struct Affinity {
    account: AccountId,
    at: Instant,
}

/// Model resolution, account selection, admission and failover. One instance per process.
pub struct Router {
    config: RouterConfig,
    providers: Vec<ProviderEntry>,
    provider_ids: ProviderIds,
    accounts: ArcSwap<Snapshot>,
    catalog: ArcSwap<Catalog>,
    events: Arc<dyn EventSink>,
    lease: Option<Arc<dyn AccountLease>>,
    /// Round-robin position per provider, an index into the account snapshot.
    cursors: Vec<AtomicUsize>,
    /// Conversation → account that served it last, so a conversation keeps its cache hit.
    affinity: Mutex<HashMap<String, Affinity>>,
}

impl Router {
    pub fn new(
        config: RouterConfig,
        providers: Vec<Arc<dyn Provider>>,
        events: Arc<dyn EventSink>,
        lease: Option<Arc<dyn AccountLease>>,
    ) -> Self {
        let mut provider_ids = ProviderIds::new();
        let mut entries = Vec::with_capacity(providers.len());
        for (index, provider) in providers.into_iter().enumerate() {
            provider_ids
                .entry(provider.id().to_string())
                .or_insert(index);
            entries.push(ProviderEntry { provider });
        }
        let cursors = (0..entries.len()).map(|_| AtomicUsize::new(0)).collect();
        Self {
            config,
            providers: entries,
            provider_ids,
            accounts: ArcSwap::from_pointee(Snapshot::default()),
            catalog: ArcSwap::from_pointee(Catalog::default()),
            events,
            lease,
            cursors,
            affinity: Mutex::new(HashMap::new()),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Snapshots pushed in by `onebridge`
    // -----------------------------------------------------------------------------------------

    /// Replace the account list. Runtime gates of accounts that still exist (cooldowns, quota
    /// tokens, TTFT EWMA) survive; the store stays the source of truth for status and fields.
    pub fn set_accounts(&self, accounts: Vec<Account>) {
        let now = Instant::now();
        let current = self.accounts.load();
        let mut next = Vec::with_capacity(accounts.len());
        let mut by_id = HashMap::new();
        for (order, account) in accounts.into_iter().enumerate() {
            let id = account.id.clone();
            let existing = current
                .by_id
                .get(&id)
                .filter(|runtime| runtime.provider == account.provider)
                .cloned();
            let runtime = match existing {
                Some(runtime) => {
                    runtime.update(&account);
                    runtime.set_order(order);
                    runtime
                }
                None => {
                    let policy = self.config.policy_for(&account.provider);
                    Arc::new(Runtime::new(account, policy.concurrency, order, now))
                }
            };
            by_id.insert(id, Arc::clone(&runtime));
            next.push(runtime);
        }
        // Providers without accounts (the free lane) serve one shared account.
        for entry in &self.providers {
            let Some(account) = entry.provider.shared_account() else {
                continue;
            };
            if by_id.contains_key(&account.id) {
                continue;
            }
            let policy = self.config.policy_for(&account.provider);
            let runtime = Arc::new(Runtime::new(
                account.clone(),
                policy.concurrency,
                next.len(),
                now,
            ));
            by_id.insert(account.id.clone(), Arc::clone(&runtime));
            next.push(runtime);
        }
        self.accounts.store(Arc::new(Snapshot {
            accounts: next,
            by_id,
        }));
    }

    /// Replace one provider's catalog (`models()` result, `onebridge` upserts it separately).
    pub fn set_catalog(&self, provider: &str, models: Vec<Model>) {
        let mut catalog: Catalog = (*self.catalog.load()).as_ref().clone();
        catalog.set(provider, models);
        self.catalog.store(Arc::new(catalog));
    }

    /// Push the latest quota snapshot of one account.
    pub fn set_quota(&self, account: &AccountId, quota: Quota) {
        if let Some(runtime) = self.accounts.load().by_id.get(account) {
            runtime.set_quota(quota);
        }
    }

    /// Public ids for `/v1/models`: `<provider>/<model>`, sorted.
    pub fn catalog(&self) -> Vec<CatalogEntry> {
        self.catalog.load().entries()
    }

    // -----------------------------------------------------------------------------------------
    // Resolve and route
    // -----------------------------------------------------------------------------------------

    /// `Entry::V1` accepts `<provider>/<model>` and the old client prefixes (PRD §5.9);
    /// `Entry::Provider` accepts the bare upstream id, as 9router sends it to `/p/<provider>`.
    pub fn resolve(&self, entry: Entry, model_id: &str) -> Result<Target, ChatError> {
        resolve::resolve(&entry, model_id, &self.config, &self.provider_ids)
    }

    /// Admit an account and start the answer. Returns once the first delta arrived, so a
    /// failure before that point (up to `max_attempts` accounts) is still a plain error that
    /// `ob-server` can map to a JSON status; a failure after it is forwarded on the stream.
    pub async fn chat(
        &self,
        target: &Target,
        filter: &AccountFilter,
        mut request: ChatRequest,
    ) -> Result<Routed, ChatError> {
        let Some(provider) = self.provider(&target.provider) else {
            return Err(ChatError::new(
                Kind::Unsupported,
                format!("provider `{}` is not configured", target.provider),
            )
            .with_code("provider_not_available"));
        };
        let policy = self.config.policy_for(&target.provider);
        if !policy.passthrough && !self.catalog.load().has(&target.provider, &target.model) {
            return Err(ChatError::new(
                Kind::Unsupported,
                format!("model `{}` is not in the provider catalog", target.model),
            )
            .with_code("model_not_found"));
        }
        request.model = target.model.clone();
        let deadline = Instant::now() + policy.queue_wait;
        let mut tried: Vec<AccountId> = Vec::new();
        let mut last_error: Option<ChatError> = None;
        let mut recorded: Vec<RecordedCooldown> = Vec::new();
        let mut stall = StallTracker::default();
        let mut attempts = 0usize;

        while attempts < self.config.max_attempts.max(1) {
            let admission = match self
                .next_admission(
                    target,
                    filter,
                    &policy,
                    &tried,
                    deadline,
                    request.conversation_key.as_deref(),
                )
                .await
            {
                Ok(admission) => admission,
                // Local gate rejections and exhausted candidates never hide the last real
                // upstream failure.
                Err(error) => return Err(last_error.unwrap_or(error)),
            };
            let account = admission.runtime.account();
            let account_id = account.id.clone();
            tried.push(account_id.clone());
            attempts += 1;
            self.advance_cursor(&target.provider, admission.runtime.order());

            let stream = match provider.chat(&account, request.clone()).await {
                Ok(stream) => stream,
                Err(error) => {
                    self.record_failure(&admission, &target.model, &error, &mut recorded);
                    if !error.fails_over_account() {
                        return Err(error);
                    }
                    if stall.record(&account_id, &error) {
                        rollback_stalls(&recorded);
                        return Err(error);
                    }
                    last_error = Some(error);
                    continue;
                }
            };

            match first_commit(stream).await {
                Ok((prefix, rest)) => {
                    admission.runtime.mark_served(&target.model, Instant::now());
                    self.remember_affinity(request.conversation_key.as_deref(), &account_id);
                    return Ok(Routed {
                        provider: target.provider.clone(),
                        account: account_id,
                        model: target.model.clone(),
                        attempts,
                        stream: stream::committed(prefix, rest, admission.into_permit()),
                    });
                }
                Err(error) => {
                    self.record_failure(&admission, &target.model, &error, &mut recorded);
                    if !error.fails_over_account() {
                        return Err(error);
                    }
                    if stall.record(&account_id, &error) {
                        rollback_stalls(&recorded);
                        return Err(error);
                    }
                    last_error = Some(error);
                    continue;
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ChatError::new(Kind::RateLimit, "all attempts used").with_code("rate_limited")
        }))
    }

    fn provider(&self, id: &str) -> Option<Arc<dyn Provider>> {
        let index = *self.provider_ids.get(id)?;
        Some(Arc::clone(&self.providers[index].provider))
    }

    /// Select and admit one account. Every ready account is tried without blocking first,
    /// which is how a concurrency-1 provider lands on an idle account instead of queueing
    /// behind a busy one; only then does the request wait in one bounded queue (PRD §5.9).
    async fn next_admission(
        &self,
        target: &Target,
        filter: &AccountFilter,
        policy: &ProviderPolicy,
        tried: &[AccountId],
        deadline: Instant,
        conversation: Option<&str>,
    ) -> Result<Admission, ChatError> {
        let now = Instant::now();
        let snapshot = self.accounts.load_full();
        let catalog = self.catalog.load();
        let free_unlimited = catalog
            .model(&target.provider, &target.model)
            .and_then(|model| model.caps.flags.get("free_unlimited"))
            == Some(&serde_json::Value::Bool(true));

        let mut ready: Vec<(Arc<Runtime>, View)> = Vec::new();
        let mut blocks = Vec::new();
        let mut in_scope = false;
        for runtime in &snapshot.accounts {
            if runtime.provider != target.provider {
                continue;
            }
            let account = runtime.account();
            if !matches_filter(filter, &account) {
                continue;
            }
            in_scope = true;
            let leased = self
                .lease
                .as_ref()
                .is_some_and(|lease| lease.is_leased(&account.id));
            if leased {
                blocks.push(Block::Leased);
                continue;
            }
            let view = runtime.view(&target.model, free_unlimited, policy.min_interval, now);
            if view.status != AccountStatus::Active {
                blocks.push(Block::Status(view.status));
                continue;
            }
            if let Some(until) = view.cooldown_until {
                blocks.push(Block::Cooldown(until));
                continue;
            }
            if let Some(reset_at_ms) = view.quota_reset_ms {
                blocks.push(Block::Quota(reset_at_ms));
                continue;
            }
            ready.push((Arc::clone(runtime), view));
        }
        if !in_scope {
            return Err(scope_error(filter));
        }

        self.sort_candidates(
            &target.provider,
            policy,
            &mut ready,
            snapshot.accounts.len(),
            now,
        );
        if let Some(key) = conversation
            && let Some(preferred) = self.affinity_account(key, now)
            && let Some(index) = ready
                .iter()
                .position(|(runtime, _)| runtime.account().id == preferred)
        {
            let preferred = ready.remove(index);
            ready.insert(0, preferred);
        }
        ready.retain(|(runtime, _)| !tried.contains(&runtime.account().id));

        if ready.is_empty() {
            return Err(blocks_error(&blocks, policy));
        }

        let mut failures: Vec<(Arc<Runtime>, AdmitError)> = Vec::with_capacity(ready.len());
        for (runtime, _) in &ready {
            match admission::try_admit(runtime, policy) {
                Ok(admission) => return Ok(admission),
                Err(error) => failures.push((Arc::clone(runtime), error)),
            }
        }
        // Queue on the first account that is only waiting for a slot or the minimum gap.
        // RPM exhaustion is a 429, not a queue: the bucket refills on its own schedule, so
        // holding a request for 30 s only to fail the token check is wasted latency.
        let mut queue_head: Option<&Arc<Runtime>> = None;
        let mut rpm_retry: Option<Duration> = None;
        for (runtime, _) in &failures {
            if let Some(rpm) = policy.rpm
                && let Some(wait) = runtime.rpm_retry_after(rpm, now)
            {
                rpm_retry = Some(rpm_retry.map_or(wait, |current| current.min(wait)));
                continue;
            }
            queue_head = Some(runtime);
            break;
        }
        if let Some(runtime) = queue_head {
            return admission::queue_admit(runtime, policy, deadline)
                .await
                .map_err(admit_error);
        }
        let retry_after = rpm_retry
            .or_else(|| failures.iter().map(|(_, error)| error.retry_after()).min())
            .unwrap_or(policy.queue_wait);
        Err(ChatError::new(
            Kind::RateLimit,
            "every candidate account is out of RPM tokens",
        )
        .with_code("rpm_limit")
        .with_retry_after(retry_after))
    }

    fn sort_candidates(
        &self,
        provider: &str,
        policy: &ProviderPolicy,
        ready: &mut [(Arc<Runtime>, View)],
        total: usize,
        now: Instant,
    ) {
        let total = total.max(1);
        let cursor = self.cursor(provider) % total;
        let distance = |order: usize| (order + total - cursor % total) % total;
        match policy.strategy {
            Strategy::Rotate => ready.sort_by_key(|(_, view)| distance(view.order)),
            Strategy::Lru => ready.sort_by(|a, b| {
                a.1.last_used
                    .cmp(&b.1.last_used)
                    .then_with(|| distance(a.1.order).cmp(&distance(b.1.order)))
            }),
            Strategy::FillFirst => ready.sort_by(|a, b| {
                let key = |view: &View| {
                    let failed = view.last_fail.is_some_and(|at| {
                        now.duration_since(at) < self.config.fill_first_fail_demotion
                    });
                    // Idle accounts first so a busy primary borrows a sibling; a recently
                    // failed account loses to an idle one but not to a busy one (gsb rank).
                    (!view.startable, failed, view.order)
                };
                key(&a.1).cmp(&key(&b.1))
            }),
            Strategy::Priority => ready.sort_by(|a, b| {
                b.1.priority
                    .cmp(&a.1.priority)
                    .then_with(|| distance(a.1.order).cmp(&distance(b.1.order)))
            }),
        }
    }

    fn cursor(&self, provider: &str) -> usize {
        self.provider_ids
            .get(provider)
            .map_or(0, |index| self.cursors[*index].load(Ordering::Relaxed))
    }

    fn advance_cursor(&self, provider: &str, order: usize) {
        let Some(index) = self.provider_ids.get(provider).copied() else {
            return;
        };
        let total = self.accounts.load().accounts.len().max(1);
        self.cursors[index].store((order + 1) % total, Ordering::Relaxed);
    }

    fn affinity_account(&self, key: &str, now: Instant) -> Option<AccountId> {
        let affinity = lock(&self.affinity);
        affinity
            .get(key)
            .filter(|cached| now.duration_since(cached.at) < self.config.session_affinity)
            .map(|cached| cached.account.clone())
    }

    fn remember_affinity(&self, key: Option<&str>, account: &AccountId) {
        let Some(key) = key else {
            return;
        };
        let now = Instant::now();
        let mut affinity = lock(&self.affinity);
        if affinity.len() >= 4096 {
            affinity
                .retain(|_, cached| now.duration_since(cached.at) < self.config.session_affinity);
            if affinity.len() >= 4096 {
                affinity.clear();
            }
        }
        affinity.insert(
            key.to_string(),
            Affinity {
                account: account.clone(),
                at: now,
            },
        );
    }

    fn record_failure(
        &self,
        admission: &Admission,
        model: &str,
        error: &ChatError,
        recorded: &mut Vec<RecordedCooldown>,
    ) {
        let (snapshot, change) = admission.runtime.apply_failure(
            model,
            error,
            &self.config.cooldown_ladder,
            self.config.rate_limit_max,
            Instant::now(),
        );
        if let Some(snapshot) = snapshot {
            recorded.push(RecordedCooldown {
                kind: error.kind,
                snapshot,
            });
        }
        if let Some(change) = change {
            self.emit_status(&admission.runtime, change, error);
        }
    }

    fn emit_status(&self, runtime: &Runtime, change: StatusChange, error: &ChatError) {
        let account = runtime.account();
        self.events.emit(Event {
            ts_ms: now_ms(),
            level: Level::Warn,
            kind: "account.status".to_string(),
            provider: Some(runtime.provider.clone()),
            account_id: Some(account.id.clone()),
            request_id: None,
            message: format!(
                "account {} -> {:?} after {}",
                account.name,
                change.to,
                error.envelope_code()
            ),
            data: json!({
                "from": change.from,
                "to": change.to,
                "reason": error.envelope_code(),
            }),
        });
    }
}

#[derive(Clone, Copy, Debug)]
enum Block {
    Status(AccountStatus),
    Cooldown(Instant),
    Quota(i64),
    Leased,
}

fn matches_filter(filter: &AccountFilter, account: &Account) -> bool {
    match filter {
        AccountFilter::Any => true,
        AccountFilter::Group(group) => account.group.as_deref() == Some(group.as_str()),
        AccountFilter::Account(id) => &account.id == id,
    }
}

fn scope_error(filter: &AccountFilter) -> ChatError {
    match filter {
        AccountFilter::Account(id) => ChatError::new(
            Kind::BadRequest,
            format!("this api key cannot use account {}", id.0),
        )
        .with_code("scope_denied"),
        AccountFilter::Group(group) => ChatError::new(
            Kind::BadRequest,
            format!("this api key cannot use group `{group}`"),
        )
        .with_code("scope_denied"),
        AccountFilter::Any => {
            ChatError::new(Kind::Auth, "no accounts are configured for this provider")
                .with_code("no_active_account")
        }
    }
}

/// Best explanation for "no candidate is ready". Quota first, then a cooling account, then
/// accounts that cannot serve at all.
fn blocks_error(blocks: &[Block], policy: &ProviderPolicy) -> ChatError {
    let now_ms_value = now_ms();
    let quota = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Quota(reset) => Some(*reset),
            _ => None,
        })
        .filter(|reset| *reset > now_ms_value)
        .min();
    if let Some(reset) = quota {
        return ChatError::new(Kind::Quota, "every account is out of quota for this model")
            .with_code("quota_exhausted")
            .with_retry_after(Duration::from_millis((reset - now_ms_value) as u64));
    }
    let now = Instant::now();
    let cooldown = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Cooldown(until) => Some(until.saturating_duration_since(now)),
            _ => None,
        })
        .min();
    if let Some(retry_after) = cooldown {
        return ChatError::new(
            Kind::RateLimit,
            "every account is cooling down for this model",
        )
        .with_code("account_cooling")
        .with_retry_after(retry_after.max(Duration::from_millis(1)));
    }
    let statuses: Vec<AccountStatus> = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Status(status) => Some(*status),
            _ => None,
        })
        .collect();
    if statuses
        .iter()
        .any(|status| matches!(status, AccountStatus::Cooling | AccountStatus::Degraded))
    {
        return ChatError::new(Kind::RateLimit, "every account is cooling down")
            .with_code("account_cooling")
            .with_retry_after(policy.queue_wait);
    }
    ChatError::new(Kind::Auth, "no active account can serve this model")
        .with_code("no_active_account")
}

fn admit_error(error: AdmitError) -> ChatError {
    ChatError::new(error.kind(), "candidate account stayed busy")
        .with_code(error.code())
        .with_retry_after(error.retry_after())
}

struct RecordedCooldown {
    kind: Kind,
    snapshot: FailureSnapshot,
}

fn rollback_stalls(recorded: &[RecordedCooldown]) {
    for recorded in recorded {
        if recorded.kind == Kind::Upstream {
            recorded.snapshot.rollback();
        }
    }
}

/// Two distinct accounts failing with `Kind::Upstream` in one request means the conversation
/// is the problem, not the accounts: return that failure instead of punishing a third account
/// (PRD §5.9 stall tracker).
#[derive(Default)]
struct StallTracker {
    upstream_accounts: Vec<AccountId>,
}

impl StallTracker {
    fn record(&mut self, account: &AccountId, error: &ChatError) -> bool {
        if error.kind != Kind::Upstream {
            return false;
        }
        if !self.upstream_accounts.iter().any(|tried| tried == account) {
            self.upstream_accounts.push(account.clone());
        }
        self.upstream_accounts.len() >= 2
    }
}

/// Poll until the first event that is not `Start`. That event is the commit point: from then
/// on the answer belongs to the client and the router never switches accounts.
async fn first_commit(mut stream: EventStream) -> Result<(Vec<ChatEvent>, EventStream), ChatError> {
    let mut prefix = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => {
                let committed = !matches!(event, ChatEvent::Start { .. });
                prefix.push(event);
                if committed {
                    return Ok((prefix, stream));
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(
        ChatError::new(Kind::Upstream, "upstream stream ended before answering")
            .with_code("upstream_empty_stream"),
    )
}
