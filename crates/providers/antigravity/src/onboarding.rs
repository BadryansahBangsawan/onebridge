//! Project onboarding: `loadCodeAssist` then `onboardUser` at most twice (PRD §5.6.1).
//!
//! Discovery stays on the prod host: the daily chat host rejects these RPCs (9router-go
//! `internal/handlers/chat/antigravity_project.go`).

use ob_core::{ChatError, Kind};
use serde_json::{Value, json};

use crate::{config::AntigravityConfig, error};

pub struct ProjectOutcome {
    pub project_id: String,
    /// The upstream definitively said this token has no project (cacheable for 10 minutes).
    pub missing: bool,
}

pub async fn fetch_project(
    client: &reqwest::Client,
    config: &AntigravityConfig,
    token: &str,
    known: Option<&str>,
    onboard_delay_ms: u64,
) -> Result<ProjectOutcome, ChatError> {
    if let Some(project) = known.map(str::trim).filter(|project| !project.is_empty()) {
        return Ok(ProjectOutcome {
            project_id: project.to_string(),
            missing: false,
        });
    }
    let url = format!("{}/v1internal:loadCodeAssist", config.prod_base);
    let body = json!({"metadata": config.lca_metadata()});
    let attempt = post_json(
        client,
        config,
        &url,
        token,
        &body,
        config.http.header_timeout,
    )
    .await?;
    let (status, value) = attempt;
    if status == 401 || status == 403 {
        return Err(ChatError::new(
            Kind::Auth,
            "Antigravity rejected the token during onboarding",
        )
        .with_code("onboarding_auth")
        .with_status(status));
    }
    if status != 200 {
        return Err(error::from_upstream(
            status,
            &serde_json::to_vec(&value).unwrap_or_default(),
        ));
    }
    if let Some(project) = extract_project(value.get("cloudaicompanionProject")) {
        return Ok(ProjectOutcome {
            project_id: project,
            missing: false,
        });
    }
    let tier = value
        .get("allowedTiers")
        .and_then(Value::as_array)
        .and_then(|tiers| {
            tiers
                .iter()
                .find(|tier| tier.get("isDefault").and_then(Value::as_bool) == Some(true))
        })
        .and_then(|tier| tier.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("legacy-tier")
        .to_string();

    for attempt in 0..2u32 {
        if attempt > 0 && onboard_delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(onboard_delay_ms)).await;
        }
        let url = format!("{}/v1internal:onboardUser", config.prod_base);
        let body = json!({"tierId": tier, "metadata": config.lca_metadata()});
        let (status, value) = post_json(
            client,
            config,
            &url,
            token,
            &body,
            config.http.header_timeout,
        )
        .await?;
        if status == 401 || status == 403 {
            return Err(ChatError::new(
                Kind::Auth,
                "Antigravity rejected the token while provisioning",
            )
            .with_code("onboarding_auth")
            .with_status(status));
        }
        if status != 200 {
            continue;
        }
        if value.get("done").and_then(Value::as_bool) == Some(true) {
            let project = extract_project(
                value
                    .get("response")
                    .and_then(|response| response.get("cloudaicompanionProject")),
            );
            return match project {
                Some(project) => Ok(ProjectOutcome {
                    project_id: project,
                    missing: false,
                }),
                None => Ok(ProjectOutcome {
                    project_id: String::new(),
                    missing: true,
                }),
            };
        }
    }
    Ok(ProjectOutcome {
        project_id: String::new(),
        missing: true,
    })
}

async fn post_json(
    client: &reqwest::Client,
    config: &AntigravityConfig,
    url: &str,
    token: &str,
    body: &Value,
    timeout: std::time::Duration,
) -> Result<(u16, Value), ChatError> {
    let request = client
        .post(url)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::USER_AGENT, config.user_agent())
        .json(body)
        .build()
        .map_err(ob_core::http::from_reqwest_error)?;
    let response = ob_core::http::send_with_header_timeout(client, request, timeout).await?;
    let status = response.status().as_u16();
    let text = tokio::time::timeout(config.http.idle_timeout, response.text())
        .await
        .map_err(|_| ChatError::new(Kind::Upstream, "Antigravity onboarding body timed out"))?
        .map_err(ob_core::http::from_reqwest_error)?;
    let value = serde_json::from_str(&text).unwrap_or(Value::Null);
    Ok((status, value))
}

fn extract_project(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(text) = value.as_str() {
        let text = text.trim();
        return (!text.is_empty()).then(|| text.to_string());
    }
    for key in ["id", "projectId", "project_id"] {
        if let Some(text) = value.get(key).and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            return Some(text.trim().to_string());
        }
    }
    None
}
