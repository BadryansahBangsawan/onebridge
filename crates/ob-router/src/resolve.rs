//! Model id → (provider, upstream model) (PRD §5.9 naming row, §6.1).

use std::collections::BTreeMap;

use ob_core::{ChatError, Kind};

use crate::config::RouterConfig;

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

pub(crate) fn resolve(
    entry: &Entry,
    model_id: &str,
    config: &RouterConfig,
    known: &ProviderIds,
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
            if model_id.starts_with("combo:") {
                return Err(ChatError::new(
                    Kind::Unsupported,
                    "combo chains are not available yet",
                )
                .with_code("combo_not_available"));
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
            if let Some(provider) = config.prefixes.get(head) {
                return Ok(Target {
                    provider: provider.clone(),
                    model: model.to_string(),
                });
            }
            // A canonical provider id is a prefix too, so `commandcode/z-ai/glm-5.3-flash`
            // keeps everything after the first slash as the upstream model.
            if known.contains_key(head) {
                return Ok(Target {
                    provider: head.to_string(),
                    model: model.to_string(),
                });
            }
            Err(ChatError::new(
                Kind::Unsupported,
                format!("unknown provider prefix `{head}`"),
            )
            .with_code("unknown_provider"))
        }
    }
}
