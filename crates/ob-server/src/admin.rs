//! Admin handlers (PRD §6, `.briefs/m1-admin-contract.md`). Shapes are fixed here; the
//! domain decisions live in [`crate::surface`].

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::Value;

use crate::{
    Ctx,
    handlers::AdminJson,
    http_error::envelope,
    surface::{AccountQuery, ApiError},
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

pub(crate) async fn add_provider(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.add_provider(body).await, true)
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

pub(crate) async fn patch_account(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    AdminJson(body): AdminJson<Value>,
) -> Response {
    result(ctx.surface.patch_account(&id, body), false)
}

pub(crate) async fn delete_account(State(ctx): State<Ctx>, Path(id): Path<String>) -> Response {
    empty(ctx.surface.delete_account(&id))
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
    AdminJson(body): AdminJson<Value>,
) -> Response {
    match crate::surface::Surface::start_login(&ctx.surface, body).await {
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

pub(crate) async fn sync_models(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<SyncBody>,
) -> Response {
    match ctx.surface.sync_models(body.provider.as_deref()).await {
        Ok(value) => ok(value),
        Err(error) => failure(error),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct TestModelBody {
    model: String,
}

pub(crate) async fn test_model(
    State(ctx): State<Ctx>,
    AdminJson(body): AdminJson<TestModelBody>,
) -> Response {
    if body.model.trim().is_empty() {
        return failure(ApiError::new(400, "model_required", "model is required"));
    }
    ok(ctx.surface.test_model(&body.model).await)
}
