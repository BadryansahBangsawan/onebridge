//! Model id → (provider, upstream model) (PRD §5.9 naming row, §6.1).

use std::collections::BTreeMap;

use ob_core::{ChatError, Kind};

use crate::{alias::Aliases, combo::Combo};

/// `Target::provider` used for a combo chain; `Target::model` is the combo name. A combo is a
/// virtual model, so it must not collide with a real provider id (`combo:` is reserved).
pub(crate) const COMBO_PROVIDER: &str = "combo";

/// Which compatibility surface the request arrived on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// `/v1`: `<provider>/<model>` or one of the old client prefixes.
    V1,
    /// `/p/<provider>/v1`: a bare upstream model id (9router strips the node prefix).
    Provider(String),
}

/// A resolved request: the provider to call and the model id its upstream expects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub provider: String,
    pub model: String,
}

/// Provider ids the router serves, mapped to their index in the snapshot.
pub(crate) type ProviderIds = BTreeMap<String, usize>;

/// Longest alias chain followed; a table that aliases itself must not spin.
const MAX_ALIAS_DEPTH: usize = 8;

/// Whether `(provider, model)` is a model the provider's catalog lists.
pub(crate) type InCatalog<'a> = &'a dyn Fn(&str, &str) -> bool;

pub(crate) fn resolve(
    entry: &Entry,
    model_id: &str,
    aliases: &Aliases,
    combos: &[Combo],
    known: &ProviderIds,
    in_catalog: InCatalog<'_>,
) -> Result<Target, ChatError> {
    resolve_at(entry, model_id, aliases, combos, known, in_catalog, 0)
}

fn resolve_at(
    entry: &Entry,
    model_id: &str,
    aliases: &Aliases,
    combos: &[Combo],
    known: &ProviderIds,
    in_catalog: InCatalog<'_>,
    depth: usize,
) -> Result<Target, ChatError> {
    if model_id.is_empty() {
        return Err(
            ChatError::new(Kind::BadRequest, "model id is required").with_code("model_required")
        );
    }
    match entry {
        Entry::Provider(provider) => {
            if provider.is_empty() {
                return Err(ChatError::new(Kind::Unsupported, "provider id is required")
                    .with_code("unknown_provider"));
            }
            Ok(Target {
                provider: provider.clone(),
                model: model_id.to_string(),
            })
        }
        Entry::V1 => {
            if let Some(name) = model_id.strip_prefix("combo:") {
                if name.is_empty() {
                    return Err(ChatError::new(Kind::BadRequest, "combo name is required")
                        .with_code("model_required"));
                }
                if combos.iter().any(|combo| combo.name == name) {
                    return Ok(Target {
                        provider: COMBO_PROVIDER.to_string(),
                        model: name.to_string(),
                    });
                }
                return Err(ChatError::new(
                    Kind::Unsupported,
                    format!("combo `{name}` is not configured"),
                )
                .with_code("combo_not_available"));
            }
            // A model alias is a whole id (`gemini-auto`), accepted exactly like a canonical id.
            if depth < MAX_ALIAS_DEPTH
                && let Some(target) = aliases.models.get(model_id)
            {
                // Same rule as the prefixed form below: when the alias's provider lists this
                // very id, serve it there as-is (the bare and `freecode/` spellings of
                // `deepseek-4.1-flash-10-17` must reach the same model).
                if let Some((target_provider, _)) = target.split_once('/')
                    && !model_id.contains('/')
                {
                    let provider = aliases
                        .prefixes
                        .get(target_provider)
                        .cloned()
                        .unwrap_or_else(|| target_provider.to_string());
                    if in_catalog(&provider, model_id) {
                        return Ok(Target {
                            provider,
                            model: model_id.to_string(),
                        });
                    }
                }
                return resolve_at(
                    &Entry::V1,
                    target,
                    aliases,
                    combos,
                    known,
                    in_catalog,
                    depth + 1,
                );
            }
            let Some((head, model)) = model_id.split_once('/') else {
                return Err(
                    ChatError::new(Kind::BadRequest, "use <provider>/<model> on /v1")
                        .with_code("model_prefix_required"),
                );
            };
            if model.is_empty() {
                return Err(ChatError::new(Kind::BadRequest, "model id is required")
                    .with_code("model_required"));
            }
            let provider = if let Some(provider) = aliases.prefixes.get(head) {
                provider.clone()
            } else if known.contains_key(head) {
                // A canonical provider id is a prefix too, so
                // `commandcode/z-ai/glm-5.3-flash` keeps everything after the first slash.
                head.to_string()
            } else {
                return Err(ChatError::new(
                    Kind::Unsupported,
                    format!("unknown provider prefix `{head}`"),
                )
                .with_code("unknown_provider"));
            };
            // `gemini/gemini-auto` and the bare alias mean the same thing; only an alias whose
            // target lives on the prefix's provider applies, so one provider's data cannot
            // silently redirect another provider's request. A model the provider's catalog
            // lists under this very id is served as-is: the alias exists for ids the catalog
            // does not know (FreeCode advertises `deepseek-4.1-flash-10-17` itself and maps
            // it to `free`, which its catalog hides).
            if depth < MAX_ALIAS_DEPTH
                && !in_catalog(&provider, model)
                && let Some(target) = aliases.models.get(model)
                && target
                    .split_once('/')
                    .is_some_and(|(target_provider, _)| target_provider == provider)
            {
                return resolve_at(
                    &Entry::V1,
                    target,
                    aliases,
                    combos,
                    known,
                    in_catalog,
                    depth + 1,
                );
            }
            Ok(Target {
                provider,
                model: model.to_string(),
            })
        }
    }
}
