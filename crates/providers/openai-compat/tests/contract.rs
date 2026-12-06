//! The provider contract plus the registration, auth, catalog and error rules of PRD §5.6.2
//! and §5.5. Every case runs against a loopback fake upstream.

#![allow(clippy::unwrap_used)]

mod common;

use std::{sync::Arc, time::Duration};

use common::*;
use futures::StreamExt;
use ob_core::{
    ChatError, ChatEvent, Kind, Provider, Secret,
    testkit::{ContractCase, ContractSuite, Fixture, contract, contract_request, contract_with},
};
use ob_openai_compat::{AuthKind, InstanceConfig, ModelSource, OpenaiCompatProvider, Registry};
use serde_json::{Value, json};

async fn collect(mut events: ob_core::EventStream) -> Vec<Result<ChatEvent, ChatError>> {
    let mut out = Vec::new();
    while let Some(event) = events.next().await {
        out.push(event);
    }
    out
}

#[tokio::test]
async fn contract_passes_for_a_registered_instance() {
    let upstream = start(vec![sse_fixture(CONTRACT_STREAM)]).await;
    let provider = provider(&upstream);
    let acc = account("nexa");
    contract(&provider, &acc).await;

    let request = upstream
        .wait_for_request(Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/chat/completions");
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["model"], "contract");
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(
        request.headers.get("authorization").map(String::as_str),
        Some("Bearer sk-test")
    );
    assert_eq!(
        request.headers.get("accept").map(String::as_str),
        Some("text/event-stream")
    );
}

#[tokio::test]
async fn dropping_the_stream_closes_the_upstream_request() {
    let upstream = Arc::new(
        start(vec![
            Fixture::new("POST", "/v1/chat/completions", 200)
                .header("content-type", "text/event-stream")
                .stall(),
        ])
        .await,
    );
    let provider = provider(&upstream);
    let suite = ContractSuite::new()
        .with_case(ContractCase::drop_closes_upstream(
            "drop cancels",
            contract_request("m"),
        ))
        .with_cancel_probe(upstream.clone());
    contract_with(&provider, &account("nexa"), &suite).await;
}

#[tokio::test]
async fn upstream_statuses_map_to_kinds() {
    struct Case {
        status: u16,
        headers: &'static [(&'static str, &'static str)],
        body: &'static str,
        kind: Kind,
        retry_after: Option<u64>,
        code: Option<&'static str>,
    }
    let cases = [
        Case {
            status: 401,
            headers: &[],
            body: r#"{"error":{"message":"invalid api key"}}"#,
            kind: Kind::Auth,
            retry_after: None,
            code: None,
        },
        Case {
            status: 403,
            headers: &[],
            body: "forbidden",
            kind: Kind::Auth,
            retry_after: None,
            code: None,
        },
        Case {
            status: 402,
            headers: &[],
            body: r#"{"error":{"message":"payment required"}}"#,
            kind: Kind::Quota,
            retry_after: None,
            code: None,
        },
        Case {
            status: 429,
            headers: &[("retry-after", "8")],
            body: r#"{"error":{"message":"slow down","code":"rate_limited"}}"#,
            kind: Kind::RateLimit,
            retry_after: Some(8),
            code: Some("rate_limited"),
        },
        Case {
            status: 429,
            headers: &[("retry-after", "8")],
            body: r#"{"error":{"message":"You exceeded your current quota"}}"#,
            kind: Kind::Quota,
            retry_after: Some(8),
            code: None,
        },
        Case {
            status: 500,
            headers: &[],
            body: "internal error",
            kind: Kind::Upstream,
            retry_after: None,
            code: None,
        },
        Case {
            status: 400,
            headers: &[],
            body: r#"{"error":{"message":"bad messages"}}"#,
            kind: Kind::BadRequest,
            retry_after: None,
            code: None,
        },
    ];
    for case in cases {
        let mut fixture = error_fixture(case.status, case.body);
        for (name, value) in case.headers {
            fixture = fixture.header(*name, *value);
        }
        let upstream = start(vec![fixture]).await;
        let provider = provider(&upstream);
        let error = provider
            .chat(&account("nexa"), contract_request("m"))
            .await
            .err()
            .unwrap();
        assert_eq!(error.kind, case.kind, "status {}", case.status);
        assert_eq!(
            error.upstream_status,
            Some(case.status),
            "status {}",
            case.status
        );
        assert_eq!(
            error.retry_after.map(|delay| delay.as_secs()),
            case.retry_after,
            "status {}",
            case.status
        );
        assert_eq!(error.code.as_deref(), case.code, "status {}", case.status);
    }
}

#[tokio::test]
async fn stream_options_rejected_once_is_retried_without_it() {
    let upstream = start(vec![
        Fixture::new("POST", "/v1/chat/completions", 400)
            .header("content-type", "application/json")
            .request_body(json!({"stream_options": {"include_usage": true}}))
            .chunk(
                r#"{"error":{"message":"Unrecognized request argument supplied: stream_options"}}"#,
                0,
            ),
        sse_fixture(CONTRACT_STREAM),
    ])
    .await;
    let provider = provider(&upstream);
    let events = collect(
        provider
            .chat(&account("nexa"), contract_request("contract"))
            .await
            .unwrap(),
    )
    .await;
    assert!(events.iter().all(Result::is_ok), "{events:?}");

    let requests = upstream.requests();
    assert_eq!(requests.len(), 2);
    let retry: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert!(retry.get("stream_options").is_none(), "{retry}");
}

#[tokio::test]
async fn header_auth_and_no_auth_send_only_configured_headers() {
    let upstream = start(vec![sse_fixture(CONTRACT_STREAM)]).await;
    let provider = OpenaiCompatProvider::new(
        InstanceConfig::new("nexa", upstream.base_url())
            .with_header_auth("x-api-key", Secret::new("key-1")),
    )
    .unwrap();
    collect(
        provider
            .chat(&account("nexa"), contract_request("contract"))
            .await
            .unwrap(),
    )
    .await;
    let request = upstream.requests().remove(0);
    assert_eq!(
        request.headers.get("x-api-key").map(String::as_str),
        Some("key-1")
    );
    assert!(!request.headers.contains_key("authorization"));

    let upstream = start(vec![sse_fixture(CONTRACT_STREAM)]).await;
    let mut config = InstanceConfig::new("nexa", upstream.base_url());
    config
        .headers
        .insert("x-tenant".to_string(), "t1".to_string());
    let provider = OpenaiCompatProvider::new(config).unwrap();
    collect(
        provider
            .chat(&account("nexa"), contract_request("contract"))
            .await
            .unwrap(),
    )
    .await;
    let request = upstream.requests().remove(0);
    assert!(!request.headers.contains_key("authorization"));
    assert_eq!(
        request.headers.get("x-tenant").map(String::as_str),
        Some("t1")
    );
}

#[tokio::test]
async fn bearer_falls_back_to_the_account_secret() {
    let upstream = start(vec![sse_fixture(CONTRACT_STREAM)]).await;
    let provider = OpenaiCompatProvider::new(InstanceConfig {
        auth: AuthKind::Bearer,
        ..InstanceConfig::new("nexa", upstream.base_url())
    })
    .unwrap();
    collect(
        provider
            .chat(&account("nexa"), contract_request("contract"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        upstream
            .requests()
            .remove(0)
            .headers
            .get("authorization")
            .map(String::as_str),
        Some("Bearer account-key")
    );
}

#[tokio::test]
async fn base_url_with_a_version_path_keeps_its_shape() {
    let upstream = start(vec![
        Fixture::new("POST", "/v1/chat/completions", 200)
            .header("content-type", "text/event-stream")
            .chunk(CONTRACT_STREAM, 0),
    ])
    .await;
    let provider = provider_at(&upstream, "/v1", config("nexa", "http://placeholder"));
    contract(&provider, &account("nexa")).await;
    assert_eq!(upstream.requests().remove(0).path, "/v1/chat/completions");
}

#[tokio::test]
async fn models_are_fetched_from_the_sibling_catalog_route() {
    let upstream = start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(include_str!("fixtures/models.json"), 0),
    ])
    .await;
    let provider = provider(&upstream);
    let models = provider.models(&account("nexa")).await.unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["nexa-large", "nexa-small"]
    );
    assert_eq!(models[0].context, Some(131072));
    assert_eq!(models[1].context, Some(8192));
    assert_eq!(models[1].display.as_deref(), Some("Nexa Small"));
    let request = upstream.requests().remove(0);
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/v1/models");
    assert_eq!(
        request.headers.get("authorization").map(String::as_str),
        Some("Bearer sk-test")
    );
}

#[tokio::test]
async fn static_catalog_never_touches_the_network() {
    let upstream = start(vec![]).await;
    let provider = OpenaiCompatProvider::new(
        InstanceConfig::new("nexa", upstream.base_url())
            .with_static_models(vec![static_model("manual-one")]),
    )
    .unwrap();
    let models = provider.models(&account("nexa")).await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "manual-one");
    assert!(upstream.requests().is_empty());
}

#[tokio::test]
async fn catalog_fetch_errors_map_like_chat_errors() {
    let upstream = start(vec![
        Fixture::new("GET", "/v1/models", 401)
            .header("content-type", "application/json")
            .chunk(r#"{"error":{"message":"revoked"}}"#, 0),
    ])
    .await;
    let provider = provider(&upstream);
    let error = provider.models(&account("nexa")).await.err().unwrap();
    assert_eq!(error.kind, Kind::Auth);
}

#[tokio::test]
async fn an_instance_registered_at_runtime_serves_immediately() {
    let first = start(vec![sse_fixture(CONTRACT_STREAM)]).await;
    let second = start(vec![
        Fixture::new("GET", "/v1/models", 200)
            .header("content-type", "application/json")
            .chunk(include_str!("fixtures/models.json"), 0),
    ])
    .await;

    let registry = Registry::new();
    assert!(registry.get("nexa").is_none());
    registry.upsert(config("nexa", first.base_url())).unwrap();
    let provider = registry.get("nexa").unwrap();
    assert_eq!(provider.id(), "nexa");
    collect(
        provider
            .chat(&account("nexa"), contract_request("contract"))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(first.requests().len(), 1);

    registry.upsert(config("nexa", second.base_url())).unwrap();
    let replaced = registry.get("nexa").unwrap();
    assert_eq!(replaced.config().base_url, second.base_url());
    replaced.models(&account("nexa")).await.unwrap();
    assert_eq!(second.requests().len(), 1);
    assert_eq!(first.requests().len(), 1);

    assert!(registry.remove("nexa"));
    assert!(registry.get("nexa").is_none());
}

#[tokio::test]
async fn invalid_registrations_are_rejected_before_they_are_stored() {
    let registry = Registry::new();
    for config in [
        InstanceConfig::new("bad/id", "https://x.example/v1"),
        InstanceConfig::new("", "https://x.example/v1"),
        InstanceConfig::new("nexa", "not a url"),
        InstanceConfig::new("nexa", "ftp://x.example/v1"),
        InstanceConfig {
            auth: AuthKind::Header,
            ..InstanceConfig::new("nexa", "https://x.example/v1")
        },
        InstanceConfig {
            headers: [("bad header".to_string(), "x".to_string())]
                .into_iter()
                .collect(),
            ..InstanceConfig::new("nexa", "https://x.example/v1")
        },
    ] {
        assert!(
            OpenaiCompatProvider::new(config).is_err(),
            "accepted an invalid registration"
        );
    }
    assert!(registry.is_empty());
}

#[tokio::test]
async fn static_catalog_mode_is_carried_on_the_provider() {
    let upstream = start(vec![]).await;
    let provider = OpenaiCompatProvider::new(InstanceConfig {
        model_source: ModelSource::Static(vec![]),
        ..config("nexa", upstream.base_url())
    })
    .unwrap();
    assert_eq!(provider.mode(), ob_openai_compat::Mode::Passthrough);
}

#[test]
fn an_instance_that_carries_its_own_credential_is_routable_without_account_rows() {
    // Found in the 2026-12-07 live test: an instance registered from the dashboard with its
    // own key had no account, so the catalog never synced and the router had no candidate.
    let keyed = OpenaiCompatProvider::new(
        InstanceConfig::new("ofm", "http://127.0.0.1:9/v1")
            .with_bearer(ob_core::Secret::new(b"instance-key".to_vec())),
    )
    .unwrap();
    let shared = keyed
        .shared_account()
        .expect("a keyed instance has a shared account");
    assert_eq!(shared.provider, "ofm");
    assert_eq!(shared.id.0, "ofm");
    assert_eq!(shared.status, ob_core::AccountStatus::Active);
    assert!(shared.secret.expose_str().is_none_or(str::is_empty));

    let open =
        OpenaiCompatProvider::new(InstanceConfig::new("open", "http://127.0.0.1:9/v1")).unwrap();
    assert!(
        open.shared_account().is_some(),
        "auth none needs no account either"
    );

    let per_account = OpenaiCompatProvider::new(InstanceConfig {
        auth: AuthKind::Bearer,
        ..InstanceConfig::new("nexa", "http://127.0.0.1:9/v1")
    })
    .unwrap();
    assert!(
        per_account.shared_account().is_none(),
        "bearer without an instance key uses per-account keys"
    );
}
