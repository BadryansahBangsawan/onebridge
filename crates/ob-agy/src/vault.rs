//! Profile storage: metadata in `profiles.json`, secrets in the OS keyring with a
//! 0600 file fallback under `<vault>/secrets/`.
//!
//! The index carries a fingerprint of each profile's refresh token so "which
//! profile is agy logged in as?" costs one keyring read instead of decrypting
//! every profile.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::agy::{Live, parse_blob};
use crate::clock;
use crate::error::{Error, Result};
use crate::keyring::Keyring;
use crate::suggest::{ALL_COMMAND_NAMES, command_aliases, find_best_match, format_suggestion};

pub const VAULT_SERVICE: &str = "agy-profiler";
/// Holds the outgoing credential while `agyp login` runs, so a crash cannot lose it.
pub const PENDING_ACCOUNT: &str = "_pending";
/// Holds the live credential while a read-only quota check installs another profile.
pub const SWITCH_BACKUP_ACCOUNT: &str = "_switch";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileMeta {
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    /// sha256(refresh_token) truncated; identity check without exposing the token.
    pub fingerprint: String,
    pub added_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<String>,
}

impl ProfileMeta {
    pub fn is_disabled(&self) -> bool {
        self.disabled == Some(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VaultIndex {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    #[serde(default)]
    pub profiles: Vec<ProfileMeta>,
}

fn default_version() -> u32 {
    1
}

impl Default for VaultIndex {
    fn default() -> Self {
        Self {
            version: 1,
            active: None,
            profiles: Vec::new(),
        }
    }
}

impl VaultIndex {
    pub fn find(&self, email: &str) -> Option<&ProfileMeta> {
        self.profiles.iter().find(|profile| profile.email == email)
    }
}

pub fn fingerprint(refresh_token: &str) -> String {
    let digest = Sha256::digest(refresh_token.as_bytes());
    digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Profile vault rooted at an explicit directory. Tests use a tempdir; the binary
/// uses `~/.agy-profiler` (overridable with `AGYP_HOME`).
#[derive(Clone)]
pub struct Vault<'a> {
    root: PathBuf,
    keyring: &'a dyn Keyring,
}

impl<'a> Vault<'a> {
    pub fn new(root: PathBuf, keyring: &'a dyn Keyring) -> Self {
        Self { root, keyring }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn secrets_dir(&self) -> PathBuf {
        self.root.join("secrets")
    }

    pub fn index_path(&self) -> PathBuf {
        self.root.join("profiles.json")
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.json")
    }

    pub fn load_index(&self) -> Result<VaultIndex> {
        let path = self.index_path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(VaultIndex::default());
            }
            Err(err) => return Err(Error::internal(err.to_string())),
        };
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|_| corrupt(&path))?;
        let profiles_value = value
            .get("profiles")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| corrupt(&path))?;
        let profiles = profiles_value
            .iter()
            .filter_map(|entry| {
                let object = entry.as_object()?;
                let email = object.get("email")?.as_str()?.to_string();
                let print = object.get("fingerprint")?.as_str()?.to_string();
                Some(ProfileMeta {
                    email,
                    label: object
                        .get("label")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    disabled: object.get("disabled").and_then(serde_json::Value::as_bool),
                    fingerprint: print,
                    added_at: object
                        .get("addedAt")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    last_used: object
                        .get("lastUsed")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                })
            })
            .collect();
        Ok(VaultIndex {
            version: 1,
            active: value
                .get("active")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            profiles,
        })
    }

    pub fn save_index(&self, index: &VaultIndex) -> Result<()> {
        create_private_dir(&self.root);
        let target = self.index_path();
        let data = format!(
            "{}\n",
            serde_json::to_string_pretty(index).map_err(|err| Error::internal(err.to_string()))?
        );
        let tmp = self.root.join(format!(
            "profiles.json.tmp.{}.{}",
            std::process::id(),
            clock::now_ms()
        ));
        if write_private_file(&tmp, data.as_bytes()).is_ok()
            && std::fs::rename(&tmp, &target).is_ok()
        {
            return Ok(());
        }
        write_private_file(&target, data.as_bytes())?;
        let _ = std::fs::remove_file(&tmp);
        Ok(())
    }

    pub fn get_secret(&self, email: &str) -> Option<String> {
        if let Ok(Some(value)) = self.keyring.get(VAULT_SERVICE, email) {
            return Some(normalize_secret(&value).unwrap_or(value));
        }
        let file = self.secrets_dir().join(hex_encode(email));
        std::fs::read_to_string(file)
            .ok()
            .map(|value| normalize_secret(&value).unwrap_or(value))
    }

    pub fn set_secret(&self, email: &str, raw: &str) -> Result<()> {
        let value = normalize_secret(raw)?;
        let file = self.secrets_dir().join(hex_encode(email));
        match self.keyring.set(VAULT_SERVICE, email, &value) {
            Ok(()) => {
                let _ = std::fs::remove_file(file);
                Ok(())
            }
            Err(_) => {
                // A partially working keyring can still hold the old token; getSecret
                // reads that before the file, so remove it or the fallback write is invisible.
                let _ = self.keyring.delete(VAULT_SERVICE, email);
                create_private_dir(&self.secrets_dir());
                write_private_file(&file, value.as_bytes())
            }
        }
    }

    pub fn del_secret(&self, email: &str) {
        let _ = self.keyring.delete(VAULT_SERVICE, email);
        let _ = std::fs::remove_file(self.secrets_dir().join(hex_encode(email)));
    }

    pub fn install(
        &self,
        live: &Live,
        index: &VaultIndex,
        profile: &ProfileMeta,
        now_ms: i64,
    ) -> Result<VaultIndex> {
        require_enabled(profile)?;
        let raw = self.get_secret(&profile.email).ok_or_else(|| {
            Error::user(format!(
                "no stored credential for {}; the keyring entry is missing. Run `agyp login` to re-add it.",
                profile.email
            ))
        })?;
        live.write_raw(self.keyring, &raw)?;
        if live.read_raw(self.keyring).as_deref() != Some(raw.as_str()) {
            return Err(Error::user("could not verify the installed credential"));
        }
        let blob = parse_blob(&raw)?;
        let mut updated = profile.clone();
        updated.fingerprint = fingerprint(&blob.token.refresh_token);
        updated.last_used = Some(clock::iso_from_ms(now_ms));
        let mut next = upsert(index, updated);
        next.active = Some(profile.email.clone());
        Ok(next)
    }

    pub fn validate_label(
        &self,
        label: &str,
        current_email: Option<&str>,
        index: Option<&VaultIndex>,
    ) -> Result<String> {
        let trimmed = label.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|ch| ch.is_ascii_digit()) {
            return Err(Error::user("labels cannot be numbers only"));
        }
        let valid = !trimmed.is_empty()
            && trimmed.len() <= 32
            && trimmed
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphanumeric())
            && trimmed
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
        if !valid {
            return Err(Error::user(
                "labels must be 1-32 characters: letters, digits, \".\", \"_\" or \"-\", starting with a letter or digit",
            ));
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower == "auto"
            || lower == "best"
            || ALL_COMMAND_NAMES
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&lower))
            || command_aliases().contains_key(lower.as_str())
        {
            return Err(Error::user(format!(
                "\"{trimmed}\" is a command name and cannot be used as a label"
            )));
        }
        if let Some(index) = index
            && let Some(duplicate) = index.profiles.iter().find(|profile| {
                profile.email != current_email.unwrap_or("")
                    && profile
                        .label
                        .as_deref()
                        .is_some_and(|existing| existing.eq_ignore_ascii_case(trimmed))
            })
        {
            return Err(Error::user(format!(
                "label \"{trimmed}\" is already used by {}",
                duplicate.email
            )));
        }
        Ok(trimmed.to_string())
    }

    pub fn resolve<'i>(&self, index: &'i VaultIndex, target: &str) -> Result<&'i ProfileMeta> {
        let trimmed = target.trim();
        if let Some(by_email) = index
            .profiles
            .iter()
            .find(|profile| profile.email == trimmed)
        {
            return Ok(by_email);
        }
        if !trimmed.is_empty() && trimmed.chars().all(|ch| ch.is_ascii_digit()) {
            let position = trimmed.parse::<usize>().unwrap_or(0);
            return index.profiles.get(position.wrapping_sub(1)).ok_or_else(|| {
                Error::user(format!(
                    "no profile #{trimmed} (have {})",
                    index.profiles.len()
                ))
            });
        }
        let lower = trimmed.to_ascii_lowercase();
        let matches: Vec<&ProfileMeta> = index
            .profiles
            .iter()
            .filter(|profile| {
                profile
                    .label
                    .as_deref()
                    .is_some_and(|label| label.eq_ignore_ascii_case(&lower))
                    || profile.email.to_ascii_lowercase().starts_with(&lower)
            })
            .collect();
        if matches.len() == 1 {
            return Ok(matches[0]);
        }
        if matches.len() > 1 {
            let emails: Vec<&str> = matches
                .iter()
                .map(|profile| profile.email.as_str())
                .collect();
            return Err(Error::user(format!(
                "\"{trimmed}\" matches {}; please be more specific",
                emails.join(", ")
            )));
        }
        let mut candidates: Vec<&str> = Vec::new();
        for profile in &index.profiles {
            candidates.push(&profile.email);
            if let Some(label) = &profile.label {
                candidates.push(label);
            }
        }
        let best = find_best_match(trimmed, &candidates, 3);
        let suggestion = format_suggestion(trimmed, best.as_deref());
        Err(Error::user(format!(
            "no profile matching \"{trimmed}\"{suggestion}. Run `agyp list` to view available profiles."
        )))
    }
}

fn corrupt(path: &Path) -> Error {
    Error::internal(format!(
        "{} is corrupt; delete it to start over (secrets live in the keyring, not this file)",
        path.display()
    ))
}

pub fn active_email(live: &Live, keyring: &dyn Keyring, index: &VaultIndex) -> Option<String> {
    let raw = live.read_raw(keyring)?;
    let blob = parse_blob(&raw).ok()?;
    let print = fingerprint(&blob.token.refresh_token);
    index
        .profiles
        .iter()
        .find(|profile| profile.fingerprint == print)
        .map(|profile| profile.email.clone())
}

pub fn install_exists(vault: &Vault<'_>, profile: &ProfileMeta) -> bool {
    vault.get_secret(&profile.email).is_some()
}

pub fn require_enabled(profile: &ProfileMeta) -> Result<()> {
    if profile.is_disabled() {
        return Err(Error::user(format!(
            "{} is disabled. Run `agyp enable {}` first.",
            profile.email, profile.email
        )));
    }
    Ok(())
}

pub fn upsert(index: &VaultIndex, meta: ProfileMeta) -> VaultIndex {
    let mut profiles: Vec<ProfileMeta> = index
        .profiles
        .iter()
        .filter(|profile| profile.email != meta.email)
        .cloned()
        .collect();
    profiles.push(meta);
    profiles.sort_by(|a, b| a.email.cmp(&b.email));
    VaultIndex {
        version: 1,
        active: index.active.clone(),
        profiles,
    }
}

pub fn pick_default<'i>(
    live: &Live,
    keyring: &dyn Keyring,
    index: &'i VaultIndex,
) -> Result<&'i ProfileMeta> {
    let active = active_email(live, keyring, index);
    let chosen = active
        .as_deref()
        .and_then(|email| index.find(email))
        .or_else(|| index.profiles.first());
    chosen.ok_or_else(|| Error::user("no profiles found. Run `agyp adopt` or `agyp login`."))
}

/// One-line JSON, the shape the PRD requires of stored secrets. Non-JSON payloads
/// are accepted when they contain no newline (the keyring CLI cannot take one).
pub fn normalize_secret(raw: &str) -> Result<String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
        return serde_json::to_string(&value).map_err(|err| Error::internal(err.to_string()));
    }
    if raw.contains('\n') || raw.contains('\r') {
        return Err(Error::user("secret must be single-line"));
    }
    Ok(raw.to_string())
}

fn hex_encode(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn create_private_dir(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
}

/// Same 0700 directory rule for sibling state files (config, catalog, usage cache).
pub(crate) fn create_private_dir_public(path: &Path) {
    create_private_dir(path);
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|err| Error::internal(format!("cannot write {}: {err}", path.display())))?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyring::MemoryKeyring;

    #[test]
    fn fingerprint_is_stable_short_and_does_not_leak() {
        let token = "1//0gjE4Raq_secret";
        assert_eq!(fingerprint(token), fingerprint(token));
        assert_ne!(fingerprint(token), fingerprint(&format!("{token}x")));
        assert!(!fingerprint(token).contains("secret"));
        assert_eq!(fingerprint(token).len(), 16);
    }

    fn sample_index() -> VaultIndex {
        VaultIndex {
            version: 1,
            active: None,
            profiles: vec![
                ProfileMeta {
                    email: "alice@gmail.com".into(),
                    label: Some("personal".into()),
                    disabled: None,
                    fingerprint: "aaaa".into(),
                    added_at: "2026-01-01T00:00:00Z".into(),
                    last_used: None,
                },
                ProfileMeta {
                    email: "alice.work@gmail.com".into(),
                    label: None,
                    disabled: None,
                    fingerprint: "bbbb".into(),
                    added_at: "2026-01-01T00:00:00Z".into(),
                    last_used: None,
                },
                ProfileMeta {
                    email: "bob@gmail.com".into(),
                    label: None,
                    disabled: None,
                    fingerprint: "cccc".into(),
                    added_at: "2026-01-01T00:00:00Z".into(),
                    last_used: None,
                },
            ],
        }
    }

    #[test]
    fn upsert_replaces_by_email_and_keeps_sorted() {
        let index = sample_index();
        let mut meta = index.profiles[0].clone();
        meta.label = Some("renamed".into());
        let next = upsert(&index, meta);
        assert_eq!(next.profiles.len(), 3);
        assert_eq!(
            next.profiles
                .iter()
                .find(|profile| profile.email == "alice@gmail.com")
                .and_then(|profile| profile.label.clone())
                .as_deref(),
            Some("renamed")
        );
        let mut sorted = next.profiles.clone();
        sorted.sort_by(|a, b| a.email.cmp(&b.email));
        assert_eq!(next.profiles, sorted);
    }

    #[test]
    fn resolves_exact_email_index_label_and_prefix() {
        let keyring = MemoryKeyring::failing();
        let vault = Vault::new(std::env::temp_dir(), &keyring);
        let index = sample_index();
        assert_eq!(
            vault.resolve(&index, "bob@gmail.com").expect("email").email,
            "bob@gmail.com"
        );
        assert_eq!(
            vault.resolve(&index, "1").expect("index").email,
            "alice@gmail.com"
        );
        assert_eq!(
            vault.resolve(&index, "personal").expect("label").email,
            "alice@gmail.com"
        );
        assert_eq!(
            vault.resolve(&index, "bob").expect("prefix").email,
            "bob@gmail.com"
        );
        let ambiguous = vault.resolve(&index, "alice").expect_err("ambiguous");
        assert!(ambiguous.message().contains("be more specific"));
        assert!(
            vault
                .resolve(&index, "9")
                .expect_err("range")
                .message()
                .contains("no profile #9")
        );
        assert!(
            vault
                .resolve(&index, "personl")
                .expect_err("suggestion")
                .message()
                .contains("did you mean \"personal\"?")
        );
        assert!(vault.resolve(&index, "bo").is_ok());
    }

    #[test]
    fn labels_follow_agyp_rules() {
        let keyring = MemoryKeyring::failing();
        let vault = Vault::new(std::env::temp_dir(), &keyring);
        let index = sample_index();
        assert_eq!(
            vault.validate_label("  hello  ", None, None).expect("trim"),
            "hello"
        );
        assert_eq!(
            vault.validate_label("work-1", None, None).expect("valid"),
            "work-1"
        );
        assert_eq!(
            vault
                .validate_label("my.work_2", None, None)
                .expect("valid"),
            "my.work_2"
        );
        assert!(
            vault
                .validate_label("123", None, None)
                .expect_err("digits")
                .message()
                .contains("numbers only")
        );
        assert!(
            vault
                .validate_label("bad label with spaces!!", None, None)
                .expect_err("chars")
                .message()
                .contains("letters, digits")
        );
        assert!(
            vault
                .validate_label("-work", None, None)
                .expect_err("start")
                .message()
                .contains("starting with")
        );
        assert!(
            vault
                .validate_label("alice@gmail.com", None, None)
                .expect_err("email")
                .message()
                .contains("letters, digits")
        );
        assert!(
            vault
                .validate_label(&"x".repeat(33), None, None)
                .expect_err("len")
                .message()
                .contains("1-32")
        );
        assert_eq!(
            vault
                .validate_label(&"x".repeat(32), None, None)
                .expect("32"),
            "x".repeat(32)
        );
        for command in ["list", "LS", "auto", "best"] {
            assert!(
                vault
                    .validate_label(command, None, None)
                    .expect_err("command")
                    .message()
                    .contains("command name")
            );
        }
        assert!(
            vault
                .validate_label("personal", Some("bob@gmail.com"), Some(&index))
                .expect_err("duplicate")
                .message()
                .contains("already used")
        );
        assert_eq!(
            vault
                .validate_label("personal", Some("alice@gmail.com"), Some(&index))
                .expect("own label"),
            "personal"
        );
    }
}
