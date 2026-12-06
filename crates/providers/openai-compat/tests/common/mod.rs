//! Shared test setup: an account, an instance config, and fixture builders.

#![allow(dead_code, clippy::unwrap_used)]

use ob_core::{
    Account, AccountId, AccountStatus, Model, Secret,
    testkit::{FakeUpstream, Fixture},
};
use ob_openai_compat::{InstanceConfig, OpenaiCompatProvider};

pub fn account(provider: &str) -> Account {
    Account {
        id: AccountId("acc-1".to_string()),
        provider: provider.to_string(),
        name: "acc".to_string(),
        label: None,
        group: None,
        plan: None,
        priority: 0,
        status: AccountStatus::Active,
        proxy_url: None,
        secret: Secret::new("account-key"),
        meta: serde_json::Value::Null,
    }
}

pub fn config(id: &str, base_url: &str) -> InstanceConfig {
    InstanceConfig::new(id, base_url).with_bearer(Secret::new("sk-test"))
}

pub async fn start(fixtures: Vec<Fixture>) -> FakeUpstream {
    FakeUpstream::start(fixtures).await.unwrap()
}

pub fn provider(upstream: &FakeUpstream) -> OpenaiCompatProvider {
    OpenaiCompatProvider::new(config("nexa", upstream.base_url())).unwrap()
}

pub fn provider_at(
    upstream: &FakeUpstream,
    base_suffix: &str,
    config: InstanceConfig,
) -> OpenaiCompatProvider {
    OpenaiCompatProvider::new(InstanceConfig {
        base_url: format!("{}{base_suffix}", upstream.base_url()),
        ..config
    })
    .unwrap()
}

pub fn sse_fixture(body: &str) -> Fixture {
    Fixture::new("POST", "/v1/chat/completions", 200)
        .header("content-type", "text/event-stream")
        .chunk(body, 0)
}

pub fn error_fixture(status: u16, body: &str) -> Fixture {
    Fixture::new("POST", "/v1/chat/completions", status)
        .header("content-type", "application/json")
        .chunk(body, 0)
}

pub const CONTRACT_STREAM: &str = concat!(
    "data: {\"model\":\"contract\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

pub fn static_model(id: &str) -> Model {
    Model {
        id: id.to_string(),
        display: None,
        context: None,
        caps: Default::default(),
    }
}
