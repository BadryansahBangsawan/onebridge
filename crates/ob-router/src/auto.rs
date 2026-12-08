//! `auto/*` profiles (PRD §5.16): a virtual model whose chain is recomputed from a snapshot
//! every minute instead of per request.
//!
//! A profile is data: required capabilities, an allowed/denied provider scope and score
//! weights. The ranking is `success_rate_24h × w.success − ttft_p50_ms × w.ttft +
//! bench_score × w.bench`; TTFT is a cost, so its weight is subtracted and a missing metric
//! contributes zero to its term. The top three models become a combo-like fallback chain.

use std::cmp::Ordering;

use ob_core::{Cap, ChatError, Kind, Model};

/// `Target::provider` of an auto profile; `Target::model` is the profile's short name, so
/// `auto/fast` is profile `fast`. Reserved like `combo:`.
pub(crate) const AUTO_PROVIDER: &str = "auto";

/// How often the candidate chains are rebuilt from the account, catalog and stats snapshots
/// (PRD §5.16).
pub(crate) const AUTO_REFRESH: std::time::Duration = std::time::Duration::from_secs(60);

/// Longest fallback chain an auto profile produces.
pub(crate) const AUTO_CHAIN_LEN: usize = 3;

/// Capabilities a model must have to serve a profile. A required capability the catalog marks
/// `unknown` excludes the model: the router never guesses (PRD §5.6.2).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AutoRequirements {
    pub tools: bool,
    pub vision: bool,
    pub reasoning: bool,
    pub min_context: Option<u32>,
}

/// Providers a profile may use. An empty `allow` list means every provider; `deny` always
/// wins.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderScope {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

/// Score weights. `ttft` is a cost weight (milliseconds are subtracted).
#[derive(Clone, Debug, PartialEq)]
pub struct ScoreWeights {
    pub success: f64,
    pub ttft: f64,
    pub bench: f64,
}

impl Default for ScoreWeights {
    fn default() -> Self {
        Self {
            success: 1.0,
            ttft: 1.0,
            bench: 1.0,
        }
    }
}

/// One dashboard-defined profile (`auto_profiles` row).
#[derive(Clone, Debug, PartialEq)]
pub struct AutoProfile {
    /// Short name after `auto/`, e.g. `fast`.
    pub name: String,
    pub require: AutoRequirements,
    pub providers: ProviderScope,
    pub weights: ScoreWeights,
}

impl AutoProfile {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            require: AutoRequirements::default(),
            providers: ProviderScope::default(),
            weights: ScoreWeights::default(),
        }
    }

    /// Public id used on requests and in `/v1/models`.
    pub fn public_id(&self) -> String {
        format!("{AUTO_PROVIDER}/{}", self.name)
    }
}

/// The last computed chain of one profile; resolved exactly like a combo chain.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AutoChain {
    pub steps: Vec<String>,
}

/// Per provider+model statistics pushed by `onebridge` from the request log and bench runs.
/// `None` means not measured yet; it contributes zero to its score term.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelStats {
    pub provider: String,
    pub model: String,
    /// Success rate over the last 24 h, 0.0–1.0.
    pub success_rate: Option<f64>,
    /// Median time to first token, milliseconds.
    pub ttft_p50_ms: Option<f64>,
    /// 95th percentile time to first token, milliseconds. Drives the adaptive first-byte
    /// timeout (PRD §5.9): `2 × p95`, clamped to 10–60 s. `None` until the 24 h window holds
    /// 20 TTFT samples, so the default budget applies.
    pub ttft_p95_ms: Option<f64>,
    /// Benchmark total, 0–100.
    pub bench_score: Option<f64>,
}

pub(crate) fn provider_allowed(scope: &ProviderScope, provider: &str) -> bool {
    if scope.deny.iter().any(|denied| denied == provider) {
        return false;
    }
    scope.allow.is_empty() || scope.allow.iter().any(|allowed| allowed == provider)
}

pub(crate) fn model_meets(model: &Model, require: &AutoRequirements) -> bool {
    let has = |cap: Cap| cap == Cap::Yes;
    (!require.tools || has(model.caps.tools))
        && (!require.vision || has(model.caps.vision))
        && (!require.reasoning || has(model.caps.reasoning))
        && require
            .min_context
            .is_none_or(|min| model.context.is_some_and(|context| context >= min))
}

/// Score against the pushed stats (PRD §5.16). Every term is on a 0–1 scale so the weights
/// compare like with like: the 24 h success rate as is, speed as `1 / (1 + TTFT p50 in
/// seconds)`, and the bench total divided by 100. A missing metric contributes zero, so a
/// model nobody has measured never outranks a measured, healthy one.
pub fn score(stats: Option<&ModelStats>, weights: &ScoreWeights) -> f64 {
    let Some(stats) = stats else {
        return 0.0;
    };
    let success = stats.success_rate.unwrap_or(0.0).clamp(0.0, 1.0);
    let speed = stats
        .ttft_p50_ms
        .map_or(0.0, |ms| 1.0 / (1.0 + ms.max(0.0) / 1000.0));
    let bench = stats.bench_score.unwrap_or(0.0).clamp(0.0, 100.0) / 100.0;
    success * weights.success + speed * weights.ttft + bench * weights.bench
}

/// Ordering of two scored candidates: higher score first, then lower TTFT, then the public id
/// so the chain is deterministic across rebuilds.
pub(crate) fn compare_candidates(
    a: &(String, f64, Option<f64>),
    b: &(String, f64, Option<f64>),
) -> Ordering {
    b.1.partial_cmp(&a.1)
        .unwrap_or(Ordering::Equal)
        .then_with(|| {
            let key = |ttft: Option<f64>| ttft.unwrap_or(f64::INFINITY);
            key(a.2).partial_cmp(&key(b.2)).unwrap_or(Ordering::Equal)
        })
        .then_with(|| a.0.cmp(&b.0))
}

pub(crate) fn auto_error(name: &str) -> ChatError {
    ChatError::new(
        Kind::Unsupported,
        format!("auto profile `{name}` is not configured"),
    )
    .with_code("auto_not_available")
}
