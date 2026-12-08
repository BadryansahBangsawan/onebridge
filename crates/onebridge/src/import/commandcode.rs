//! Command Code state: the CLI's `~/.commandcode/auth.json` and, when a CLIProxyAPI
//! installation exists, its `commandcode-bridge-*.json` auth files. The API key is stored
//! in the canonical document the `commandcode` provider parses, so plan, priority and the
//! per-account model list survive the move.

use std::path::{Path, PathBuf};

use ob_core::Secret;
use ob_store::NewAccount;
use serde_json::{Map, Value, json};

use super::util::{self, Options, Source};
use super::{Planned, PlannedAccount};

const PROVIDER: &str = "commandcode";
const KEY_FIELDS: [&str; 4] = [
    "api_key",
    "apiKey",
    "COMMANDCODE_API_KEY",
    "COMMAND_CODE_API_KEY",
];

pub fn plan(options: &Options) -> Vec<Planned> {
    let local = local_auth_path(options);
    let cpa = cpa_dir(options);
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if local.is_file() {
        files.push(("default".into(), local.clone()));
    }
    let mut cpa_names: Vec<PathBuf> = std::fs::read_dir(&cpa)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .file_name()
                            .and_then(std::ffi::OsStr::to_str)
                            .is_some_and(|name| {
                                name.starts_with("commandcode-bridge-") && name.ends_with(".json")
                            })
                })
                .collect()
        })
        .unwrap_or_default();
    cpa_names.sort();
    for path in cpa_names {
        files.push((util::file_stem(&path), path));
    }

    if files.is_empty() {
        return vec![Planned::Skip {
            source: Source::Commandcode,
            name: "-".into(),
            reason: format!(
                "no CommandCode credential at {} or {}",
                local.display(),
                cpa.display()
            ),
        }];
    }

    let mut seen: Vec<(String, String)> = Vec::new();
    let mut planned: Vec<Planned> = Vec::new();
    for (name, path) in files {
        match load(&path, &name) {
            Ok(candidate) => {
                if let Some((other, _)) = seen.iter().find(|(_, print)| *print == candidate.0) {
                    planned.push(Planned::Skip {
                        source: Source::Commandcode,
                        name,
                        reason: format!("same API key as {other}"),
                    });
                    continue;
                }
                seen.push((name, candidate.0.clone()));
                planned.push(candidate.1);
            }
            Err(reason) => planned.push(Planned::Skip {
                source: Source::Commandcode,
                name,
                reason,
            }),
        }
    }
    planned
}

/// The file the dashboard's import page names for this source.
pub fn survey_path(options: &Options) -> PathBuf {
    local_auth_path(options)
}

fn local_auth_path(options: &Options) -> PathBuf {
    if let Some(path) = options.explicit_file(Source::Commandcode) {
        return path;
    }
    if let (Some(Source::Commandcode), Some(path)) = (options.only, &options.path)
        && path.is_dir()
    {
        return path.join("auth.json");
    }
    if let Some(base) = &options.path
        && options.only.is_none()
    {
        return base.join(".commandcode/auth.json");
    }
    options.home.join(".commandcode/auth.json")
}

fn cpa_dir(options: &Options) -> PathBuf {
    if let Some(value) = options.env("CPA_AUTH_DIR") {
        return util::expand_tilde(value, &options.home);
    }
    if let (Some(Source::Commandcode), Some(path)) = (options.only, &options.path)
        && path.is_dir()
    {
        return path.join("cpa");
    }
    if let Some(base) = &options.path
        && options.only.is_none()
    {
        return base.join(".cli-proxy-api");
    }
    options.home.join(".cli-proxy-api")
}

/// Returns the fingerprint and the planned account; the fingerprint lets one API key that
/// appears in both auth.json and CPA become a single row.
fn load(path: &Path, name: &str) -> Result<(String, Planned), String> {
    let bytes = util::read_file(path)?;
    let document: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} is not JSON: {error}", path.display()))?;
    let object = document
        .as_object()
        .ok_or_else(|| format!("{} is not a credential object", path.display()))?;
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !kind.is_empty() && kind != "commandcode-bridge" {
        return Err(format!("{} belongs to another provider", path.display()));
    }
    let key = KEY_FIELDS
        .iter()
        .filter_map(|field| object.get(*field).and_then(Value::as_str))
        .map(str::trim)
        .find(|value| !value.is_empty())
        .ok_or_else(|| format!("{} has no API key", path.display()))?;
    if !key.starts_with("user_") || key.len() <= "user_".len() {
        return Err(format!("{} is not a CommandCode API key", path.display()));
    }

    let label = object
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let plan = object
        .get("plan")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase())
        .filter(|value| {
            matches!(
                value.as_str(),
                "go" | "goat" | "pro" | "team" | "max-10x" | "max-20x" | "provider" | "unspecified"
            )
        });
    let override_priority = object
        .get("priority_override")
        .and_then(Value::as_i64)
        .filter(|value| (1..=10).contains(value))
        .map(|value| value as i32)
        .or_else(|| {
            // Legacy `priority` (1-10) applies only when the file has neither `plan` nor
            // `priority_override` (`CommandCode-Bridge/auth.go:134-142`,
            // `ob-commandcode/src/credential.rs:103-116`).
            (!object.contains_key("plan"))
                .then(|| object.get("priority").and_then(Value::as_i64))
                .flatten()
                .filter(|value| (1..=10).contains(value))
                .map(|value| value as i32)
        });
    let priority = override_priority.or_else(|| plan.as_deref().and_then(plan_priority));
    let models = object
        .get("models")
        .filter(|value| value.is_array())
        .cloned();
    let print = util::fingerprint12(key);

    // A clean canonical document: the provider rejects a foreign `type`, and `auth.json`
    // variants spell the key differently.
    let mut canonical = Map::new();
    canonical.insert("type".into(), json!("commandcode-bridge"));
    canonical.insert("api_key".into(), json!(key));
    if let Some(label) = &label {
        canonical.insert("label".into(), json!(label));
    }
    if let Some(plan) = &plan {
        canonical.insert("plan".into(), json!(plan));
    }
    if let Some(priority) = override_priority {
        canonical.insert("priority_override".into(), json!(priority));
    }
    if let Some(models) = models {
        canonical.insert("models".into(), models);
    }
    let secret = serde_json::to_vec(&Value::Object(canonical))
        .map_err(|error| format!("{} could not be re-encoded: {error}", path.display()))?;

    let meta = json!({
        "source": "commandcode",
        "imported_from": path.display().to_string(),
        "identity": format!("fingerprint:{print}"),
        "fingerprint": format!("fingerprint:{print}"),
        "label": label,
    });
    let account = PlannedAccount {
        source: Source::Commandcode,
        new: NewAccount {
            provider: PROVIDER.into(),
            name: name.to_string(),
            identity: Some(format!("fingerprint:{print}")),
            label,
            group: None,
            plan,
            proxy_url: None,
            secret: Secret::new(secret),
            meta,
        },
        disabled: false,
        priority,
        quarantine: None,
    };
    Ok((print, Planned::Account(Box::new(account))))
}

fn plan_priority(plan: &str) -> Option<i32> {
    Some(match plan {
        "go" => 7,
        "goat" => 6,
        "pro" => 5,
        "team" => 4,
        "max-10x" => 3,
        "max-20x" => 2,
        "provider" => 1,
        _ => return None,
    })
}
