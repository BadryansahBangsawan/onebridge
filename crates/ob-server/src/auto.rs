//! `auto/*` profiles (PRD §5.16): the store-backed data, the router snapshot, the score push
//! and the admin routes.
//!
//! The router owns eligibility and chain building; this module only shapes the data and keeps
//! the `ModelStats` snapshot fresh every minute. A profile the router does not know resolves
//! to nothing, so a save must reach the live router before the handler answers.

use std::{collections::HashMap, time::Duration};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use ob_core::{Cap, Event, Job, Level};
use ob_router::{AutoProfile, AutoRequirements, ModelStats, ProviderScope, ScoreWeights};
use ob_store::AutoProfileRow;
use serde_json::{Value, json};

use crate::{
    Ctx,
    handlers::AdminJson,
    http_error::envelope,
    surface::{ApiError, Surface},
};

/// A seed profile's short name is reserved to the shipped profiles only.
const SEED_PREFIX: &str = "auto/";

/// The 24-hour window the success rate and TTFT p50 cover (PRD §5.16).
const STATS_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

/// Recompute stats and the chains at most once a minute.
pub const STATS_EVERY: Duration = Duration::from_secs(60);

fn ok(value: Value) -> Response {
    Json(value).into_response()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

// --- routes -------------------------------------------------------------------------------

pub(crate) async fn list(State(ctx): State<Ctx>) -> Response {
    match profiles_json(&ctx.surface) {
        Ok(value) => ok(value),
        Err(error) => failure(error),
    }
}

pub(crate) async fn put(
    State(ctx): State<Ctx>,
    Path(name): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    let name = match canonical_name(&name) {
        Ok(name) => name,
        Err(error) => return failure(error),
    };
    let row = match row_from_body(&name, body) {
        Ok(row) => row,
        Err(error) => return failure(error),
    };
    if let Err(error) = ctx.store.put_auto_profile(row) {
        return failure(error.into());
    }
    if let Err(error) = push_into_router(&ctx.store, &ctx.surface.router()) {
        return failure(error);
    }
    match profiles_json_one(&ctx.surface, &name) {
        Ok(profile) => {
            publish(&ctx, "auto.updated", &name);
            ok(profile)
        }
        Err(error) => failure(error),
    }
}

pub(crate) async fn delete(State(ctx): State<Ctx>, Path(name): Path<String>) -> Response {
    let name = match canonical_name(&name) {
        Ok(name) => name,
        Err(error) => return failure(error),
    };
    match ctx.store.delete_auto_profile(&name) {
        Ok(None) => failure(ApiError::not_found(&name)),
        Ok(Some(true)) => failure(ApiError::new(
            400,
            "seed_profile",
            "seed profiles cannot be deleted",
        )),
        Ok(Some(false)) => {
            if let Err(error) = push_into_router(&ctx.store, &ctx.surface.router()) {
                return failure(error);
            }
            publish(&ctx, "auto.updated", &name);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => failure(error.into()),
    }
}

fn publish(ctx: &Ctx, kind: &str, name: &str) {
    ctx.events.publish(Event {
        ts_ms: now_ms(),
        level: Level::Info,
        kind: kind.to_string(),
        provider: None,
        account_id: None,
        request_id: None,
        message: format!("auto profile {name} changed"),
        data: json!({ "name": name }),
    });
}

fn failure(error: ApiError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    envelope(status, &error.message, "invalid_request_error", &error.code)
}

// --- names and bodies ---------------------------------------------------------------------

/// Accepts `auto/fast` (the contract path) and `fast`; stores the canonical `auto/<short>`.
fn canonical_name(raw: &str) -> Result<String, ApiError> {
    let name = raw.trim();
    let short = name.strip_prefix(SEED_PREFIX).unwrap_or(name);
    let mut chars = short.chars();
    let valid = chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'));
    if !valid {
        return Err(ApiError::invalid(
            "a profile name is lowercase letters, digits, dash or underscore, e.g. auto/fast",
        ));
    }
    Ok(format!("{SEED_PREFIX}{short}"))
}

fn short_name(name: &str) -> &str {
    name.strip_prefix(SEED_PREFIX).unwrap_or(name)
}

fn row_from_body(name: &str, body: Value) -> Result<AutoProfileRow, ApiError> {
    let required = body.get("required").cloned().unwrap_or_else(|| json!({}));
    let weights = body.get("weights").cloned().unwrap_or_else(|| json!({}));
    let allow = string_list(body.get("allow_providers"))?;
    let deny = string_list(body.get("deny_providers"))?;
    // The body carries a name too; the path wins so a typo cannot move a row.
    let _ = body.get("name");
    let row = AutoProfileRow {
        name: name.to_string(),
        required,
        allow_providers: allow,
        deny_providers: deny,
        weights,
        seed: false,
        updated_at_ms: Some(now_ms()),
    };
    let profile = to_router_profile(&row)?;
    if profile.weights.success + profile.weights.ttft + profile.weights.bench <= 0.0 {
        return Err(ApiError::invalid("at least one weight must be above zero"));
    }
    Ok(row)
}

fn string_list(value: Option<&Value>) -> Result<Vec<String>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| ApiError::invalid("provider lists hold strings only"))
            })
            .collect(),
        Some(_) => Err(ApiError::invalid("provider lists must be arrays")),
    }
}

fn to_router_profile(row: &AutoProfileRow) -> Result<AutoProfile, ApiError> {
    let required = &row.required;
    let min_context = required
        .get("min_context")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .map(|value| value.min(u32::MAX as u64) as u32);
    let weights = &row.weights;
    let weight = |key: &str| -> Result<f64, ApiError> {
        match weights.get(key) {
            None | Some(Value::Null) => Ok(0.0),
            Some(value) => value
                .as_f64()
                .filter(|number| number.is_finite() && *number >= 0.0)
                .ok_or_else(|| ApiError::invalid(format!("weight {key} must be zero or more"))),
        }
    };
    Ok(AutoProfile {
        name: short_name(&row.name).to_string(),
        require: AutoRequirements {
            tools: required
                .get("tools")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            vision: required
                .get("vision")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            reasoning: required
                .get("reasoning")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            min_context,
        },
        providers: ProviderScope {
            allow: row.allow_providers.clone(),
            deny: row.deny_providers.clone(),
        },
        weights: ScoreWeights {
            success: weight("success")?,
            ttft: weight("ttft")?,
            bench: weight("bench")?,
        },
    })
}

// --- router snapshot ----------------------------------------------------------------------

/// Loads every stored profile into the router. Called after each router rebuild, so a profile
/// never disappears when a provider changes.
pub(crate) fn push_into_router(
    store: &ob_store::Store,
    router: &ob_router::Router,
) -> Result<(), ApiError> {
    let mut profiles = Vec::new();
    for row in store.auto_profiles()? {
        match to_router_profile(&row) {
            Ok(profile) => profiles.push(profile),
            Err(error) => {
                tracing::warn!(profile = %row.name, %error.message, "skipping invalid auto profile")
            }
        }
    }
    router.set_auto_profiles(profiles);
    router.set_model_stats(stats_from_store(store, now_ms())?);
    router.refresh_auto_candidates();
    Ok(())
}

/// One row per provider+model: 24-hour success rate, TTFT p50 and the latest bench score.
pub(crate) fn stats_from_store(
    store: &ob_store::Store,
    now: i64,
) -> Result<Vec<ModelStats>, ApiError> {
    #[derive(Default)]
    struct Acc {
        total: u64,
        ok: u64,
        ttft: Vec<u32>,
    }
    let mut acc: HashMap<(String, String), Acc> = HashMap::new();
    for row in store.request_stats_since(now - STATS_WINDOW_MS)? {
        let entry = acc.entry((row.provider, row.model)).or_default();
        entry.total += 1;
        if row.ok {
            entry.ok += 1;
        }
        if let Some(ttft) = row.ttft_ms {
            entry.ttft.push(ttft);
        }
    }
    let mut stats: HashMap<(String, String), ModelStats> = HashMap::new();
    for ((provider, model), value) in acc {
        let success_rate = (value.total > 0).then(|| value.ok as f64 / value.total as f64);
        let mut ttft = value.ttft;
        ttft.sort_unstable();
        let ttft_p50_ms = (!ttft.is_empty()).then(|| {
            let middle = ttft.len() / 2;
            if ttft.len() % 2 == 0 {
                (f64::from(ttft[middle - 1]) + f64::from(ttft[middle])) / 2.0
            } else {
                f64::from(ttft[middle])
            }
        });
        let ttft_p95_ms = percentile_95(&ttft);
        stats.insert(
            (provider.clone(), model.clone()),
            ModelStats {
                provider,
                model,
                success_rate,
                ttft_p50_ms,
                ttft_p95_ms,
                bench_score: None,
            },
        );
    }
    for (provider, model, score) in store.latest_bench_scores()? {
        stats
            .entry((provider.clone(), model.clone()))
            .or_insert(ModelStats {
                provider,
                model,
                success_rate: None,
                ttft_p50_ms: None,
                ttft_p95_ms: None,
                bench_score: None,
            })
            .bench_score = Some(score);
    }
    Ok(stats.into_values().collect())
}

/// Fewest TTFT samples a p95 may rest on (the N the project uses for latency cells). Below it
/// the p95 stays unset and the router keeps its default first-byte budget.
const MIN_P95_SAMPLES: usize = 20;

/// Nearest-rank p95 of an ascending slice, the value the adaptive first-byte timeout uses.
/// `None` under `MIN_P95_SAMPLES`: a p95 of one or two samples is their maximum, and a budget
/// of twice that cuts off the next normal, slower answer.
fn percentile_95(sorted: &[u32]) -> Option<f64> {
    if sorted.len() < MIN_P95_SAMPLES {
        return None;
    }
    let index = ((sorted.len() as f64 * 0.95).ceil() as usize).saturating_sub(1);
    Some(f64::from(sorted[index.min(sorted.len() - 1)]))
}

/// The scheduler job behind the 60 s score tick (PRD §5.16).
pub struct StatsJob {
    surface: Surface,
}

impl StatsJob {
    pub fn new(surface: Surface) -> Self {
        Self { surface }
    }
}

#[async_trait::async_trait]
impl Job for StatsJob {
    async fn run(&self) -> Result<(), ob_core::ChatError> {
        self.surface.push_auto_stats();
        Ok(())
    }
}

impl Surface {
    /// Pushes the latest score snapshot and rebuilds the chains. Never fails the server: a
    /// store hiccup is logged and the previous snapshot stays.
    pub fn push_auto_stats(&self) {
        match stats_from_store(self.store(), now_ms()) {
            Ok(stats) => {
                let router = self.router();
                router.set_model_stats(stats);
                router.refresh_auto_candidates();
            }
            Err(error) => tracing::warn!(%error.message, "auto stats refresh failed"),
        }
        if let Err(error) = self.refresh_unstable_models() {
            tracing::warn!(%error.message, "stable model refresh failed");
        }
    }
}

// --- JSON shapes --------------------------------------------------------------------------

/// Every profile with its current top three candidates.
fn profiles_json(surface: &Surface) -> Result<Value, ApiError> {
    let stats = stats_from_store(surface.store(), now_ms())?;
    let out: Vec<Value> = surface
        .store()
        .auto_profiles()?
        .into_iter()
        .map(|row| profile_json(surface, &row, &stats))
        .collect();
    Ok(Value::Array(out))
}

fn profiles_json_one(surface: &Surface, name: &str) -> Result<Value, ApiError> {
    let row = surface
        .store()
        .auto_profile(name)?
        .ok_or_else(|| ApiError::not_found(name))?;
    let stats = stats_from_store(surface.store(), now_ms())?;
    Ok(profile_json(surface, &row, &stats))
}

fn profile_json(surface: &Surface, row: &AutoProfileRow, stats: &[ModelStats]) -> Value {
    let profile = match to_router_profile(row) {
        Ok(profile) => profile,
        Err(_) => AutoProfile {
            name: short_name(&row.name).to_string(),
            ..AutoProfile::new(short_name(&row.name))
        },
    };
    let candidates = candidates(surface, &profile, stats);
    json!({
        "name": row.name,
        "required": {
            "tools": profile.require.tools,
            "vision": profile.require.vision,
            "reasoning": profile.require.reasoning,
            "min_context": profile.require.min_context.unwrap_or(0),
        },
        "allow_providers": row.allow_providers,
        "deny_providers": row.deny_providers,
        "weights": {
            "success": profile.weights.success,
            "ttft": profile.weights.ttft,
            "bench": profile.weights.bench,
        },
        "candidates": candidates,
        "seed": row.seed,
    })
}

/// The same ranking the router uses, from the data the store can see. Router-only state
/// (cooldown, live quota) is not visible here; the router remains the authority on routing.
fn candidates(surface: &Surface, profile: &AutoProfile, stats: &[ModelStats]) -> Vec<Value> {
    let allowed = |provider: &str| {
        !profile.providers.deny.iter().any(|deny| deny == provider)
            && (profile.providers.allow.is_empty()
                || profile
                    .providers
                    .allow
                    .iter()
                    .any(|allow| allow == provider))
    };
    let accounts = surface.store().list_accounts().unwrap_or_default();
    let ready: HashMap<String, bool> = accounts
        .iter()
        .filter(|row| !row.disabled && row.status == ob_core::AccountStatus::Active)
        .fold(HashMap::new(), |mut map, row| {
            map.insert(row.provider.clone(), true);
            map
        });
    let live = surface.live_providers();
    let stats: HashMap<(String, String), &ModelStats> = stats
        .iter()
        .map(|stat| ((stat.provider.clone(), stat.model.clone()), stat))
        .collect();
    let mut scored: Vec<(String, f64, Option<f64>)> = surface
        .store()
        .list_models(None)
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.offered() && row.listed)
        .filter(|row| allowed(&row.provider))
        .filter(|row| {
            // The free lane has no account rows but is routable when it is live.
            ready.contains_key(&row.provider) || (row.provider == "free" && live.contains("free"))
        })
        .filter(|row| !profile.require.tools || row.caps.tools == Cap::Yes)
        .filter(|row| !profile.require.vision || row.caps.vision == Cap::Yes)
        .filter(|row| !profile.require.reasoning || row.caps.reasoning == Cap::Yes)
        .filter(|row| {
            profile
                .require
                .min_context
                .is_none_or(|min| row.context.is_some_and(|context| context >= min))
        })
        .map(|row| {
            let stat = stats.get(&(row.provider.clone(), row.id.clone())).copied();
            let ttft = stat.and_then(|stat| stat.ttft_p50_ms);
            // The router's own formula, so the dashboard shows the order it routes by.
            let score = ob_router::auto_score(stat, &profile.weights);
            (format!("{}/{}", row.provider, row.id), score, ttft)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.2.unwrap_or(f64::MAX)
                    .partial_cmp(&b.2.unwrap_or(f64::MAX))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.0.cmp(&b.0))
    });
    scored
        .into_iter()
        .take(3)
        .map(|(model, score, _)| json!({"model": model, "score": score}))
        .collect()
}
