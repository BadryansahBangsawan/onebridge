//! Embedded dashboard (PRD §7): `crates/ob-server/webui/dist`, built by `make web`.
//!
//! The folder is absent until the web build runs, so the embedder allows a missing folder and
//! `/ui` answers a short note instead. Hashed assets get a long cache; `index.html` never.

use std::borrow::Cow;

use axum::{
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};

const NOTE: &str = "<!doctype html><meta charset=\"utf-8\"><title>OneBridge</title>\
<p>The OneBridge dashboard was not built into this binary. Run <code>make web</code> and rebuild.</p>";

pub(crate) async fn serve(uri: Uri) -> Response {
    let requested = uri
        .path()
        .strip_prefix("/ui")
        .unwrap_or_default()
        .trim_start_matches('/');
    let requested = if requested.is_empty() {
        "index.html"
    } else {
        requested
    };

    if let Some((data, mime)) = asset(requested) {
        return file(requested, data, mime);
    }

    // SPA fallback: a client-side route has no file extension and gets `index.html`.
    let has_extension = requested
        .rsplit('/')
        .next()
        .is_some_and(|name| name.contains('.'));
    if !has_extension && let Some((data, mime)) = asset("index.html") {
        return file("index.html", data, mime);
    }

    match asset("index.html") {
        Some(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
        None => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            NOTE,
        )
            .into_response(),
    }
}

fn file(path: &str, data: Cow<'static, [u8]>, mime: &'static str) -> Response {
    // Vite writes content-hashed files under `assets/`; only those may be cached forever.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, cache)],
        data.into_owned(),
    )
        .into_response()
}

#[cfg(feature = "webui")]
#[derive(rust_embed::RustEmbed)]
// Relative to this crate's manifest. `$CARGO_MANIFEST_DIR` is not expanded without rust-embed's
// `interpolate-folder-path` feature, and `allow_missing` would hide the miss.
#[folder = "webui/dist/"]
#[allow_missing = true]
struct Assets;

#[cfg(feature = "webui")]
fn asset(path: &str) -> Option<(Cow<'static, [u8]>, &'static str)> {
    let file = Assets::get(path)?;
    Some((file.data, mime_for(path)))
}

#[cfg(not(feature = "webui"))]
fn asset(_path: &str) -> Option<(Cow<'static, [u8]>, &'static str)> {
    None
}

#[cfg(feature = "webui")]
fn mime_for(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
