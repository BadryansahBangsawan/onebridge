//! Model catalog of Command Code (`GET /provider/v1/models`, old bridge `models.go`).

use ob_core::{ChatError, Kind, Model};
use serde::Deserialize;

pub const CATALOG_PATH: &str = "/provider/v1/models";

/// Bundled copy of the old bridge's `internal/modelsnapshot/snapshot.json`.
const SNAPSHOT: &str = include_str!("snapshot.json");

#[derive(Debug, Deserialize)]
struct Envelope {
    #[serde(default)]
    data: Vec<Item>,
}

#[derive(Debug, Deserialize)]
struct Item {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    context_length: Option<i64>,
}

/// Parses the catalog: trims ids, drops empty ones, keeps the first of a duplicate id and sorts
/// by id. An unusable or empty catalog is an error, never an empty list (old bridge `models.go`).
pub fn parse_models(bytes: &[u8]) -> Result<Vec<Model>, ChatError> {
    let envelope: Envelope =
        serde_json::from_slice(bytes).map_err(|_| catalog_error("invalid model catalog"))?;
    finish(envelope.data)
}

/// The old bridge's bundled snapshot (`internal/modelsnapshot/snapshot.json`): a bare array of
/// the public catalog. It answers before any account exists, so the provider card and
/// `/p/commandcode/v1/models` are not empty; a live catalog replaces it on the first sync.
pub fn snapshot_models() -> Option<Vec<Model>> {
    let items: Vec<Item> = serde_json::from_str(SNAPSHOT).ok()?;
    finish(items).ok()
}

fn finish(items: Vec<Item>) -> Result<Vec<Model>, ChatError> {
    let mut models: Vec<Model> = Vec::with_capacity(items.len());
    for item in items {
        let id = item.id.trim();
        if id.is_empty() || models.iter().any(|model| model.id == id) {
            continue;
        }
        let display = item.name.trim();
        models.push(Model {
            id: id.to_string(),
            display: (!display.is_empty()).then(|| display.to_string()),
            context: item
                .context_length
                .filter(|length| *length > 0)
                .and_then(|length| u32::try_from(length).ok()),
            caps: ob_core::Caps::default(),
        });
    }
    if models.is_empty() {
        return Err(catalog_error("empty model catalog"));
    }
    models.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(models)
}

pub fn catalog_error(message: &str) -> ChatError {
    ChatError::new(Kind::Upstream, message)
        .with_code("upstream_error")
        .with_status(502)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn catalog_sorts_deduplicates_and_maps_context() {
        let raw = br#"{"object":"list","data":[
            {"id":"z-model","object":"model","created":2,"owned_by":"cc","name":"Z","context_length":20},
            {"id":"a-model","object":"model","created":1,"owned_by":"cc","name":"A","context_length":10},
            {"id":"a-model","object":"model","created":9,"owned_by":"other","name":"duplicate","context_length":99},
            {"id":"","name":"invalid"}
        ]}"#;
        let models = parse_models(raw).expect("catalog");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "a-model");
        assert_eq!(models[0].display.as_deref(), Some("A"));
        assert_eq!(models[0].context, Some(10));
        assert_eq!(models[1].id, "z-model");
    }

    #[test]
    fn catalog_rejects_invalid_and_empty_sets() {
        for raw in [
            br#"not-json"#.as_slice(),
            br#"{"object":"list","data":[]}"#.as_slice(),
            br#"{"object":"list","data":[{"id":""}]}"#.as_slice(),
        ] {
            let error = parse_models(raw).expect_err("must fail");
            assert_eq!(error.code.as_deref(), Some("upstream_error"));
        }
    }

    #[test]
    fn snapshot_is_the_old_bridge_model_list() {
        let models = snapshot_models().expect("bundled snapshot");
        assert_eq!(models.len(), 55);
        assert!(models.windows(2).all(|pair| pair[0].id < pair[1].id));
        let flash = models
            .iter()
            .find(|model| model.id == "deepseek/deepseek-v4-flash")
            .expect("a known model");
        assert_eq!(flash.display.as_deref(), Some("DeepSeek V4 Flash (latest)"));
        assert_eq!(flash.context, Some(1_000_000));
        assert!(
            models.iter().any(|model| model.id == "claude-sonnet-5"),
            "the snapshot must carry the paid catalog too"
        );
    }
}
