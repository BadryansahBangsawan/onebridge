//! The model catalog snapshot (PRD §5.6.2). The router only reads it: providers are the
//! source of truth, `onebridge` upserts what they report.

use std::collections::BTreeMap;

use ob_core::Model;

/// One model as `/v1/models` publishes it: canonical id prefixed with the provider.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogEntry {
    pub provider: String,
    pub public_id: String,
    pub model: Model,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Catalog {
    by_provider: BTreeMap<String, BTreeMap<String, Model>>,
}

impl Catalog {
    pub(crate) fn set(&mut self, provider: &str, models: Vec<Model>) {
        let entry = self.by_provider.entry(provider.to_string()).or_default();
        entry.clear();
        for model in models {
            // Later reports win: a provider that renames a display field must not duplicate.
            entry.insert(model.id.clone(), model);
        }
    }

    pub(crate) fn has(&self, provider: &str, model: &str) -> bool {
        self.by_provider
            .get(provider)
            .is_some_and(|models| models.contains_key(model))
    }

    pub(crate) fn model(&self, provider: &str, model: &str) -> Option<&Model> {
        self.by_provider.get(provider).and_then(|m| m.get(model))
    }

    pub(crate) fn entries(&self) -> Vec<CatalogEntry> {
        let mut out = Vec::new();
        for (provider, models) in &self.by_provider {
            for (id, model) in models {
                out.push(CatalogEntry {
                    provider: provider.clone(),
                    public_id: format!("{provider}/{id}"),
                    model: model.clone(),
                });
            }
        }
        out
    }
}
