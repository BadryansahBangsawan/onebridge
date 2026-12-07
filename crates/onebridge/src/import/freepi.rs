//! FreePi state: the CLI credential file (`~/.free-pi/agent/credentials.json`), the
//! `FREEPI_TOKEN` environment variable, and the per-instance `config.env` files the old
//! daemons kept. Each config becomes its own account, but two configs that carry the same
//! `user_id` collapse into one (PRD §9 step 1, §5.11).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use ob_core::Secret;
use ob_store::NewAccount;
use serde_json::json;

use super::util::{self, Claims, Options, Source};
use super::{Planned, PlannedAccount};

const PROVIDER: &str = "freepi";

struct Token {
    name: String,
    origin: String,
    token: String,
    issuer: Option<String>,
}

pub fn plan(options: &Options) -> Vec<Planned> {
    let credentials = credentials_path(options);
    let state = state_dir(options);
    let mut tokens: Vec<Token> = Vec::new();
    let mut skipped: Vec<Planned> = Vec::new();

    if let Some(token) = options.env("FREEPI_TOKEN") {
        tokens.push(Token {
            name: "env".into(),
            origin: "FREEPI_TOKEN".into(),
            token: token.to_string(),
            issuer: None,
        });
    }

    if credentials.is_file() {
        match read_credentials(&credentials) {
            Ok(Some(token)) => tokens.push(Token {
                name: "default".into(),
                origin: credentials.display().to_string(),
                token,
                issuer: None,
            }),
            Ok(None) => skipped.push(Planned::Skip {
                source: Source::Freepi,
                name: "default".into(),
                reason: format!("{} has no token", credentials.display()),
            }),
            Err(reason) => skipped.push(Planned::Skip {
                source: Source::Freepi,
                name: "default".into(),
                reason,
            }),
        }
    }

    for path in config_files(&state) {
        let name = util::file_stem(&path);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                skipped.push(Planned::Skip {
                    source: Source::Freepi,
                    name,
                    reason: format!("{}: {error}", path.display()),
                });
                continue;
            }
        };
        let values = util::parse_env_file(&text);
        match values.get("FREEPI_TOKEN").map(|v| v.trim()) {
            Some(token) if !token.is_empty() => {
                tokens.push(Token {
                    name: util::file_stem(&path),
                    origin: path.display().to_string(),
                    token: token.to_string(),
                    issuer: None,
                });
            }
            _ => skipped.push(Planned::Skip {
                source: Source::Freepi,
                name,
                reason: format!("{} has no FREEPI_TOKEN", path.display()),
            }),
        }
    }

    if tokens.is_empty() && skipped.is_empty() {
        return vec![Planned::Skip {
            source: Source::Freepi,
            name: "-".into(),
            reason: format!(
                "no FreePi token in FREEPI_TOKEN, {}, or config.env under {}",
                credentials.display(),
                state.display()
            ),
        }];
    }

    let mut seen: Vec<(String, String)> = Vec::new();
    let mut planned: Vec<Planned> = Vec::new();
    for token in tokens {
        let claims = util::jwt_claims(&token.token);
        let identity = identity(&claims, &token.token);
        if let Some((name, _)) = seen.iter().find(|(_, id)| *id == identity) {
            planned.push(Planned::Skip {
                source: Source::Freepi,
                name: token.name.clone(),
                reason: format!("same user_id as {name}"),
            });
            continue;
        }
        seen.push((token.name.clone(), identity.clone()));
        planned.push(Planned::Account(Box::new(account(token, claims, identity))));
    }
    planned.extend(skipped);
    planned
}

/// The file the dashboard's import page names for this source.
pub fn survey_path(options: &Options) -> PathBuf {
    credentials_path(options)
}

fn credentials_path(options: &Options) -> PathBuf {
    if let Some(path) = options.explicit_file(Source::Freepi) {
        return path;
    }
    if let Some(value) = options.env("FREEPI_CREDENTIALS") {
        return util::expand_tilde(value, &options.home);
    }
    if let Some(base) = &options.path
        && options.only.is_none()
    {
        let dotted = base.join(".free-pi/agent/credentials.json");
        if dotted.exists() {
            return dotted;
        }
        return base.join("free-pi/agent/credentials.json");
    }
    options.home.join(".free-pi/agent/credentials.json")
}

fn state_dir(options: &Options) -> PathBuf {
    if let Some(value) = options.env("FREEPI_BRIDGE_DIR") {
        return util::expand_tilde(value, &options.home);
    }
    if let (Some(Source::Freepi), Some(path)) = (options.only, &options.path) {
        return path.clone();
    }
    if let Some(base) = &options.path {
        let dotted = base.join(".freepi-bridge");
        if dotted.is_dir() {
            return dotted;
        }
        let bare = base.join("freepi-bridge");
        if bare.is_dir() {
            return bare;
        }
        return dotted;
    }
    options.home.join(".freepi-bridge")
}

/// `config.env` and `config2.env` first, then any other `config*.env`; a stable order keeps
/// two runs identical.
fn config_files(state: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(state) else {
        return Vec::new();
    };
    let mut names: BTreeSet<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .is_some_and(|name| name.starts_with("config") && name.ends_with(".env"))
        })
        .collect();
    names.extend(
        ["config.env", "config2.env"]
            .iter()
            .map(|name| state.join(name))
            .filter(|path| path.is_file()),
    );
    names.into_iter().collect()
}

fn read_credentials(path: &Path) -> Result<Option<String>, String> {
    let bytes = util::read_file(path)?;
    let document: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} is not JSON: {error}", path.display()))?;
    Ok(document
        .get("token")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string))
}

fn identity(claims: &Claims, token: &str) -> String {
    claims
        .user_id
        .clone()
        .or_else(|| claims.sub.clone())
        .unwrap_or_else(|| format!("token:{}", util::fingerprint12(token)))
}

fn account(token: Token, claims: Claims, identity: String) -> PlannedAccount {
    let user_id = claims.user_id.clone().or_else(|| claims.sub.clone());
    let issuer = token.issuer.clone().or_else(|| claims.issuer.clone());
    let mut meta = json!({
        "source": "freepi",
        "imported_from": token.origin,
        "identity": identity,
    });
    if let Some(object) = meta.as_object_mut() {
        if let Some(user_id) = user_id {
            object.insert("user_id".into(), json!(user_id));
        }
        if let Some(issuer) = issuer {
            object.insert("issuer".into(), json!(issuer));
        }
        if let Some(expires) = claims.expires_at_ms {
            object.insert("token_expires_at".into(), json!(expires));
        }
    }
    PlannedAccount {
        source: Source::Freepi,
        new: NewAccount {
            provider: PROVIDER.into(),
            name: token.name,
            identity: Some(identity),
            label: None,
            group: None,
            plan: None,
            proxy_url: None,
            secret: Secret::new(token.token.into_bytes()),
            meta,
        },
        disabled: false,
        priority: None,
        quarantine: None,
    }
}
