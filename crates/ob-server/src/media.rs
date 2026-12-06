//! Generated media on disk (PRD §6, §5.6.1).
//!
//! `ob-server` never calls an upstream; a provider hands back bytes and this module decides
//! where they live and how a URL to them is authorised. Bytes are content-addressed by their
//! SHA-256, so the provider's own `MediaStore` hook and the HTTP route that returns the URL
//! agree on one id without a second copy. Mime and creation time sit next to the bytes in a
//! JSON sidecar; the TTL is enforced on read and swept on every save.
//!
//! The signed URL is `?exp=<unix>&sig=<hex HMAC-SHA256(id.exp)>`. The key is derived from the
//! master key outside this crate, so a leaked media URL cannot be turned into a credential.

use std::{
    fs,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::body::Bytes;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// One signed media URL is valid for at most this long (PRD §6).
pub const MAX_SIGNED_AGE: Duration = Duration::from_secs(60 * 60);

#[derive(Debug)]
pub struct MediaError(String);

impl std::fmt::Display for MediaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MediaError {}

impl From<std::io::Error> for MediaError {
    fn from(error: std::io::Error) -> Self {
        Self(format!("media storage: {error}"))
    }
}

pub type Result<T, E = MediaError> = std::result::Result<T, E>;

#[derive(Clone, Debug)]
pub struct MediaBlob {
    pub bytes: Bytes,
    pub mime: String,
}

/// Content-addressed generated media under one directory.
pub struct MediaStore {
    root: PathBuf,
    signing_key: [u8; 32],
    max_bytes: u64,
    ttl: Duration,
}

impl std::fmt::Debug for MediaStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaStore")
            .field("root", &self.root)
            .field("max_bytes", &self.max_bytes)
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

impl MediaStore {
    pub fn new(root: PathBuf, signing_key: [u8; 32], max_bytes: u64, ttl: Duration) -> Self {
        Self {
            root,
            signing_key,
            max_bytes,
            ttl,
        }
    }

    /// The id of some bytes: the first 16 bytes of their SHA-256, hex.
    pub fn id_for(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub fn save(&self, kind: &str, mime: &str, bytes: &Bytes) -> Result<String> {
        fs::create_dir_all(&self.root)?;
        self.purge_expired()?;
        let id = Self::id_for(bytes);
        let path = self.root.join(&id);
        if !path.exists() {
            let total = self.used_bytes()?;
            if total + bytes.len() as u64 > self.max_bytes {
                return Err(MediaError(
                    "the media store is full; lower the retention or raise the cap".to_string(),
                ));
            }
            let temporary = self.root.join(format!(".{id}.part"));
            fs::write(&temporary, bytes)?;
            fs::rename(&temporary, &path)?;
        }
        let meta = serde_json::json!({
            "mime": mime,
            "kind": kind,
            "created_ms": now_ms(),
        });
        fs::write(
            self.root.join(format!("{id}.json")),
            serde_json::to_vec(&meta).map_err(|error| MediaError(error.to_string()))?,
        )?;
        Ok(id)
    }

    pub fn load(&self, id: &str) -> Result<Option<MediaBlob>> {
        if !valid_id(id) {
            return Ok(None);
        }
        let meta_path = self.root.join(format!("{id}.json"));
        let data_path = self.root.join(id);
        let Ok(meta) = fs::read(&meta_path) else {
            return Ok(None);
        };
        let Ok(meta) = serde_json::from_slice::<serde_json::Value>(&meta) else {
            return Ok(None);
        };
        let created = meta
            .get("created_ms")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        if now_ms().saturating_sub(created) > self.ttl.as_millis() as i64 {
            let _ = fs::remove_file(&data_path);
            let _ = fs::remove_file(&meta_path);
            return Ok(None);
        }
        let Ok(bytes) = fs::read(&data_path) else {
            return Ok(None);
        };
        Ok(Some(MediaBlob {
            bytes: Bytes::from(bytes),
            mime: meta
                .get("mime")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("application/octet-stream")
                .to_string(),
        }))
    }

    /// Signs `id` until `exp` (unix seconds). The caller decides the lifetime; the verifier
    /// refuses anything that outlives [`MAX_SIGNED_AGE`].
    pub fn sign(&self, id: &str, exp: i64) -> String {
        hmac(&self.signing_key, format!("{id}.{exp}").as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub fn signature_valid(&self, id: &str, exp: i64, sig: &str) -> bool {
        let now = now_ms() / 1000;
        if exp < now || exp.saturating_sub(now) > MAX_SIGNED_AGE.as_secs() as i64 {
            return false;
        }
        let expected = self.sign(id, exp);
        expected.as_bytes().ct_eq(sig.as_bytes()).into()
    }

    fn used_bytes(&self) -> Result<u64> {
        let mut total = 0;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                total += entry.metadata()?.len();
            }
        }
        Ok(total)
    }

    /// Deletes bytes and sidecar together once the sidecar is past its TTL.
    fn purge_expired(&self) -> Result<()> {
        let ttl = self.ttl.as_millis() as i64;
        let now = now_ms();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Ok(meta) = fs::read(&path) else {
                continue;
            };
            let created = serde_json::from_slice::<serde_json::Value>(&meta)
                .ok()
                .and_then(|value| value.get("created_ms").and_then(serde_json::Value::as_i64))
                .unwrap_or(0);
            if now.saturating_sub(created) <= ttl {
                continue;
            }
            let Some(data) = path.file_stem() else {
                continue;
            };
            let _ = fs::remove_file(self.root.join(data));
            let _ = fs::remove_file(&path);
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn hmac(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut inner_pad = [0x36u8; 64];
    let mut outer_pad = [0x5cu8; 64];
    for (index, byte) in key.iter().enumerate().take(64) {
        inner_pad[index] ^= byte;
        outer_pad[index] ^= byte;
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner);
    outer.finalize().into()
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn store(dir: &std::path::Path) -> MediaStore {
        MediaStore::new(
            dir.to_path_buf(),
            [7u8; 32],
            1024,
            Duration::from_secs(60 * 60),
        )
    }

    #[test]
    fn bytes_are_content_addressed_and_survive_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let bytes = Bytes::from_static(b"png-bytes");
        let id = store.save("image", "image/png", &bytes).unwrap();
        assert_eq!(id, MediaStore::id_for(b"png-bytes"));
        let loaded = store.load(&id).unwrap().unwrap();
        assert_eq!(loaded.bytes, bytes);
        assert_eq!(loaded.mime, "image/png");
        // The same bytes stored again reuse one file.
        assert_eq!(store.save("image", "image/png", &bytes).unwrap(), id);
        assert_eq!(
            fs::read_dir(dir.path())
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.path().extension().is_none())
                .count(),
            1
        );
    }

    #[test]
    fn the_cap_refuses_new_bytes_and_a_bad_id_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let store = MediaStore::new(
            dir.path().to_path_buf(),
            [7u8; 32],
            4,
            Duration::from_secs(60),
        );
        assert!(
            store
                .save("image", "image/png", &Bytes::from_static(b"12345"))
                .is_err()
        );
        assert!(store.load("../../etc/passwd").unwrap().is_none());
    }

    #[test]
    fn bytes_past_their_ttl_are_not_served() {
        let dir = tempfile::tempdir().unwrap();
        let store = MediaStore::new(
            dir.path().to_path_buf(),
            [7u8; 32],
            1024,
            // Long enough that "fresh" really is fresh on a loaded machine (a 1 ms TTL made
            // the reload below race the clock), short enough to wait out.
            Duration::from_millis(300),
        );
        let bytes = Bytes::from_static(b"png-bytes");
        let id = store.save("image", "image/png", &bytes).unwrap();
        assert!(store.load(&id).unwrap().is_some());
        std::thread::sleep(Duration::from_millis(400));
        assert!(store.load(&id).unwrap().is_none());
        // The sweep also removed the sidecar, so saving the same bytes again starts clean.
        assert_eq!(store.save("image", "image/png", &bytes).unwrap(), id);
        assert!(store.load(&id).unwrap().is_some());
    }

    #[test]
    fn signed_urls_expire_and_never_outlive_an_hour() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let now = now_ms() / 1000;
        let sig = store.sign("abc", now + 60);
        assert!(store.signature_valid("abc", now + 60, &sig));
        assert!(!store.signature_valid("abc", now + 60, "00"));
        assert!(!store.signature_valid("abc", now - 1, &sig));
        let too_long = now + 60 * 60 + 5;
        let sig = store.sign("abc", too_long);
        assert!(!store.signature_valid("abc", too_long, &sig));
    }
}
