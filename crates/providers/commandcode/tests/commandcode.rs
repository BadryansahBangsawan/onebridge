#![allow(clippy::unwrap_used)]

//! Command Code provider against the recorded upstream behaviour: NDJSON fixtures (the M1
//! done-criterion), request/header shape, allowlist, status mapping and the provider contract.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use ob_commandcode::{CATALOG_PATH, CHECK_PATH, CommandcodeConfig, CommandcodeProvider};
use ob_core::testkit::{
    CancelProbe, ContractCase, ContractSuite, FakeUpstream, Fixture, RecordedRequest,
    contract_request, contract_with,
};
use ob_core::{
    Account, AccountId, AccountStatus, ChatError, ChatEvent, ChatRequest, FinishReason, Kind,
    Message, Provider, Role, Secret, Usage,
};
use serde_json::{Value, json};

const TEXT: &str = include_str!("fixtures/commandcode-text.ndjson");
const REASONING: &str = include_str!("fixtures/commandcode-reasoning.ndjson");
const TOOL: &str = include_str!("fixtures/commandcode-tool.ndjson");
const ERROR: &str = include_str!("fixtures/commandcode-error.ndjson");

const GENERATE_PATH: &str = "/alpha/generate";

fn account(models: &[(&str, Option<&str>)]) -> Account {
    let models: Vec<Value> = models
        .iter()
        .map(|(name, alias)| json!({"name": name, "alias": alias}))
        .collect();
    let credential = json!({
        "api_key": "user_test",
        "plan": "go",
        "models": models,
    });
    Account {
        id: AccountId("acc-1".into()),
        provider: "commandcode".into(),
        name: "test".into(),
        label: None,
        group: None,
        plan: None,
        priority: 0,
        status: AccountStatus::Active,
        proxy_url: None,
        secret: Secret::new(serde_json::to_vec(&credential).unwrap()),
        meta: Value::Null,
    }
}

fn provider(upstream: &FakeUpstream) -> CommandcodeProvider {
    let config = CommandcodeConfig {
        generate_url: format!("{}{GENERATE_PATH}", upstream.base_url()),
        catalog_url: format!("{}{CATALOG_PATH}", upstream.base_url()),
        check_url: format!("{}{CHECK_PATH}", upstream.base_url()),
        http: ob_core::http::HttpOpts {
            idle_timeout: Duration::from_secs(2),
            ..ob_core::http::HttpOpts::default()
        },
        ..CommandcodeConfig::default()
    };
    CommandcodeProvider::new(config).expect("provider")
}

fn request(model: &str) -> ChatRequest {
    ChatRequest {
        model: model.into(),
        messages: vec![Message {
            role: Role::User,
            content: Value::String("hi".into()),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }],
        tools: None,
        tool_choice: None,
        max_tokens: Some(32),
        temperature: None,
        top_p: None,
        stop: None,
        response_format: None,
        reasoning_effort: None,
        extra: Default::default(),
        allow_model_fallback: false,
        conversation_key: None,
    }
}

fn with_usage(mut req: ChatRequest) -> ChatRequest {
    req.extra
        .insert("stream_options".into(), json!({"include_usage": true}));
    req
}

fn ndjson_fixture(model: &str, body: &str) -> Fixture {
    Fixture::new("POST", GENERATE_PATH, 200)
        .request_body(json!({"params": {"model": model}}))
        .header("content-type", "application/x-ndjson")
        .chunk(body, 0)
}

async fn events(
    provider: &CommandcodeProvider,
    account: &Account,
    req: ChatRequest,
) -> Vec<ChatEvent> {
    let mut stream = provider.chat(account, req).await.expect("chat");
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.expect("event"));
    }
    events
}

async fn stream_error(
    provider: &CommandcodeProvider,
    account: &Account,
    req: ChatRequest,
) -> ChatError {
    match provider.chat(account, req).await {
        Err(error) => error,
        Ok(mut stream) => {
            while let Some(item) = stream.next().await {
                if let Err(error) = item {
                    return error;
                }
            }
            panic!("stream ended without an error");
        }
    }
}

#[tokio::test]
async fn text_fixture_streams_start_deltas_usage_done() {
    let upstream = FakeUpstream::start(vec![ndjson_fixture("m", TEXT)])
        .await
        .unwrap();
    let provider = provider(&upstream);
    let account = account(&[("m", None)]);
    assert_eq!(
        events(&provider, &account, with_usage(request("m"))).await,
        vec![
            ChatEvent::Start {
                served_model: "m".into()
            },
            ChatEvent::Delta("Hel".into()),
            ChatEvent::Delta("lo".into()),
            ChatEvent::Usage(Usage {
                input: 10,
                output: 5,
                cached: 2,
                reasoning: 0,
            }),
            ChatEvent::Done(FinishReason::Stop),
        ]
    );
}

#[tokio::test]
async fn reasoning_fixture_keeps_reasoning_separate_from_content() {
    let upstream = FakeUpstream::start(vec![ndjson_fixture("m", REASONING)])
        .await
        .unwrap();
    let provider = provider(&upstream);
    let account = account(&[("m", None)]);
    assert_eq!(
        events(&provider, &account, with_usage(request("m"))).await,
        vec![
            ChatEvent::Start {
                served_model: "m".into()
            },
            ChatEvent::Reasoning("think".into()),
            ChatEvent::Delta("answer".into()),
            ChatEvent::Usage(Usage {
                input: 4,
                output: 7,
                cached: 0,
                reasoning: 3,
            }),
            ChatEvent::Done(FinishReason::Length),
        ]
    );
}

#[tokio::test]
async fn text_fixture_emits_usage_even_without_stream_options() {
    let upstream = FakeUpstream::start(vec![ndjson_fixture("m", TEXT)])
        .await
        .unwrap();
    let provider = provider(&upstream);
    let account = account(&[("m", None)]);
    // Non-stream JSON responses and request logs both read ChatEvent::Usage;
    // ob-server handles stream_options.include_usage filtering on SSE output.
    assert_eq!(
        events(&provider, &account, request("m")).await,
        vec![
            ChatEvent::Start {
                served_model: "m".into()
            },
            ChatEvent::Delta("Hel".into()),
            ChatEvent::Delta("lo".into()),
            ChatEvent::Usage(Usage {
                input: 10,
                output: 5,
                cached: 2,
                reasoning: 0,
            }),
            ChatEvent::Done(FinishReason::Stop),
        ]
    );
}

#[tokio::test]
async fn tool_fixture_deduplicates_the_final_tool_call() {
    let upstream = FakeUpstream::start(vec![ndjson_fixture("m", TOOL)])
        .await
        .unwrap();
    let provider = provider(&upstream);
    let account = account(&[("m", None)]);
    assert_eq!(
        events(&provider, &account, request("m")).await,
        vec![
            ChatEvent::Start {
                served_model: "m".into()
            },
            ChatEvent::ToolCall {
                index: 0,
                id: Some("call_1".into()),
                name: Some("lookup".into()),
                arguments: String::new(),
            },
            ChatEvent::ToolCall {
                index: 0,
                id: None,
                name: None,
                arguments: "{\"q\":".into(),
            },
            ChatEvent::ToolCall {
                index: 0,
                id: None,
                name: None,
                arguments: "\"x\"}".into(),
            },
            ChatEvent::Usage(Usage {
                input: 2,
                output: 3,
                cached: 0,
                reasoning: 0,
            }),
            ChatEvent::Done(FinishReason::ToolCalls),
        ]
    );
}

#[tokio::test]
async fn incremental_tool_call_backfills_missing_name_from_final_tool_call() {
    let body = concat!(
        r#"{"type":"tool-input-start","id":"call_1","toolName":""}"#,
        "\n",
        r#"{"type":"tool-input-delta","id":"call_1","delta":"{\"q\":\"x\"}"}"#,
        "\n",
        r#"{"type":"tool-call","toolCallId":"call_1","toolName":"lookup","input":{"q":"x"}}"#,
        "\n",
        r#"{"type":"finish","finishReason":"tool-calls"}"#,
        "\n",
    );
    let upstream = FakeUpstream::start(vec![ndjson_fixture("m", body)])
        .await
        .unwrap();
    let provider = provider(&upstream);
    let account = account(&[("m", None)]);
    assert_eq!(
        events(&provider, &account, request("m")).await,
        vec![
            ChatEvent::Start {
                served_model: "m".into()
            },
            ChatEvent::ToolCall {
                index: 0,
                id: Some("call_1".into()),
                name: Some(String::new()),
                arguments: String::new(),
            },
            ChatEvent::ToolCall {
                index: 0,
                id: None,
                name: None,
                arguments: "{\"q\":\"x\"}".into(),
            },
            ChatEvent::ToolCall {
                index: 0,
                id: None,
                name: Some("lookup".into()),
                arguments: String::new(),
            },
            ChatEvent::Done(FinishReason::ToolCalls),
        ]
    );
}

#[tokio::test]
async fn stream_error_redacts_api_key_and_classifies_credit_exhaustion() {
    let body = r#"{"type":"error","error":{"code":"BAD_REQUEST","message":"You have insufficient credits for user_test"}}"#;
    let upstream = FakeUpstream::start(vec![ndjson_fixture("m", &format!("{body}\n"))])
        .await
        .unwrap();
    let provider = provider(&upstream);
    let error = stream_error(&provider, &account(&[("m", None)]), request("m")).await;
    assert_eq!(error.kind, Kind::Quota);
    assert_eq!(error.code.as_deref(), Some("insufficient_credits"));
    assert!(error.message.contains("<redacted>"), "{}", error.message);
    assert!(!error.message.contains("user_test"), "{}", error.message);
}

#[tokio::test]
async fn request_carries_the_old_bridge_headers_and_envelope() {
    let upstream = FakeUpstream::start(vec![ndjson_fixture("deepseek/deepseek-v4-pro", TEXT)])
        .await
        .unwrap();
    let provider = provider(&upstream);
    let account = account(&[("deepseek/deepseek-v4-pro", None)]);
    let mut req = request("deepseek/deepseek-v4-pro");
    req.messages.insert(
        0,
        Message {
            role: Role::System,
            content: Value::String("be brief".into()),
            name: None,
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        },
    );
    req.tools = Some(vec![json!({
        "type": "function",
        "function": {"name": "lookup", "parameters": {"type": "object"}},
    })]);
    let _ = events(&provider, &account, req).await;

    let recorded: RecordedRequest = upstream.requests().remove(0);
    assert_eq!(recorded.method, "POST");
    assert_eq!(recorded.path, GENERATE_PATH);
    assert_eq!(
        recorded.headers.get("authorization").map(String::as_str),
        Some("Bearer user_test")
    );
    assert_eq!(
        recorded
            .headers
            .get("x-cli-environment")
            .map(String::as_str),
        Some("production")
    );
    assert_eq!(
        recorded
            .headers
            .get("x-command-code-version")
            .map(String::as_str),
        Some("1.26.0")
    );
    let session = recorded.headers.get("x-session-id").expect("session id");
    assert_eq!(session.len(), 36, "{session}");
    assert!(recorded.headers.contains_key("content-type"));

    let body: Value = serde_json::from_slice(&recorded.body).unwrap();
    assert_eq!(body["params"]["model"], "deepseek/deepseek-v4-pro");
    assert_eq!(body["params"]["stream"], true);
    assert_eq!(body["params"]["system"], "be brief");
    assert_eq!(body["params"]["max_tokens"], 32);
    assert_eq!(body["params"]["tools"][0]["name"], "lookup");
    assert_eq!(body["permissionMode"], "standard");
    assert_eq!(body["memory"], "");
    assert!(body["config"]["date"].as_str().unwrap().len() == 10);
    assert!(body["threadId"].as_str().unwrap().len() == 36);
}

#[tokio::test]
async fn alias_is_rewritten_to_the_upstream_model() {
    let upstream = FakeUpstream::start(vec![ndjson_fixture("deepseek/deepseek-v4-pro", TEXT)])
        .await
        .unwrap();
    let provider = provider(&upstream);
    let account = account(&[("deepseek/deepseek-v4-pro", Some("cc-pro"))]);
    let _ = events(&provider, &account, request("cc-pro")).await;
    let body: Value = serde_json::from_slice(&upstream.requests()[0].body).unwrap();
    assert_eq!(body["params"]["model"], "deepseek/deepseek-v4-pro");
}

#[tokio::test]
async fn unselected_or_missing_models_never_reach_upstream() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(&upstream);
    for account in [account(&[("deepseek/deepseek-v4-pro", None)]), account(&[])] {
        let error = provider
            .chat(&account, request("gpt-5.5"))
            .await
            .err()
            .expect("rejected");
        assert_eq!(error.kind, Kind::BadRequest);
        assert_eq!(error.code.as_deref(), Some("invalid_request"));
        assert!(!error.message.contains("gpt-5.5"));
        assert!(!error.message.contains("deepseek"));
    }
    assert!(upstream.requests().is_empty());
}

#[tokio::test]
async fn upstream_status_maps_to_router_kinds() {
    for (status, kind, code) in [
        (401, Kind::Auth, "invalid_credentials"),
        (400, Kind::BadRequest, "invalid_request"),
        (403, Kind::Upstream, "upstream_forbidden"),
        (422, Kind::BadRequest, "invalid_request"),
        (429, Kind::RateLimit, "upstream_rate_limited"),
        (500, Kind::Upstream, "upstream_error"),
    ] {
        let upstream = FakeUpstream::start(vec![
            Fixture::new("POST", GENERATE_PATH, status).chunk("denied", 0),
        ])
        .await
        .unwrap();
        let provider = provider(&upstream);
        let error = provider
            .chat(&account(&[("m", None)]), request("m"))
            .await
            .err()
            .expect("status is an error");
        assert_eq!(error.kind, kind, "status {status}");
        assert_eq!(error.code.as_deref(), Some(code), "status {status}");
        assert_eq!(error.upstream_status, Some(status));
        assert!(!error.to_string().contains("user_test"));
    }
}

#[tokio::test]
async fn malformed_and_premature_streams_are_protocol_errors() {
    for body in [
        "{bad}\n",
        "{\"type\":\"text-delta\",\"text\":\"partial\"}\n",
    ] {
        let upstream = FakeUpstream::start(vec![ndjson_fixture("m", body)])
            .await
            .unwrap();
        let provider = provider(&upstream);
        let error = stream_error(&provider, &account(&[("m", None)]), request("m")).await;
        assert_eq!(error.kind, Kind::Upstream);
        assert_eq!(error.code.as_deref(), Some("protocol_error"), "{body}");
    }
}

#[tokio::test]
async fn upstream_error_event_never_becomes_content() {
    let upstream = FakeUpstream::start(vec![ndjson_fixture("m", ERROR)])
        .await
        .unwrap();
    let provider = provider(&upstream);
    let mut stream = provider
        .chat(&account(&[("m", None)]), request("m"))
        .await
        .unwrap();
    let mut saw_error = false;
    while let Some(item) = stream.next().await {
        match item {
            Ok(ChatEvent::Delta(text)) => assert_ne!(text, "safe failure"),
            Ok(_) => {}
            Err(error) => {
                saw_error = true;
                assert_eq!(error.kind, Kind::Upstream);
                assert_eq!(error.code.as_deref(), Some("upstream_error"));
                assert_eq!(error.message, "safe failure");
            }
        }
    }
    assert!(saw_error);
}

#[tokio::test]
async fn catalog_enriches_selected_models_and_keeps_them_on_failure() {
    let catalog = json!({"object": "list", "data": [
        {"id": "z-model", "name": "Z", "context_length": 20},
        {"id": "Live", "name": "Live", "context_length": 123},
        {"id": "Live", "name": "duplicate", "context_length": 999},
        {"id": "", "name": "invalid"}
    ]});
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", CATALOG_PATH, 200).chunk(catalog.to_string(), 0),
        Fixture::new("GET", CATALOG_PATH, 503).chunk("down", 0),
    ])
    .await
    .unwrap();
    let provider = provider(&upstream);
    let account = account(&[("Live", Some("live-alias"))]);

    let models = provider.models(&account).await.expect("models");
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "live-alias");
    assert_eq!(models[0].display.as_deref(), Some("live-alias"));
    assert_eq!(models[0].context, Some(123));
    assert_eq!(
        models[0]
            .caps
            .flags
            .get("upstream_model")
            .and_then(Value::as_str),
        Some("Live")
    );

    let models = provider.models(&account).await.expect("models on failure");
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].context, None);
}

/// Command Code's Go plan may be used only inside its own harness; another client gets 403
/// `upgrade_required` with the Go plan message. That is a plan refusal, not a bad key: the
/// account leaves rotation until its key is replaced or re-tested, and another account serves
/// the request.
#[tokio::test]
async fn go_plan_refusal_is_a_plan_problem_that_takes_the_account_out_of_rotation() {
    let go_plan = r#"{"success":false,"error":{"code":"upgrade_required","status":403,"message":"The $1 Go plan can only be used in the Command Code harness. Upgrade to GOAT or above to use the API."}}"#;
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", GENERATE_PATH, 403)
            .header("content-type", "application/json")
            .chunk(go_plan, 0),
    ])
    .await
    .unwrap();
    let first_provider = provider(&upstream);
    let error = first_provider
        .chat(&account(&[("m", None)]), request("m"))
        .await
        .err()
        .expect("the plan refusal is an error");
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("plan_not_supported"));
    assert_eq!(error.upstream_status, Some(403));
    assert_eq!(
        error.message,
        "This Command Code plan works only inside Command Code. OneBridge needs the GOAT plan or above."
    );
    assert!(error.fails_over_account());
    assert_eq!(error.http_status(), 502);

    // The same refusal on the key check when the account is added or signed in.
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", CHECK_PATH, 403)
            .header("content-type", "application/json")
            .chunk(go_plan, 0),
    ])
    .await
    .unwrap();
    let check_provider = provider(&upstream);
    let error = check_provider
        .check_credential(&account(&[("m", None)]))
        .await
        .expect_err("the plan refusal reaches the key check");
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("plan_not_supported"));
    assert!(
        error.message.contains("GOAT plan or above"),
        "{}",
        error.message
    );
}

/// A 403 `upgrade_required` about an out-of-date client is not a plan problem: it keeps its
/// upstream message and never takes the account out of rotation.
#[tokio::test]
async fn an_outdated_client_upgrade_required_keeps_its_upstream_message() {
    let body = r#"{"success":false,"error":{"code":"upgrade_required","status":403,"message":"Your client is out of date. Upgrade to 1.26.0 to continue."}}"#;
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", GENERATE_PATH, 403)
            .header("content-type", "application/json")
            .chunk(body, 0),
    ])
    .await
    .unwrap();
    let provider = provider(&upstream);
    let error = provider
        .chat(&account(&[("m", None)]), request("m"))
        .await
        .err()
        .expect("the status is an error");
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("upstream_forbidden"));
    assert!(error.message.contains("out of date"), "{}", error.message);
    assert_ne!(error.code.as_deref(), Some("plan_not_supported"));
}

#[tokio::test]
async fn check_credential_reads_401_as_a_bad_key_and_a_body_error_as_accepted() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", CHECK_PATH, 401).chunk("{\"error\":\"UNAUTHORIZED\"}", 0),
        Fixture::new("POST", CHECK_PATH, 400).chunk("{\"error\":\"BAD_REQUEST\"}", 0),
    ])
    .await
    .unwrap();
    let provider = provider(&upstream);
    let account = account(&[]);

    let error = provider.check_credential(&account).await.expect_err("401");
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("invalid_credentials"));
    assert!(
        error.message.contains("UNAUTHORIZED"),
        "expected upstream refusal in check error: {}",
        error.message
    );

    // A valid key gets past auth and fails on the intentionally empty body.
    provider
        .check_credential(&account)
        .await
        .expect("a body error proves the key was accepted");

    let check = &upstream.requests()[0];
    assert_eq!(check.method, "POST");
    assert_eq!(check.path, CHECK_PATH);
    assert_eq!(check.body, b"{}");
    assert_eq!(
        check.headers.get("authorization").map(String::as_str),
        Some("Bearer user_test")
    );
    assert_eq!(
        check.headers.get("x-cli-environment").map(String::as_str),
        Some("production")
    );
}

#[tokio::test]
async fn catalog_returns_every_model_and_rejects_a_catalog_error() {
    let catalog = json!({"object": "list", "data": [
        {"id": "b-model", "name": "B", "context_length": 20},
        {"id": "a-model", "name": "A"}
    ]});
    let upstream = FakeUpstream::start(vec![
        Fixture::new("GET", CATALOG_PATH, 200).chunk(catalog.to_string(), 0),
        Fixture::new("GET", CATALOG_PATH, 401).chunk("{\"error\":\"bad key\"}", 0),
    ])
    .await
    .unwrap();
    let provider = provider(&upstream);
    let account = account(&[]);

    let models = provider.catalog(&account).await.expect("catalog");
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, ["a-model", "b-model"]);

    let error = provider.catalog(&account).await.expect_err("bad key");
    assert_eq!(error.kind, Kind::Auth);
    assert_eq!(error.code.as_deref(), Some("invalid_credentials"));
}

#[tokio::test]
async fn account_without_models_exposes_none_and_calls_nothing() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(&upstream);
    assert!(
        provider
            .models(&account(&[]))
            .await
            .expect("models")
            .is_empty()
    );
    assert!(upstream.requests().is_empty());
}

#[tokio::test]
async fn unsupported_features_are_rejected_before_upstream() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(&upstream);
    let account = account(&[("m", None)]);
    for mutate in [
        (|r: &mut ChatRequest| {
            r.extra.insert("n".into(), json!(2));
        }) as fn(&mut ChatRequest),
        |r: &mut ChatRequest| r.response_format = Some(json!({"type": "json_object"})),
        |r: &mut ChatRequest| r.stop = Some(json!("END")),
    ] {
        let mut req = request("m");
        mutate(&mut req);
        let error = provider.chat(&account, req).await.err().expect("rejected");
        assert_eq!(error.kind, Kind::Unsupported);
        assert_eq!(error.code.as_deref(), Some("unsupported_input"));
    }
    assert!(upstream.requests().is_empty());
}

#[tokio::test]
async fn quota_is_unknown_without_a_quota_endpoint() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(&upstream);
    let quota = provider
        .quota(&account(&[("m", None)]))
        .await
        .expect("quota");
    assert!(quota.buckets.is_empty());
}

struct ArcProbe(Arc<FakeUpstream>);

#[async_trait::async_trait]
impl CancelProbe for ArcProbe {
    async fn wait_request(&self, timeout: Duration) -> Result<(), String> {
        self.0.wait_for_request(timeout).await.map(|_| ())
    }

    async fn wait_closed(&self, timeout: Duration) -> Result<(), String> {
        self.0.wait_closed(timeout).await
    }
}

#[tokio::test]
async fn provider_contract_passes() {
    let upstream = Arc::new(
        FakeUpstream::start(vec![
            ndjson_fixture("contract", TEXT),
            ndjson_fixture("contract-drop", TEXT).stall(),
        ])
        .await
        .unwrap(),
    );
    let provider = provider(&upstream);
    let account = account(&[("contract", None), ("contract-drop", None)]);
    let suite = ContractSuite::new()
        .with_case(ContractCase::stream(
            "normal answer",
            contract_request("contract"),
        ))
        .with_case(ContractCase::error(
            "model not enabled",
            contract_request("not-selected"),
            Kind::BadRequest,
        ))
        .with_case(ContractCase::drop_closes_upstream(
            "drop cancels upstream",
            contract_request("contract-drop"),
        ))
        .with_cancel_probe(Arc::new(ArcProbe(Arc::clone(&upstream))))
        .with_cancel_timeout(Duration::from_secs(1));
    contract_with(&provider, &account, &suite).await;
}

/// PRD §13 decision 1: a per-account egress is mandatory and an invalid one must never
/// silently fall back to a direct connection from the host IP.
#[tokio::test]
async fn an_invalid_account_proxy_never_falls_back_to_direct() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", GENERATE_PATH, 200).chunk(TEXT, 0),
    ])
    .await
    .unwrap();
    let provider = provider(&upstream);
    let mut acc = account(&[("m", None)]);
    acc.proxy_url = Some("://not a proxy".into());

    let error = provider
        .chat(&acc, request("m"))
        .await
        .err()
        .expect("the invalid proxy is an error, not a direct request");
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("bad_proxy"));
    assert!(upstream.requests().is_empty(), "no request left the host");
}

#[tokio::test]
async fn upstream_error_message_is_kept_and_redacted() {
    // Insufficient credits on a paid model is a 400 upstream, but must classify as Quota
    // so ob-router cools down only (account, model) and fails over while :free keeps working.
    let body = r#"{"success":false,"error":{"code":"BAD_REQUEST","status":400,"message":"You have insufficient credits to make this request. key=user_test"}}"#;
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", GENERATE_PATH, 400)
            .header("content-type", "application/json")
            .chunk(body, 0),
    ])
    .await
    .unwrap();
    let first_provider = provider(&upstream);
    let error = first_provider
        .chat(&account(&[("m", None)]), request("m"))
        .await
        .err()
        .expect("the status is an error");
    assert_eq!(error.kind, Kind::Quota);
    assert_eq!(error.code.as_deref(), Some("insufficient_credits"));
    assert_eq!(error.upstream_status, Some(400));
    assert!(error.fails_over_account());
    assert!(error.fails_over_step());
    assert_eq!(error.http_status(), 429);
    assert!(
        error.message.contains("insufficient credits"),
        "{}",
        error.message
    );
    assert!(error.message.contains("<redacted>"), "{}", error.message);
    assert!(!error.message.contains("user_test"), "{}", error.message);

    // A plain 400 (not credit exhaustion) remains BadRequest so malformed client input
    // never fails over or cools down the account.
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", GENERATE_PATH, 400)
            .header("content-type", "application/json")
            .chunk(
                r#"{"success":false,"error":{"code":"BAD_REQUEST","status":400,"message":"invalid temperature for key user_test"}}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let bad_req_provider = provider(&upstream);
    let error = bad_req_provider
        .chat(&account(&[("m", None)]), request("m"))
        .await
        .err()
        .expect("400 bad request");
    assert_eq!(error.kind, Kind::BadRequest);
    assert_eq!(error.code.as_deref(), Some("invalid_request"));
    assert!(!error.fails_over_account());
    assert!(
        error.message.contains("invalid temperature"),
        "{}",
        error.message
    );
    assert!(!error.message.contains("user_test"), "{}", error.message);

    // HTTP 402 Payment Required maps to Quota / insufficient_credits too.
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", GENERATE_PATH, 402)
            .header("content-type", "application/json")
            .chunk(r#"{"error":"payment required"}"#, 0),
    ])
    .await
    .unwrap();
    let pay_provider = provider(&upstream);
    let error = pay_provider
        .chat(&account(&[("m", None)]), request("m"))
        .await
        .err()
        .expect("402");
    assert_eq!(error.kind, Kind::Quota);
    assert_eq!(error.code.as_deref(), Some("insufficient_credits"));
    assert_eq!(error.upstream_status, Some(402));

    // A plan refusal keeps its own reason too.
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", GENERATE_PATH, 403)
            .header("content-type", "application/json")
            .chunk(
                r#"{"success":false,"error":{"code":"FORBIDDEN","status":403,"message":"MODEL_NOT_IN_PLAN: Claude Haiku 4.5 available in Pro and above plans"}}"#,
                0,
            ),
    ])
    .await
    .unwrap();
    let plan_provider = provider(&upstream);
    let error = plan_provider
        .chat(&account(&[("m", None)]), request("m"))
        .await
        .err()
        .expect("the status is an error");
    assert_eq!(error.kind, Kind::Upstream);
    assert_eq!(error.code.as_deref(), Some("upstream_forbidden"));
    assert!(
        error.message.contains("MODEL_NOT_IN_PLAN"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn rate_limit_honours_retry_after_header() {
    let upstream = FakeUpstream::start(vec![
        Fixture::new("POST", GENERATE_PATH, 429)
            .header("retry-after", "45")
            .header("content-type", "application/json")
            .chunk(r#"{"error":{"message":"slow down"}}"#, 0),
    ])
    .await
    .unwrap();
    let provider = provider(&upstream);
    let error = provider
        .chat(&account(&[("m", None)]), request("m"))
        .await
        .err()
        .expect("429");
    assert_eq!(error.kind, Kind::RateLimit);
    assert_eq!(error.code.as_deref(), Some("upstream_rate_limited"));
    assert_eq!(error.retry_after, Some(Duration::from_secs(45)));
    assert!(error.message.contains("slow down"), "{}", error.message);
}

#[tokio::test]
async fn account_supports_model_and_priority_reflect_allowlist_and_plan() {
    let upstream = FakeUpstream::start(vec![]).await.unwrap();
    let provider = provider(&upstream);

    let acc = account(&[("deepseek/deepseek-v4-pro", Some("cc-pro"))]);
    assert!(provider.account_supports_model(&acc, "deepseek/deepseek-v4-pro"));
    assert!(provider.account_supports_model(&acc, "cc-pro"));
    assert!(!provider.account_supports_model(&acc, "gpt-5.5"));
    assert_eq!(provider.account_priority(&acc), 7);

    let mut bare_pro = Account {
        id: AccountId("acc-pro".into()),
        provider: "commandcode".into(),
        name: "pro".into(),
        label: None,
        group: None,
        plan: Some("pro".into()),
        priority: 0,
        status: AccountStatus::Active,
        proxy_url: None,
        secret: Secret::new(b"user_pro".to_vec()),
        meta: json!({"models": ["thinkingmachines/inkling-2-small:free"]}),
    };
    assert!(provider.account_supports_model(&bare_pro, "thinkingmachines/inkling-2-small:free"));
    assert!(!provider.account_supports_model(&bare_pro, "deepseek/deepseek-v4-pro"));
    assert_eq!(provider.account_priority(&bare_pro), 5);

    bare_pro.priority = 9;
    assert_eq!(provider.account_priority(&bare_pro), 9);

    // Invalid credential stays selectable so chat surfaces the real auth/routing error.
    let broken = Account {
        secret: Secret::new(b"bad-key".to_vec()),
        ..bare_pro
    };
    assert!(provider.account_supports_model(&broken, "anything"));
}
