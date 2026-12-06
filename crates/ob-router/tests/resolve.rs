#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;

use ob_core::{Kind, Provider};
use ob_router::{Entry, Router, Target};
use support::Counting;

fn router_with(ids: &[&str]) -> Arc<Router> {
    let providers: Vec<Arc<dyn Provider>> = ids
        .iter()
        .map(|id| Arc::new(Counting::new(id)) as Arc<dyn Provider>)
        .collect();
    support::router(providers, vec![]).0
}

#[test]
fn canonical_ids_and_legacy_prefixes_resolve() {
    let router = router_with(&["gemini", "freepi", "free", "commandcode"]);
    let cases = [
        ("gemini/gemini-4-carbon", "gemini", "gemini-4-carbon"),
        ("gsb/gemini-4-carbon", "gemini", "gemini-4-carbon"),
        ("fpi/deepseek-v4.1-flash", "freepi", "deepseek-v4.1-flash"),
        ("fp/qwen3.7-flash", "freepi", "qwen3.7-flash"),
        ("ofm/opencode/big-pickle", "free", "opencode/big-pickle"),
        ("ofm/kilo-auto/free", "free", "kilo-auto/free"),
        (
            "cmc/z-ai/glm-5.3-flash",
            "commandcode",
            "z-ai/glm-5.3-flash",
        ),
        (
            "commandcode/thinkingmachines/inkling-2-small:free",
            "commandcode",
            "thinkingmachines/inkling-2-small:free",
        ),
    ];
    for (id, provider, model) in cases {
        assert_eq!(
            router.resolve(Entry::V1, id).unwrap(),
            Target {
                provider: provider.to_string(),
                model: model.to_string(),
            },
            "resolving {id}"
        );
    }
}

#[test]
fn compatibility_route_keeps_the_bare_upstream_id() {
    let router = router_with(&["gemini", "freepi"]);
    assert_eq!(
        router
            .resolve(Entry::Provider("freepi".to_string()), "deepseek-v4.1-flash")
            .unwrap(),
        Target {
            provider: "freepi".to_string(),
            model: "deepseek-v4.1-flash".to_string(),
        }
    );
    // Old gsb prefixes at /p/gemini are M2; the router must not rewrite the id.
    assert_eq!(
        router
            .resolve(
                Entry::Provider("gemini".to_string()),
                "models/gemini-4-hydrogen"
            )
            .unwrap()
            .model,
        "models/gemini-4-hydrogen"
    );
}

#[test]
fn combo_is_not_available_in_m1() {
    let router = router_with(&["free"]);
    let error = router
        .resolve(Entry::V1, "combo:recommended-free")
        .unwrap_err();
    assert_eq!(error.kind, Kind::Unsupported);
    assert_eq!(error.code.as_deref(), Some("combo_not_available"));
}

#[test]
fn malformed_and_unknown_ids_fail_loudly() {
    let router = router_with(&["gemini", "freepi"]);
    let unknown = router.resolve(Entry::V1, "xpl/some-model").unwrap_err();
    assert_eq!(unknown.kind, Kind::Unsupported);
    assert_eq!(unknown.code.as_deref(), Some("unknown_provider"));

    let no_prefix = router
        .resolve(Entry::V1, "deepseek-v4.1-flash")
        .unwrap_err();
    assert_eq!(no_prefix.kind, Kind::BadRequest);
    assert_eq!(no_prefix.code.as_deref(), Some("model_prefix_required"));

    for empty in ["gemini/", "gsb/", ""] {
        let error = router.resolve(Entry::V1, empty).unwrap_err();
        assert_eq!(error.kind, Kind::BadRequest, "id {empty}");
        assert_eq!(error.code.as_deref(), Some("model_required"), "id {empty}");
    }

    let no_provider = router
        .resolve(Entry::Provider(String::new()), "m")
        .unwrap_err();
    assert_eq!(no_provider.kind, Kind::Unsupported);
    assert_eq!(no_provider.code.as_deref(), Some("unknown_provider"));
}

#[test]
fn prefixes_can_be_configured() {
    let mut config = ob_router::RouterConfig::default();
    config
        .prefixes
        .insert("ag".to_string(), "antigravity".to_string());
    let providers: Vec<Arc<dyn Provider>> =
        vec![Arc::new(Counting::new("antigravity")) as Arc<dyn Provider>];
    let (router, _) = support::router_with(config, providers, vec![]);
    assert_eq!(
        router
            .resolve(Entry::V1, "ag/gemini-4-hydrogen-high")
            .unwrap(),
        Target {
            provider: "antigravity".to_string(),
            model: "gemini-4-hydrogen-high".to_string(),
        }
    );
}
