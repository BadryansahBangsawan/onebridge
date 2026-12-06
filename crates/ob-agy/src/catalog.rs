//! Model catalog tracking: remembers the last `agy models` lineup per account so
//! additions, removals and renames become visible instead of silent.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::clock;

/// Bumped when the catalog source changes, so stale baselines are dropped.
const CATALOG_VERSION: u32 = 2;

pub type Catalog = BTreeMap<String, String>;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    #[serde(default)]
    pub seen_at: String,
    #[serde(default)]
    pub models: Catalog,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CatalogFile {
    version: u32,
    accounts: BTreeMap<String, CatalogEntry>,
}

impl Default for CatalogFile {
    fn default() -> Self {
        Self {
            version: CATALOG_VERSION,
            accounts: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedModel {
    pub model_id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedModel {
    pub model_id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamedModel {
    pub model_id: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogDiff {
    pub added: Vec<AddedModel>,
    pub removed: Vec<RemovedModel>,
    pub renamed: Vec<RenamedModel>,
}

pub fn catalog_path(vault_dir: &Path) -> std::path::PathBuf {
    vault_dir.join("models.json")
}

/// `agy models` prints one `<modelId>\t<display name>` per line; anything else is chatter.
pub fn parse_agy_models(output: &str) -> Catalog {
    let mut catalog = Catalog::new();
    for raw in output.lines() {
        let line = raw.rsplit('\r').next().unwrap_or("").trim();
        let Some((model_id, label)) = line.split_once('\t') else {
            continue;
        };
        let label = label.trim();
        let valid_id = model_id
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
            && model_id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '@' | '-'));
        if valid_id && !label.is_empty() {
            catalog.insert(model_id.to_string(), label.to_string());
        }
    }
    catalog
}

fn load_file(vault_dir: &Path) -> CatalogFile {
    let Ok(text) = std::fs::read_to_string(catalog_path(vault_dir)) else {
        return CatalogFile::default();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return CatalogFile::default();
    };
    if value.get("version").and_then(serde_json::Value::as_u64) != Some(u64::from(CATALOG_VERSION))
    {
        return CatalogFile::default();
    }
    let Some(accounts) = value.get("accounts").and_then(serde_json::Value::as_object) else {
        return CatalogFile::default();
    };
    let mut parsed = BTreeMap::new();
    for (email, entry) in accounts {
        let Some(models) = entry.get("models").and_then(serde_json::Value::as_object) else {
            continue;
        };
        let models: Catalog = models
            .iter()
            .filter_map(|(id, label)| Some((id.clone(), label.as_str()?.to_string())))
            .collect();
        parsed.insert(
            email.clone(),
            CatalogEntry {
                seen_at: entry
                    .get("seenAt")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                models,
            },
        );
    }
    CatalogFile {
        version: CATALOG_VERSION,
        accounts: parsed,
    }
}

fn save_file(vault_dir: &Path, file: &CatalogFile) {
    crate::vault::create_private_dir_public(vault_dir);
    let Ok(data) = serde_json::to_string_pretty(file) else {
        return;
    };
    let _ = write_private(&catalog_path(vault_dir), format!("{data}\n").as_bytes());
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)
}

pub fn load_catalog(vault_dir: &Path, email: &str) -> Option<Catalog> {
    load_file(vault_dir)
        .accounts
        .get(email)
        .map(|entry| entry.models.clone())
}

pub fn save_catalog(vault_dir: &Path, email: &str, catalog: &Catalog) {
    let mut file = load_file(vault_dir);
    file.accounts.insert(
        email.to_string(),
        CatalogEntry {
            seen_at: clock::iso_from_ms(clock::now_ms()),
            models: catalog.clone(),
        },
    );
    save_file(vault_dir, &file);
}

pub fn remove_catalog(vault_dir: &Path, email: &str) {
    let mut file = load_file(vault_dir);
    if file.accounts.remove(email).is_some() {
        save_file(vault_dir, &file);
    }
}

/// A model id that survives with a new display name is a rename; ids appearing or
/// vanishing are additions and removals. Model ids are the stable identity.
pub fn diff_catalog(before: &Catalog, after: &Catalog) -> CatalogDiff {
    let mut diff = CatalogDiff::default();
    for (model_id, label) in after {
        match before.get(model_id) {
            None => diff.added.push(AddedModel {
                model_id: model_id.clone(),
                label: label.clone(),
            }),
            Some(previous) if previous != label => diff.renamed.push(RenamedModel {
                model_id: model_id.clone(),
                from: previous.clone(),
                to: label.clone(),
            }),
            Some(_) => {}
        }
    }
    for (model_id, label) in before {
        if !after.contains_key(model_id) {
            diff.removed.push(RemovedModel {
                model_id: model_id.clone(),
                label: label.clone(),
            });
        }
    }
    diff
}

pub fn is_empty_diff(diff: &CatalogDiff) -> bool {
    diff.added.is_empty() && diff.removed.is_empty() && diff.renamed.is_empty()
}

pub fn describe_diff(diff: &CatalogDiff) -> Vec<String> {
    let mut lines = Vec::new();
    for model in &diff.added {
        lines.push(format!("+ new    {} ({})", model.label, model.model_id));
    }
    for model in &diff.renamed {
        lines.push(format!(
            "~ renamed {} -> {} ({})",
            model.from, model.to, model.model_id
        ));
    }
    for model in &diff.removed {
        lines.push(format!("- gone   {} ({})", model.label, model.model_id));
    }
    lines
}

/// Record the current catalog and report what moved since last time.
pub fn track_catalog(vault_dir: &Path, email: &str, current: &Catalog) -> Option<CatalogDiff> {
    let previous = load_catalog(vault_dir, email);
    save_catalog(vault_dir, email, current);
    let previous = previous?;
    let diff = diff_catalog(&previous, current);
    if is_empty_diff(&diff) {
        None
    } else {
        Some(diff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agy_models_and_ignores_chatter() {
        let output = "Fetching available models...\r\n\
            gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\r\n\
            gemini-3.8-flash-low\tGemini 3.8 Flash (Low)\n\
            claude-opus-4-6-thinking\tClaude Opus 4.6 (Thinking)\n\n";
        let catalog = parse_agy_models(output);
        assert_eq!(catalog.len(), 3);
        assert_eq!(
            catalog.get("gemini-4-hydrogen-high").map(String::as_str),
            Some("Gemini 4 Hydrogen (High)")
        );
        assert_eq!(
            catalog.get("gemini-3.8-flash-low").map(String::as_str),
            Some("Gemini 3.8 Flash (Low)")
        );
        assert_eq!(
            catalog.get("claude-opus-4-6-thinking").map(String::as_str),
            Some("Claude Opus 4.6 (Thinking)")
        );
    }

    #[test]
    fn signed_out_output_yields_nothing() {
        let output = "Fetching available models...\nError: Please sign in to view available models. Launch the CLI without arguments to sign in.\n";
        assert!(parse_agy_models(output).is_empty());
    }

    #[test]
    fn separates_additions_removals_and_renames() {
        let before: Catalog = [
            ("keep".to_string(), "Same".to_string()),
            ("gone".to_string(), "Old Model".to_string()),
            ("moved".to_string(), "Gemini 3.1 Pro".to_string()),
        ]
        .into_iter()
        .collect();
        let after: Catalog = [
            ("keep".to_string(), "Same".to_string()),
            ("moved".to_string(), "Gemini 3.5 Pro".to_string()),
            ("fresh".to_string(), "Gemini 4 Flash".to_string()),
        ]
        .into_iter()
        .collect();
        let diff = diff_catalog(&before, &after);
        assert_eq!(diff.added[0].model_id, "fresh");
        assert_eq!(diff.removed[0].model_id, "gone");
        assert_eq!(diff.renamed[0].from, "Gemini 3.1 Pro");
        assert_eq!(diff.renamed[0].to, "Gemini 3.5 Pro");
        assert!(!is_empty_diff(&diff));
        assert_eq!(describe_diff(&diff).len(), 3);
        assert!(is_empty_diff(&diff_catalog(&before, &before)));
    }
}
