//! freecode-bridge state: `credentials.json` (the DPoP credential document the provider
//! parses verbatim) and `installation.json` (the stable `h1_…` installation id, kept in the
//! account's meta so the freecode identity headers survive the migration).

use std::path::PathBuf;

use ob_core::Secret;
use ob_store::NewAccount;
use serde::Deserialize;
use serde_json::json;

use super::util::{self, Options, Source};
use super::{Planned, PlannedAccount};

const PROVIDER: &str = "freecode";

/// The file the dashboard's import page names for this source.
pub fn survey_path(options: &Options) -> PathBuf {
    options
        .explicit_file(Source::Freecode)
        .unwrap_or_else(|| {
            options
                .state_dir(Source::Freecode, "FREECODE_BRIDGE_HOME", ".freecode-bridge")
                .join("credentials.json")
        })
}

pub fn plan(options: &Options) -> Vec<Planned> {
    let root = options.state_dir(Source::Freecode, "FREECODE_BRIDGE_HOME", ".freecode-bridge");
    let credentials = options
        .explicit_file(Source::Freecode)
        .unwrap_or_else(|| root.join("credentials.json"));
    if !credentials.is_file() {
        return vec![Planned::Skip {
            source: Source::Freecode,
            name: "-".into(),
            reason: format!("no freecode credentials at {}", credentials.display()),
        }];
    }

    let bytes = match util::read_file(&credentials) {
        Ok(bytes) => bytes,
        Err(reason) => {
            return vec![Planned::Skip {
                source: Source::Freecode,
                name: "default".into(),
                reason,
            }];
        }
    };
    let document: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => {
            return vec![Planned::Skip {
                source: Source::Freecode,
                name: "default".into(),
                reason: format!("{} is not JSON: {error}", credentials.display()),
            }];
        }
    };
    let text = |key: &str| {
        document
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    // Same requirement as the old loader: a refresh token and the DPoP private key.
    if text("refreshToken").is_none() || text("dpopPrivJWK").is_none() {
        return vec![Planned::Skip {
            source: Source::Freecode,
            name: "default".into(),
            reason: format!(
                "{} has no refreshToken/dpopPrivJWK; log in again with the old bridge first",
                credentials.display()
            ),
        }];
    }

    let installation = credentials
        .parent()
        .map(|dir| dir.join("installation.json"))
        .and_then(|path| read_installation(&path));
    let mut meta = json!({
        "source": "freecode",
        "imported_from": credentials.display().to_string(),
    });
    if let (Some(installation), Some(object)) = (installation, meta.as_object_mut()) {
        object.insert("installation".into(), json!(installation));
    }

    vec![Planned::Account(Box::new(PlannedAccount {
        source: Source::Freecode,
        new: NewAccount {
            provider: PROVIDER.into(),
            name: "default".into(),
            identity: None,
            label: None,
            group: None,
            plan: None,
            proxy_url: None,
            secret: Secret::new(bytes),
            meta,
        },
        disabled: false,
        priority: None,
        quarantine: None,
    }))]
}

fn read_installation(path: &std::path::Path) -> Option<String> {
    #[derive(Deserialize)]
    struct Installation {
        id: String,
    }
    let bytes = util::read_file(path).ok()?;
    let parsed: Installation = serde_json::from_slice(&bytes).ok()?;
    let id = parsed.id.trim();
    // `h1_` plus 64 lowercase hex, exactly what the old identity code accepted.
    if id.len() == 67
        && id.starts_with("h1_")
        && id[3..]
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        Some(id.to_string())
    } else {
        None
    }
}
