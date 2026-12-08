//! Router configuration: per-provider strategy and admission gates (PRD §5.9).

use std::{collections::BTreeMap, time::Duration};

/// How accounts of one provider are ordered for a request (PRD §5.9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Strategy {
    #[default]
    Rotate,
    Lru,
    /// One account until it is exhausted or cooling; borrow an idle account while it is busy.
    FillFirst,
    Priority,
    /// One active account per group, switched only for reserve, exhaustion, expiry or a
    /// quarantine, and at most twice an hour (agyp; the PRD default for `antigravity`).
    Sticky,
}

/// Admission gates and strategy of one provider. The defaults come from the old bridges
/// (PRD §5.9) and are expected to be overridden from Settings.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderPolicy {
    pub strategy: Strategy,
    /// Requests per minute per account; `None` disables the token bucket.
    pub rpm: Option<u32>,
    /// Parallel requests one account serves.
    pub concurrency: usize,
    /// Longest a request waits for a concurrency slot or `min_interval` before 429.
    pub queue_wait: Duration,
    /// Requests allowed to wait at once; beyond this the request is rejected immediately.
    pub max_queue: usize,
    /// Minimum gap between two request starts on the same account.
    pub min_interval: Duration,
    /// Route models missing from the catalog (PRD §5.6.2). `false` is strict mode.
    pub passthrough: bool,
    /// `sticky`: switch away from the active account once its quota falls at or below this
    /// remaining fraction.
    pub reserve: f64,
    /// Keep one conversation on the account that served it (PRD §5.6.1). Required by FreePi,
    /// which refuses a conversation on any other account; off for providers without a reason.
    pub conversation_affinity: bool,
}

impl Default for ProviderPolicy {
    fn default() -> Self {
        Self {
            strategy: Strategy::Rotate,
            rpm: None,
            concurrency: 4,
            queue_wait: Duration::from_secs(30),
            max_queue: 16,
            min_interval: Duration::ZERO,
            passthrough: true,
            reserve: 0.05,
            conversation_affinity: false,
        }
    }
}

impl ProviderPolicy {
    /// Defaults per provider from PRD §5.9. Unknown providers (openai-compat instances) get
    /// the conservative defaults: four parallel requests, no RPM ceiling.
    pub fn for_provider(id: &str) -> Self {
        let mut policy = Self::default();
        match id {
            "gemini" => {
                policy.rpm = Some(24);
                policy.concurrency = 2;
            }
            "freepi" => {
                // Owner decision 2026-12-07: one account until its quota is gone, borrowing
                // an idle one while the primary is busy.
                policy.strategy = Strategy::FillFirst;
                policy.concurrency = 1;
                policy.max_queue = 8;
                // FreePi pins a conversation to the account that created it and refuses any
                // other account; rotations must not split one conversation (PRD §5.6.1).
                policy.conversation_affinity = true;
            }
            "antigravity" => {
                // Sticky one active account per group, as agyp (PRD §5.9).
                policy.strategy = Strategy::Sticky;
                policy.rpm = Some(20);
                policy.concurrency = 1;
                policy.max_queue = 4;
                policy.queue_wait = Duration::from_secs(60);
                policy.min_interval = Duration::from_millis(1500);
            }
            "freecode" => policy.concurrency = 2,
            "commandcode" => {
                policy.strategy = Strategy::Priority;
                policy.concurrency = 4;
            }
            "free" => policy.concurrency = 4,
            _ => {}
        }
        policy
    }
}

/// Everything the router needs that is not per-request. Fixed at construction: changing a
/// setting needs a new `Router` (the binary rebuilds it from Settings).
#[derive(Clone, Debug)]
pub struct RouterConfig {
    /// Total attempts per request, first account included (PRD §5.9).
    pub max_attempts: usize,
    /// Per account+model cooldown ladder: 1m → 5m → 15m → 1h → 6h → 24h.
    pub cooldown_ladder: Vec<Duration>,
    /// Rate-limit resets longer than this are clamped (quota resets are not).
    pub rate_limit_max: Duration,
    /// How long a conversation sticks to the account that last served it.
    pub session_affinity: Duration,
    /// In fill-first, an account that failed this recently ranks behind idle accounts.
    pub fill_first_fail_demotion: Duration,
    /// Old client prefixes (`gsb`, `fpi`, …) → canonical provider id.
    pub prefixes: BTreeMap<String, String>,
    /// Per-provider overrides; providers not listed use [`ProviderPolicy::for_provider`].
    pub providers: BTreeMap<String, ProviderPolicy>,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            cooldown_ladder: vec![
                Duration::from_secs(60),
                Duration::from_secs(300),
                Duration::from_secs(900),
                Duration::from_secs(3600),
                Duration::from_secs(6 * 3600),
                Duration::from_secs(24 * 3600),
            ],
            rate_limit_max: Duration::from_secs(30 * 60),
            session_affinity: Duration::from_secs(24 * 60 * 60),
            fill_first_fail_demotion: Duration::from_secs(60),
            prefixes: [
                ("gsb", "gemini"),
                ("fpi", "freepi"),
                ("fp", "freepi"),
                ("ofm", "free"),
                ("cmc", "commandcode"),
                ("ag", "antigravity"),
                ("agcpy", "antigravity"),
            ]
            .into_iter()
            .map(|(prefix, provider)| (prefix.to_string(), provider.to_string()))
            .collect(),
            providers: BTreeMap::new(),
        }
    }
}

impl RouterConfig {
    /// The policy in effect for a provider: an override when configured, otherwise the
    /// provider defaults.
    pub fn policy_for(&self, provider: &str) -> ProviderPolicy {
        self.providers
            .get(provider)
            .cloned()
            .unwrap_or_else(|| ProviderPolicy::for_provider(provider))
    }

    /// Override the policy of one provider (tests, Settings).
    pub fn with_policy(mut self, provider: &str, policy: ProviderPolicy) -> Self {
        self.providers.insert(provider.to_string(), policy);
        self
    }
}
