//! The optional MCP tools, installed once by `onebridge serve` (PRD §6.2).
//!
//! `ob-server` serves `/mcp` but never imports a provider crate, so the media tools, the Mac
//! `agy` tools, the peer list and the table-backed combo store are built here and handed over
//! through `ob_server::mcp::install_hooks`. A hook that is `None` removes its tools from the
//! list instead of failing at call time.

use std::{process::Stdio, sync::Arc, time::Duration};

use futures::future::BoxFuture;
use ob_core::{
    ChatError,
    provider::{MediaKind, MediaMaker},
};
use ob_server::{
    mcp::{AgyAdmin, ComboStore, Hooks, MediaProvider, MediaResult, PeerStatus, install_hooks},
    media::MediaStore,
    surface::Surface,
};
use ob_store::Store;
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use serde_json::{Value, json};

/// Below this, a subprocess call is not an `agy` command but a hung one.
const AGY_TIMEOUT: Duration = Duration::from_secs(90);

pub fn install(
    store: Store,
    surface: Surface,
    media: Arc<MediaStore>,
    gemini: Option<Arc<ob_gemini::GeminiProvider>>,
) {
    install_hooks(Hooks {
        media: gemini.map(|gemini| {
            Arc::new(GeminiMedia {
                gemini,
                surface: surface.clone(),
                media,
            }) as Arc<dyn MediaProvider>
        }),
        agy: agy_admin(),
        peers: Some(Arc::new(PeerList {
            surface: surface.clone(),
        })),
        combos: Some(Arc::new(TableCombos { store })),
    });
}

// -----------------------------------------------------------------------------------------
// Gemini media tools
// -----------------------------------------------------------------------------------------

#[derive(Clone)]
struct GeminiMedia {
    gemini: Arc<ob_gemini::GeminiProvider>,
    surface: Surface,
    media: Arc<MediaStore>,
}

impl MediaProvider for GeminiMedia {
    fn tools(&self) -> Vec<Tool> {
        vec![
            tool(
                "web_search",
                "Grounded Gemini web search: the answer plus its sources.",
                json!({
                    "query": {"type": "string"},
                    "model": {"type": "string", "description": "empty means the first catalog model"}
                }),
                &["query"],
                read_annotations(true),
            ),
            tool(
                "generate_image",
                "Generate an image with Gemini and return a /v1/media/<id> URL.",
                json!({
                    "prompt": {"type": "string"},
                    "model": {"type": "string"},
                    "aspect_ratio": {"type": "string"},
                    "size": {"type": "string"},
                    "format": {"type": "string"}
                }),
                &["prompt"],
                open_world(),
            ),
            tool(
                "generate_video",
                "Generate a video with Gemini and return a /v1/media/<id> URL.",
                json!({
                    "prompt": {"type": "string"},
                    "model": {"type": "string"},
                    "aspect_ratio": {"type": "string"},
                    "duration": {"type": "integer"}
                }),
                &["prompt"],
                open_world(),
            ),
        ]
    }

    fn call(&self, tool: String, arguments: JsonObject) -> BoxFuture<'static, MediaResult> {
        let this = self.clone();
        Box::pin(async move { this.run(&tool, &arguments).await })
    }
}

impl GeminiMedia {
    async fn run(&self, tool: &str, arguments: &JsonObject) -> MediaResult {
        let account = self
            .surface
            .ready_account("gemini")
            .map_err(|error| format!("{}: {}", error.code, error.message))?;
        match tool {
            "web_search" => {
                let query = required(arguments, "query")?;
                let model = text(arguments, "model").unwrap_or_default();
                let grounded = self
                    .gemini
                    .web_search(&account, &query, &model)
                    .await
                    .map_err(chat_error)?;
                let sources: Vec<Value> = grounded
                    .sources
                    .iter()
                    .map(|source| {
                        json!({"url": source.url, "title": source.title, "snippet": source.snippet})
                    })
                    .collect();
                let mut lines = vec![grounded.answer.clone()];
                for source in &grounded.sources {
                    lines.push(format!("- {} {}", source.title, source.url));
                    if !source.snippet.trim().is_empty() {
                        lines.push(format!("  {}", source.snippet));
                    }
                }
                Ok(result(
                    json!({"answer": grounded.answer, "sources": sources}),
                    lines,
                ))
            }
            "generate_image" | "generate_video" => {
                let prompt = required(arguments, "prompt")?;
                let kind = if tool == "generate_image" {
                    MediaKind::Image
                } else {
                    MediaKind::Video
                };
                let mut options = serde_json::Map::new();
                for key in ["model", "aspect_ratio", "size", "format", "duration"] {
                    if let Some(value) = arguments.get(key) {
                        options.insert(key.to_string(), value.clone());
                    }
                }
                let outputs = MediaMaker::generate(
                    &*self.gemini,
                    &account,
                    kind.clone(),
                    &prompt,
                    Value::Object(options),
                )
                .await
                .map_err(chat_error)?;
                let label = match kind {
                    MediaKind::Image => "image",
                    MediaKind::Video => "video",
                };
                let mut urls = Vec::with_capacity(outputs.len());
                let mut mimes = Vec::with_capacity(outputs.len());
                for output in outputs {
                    let id = self
                        .media
                        .save(label, &output.mime, &output.bytes)
                        .map_err(|error| error.to_string())?;
                    urls.push(format!("/v1/media/{id}"));
                    mimes.push(output.mime);
                }
                if urls.is_empty() {
                    return Err("the upstream returned no media".to_string());
                }
                let lines = urls.clone();
                Ok(result(json!({"urls": urls, "mime_types": mimes}), lines))
            }
            other => Err(format!("unknown media tool `{other}`")),
        }
    }
}

// -----------------------------------------------------------------------------------------
// agy (Mac only)
// -----------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn agy_admin() -> Option<Arc<dyn AgyAdmin>> {
    Some(Arc::new(AgyCli))
}

#[cfg(not(target_os = "macos"))]
fn agy_admin() -> Option<Arc<dyn AgyAdmin>> {
    None
}

/// The `onebridge agy` CLI is the supported entry point; reusing it keeps the MCP tool and the
/// terminal behaviour identical (profile switching, running-process guard, locks).
#[cfg(target_os = "macos")]
struct AgyCli;

#[cfg(target_os = "macos")]
impl AgyAdmin for AgyCli {
    fn status(&self) -> BoxFuture<'static, Result<Value, String>> {
        Box::pin(async move {
            let status = agy_json(&["status", "--json"]).await?;
            let list = agy_json(&["list", "--json"]).await?;
            let profiles = list.get("profiles").cloned().unwrap_or_else(|| json!([]));
            let active = list.get("active").cloned().unwrap_or(Value::Null);
            let count = profiles.as_array().map_or(0, Vec::len);
            let summary = format!(
                "{count} profile(s), active {}",
                active.as_str().unwrap_or("none")
            );
            Ok(json!({
                "summary": summary,
                "active": active,
                "profiles": profiles,
                "status": status,
            }))
        })
    }

    fn use_target(
        &self,
        target: Option<String>,
        force: bool,
    ) -> BoxFuture<'static, Result<Value, String>> {
        Box::pin(async move {
            let chosen = target.unwrap_or_else(|| "best".to_string());
            let mut argv = vec!["use".to_string(), chosen.clone()];
            if force {
                argv.push("--force".to_string());
            }
            let output = agy_output(&argv).await?;
            Ok(json!({"target": chosen, "output": output.trim()}))
        })
    }
}

#[cfg(target_os = "macos")]
async fn agy_json(args: &[&str]) -> Result<Value, String> {
    let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let output = agy_output(&argv).await?;
    serde_json::from_str(&output).map_err(|error| format!("agy returned no JSON: {error}"))
}

#[cfg(target_os = "macos")]
async fn agy_output(args: &[String]) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|error| format!("cannot find onebridge: {error}"))?;
    let mut command = tokio::process::Command::new(exe);
    command
        .arg("agy")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = tokio::time::timeout(AGY_TIMEOUT, command.output())
        .await
        .map_err(|_| "agy did not answer in time".to_string())?
        .map_err(|error| format!("agy failed to start: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("agy failed: {}", stderr.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

// -----------------------------------------------------------------------------------------
// Peers and combos
// -----------------------------------------------------------------------------------------

struct PeerList {
    surface: Surface,
}

impl PeerStatus for PeerList {
    fn peers(&self) -> Vec<Value> {
        self.surface
            .peers_json()
            .ok()
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
    }
}

/// The same `combos` rows the dashboard edits; no second source of truth.
struct TableCombos {
    store: Store,
}

impl ComboStore for TableCombos {
    fn list(&self) -> Result<Vec<ob_router::Combo>, String> {
        self.store
            .combos()
            .map_err(|error| error.to_string())
            .map(|rows| {
                rows.into_iter()
                    .map(|row| ob_router::Combo {
                        name: row.name,
                        mode: if row.mode == "round-robin" {
                            ob_router::ComboMode::RoundRobin
                        } else {
                            ob_router::ComboMode::Fallback
                        },
                        stickiness: row.stickiness.max(1),
                        steps: row.steps,
                    })
                    .collect()
            })
    }

    fn upsert(&self, combo: ob_router::Combo) -> Result<(), String> {
        let mode = match combo.mode {
            ob_router::ComboMode::RoundRobin => "round-robin",
            ob_router::ComboMode::Fallback => "fallback",
        };
        self.store
            .upsert_combo(&combo.name, mode, combo.stickiness, &combo.steps)
            .map_err(|error| error.to_string())
    }
}

// -----------------------------------------------------------------------------------------
// Small helpers
// -----------------------------------------------------------------------------------------

fn chat_error(error: ChatError) -> String {
    format!("{}: {}", error.envelope_code(), error.message)
}

fn required(arguments: &JsonObject, name: &str) -> Result<String, String> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("{name} is required"))
}

fn text(arguments: &JsonObject, name: &str) -> Option<String> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn tool(
    name: &'static str,
    description: &'static str,
    properties: Value,
    required: &[&str],
    annotations: ToolAnnotations,
) -> Tool {
    let mut schema = serde_json::Map::new();
    schema.insert("type".to_string(), json!("object"));
    if let Value::Object(properties) = properties {
        schema.insert("properties".to_string(), Value::Object(properties));
    }
    schema.insert("required".to_string(), json!(required));
    schema.insert("additionalProperties".to_string(), json!(false));
    Tool::new(name, description, schema).with_annotations(annotations)
}

fn read_annotations(open_world: bool) -> ToolAnnotations {
    ToolAnnotations::from_raw(None, Some(true), None, None, Some(open_world))
}

fn open_world() -> ToolAnnotations {
    ToolAnnotations::from_raw(None, Some(false), Some(false), Some(false), Some(true))
}

fn result(structured: Value, mut lines: Vec<String>) -> CallToolResult {
    if lines.len() > 100 {
        lines.truncate(100);
        lines.push("… (truncated at 100 lines)".to_string());
    }
    let mut result = CallToolResult::structured(structured);
    result.content = vec![ContentBlock::text(lines.join("\n"))];
    result
}
