//! The freecode model catalogue: the upstream `funded-models` list, cached for
//! five minutes, with the builtin `deepseek-4.1-flash-10-17` → `free` alias.
//!
//! A failed refresh keeps the last good list, so an upstream outage cannot make
//! live models disappear from `/v1/models` (PRD §5.6.2).

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use ob_core::{ChatError, Kind, Model};
use serde_json::Value;

pub const CACHE_TTL: Duration = Duration::from_secs(5 * 60);

/// The one alias the provider keeps: clients that still ask for the old bridge's
/// advertised id reach the model that really exists upstream.
pub const LEGACY_MODEL_ID: &str = "deepseek-4.1-flash-10-17";
pub const LEGACY_MODEL_UPSTREAM: &str = "free";

#[derive(Debug, Default)]
pub struct Catalog {
    inner: Mutex<State>,
    refresh: tokio::sync::Mutex<()>,
}

#[derive(Debug, Default)]
struct State {
    fetched_at: Option<Instant>,
    models: Vec<Model>,
}

impl Catalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// The list a caller may resolve against: the last good cache, otherwise the
    /// builtin. Never blocks and never fetches (chat must not pay for a refresh).
    pub fn snapshot(&self) -> Vec<Model> {
        let state = lock(&self.inner);
        if state.models.is_empty() {
            builtin()
        } else {
            state.models.clone()
        }
    }

    pub fn fresh(&self) -> Option<Vec<Model>> {
        let state = lock(&self.inner);
        let fetched_at = state.fetched_at?;
        if state.models.is_empty() || fetched_at.elapsed() >= CACHE_TTL {
            return None;
        }
        Some(state.models.clone())
    }

    pub fn store(&self, upstream: Vec<Model>) {
        let merged = merge(builtin(), upstream);
        let mut state = lock(&self.inner);
        state.models = merged;
        state.fetched_at = Some(Instant::now());
    }

    /// Single-flight guard for the upstream fetch: one refresh at a time per
    /// provider, the rest reuse the value it stored.
    pub async fn refresh_guard(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.refresh.lock().await
    }

    /// Maps an advertised id onto the upstream id. Unknown ids pass through: the
    /// upstream lets OneBridge call a model before the catalogue knows it.
    pub fn upstream_model(&self, id: &str) -> String {
        if id == LEGACY_MODEL_ID {
            return LEGACY_MODEL_UPSTREAM.to_string();
        }
        self.snapshot()
            .into_iter()
            .find(|model| model.id == id)
            .and_then(|model| {
                model
                    .caps
                    .flags
                    .get("upstream")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| id.to_string())
    }
}

/// The catalogue the old bridge advertises before (or without) an upstream
/// fetch: the readable id clients imported, mapped onto the real `free` model.
/// The upstream list cannot add `free` a second time under its raw id.
fn builtin() -> Vec<Model> {
    let mut caps = ob_core::Caps::default();
    caps.flags.insert(
        "upstream".to_string(),
        Value::String(LEGACY_MODEL_UPSTREAM.to_string()),
    );
    vec![Model {
        id: LEGACY_MODEL_ID.to_string(),
        display: Some("DeepSeek 4.1 Flash 10-17".to_string()),
        context: None,
        caps,
    }]
}

/// Upstream ids a declared model already advertises under a readable id. The
/// old bridge's merge drops these so `free` does not show up beside the alias
/// that reaches it.
fn claimed_upstream(declared: &[Model]) -> Vec<String> {
    declared
        .iter()
        .filter_map(|model| {
            if model.id == LEGACY_MODEL_ID {
                return Some(LEGACY_MODEL_UPSTREAM.to_string());
            }
            model
                .caps
                .flags
                .get("upstream")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

fn merge(declared: Vec<Model>, upstream: Vec<Model>) -> Vec<Model> {
    let claimed = claimed_upstream(&declared);
    let mut out = declared;
    for model in upstream {
        if model.id.is_empty()
            || claimed.contains(&model.id)
            || out.iter().any(|existing| existing.id == model.id)
        {
            continue;
        }
        out.push(model);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Accepts the observed `{models:[{id,label}]}` envelope, a bare array, or an
/// OpenAI-style `{data:[…]}`; unknown fields are ignored.
pub fn parse_models(body: &[u8]) -> Result<Vec<Model>, ChatError> {
    let trimmed = body.trim_ascii_start();
    let candidates: Vec<Value> = if trimmed.first() == Some(&b'[') {
        serde_json::from_slice(trimmed)
            .map_err(|error| decode_error(format!("parse model list: {error}")))?
    } else {
        let envelope: Value = serde_json::from_slice(trimmed)
            .map_err(|error| decode_error(format!("parse model list: {error}")))?;
        envelope
            .get("data")
            .and_then(Value::as_array)
            .filter(|list| !list.is_empty())
            .or_else(|| envelope.get("models").and_then(Value::as_array))
            .cloned()
            .unwrap_or_default()
    };

    let mut out = Vec::with_capacity(candidates.len());
    for entry in candidates {
        let id = ["id", "model", "slug"]
            .iter()
            .find_map(|key| entry.get(*key).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string();
        if id.is_empty() || out.iter().any(|model: &Model| model.id == id) {
            continue;
        }
        let display = ["name", "label", "display_name"]
            .iter()
            .find_map(|key| entry.get(*key).and_then(Value::as_str))
            .filter(|name| !name.is_empty() && *name != id)
            .map(str::to_string);
        out.push(Model {
            id,
            display,
            context: entry
                .get("context_window")
                .or_else(|| entry.get("context_length"))
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok()),
            caps: Default::default(),
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

fn decode_error(message: String) -> ChatError {
    ChatError::new(Kind::Upstream, message)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parses_every_envelope_shape() {
        let from_envelope = parse_models(br#"{"models":[{"id":"free","label":"Free"}]}"#).unwrap();
        assert_eq!(from_envelope.len(), 1);
        assert_eq!(from_envelope[0].id, "free");
        assert_eq!(from_envelope[0].display.as_deref(), Some("Free"));

        let bare = parse_models(br#"[{"id":"one"},{"model":"two"}]"#).unwrap();
        assert_eq!(
            bare.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["one", "two"]
        );

        let openai =
            parse_models(br#"{"data":[{"id":"free","name":"free"},{"slug":"three"}]}"#).unwrap();
        assert_eq!(openai[0].id, "free");
        assert_eq!(openai[0].display, None);
        assert_eq!(openai[1].id, "three");

        assert!(parse_models(b"not json").is_err());
    }

    #[test]
    fn failed_refresh_keeps_the_last_good_list() {
        let catalog = Catalog::new();
        assert_eq!(catalog.snapshot()[0].id, LEGACY_MODEL_ID);
        catalog.store(vec![Model {
            id: "extra".into(),
            display: None,
            context: None,
            caps: Default::default(),
        }]);
        let snapshot = catalog.snapshot();
        assert_eq!(
            snapshot.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec![LEGACY_MODEL_ID, "extra"]
        );
        assert_eq!(catalog.fresh().unwrap().len(), 2);
    }

    #[test]
    fn the_builtin_advertises_the_old_bridge_model() {
        let catalog = Catalog::new();
        let builtin = catalog.snapshot();
        assert_eq!(builtin.len(), 1);
        assert_eq!(builtin[0].id, LEGACY_MODEL_ID);
        assert_eq!(
            builtin[0].display.as_deref(),
            Some("DeepSeek 4.1 Flash 10-17")
        );
        assert_eq!(
            catalog.upstream_model(LEGACY_MODEL_ID),
            LEGACY_MODEL_UPSTREAM
        );
    }

    #[test]
    fn the_upstream_id_of_the_alias_is_not_advertised_twice() {
        let catalog = Catalog::new();
        catalog.store(vec![
            Model {
                id: LEGACY_MODEL_UPSTREAM.into(),
                display: Some("Free".into()),
                context: None,
                caps: Default::default(),
            },
            Model {
                id: "other-model".into(),
                display: None,
                context: None,
                caps: Default::default(),
            },
        ]);
        assert_eq!(
            catalog
                .snapshot()
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec![LEGACY_MODEL_ID, "other-model"]
        );
    }

    #[test]
    fn the_legacy_id_reaches_the_real_model() {
        let catalog = Catalog::new();
        assert_eq!(catalog.upstream_model(LEGACY_MODEL_ID), "free");
        assert_eq!(catalog.upstream_model("free"), "free");
        // A model the catalogue has not seen still passes through.
        assert_eq!(catalog.upstream_model("brand-new"), "brand-new");
    }
}
