//! agy (agy-profiler) state: `~/.agy-profiler/profiles.json`.
//!
//! Refresh tokens stay in the OS keyring (service `agy-profiler`); the import only creates
//! secret-less `accounts` rows, linked to the CLI profile by its fingerprint (PRD §8, §5.7).
//! `models.json` is the agy catalog and is re-read by `ob-agy`; it is not account state.

use std::collections::BTreeSet;
use std::path::PathBuf;

use ob_core::Secret;
use ob_store::NewAccount;
use serde::Deserialize;
use serde_json::json;

use super::util::{self, Options, Source};
use super::{Planned, PlannedAccount};

const PROVIDER: &str = "agy";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    profiles: Vec<Profile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    email: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    disabled: Option<bool>,
    fingerprint: String,
    #[serde(default)]
    added_at: Option<String>,
    #[serde(default)]
    last_used: Option<String>,
}

/// The directory the dashboard's import page names for this source.
pub fn survey_path(options: &Options) -> PathBuf {
    options
        .state_dir(Source::Agy, "AGYP_HOME", ".agy-profiler")
        .join("profiles.json")
}

pub fn plan(options: &Options) -> Vec<Planned> {
    let root = options.state_dir(Source::Agy, "AGYP_HOME", ".agy-profiler");
    let path = root.join("profiles.json");
    if !path.is_file() {
        return vec![Planned::Skip {
            source: Source::Agy,
            name: "-".into(),
            reason: format!("no agy profiles at {}", path.display()),
        }];
    }
    let index: Index = match util::read_file(&path).and_then(|bytes| {
        serde_json::from_slice(&bytes)
            .map_err(|error| format!("{} is not readable: {error}", path.display()))
    }) {
        Ok(index) => index,
        Err(reason) => {
            return vec![Planned::Skip {
                source: Source::Agy,
                name: "-".into(),
                reason,
            }];
        }
    };

    let mut planned = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for profile in index.profiles {
        let email = profile.email.trim().to_string();
        let fingerprint = profile.fingerprint.trim().to_string();
        if email.is_empty() || fingerprint.is_empty() {
            planned.push(Planned::Skip {
                source: Source::Agy,
                name: email,
                reason: "profile has no email or fingerprint".into(),
            });
            continue;
        }
        let identity = email.to_ascii_lowercase();
        if !seen.insert(identity.clone()) {
            planned.push(Planned::Skip {
                source: Source::Agy,
                name: email,
                reason: "duplicate profile email".into(),
            });
            continue;
        }
        let active = index
            .active
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case(&email));
        let mut meta = json!({
            "source": "agy",
            "imported_from": path.display().to_string(),
            "identity": identity,
            "email": email,
            "fingerprint": fingerprint,
            "linked_to_agy": true,
            "agy_profile": true,
            "active": active,
        });
        if let Some(object) = meta.as_object_mut() {
            for (key, value) in [
                ("agy_added_at", profile.added_at),
                ("agy_last_used", profile.last_used),
            ] {
                if let Some(value) = value.filter(|value| !value.is_empty()) {
                    object.insert(key.into(), json!(value));
                }
            }
        }
        let label = profile
            .label
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        planned.push(Planned::Account(Box::new(PlannedAccount {
            source: Source::Agy,
            new: NewAccount {
                provider: PROVIDER.into(),
                name: email,
                identity: Some(identity),
                label,
                group: None,
                plan: None,
                proxy_url: None,
                // The refresh token is not imported: it stays in the keyring, and the
                // provider never uses a linked profile.
                secret: Secret::new(Vec::new()),
                meta,
            },
            disabled: profile.disabled.unwrap_or(false),
            priority: None,
            quarantine: None,
        })));
    }

    if planned.is_empty() {
        planned.push(Planned::Skip {
            source: Source::Agy,
            name: "-".into(),
            reason: format!("{} has no profiles", path.display()),
        });
    }
    planned
}
