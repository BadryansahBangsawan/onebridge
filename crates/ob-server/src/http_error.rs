//! The OpenAI error envelope every route answers with (PRD §6).

use std::time::Duration;

use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

pub(crate) fn envelope(status: StatusCode, message: &str, kind: &str, code: &str) -> Response {
    let body = json!({
        "error": {
            "message": message,
            "type": kind,
            "code": code,
        }
    });
    (status, Json(body)).into_response()
}

pub(crate) fn unauthorized() -> Response {
    envelope(
        StatusCode::UNAUTHORIZED,
        "admin authentication required",
        "authentication_error",
        "unauthorized",
    )
}

pub(crate) fn invalid_admin_key() -> Response {
    envelope(
        StatusCode::UNAUTHORIZED,
        "admin key is missing or wrong",
        "authentication_error",
        "invalid_admin_key",
    )
}

pub(crate) fn too_many(retry_after: Duration) -> Response {
    let seconds = retry_after.as_secs().max(1).to_string();
    let mut response = envelope(
        StatusCode::TOO_MANY_REQUESTS,
        "too many failed admin authentication attempts",
        "rate_limit_error",
        "rate_limited",
    );
    if let Ok(value) = header::HeaderValue::from_str(&seconds) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}
