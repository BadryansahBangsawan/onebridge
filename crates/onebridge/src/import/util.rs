//! Small pieces shared by the import sources: path resolution, file reads, JWT claims.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

/// Old bridge state files are small; refuse anything that clearly is not one so a stray
/// video or database cannot be pulled into memory.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Gsb,
    Freecode,
    Freepi,
    Commandcode,
    Agy,
}

impl Source {
    pub const ALL: [Source; 5] = [
        Source::Gsb,
        Source::Freecode,
        Source::Freepi,
        Source::Commandcode,
        Source::Agy,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Source::Gsb => "gsb",
            Source::Freecode => "freecode",
            Source::Freepi => "freepi",
            Source::Commandcode => "commandcode",
            Source::Agy => "agy",
        }
    }
}

impl std::str::FromStr for Source {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "gsb" | "gemini" => Ok(Source::Gsb),
            "freecode" => Ok(Source::Freecode),
            "freepi" | "fpi" => Ok(Source::Freepi),
            "commandcode" | "cmc" => Ok(Source::Commandcode),
            "agy" | "agyp" => Ok(Source::Agy),
            other => Err(format!(
                "unknown source {other:?}; expected gsb, freecode, freepi, commandcode, agy or all"
            )),
        }
    }
}

/// Where the old bridges kept their state, and what the user asked to import.
#[derive(Clone, Debug)]
pub struct Options {
    /// Sources to scan. `None` means all of them.
    pub only: Option<Source>,
    pub dry_run: bool,
    /// Import gsb accounts as active. Off by default: gemini-stealth-bridge may still be
    /// running and rotating the same cookie jar (cut-over is explicit).
    pub activate: bool,
    /// Explicit scan root from `--path`.
    pub path: Option<PathBuf>,
    /// The user's home directory; never guessed inside the core so tests can point it at a
    /// tempdir.
    pub home: PathBuf,
    /// Environment overrides (`FREECODE_BRIDGE_HOME`, `FREEPI_TOKEN`, ...), passed in rather
    /// than read from the process so tests never touch the real environment.
    pub env: BTreeMap<String, String>,
}

impl Options {
    pub fn env(&self, key: &str) -> Option<&str> {
        self.env
            .get(key)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }

    /// Resolves a source's state directory.
    ///
    /// Order for one source: `--path` (the explicit request wins), then the source's own
    /// environment override, then `~/<default>`.
    /// With `--from all`, `--path` is a base directory holding the per-source folders.
    pub fn state_dir(&self, source: Source, env_key: &str, default_name: &str) -> PathBuf {
        let default_child = |base: &Path| -> PathBuf {
            let dotted = base.join(default_name);
            if dotted.exists() {
                return dotted;
            }
            let bare = base.join(default_name.trim_start_matches('.'));
            if bare.exists() {
                return bare;
            }
            dotted
        };
        match (self.only, &self.path) {
            (Some(selected), Some(path)) if selected == source => {
                let child = path.join(default_name);
                if child.is_dir() { child } else { path.clone() }
            }
            _ => {
                if let Some(path) = self.env(env_key) {
                    return expand_tilde(path, &self.home);
                }
                if let Some(base) = &self.path {
                    return default_child(base);
                }
                self.home.join(default_name)
            }
        }
    }

    /// `--path` when it names a single source's file rather than a directory.
    pub fn explicit_file(&self, source: Source) -> Option<PathBuf> {
        match (self.only, &self.path) {
            (Some(selected), Some(path)) if selected == source && path.is_file() => {
                Some(path.clone())
            }
            _ => None,
        }
    }
}

pub fn expand_tilde(value: &str, home: &Path) -> PathBuf {
    if value == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(value)
}

/// Reads a state file with a size ceiling. The error text is safe to print: it names the
/// path and the OS error, never the contents.
pub fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{} is too large to be bridge state",
            path.display()
        ));
    }
    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Sorted `*.json` files in a directory, ignoring anything that is not a regular file.
pub fn json_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    files.sort();
    files
}

/// `onebridge`'s own fingerprint shape for API keys: 12 lowercase hex of SHA-256.
pub fn fingerprint12(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut text = String::with_capacity(12);
    for byte in &digest[..6] {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[derive(Debug, Default, Clone)]
pub struct Claims {
    pub sub: Option<String>,
    pub user_id: Option<String>,
    pub issuer: Option<String>,
    pub expires_at_ms: Option<i64>,
}

/// Reads JWT claims without verifying the signature (the token is opaque to us and only
/// its identity/expiry matter for dedupe). Never logs the token.
pub fn jwt_claims(token: &str) -> Claims {
    let Some(payload) = token.split('.').nth(1) else {
        return Claims::default();
    };
    let Ok(bytes) = URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| URL_SAFE.decode(payload))
    else {
        return Claims::default();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Claims::default();
    };
    let text = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    Claims {
        sub: text("sub"),
        user_id: text("user_id"),
        issuer: text("iss").or_else(|| text("issuer")),
        expires_at_ms: value
            .get("exp")
            .and_then(serde_json::Value::as_i64)
            .map(|seconds| seconds.saturating_mul(1000)),
    }
}

/// Parses the `KEY=value` files the old bridges kept (`config.env`), including quotes and
/// trailing `#` comments.
pub fn parse_env_file(text: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        values.insert(key.to_string(), parse_env_value(raw));
    }
    values
}

fn parse_env_value(raw: &str) -> String {
    let raw = raw.trim();
    if let Some(inner) = raw
        .strip_prefix('"')
        .and_then(|rest| rest.rsplit_once('"'))
        .map(|(a, _)| a)
    {
        return inner.to_string();
    }
    if let Some(inner) = raw
        .strip_prefix('\'')
        .and_then(|rest| rest.rsplit_once('\''))
        .map(|(a, _)| a)
    {
        return inner.to_string();
    }
    match raw.split_once(" #") {
        Some((before, _)) => before.trim_end().to_string(),
        None => raw.to_string(),
    }
}

/// File name without its `.json` extension, as an account name.
pub fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("account")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_files_keep_quotes_and_drop_comments() {
        let parsed = parse_env_file(
            "# note\nPORT=8787\nFREEPI_TOKEN='abc # def' # tail\nBRIDGE_API_KEY=\"s3cr#t\"\n",
        );
        assert_eq!(parsed.get("PORT").map(String::as_str), Some("8787"));
        assert_eq!(
            parsed.get("FREEPI_TOKEN").map(String::as_str),
            Some("abc # def")
        );
        assert_eq!(
            parsed.get("BRIDGE_API_KEY").map(String::as_str),
            Some("s3cr#t")
        );
    }

    #[test]
    fn claims_come_from_the_jwt_payload() {
        let payload = URL_SAFE_NO_PAD.encode(r#"{"sub":"user_1","exp":1767225600}"#);
        let claims = jwt_claims(&format!("header.{payload}.signature"));
        assert_eq!(claims.sub.as_deref(), Some("user_1"));
        assert_eq!(claims.expires_at_ms, Some(1_767_225_600_000));
    }

    #[test]
    fn fingerprints_are_twelve_hex() {
        let print = fingerprint12("user_example");
        assert_eq!(print.len(), 12);
        assert!(print.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(print, fingerprint12("user_example"));
    }
}
