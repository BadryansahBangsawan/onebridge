//! gsb (gemini-stealth-bridge) state: `accounts/*.json`, `web-credentials.json`, and the
//! optional Chrome cookie database.
//!
//! The credential document is stored as the account secret unchanged: the Gemini provider
//! parses the same JSON (cookies plus the cached `at`/`bl`/`fSid` bootstrap tokens), so an
//! import loses nothing that rotation needs.

use std::path::{Path, PathBuf};

use ob_core::Secret;
use ob_store::NewAccount;
use serde::Deserialize;
use serde_json::json;

use super::util::{self, Options, Source};
use super::{Planned, PlannedAccount};

const PROVIDER: &str = "gemini";

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Credential {
    name: Option<String>,
    email: Option<String>,
    cookies: Option<String>,
    auth_user: Option<u64>,
    captured_at: Option<String>,
    rotated_at: Option<String>,
    account_group: Option<String>,
    proxy_url: Option<String>,
    quarantined: Option<bool>,
    quarantine_reason: Option<String>,
    disabled: Option<bool>,
    surfaces: Option<serde_json::Value>,
}

struct Candidate {
    name: String,
    path: PathBuf,
    bytes: Vec<u8>,
    record: Credential,
    /// A named account file beats `web-credentials.json` when both carry the same email at
    /// the same freshness (gsb's `dedupeAccounts`).
    named: bool,
}

/// The directory the dashboard's import page names for this source.
pub fn survey_path(options: &Options) -> PathBuf {
    options.state_dir(Source::Gsb, "BRIDGE_HOME", ".gemini-stealth-bridge")
}

pub fn plan(options: &Options) -> Vec<Planned> {
    let root = options.state_dir(Source::Gsb, "BRIDGE_HOME", ".gemini-stealth-bridge");
    let accounts_dir = root.join("accounts");
    let web_file = options
        .env("WEB_CRED_FILE")
        .map(|value| util::expand_tilde(value, &options.home))
        .unwrap_or_else(|| root.join("web-credentials.json"));

    let mut files: Vec<(String, PathBuf, bool)> = util::json_files(&accounts_dir)
        .into_iter()
        .map(|path| (util::file_stem(&path), path, true))
        .collect();
    if web_file.is_file() {
        files.push(("default".to_string(), web_file, false));
    }

    if files.is_empty() {
        let chrome = options
            .env("BRIDGE_COOKIE_DB")
            .map(|value| util::expand_tilde(value, &options.home));
        let reason = match chrome {
            Some(path) => format!(
                "only a Chrome cookie database at {}; open it with the dashboard's Login with Google instead",
                path.display()
            ),
            None => format!("no gemini-stealth-bridge accounts at {}", root.display()),
        };
        return vec![Planned::Skip {
            source: Source::Gsb,
            name: "-".into(),
            reason,
        }];
    }

    let mut candidates: Vec<Candidate> = Vec::new();
    let mut skipped: Vec<Planned> = Vec::new();
    for (name, path, named) in files {
        match load(&path, name.clone(), named) {
            Ok(candidate) => candidates.push(candidate),
            Err(reason) => skipped.push(Planned::Skip {
                source: Source::Gsb,
                name,
                reason,
            }),
        }
    }

    let mut planned = dedupe(candidates);
    planned.extend(skipped);
    planned
}

fn load(path: &Path, name: String, named: bool) -> Result<Candidate, String> {
    let bytes = util::read_file(path)?;
    let record: Credential = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} is not a credential document: {error}", path.display()))?;
    if record.cookies.as_deref().is_none_or(str::is_empty) {
        return Err(format!("{} has no cookies", path.display()));
    }
    Ok(Candidate {
        name,
        path: path.to_path_buf(),
        bytes,
        record,
        named,
    })
}

fn dedupe(mut candidates: Vec<Candidate>) -> Vec<Planned> {
    candidates.sort_by(|a, b| a.name.cmp(&b.name));
    let mut kept: Vec<Candidate> = Vec::new();
    let mut skipped: Vec<Planned> = Vec::new();
    for candidate in candidates {
        let email = candidate
            .record
            .email
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_lowercase);
        let Some(email) = email else {
            kept.push(candidate);
            continue;
        };
        let Some(position) = kept.iter().position(|other| {
            other
                .record
                .email
                .as_deref()
                .map(|value| value.trim().to_ascii_lowercase())
                == Some(email.clone())
        }) else {
            kept.push(candidate);
            continue;
        };
        let previous = &kept[position];
        let fresher = freshness(&candidate.record) > freshness(&previous.record);
        let tie_prefers_named = freshness(&candidate.record) == freshness(&previous.record)
            && candidate.named
            && !previous.named;
        if fresher || tie_prefers_named {
            let replaced = std::mem::replace(&mut kept[position], candidate);
            skipped.push(Planned::Skip {
                source: Source::Gsb,
                name: replaced.name,
                reason: format!("older copy of {}", kept[position].name),
            });
        } else {
            skipped.push(Planned::Skip {
                source: Source::Gsb,
                name: candidate.name,
                reason: format!("duplicate email of {}", previous.name),
            });
        }
    }
    kept.into_iter().map(account).chain(skipped).collect()
}

fn freshness(record: &Credential) -> &str {
    record
        .rotated_at
        .as_deref()
        .filter(|value| !value.is_empty())
        .or(record.captured_at.as_deref())
        .unwrap_or("")
}

fn account(candidate: Candidate) -> Planned {
    let record = candidate.record;
    let email = record
        .email
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let label = record
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let mut meta = json!({
        "source": "gsb",
        "imported_from": candidate.path.display().to_string(),
    });
    if let Some(email) = &email {
        let object = meta.as_object_mut();
        if let Some(object) = object {
            object.insert("identity".into(), json!(email.to_ascii_lowercase()));
            object.insert("email".into(), json!(email));
        }
    }
    if let Some(auth_user) = record.auth_user.filter(|value| *value > 0)
        && let Some(object) = meta.as_object_mut()
    {
        object.insert("auth_user".into(), json!(auth_user));
    }
    for (key, value) in [
        ("captured_at", record.captured_at),
        ("rotated_at", record.rotated_at),
    ] {
        if let Some(value) = value.filter(|value| !value.is_empty())
            && let Some(object) = meta.as_object_mut()
        {
            object.insert(key.into(), json!(value));
        }
    }
    if let Some(surfaces) = record.surfaces.clone()
        && let Some(object) = meta.as_object_mut()
    {
        object.insert("surfaces".into(), surfaces);
    }

    Planned::Account(Box::new(PlannedAccount {
        source: Source::Gsb,
        new: NewAccount {
            provider: PROVIDER.into(),
            name: candidate.name,
            identity: email.map(|value| value.to_ascii_lowercase()),
            label,
            group: record.account_group.filter(|value| !value.is_empty()),
            plan: None,
            proxy_url: record.proxy_url.filter(|value| !value.is_empty()),
            secret: Secret::new(candidate.bytes),
            meta,
        },
        disabled: record.disabled.unwrap_or(false),
        priority: None,
        quarantine: record.quarantined.unwrap_or(false).then(|| {
            record
                .quarantine_reason
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "quarantined by gemini-stealth-bridge".into())
        }),
    }))
}
