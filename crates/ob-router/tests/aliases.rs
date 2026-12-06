#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;

use ob_core::Provider;
use ob_router::{Alias, AliasKind, Entry, Router, RouterConfig, Target};
use support::Scripted;

fn router(ids: &[&str]) -> Arc<Router> {
    let providers: Vec<Arc<dyn Provider>> = ids
        .iter()
        .map(|id| Arc::new(Scripted::new(id)) as Arc<dyn Provider>)
        .collect();
    support::router_with(RouterConfig::default(), providers, vec![]).0
}

#[test]
fn a_model_alias_is_accepted_on_requests() {
    let router = router(&["gemini"]);
    router.set_aliases(vec![Alias {
        from: "gemini-auto".to_string(),
        to: "gemini/gemini-adapts-to-your-needs".to_string(),
        kind: AliasKind::Model,
    }]);
    let expected = Target {
        provider: "gemini".to_string(),
        model: "gemini-adapts-to-your-needs".to_string(),
    };
    assert_eq!(router.resolve(Entry::V1, "gemini-auto").unwrap(), expected);
    assert_eq!(
        router.resolve(Entry::V1, "gemini/gemini-auto").unwrap(),
        expected
    );
}

#[test]
fn a_prefix_alias_resolves_to_its_provider() {
    let router = router(&["antigravity"]);
    router.set_aliases(vec![Alias {
        from: "agcpy".to_string(),
        to: "antigravity".to_string(),
        kind: AliasKind::Prefix,
    }]);
    assert_eq!(
        router.resolve(Entry::V1, "agcpy/gemini-4-carbon").unwrap(),
        Target {
            provider: "antigravity".to_string(),
            model: "gemini-4-carbon".to_string(),
        }
    );
}

#[test]
fn the_ag_prefix_works_without_a_pushed_alias() {
    let router = router(&["antigravity"]);
    assert_eq!(
        router
            .resolve(Entry::V1, "ag/gemini-4-carbon")
            .unwrap()
            .provider,
        "antigravity"
    );
}

#[test]
fn aliases_are_not_published_as_extra_catalog_entries() {
    let router = router(&["gemini"]);
    router.set_aliases(vec![Alias {
        from: "gemini-auto".to_string(),
        to: "gemini/gemini-adapts-to-your-needs".to_string(),
        kind: AliasKind::Model,
    }]);
    assert!(router.catalog().is_empty());
}
