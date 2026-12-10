//! Model health sweep (PRD §5.6.2). Right after every catalog sync, and once shortly after
//! start, each catalog model gets a verdict and every public model list shows only the models
//! that passed:
//!
//! - **Proof by traffic.** A successful client request in the last [`HEALTH_WINDOW`] on an
//!   account that is usable now is a pass; that model is not probed.
//! - **Probe.** Every other model, except on the traffic-only lanes ([`TRAFFIC_ONLY`]), gets
//!   one tiny streamed request through the router (the bench path,
//!   [`crate::bench::route_once`]), so every gate, quota rule and reserve applies and banned,
//!   paused or leased accounts are never dialled. Probes are tagged with
//!   [`ob_router::PROBE_EXTRA`] and never reach the request log, so usage, `auto/*` stats and
//!   provider-health alerts do not see them.
//! - **Verdicts.** Success passes; `model_not_found`/404 hides at once; any other failure counts
//!   toward [`ob_store::HIDE_AFTER_FAILS`]; a rate limit or quota answer is "not checked" for
//!   that model and ends the provider's probes only once no usable account is left (a local
//!   gate refusal ends them at once); a provider without a usable account is not
//!   checked at all.

use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
    time::Duration,
};

use futures::future::join_all;
use ob_core::{AccountId, AccountStatus, ChatError, ChatRequest, Kind, Message, Role};
use ob_router::{AccountFilter, PROBE_EXTRA, Target};
use ob_store::ModelHealth;
use serde_json::{Value, json};

use crate::{
    bench,
    surface::{ApiError, Surface, now_ms},
};

/// How far back real traffic counts as proof, and how often the sweep runs (with the sync).
pub const HEALTH_WINDOW: Duration = Duration::from_secs(2 * 60 * 60);

/// The first sweep waits this long after start, so startup and the first sync settle first.
pub const STARTUP_DELAY: Duration = Duration::from_secs(60);

/// Providers whose models are never probed. An unattended prompt every 2 h per model is the
/// automated pattern that risks an Antigravity ban, so these get verdicts only from real
/// traffic and the catalog (`gone`); a model with no recent traffic keeps its verdict, and one
/// never checked is listed while the provider has a usable account.
const TRAFFIC_ONLY: &[&str] = &["antigravity"];

/// Router gate rejections that say nothing about the upstream (docs/behavior/router.md).
const LOCAL_GATE_CODES: &[&str] = &["rpm_limit", "account_busy"];

/// One probe may take this long to start and to finish its answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const PROBE_PROMPT: &str = "Reply with OK.";
const PROBE_MAX_TOKENS: u32 = 8;

/// One sweep at a time: the job, the startup run and a manual sync may overlap.
static SWEEP: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

/// What one probe found.
#[cfg_attr(test, derive(Debug, PartialEq))]
enum Outcome {
    Verdict(ModelHealth),
    /// A local gate refused (`rpm_limit`, `account_busy`): nothing is recorded and the
    /// provider's sweep ends, since every later probe would meet the same gate.
    StopProvider,
    /// An upstream rate limit or quota answer: no verdict for this model. The sweep goes on
    /// unless the answer left the provider without a usable account (an account-wide cooldown
    /// such as FreePi `hourly_ceiling`). Live bbserver 2026-12-08: a model-scoped 429
    /// (`model_requires_credits`, `model_substitution`) used to end the whole provider's sweep.
    Limited,
    /// Not a statement about the model (no usable account, an account-level refusal).
    NotChecked,
}

/// Runs one sweep over every live provider, or one provider. Returns the verdict counts.
pub async fn sweep(surface: &Surface, provider: Option<&str>) -> Result<Value, ApiError> {
    let _one_at_a_time = SWEEP.lock().await;
    let now = now_ms();
    let live = surface.live_providers();
    let usable = usable_accounts(surface, &live)?;

    let mut proven: HashSet<(String, String)> = HashSet::new();
    let since = now - HEALTH_WINDOW.as_millis() as i64;
    for (provider_id, model, account) in surface.store().model_successes_since(since)? {
        let account_ok = account.is_some_and(|account| {
            usable
                .get(&provider_id)
                .is_some_and(|ids| ids.contains(&account))
        });
        if account_ok {
            proven.insert((provider_id, model));
        }
    }

    let mut todo: HashMap<String, Vec<String>> = HashMap::new();
    let mut passed = 0usize;
    for row in surface.store().list_models(provider)? {
        if !row.offered() || !live.contains(&row.provider) {
            continue;
        }
        if proven.contains(&(row.provider.clone(), row.id.clone())) {
            surface
                .store()
                .record_model_health(&row.provider, &row.id, ModelHealth::Pass, now)?;
            passed += 1;
            continue;
        }
        // Ban risk: no prompt probes on this lane; no traffic means no verdict this round.
        // The account's own catalog is the evidence until then, so a model never checked is
        // listed while an account could serve it (live 2026-12-09: hidden-until-traffic left
        // the lane out of every model list, so no client could pick it).
        if TRAFFIC_ONLY.contains(&row.provider.as_str()) {
            if row.health == "unknown" {
                let servable = usable.get(&row.provider).is_some_and(|ids| !ids.is_empty());
                if row.listed != servable {
                    surface
                        .store()
                        .set_unchecked_model_listed(&row.provider, &row.id, servable)?;
                }
            }
            continue;
        }
        // No usable account: nothing to probe with, so the model is not checked this round.
        if usable.get(&row.provider).is_none_or(HashSet::is_empty) {
            continue;
        }
        todo.entry(row.provider).or_default().push(row.id);
    }

    // Providers run side by side; inside one provider the probes go one after another.
    let runs = todo.into_iter().map(|(provider_id, models)| {
        let accounts = usable.get(&provider_id).cloned().unwrap_or_default();
        probe_provider(surface, provider_id, accounts, models)
    });
    let mut probed = 0usize;
    let mut failed = 0usize;
    for (ok, bad, total) in join_all(runs).await.into_iter().flatten() {
        passed += ok;
        failed += bad;
        probed += total;
    }
    surface.refresh_model_lists()?;
    Ok(json!({"passed": passed, "failed": failed, "probed": probed}))
}

/// Probes one provider's models in order until a local gate refuses or no usable account is
/// left. Returns
/// `(passed, failed, probes sent)`.
async fn probe_provider(
    surface: &Surface,
    provider: String,
    accounts: HashSet<String>,
    models: Vec<String>,
) -> Result<(usize, usize, usize), ApiError> {
    // Only the usable accounts are in scope, so a leased account (which the router does not
    // know about) is never dialled; the router still applies every gate to the rest.
    let mut accounts: Vec<AccountId> = accounts.into_iter().map(AccountId).collect();
    let filter = AccountFilter::Scopes {
        groups: Vec::new(),
        accounts: accounts.clone(),
    };
    // The bench holds the same lock: a provider never runs both at once.
    let _guard = bench::provider_lock(&provider).await;
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut probed = 0usize;
    for model in models {
        probed += 1;
        let target = Target {
            provider: provider.clone(),
            model: model.clone(),
        };
        let outcome = match bench::route_once(
            surface,
            &target,
            &filter,
            probe_request(&model),
            PROBE_TIMEOUT,
        )
        .await
        {
            Ok(_) => Outcome::Verdict(ModelHealth::Pass),
            Err(error) => classify(&error),
        };
        match outcome {
            Outcome::Verdict(verdict) => {
                if verdict == ModelHealth::Pass {
                    passed += 1;
                } else {
                    failed += 1;
                }
                surface
                    .store()
                    .record_model_health(&provider, &model, verdict, now_ms())?;
            }
            Outcome::StopProvider => break,
            Outcome::Limited => {
                // Same rule as `usable_accounts`: the router knows account-wide cooldowns.
                let router = surface.router();
                accounts.retain(|id| !router.account_blocked(id));
                if accounts.is_empty() {
                    break;
                }
            }
            Outcome::NotChecked => {}
        }
    }
    Ok((passed, failed, probed))
}

fn classify(error: &ChatError) -> Outcome {
    let code = error.envelope_code();
    // A per-account refusal (one account's catalog lacks the model) is checked first: the
    // model may be served by the provider's other accounts, so it is not a verdict.
    if error.kind == Kind::Conversation {
        return Outcome::NotChecked;
    }
    if code == "model_not_found" || error.upstream_status == Some(404) {
        return Outcome::Verdict(ModelHealth::Hard("model_not_found".to_string()));
    }
    match error.kind {
        Kind::RateLimit | Kind::Quota if LOCAL_GATE_CODES.contains(&code.as_str()) => {
            Outcome::StopProvider
        }
        Kind::RateLimit | Kind::Quota => Outcome::Limited,
        // Busy for everyone, or an account-level answer: says nothing about the model.
        Kind::Capacity | Kind::Auth | Kind::Banned | Kind::Conversation => Outcome::NotChecked,
        Kind::Upstream | Kind::BadRequest | Kind::Unsupported => {
            Outcome::Verdict(ModelHealth::Fail(code))
        }
    }
}

fn probe_request(model: &str) -> ChatRequest {
    let mut extra = serde_json::Map::new();
    extra.insert(PROBE_EXTRA.to_string(), Value::Bool(true));
    ChatRequest {
        model: model.to_string(),
        messages: vec![Message {
            role: Role::User,
            content: Value::String(PROBE_PROMPT.to_string()),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }],
        tools: None,
        tool_choice: None,
        max_tokens: Some(PROBE_MAX_TOKENS),
        temperature: Some(0.0),
        top_p: None,
        stop: None,
        response_format: None,
        reasoning_effort: None,
        extra,
        allow_model_fallback: false,
        conversation_key: None,
    }
}

/// Accounts per live provider the router could use now: enabled, active, not blocked by a
/// lease, pause or account-wide cooldown. A provider with a shared account (the free lane)
/// counts that one.
fn usable_accounts(
    surface: &Surface,
    live: &HashSet<String>,
) -> Result<HashMap<String, HashSet<String>>, ApiError> {
    let router = surface.router();
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    for row in surface.store().list_accounts()? {
        if !live.contains(&row.provider)
            || row.disabled
            || row.status != AccountStatus::Active
            || surface.account_leased(&row)
            || router.account_blocked(&row.id)
        {
            continue;
        }
        out.entry(row.provider).or_default().insert(row.id.0);
    }
    for provider in live {
        if let Some(shared) = surface
            .provider_handle(provider)
            .and_then(|handle| handle.shared_account())
            && !router.account_blocked(&shared.id)
        {
            out.entry(provider.clone()).or_default().insert(shared.id.0);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live Gemini: one account refused `gemini-4-carbon` as missing from its own catalog
    /// while other accounts served it. A per-account refusal says nothing about the model on
    /// the provider, so it must not hide the model as gone.
    #[test]
    fn a_per_account_catalog_refusal_is_not_a_provider_wide_verdict() {
        let refusal = ChatError::new(Kind::Conversation, "not in this account's catalog")
            .with_code("model_not_found")
            .with_status(404);
        assert_eq!(classify(&refusal), Outcome::NotChecked);

        // The router's own strict-mode answer is still a hard verdict.
        let gone = ChatError::new(Kind::Unsupported, "model is not in the provider catalog")
            .with_code("model_not_found");
        assert_eq!(
            classify(&gone),
            Outcome::Verdict(ModelHealth::Hard("model_not_found".to_string()))
        );
    }
}
