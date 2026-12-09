//! The benchmark suite and its scheduler job (PRD §5.16).
//!
//! Five short prompts are scored by deterministic checks, never by another model. A run goes
//! through the router like a normal request, so the score reflects what a client would get.
//! Results live in `bench_runs`; the nightly job stays inside each provider's request budget.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

use axum::{
    Json,
    body::Bytes,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use ob_core::{ChatEvent, ChatRequest, Job, Message, Role};
use ob_router::{AccountFilter, Target};
use ob_store::BenchRunRow;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Ctx,
    http_error::envelope,
    surface::{ApiError, Surface},
};

/// The nightly job wakes every 15 minutes and starts once per night, at or after the stored
/// hour. The write is local SQLite; the cost is a `settings` read.
pub const NIGHTLY_EVERY: Duration = Duration::from_secs(15 * 60);

/// Requests one benchmark run spends: one per category.
const RUN_REQUESTS: usize = 5;

/// The suite is small; a hung provider must not hold the job forever.
const RUN_TIMEOUT: Duration = Duration::from_secs(60);

/// What a provider may spend in one night when the settings do not say otherwise.
const DEFAULT_BUDGET: u64 = 20;

#[derive(Default, Deserialize)]
pub(crate) struct BenchQuery {
    model: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RunBody {
    model: Option<String>,
    provider: Option<String>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn failure(error: ApiError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    envelope(status, &error.message, "invalid_request_error", &error.code)
}

// --- routes -------------------------------------------------------------------------------

pub(crate) async fn list(State(ctx): State<Ctx>, Query(query): Query<BenchQuery>) -> Response {
    match ctx.store.bench_runs(query.model.as_deref()) {
        Ok(rows) => Json(Value::Array(rows.into_iter().map(run_json).collect())).into_response(),
        Err(error) => failure(error.into()),
    }
}

pub(crate) async fn run(State(ctx): State<Ctx>, body: Bytes) -> Response {
    let body: RunBody = if body.is_empty() {
        RunBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(error) => return failure(ApiError::invalid(format!("invalid JSON body: {error}"))),
        }
    };
    match queue(
        &ctx.surface,
        body.model.as_deref(),
        body.provider.as_deref(),
    ) {
        Ok((queued, _handle)) => {
            (StatusCode::ACCEPTED, Json(json!({"queued": queued}))).into_response()
        }
        Err(error) => failure(error),
    }
}

/// A queued manual bench run: how many models were selected and a handle that yields the
/// rows as they finish. Dropping the handle does not stop the runs.
pub(crate) type BenchQueue = (usize, Option<tokio::task::JoinHandle<Vec<BenchRunRow>>>);

/// Selection and spawning shared by `POST /api/admin/bench/run` and the MCP `bench_run`
/// tool: one run per provider at a time, and a manual run never spends the nightly budget.
pub(crate) fn queue(
    surface: &Surface,
    model: Option<&str>,
    provider: Option<&str>,
) -> Result<BenchQueue, ApiError> {
    let selected = select_models(surface, model, provider, false)?;
    let queued = selected.len();
    let handle = if queued > 0 {
        let surface = surface.clone();
        Some(tokio::spawn(
            async move { run_models(&surface, selected).await },
        ))
    } else {
        None
    };
    Ok((queued, handle))
}

pub(crate) fn run_json(row: BenchRunRow) -> Value {
    json!({
        "id": row.id,
        "model": row.model,
        "provider": row.provider,
        "started_ms": row.started_ms,
        "score_total": row.score_total,
        "scores": row.scores,
        "ttft_ms": row.ttft_ms,
        "tokens_per_s": row.tokens_per_s,
        "tokens_used": row.tokens_used,
    })
}

// --- model selection ----------------------------------------------------------------------

#[derive(Clone, Debug)]
struct JobModel {
    provider: String,
    model: String,
}

/// Resolves the request filter to concrete provider+upstream-model pairs. `due_only` is the
/// nightly rule: `new`, or not benchmarked in the last seven days.
fn select_models(
    surface: &Surface,
    model: Option<&str>,
    provider: Option<&str>,
    due_only: bool,
) -> Result<Vec<JobModel>, ApiError> {
    let rows = surface.store().list_models(None)?;
    let mut selected: Vec<JobModel> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        if !row.offered() {
            continue;
        }
        if provider.is_some_and(|provider| provider != row.provider) {
            continue;
        }
        let public_id = format!("{}/{}", row.provider, row.id);
        if let Some(wanted) = model {
            let matches = wanted == public_id || wanted == row.id;
            if !matches {
                continue;
            }
        } else if due_only {
            let due = row.state == "new"
                || surface
                    .store()
                    .last_bench_ms(&row.provider, &row.id)?
                    .is_none_or(|last| now_ms() - last >= 7 * 24 * 60 * 60 * 1000);
            if !due {
                continue;
            }
        }
        if seen.insert((row.provider.clone(), row.id.clone())) {
            selected.push(JobModel {
                provider: row.provider,
                model: row.id,
            });
        }
    }
    if model.is_some() && selected.is_empty() {
        return Err(ApiError::invalid("unknown model"));
    }
    selected.sort_by(|a, b| (&a.provider, &a.model).cmp(&(&b.provider, &b.model)));
    Ok(selected)
}

// --- nightly job --------------------------------------------------------------------------

pub struct NightlyJob {
    surface: Surface,
}

impl NightlyJob {
    pub fn new(surface: Surface) -> Self {
        Self { surface }
    }
}

#[async_trait::async_trait]
impl Job for NightlyJob {
    async fn run(&self) -> Result<(), ob_core::ChatError> {
        let settings = self
            .surface
            .store()
            .setting("bench")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let hour = settings
            .get("hour")
            .and_then(Value::as_str)
            .map(parse_hour)
            .unwrap_or(2 * 60);
        let now = now_ms();
        // The nightly hour is wall-clock time in ONEBRIDGE_TZ (PRD §5.10).
        let (day, minutes) = local_day_minutes(now, self.surface.utc_offset_minutes());
        let last_night = self
            .surface
            .store()
            .setting("bench.last_night")
            .ok()
            .flatten()
            .and_then(|value| value.as_i64());
        if minutes < hour || last_night == Some(day) {
            return Ok(());
        }
        // Mark the night before running so a long run cannot start twice.
        let _ = self
            .surface
            .store()
            .set_setting("bench.last_night", &json!(day));
        // `enabled` is missing on settings written before the switch existed: still on.
        if settings.get("enabled").and_then(Value::as_bool) == Some(false) {
            self.surface.publish_event(
                "bench.skipped",
                "nightly benchmark skipped: turned off in Settings".to_string(),
                json!({"reason": "disabled"}),
            );
            return Ok(());
        }

        let budgets = nightly_budgets(&settings);
        let mut models = match select_models(&self.surface, None, None, true) {
            Ok(models) => models,
            Err(_) => return Ok(()),
        };
        // Spend the budget in provider order, five requests at a time.
        let mut remaining: HashMap<String, u64> = budgets;
        models.retain(|model| {
            let fallback = default_budget(&model.provider);
            let left = remaining.entry(model.provider.clone()).or_insert(fallback);
            if *left >= RUN_REQUESTS as u64 {
                *left -= RUN_REQUESTS as u64;
                true
            } else {
                false
            }
        });
        run_models(&self.surface, models).await;
        Ok(())
    }
}

/// `(local day number, local minute of day)` for a UTC instant and offset in minutes.
fn local_day_minutes(now_ms: i64, offset_minutes: i32) -> (i64, i64) {
    let local = now_ms / 1000 + i64::from(offset_minutes) * 60;
    let day = local.div_euclid(86_400);
    let minutes = local.rem_euclid(86_400) / 60;
    (day, minutes)
}

fn parse_hour(text: &str) -> i64 {
    let mut parts = text.split(':');
    let hour = parts.next().and_then(|part| part.parse::<i64>().ok());
    let minute = parts.next().and_then(|part| part.parse::<i64>().ok());
    match (hour, minute) {
        (Some(hour), Some(minute)) if (0..24).contains(&hour) && (0..60).contains(&minute) => {
            hour * 60 + minute
        }
        _ => 2 * 60,
    }
}

/// The nightly default: 20 requests per provider, none for Antigravity (its quota is the
/// most expensive; PRD §5.16).
fn default_budget(provider: &str) -> u64 {
    if provider == "antigravity" {
        0
    } else {
        DEFAULT_BUDGET
    }
}

fn nightly_budgets(settings: &Value) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    if let Some(map) = settings.get("nightly_budget").and_then(Value::as_object) {
        for (provider, value) in map {
            if let Some(budget) = value.as_u64() {
                out.insert(provider.clone(), budget);
            }
        }
    }
    out
}

// --- running ------------------------------------------------------------------------------

/// One run per provider at a time, shared by the nightly job and manual runs (PRD §5.16).
fn provider_locks() -> &'static tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>> {
    static LOCKS: LazyLock<tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));
    &LOCKS
}

pub(crate) async fn provider_lock(provider: &str) -> tokio::sync::OwnedMutexGuard<()> {
    let lock = {
        let mut locks = provider_locks().lock().await;
        Arc::clone(locks.entry(provider.to_string()).or_default())
    };
    lock.lock_owned().await
}

/// Runs the suite over the selected models, one provider at a time. Failures are recorded as
/// zero scores, so one broken model never stops the rest.
async fn run_models(surface: &Surface, models: Vec<JobModel>) -> Vec<BenchRunRow> {
    let mut finished = Vec::with_capacity(models.len());
    for model in models {
        let _guard = provider_lock(&model.provider).await;
        match run_one(surface, &model).await {
            Ok(Some(row)) => finished.push(row),
            Ok(None) => {}
            Err(message) => {
                tracing::warn!(provider = %model.provider, model = %model.model, %message, "bench run failed");
            }
        }
    }
    finished
}

/// An answer about the lane rather than the model: no account, a rate limit, a quota or a
/// capacity refusal. A bench case that meets one says nothing about the model's quality.
fn lane_refusal(error: &ob_core::ChatError) -> bool {
    matches!(
        error.kind,
        ob_core::Kind::RateLimit
            | ob_core::Kind::Quota
            | ob_core::Kind::Capacity
            | ob_core::Kind::Auth
            | ob_core::Kind::Banned
    ) || matches!(
        error.code.as_deref(),
        Some("no_active_account" | "account_cooling" | "account_busy" | "rpm_limit")
    )
}

/// Runs every case on one model. `Ok(None)`: the lane refused (see [`lane_refusal`]), so the
/// run stopped at that case and stored nothing (live bbserver 2026-12-09: score-0 runs for
/// models whose provider had no account).
async fn run_one(surface: &Surface, model: &JobModel) -> Result<Option<BenchRunRow>, String> {
    let started_ms = now_ms();
    let target = Target {
        provider: model.provider.clone(),
        model: model.model.clone(),
    };
    let mut scores = serde_json::Map::new();
    let mut total_ttft: Option<u64> = None;
    let mut tokens_used = 0u64;
    let mut output_tokens = 0u64;
    let mut generation_ms = 0u64;
    for case in cases() {
        match run_case(surface, &target, &case).await {
            Ok((score, used, output, ttft, duration)) => {
                scores.insert(case.name.to_string(), json!(score));
                tokens_used += used;
                output_tokens += output;
                generation_ms += duration.saturating_sub(ttft).max(1);
                total_ttft = Some(total_ttft.map_or(ttft, |old| old.min(ttft)));
            }
            Err(error) if lane_refusal(&error) => {
                tracing::info!(
                    provider = %model.provider,
                    model = %model.model,
                    case = case.name,
                    error = %error.message,
                    "bench skipped: the lane cannot answer"
                );
                surface.publish_event(
                    "bench.skipped",
                    format!(
                        "bench skipped {}/{}: {}",
                        model.provider, model.model, error.message
                    ),
                    json!({"provider": model.provider, "model": model.model,
                           "code": error.code}),
                );
                return Ok(None);
            }
            Err(error) => {
                tracing::warn!(model = %model.model, case = case.name, message = %error.message, "bench case failed");
                scores.insert(case.name.to_string(), json!(0));
            }
        }
    }
    let score_total = if scores.is_empty() {
        0
    } else {
        let sum: u64 = scores.values().filter_map(Value::as_u64).sum();
        sum / scores.len() as u64
    };
    let row = BenchRunRow {
        id: uuid::Uuid::new_v4().to_string(),
        model: model.model.clone(),
        provider: model.provider.clone(),
        started_ms,
        score_total: score_total as i64,
        scores: Value::Object(scores),
        ttft_ms: total_ttft.map(|value| value as i64),
        tokens_per_s: if generation_ms > 0 {
            output_tokens as f64 * 1000.0 / generation_ms as f64
        } else {
            0.0
        },
        tokens_used: tokens_used as i64,
    };
    let summary = json!({
        "id": row.id,
        "model": row.model,
        "provider": row.provider,
        "score_total": row.score_total,
    });
    if let Err(error) = surface.store().insert_bench_run(row.clone()) {
        return Err(error.to_string());
    }
    surface.publish_event(
        "bench.finished",
        format!("bench finished for {}/{}", model.provider, model.model),
        summary,
    );
    Ok(Some(row))
}

async fn run_case(
    surface: &Surface,
    target: &Target,
    case: &Case,
) -> Result<(u64, u64, u64, u64, u64), ob_core::ChatError> {
    let request = case.request(&target.model);
    let answer = route_once(surface, target, &AccountFilter::Any, request, RUN_TIMEOUT).await?;
    let score = if (case.check)(&answer.content) {
        100
    } else {
        0
    };
    Ok((
        score,
        answer.used,
        answer.output,
        answer.ttft_ms,
        answer.duration_ms,
    ))
}

/// One collected answer from [`route_once`].
pub(crate) struct RoutedAnswer {
    pub(crate) content: String,
    pub(crate) used: u64,
    pub(crate) output: u64,
    pub(crate) ttft_ms: u64,
    pub(crate) duration_ms: u64,
}

/// Sends one request through the router like a client would (every gate, quota rule and
/// reserve applies) and reads the whole answer. Nothing is written to the request log, so
/// usage and `auto/*` stats never see it. Shared by the bench and the health sweep.
pub(crate) async fn route_once(
    surface: &Surface,
    target: &Target,
    filter: &AccountFilter,
    request: ChatRequest,
    timeout: Duration,
) -> Result<RoutedAnswer, ob_core::ChatError> {
    let timed_out = |what: &str| {
        ob_core::ChatError::new(ob_core::Kind::Upstream, format!("timed out {what}"))
            .with_code("timeout")
    };
    let router = surface.router();
    let started = Instant::now();
    let routed = tokio::time::timeout(timeout, router.chat(target, filter, request))
        .await
        .map_err(|_| timed_out("before the first token"))??;
    let ttft_ms = started.elapsed().as_millis() as u64;
    let mut stream = routed.stream;
    let mut content = String::new();
    let mut used = 0u64;
    let mut output = 0u64;
    let collect = async {
        while let Some(item) = stream.next().await {
            match item {
                Ok(ChatEvent::Delta(text)) => content.push_str(&text),
                Ok(ChatEvent::ToolCall {
                    name, arguments, ..
                }) => {
                    content.push_str(&format!("tool:{}:{arguments}", name.unwrap_or_default()));
                }
                Ok(ChatEvent::Usage(usage)) => {
                    used = used.max(usage.input + usage.output);
                    output = output.max(usage.output);
                }
                Ok(ChatEvent::Done(_)) => break,
                Ok(_) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    };
    tokio::time::timeout(timeout, collect)
        .await
        .map_err(|_| timed_out("while reading the answer"))??;
    Ok(RoutedAnswer {
        content,
        used,
        output,
        ttft_ms,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

struct Case {
    name: &'static str,
    prompt: &'static str,
    tools: Option<Vec<Value>>,
    check: fn(&str) -> bool,
}

impl Case {
    fn request(&self, model: &str) -> ChatRequest {
        ChatRequest {
            model: model.to_string(),
            messages: vec![Message {
                role: Role::User,
                content: Value::String(self.prompt.to_string()),
                name: None,
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            }],
            tools: self.tools.clone(),
            tool_choice: None,
            max_tokens: Some(256),
            temperature: Some(0.0),
            top_p: None,
            stop: None,
            response_format: None,
            reasoning_effort: None,
            extra: Default::default(),
            allow_model_fallback: false,
            conversation_key: None,
        }
    }
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "tools",
            prompt: "Call the add tool with a=2 and b=3.",
            tools: Some(vec![json!({
                "type": "function",
                "function": {
                    "name": "add",
                    "description": "Add two integers",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "a": {"type": "integer"},
                            "b": {"type": "integer"}
                        },
                        "required": ["a", "b"]
                    }
                }
            })]),
            check: |content| {
                let Some(rest) = content.strip_prefix("tool:add:") else {
                    return false;
                };
                let Ok(value) = serde_json::from_str::<Value>(rest) else {
                    return false;
                };
                value.get("a").and_then(Value::as_i64) == Some(2)
                    && value.get("b").and_then(Value::as_i64) == Some(3)
            },
        },
        Case {
            name: "json",
            prompt: "Reply with only this JSON object: {\"answer\": 42}",
            tools: None,
            check: |content| {
                serde_json::from_str::<Value>(content.trim())
                    .ok()
                    .and_then(|value| value.get("answer").and_then(Value::as_i64))
                    == Some(42)
            },
        },
        Case {
            name: "code",
            prompt: "Fix this Rust function so it adds: fn add(a: i32, b: i32) -> i32 { a - b }. Reply with the corrected function only.",
            tools: None,
            check: |content| {
                let compact: String = content.split_whitespace().collect();
                compact.contains("a+b") && !compact.contains("a-b")
            },
        },
        Case {
            name: "math",
            prompt: "Compute 17 * 3 + 9. Reply with only the number.",
            tools: None,
            check: |content| content.trim() == "60",
        },
        Case {
            name: "format",
            prompt: "Reply with exactly OK:42 and nothing else.",
            tools: None,
            check: |content| content.trim() == "OK:42",
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nightly_hour_follows_the_configured_zone() {
        // 2026-01-01T16:30:00Z is 2026-01-02T01:30 in UTC+9.
        let utc_ms = 1_767_285_000_000;
        let (utc_day, utc_minute) = local_day_minutes(utc_ms, 0);
        let (local_day, local_minute) = local_day_minutes(utc_ms, 9 * 60);
        assert_eq!(local_day, utc_day + 1);
        assert_eq!(local_minute, 90);
        assert_eq!(utc_minute, 16 * 60 + 30);
        assert!(local_minute >= parse_hour("02:00") - 60);
    }

    fn surface_with_bench(bench: Value) -> (tempfile::TempDir, Surface, Arc<crate::EventBus>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let key = ob_store::MasterKey::load_or_create(ob_store::MasterKeySource::File(
            &dir.path().join("master.key"),
        ))
        .expect("master key");
        let store = ob_store::Store::open(&dir.path().join("onebridge.db"), key).expect("store");
        store.set_setting("bench", &bench).expect("bench setting");
        let events = Arc::new(crate::EventBus::new(store.clone(), 64));
        let surface = Surface::for_test(
            store,
            Arc::clone(&events),
            ob_router::RouterConfig::default(),
        );
        (dir, surface, events)
    }

    fn skipped(events: &mut tokio::sync::broadcast::Receiver<ob_core::Event>) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(event) = events.try_recv() {
            if event.kind == "bench.skipped" {
                out.push(event.data);
            }
        }
        out
    }

    #[tokio::test]
    async fn a_disabled_bench_skips_the_night_once_and_records_it() {
        let (_dir, surface, bus) = surface_with_bench(json!({"hour": "00:00", "enabled": false}));
        let mut events = bus.subscribe();
        let job = NightlyJob::new(surface.clone());
        job.run().await.expect("job");
        job.run().await.expect("job");
        assert_eq!(skipped(&mut events), vec![json!({"reason": "disabled"})]);
        assert!(
            surface
                .store()
                .setting("bench.last_night")
                .expect("setting")
                .is_some(),
            "the skipped night is marked so the 15-minute wake does not repeat it"
        );
    }

    #[tokio::test]
    async fn a_bench_without_the_flag_runs_as_before() {
        let (_dir, surface, bus) = surface_with_bench(json!({"hour": "00:00"}));
        let mut events = bus.subscribe();
        NightlyJob::new(surface.clone()).run().await.expect("job");
        assert!(skipped(&mut events).is_empty());
    }
}
