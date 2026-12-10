//! Admin handlers (PRD §6, `.briefs/m1-admin-contract.md`). Shapes are fixed here; the
//! domain decisions live in [`crate::surface`].

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::Value;

use crate::{
    Ctx,
    handlers::AdminJson,
    http_error::envelope,
    surface::{AccountQuery, ApiError, RequestQuery},
};

fn ok(value: Value) -> Response {
    Json(value).into_response()
}

fn created(value: Value) -> Response {
    (StatusCode::CREATED, Json(value)).into_response()
}

fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

fn failure(error: ApiError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    envelope(status, &error.message, error_type(status), &error.code)
}

fn error_type(status: StatusCode) -> &'static str {
    match status.as_u16() {
        401 | 403 => "authentication_error",
        429 => "rate_limit_error",
        status if status >= 500 => "server_error",
        _ => "invalid_request_error",
    }
}

fn result(result: Result<Value, ApiError>, created_status: bool) -> Response {
    match result {
        Ok(value) if created_status => created(value),
        Ok(value) => ok(value),
        Err(error) => failure(error),
    }
}

fn empty(result: Result<(), ApiError>) -> Response {
    match result {
        Ok(()) => no_content(),
        Err(error) => failure(error),
    }
}

// --- providers ----------------------------------------------------------------------------

pub(crate) async fn list_providers(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.providers_json(), false)
}

pub(crate) async fn get_provider(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    result(ctx.surface.provider_object(&id), false)
}

pub(crate) async fn add_provider(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.add_provider(body).await, true)
}

pub(crate) async fn merge_providers(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.merge_providers(body).await, false)
}

pub(crate) async fn patch_provider(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.patch_provider(&id, body).await, false)
}

pub(crate) async fn delete_provider(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    empty(ctx.surface.delete_provider(&id))
}

pub(crate) async fn test_connection(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.test_connection(body).await, false)
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct ProviderTestBody {
    #[serde(default)]
    model: Option<String>,
}

pub(crate) async fn test_provider(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    AdminJson(body): AdminJson<ProviderTestBody>,
) -> Response {
    ok(ctx.surface.test_provider(&id, body.model.as_deref()).await)
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct TestAllBody {
    #[serde(default)]
    providers: Vec<String>,
}

pub(crate) async fn test_all(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<TestAllBody>,
) -> Response {
    result(ctx.surface.test_all(body.providers).await, false)
}

pub(crate) async fn put_avatar(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    result(ctx.surface.set_avatar_image(&id, &body), false)
}

pub(crate) async fn delete_avatar(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    result(ctx.surface.delete_avatar_image(&id), false)
}

/// The uploaded avatar. The type is fixed from the sniffed bytes and `nosniff` stops a
/// browser from reading it as anything else; the sandbox CSP keeps a direct visit inert.
pub(crate) async fn get_avatar(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    match ctx.surface.avatar_image(&id) {
        Ok((mime, bytes)) => (
            [
                (axum::http::header::CONTENT_TYPE, mime),
                (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (axum::http::header::CACHE_CONTROL, "private, max-age=86400"),
                (
                    axum::http::header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; sandbox",
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(error) => failure(error),
    }
}

// --- accounts -----------------------------------------------------------------------------

pub(crate) async fn list_accounts(
    State(ctx): State<Ctx>,
    Query(query): Query<AccountQuery>,
) -> Response {
    result(ctx.surface.accounts_json(&query), false)
}

pub(crate) async fn add_account(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.add_account(body).await, true)
}

pub(crate) async fn import_account(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    match ctx.surface.import_account(body).await {
        Ok(value) => (StatusCode::CREATED, Json(value)).into_response(),
        Err(error) => failure(error),
    }
}

pub(crate) async fn patch_account(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.patch_account(&id, body).await, false)
}

pub(crate) async fn delete_account(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    empty(ctx.surface.delete_account(&id))
}

pub(crate) async fn rotate_account(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    result(ctx.surface.rotate_account(&id).await, false)
}

pub(crate) async fn probe_account(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    match ctx.surface.probe_account(&id).await {
        Ok(value) => ok(value),
        Err(error) => failure(error),
    }
}

pub(crate) async fn reset_session(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    match ctx.surface.reset_session(&id).await {
        Ok(()) => no_content(),
        Err(error) => failure(error),
    }
}

// --- login flows --------------------------------------------------------------------------

pub(crate) async fn login_start(
    State(ctx): State<Ctx>,
    headers: HeaderMap,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    // Mirrors `GET /api/admin/capabilities`: a tunnel request is remote even when it lands
    // on the Mac, and a host without ONEBRIDGE_BROWSER_LOGIN cannot open Chrome.
    let allow_browser = ctx.config.browser_login && !crate::auth::has_tunnel_header(&headers);
    match crate::surface::Surface::start_login(&ctx.surface, body, allow_browser).await {
        Ok(value) => ok(value),
        Err(error) => failure(error),
    }
}

pub(crate) async fn login_status(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    result(ctx.surface.login_status(&id), false)
}

pub(crate) async fn login_cancel(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    match ctx.surface.cancel_login(&id).await {
        Ok(()) => no_content(),
        Err(error) => failure(error),
    }
}

pub(crate) async fn login_complete(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    match ctx.surface.complete_login(&id, body).await {
        Ok(()) => no_content(),
        Err(error) => failure(error),
    }
}

// --- models -------------------------------------------------------------------------------

#[derive(Default, serde::Deserialize)]
pub(crate) struct ModelsQuery {
    #[serde(default)]
    provider: Option<String>,
}

pub(crate) async fn list_models(
    State(ctx): State<Ctx>,
    Query(query): Query<ModelsQuery>,
) -> Response {
    result(ctx.surface.models_json(query.provider.as_deref()), false)
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct SyncBody {
    #[serde(default)]
    provider: Option<String>,
}

pub(crate) async fn patch_model(
    State(ctx): State<Ctx>,
    Path((provider, model)): Path<(String, String)>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(
        ctx.surface.patch_model_override(&provider, &model, body),
        false,
    )
}

pub(crate) async fn delete_model_override(
    State(ctx): State<Ctx>,
    Path((provider, model)): Path<(String, String)>,
) -> Response {
    empty(ctx.surface.delete_model_override(&provider, &model))
}

pub(crate) async fn remove_model(
    State(ctx): State<Ctx>,
    Path((provider, model)): Path<(String, String)>,
) -> Response {
    empty(ctx.surface.remove_model(&provider, &model))
}

pub(crate) async fn restore_model(
    State(ctx): State<Ctx>,
    Path((provider, model)): Path<(String, String)>,
) -> Response {
    let restored = ctx.surface.restore_model(&provider, &model);
    if restored.is_ok() {
        // A restored model is unchecked; check it now instead of at the next sweep.
        let surface = ctx.surface.clone();
        tokio::spawn(async move {
            if let Err(error) = crate::health::sweep(&surface, Some(&provider)).await {
                tracing::warn!(error = %error.message, "model health sweep after a restore failed");
            }
        });
    }
    empty(restored)
}

#[derive(serde::Deserialize)]
pub(crate) struct BulkModelsBody {
    models: Vec<BulkModel>,
}

#[derive(serde::Deserialize)]
struct BulkModel {
    provider: String,
    model_id: String,
}

impl BulkModelsBody {
    fn pairs(self) -> Vec<(String, String)> {
        self.models
            .into_iter()
            .map(|model| (model.provider, model.model_id))
            .collect()
    }
}

pub(crate) async fn remove_models(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<BulkModelsBody>,
) -> Response {
    result(ctx.surface.remove_models(body.pairs()), false)
}

pub(crate) async fn restore_models(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<BulkModelsBody>,
) -> Response {
    let models = body.pairs();
    let providers: std::collections::BTreeSet<String> = models
        .iter()
        .map(|(provider, _)| provider.clone())
        .collect();
    let restored = ctx.surface.restore_models(models);
    if restored
        .as_ref()
        .is_ok_and(|value| value["restored"].as_u64() > Some(0))
    {
        // Restored models are unchecked; check their providers now, one after another.
        let surface = ctx.surface.clone();
        tokio::spawn(async move {
            for provider in providers {
                if let Err(error) = crate::health::sweep(&surface, Some(&provider)).await {
                    tracing::warn!(error = %error.message, "model health sweep after a restore failed");
                }
            }
        });
    }
    result(restored, false)
}

pub(crate) async fn remove_gone_models(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<SyncBody>,
) -> Response {
    result(
        ctx.surface.remove_gone_models(body.provider.as_deref()),
        false,
    )
}

pub(crate) async fn sync_models(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<SyncBody>,
) -> Response {
    match ctx.surface.sync_models(body.provider.as_deref()).await {
        Ok(value) => {
            // New models stay hidden until they pass a check; a manual sync checks them now
            // instead of at the next 2-hourly sweep (PRD §5.6.2).
            let surface = ctx.surface.clone();
            let provider = body.provider.clone();
            tokio::spawn(async move {
                if let Err(error) = crate::health::sweep(&surface, provider.as_deref()).await {
                    tracing::warn!(error = %error.message, "model health sweep after a sync failed");
                }
            });
            ok(value)
        }
        Err(error) => failure(error),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct TestModelBody {
    model: String,
    #[serde(default)]
    account_id: Option<String>,
    /// Custom user message; the default is the short built-in ping.
    #[serde(default)]
    prompt: Option<String>,
}

pub(crate) async fn test_model(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<TestModelBody>,
) -> Response {
    if body.model.trim().is_empty() {
        return failure(ApiError::new(400, "model_required", "model is required"));
    }
    result(
        ctx.surface
            .test_model(
                &body.model,
                body.account_id.as_deref(),
                body.prompt.as_deref(),
            )
            .await,
        false,
    )
}

// --- observe (.briefs/m3-observe-contract.md) ----------------------------------------------

pub(crate) async fn list_requests(
    State(ctx): State<Ctx>,
    Query(query): Query<RequestQuery>,
) -> Response {
    result(ctx.surface.admin_requests(&query), false)
}

pub(crate) async fn import_sources(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.import_sources().await, false)
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct ImportBody {
    #[serde(default)]
    sources: Option<Vec<String>>,
    /// Import gsb accounts active (cut-over only; the default pauses them).
    #[serde(default)]
    activate: bool,
}

pub(crate) async fn run_import(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<ImportBody>,
) -> Response {
    result(
        ctx.surface.run_import(body.sources, body.activate).await,
        false,
    )
}

pub(crate) async fn request_facets(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.request_facets(), false)
}

pub(crate) async fn request_detail(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    result(ctx.surface.admin_request(&id), false)
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct UsageQuery {
    #[serde(default)]
    days: Option<u32>,
    #[serde(default)]
    provider: Option<String>,
    /// Filters every aggregate to one API key.
    #[serde(default)]
    key: Option<String>,
}

pub(crate) async fn usage(State(ctx): State<Ctx>, Query(query): Query<UsageQuery>) -> Response {
    let days = query.days.unwrap_or(7);
    if !matches!(days, 7 | 30 | 90 | 112) {
        return failure(ApiError::invalid("days must be 7, 30, 90 or 112"));
    }
    result(
        ctx.surface
            .usage_json(days, query.provider.as_deref(), query.key.as_deref()),
        false,
    )
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct LatencyQuery {
    #[serde(default)]
    last: Option<u32>,
    #[serde(default)]
    provider: Option<String>,
}

/// `GET /api/admin/stats/latency`: median split of the last `last` (default 50, 1..=1000)
/// timed commits, optionally for one provider.
pub(crate) async fn latency(State(ctx): State<Ctx>, Query(query): Query<LatencyQuery>) -> Response {
    let last = query.last.unwrap_or(50);
    if !(1..=1000).contains(&last) {
        return failure(ApiError::invalid("last must be 1..1000"));
    }
    result(
        ctx.surface.latency_split(last, query.provider.as_deref()),
        false,
    )
}

pub(crate) async fn overview(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.overview_json(), false)
}

pub(crate) async fn doctor(State(ctx): State<Ctx>) -> Response {
    ok(ctx.surface.doctor_json())
}

// --- manage (.briefs/m3-manage-contract.md) ------------------------------------------------

pub(crate) async fn list_combos(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.combos_json(), false)
}

pub(crate) async fn put_combo(
    State(ctx): State<Ctx>,
    Path(name): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.put_combo(&name, body), false)
}

pub(crate) async fn delete_combo(State(ctx): State<Ctx>, Path(name): Path<String>) -> Response {
    empty(ctx.surface.delete_combo(&name))
}

pub(crate) async fn routing_policy(State(ctx): State<Ctx>) -> Response {
    ok(ctx.surface.routing_policy_json())
}

pub(crate) async fn put_routing_policy(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.put_routing_policy(body), false)
}

pub(crate) async fn list_aliases(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.aliases_json(), false)
}

pub(crate) async fn create_alias(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.add_alias(body), true)
}

pub(crate) async fn delete_alias(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<i64>() else {
        return failure(ApiError::not_found(&id));
    };
    empty(ctx.surface.delete_alias(id))
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct PromptQuery {
    #[serde(default)]
    target_kind: Option<String>,
    #[serde(default)]
    target: Option<String>,
}

pub(crate) async fn list_prompts(
    State(ctx): State<Ctx>,
    Query(query): Query<PromptQuery>,
) -> Response {
    result(
        ctx.surface
            .system_prompts_json(query.target_kind.as_deref(), query.target.as_deref()),
        false,
    )
}

pub(crate) async fn create_prompt(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.put_system_prompt(None, body), true)
}

pub(crate) async fn update_prompt(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.put_system_prompt(Some(&id), body), false)
}

pub(crate) async fn delete_prompt(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    empty(ctx.surface.delete_system_prompt(&id))
}

pub(crate) async fn system_info(State(ctx): State<Ctx>) -> Response {
    let mut value = ctx.surface.system_json();
    value["uptime_s"] = serde_json::json!(ctx.started.elapsed().as_secs());
    ok(value)
}

pub(crate) async fn list_peers(State(ctx): State<Ctx>) -> Response {
    result(ctx.surface.peers_json(), false)
}

pub(crate) async fn create_peer(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.add_peer(body), true)
}

pub(crate) async fn delete_peer(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    empty(ctx.surface.delete_peer(&id))
}

pub(crate) async fn test_peer(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    match ctx.surface.test_peer(&id).await {
        Ok(value) => ok(value),
        Err(error) => failure(error),
    }
}

pub(crate) async fn telegram_test(State(ctx): State<Ctx>) -> Response {
    ok(ctx.surface.telegram_test().await)
}
