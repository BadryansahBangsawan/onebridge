//! Runtime registry of instances (PRD §5.6.2): the admin API upserts a row and the next
//! request sees it, with no restart.

use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use ob_core::{ChatError, Provider};

use crate::{config::InstanceConfig, provider::OpenaiCompatProvider};

/// A set of instances keyed by id. Cloning shares the same map, so the server keeps one
/// `Registry` and passes clones where a provider lookup is needed.
#[derive(Clone, Default)]
pub struct Registry {
    instances: Arc<RwLock<BTreeMap<String, Arc<OpenaiCompatProvider>>>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new instance or replaces the one with the same id. The returned provider
    /// is what the next lookup and the next request use; it is live as soon as this returns.
    pub fn upsert(&self, config: InstanceConfig) -> Result<Arc<OpenaiCompatProvider>, ChatError> {
        let provider = Arc::new(OpenaiCompatProvider::new(config)?);
        write(&self.instances).insert(provider.id().to_string(), Arc::clone(&provider));
        Ok(provider)
    }

    /// Removes an instance; requests already streaming on it finish. Returns whether it
    /// existed.
    pub fn remove(&self, id: &str) -> bool {
        write(&self.instances).remove(id).is_some()
    }

    pub fn get(&self, id: &str) -> Option<Arc<OpenaiCompatProvider>> {
        read(&self.instances).get(id).cloned()
    }

    pub fn providers(&self) -> Vec<Arc<OpenaiCompatProvider>> {
        read(&self.instances).values().cloned().collect()
    }

    pub fn ids(&self) -> Vec<String> {
        read(&self.instances).keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        read(&self.instances).len()
    }

    pub fn is_empty(&self) -> bool {
        read(&self.instances).is_empty()
    }
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use ob_core::Secret;

    use super::*;

    fn config(id: &str, base_url: &str) -> InstanceConfig {
        InstanceConfig::new(id, base_url).with_bearer(Secret::new("test-key"))
    }

    #[test]
    fn upsert_replaces_an_instance_in_place() {
        let registry = Registry::new();
        registry
            .upsert(config("nexa", "https://one.example/v1"))
            .unwrap();
        registry
            .upsert(config("nexa", "https://two.example/v1"))
            .unwrap();
        assert_eq!(registry.len(), 1);
        let provider = registry.get("nexa").unwrap();
        assert_eq!(provider.config().base_url, "https://two.example/v1");
    }

    #[test]
    fn remove_drops_the_instance() {
        let registry = Registry::new();
        registry
            .upsert(config("nexa", "https://one.example/v1"))
            .unwrap();
        assert!(registry.remove("nexa"));
        assert!(!registry.remove("nexa"));
        assert!(registry.get("nexa").is_none());
    }

    #[test]
    fn invalid_registration_does_not_replace_a_working_instance() {
        let registry = Registry::new();
        registry
            .upsert(config("nexa", "https://one.example/v1"))
            .unwrap();
        let error = registry
            .upsert(InstanceConfig::new("nexa", "not a url"))
            .err()
            .unwrap();
        assert_eq!(error.kind, ob_core::Kind::BadRequest);
        assert_eq!(
            registry.get("nexa").unwrap().config().base_url,
            "https://one.example/v1"
        );
    }

    #[test]
    fn ids_are_sorted_for_stable_admin_output() {
        let registry = Registry::new();
        for id in ["zeta", "alpha"] {
            registry.upsert(config(id, "https://x.example/v1")).unwrap();
        }
        assert_eq!(
            registry.ids(),
            vec!["alpha".to_string(), "zeta".to_string()]
        );
    }
}
