//! The router: resolve, select, admit, call, fail over (PRD §5.8, §5.9).
//!
//! Everything hot lives in memory behind atomic snapshots. `onebridge` owns persistence and
//! pushes account, quota and catalog snapshots in; status changes go back out as events.

use std::{
    collections::{HashMap, HashSet},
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
    EventSink, EventStream, Kind, Level, Model, Provider, Quota, stages::Stages,
};
use serde_json::json;
use tokio::time::Instant;

use crate::{
    PROBE_EXTRA, REQUEST_ID_EXTRA,
    admission::{self, Admission, AdmitError},
    alias::{Alias, AliasKind, Aliases},
    auto::{
        AUTO_CHAIN_LEN, AUTO_PROVIDER, AUTO_REFRESH, AutoChain, AutoProfile, ModelStats,
        auto_error, compare_candidates, model_meets, provider_allowed, score,
    },
    catalog::{Catalog, CatalogEntry},
    combo::{Combo, ComboChain, ComboSet, Rotations},
    config::{ProviderPolicy, RouterConfig, Strategy},
    policy::{ErrorClass, FailoverPolicy, class_of},
    resolve::{self, COMBO_PROVIDER, Entry, ProviderIds, Target},
    runtime::{Cooling, FailureSnapshot, Runtime, StatusChange, View, lock, now_ms},
    stream::{self, Routed},
};

/// Applies the owner's system prompt for the model an attempt is about to use (PRD §5.16).
///
/// Called inside the router, after the attempt's provider and model are known and before the
/// provider call, so a combo or a failover step gets its own model's prompt. `requested` is
/// the target the client asked for (`combo:*`, `auto/*`, or the plain model target).
pub trait PromptHook: Send + Sync {
    /// Mutates the request and returns `(prompt_id, version)` when a prompt was applied.
    fn prepare(
        &self,
        request: &mut ChatRequest,
        requested: &Target,
        target: &Target,
    ) -> Option<(String, i64)>;
}

/// Which accounts a request may use. `ob-server` maps API key scopes to this (PRD §5.8 step 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountFilter {
    Any,
    Group(String),
    Account(AccountId),
    /// Every account in any of these groups, plus these accounts (multi-scope API keys).
    Scopes {
        groups: Vec<String>,
        accounts: Vec<AccountId>,
    },
}

#[derive(Default)]
struct Snapshot {
    accounts: Vec<Arc<Runtime>>,
    by_id: HashMap<AccountId, Arc<Runtime>>,
}

struct ProviderEntry {
    provider: Arc<dyn Provider>,
}

#[derive(Clone)]
struct Affinity {
    account: AccountId,
    at: Instant,
}

/// One group's active account under the `sticky` strategy, plus the automatic switches it has
/// used this hour (PRD §5.9: at most two).
#[derive(Clone)]
struct StickyState {
    account: AccountId,
    switches: Vec<Instant>,
}

/// A provider-wide or egress-wide pause opened by an upstream account-limit code.
#[derive(Clone)]
struct Pause {
    until: Instant,
    code: String,
}

/// An account's cooldown as the dashboard shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountCooldown {
    /// When it clears, epoch ms.
    pub until_ms: i64,
    /// The upstream error code that opened it, when the provider sent one.
    pub reason: Option<String>,
    /// The model it holds back; `None` for an account-wide cooldown.
    pub model: Option<String>,
}

/// Model resolution, account selection, admission and failover. One instance per process.
pub struct Router {
    config: RouterConfig,
    providers: Vec<ProviderEntry>,
    provider_ids: ProviderIds,
    accounts: ArcSwap<Snapshot>,
    catalog: ArcSwap<Catalog>,
    /// Legacy prefixes plus every prefix alias; one snapshot per request.
    aliases: ArcSwap<Aliases>,
    combos: ArcSwap<ComboSet>,
    /// Global account-failover policy (dashboard v3 A3); the dashboard changes it live.
    failover: ArcSwap<FailoverPolicy>,
    /// `(provider, model)` pairs the catalog marks `gone`; combo steps naming them are skipped.
    gone: ArcSwap<HashSet<(String, String)>>,
    /// `(provider, model)` pairs the health sweep hides from the published lists and `auto/*`.
    hidden: ArcSwap<HashSet<(String, String)>>,
    /// Listed models that fail the stable rule (docs/specs/stable-models.md): left out of
    /// [`Router::listed_catalog`] only, never out of routing or `auto/*`.
    unstable: ArcSwap<HashSet<(String, String)>>,
    /// Models the owner removed (docs/specs/remove-model.md): refused even with passthrough.
    removed: ArcSwap<HashSet<(String, String)>>,
    rotations: Rotations,
    /// `provider + group_name` → active account.
    sticky: Mutex<HashMap<String, StickyState>>,
    /// `global_cap`: no account of the provider is tried until the reset (PRD §5.6.1).
    provider_pauses: Mutex<HashMap<String, Pause>>,
    /// `ip_blocked`/`region_unavailable`: no account on the same egress until the reset.
    egress_pauses: Mutex<HashMap<(String, String), Pause>>,
    events: Arc<dyn EventSink>,
    lease: Option<Arc<dyn AccountLease>>,
    /// Round-robin position per provider, an index into the account snapshot.
    cursors: Vec<AtomicUsize>,
    /// FreePi conversation pins: a conversation is served by one account only, 24 h TTL.
    affinity: Mutex<HashMap<String, Affinity>>,
    /// Soft session affinity for every other provider (gsb parity): the account that served
    /// the conversation ranks first, 30 min TTL. Kept apart from `affinity` so neither class
    /// can evict the other's live pins.
    soft_affinity: Mutex<HashMap<String, Affinity>>,
    auto_profiles: ArcSwap<Vec<AutoProfile>>,
    model_stats: ArcSwap<HashMap<(String, String), ModelStats>>,
    /// `auto/<name>` chains, rebuilt from the snapshots at most once a minute (PRD §5.16).
    auto_chains: ArcSwap<AutoChains>,
    /// System-prompt resolver installed by `ob-server` (PRD §5.16).
    prompt_hook: ArcSwap<Option<Arc<dyn PromptHook>>>,
}

/// `auto/*` candidate chains plus when they were computed. `computed_at` is `None` until the
/// first build and after a profile change, so a new profile never waits for the refresh tick.
#[derive(Default)]
struct AutoChains {
    computed_at: Option<Instant>,
    chains: HashMap<String, AutoChain>,
}

impl Router {
    pub fn new(
        config: RouterConfig,
        providers: Vec<Arc<dyn Provider>>,
        events: Arc<dyn EventSink>,
        lease: Option<Arc<dyn AccountLease>>,
    ) -> Self {
        let max_attempts = config.max_attempts;
        let mut provider_ids = ProviderIds::new();
        let mut entries = Vec::with_capacity(providers.len());
        for (index, provider) in providers.into_iter().enumerate() {
            provider_ids
                .entry(provider.id().to_string())
                .or_insert(index);
            entries.push(ProviderEntry { provider });
        }
        let cursors = (0..entries.len()).map(|_| AtomicUsize::new(0)).collect();
        let aliases = Aliases {
            models: Default::default(),
            prefixes: config.prefixes.clone(),
        };
        Self {
            config,
            providers: entries,
            provider_ids,
            accounts: ArcSwap::from_pointee(Snapshot::default()),
            catalog: ArcSwap::from_pointee(Catalog::default()),
            aliases: ArcSwap::from_pointee(aliases),
            combos: ArcSwap::from_pointee(ComboSet::default()),
            failover: ArcSwap::from_pointee(FailoverPolicy::new(
                max_attempts,
                ErrorClass::ALL.to_vec(),
            )),
            gone: ArcSwap::from_pointee(HashSet::new()),
            hidden: ArcSwap::from_pointee(HashSet::new()),
            unstable: ArcSwap::from_pointee(HashSet::new()),
            removed: ArcSwap::from_pointee(HashSet::new()),
            rotations: Rotations::default(),
            sticky: Mutex::new(HashMap::new()),
            provider_pauses: Mutex::new(HashMap::new()),
            egress_pauses: Mutex::new(HashMap::new()),
            events,
            lease,
            cursors,
            affinity: Mutex::new(HashMap::new()),
            soft_affinity: Mutex::new(HashMap::new()),
            auto_profiles: ArcSwap::from_pointee(Vec::new()),
            model_stats: ArcSwap::from_pointee(HashMap::new()),
            auto_chains: ArcSwap::from_pointee(AutoChains::default()),
            prompt_hook: ArcSwap::from_pointee(None),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Snapshots pushed in by `onebridge`
    // -----------------------------------------------------------------------------------------

    /// The proxy URL the live snapshot holds for one account; the resolved egress a request
    /// will use right now.
    pub fn account_proxy(&self, id: &AccountId) -> Option<String> {
        self.accounts
            .load()
            .by_id
            .get(id)
            .and_then(|runtime| runtime.account().proxy_url.clone())
    }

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
                    runtime.resize(self.config.policy_for(&account.provider).concurrency);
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
            let existing = current
                .by_id
                .get(&account.id)
                .filter(|runtime| runtime.provider == account.provider)
                .cloned();
            let runtime = match existing {
                Some(runtime) => {
                    runtime.resize(policy.concurrency);
                    runtime.update(&account);
                    runtime.set_order(next.len());
                    runtime
                }
                None => Arc::new(Runtime::new(
                    account.clone(),
                    policy.concurrency,
                    next.len(),
                    now,
                )),
            };
            by_id.insert(account.id.clone(), Arc::clone(&runtime));
            next.push(runtime);
        }
        self.accounts.store(Arc::new(Snapshot {
            accounts: next,
            by_id,
        }));
    }

    /// Take over the in-memory state of the router this one replaces (an admin change rebuilds
    /// the router). Call before [`Router::set_accounts`]: account runtimes are reused, so a
    /// running stream keeps its concurrency permit counted and cooldowns, ladder steps, model
    /// misses, quota readings and TTFT averages survive; conversation pins, sticky groups,
    /// provider and egress pauses, round-robin and combo cursors carry over too. Copies, so
    /// requests still running on `old` stay consistent.
    pub fn inherit(&self, old: &Router) {
        self.accounts.store(old.accounts.load_full());
        for (id, index) in &self.provider_ids {
            if let Some(old_index) = old.provider_ids.get(id) {
                let cursor = old.cursors[*old_index].load(Ordering::Relaxed);
                self.cursors[*index].store(cursor, Ordering::Relaxed);
            }
        }
        let sticky = lock(&old.sticky).clone();
        *lock(&self.sticky) = sticky;
        let pauses = lock(&old.provider_pauses).clone();
        *lock(&self.provider_pauses) = pauses;
        let pauses = lock(&old.egress_pauses).clone();
        *lock(&self.egress_pauses) = pauses;
        let pins = lock(&old.affinity).clone();
        *lock(&self.affinity) = pins;
        let pins = lock(&old.soft_affinity).clone();
        *lock(&self.soft_affinity) = pins;
        self.rotations.copy_from(&old.rotations);
        self.model_stats.store(old.model_stats.load_full());
    }

    /// Replace one provider's catalog (`models()` result, `onebridge` upserts it separately).
    pub fn set_catalog(&self, provider: &str, models: Vec<Model>) {
        let mut catalog: Catalog = (*self.catalog.load()).as_ref().clone();
        catalog.set(provider, models);
        self.catalog.store(Arc::new(catalog));
    }

    /// Replace the alias table: model aliases plus prefix aliases (PRD §5.6.2). Prefix
    /// aliases add to the configured legacy prefixes; the snapshot swap is atomic per request.
    pub fn set_aliases(&self, aliases: Vec<Alias>) {
        let mut next = Aliases {
            models: Default::default(),
            prefixes: self.config.prefixes.clone(),
        };
        for alias in aliases {
            match alias.kind {
                AliasKind::Model => {
                    next.models.insert(alias.from, alias.to);
                }
                AliasKind::Prefix => {
                    next.prefixes.insert(alias.from, alias.to);
                }
            }
        }
        self.aliases.store(Arc::new(next));
    }

    /// Replace the global failover policy; the next request reads it without a rebuild
    /// (dashboard v3 A3).
    pub fn set_failover_policy(&self, policy: FailoverPolicy) {
        self.failover.store(Arc::new(policy));
    }

    pub fn failover_policy(&self) -> FailoverPolicy {
        self.failover.load_full().as_ref().clone()
    }

    /// Replace the combo chains (PRD §5.9 combo row). Combos without steps are dropped: a
    /// chain with no link cannot answer. Duplicate names keep the last row.
    pub fn set_combos(&self, combos: Vec<Combo>) {
        let mut next: Vec<Combo> = Vec::with_capacity(combos.len());
        for combo in combos {
            if combo.steps.is_empty() {
                continue;
            }
            match next.iter_mut().find(|existing| existing.name == combo.name) {
                Some(existing) => *existing = combo,
                None => next.push(combo),
            }
        }
        self.combos.store(Arc::new(next));
    }

    /// Catalog models that failed the health sweep or have not passed it yet (PRD §5.6.2).
    /// They stay routable; only the published lists and `auto/*` candidates leave them out.
    /// Models the owner removed: a request naming one is refused with 404 `model_not_found`,
    /// passthrough or not (docs/specs/remove-model.md).
    pub fn set_removed_models(&self, models: Vec<(String, String)>) {
        self.removed.store(Arc::new(models.into_iter().collect()));
    }

    pub fn set_hidden_models(&self, models: Vec<(String, String)>) {
        self.hidden.store(Arc::new(models.into_iter().collect()));
        // A hidden model must leave the `auto/*` chains now, not at the next minute tick.
        self.refresh_auto_candidates();
    }

    /// Models `/v1/models` leaves out while the host lists stable models only; empty when it
    /// lists every working model.
    pub fn set_unstable_models(&self, models: Vec<(String, String)>) {
        self.unstable.store(Arc::new(models.into_iter().collect()));
    }

    /// [`Router::catalog`] without the hidden and unstable models: what `/v1/models` publishes.
    ///
    /// A provider lists its models only while an account could serve it: active, cooling,
    /// degraded or exhausted (a 429 with a reset is still an answer), and not leased to agy.
    /// Live bbserver 2026-12-09: Gemini models stayed listed with no account left, and every
    /// client that picked one got 502 `no_active_account`.
    pub fn listed_catalog(&self) -> Vec<CatalogEntry> {
        let hidden = self.hidden.load();
        let unstable = self.unstable.load();
        let snapshot = self.accounts.load();
        let serving: HashSet<&str> = snapshot
            .accounts
            .iter()
            .filter(|runtime| {
                matches!(
                    runtime.status(),
                    AccountStatus::Active
                        | AccountStatus::Cooling
                        | AccountStatus::Degraded
                        | AccountStatus::Exhausted
                ) && !self
                    .lease
                    .as_ref()
                    .is_some_and(|lease| lease.is_leased(&runtime.account().id))
            })
            .map(|runtime| runtime.provider.as_str())
            .collect();
        let mut listed: Vec<CatalogEntry> = self
            .catalog()
            .into_iter()
            .filter(|entry| entry.provider != AUTO_PROVIDER)
            .filter(|entry| {
                entry.provider == COMBO_PROVIDER || serving.contains(entry.provider.as_str())
            })
            .filter(|entry| {
                let key = (entry.provider.clone(), entry.model.id.clone());
                !hidden.contains(&key) && !unstable.contains(&key)
            })
            .collect();
        // An `auto/<profile>` is virtual: it is listed only when one of its candidate models
        // is itself listed. A fresh install advertised all four with nothing to serve them,
        // and every call answered 502.
        for profile in self.auto_profiles.load().iter() {
            let served = listed.iter().any(|entry| {
                entry.provider != COMBO_PROVIDER
                    && provider_allowed(&profile.providers, &entry.provider)
                    && model_meets(&entry.model, &profile.require)
            });
            if served {
                listed.push(Self::auto_entry(profile));
            }
        }
        listed
    }

    /// Models the catalog marks `gone` (PRD §5.6.2): combo steps naming them are skipped and
    /// logged instead of being tried.
    pub fn set_gone_models(&self, models: Vec<(String, String)>) {
        self.gone.store(Arc::new(models.into_iter().collect()));
    }

    /// Replace the `auto/*` profiles (`auto_profiles`, PRD §5.16). Profiles without a name are
    /// dropped; duplicate names keep the last row. The chains are rebuilt on the next request.
    pub fn set_auto_profiles(&self, profiles: Vec<AutoProfile>) {
        let mut next: Vec<AutoProfile> = Vec::with_capacity(profiles.len());
        for profile in profiles {
            if profile.name.is_empty() {
                continue;
            }
            match next
                .iter_mut()
                .find(|existing| existing.name == profile.name)
            {
                Some(existing) => *existing = profile,
                None => next.push(profile),
            }
        }
        self.auto_profiles.store(Arc::new(next));
        self.auto_chains.store(Arc::new(AutoChains::default()));
    }

    /// Replace the per provider+model statistics that score `auto/*` candidates (PRD §5.16).
    /// `onebridge` pushes them from the request log; they belong to the next 60 s rebuild.
    pub fn set_model_stats(&self, stats: Vec<ModelStats>) {
        let mut next = HashMap::with_capacity(stats.len());
        for stat in stats {
            next.insert((stat.provider.clone(), stat.model.clone()), stat);
        }
        self.model_stats.store(Arc::new(next));
    }

    /// Push the latest quota snapshot of one account.
    /// Installs the system-prompt resolver (PRD §5.16). `onebridge` sets it once per router.
    pub fn set_prompt_hook(&self, hook: Arc<dyn PromptHook>) {
        self.prompt_hook.store(Arc::new(Some(hook)));
    }

    /// Whether the router served a request for this account inside the window.
    pub fn used_within(&self, account: &AccountId, window: Duration) -> bool {
        let snapshot = self.accounts.load();
        snapshot
            .by_id
            .get(account)
            .is_some_and(|runtime| runtime.used_within(window))
    }

    /// In-memory cooldown for one account: the one that clears last across its model and
    /// account-wide cooldowns, or `None` when it is not cooling. Dashboard account JSON only.
    pub fn cooldown(&self, account: &AccountId) -> Option<AccountCooldown> {
        let snapshot = self.accounts.load();
        snapshot
            .by_id
            .get(account)
            .and_then(|runtime| runtime.cooldown_snapshot(Instant::now()))
    }

    /// Whether a gate the router honors for every model blocks this account now: its status,
    /// a FreePi account-wide hourly/daily cooldown, a provider/egress pause, or an agy lease.
    /// Per-model cooldowns are deliberately absent; [`Router::cooldown`] is their summary.
    /// Dashboard provider readiness only.
    pub fn account_blocked(&self, account: &AccountId) -> bool {
        let snapshot = self.accounts.load();
        let Some(runtime) = snapshot.by_id.get(account) else {
            return false;
        };
        let value = runtime.account();
        if runtime.status() != AccountStatus::Active {
            return true;
        }
        if self
            .lease
            .as_ref()
            .is_some_and(|lease| lease.is_leased(&value.id))
        {
            return true;
        }
        let now = Instant::now();
        if runtime.account_cooldown_active(now) {
            return true;
        }
        self.provider_pause(&value.provider, now).is_some()
            || self.egress_pause(&value.provider, &value, now).is_some()
    }

    /// Whether this account's recent attempts all failed: its last
    /// `FAILING_STREAK` counted attempts failed, the newest less than `FAILING_WINDOW` ago,
    /// and nothing succeeded since. Health only: routing still treats it as ready.
    /// Dashboard provider health only.
    pub fn account_failing(&self, account: &AccountId) -> bool {
        let snapshot = self.accounts.load();
        snapshot
            .by_id
            .get(account)
            .is_some_and(|runtime| runtime.failing(Instant::now()))
    }

    pub fn set_quota(&self, account: &AccountId, quota: Quota) {
        if let Some(runtime) = self.accounts.load().by_id.get(account) {
            runtime.set_quota(quota);
        }
    }

    /// Public ids for `/v1/models`: `<provider>/<model>`, every `combo:<name>` and every
    /// `auto/<name>`, sorted.
    pub fn catalog(&self) -> Vec<CatalogEntry> {
        let mut entries = self.catalog.load().entries();
        for combo in self.combos.load().iter() {
            let public_id = format!("combo:{}", combo.name);
            entries.push(CatalogEntry {
                provider: COMBO_PROVIDER.to_string(),
                model: Model {
                    id: public_id.clone(),
                    display: Some(combo.name.clone()),
                    context: None,
                    caps: Default::default(),
                },
                public_id,
            });
        }
        for profile in self.auto_profiles.load().iter() {
            entries.push(Self::auto_entry(profile));
        }
        entries
    }

    fn auto_entry(profile: &AutoProfile) -> CatalogEntry {
        let public_id = profile.public_id();
        CatalogEntry {
            provider: AUTO_PROVIDER.to_string(),
            model: Model {
                id: public_id.clone(),
                display: Some(profile.name.clone()),
                context: None,
                caps: Default::default(),
            },
            public_id,
        }
    }

    // -----------------------------------------------------------------------------------------
    // Resolve and route
    // -----------------------------------------------------------------------------------------

    /// `Entry::V1` accepts `<provider>/<model>`, the old client prefixes, aliases and
    /// `combo:<name>` (PRD §5.9); `Entry::Provider` accepts the bare upstream id, as 9router
    /// sends it to `/p/<provider>`. A combo target carries [`COMBO_PROVIDER`] as its
    /// provider; [`Router::chat`] expands it into the chain.
    pub fn resolve(&self, entry: Entry, model_id: &str) -> Result<Target, ChatError> {
        if entry == Entry::V1
            && let Some(name) = model_id.strip_prefix("auto/")
        {
            return self.resolve_auto(name);
        }
        let catalog = self.catalog.load();
        resolve::resolve(
            &entry,
            model_id,
            &self.aliases.load(),
            &self.combos.load(),
            &self.provider_ids,
            &|provider, model| catalog.has(provider, model),
        )
    }

    fn resolve_auto(&self, name: &str) -> Result<Target, ChatError> {
        if name.is_empty() {
            return Err(
                ChatError::new(Kind::BadRequest, "auto profile name is required")
                    .with_code("model_required"),
            );
        }
        if self
            .auto_profiles
            .load()
            .iter()
            .any(|profile| profile.name == name)
        {
            return Ok(Target {
                provider: AUTO_PROVIDER.to_string(),
                model: name.to_string(),
            });
        }
        Err(auto_error(name))
    }

    /// Admit an account and start the answer. Returns once the first delta arrived, so a
    /// failure before that point (up to `max_attempts` accounts) is still a plain error that
    /// `ob-server` can map to a JSON status; a failure after it is forwarded on the stream.
    ///
    /// A combo walks its steps in order, sharing one request-wide attempt budget; the first
    /// step that commits wins and [`Routed`] names it. BadRequest/Unsupported end the walk.
    pub async fn chat(
        &self,
        target: &Target,
        filter: &AccountFilter,
        request: ChatRequest,
    ) -> Result<Routed, ChatError> {
        let mut budget = self.failover_policy().max_attempts.max(1);
        let requested = target.clone();
        let mut timing = Timing::default();
        let mut attempts = 0usize;
        let result = if target.provider == COMBO_PROVIDER {
            self.chat_combo(
                &target.model,
                filter,
                request,
                &mut budget,
                &requested,
                &mut timing,
                &mut attempts,
            )
            .await
        } else if target.provider == AUTO_PROVIDER {
            self.chat_auto(
                &target.model,
                filter,
                request,
                &mut budget,
                &requested,
                &mut timing,
                &mut attempts,
            )
            .await
        } else {
            self.chat_target(
                target,
                filter,
                request,
                &mut budget,
                &requested,
                &mut attempts,
                &mut timing,
            )
            .await
        };
        // Every error out of `chat` names the accounts it tried, the same count `Routed`
        // carries on success: the server stores `attempts - 1` failovers from it.
        result.map_err(|error| error.with_attempts(attempts))
    }

    /// Walk one combo chain (PRD §5.9 combo row). Nested combos are flattened; a step whose
    /// model is `gone` is skipped and logged; a step that fails before the commit point moves
    /// on only when [`ChatError::fails_over_step`] says so.
    #[expect(
        clippy::too_many_arguments,
        reason = "request-wide budget, attempt count and timing are threaded through every step"
    )]
    async fn chat_combo(
        &self,
        name: &str,
        filter: &AccountFilter,
        request: ChatRequest,
        budget: &mut usize,
        requested: &Target,
        timing: &mut Timing,
        attempts: &mut usize,
    ) -> Result<Routed, ChatError> {
        let combos = self.combos.load_full();
        let Some(combo) = combos.iter().find(|combo| combo.name == name) else {
            return Err(ChatError::new(
                Kind::Unsupported,
                format!("combo `{name}` is not configured"),
            )
            .with_code("combo_not_available"));
        };
        let chain = ComboChain::expand(combo, &combos);
        if chain.steps.is_empty() {
            return Err(
                ChatError::new(Kind::Unsupported, format!("combo `{name}` has no steps"))
                    .with_code("combo_not_available"),
            );
        }
        let order = self.rotations.order(combo, &chain);
        self.chat_chain(
            &format!("combo:{name}"),
            "combo.step_skipped",
            Some(&combo.step_over),
            order,
            filter,
            request,
            budget,
            requested,
            timing,
            attempts,
        )
        .await
    }

    /// Serve an `auto/<name>` request from its cached chain (PRD §5.16). The chain was computed
    /// from the account, catalog and stats snapshots by [`Self::auto_chains`], so the request
    /// path only reads it; a profile with no eligible model is `auto_not_available`.
    #[expect(
        clippy::too_many_arguments,
        reason = "request-wide budget, attempt count and timing are threaded through every step"
    )]
    async fn chat_auto(
        &self,
        name: &str,
        filter: &AccountFilter,
        request: ChatRequest,
        budget: &mut usize,
        requested: &Target,
        timing: &mut Timing,
        attempts: &mut usize,
    ) -> Result<Routed, ChatError> {
        if !self
            .auto_profiles
            .load()
            .iter()
            .any(|profile| profile.name == name)
        {
            return Err(auto_error(name));
        }
        let chains = self.auto_chains();
        let Some(chain) = chains.chains.get(name) else {
            return Err(auto_error(name));
        };
        if chain.steps.is_empty() {
            return Err(ChatError::new(
                Kind::Unsupported,
                format!("auto profile `{name}` has no eligible model"),
            )
            .with_code("auto_not_available"));
        }
        self.chat_chain(
            &format!("auto/{name}"),
            "auto.step_skipped",
            None,
            chain.steps.clone(),
            filter,
            request,
            budget,
            requested,
            timing,
            attempts,
        )
        .await
    }

    /// The current `auto/*` chains, rebuilt from the snapshots when the last build is a minute
    /// old or a profile was added since (PRD §5.16: never per request).
    fn auto_chains(&self) -> Arc<AutoChains> {
        let now = Instant::now();
        let current = self.auto_chains.load_full();
        let profiles = self.auto_profiles.load_full();
        let fresh = current
            .computed_at
            .is_some_and(|at| now.duration_since(at) < AUTO_REFRESH);
        if fresh
            && profiles
                .iter()
                .all(|profile| current.chains.contains_key(&profile.name))
        {
            return current;
        }
        let next = Arc::new(self.compute_auto_chains(&profiles, now));
        self.auto_chains.store(Arc::clone(&next));
        next
    }

    fn compute_auto_chains(&self, profiles: &[AutoProfile], now: Instant) -> AutoChains {
        let snapshot = self.accounts.load_full();
        let catalog = self.catalog.load();
        let gone = self.gone.load();
        let hidden = self.hidden.load();
        let stats = self.model_stats.load();
        let mut chains = HashMap::with_capacity(profiles.len());
        for profile in profiles {
            let mut candidates: Vec<(String, f64, Option<f64>)> = Vec::new();
            for entry in catalog.entries() {
                let key = (entry.provider.clone(), entry.model.id.clone());
                if gone.contains(&key) || hidden.contains(&key) {
                    continue;
                }
                if !provider_allowed(&profile.providers, &entry.provider)
                    || !model_meets(&entry.model, &profile.require)
                {
                    continue;
                }
                if !self.provider_ready(&snapshot, &entry, now) {
                    continue;
                }
                let model_stats = stats.get(&(entry.provider.clone(), entry.model.id.clone()));
                candidates.push((
                    entry.public_id,
                    score(model_stats, &profile.weights),
                    model_stats.and_then(|stats| stats.ttft_p50_ms),
                ));
            }
            candidates.sort_by(compare_candidates);
            let steps = candidates
                .into_iter()
                .take(AUTO_CHAIN_LEN)
                .map(|(step, _, _)| step)
                .collect();
            chains.insert(profile.name.clone(), AutoChain { steps });
        }
        AutoChains {
            computed_at: Some(now),
            chains,
        }
    }

    /// Rebuild every `auto/*` chain now. `onebridge` calls this from its 60 s tick so the
    /// request path only reads; a request still rebuilds a stale or missing chain itself as a
    /// safety net, at most once a minute.
    pub fn refresh_auto_candidates(&self) {
        let profiles = self.auto_profiles.load_full();
        let next = Arc::new(self.compute_auto_chains(&profiles, Instant::now()));
        self.auto_chains.store(next);
    }

    /// A model is a candidate when at least one account of its provider could serve it now:
    /// active, not leased, not cooling for that model and not out of quota (PRD §5.16).
    fn provider_ready(&self, snapshot: &Snapshot, entry: &CatalogEntry, now: Instant) -> bool {
        let policy = self.config.policy_for(&entry.provider);
        let provider = self.provider(&entry.provider);
        let free_unlimited =
            entry.model.caps.flags.get("free_unlimited") == Some(&serde_json::Value::Bool(true));
        let needs_credits = entry.provider == FREEPI && requires_credits(Some(&entry.model));
        snapshot
            .accounts
            .iter()
            .filter(|runtime| runtime.provider == entry.provider)
            .any(|runtime| {
                let account = runtime.account();
                if provider
                    .as_ref()
                    .is_some_and(|p| !p.account_supports_model(&account, &entry.model.id))
                {
                    return false;
                }
                if needs_credits && !has_credits(&account) {
                    return false;
                }
                if self
                    .lease
                    .as_ref()
                    .is_some_and(|lease| lease.is_leased(&account.id))
                {
                    return false;
                }
                let view = runtime.view(&entry.model.id, free_unlimited, policy.min_interval, now);
                view.status == AccountStatus::Active
                    && view.cooldown_until.is_none()
                    && view.quota_reset_ms.is_none()
                    && !view.misses_model
            })
    }

    /// Walk ordered model ids until one commits. Combo and auto chains share this: the same
    /// attempt budget, the same pre-commit failover rule and the same skip events.
    #[expect(
        clippy::too_many_arguments,
        reason = "one walker shared by combo and auto chains"
    )]
    async fn chat_chain(
        &self,
        label: &str,
        event_kind: &str,
        step_over: Option<&[ErrorClass]>,
        ordered: Vec<String>,
        filter: &AccountFilter,
        mut request: ChatRequest,
        budget: &mut usize,
        requested: &Target,
        timing: &mut Timing,
        attempts: &mut usize,
    ) -> Result<Routed, ChatError> {
        let combos = self.combos.load_full();
        let gone = self.gone.load();
        let aliases = self.aliases.load();
        let catalog = self.catalog.load_full();
        let request_id = request
            .extra
            .get(REQUEST_ID_EXTRA)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let mut last_error: Option<ChatError> = None;
        let total = ordered.len();
        for (index, step) in ordered.iter().enumerate() {
            let step_target = match resolve::resolve(
                &Entry::V1,
                step,
                &aliases,
                &combos,
                &self.provider_ids,
                &|provider, model| catalog.has(provider, model),
            ) {
                Ok(target) => target,
                Err(error) => {
                    // A stored step that no longer resolves is as dead as a gone model.
                    self.emit_step_skipped(
                        event_kind,
                        label,
                        step,
                        "unresolved",
                        &error.envelope_code(),
                        request_id.as_deref(),
                    );
                    continue;
                }
            };
            if gone.contains(&(step_target.provider.clone(), step_target.model.clone())) {
                self.emit_step_skipped(
                    event_kind,
                    label,
                    step,
                    "gone",
                    "model_gone",
                    request_id.as_deref(),
                );
                continue;
            }
            // The last step may let the provider pick its own fallback model; every step with
            // a next one must report Capacity instead of silently changing the model.
            request.allow_model_fallback = index + 1 == total;
            // `attempts` counts every account try across steps. The budget cannot stand in
            // for it: a conversation refusal fails over without spending a budget unit.
            let result = self
                .chat_target(
                    &step_target,
                    filter,
                    request.clone(),
                    budget,
                    requested,
                    attempts,
                    timing,
                )
                .await;
            match result {
                Ok(routed) => return Ok(routed),
                Err(error) => {
                    let moves = match step_over {
                        Some(classes) => match class_of(&error) {
                            Some(class) if class.is_step_over() => classes.contains(&class),
                            // `auth` and errors outside the routing classes keep today's rule.
                            _ => error.fails_over_step(),
                        },
                        None => error.fails_over_step(),
                    };
                    let stop = !moves || *budget == 0;
                    last_error = Some(error.clone());
                    if stop {
                        return Err(error);
                    }
                    if step_over.is_some() {
                        self.emit_step_over(
                            label,
                            step,
                            ordered.get(index + 1).map(String::as_str),
                            &error,
                            request_id.as_deref(),
                        );
                    }
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ChatError::new(Kind::Unsupported, format!("`{label}` has no step to serve"))
                .with_code("chain_not_available")
        }))
    }

    fn emit_step_skipped(
        &self,
        kind: &str,
        chain: &str,
        step: &str,
        reason: &str,
        detail: &str,
        request_id: Option<&str>,
    ) {
        self.events.emit(Event {
            ts_ms: now_ms(),
            level: Level::Warn,
            kind: kind.to_string(),
            provider: None,
            account_id: None,
            request_id: request_id.map(str::to_string),
            message: format!("chain `{chain}` skips step `{step}` ({reason})"),
            data: json!({
                "chain": chain,
                // Kept for the dashboard and logs that already read the combo field.
                "combo": chain,
                "step": step,
                "reason": reason,
                "detail": detail,
            }),
        });
    }

    /// An attempt whose stream failed before the commit point (first-byte timeout, an error
    /// event, an empty stream). The server's provider wrapper reports failures of the provider
    /// call itself; this one is the router's, so the request timeline names every failed
    /// attempt. It carries the attempt's stage marks like `request.commit` does.
    fn emit_stream_failover(
        &self,
        request: &ChatRequest,
        account: &Account,
        error: &ChatError,
        stages: &Stages,
    ) {
        let Some(request_id) = request
            .extra
            .get(REQUEST_ID_EXTRA)
            .and_then(serde_json::Value::as_str)
        else {
            return;
        };
        let mut data = json!({
            "code": error.envelope_code(),
            "class": class_of(error).map(|class| class.as_str()),
            "model": request.model,
        });
        for (stage, ms) in stages.marks() {
            data[stage] = json!(ms);
        }
        self.events.emit(Event {
            ts_ms: now_ms(),
            level: Level::Warn,
            kind: "request.failover".to_string(),
            provider: Some(account.provider.clone()),
            account_id: Some(account.id.clone()),
            request_id: Some(request_id.to_string()),
            message: format!("attempt on {} failed: {}", account.name, error.message),
            data,
        });
    }

    /// One combo step failed before the commit point and the walk continues (dashboard v3 A1,
    /// A2, A4): the Logs path and the combo's `last_step_over` read this row.
    fn emit_step_over(
        &self,
        chain: &str,
        from: &str,
        to: Option<&str>,
        error: &ChatError,
        request_id: Option<&str>,
    ) {
        let class = class_of(error);
        self.events.emit(Event {
            ts_ms: now_ms(),
            level: Level::Warn,
            kind: "combo.step_over".to_string(),
            provider: None,
            account_id: None,
            request_id: request_id.map(str::to_string),
            message: format!("combo `{chain}` steps over `{from}` ({})", error.message),
            data: json!({
                "chain": chain,
                "combo": chain,
                "from": from,
                "to": to,
                "code": class.map_or_else(|| error.envelope_code(), |class| class.as_str().to_string()),
                "detail": error.envelope_code(),
            }),
        });
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "request-wide budget, attempt count and timing are threaded through every step"
    )]
    async fn chat_target(
        &self,
        target: &Target,
        filter: &AccountFilter,
        mut request: ChatRequest,
        budget: &mut usize,
        requested: &Target,
        attempts: &mut usize,
        timing: &mut Timing,
    ) -> Result<Routed, ChatError> {
        let Some(provider) = self.provider(&target.provider) else {
            return Err(ChatError::new(
                Kind::Unsupported,
                format!("provider `{}` is not configured", target.provider),
            )
            .with_code("provider_not_available"));
        };
        let policy = self.config.policy_for(&target.provider);
        let removed = self
            .removed
            .load()
            .contains(&(target.provider.clone(), target.model.clone()));
        if removed
            || (!policy.passthrough && !self.catalog.load().has(&target.provider, &target.model))
        {
            return Err(ChatError::new(
                Kind::Unsupported,
                format!("model `{}` is not in the provider catalog", target.model),
            )
            .with_code("model_not_found"));
        }
        request.model = target.model.clone();
        let probe = request.extra.remove(PROBE_EXTRA).is_some();
        // The prompt is chosen for this attempt's model, after model resolution (PRD §5.16).
        let prompt = self
            .prompt_hook
            .load()
            .as_ref()
            .as_ref()
            .and_then(|hook| hook.prepare(&mut request, requested, target));
        let queue_deadline = Instant::now() + policy.queue_wait;
        let failover = self.failover.load_full();
        let mut pin_retried = false;
        let mut tried: Vec<AccountId> = Vec::new();
        let mut last_error: Option<ChatError> = None;
        let mut recorded: Vec<RecordedCooldown> = Vec::new();
        let mut stall = StallTracker::default();

        while *budget > 0 {
            if let Some(pause) = self.provider_pause(&target.provider, Instant::now()) {
                return Err(pause_error(&pause.code, pause.until, Instant::now()));
            }
            let admit_started = Instant::now();
            let admission = match self
                .next_admission(
                    target,
                    filter,
                    &policy,
                    &tried,
                    queue_deadline,
                    request.conversation_key.as_deref(),
                )
                .await
            {
                Ok(admission) => admission,
                // Local gate rejections and exhausted candidates never hide the last real
                // upstream failure. A per-account refusal is not one: when accounts that may
                // serve were blocked (cooldown, quota, limits, expired, quarantined), that
                // block is the answer, not this account's refusal (404 `model_not_found`).
                // Only when no account is left that could serve does the refusal stand.
                Err(error) => {
                    return Err(match last_error {
                        Some(last)
                            if last.kind == Kind::Conversation && !is_no_candidate(&error) =>
                        {
                            error
                        }
                        Some(last) => last,
                        None => error,
                    });
                }
            };
            timing.select += admit_started.elapsed();
            timing.queued += admission.queued;
            let account = admission.runtime.account();
            let account_id = account.id.clone();
            tried.push(account_id.clone());
            *attempts += 1;
            self.advance_cursor(&target.provider, admission.runtime.order());

            let started = Instant::now();
            let stages = Stages::new(started);
            // A measured budget covers the whole attempt, the provider call included: an
            // upstream that holds its headers is cut at 2 × p95, not at the provider's fixed
            // header timeout (live bbserver 2026-12-08: 30 s on FreePi, p95 7.6 s).
            let measured = self.measured_first_byte(&target.provider, &target.model);
            let call = stages.scope(provider.chat(&account, request.clone()));
            let called = match measured {
                Some(budget) => within_first_byte(&stages, started + budget, budget, call)
                    .await
                    .unwrap_or_else(|| Err(first_byte_timeout())),
                None => call.await,
            };
            stages.record("call_ms");
            let stream = match called {
                Ok(stream) => stream,
                Err(error) => {
                    if !pin_retried
                        && let Some(wait) = self.pinned_wait(
                            &policy,
                            &target.provider,
                            request.conversation_key.as_deref(),
                            &account_id,
                            &error,
                            queue_deadline,
                        )
                    {
                        pin_retried = true;
                        drop(admission);
                        timing.failed += started.elapsed();
                        tokio::time::sleep(wait).await;
                        timing.select += wait;
                        timing.queued += wait;
                        tried.retain(|id| id != &account_id);
                        continue;
                    }
                    timing.failed += started.elapsed();
                    // A refusal on this account says nothing about the next one and is not a
                    // spent attempt; only the tried set bounds those tries (each account once).
                    if error.kind != Kind::Conversation {
                        *budget = budget.saturating_sub(1);
                    }
                    self.record_failure(&admission, &target.model, &error, probe, &mut recorded);
                    let provider_paused =
                        self.record_scope_pause(&target.provider, &account, &error)
                            || stops_lane(&target.provider, &error);
                    if provider_paused || !failover.allows(&error) {
                        return Err(error);
                    }
                    if stall.record(&account_id, &error) {
                        rollback_stalls(&recorded);
                        return Err(error);
                    }
                    keep_last_error(&mut last_error, error);
                    continue;
                }
            };

            let (deadline, first_byte) = match measured {
                Some(budget) => (started + budget, budget),
                None => (Instant::now() + DEFAULT_FIRST_BYTE, DEFAULT_FIRST_BYTE),
            };
            let commit = first_commit_within(&stages, deadline, first_byte, stream).await;
            match commit {
                Ok((prefix, rest)) => {
                    *budget = budget.saturating_sub(1);
                    let now = Instant::now();
                    let upstream = now.duration_since(started);
                    // A probe proves the model, not the account's traffic: no TTFT sample,
                    // no last-use time, no change to the failing streak.
                    if !probe {
                        admission.runtime.record_ttft(upstream, now);
                        if admission.runtime.mark_served(&target.model, now) {
                            self.emit_failing(&admission.runtime, false, None);
                        }
                    }
                    self.remember_affinity(
                        policy.conversation_affinity,
                        &target.provider,
                        request.conversation_key.as_deref(),
                        &account_id,
                    );
                    return Ok(Routed {
                        provider: target.provider.clone(),
                        account: account_id,
                        model: target.model.clone(),
                        attempts: *attempts,
                        select_ms: timing.select.as_millis() as u64,
                        upstream_ms: upstream.as_millis() as u64,
                        queued_ms: timing.queued.as_millis() as u64,
                        failed_attempts_ms: timing.failed.as_millis() as u64,
                        stages: stages.marks(),
                        prompt: prompt.clone(),
                        stream: stream::committed(prefix, rest, admission.into_permit()),
                    });
                }
                Err(error) => {
                    if !pin_retried
                        && let Some(wait) = self.pinned_wait(
                            &policy,
                            &target.provider,
                            request.conversation_key.as_deref(),
                            &account_id,
                            &error,
                            queue_deadline,
                        )
                    {
                        pin_retried = true;
                        drop(admission);
                        timing.failed += started.elapsed();
                        tokio::time::sleep(wait).await;
                        timing.select += wait;
                        timing.queued += wait;
                        tried.retain(|id| id != &account_id);
                        continue;
                    }
                    timing.failed += started.elapsed();
                    self.emit_stream_failover(&request, &account, &error, &stages);
                    if error.kind != Kind::Conversation {
                        *budget = budget.saturating_sub(1);
                    }
                    self.record_failure(&admission, &target.model, &error, probe, &mut recorded);
                    let provider_paused =
                        self.record_scope_pause(&target.provider, &account, &error)
                            || stops_lane(&target.provider, &error);
                    if provider_paused || !failover.allows(&error) {
                        return Err(error);
                    }
                    if stall.record(&account_id, &error) {
                        rollback_stalls(&recorded);
                        return Err(error);
                    }
                    keep_last_error(&mut last_error, error);
                    continue;
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ChatError::new(Kind::RateLimit, "all attempts used").with_code("rate_limited")
        }))
    }

    /// How long to wait before retrying a hard-pinned conversation on its own account, when
    /// the account answered `concurrent` (the conversation's previous turn still runs
    /// upstream). Moving the request would only meet `conversation_foreign` on the sibling
    /// (live FreePi), so it waits `retry_after` (5 s by default) inside the queue deadline,
    /// without a cooldown. `None` when any of that does not hold.
    fn pinned_wait(
        &self,
        policy: &ProviderPolicy,
        provider: &str,
        conversation: Option<&str>,
        account: &AccountId,
        error: &ChatError,
        queue_deadline: Instant,
    ) -> Option<Duration> {
        if !policy.conversation_affinity
            || !error
                .code
                .as_deref()
                .is_some_and(|code| code.eq_ignore_ascii_case(CONCURRENT))
        {
            return None;
        }
        let now = Instant::now();
        let pinned = self.affinity_account(provider, conversation?, now)?;
        if &pinned != account {
            return None;
        }
        let wait = error.retry_after.unwrap_or(CONCURRENT_RETRY);
        (now + wait < queue_deadline).then_some(wait)
    }

    /// PRD §5.9: the first byte may take twice the model's p95 TTFT from the request log,
    /// clamped to 10–60 s. Without a measurement the M0 header budget (30 s) applies.
    #[cfg(test)]
    fn first_byte_timeout(&self, provider: &str, model: &str) -> Duration {
        self.measured_first_byte(provider, model)
            .unwrap_or(DEFAULT_FIRST_BYTE)
    }

    /// Twice the model's p95 TTFT, clamped to 10–60 s; `None` without a measurement.
    fn measured_first_byte(&self, provider: &str, model: &str) -> Option<Duration> {
        let stats = self.model_stats.load();
        stats
            .iter()
            .find_map(|((p, m), stat)| {
                (p == provider && m == model)
                    .then_some(stat.ttft_p95_ms)
                    .flatten()
            })
            .filter(|ms| *ms > 0.0)
            .map(|ms| {
                Duration::from_secs_f64(2.0 * ms / 1000.0).clamp(MIN_FIRST_BYTE, MAX_FIRST_BYTE)
            })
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
        let model = catalog.model(&target.provider, &target.model);
        let free_unlimited = model.and_then(|model| model.caps.flags.get("free_unlimited"))
            == Some(&serde_json::Value::Bool(true));
        let credit_only = target.provider == FREEPI && requires_credits(model);

        if policy.strategy == Strategy::Sticky {
            return self
                .sticky_admission(
                    target,
                    filter,
                    policy,
                    tried,
                    deadline,
                    free_unlimited,
                    &snapshot,
                    now,
                )
                .await;
        }

        let provider = self.provider(&target.provider);
        let mut ready: Vec<(Arc<Runtime>, View)> = Vec::new();
        let mut blocks = Vec::new();
        let mut in_scope = false;
        let mut unsupported_model = false;
        let mut missed = false;
        for runtime in &snapshot.accounts {
            if runtime.provider != target.provider {
                continue;
            }
            let account = runtime.account();
            if !matches_filter(filter, &account) {
                continue;
            }
            in_scope = true;
            if provider
                .as_ref()
                .is_some_and(|p| !p.account_supports_model(&account, &target.model))
            {
                unsupported_model = true;
                continue;
            }
            let mut view = runtime.view(&target.model, free_unlimited, policy.min_interval, now);
            // The account refused this model as missing from its own catalog: it cannot
            // serve it, so neither its readiness nor its block says anything here.
            if view.misses_model {
                missed = true;
                continue;
            }
            if let Some(pause) = self.egress_pause(&target.provider, &account, now) {
                blocks.push(Block::Cooldown(pause.until));
                continue;
            }
            let leased = self
                .lease
                .as_ref()
                .is_some_and(|lease| lease.is_leased(&account.id));
            if leased {
                blocks.push(Block::Leased);
                continue;
            }
            if let Some(provider) = &provider {
                view.priority = provider.account_priority(&account);
            }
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
        if ready.is_empty() && blocks.is_empty() && unsupported_model {
            return Err(
                ChatError::new(Kind::BadRequest, "model is not enabled for this account")
                    .with_code("invalid_request")
                    .with_status(400),
            );
        }
        if credit_only {
            let credit_account = snapshot.accounts.iter().any(|runtime| {
                runtime.provider == target.provider
                    && matches_filter(filter, &runtime.account())
                    && has_credits(&runtime.account())
            });
            if !credit_account {
                return Err(no_credits_error(&target.model));
            }
            ready.retain(|(runtime, _)| has_credits(&runtime.account()));
        }

        self.sort_candidates(
            &target.provider,
            policy,
            &mut ready,
            snapshot.accounts.len(),
            now,
        );
        ready.retain(|(runtime, _)| !tried.contains(&runtime.account().id));
        // PRD §5.9: regular FreePi traffic uses accounts without paid credits first; the
        // stable sort keeps the strategy's own order inside each credit class.
        if target.provider == FREEPI && !credit_only {
            ready.sort_by_key(|(runtime, _)| has_credits(&runtime.account()));
        }

        // Soft session affinity (every provider without `conversation_affinity`, gsb parity):
        // the account that served this conversation ranks first, but siblings stay usable —
        // no queue, no exclusivity (origin/main v0.1.9 behaviour).
        if !policy.conversation_affinity
            && let Some(conversation) = conversation
            && let Some(preferred) = self.soft_affinity_account(&target.provider, conversation, now)
            && let Some(index) = ready
                .iter()
                .position(|(runtime, _)| runtime.account().id == preferred)
        {
            let preferred = ready.remove(index);
            ready.insert(0, preferred);
        }

        // Conversation affinity: an eligible pinned account goes first. When it is only
        // waiting for its own slot or the minimum gap, the request waits for that permit
        // instead of borrowing a sibling, so an upstream that refuses a conversation on any
        // other account (FreePi) never sees it there. RPM exhaustion is not a wait: the bucket
        // refills on its own schedule, so that case falls back to normal selection.
        if policy.conversation_affinity
            && let Some(conversation) = conversation
            && let Some(preferred) = self.affinity_account(&target.provider, conversation, now)
            && let Some(index) = ready
                .iter()
                .position(|(runtime, _)| runtime.account().id == preferred)
        {
            let (runtime, view) = ready.remove(index);
            match admission::try_admit(&runtime, policy) {
                Ok(admission) => return Ok(admission),
                Err(AdmitError::Busy { .. }) => {
                    // A pin that is out of RPM tokens as well is not worth a wait: the bucket
                    // refills on its own schedule, so use a sibling that can serve now.
                    let out_of_rpm = policy
                        .rpm
                        .is_some_and(|rpm| runtime.rpm_retry_after(rpm, now).is_some());
                    if !out_of_rpm {
                        match admission::queue_admit(&runtime, policy, deadline).await {
                            Ok(admission) => return Ok(admission),
                            Err(AdmitError::Rpm { .. }) => {}
                            Err(error) => return Err(admit_error(error)),
                        }
                    }
                }
                Err(AdmitError::Rpm { .. }) => {}
            }
            // RPM exhaustion is not a wait: put the pin back into the normal selection, so a
            // sole account still reports `rpm_limit` with its Retry-After and siblings are used.
            ready.insert(index, (runtime, view));
        }

        if ready.is_empty() {
            // Nothing is blocked and nothing is left: every account that could be asked
            // refused the model (now or within the miss window).
            if blocks.is_empty() && (missed || !tried.is_empty()) {
                return Err(model_missing_error(&target.model));
            }
            return Err(blocks_error(&blocks, policy));
        }

        let mut failures: Vec<(Arc<Runtime>, AdmitError)> = Vec::with_capacity(ready.len());
        for (runtime, _) in &ready {
            match admission::try_admit(runtime, policy) {
                Ok(admission) => return Ok(admission),
                Err(error) => failures.push((Arc::clone(runtime), error)),
            }
        }
        // Queue on every account that is only waiting for a slot or the minimum gap, and
        // take the first that frees (live FreePi: `select_ms` up to 8 s while a sibling was
        // free sooner). Dropping the other waiters gives up their queue places; `max_queue`
        // still applies per account. RPM exhaustion is a 429, not a queue: the bucket refills
        // on its own schedule, so holding a request only to fail the token check is wasted.
        let mut queue: Vec<&Arc<Runtime>> = Vec::new();
        let mut rpm_retry: Option<Duration> = None;
        for (runtime, _) in &failures {
            if let Some(rpm) = policy.rpm
                && let Some(wait) = runtime.rpm_retry_after(rpm, now)
            {
                rpm_retry = Some(rpm_retry.map_or(wait, |current| current.min(wait)));
                continue;
            }
            queue.push(runtime);
        }
        if !queue.is_empty() {
            let queued = Instant::now();
            let waiters = queue
                .into_iter()
                .map(|runtime| Box::pin(admission::queue_admit(runtime, policy, deadline)));
            let admitted = futures::future::select_ok(waiters)
                .await
                .map(|(admission, _rest)| admission);
            tracing::debug!(
                wait_ms = queued.elapsed().as_millis() as u64,
                account = admitted
                    .as_ref()
                    .map(|admission| admission.runtime.account().id.0.clone())
                    .unwrap_or_default(),
                "waited for a permit"
            );
            return admitted.map_err(admit_error);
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

    /// `sticky`: one active account per group, switched only when it reaches the reserve, runs
    /// out of quota, expires or is quarantined (agyp; PRD §5.9). A RateLimit/Upstream blip is
    /// not a switch reason: the request fails instead. Leased accounts are never candidates,
    /// and at most two automatic switches per group per hour are allowed.
    #[allow(clippy::too_many_arguments)]
    async fn sticky_admission(
        &self,
        target: &Target,
        filter: &AccountFilter,
        policy: &ProviderPolicy,
        tried: &[AccountId],
        deadline: Instant,
        free_unlimited: bool,
        snapshot: &Snapshot,
        now: Instant,
    ) -> Result<Admission, ChatError> {
        let mut in_scope = Vec::new();
        for runtime in &snapshot.accounts {
            if runtime.provider != target.provider {
                continue;
            }
            if matches_filter(filter, &runtime.account()) {
                in_scope.push(runtime);
            }
        }
        if in_scope.is_empty() {
            return Err(scope_error(filter));
        }
        // One group serves the request: the group of the first account in snapshot order.
        let active_group = group_key(&in_scope[0].account());
        let group: Vec<&Arc<Runtime>> = in_scope
            .into_iter()
            .filter(|runtime| group_key(&runtime.account()) == active_group)
            .collect();
        let credit_only = {
            let catalog = self.catalog.load();
            target.provider == FREEPI
                && requires_credits(catalog.model(&target.provider, &target.model))
        };
        if credit_only && !group.iter().any(|runtime| has_credits(&runtime.account())) {
            return Err(no_credits_error(&target.model));
        }

        let mut blocks = Vec::new();
        let mut views = Vec::with_capacity(group.len());
        for runtime in &group {
            let account = runtime.account();
            let leased = self
                .lease
                .as_ref()
                .is_some_and(|lease| lease.is_leased(&account.id));
            let view = runtime.view(&target.model, free_unlimited, policy.min_interval, now);
            if leased {
                blocks.push(Block::Leased);
            } else if view.status != AccountStatus::Active {
                blocks.push(Block::Status(view.status));
            } else if let Some(reset) = view.quota_reset_ms {
                blocks.push(Block::Quota(reset));
            } else if let Some(until) = view.cooldown_until {
                blocks.push(Block::Cooldown(until));
            }
            views.push((Arc::clone(runtime), view, leased));
        }

        let key = format!("{}\u{1f}{active_group}", target.provider);
        let active_id = {
            let sticky = lock(&self.sticky);
            sticky.get(&key).map(|state| state.account.clone())
        };

        // The active account keeps serving while it is healthy. A cooldown is a blip and is
        // deliberately not a switch reason: the request fails instead.
        let active_available = active_id.as_ref().is_some_and(|id| {
            views.iter().any(|(runtime, view, leased)| {
                !*leased
                    && &runtime.account().id == id
                    && view.status == AccountStatus::Active
                    && quota_ok(view, policy)
                    && (!credit_only || has_credits(&runtime.account()))
            })
        });

        let candidate = match (&active_id, active_available) {
            (Some(id), true) => id.clone(),
            _ => {
                // Pick a healthy sibling (not cooling, above the reserve) as the new active one.
                let sibling = views.iter().find(|(runtime, view, leased)| {
                    !*leased
                        && is_servable(view, policy)
                        && (!credit_only || has_credits(&runtime.account()))
                        && !tried.contains(&runtime.account().id)
                });
                let Some((runtime, _, _)) = sibling else {
                    return Err(blocks_error(&blocks, policy));
                };
                let next = runtime.account().id.clone();
                self.switch_group(
                    &key,
                    &active_group,
                    &target.provider,
                    active_id.as_ref(),
                    next,
                    now,
                )?
            }
        };

        if tried.contains(&candidate) {
            return Err(blocks_error(&blocks, policy));
        }
        let Some((runtime, view, _)) = views
            .iter()
            .find(|(runtime, _, _)| runtime.account().id == candidate)
        else {
            return Err(blocks_error(&blocks, policy));
        };
        if let Some(until) = view.cooldown_until {
            return Err(blocks_error(&[Block::Cooldown(until)], policy));
        }
        match admission::try_admit(runtime, policy) {
            Ok(admission) => Ok(admission),
            Err(AdmitError::Busy { .. }) => admission::queue_admit(runtime, policy, deadline)
                .await
                .map_err(admit_error),
            Err(error) => Err(admit_error(error)),
        }
    }

    /// Make `next` the group's active account and spend one switch from the hourly budget.
    /// The first assignment of a group is not a switch and costs nothing. `observed` is the
    /// active account the caller saw before deciding: if another request already moved the
    /// group, its choice wins and this request spends nothing (PRD §5.9: two requests must not
    /// burn both hourly slots on one transition).
    fn switch_group(
        &self,
        key: &str,
        group: &str,
        provider: &str,
        observed: Option<&AccountId>,
        next: AccountId,
        now: Instant,
    ) -> Result<AccountId, ChatError> {
        let mut sticky = lock(&self.sticky);
        match sticky.get_mut(key) {
            Some(state) => {
                if observed != Some(&state.account) {
                    return Ok(state.account.clone());
                }
                if state.account == next {
                    return Ok(next);
                }
                state
                    .switches
                    .retain(|at| now.duration_since(*at) < SWITCH_WINDOW);
                if state.switches.len() >= SWITCH_BUDGET {
                    let oldest = state.switches[0];
                    let retry_after = SWITCH_WINDOW.saturating_sub(now.duration_since(oldest));
                    return Err(ChatError::new(
                        Kind::RateLimit,
                        format!("sticky group `{group}` spent its switch budget"),
                    )
                    .with_code("switch_budget")
                    .with_retry_after(retry_after));
                }
                let from = state.account.clone();
                state.account = next.clone();
                state.switches.push(now);
                drop(sticky);
                self.emit_switch(provider, &from, &next, group);
                Ok(next)
            }
            None => {
                sticky.insert(
                    key.to_string(),
                    StickyState {
                        account: next.clone(),
                        switches: Vec::new(),
                    },
                );
                Ok(next)
            }
        }
    }

    fn emit_switch(&self, provider: &str, from: &AccountId, to: &AccountId, group: &str) {
        self.events.emit(Event {
            ts_ms: now_ms(),
            level: Level::Info,
            kind: "account.switch".to_string(),
            provider: Some(provider.to_string()),
            account_id: Some(to.clone()),
            request_id: None,
            message: format!("sticky group `{group}` switched {} -> {}", from.0, to.0),
            data: json!({ "from": from.0, "to": to.0, "group": group }),
        });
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
                    .then_with(|| ttft_tie(&a.1, &b.1))
                    .then_with(|| distance(a.1.order).cmp(&distance(b.1.order)))
            }),
            Strategy::FillFirst => ready.sort_by(|a, b| {
                let rank = |view: &View| {
                    let failed = view.last_fail.is_some_and(|at| {
                        now.duration_since(at) < self.config.fill_first_fail_demotion
                    });
                    // Idle accounts first so a busy primary borrows a sibling; a recently
                    // failed account loses to an idle one but not to a busy one (gsb rank).
                    (!view.startable, failed)
                };
                rank(&a.1)
                    .cmp(&rank(&b.1))
                    // Equal rank: the lower TTFT EWMA wins, then configured order.
                    .then_with(|| ttft_tie(&a.1, &b.1))
                    .then_with(|| a.1.order.cmp(&b.1.order))
            }),
            Strategy::Priority => ready.sort_by(|a, b| {
                b.1.priority
                    .cmp(&a.1.priority)
                    .then_with(|| distance(a.1.order).cmp(&distance(b.1.order)))
            }),
            // Sticky never reaches this sort: `sticky_admission` picks one account.
            Strategy::Sticky => {}
        }
        // PRD §5.16 smooth drain: an account forecast to hit its limit within 15 minutes moves
        // behind the accounts that are not draining, so new requests leave before the hard 429.
        ready.sort_by_key(|(_, view)| view.drain_eta.is_some());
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

    /// The pin of one conversation on one provider. The provider is part of the map key so
    /// the same conversation on two providers never shares an account.
    fn affinity_account(
        &self,
        provider: &str,
        conversation: &str,
        now: Instant,
    ) -> Option<AccountId> {
        let key = affinity_key(provider, conversation);
        let affinity = lock(&self.affinity);
        affinity
            .get(&key)
            .filter(|cached| now.duration_since(cached.at) < self.config.session_affinity)
            .map(|cached| cached.account.clone())
    }

    /// The soft pin of one conversation on one provider, while it is younger than
    /// [`SOFT_AFFINITY_TTL`].
    fn soft_affinity_account(
        &self,
        provider: &str,
        conversation: &str,
        now: Instant,
    ) -> Option<AccountId> {
        let key = affinity_key(provider, conversation);
        let affinity = lock(&self.soft_affinity);
        affinity
            .get(&key)
            .filter(|cached| now.duration_since(cached.at) < SOFT_AFFINITY_TTL)
            .map(|cached| cached.account.clone())
    }

    /// Pin the conversation to the account that just served it. Bounded to
    /// [`AFFINITY_CAP`] entries: when full, expired pins go first and then the least recently
    /// used one, so memory cannot grow without bound and a hot conversation stays.
    fn remember_affinity(
        &self,
        conversation_affinity: bool,
        provider: &str,
        conversation: Option<&str>,
        account: &AccountId,
    ) {
        let Some(conversation) = conversation else {
            return;
        };
        // Two TTL classes, two maps: a hard pin lives for `session_affinity` (24 h) and is
        // only ever evicted by another hard pin of the same class.
        let (affinity, ttl) = if conversation_affinity {
            (&self.affinity, self.config.session_affinity)
        } else {
            (&self.soft_affinity, SOFT_AFFINITY_TTL)
        };
        let now = Instant::now();
        let mut affinity = lock(affinity);
        if affinity.len() >= AFFINITY_CAP {
            affinity.retain(|_, cached| now.duration_since(cached.at) < ttl);
            while affinity.len() >= AFFINITY_CAP {
                let Some(oldest) = affinity
                    .iter()
                    .min_by_key(|(_, cached)| cached.at)
                    .map(|(key, _)| key.clone())
                else {
                    break;
                };
                affinity.remove(&oldest);
            }
        }
        affinity.insert(
            affinity_key(provider, conversation),
            Affinity {
                account: account.clone(),
                at: now,
            },
        );
    }

    /// The provider-wide pause that is still active, if any.
    fn provider_pause(&self, provider: &str, now: Instant) -> Option<Pause> {
        let mut pauses = lock(&self.provider_pauses);
        let pause = pauses.get(provider)?.clone();
        if pause.until <= now {
            pauses.remove(provider);
            return None;
        }
        Some(pause)
    }

    /// The account's egress: its proxy URL, or one shared direct egress.
    fn egress_pause(&self, provider: &str, account: &Account, now: Instant) -> Option<Pause> {
        let key = (provider.to_string(), egress_key(account));
        let mut pauses = lock(&self.egress_pauses);
        let pause = pauses.get(&key)?.clone();
        if pause.until <= now {
            pauses.remove(&key);
            return None;
        }
        Some(pause)
    }

    /// Records the account-limit code's scope (PRD §5.6.1, FreePi only: the free lane's
    /// `region_unavailable` is about one model). Returns true when the whole provider must
    /// stop, so the caller returns the error instead of trying a sibling.
    fn record_scope_pause(&self, provider: &str, account: &Account, error: &ChatError) -> bool {
        if provider != FREEPI {
            return false;
        }
        let Some(code) = error.code.as_deref() else {
            return false;
        };
        if !(code.eq_ignore_ascii_case("global_cap")
            || code.eq_ignore_ascii_case("ip_blocked")
            || code.eq_ignore_ascii_case("region_unavailable"))
        {
            return false;
        }
        let pause = Pause {
            until: Instant::now() + error.retry_after.unwrap_or_else(|| Duration::from_secs(60)),
            code: code.to_string(),
        };
        if code.eq_ignore_ascii_case("global_cap") {
            lock(&self.provider_pauses).insert(provider.to_string(), pause);
            return true;
        }
        lock(&self.egress_pauses).insert((provider.to_string(), egress_key(account)), pause);
        false
    }

    fn record_failure(
        &self,
        admission: &Admission,
        model: &str,
        error: &ChatError,
        probe: bool,
        recorded: &mut Vec<RecordedCooldown>,
    ) {
        // An empty stream, or headers or a first byte that came too late, means the upstream
        // was slow or silent. That is not proof the account is unhealthy, and this request
        // already fails over; cooling it would answer 429 for the whole ladder when it is the
        // only account for the model (the old dsh bridge classified an upstream 5xx as
        // transient, never an account cooldown; 9router-go treats timeouts the same way).
        // Gemini's stock apology under bursts says the upstream was busy, not that the
        // account is bad: a fixed one-minute pause that leaves the ladder alone.
        let cooling = match error.code.as_deref() {
            Some(code) if SLOW_UPSTREAM_CODES.contains(&code) => Cooling::None,
            Some(UPSTREAM_ERROR_REPLY) => Cooling::Fixed(ERROR_REPLY_PAUSE),
            _ => Cooling::Ladder,
        };
        let (snapshot, change) = admission.runtime.apply_failure(
            model,
            error,
            &self.config.cooldown_ladder,
            self.config.rate_limit_max,
            cooling,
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
        if !probe && admission.runtime.note_failure(error.kind, Instant::now()) {
            self.emit_failing(&admission.runtime, true, Some(error));
        }
    }

    /// The account started or stopped failing (see [`Router::account_failing`]). The server's
    /// event bus answers this with a fresh `provider.health`; status and routing are unchanged.
    fn emit_failing(&self, runtime: &Runtime, failing: bool, error: Option<&ChatError>) {
        let account = runtime.account();
        let reason = error.map(ChatError::envelope_code);
        let message = match &reason {
            Some(reason) => format!(
                "account {} is failing: its recent attempts all failed ({reason})",
                account.name
            ),
            None => format!("account {} answered again", account.name),
        };
        self.events.emit(Event {
            ts_ms: now_ms(),
            level: if failing { Level::Warn } else { Level::Info },
            kind: "account.failing".to_string(),
            provider: Some(runtime.provider.clone()),
            account_id: Some(account.id.clone()),
            request_id: None,
            message,
            data: json!({"failing": failing, "reason": reason}),
        });
    }

    fn emit_status(&self, runtime: &Runtime, change: StatusChange, error: &ChatError) {
        let account = runtime.account();
        let message = ob_core::error::redact_message(&error.message, 300);
        tracing::warn!(
            provider = %runtime.provider,
            account = %account.name,
            from = ?change.from,
            to = ?change.to,
            upstream_status = error.upstream_status,
            code = %error.envelope_code(),
            error = %message,
            "account status changed after an upstream failure"
        );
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
                "status": error.upstream_status,
                "message": message,
            }),
        });
    }
}

#[cfg(test)]
mod sticky_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[derive(Default)]
    struct NullSink;

    impl EventSink for NullSink {
        fn emit(&self, _event: Event) {}
    }

    fn bare_router() -> Router {
        Router::new(
            RouterConfig::default(),
            Vec::new(),
            Arc::new(NullSink),
            None,
        )
    }

    /// Two requests that observed the same active account both decide on the same sibling.
    /// The second call must see that the switch already happened instead of spending the
    /// group's second hourly slot on the same transition (PRD §5.9).
    #[test]
    fn a_repeated_switch_to_the_same_account_does_not_spend_a_second_slot() {
        let router = bare_router();
        let a = AccountId("a".to_string());
        let b = AccountId("b".to_string());
        let c = AccountId("c".to_string());
        let now = Instant::now();

        router
            .switch_group("k", "g", "p", None, a.clone(), now)
            .unwrap(); // first assignment: free
        router
            .switch_group("k", "g", "p", Some(&a), b.clone(), now)
            .unwrap(); // a -> b: one slot
        router
            .switch_group("k", "g", "p", Some(&a), b.clone(), now)
            .unwrap(); // stale observation: must be free
        assert!(
            router.switch_group("k", "g", "p", Some(&b), c, now).is_ok(),
            "the duplicate switch spent the second budget slot"
        );
    }
}

#[cfg(test)]
mod affinity_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use ob_core::Secret;

    #[derive(Default)]
    struct NullSink;

    impl EventSink for NullSink {
        fn emit(&self, _event: Event) {}
    }

    /// Answers every request with one delta, so `chat_target` reaches its commit point.
    struct Answering;

    #[async_trait::async_trait]
    impl Provider for Answering {
        fn id(&self) -> &str {
            "fake"
        }

        async fn models(&self, _account: &Account) -> Result<Vec<Model>, ChatError> {
            Ok(Vec::new())
        }

        async fn chat(
            &self,
            _account: &Account,
            request: ChatRequest,
        ) -> Result<EventStream, ChatError> {
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(ChatEvent::Start {
                    served_model: request.model,
                }),
                Ok(ChatEvent::Delta("hi".to_string())),
                Ok(ChatEvent::Done(ob_core::FinishReason::Stop)),
            ])))
        }

        async fn quota(&self, _account: &Account) -> Result<Quota, ChatError> {
            Ok(Quota::default())
        }
    }

    fn account() -> Account {
        Account {
            id: AccountId("a".to_string()),
            provider: "fake".to_string(),
            name: "a".to_string(),
            label: None,
            group: None,
            plan: None,
            priority: 0,
            status: AccountStatus::Active,
            proxy_url: None,
            secret: Secret::new("test-secret"),
            meta: serde_json::Value::Null,
        }
    }

    /// Finding 6: pins live in two TTL classes with their own map, so one provider's traffic
    /// can never evict the other class's live pins.
    async fn pins_after_one_chat(conversation_affinity: bool) -> (usize, usize) {
        let config = RouterConfig::default().with_policy(
            "fake",
            ProviderPolicy {
                conversation_affinity,
                ..ProviderPolicy::default()
            },
        );
        let router = Router::new(
            config,
            vec![Arc::new(Answering) as Arc<dyn Provider>],
            Arc::new(NullSink),
            None,
        );
        router.set_accounts(vec![account()]);
        let request = ChatRequest {
            model: "m".to_string(),
            messages: Vec::new(),
            tools: None,
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            top_p: None,
            stop: None,
            response_format: None,
            reasoning_effort: None,
            extra: serde_json::Map::new(),
            allow_model_fallback: false,
            conversation_key: Some("conv-1".to_string()),
        };
        let target = Target {
            provider: "fake".to_string(),
            model: "m".to_string(),
        };
        let routed = router
            .chat(&target, &AccountFilter::Any, request)
            .await
            .unwrap();
        drop(routed.stream);
        (
            lock(&router.affinity).len(),
            lock(&router.soft_affinity).len(),
        )
    }

    #[tokio::test]
    async fn only_affinity_providers_store_hard_pins() {
        assert_eq!(pins_after_one_chat(true).await, (1, 0));
        assert_eq!(
            pins_after_one_chat(false).await,
            (0, 1),
            "a provider without conversation affinity stored a hard pin"
        );
    }

    /// Finding 6: the two pin classes own separate bounded maps. Filling the soft map must
    /// not evict a live FreePi pin.
    #[tokio::test]
    async fn soft_pins_never_evict_a_freepi_pin() {
        let router = Router::new(
            RouterConfig::default(),
            Vec::new(),
            Arc::new(NullSink),
            None,
        );
        let pinned = AccountId("a".to_string());
        let other = AccountId("o".to_string());
        router.remember_affinity(true, "freepi", Some("conv-keep"), &pinned);

        for index in 0..AFFINITY_CAP {
            router.remember_affinity(false, "other", Some(&format!("conv-{index}")), &other);
        }

        let hard = lock(&router.affinity);
        assert_eq!(
            hard.get(&affinity_key("freepi", "conv-keep"))
                .map(|pin| pin.account.clone()),
            Some(pinned),
            "filling the soft map evicted a live FreePi pin"
        );
        assert!(hard.len() <= 1);
        assert!(lock(&router.soft_affinity).len() <= AFFINITY_CAP);
    }
}

/// Where one request's routing time went, summed over all its attempts (and combo steps).
#[derive(Default)]
struct Timing {
    /// Account selection and admission, queue waits included.
    select: Duration,
    /// The queue-wait part of `select`.
    queued: Duration,
    /// Attempts that failed before the commit point and moved on.
    failed: Duration,
}

#[derive(Clone, Copy, Debug)]
enum Block {
    Status(AccountStatus),
    Cooldown(Instant),
    Quota(i64),
    Leased,
}

/// Sticky budget: at most two automatic account switches per group in one rolling hour
/// (PRD §5.9); an exhausted budget is a 429 until the oldest switch ages out.
const SWITCH_WINDOW: Duration = Duration::from_secs(3600);
const SWITCH_BUDGET: usize = 2;

/// Longest an abandoned (failed, pre-commit) upstream stream may take to close before the
/// router moves on.
const ABANDON_WAIT: Duration = Duration::from_secs(1);

/// The upstream ended (or answered with usage/done only) before producing any content.
/// Fails over like an upstream error but never cools the account.
const UPSTREAM_EMPTY_STREAM: &str = "upstream_empty_stream";
const UPSTREAM_FIRST_BYTE_TIMEOUT: &str = "upstream_first_byte_timeout";
/// Failures that never cool the account (see `record_failure`). `header_timeout` is set by
/// `ob_core::http::send_with_header_timeout` and the Gemini provider.
const SLOW_UPSTREAM_CODES: [&str; 3] = [
    UPSTREAM_EMPTY_STREAM,
    UPSTREAM_FIRST_BYTE_TIMEOUT,
    "header_timeout",
];

/// Gemini answered its stock apology instead of a reply (`crates/providers/gemini/src/
/// stream.rs`, `canned.rs`): a busy upstream. Pauses the account+model off the ladder.
const UPSTREAM_ERROR_REPLY: &str = "upstream_error_reply";
const ERROR_REPLY_PAUSE: Duration = Duration::from_secs(60);

/// FreePi: a turn of this conversation is still running upstream; retry in a few seconds.
const CONCURRENT: &str = "concurrent";
const CONCURRENT_RETRY: Duration = Duration::from_secs(5);

/// Adaptive first-byte budget (PRD §5.9): `2 ×` the model's p95 TTFT, clamped.
const DEFAULT_FIRST_BYTE: Duration = Duration::from_secs(30);
const MIN_FIRST_BYTE: Duration = Duration::from_secs(10);
const MAX_FIRST_BYTE: Duration = Duration::from_secs(60);

/// Accounts with no `group_name` form a group of one, so sticky never borrows across them.
fn group_key(account: &Account) -> String {
    account
        .group
        .clone()
        .unwrap_or_else(|| account.id.0.clone())
}

/// Quota is still above the reserve (or unknown, which must not cause a switch).
fn quota_ok(view: &View, policy: &ProviderPolicy) -> bool {
    view.quota_reset_ms.is_none()
        && view
            .quota_remaining
            .is_none_or(|remaining| remaining > policy.reserve)
}

/// The active account may serve this request now: healthy, above reserve, not cooling.
fn is_servable(view: &View, policy: &ProviderPolicy) -> bool {
    view.status == AccountStatus::Active && quota_ok(view, policy) && view.cooldown_until.is_none()
}

/// TTFT tie-break (PRD §5.9.1): only two accounts that both committed an answer, and that the
/// strategy ranks equal, are compared by their 1 h EWMA. An unmeasured account keeps the
/// strategy's own order, so the tie-break never replaces fill-first's primary or round-robin
/// inside a priority tier.
fn ttft_tie(a: &View, b: &View) -> std::cmp::Ordering {
    match (a.ttft_ewma, b.ttft_ewma) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => std::cmp::Ordering::Equal,
    }
}

fn matches_filter(filter: &AccountFilter, account: &Account) -> bool {
    match filter {
        AccountFilter::Any => true,
        AccountFilter::Group(group) => account.group.as_deref() == Some(group.as_str()),
        AccountFilter::Account(id) => &account.id == id,
        AccountFilter::Scopes { groups, accounts } => {
            accounts.contains(&account.id)
                || account
                    .group
                    .as_deref()
                    .is_some_and(|group| groups.iter().any(|allowed| allowed == group))
        }
    }
}

pub(crate) const FREEPI: &str = "freepi";
const ANTIGRAVITY: &str = "antigravity";

/// FreePi models that can only run on an account holding paid credits (PRD §5.9).
fn requires_credits(model: Option<&Model>) -> bool {
    model.and_then(|model| model.caps.flags.get("requires_credits"))
        == Some(&serde_json::Value::Bool(true))
}

/// Same rule as the FreePi provider's `meta::has_credits`: any known positive credit count.
/// Unknown counts as no credits, so a credit-only model fails closed.
fn has_credits(account: &Account) -> bool {
    ["credit_credits", "remaining_credits_today", "credits"]
        .iter()
        .any(|field| match account.meta.get(*field) {
            Some(serde_json::Value::Number(number)) => {
                number.as_f64().is_some_and(|value| value > 0.0)
            }
            Some(serde_json::Value::String(text)) => {
                text.trim().parse::<f64>().is_ok_and(|value| value > 0.0)
            }
            _ => false,
        })
}

/// Map key of a conversation pin: the provider plus the client-derived conversation key. The
/// same conversation on two providers must not share an account.
fn affinity_key(provider: &str, conversation: &str) -> String {
    format!("{provider}\u{1f}{conversation}")
}

/// Bound of each conversation → account map; expired pins are dropped first, then the least
/// recently used (PRD §5.1: bounded in-memory state, never a disk read on the request path).
/// Only a full map is pruned, so a commit normally takes one insert.
const AFFINITY_CAP: usize = 10_000;

/// Soft session affinity TTL (gsb `hasSessionCacheHit` parity, origin/main v0.1.9): a
/// provider without `conversation_affinity` keeps its cache hit for half an hour.
const SOFT_AFFINITY_TTL: Duration = Duration::from_secs(30 * 60);

/// One egress per proxy URL; every unproxied account shares the direct egress.
fn egress_key(account: &Account) -> String {
    account
        .proxy_url
        .as_deref()
        .map(str::trim)
        .filter(|proxy| !proxy.is_empty())
        .unwrap_or("")
        .to_string()
}

/// A ToS flag or a verification demand on one Antigravity account is a signal about the
/// whole lane, not the account: the request ends there and no sibling is tried. The provider's
/// lane breaker refuses every later call until the owner turns the lane back on.
fn stops_lane(provider: &str, error: &ChatError) -> bool {
    provider == ANTIGRAVITY
        && (error.kind == Kind::Banned
            || error
                .code
                .as_deref()
                .is_some_and(|code| code.eq_ignore_ascii_case("VALIDATION_REQUIRED")))
}

fn pause_error(code: &str, until: Instant, now: Instant) -> ChatError {
    ChatError::new(
        Kind::RateLimit,
        format!("provider paused by upstream `{code}`"),
    )
    .with_code(code)
    .with_retry_after(
        until
            .saturating_duration_since(now)
            .max(Duration::from_millis(1)),
    )
}

fn no_credits_error(model: &str) -> ChatError {
    ChatError::new(
        Kind::Quota,
        format!("model `{model}` needs an account with paid credits"),
    )
    .with_code("quota_exhausted")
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
        AccountFilter::Scopes { .. } => ChatError::new(
            Kind::BadRequest,
            "this api key cannot use any account in its scopes",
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
    // A depleted bucket with no `reset_at` (encoded as 0) never recovers on its own, but it is
    // still a quota failure, not a missing account: 429 rather than 502 (PRD §5.5).
    if blocks.iter().any(|block| matches!(block, Block::Quota(_))) {
        return ChatError::new(Kind::Quota, "every account is out of quota for this model")
            .with_code("quota_exhausted");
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

/// No account in scope can serve the model: each one refused it as missing from its own
/// catalog. Still a per-account answer (`Kind::Conversation`), so health probes do not read it
/// as the model gone for the whole provider.
fn model_missing_error(model: &str) -> ChatError {
    ChatError::new(
        Kind::Conversation,
        format!("no account in scope serves model `{model}`"),
    )
    .with_code(MODEL_NOT_FOUND)
    .with_status(404)
}

/// The admission error that means "no candidate is left", as opposed to "a candidate that
/// could serve is blocked".
fn is_no_candidate(error: &ChatError) -> bool {
    error.kind == Kind::Conversation && error.code.as_deref() == Some(MODEL_NOT_FOUND)
}

/// A per-account refusal never replaces an earlier real upstream failure as the answer.
fn keep_last_error(last: &mut Option<ChatError>, error: ChatError) {
    let keeps_real = error.kind == Kind::Conversation
        && last
            .as_ref()
            .is_some_and(|last| last.kind != Kind::Conversation);
    if !keeps_real {
        *last = Some(error);
    }
}

const MODEL_NOT_FOUND: &str = "model_not_found";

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

fn upstream_empty_stream() -> ChatError {
    ChatError::new(Kind::Upstream, "upstream stream ended before answering")
        .with_code(UPSTREAM_EMPTY_STREAM)
}

/// Poll until the first event that actually answers: `Reasoning`, `Delta` or a tool call.
/// `Start`, `Usage` and `Done` alone are not an answer: an upstream that ends (or reports
/// usage) without content is an empty stream, and the router must fail over (PRD §5.8).
/// The exception is `Done(Length)`: the upstream stopped at the client's own token cap (a
/// thinking model can spend a small cap on hidden thoughts), and another account would give
/// the same capped answer.
/// Wait for the commit event until `deadline`: the start of the attempt plus the measured
/// budget, or the provider call's return plus the default budget without a measurement. The
/// deadline moves to `budget` after every upstream progress the provider reports: a provider
/// that holds answer text back (Gemini's apology and tool gates) is producing an answer, not
/// stalled. Only a budget with no commit and no progress cancels the attempt.
async fn first_commit_within(
    stages: &Arc<Stages>,
    deadline: Instant,
    budget: Duration,
    stream: EventStream,
) -> Result<(Vec<ChatEvent>, EventStream), ChatError> {
    within_first_byte(stages, deadline, budget, stages.scope(first_commit(stream)))
        .await
        .unwrap_or_else(|| Err(first_byte_timeout()))
}

/// Runs `future` until `deadline`, moved to `budget` after each upstream progress; `None` when
/// it ran out with no progress (the future is dropped, which cancels the upstream request).
async fn within_first_byte<F: std::future::Future>(
    stages: &Arc<Stages>,
    mut deadline: Instant,
    budget: Duration,
    future: F,
) -> Option<F::Output> {
    tokio::pin!(future);
    loop {
        match tokio::time::timeout_at(deadline, &mut future).await {
            Ok(output) => return Some(output),
            Err(_) => match stages.last_progress() {
                Some(at) if at + budget > Instant::now() => deadline = at + budget,
                _ => return None,
            },
        }
    }
}

fn first_byte_timeout() -> ChatError {
    ChatError::new(
        Kind::Upstream,
        "upstream produced no answer within the first-byte budget",
    )
    .with_code(UPSTREAM_FIRST_BYTE_TIMEOUT)
}

async fn first_commit(mut stream: EventStream) -> Result<(Vec<ChatEvent>, EventStream), ChatError> {
    let mut prefix = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => {
                let answered = matches!(
                    event,
                    ChatEvent::Reasoning(_)
                        | ChatEvent::Delta(_)
                        | ChatEvent::ToolCall { .. }
                        | ChatEvent::Done(ob_core::FinishReason::Length)
                );
                let done = matches!(event, ChatEvent::Done(_));
                prefix.push(event);
                if answered {
                    return Ok((prefix, stream));
                }
                if done {
                    return Err(upstream_empty_stream());
                }
            }
            Err(error) => {
                // A step left behind is cancelled and awaited before the next one starts
                // (PRD §5.9 timeout row). A provider that ends its stream on the error returns
                // at once; a broken one cannot hold the request longer than this bound.
                let _ = tokio::time::timeout(ABANDON_WAIT, async {
                    while stream.next().await.is_some() {}
                })
                .await;
                return Err(error);
            }
        }
    }
    Err(upstream_empty_stream())
}

#[cfg(test)]
mod first_byte_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[derive(Default)]
    struct NullSink;

    impl EventSink for NullSink {
        fn emit(&self, _event: Event) {}
    }

    fn bare_router() -> Router {
        Router::new(
            RouterConfig::default(),
            Vec::new(),
            Arc::new(NullSink),
            None,
        )
    }

    #[test]
    fn the_first_byte_budget_is_twice_p95_clamped() {
        let router = bare_router();
        let stat = |model: &str, p95_ms: Option<f64>| ModelStats {
            provider: "fake".to_string(),
            model: model.to_string(),
            success_rate: None,
            ttft_p50_ms: None,
            ttft_p95_ms: p95_ms,
            bench_score: None,
        };
        router.set_model_stats(vec![
            stat("min", Some(1_000.0)),
            stat("mid", Some(6_000.0)),
            stat("max", Some(100_000.0)),
        ]);

        assert_eq!(
            router.first_byte_timeout("fake", "min"),
            Duration::from_secs(10)
        );
        assert_eq!(
            router.first_byte_timeout("fake", "mid"),
            Duration::from_secs(12)
        );
        assert_eq!(
            router.first_byte_timeout("fake", "max"),
            Duration::from_secs(60)
        );
        assert_eq!(
            router.first_byte_timeout("fake", "unmeasured"),
            Duration::from_secs(30)
        );
    }
}
