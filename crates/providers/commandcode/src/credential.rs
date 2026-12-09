//! Credential normalization for Command Code accounts (old bridge `auth.go`).
//!
//! The credential may be the JSON blob the Command Code CLI and the old bridge store
//! (`~/.commandcode/auth.json`, CPA `commandcode-bridge-*.json`) or a bare API key. Only the
//! key is a secret; plan, priority and the selected models are metadata the router also needs,
//! so they are parsed here and never logged.

use std::collections::HashSet;

use ob_core::{Account, ChatError, Kind, Secret};
use serde_json::Value;

/// Plan presets of the old bridge (`auth.go:31`). Higher wins in `priority` routing.
const PLAN_PRIORITIES: &[(&str, i32)] = &[
    ("go", 7),
    ("goat", 6),
    ("pro", 5),
    ("team", 4),
    ("max-10x", 3),
    ("max-20x", 2),
    ("provider", 1),
    ("unspecified", 0),
];

pub const MIN_PRIORITY_OVERRIDE: i32 = 1;
pub const MAX_PRIORITY_OVERRIDE: i32 = 10;

/// One model the account is allowed to call, with an optional client-visible alias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialModel {
    /// Upstream model id.
    pub name: String,
    /// Alias the client may send instead; the provider rewrites it to `name`.
    pub alias: Option<String>,
}

/// A parsed Command Code credential.
#[derive(Clone, Debug)]
pub struct Credential {
    api_key: Secret,
    pub plan: String,
    /// Priority used by the router: the override when present, else the plan preset.
    pub priority: i32,
    pub priority_override: Option<i32>,
    /// Selected models. Empty means the account exposes none and rejects every request.
    pub models: Vec<CredentialModel>,
}

impl Credential {
    pub fn api_key(&self) -> &[u8] {
        self.api_key.expose()
    }

    /// Parses the account's secret. Plan, priority and models may come from the credential
    /// JSON (old bridge layout) or from the account row (`plan`, `priority`, `meta.models`).
    pub fn from_account(account: &Account) -> Result<Self, ChatError> {
        Self::parse(
            account.secret.expose(),
            account.plan.as_deref(),
            account.priority,
            Some(&account.meta),
        )
    }

    pub fn parse(
        raw: &[u8],
        plan_fallback: Option<&str>,
        priority_fallback: i32,
        meta: Option<&Value>,
    ) -> Result<Self, ChatError> {
        let text = std::str::from_utf8(raw).map_err(|_| invalid_key())?.trim();
        if text.is_empty() {
            return Err(invalid_key());
        }
        let object = if text.starts_with('{') {
            Some(
                serde_json::from_str::<Value>(text)
                    .ok()
                    .filter(Value::is_object)
                    .ok_or_else(invalid_key)?,
            )
        } else {
            None
        };

        let api_key = match &object {
            Some(value) => api_key_from_object(value)?,
            None => text.to_string(),
        };
        validate_key(&api_key)?;

        let (mut plan, mut override_priority) = match &object {
            Some(value) => plan_from_object(value)?,
            None => (None, None),
        };
        if plan.is_none() {
            plan = plan_fallback.map(str::to_string);
        }
        let plan = match plan {
            Some(raw_plan) => normalize_plan(&raw_plan)?,
            None => "unspecified".to_string(),
        };
        if override_priority.is_none() {
            // Legacy `priority` applies only when the credential has neither plan nor override.
            if let Some(value) = object
                .as_ref()
                .filter(|value| value.get("plan").is_none())
                .and_then(|value| value.get("priority"))
                .filter(|value| !value.is_null())
            {
                let legacy = integer_in_range(value, 0, MAX_PRIORITY_OVERRIDE)?;
                if legacy.is_some_and(|p| p > 0) {
                    override_priority = legacy;
                }
            }
        }

        let preset = plan_priority(&plan).unwrap_or(0);
        // An explicit positive priority on the account row (dashboard edit / store) beats the
        // plan preset; 0 means unset so the credential override or plan preset applies.
        let priority = if priority_fallback > 0 {
            priority_fallback
        } else {
            override_priority.unwrap_or(preset)
        };

        // Account meta `models` (set by dashboard add/patch) overrides `secret.models` so
        // PATCH /api/admin/accounts/:id takes effect even on imported CPA credentials.
        let models = match meta
            .and_then(|value| value.get("models"))
            .filter(|value| !value.is_null())
        {
            Some(raw_models) => parse_models(raw_models, true)?,
            None => match &object {
                Some(value) => match value.get("models") {
                    Some(raw_models) if !raw_models.is_null() => parse_models(raw_models, false)?,
                    _ => Vec::new(),
                },
                None => Vec::new(),
            },
        };

        Ok(Self {
            api_key: Secret::new(api_key.into_bytes()),
            plan,
            priority,
            priority_override: override_priority,
            models,
        })
    }

    /// Resolves a client model id to the upstream id: exact name first, then alias
    /// (`commandcode.go:resolveRequestedModel`). Returns `None` when the account may not call it.
    pub fn resolve_model(&self, requested: &str) -> Option<String> {
        let requested = requested.trim();
        if requested.is_empty() {
            return None;
        }
        if let Some(model) = self.models.iter().find(|m| m.name == requested) {
            return Some(model.name.clone());
        }
        self.models
            .iter()
            .find(|m| m.alias.as_deref() == Some(requested))
            .map(|m| m.name.clone())
    }
}

/// Preset priority for a plan name, or `None` when the plan is unknown.
pub fn plan_priority(plan: &str) -> Option<i32> {
    let plan = plan.trim().to_ascii_lowercase();
    PLAN_PRIORITIES
        .iter()
        .find(|(name, _)| *name == plan)
        .map(|(_, priority)| *priority)
}

fn normalize_plan(raw: &str) -> Result<String, ChatError> {
    let plan = raw.trim().to_ascii_lowercase();
    let plan = if plan.is_empty() {
        "unspecified".to_string()
    } else {
        plan
    };
    if plan_priority(&plan).is_none() {
        return Err(routing_error("unsupported CommandCode plan"));
    }
    Ok(plan)
}

/// Key field names the credential JSON may use (old bridge, CLI `auth.json`, CPA files).
const KEY_FIELDS: [&str; 4] = [
    "api_key",
    "apiKey",
    "COMMAND_CODE_API_KEY",
    "COMMANDCODE_API_KEY",
];

/// The stored secret with its key swapped for `new_key`. A JSON credential keeps its models,
/// aliases, plan and priority; a bare key is simply replaced.
pub fn with_new_key(old: &[u8], new_key: &[u8]) -> Vec<u8> {
    let Ok(new_key) = std::str::from_utf8(new_key) else {
        return new_key.to_vec();
    };
    let parsed = std::str::from_utf8(old)
        .ok()
        .map(str::trim)
        .filter(|text| text.starts_with('{'))
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    let Some(Value::Object(mut map)) = parsed else {
        return new_key.as_bytes().to_vec();
    };
    let field = KEY_FIELDS
        .iter()
        .find(|name| map.get(**name).is_some_and(Value::is_string))
        .copied()
        .unwrap_or("api_key");
    map.insert(field.to_string(), Value::String(new_key.trim().to_string()));
    serde_json::to_vec(&Value::Object(map)).unwrap_or_else(|_| new_key.as_bytes().to_vec())
}

fn api_key_from_object(value: &Value) -> Result<String, ChatError> {
    if let Some(type_name) = value.get("type").and_then(Value::as_str) {
        let type_name = type_name.trim().to_ascii_lowercase();
        if !type_name.is_empty() && type_name != "commandcode-bridge" && type_name != "commandcode"
        {
            return Err(routing_error("credential belongs to another provider"));
        }
    }
    for name in KEY_FIELDS {
        if let Some(key) = value.get(name).and_then(Value::as_str) {
            let key = key.trim();
            if !key.is_empty() {
                return Ok(key.to_string());
            }
        }
    }
    Err(invalid_key())
}

fn validate_key(key: &str) -> Result<(), ChatError> {
    if key.starts_with("user_") && key.len() > "user_".len() {
        Ok(())
    } else {
        Err(invalid_key())
    }
}

/// Returns `(plan, priority_override)` from the credential object.
fn plan_from_object(value: &Value) -> Result<(Option<String>, Option<i32>), ChatError> {
    let plan = match value.get("plan") {
        None | Some(Value::Null) => None,
        Some(Value::String(plan)) => Some(plan.clone()),
        Some(_) => return Err(routing_error("unsupported CommandCode plan")),
    };
    let override_priority = match value.get("priority_override") {
        None | Some(Value::Null) => None,
        Some(raw) => integer_in_range(raw, MIN_PRIORITY_OVERRIDE, MAX_PRIORITY_OVERRIDE)?,
    };
    Ok((plan, override_priority))
}

fn integer_in_range(value: &Value, min: i32, max: i32) -> Result<Option<i32>, ChatError> {
    let number = value
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(priority_error)?;
    if !(min..=max).contains(&number) {
        return Err(priority_error());
    }
    Ok(Some(number))
}

fn parse_models(raw: &Value, allow_strings: bool) -> Result<Vec<CredentialModel>, ChatError> {
    let entries = raw
        .as_array()
        .ok_or_else(|| routing_error("invalid model set"))?;
    let mut models = Vec::with_capacity(entries.len());
    let mut names = HashSet::new();
    let mut aliases = HashSet::new();
    for entry in entries {
        if allow_strings && let Some(name) = entry.as_str() {
            let name = name.trim();
            if !valid_model_name(name) || !names.insert(name.to_string()) {
                return Err(routing_error("invalid model set"));
            }
            models.push(CredentialModel {
                name: name.to_string(),
                alias: None,
            });
            continue;
        }
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| valid_model_name(name))
            .ok_or_else(|| routing_error("invalid model set"))?;
        if !names.insert(name.to_string()) {
            return Err(routing_error("invalid model set"));
        }
        let alias = match entry.get("alias") {
            None | Some(Value::Null) => None,
            Some(Value::String(alias)) => {
                let alias = alias.trim();
                if alias.is_empty() {
                    None
                } else {
                    if !valid_model_name(alias) || !aliases.insert(alias.to_string()) {
                        return Err(routing_error("invalid model set"));
                    }
                    Some(alias.to_string())
                }
            }
            Some(_) => return Err(routing_error("invalid model set")),
        };
        models.push(CredentialModel {
            name: name.to_string(),
            alias,
        });
    }
    Ok(models)
}

/// OneBridge keeps `:` in model ids (PRD decision 14) but still rejects whitespace and
/// control characters so a model id can never inject a header or a log line.
fn valid_model_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn invalid_key() -> ChatError {
    ChatError::new(Kind::Auth, "CommandCode API key must start with user_")
        .with_code("invalid_credentials")
}

fn priority_error() -> ChatError {
    routing_error("CommandCode priority override must be an integer from 1 to 10")
}

fn routing_error(message: &str) -> ChatError {
    ChatError::new(Kind::BadRequest, message)
        .with_code("invalid_routing")
        .with_status(400)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn parse(raw: &str) -> Result<Credential, ChatError> {
        Credential::parse(raw.as_bytes(), None, 0, None)
    }

    #[test]
    fn plan_presets_match_the_old_bridge() {
        for (plan, want) in [
            ("go", 7),
            ("GOAT", 6),
            ("pro", 5),
            ("team", 4),
            ("max-10x", 3),
            ("max-20x", 2),
            ("provider", 1),
            ("unspecified", 0),
        ] {
            assert_eq!(plan_priority(plan), Some(want), "plan {plan}");
        }
        assert_eq!(plan_priority("ultra"), None);
    }

    #[test]
    fn bare_key_is_accepted_and_plan_falls_back_to_the_account() {
        let credential = Credential::parse(b"user_bare", Some("go"), 0, None).expect("bare key");
        assert_eq!(credential.plan, "go");
        assert_eq!(credential.priority, 7);
        assert!(credential.models.is_empty());
    }

    #[test]
    fn every_documented_key_field_is_read() {
        for field in [
            "api_key",
            "apiKey",
            "COMMAND_CODE_API_KEY",
            "COMMANDCODE_API_KEY",
        ] {
            let raw = format!(r#"{{"{field}":"user_abc"}}"#);
            assert_eq!(parse(&raw).expect(field).priority, 0, "{field}");
        }
    }

    #[test]
    fn key_must_look_like_a_command_code_key() {
        for raw in [
            r#"{"api_key":"sk-other"}"#,
            r#"{"api_key":"user_"}"#,
            r#"{"api_key":""}"#,
            "{}",
            "user_",
            "",
        ] {
            let error = parse(raw).expect_err(raw);
            assert_eq!(error.kind, Kind::Auth, "{raw}");
            assert_eq!(error.code.as_deref(), Some("invalid_credentials"));
        }
    }

    #[test]
    fn unrelated_credential_type_is_rejected_without_leaking_the_key() {
        let error =
            parse(r#"{"type":"other-bridge","api_key":"user_secret"}"#).expect_err("wrong type");
        assert_eq!(error.kind, Kind::BadRequest);
        assert!(!error.to_string().contains("user_secret"));
    }

    #[test]
    fn override_beats_plan_and_legacy_priority_only_without_plan() {
        let override_credential =
            parse(r#"{"api_key":"user_a","plan":"go","priority_override":10}"#).expect("override");
        assert_eq!(override_credential.priority, 10);
        assert_eq!(override_credential.plan, "go");

        let stale = parse(r#"{"api_key":"user_a","plan":"go","priority":2}"#).expect("stale");
        assert_eq!(stale.priority, 7);

        let legacy = parse(r#"{"api_key":"user_a","priority":4}"#).expect("legacy");
        assert_eq!(legacy.priority, 4);
        assert_eq!(legacy.priority_override, Some(4));

        let legacy_zero = parse(r#"{"api_key":"user_a","priority":0}"#).expect("legacy zero");
        assert_eq!(legacy_zero.priority, 0);
    }

    #[test]
    fn invalid_plan_or_priority_is_a_routing_error() {
        for raw in [
            r#"{"api_key":"user_a","plan":"ultra"}"#,
            r#"{"api_key":"user_a","plan":4}"#,
            r#"{"api_key":"user_a","priority_override":0}"#,
            r#"{"api_key":"user_a","priority_override":11}"#,
            r#"{"api_key":"user_a","priority_override":1.5}"#,
            r#"{"api_key":"user_a","priority_override":"4"}"#,
        ] {
            let error = parse(raw).expect_err(raw);
            assert_eq!(error.kind, Kind::BadRequest, "{raw}");
            assert_eq!(error.code.as_deref(), Some("invalid_routing"), "{raw}");
        }
    }

    #[test]
    fn model_set_validation_and_alias_resolution() {
        let credential = parse(
            r#"{"api_key":"user_a","models":[
                {"name":"deepseek/deepseek-v4-pro","alias":"cc-pro"},
                {"name":"thinkingmachines/inkling-2-small:free"}
            ]}"#,
        )
        .expect("models");
        assert_eq!(
            credential.resolve_model("cc-pro").as_deref(),
            Some("deepseek/deepseek-v4-pro")
        );
        assert_eq!(
            credential
                .resolve_model("thinkingmachines/inkling-2-small:free")
                .as_deref(),
            Some("thinkingmachines/inkling-2-small:free")
        );
        assert_eq!(credential.resolve_model("gpt-5.5"), None);
        assert_eq!(credential.resolve_model(""), None);

        for bad in [
            r#"{"models":[{"alias":"cc-pro"}]}"#,
            r#"{"models":[{"name":"a"},{"name":"a"}]}"#,
            r#"{"models":[{"name":"a","alias":"x"},{"name":"b","alias":"x"}]}"#,
            r#"{"models":[{"name":"bad name"}]}"#,
            r#"{"models":"nope"}"#,
        ] {
            let raw = bad.replace('}', r#","api_key":"user_a"}"#);
            let error = parse(&raw).expect_err(bad);
            assert_eq!(error.code.as_deref(), Some("invalid_routing"), "{bad}");
        }
    }

    #[test]
    fn models_fall_back_to_account_meta() {
        let meta = serde_json::json!({"models": [{"name": "a-model", "alias": "shown"}]});
        let credential = Credential::parse(b"user_key", None, 0, Some(&meta)).expect("meta models");
        assert_eq!(credential.models.len(), 1);
        assert_eq!(
            credential.resolve_model("shown").as_deref(),
            Some("a-model")
        );
    }

    #[test]
    fn empty_alias_and_null_legacy_priority_match_old_bridge() {
        let credential = parse(
            r#"{"api_key":"user_a","priority":null,"models":[
                {"name":"deepseek/deepseek-v4-pro","alias":""},
                {"name":"thinkingmachines/inkling-2-small:free","alias":"   "}
            ]}"#,
        )
        .expect("empty alias and null priority");
        assert_eq!(credential.priority, 0);
        assert_eq!(credential.models.len(), 2);
        assert_eq!(credential.models[0].alias, None);
        assert_eq!(credential.models[1].alias, None);
    }

    #[test]
    fn meta_string_models_from_dashboard_patch_work_and_override_secret_models() {
        // PATCH /api/admin/accounts/:id writes account.meta["models"] as Vec<String>.
        let meta = serde_json::json!({"models": ["deepseek/deepseek-v4-pro", "thinkingmachines/inkling-2-small:free"]});
        let bare =
            Credential::parse(b"user_key", Some("go"), 0, Some(&meta)).expect("meta strings");
        assert_eq!(bare.models.len(), 2);
        assert_eq!(
            bare.resolve_model("deepseek/deepseek-v4-pro").as_deref(),
            Some("deepseek/deepseek-v4-pro")
        );

        // Patching models on an imported CPA JSON account must take effect over secret.models.
        let secret = br#"{"api_key":"user_key","models":[{"name":"old-model","alias":"old"}]}"#;
        let patched = Credential::parse(secret, None, 0, Some(&meta)).expect("patched models");
        assert_eq!(patched.resolve_model("old-model"), None);
        assert_eq!(patched.resolve_model("old"), None);
        assert_eq!(
            patched.resolve_model("deepseek/deepseek-v4-pro").as_deref(),
            Some("deepseek/deepseek-v4-pro")
        );
    }

    #[test]
    fn account_priority_override_beats_plan_preset() {
        let credential = Credential::parse(b"user_bare", Some("go"), 9, None).expect("override");
        assert_eq!(credential.plan, "go");
        assert_eq!(credential.priority, 9);
    }
}
