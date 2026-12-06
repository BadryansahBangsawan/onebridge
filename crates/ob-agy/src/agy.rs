//! Everything that touches the live `agy` CLI: its one credential entry, whether it
//! is running, and the credential blob format.
//!
//! `agy` stores exactly one auth blob in keyring service `gemini`, account
//! `antigravity`. Swapping that entry is the whole of "switching profiles".

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::keyring::Keyring;

pub const AGY_SERVICE: &str = "gemini";
pub const AGY_ACCOUNT: &str = "antigravity";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgyToken {
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub token_type: Option<String>,
    pub refresh_token: String,
    #[serde(default)]
    pub expiry: Option<String>,
}

/// Shape of the blob `agy` writes. `expiry` is RFC3339 with an offset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgyBlob {
    pub token: AgyToken,
    #[serde(default)]
    pub auth_method: Option<String>,
}

pub fn parse_blob(raw: &str) -> Result<AgyBlob> {
    let parsed: serde_json::Value = serde_json::from_str(raw).map_err(|_| {
        Error::user("credential blob is not JSON; agy may have changed its storage format")
    })?;
    if !is_agy_blob(&parsed) {
        return Err(Error::user(
            "credential blob is missing token.refresh_token (unexpected agy format)",
        ));
    }
    serde_json::from_value(parsed)
        .map_err(|err| Error::user(format!("credential blob has an unexpected shape: {err}")))
}

pub fn is_agy_blob(value: &serde_json::Value) -> bool {
    value
        .get("token")
        .and_then(|token| token.get("refresh_token"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|token| !token.is_empty())
}

/// agy >= 1.5.18 skips the keyring entirely when this is set, so the keyring copy may be stale.
pub fn force_file_storage(value: Option<&str>) -> bool {
    match value {
        None => false,
        Some(raw) => {
            let raw = raw.trim().to_ascii_lowercase();
            !raw.is_empty() && raw != "0" && raw != "false"
        }
    }
}

/// The file agy reads when token file storage is in use.
pub fn live_token_path(data_dir: Option<&Path>, home: &Path) -> PathBuf {
    let base = match data_dir {
        Some(dir) => dir.to_path_buf(),
        None => home.join(".gemini").join("antigravity-cli"),
    };
    base.join("antigravity-oauth-token")
}

/// Reads and writes the single live credential slot, with agy's file fallback.
#[derive(Debug, Clone)]
pub struct Live {
    token_path: PathBuf,
    force_file: bool,
}

impl Live {
    pub fn new(token_path: PathBuf, force_file: bool) -> Self {
        Self {
            token_path,
            force_file,
        }
    }

    pub fn token_path(&self) -> &Path {
        &self.token_path
    }

    /// Read the credential `agy` is currently authenticated with.
    pub fn read_raw(&self, keyring: &dyn Keyring) -> Option<String> {
        if !self.force_file
            && let Ok(Some(raw)) = keyring.get(AGY_SERVICE, AGY_ACCOUNT)
            && !raw.is_empty()
        {
            return Some(raw);
        }
        std::fs::read_to_string(&self.token_path).ok()
    }

    pub fn read_blob(&self, keyring: &dyn Keyring) -> Result<Option<AgyBlob>> {
        match self.read_raw(keyring) {
            Some(raw) => parse_blob(&raw).map(Some),
            None => Ok(None),
        }
    }

    /// Install a credential after refusing anything agy could not read back.
    pub fn write_raw(&self, keyring: &dyn Keyring, raw: &str) -> Result<()> {
        parse_blob(raw)?;
        let normalized = normalize_json_one_line(raw);
        // Either store is enough; read prefers the keyring and falls back to the file.
        let keyring_ok = keyring.set(AGY_SERVICE, AGY_ACCOUNT, &normalized).is_ok();
        if let Some(parent) = self.token_path.parent() {
            let _ = std::fs::create_dir_all(parent);
            set_dir_mode(parent);
        }
        let file_ok = write_private_file(&self.token_path, normalized.as_bytes()).is_ok();
        if keyring_ok || file_ok {
            Ok(())
        } else {
            Err(Error::internal(
                "could not store the agy credential in the keyring or its file fallback",
            ))
        }
    }

    pub fn clear(&self, keyring: &dyn Keyring) {
        let _ = keyring.delete(AGY_SERVICE, AGY_ACCOUNT);
        let _ = std::fs::remove_file(&self.token_path);
    }
}

/// Compact JSON on one line, without dropping fields this crate does not model.
pub fn normalize_json_one_line(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) => serde_json::to_string(&value).unwrap_or_else(|_| raw.to_string()),
        Err(_) => raw.to_string(),
    }
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    // Write a fresh 0600 file beside the target and rename it into place. A crash,
    // a full disk or a symlink planted at the target then never leaves partial
    // bytes in the file `agy` reads.
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|file| file.to_string_lossy().into_owned())
        .unwrap_or_else(|| "credential".to_string());
    let mut last_error = String::new();
    for attempt in 0..8u32 {
        let temp = dir.join(format!(".{name}.{}.{attempt}.tmp", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = match options.open(&temp) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_error = err.to_string();
                continue;
            }
            Err(err) => {
                return Err(Error::internal(format!(
                    "cannot write {}: {err}",
                    temp.display()
                )));
            }
        };
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(err) = written {
            let _ = std::fs::remove_file(&temp);
            return Err(Error::internal(format!(
                "cannot write {}: {err}",
                path.display()
            )));
        }
        #[cfg(windows)]
        {
            // std::fs::rename refuses to replace an existing file on Windows.
            let _ = std::fs::remove_file(path);
        }
        if let Err(err) = std::fs::rename(&temp, path) {
            let _ = std::fs::remove_file(&temp);
            return Err(Error::internal(format!(
                "cannot write {}: {err}",
                path.display()
            )));
        }
        return Ok(());
    }
    Err(Error::internal(format!(
        "cannot write {}: {last_error}",
        path.display()
    )))
}

fn set_dir_mode(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// A running `agy` holds its token in memory and rewrites the keyring entry when it
/// refreshes. Swapping underneath it would let the old account overwrite the profile
/// we just activated, so callers must refuse to switch while it runs.
pub fn agy_running(ps_output: &str) -> bool {
    agy_command_lines(ps_output)
        .iter()
        .any(|cmd| !is_bg_updater(cmd))
}

/// agy downloads and swaps in new versions from a detached `--bg-updater` child.
/// It holds no token, so it must not block switching, but it does hold agy's
/// update lock.
pub fn agy_updating(ps_output: &str) -> bool {
    agy_command_lines(ps_output)
        .iter()
        .any(|cmd| is_bg_updater(cmd))
}

pub fn is_bg_updater(command_line: &str) -> bool {
    let marker = "--bg-updater";
    let mut search = command_line;
    while let Some(at) = search.find(marker) {
        let before_ok = search[..at].ends_with(char::is_whitespace);
        let after = search.get(at + marker.len()..).unwrap_or("");
        let after_ok = after
            .chars()
            .next()
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        if before_ok && after_ok {
            return true;
        }
        search = &search[at + marker.len()..];
    }
    false
}

/// Lines of `ps -o args` output whose executable is agy.
pub fn agy_command_lines(ps_output: &str) -> Vec<String> {
    ps_output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| {
            let first = line.split_whitespace().next().unwrap_or("");
            let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
            base.eq_ignore_ascii_case("agy")
        })
        .map(str::to_string)
        .collect()
}

/// What a carriage-return-redrawn line reads as once it settles: the text after the
/// last `\r`. Empty when the line held nothing but whitespace.
pub fn final_frame(raw: &str) -> String {
    let line = raw.rsplit('\r').next().unwrap_or("").trim_end();
    if line.trim().is_empty() {
        String::new()
    } else {
        line.to_string()
    }
}

/// `agy --version` prints e.g. "1.1.11"; anything else yields None.
pub fn parse_agy_version(text: &str) -> Option<String> {
    let first = text
        .lines()
        .next()?
        .trim()
        .trim_start_matches('\u{feff}')
        .to_string();
    let mut parts = first.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    if major.chars().all(|ch| ch.is_ascii_digit())
        && !major.is_empty()
        && minor.chars().all(|ch| ch.is_ascii_digit())
        && !minor.is_empty()
    {
        Some(first)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_refuses_agy_blobs() {
        let valid = r#"{"token":{"access_token":"ya29.x","token_type":"Bearer","refresh_token":"1//abc","expiry":"2026-08-10T11:15:02Z"},"auth_method":"consumer"}"#;
        assert_eq!(
            parse_blob(valid).expect("blob").token.refresh_token,
            "1//abc"
        );
        assert!(parse_blob("not json").is_err());
        assert!(parse_blob(r#"{"token":{"access_token":"x"}}"#).is_err());
        assert!(!is_agy_blob(&serde_json::json!({ "token": null })));
    }

    #[test]
    fn installs_the_live_credential_without_following_a_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let token = dir.path().join("antigravity-oauth-token");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "keep me").expect("victim");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&victim, &token).expect("symlink");

        let blob = r#"{"token":{"access_token":"ya29.x","refresh_token":"1//abc"}}"#;
        let keyring = crate::keyring::MemoryKeyring::failing();
        Live::new(token.clone(), true)
            .write_raw(&keyring, blob)
            .expect("write");

        assert_eq!(std::fs::read_to_string(&victim).expect("victim"), "keep me");
        let meta = std::fs::symlink_metadata(&token).expect("token");
        assert!(
            meta.file_type().is_file(),
            "token path must be a plain file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        }
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .expect("dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            names.len(),
            2,
            "a temporary file was left behind: {names:?}"
        );
    }

    #[test]
    fn final_frame_keeps_only_the_last_redraw() {
        assert_eq!(
            final_frame("\u{25d0} checking\r\u{25d3} checking\rfound new version 1.2.0"),
            "found new version 1.2.0"
        );
        assert_eq!(final_frame("\r   \r  "), "");
    }

    #[test]
    fn detects_the_background_updater() {
        assert!(is_bg_updater(
            "C:\\Users\\me\\AppData\\Local\\agy\\bin\\agy.EXE --bg-updater --app_data_dir=antigravity-cli"
        ));
        assert!(!is_bg_updater("\"C:\\agy\\agy.EXE\" --continue"));
    }

    #[test]
    fn picks_only_agy_executables_from_ps() {
        let ps = [
            "/usr/bin/bash",
            "/home/me/.local/bin/agy --bg-updater",
            "agy",
            "node agyp.js",
            "vim agy.ts",
            "",
        ]
        .join("\n");
        assert_eq!(
            agy_command_lines(&ps),
            vec!["/home/me/.local/bin/agy --bg-updater", "agy"]
        );
    }
}
