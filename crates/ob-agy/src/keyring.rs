//! OS keyring access behind a trait, so tests never touch the real Keychain.
//!
//! The (service, account) mapping matches zalando/go-keyring, which `agy` uses:
//! macOS Keychain generic password `-s service -a account`. go-keyring prefixes
//! macOS values with `go-keyring-encoded:` (hex) in newer versions and
//! `go-keyring-base64:` in older ones, so reads decode both.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

pub const GO_KEYRING_HEX: &str = "go-keyring-encoded:";
pub const GO_KEYRING_B64: &str = "go-keyring-base64:";

/// Storage seam for both agy's live credential and the profile vault.
pub trait Keyring {
    fn get(&self, service: &str, account: &str) -> std::result::Result<Option<String>, String>;
    fn set(&self, service: &str, account: &str, secret: &str) -> std::result::Result<(), String>;
    fn delete(&self, service: &str, account: &str) -> std::result::Result<(), String>;
    /// Name shown by `doctor`, e.g. "macOS Keychain".
    fn backend_name(&self) -> &'static str;
    /// `Ok(())` when a real backend answered a probe (a missing entry counts).
    fn available(&self) -> std::result::Result<(), String>;
}

/// In-process map with an optional failure mode, for a test double and for callers
/// that deliberately want no OS secrets. Public so integration tests can share it.
#[derive(Debug, Default)]
pub struct MemoryKeyring {
    entries: std::sync::Mutex<std::collections::HashMap<(String, String), String>>,
    fail: bool,
}

impl MemoryKeyring {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn failing() -> Self {
        Self {
            entries: std::sync::Mutex::new(Default::default()),
            fail: true,
        }
    }

    pub fn insert(&self, service: &str, account: &str, secret: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                (service.to_string(), account.to_string()),
                secret.to_string(),
            );
    }
}

impl Keyring for MemoryKeyring {
    fn get(&self, service: &str, account: &str) -> std::result::Result<Option<String>, String> {
        if self.fail {
            return Err("test keyring unavailable".to_string());
        }
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&(service.to_string(), account.to_string()))
            .cloned())
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> std::result::Result<(), String> {
        if self.fail {
            return Err("test keyring unavailable".to_string());
        }
        if secret.contains('\n') {
            return Err("secret must be single-line".to_string());
        }
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                (service.to_string(), account.to_string()),
                secret.to_string(),
            );
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> std::result::Result<(), String> {
        if self.fail {
            return Err("test keyring unavailable".to_string());
        }
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&(service.to_string(), account.to_string()));
        Ok(())
    }

    fn backend_name(&self) -> &'static str {
        "in-memory keyring"
    }

    fn available(&self) -> std::result::Result<(), String> {
        if self.fail {
            Err("test keyring unavailable".to_string())
        } else {
            Ok(())
        }
    }
}

/// Real OS keyring via the `keyring` crate (Keychain, Credential Manager, Secret Service).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemKeyring;

impl Keyring for SystemKeyring {
    fn get(&self, service: &str, account: &str) -> std::result::Result<Option<String>, String> {
        let entry = keyring::Entry::new(service, account).map_err(|err| err.to_string())?;
        match entry.get_password() {
            Ok(value) => Ok(Some(decode_go_keyring(&value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> std::result::Result<(), String> {
        if secret.contains('\n') {
            return Err("secret must be single-line".to_string());
        }
        let entry = keyring::Entry::new(service, account).map_err(|err| err.to_string())?;
        entry.set_password(secret).map_err(|err| err.to_string())
    }

    fn delete(&self, service: &str, account: &str) -> std::result::Result<(), String> {
        let entry = keyring::Entry::new(service, account).map_err(|err| err.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    fn backend_name(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            "macOS Keychain"
        } else if cfg!(target_os = "windows") {
            "Windows Credential Manager"
        } else {
            "Secret Service (libsecret)"
        }
    }

    fn available(&self) -> std::result::Result<(), String> {
        let entry = keyring::Entry::new("agy-profiler", "_probe").map_err(|err| err.to_string())?;
        match entry.get_password() {
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

/// Undoes go-keyring's macOS encoding. Plain values pass through unchanged.
pub fn decode_go_keyring(value: &str) -> String {
    if let Some(hex) = value.strip_prefix(GO_KEYRING_HEX) {
        let bytes: Vec<u8> = (0..hex.len() / 2)
            .filter_map(|i| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok())
            .collect();
        return String::from_utf8_lossy(&bytes).into_owned();
    }
    if let Some(b64) = value.strip_prefix(GO_KEYRING_B64) {
        return BASE64
            .decode(b64)
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_else(|| value.to_string());
    }
    value.to_string()
}

/// The target name the old Windows backend used, same scheme go-keyring uses.
pub fn win_target(service: &str, account: &str) -> String {
    format!("{service}:{account}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_go_keyring_values_and_passes_plain_ones_through() {
        let blob = "{\"token\":{\"refresh_token\":\"1//x\"}}";
        let hex: String = blob.bytes().map(|b| format!("{b:02x}")).collect();
        assert_eq!(decode_go_keyring(&format!("{GO_KEYRING_HEX}{hex}")), blob);
        assert_eq!(
            decode_go_keyring(&format!("{GO_KEYRING_B64}{}", BASE64.encode(blob))),
            blob
        );
        assert_eq!(decode_go_keyring(blob), blob);
    }

    #[test]
    fn windows_target_matches_agy_scheme() {
        assert_eq!(win_target("gemini", "antigravity"), "gemini:antigravity");
    }
}
