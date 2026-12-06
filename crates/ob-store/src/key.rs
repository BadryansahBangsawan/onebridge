//! Master key handling and AES-256-GCM sealing of credentials.

use std::fs;
use std::io::Write as _;
use std::path::Path;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use ob_core::Secret;

use crate::{MasterKey, MasterKeySource, Result, StoreError};

pub(crate) const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

impl MasterKey {
    /// Loads the key, creating and saving a new random one when none exists yet.
    pub fn load_or_create(source: MasterKeySource<'_>) -> Result<Self> {
        let key = match source {
            MasterKeySource::File(path) => load_or_create_file(path)?,
            MasterKeySource::Keychain => load_or_create_keychain()?,
        };
        Ok(Self(Secret::new(key.to_vec())))
    }

    /// Writes the key to a new 0600 file (`onebridge key export`). Refuses to overwrite.
    pub fn export(&self, path: &Path) -> Result<()> {
        write_new_key_file(path, self.0.expose())
    }
}

fn random_key() -> [u8; KEY_LEN] {
    let mut key = [0u8; KEY_LEN];
    rand::fill(&mut key[..]);
    key
}

fn decode_key(bytes: &[u8]) -> Result<[u8; KEY_LEN]> {
    bytes
        .try_into()
        .map_err(|_| StoreError::MasterKey("master key must be 32 bytes".into()))
}

fn write_new_key_file(path: &Path, key: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(key)?;
    file.sync_all()?;
    Ok(())
}

fn load_or_create_file(path: &Path) -> Result<[u8; KEY_LEN]> {
    use std::os::unix::fs::PermissionsExt;

    match fs::metadata(path) {
        Ok(meta) => {
            if !meta.is_file() {
                return Err(StoreError::MasterKey(format!(
                    "{} is not a regular file",
                    path.display()
                )));
            }
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(StoreError::MasterKey(format!(
                    "{} must be mode 0600",
                    path.display()
                )));
            }
            let bytes = fs::read(path)?;
            decode_key(&bytes)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let key = random_key();
            write_new_key_file(path, &key)?;
            Ok(key)
        }
        Err(err) => Err(err.into()),
    }
}

fn keyring_error(err: keyring::Error) -> StoreError {
    StoreError::MasterKey(err.to_string())
}

fn load_or_create_keychain() -> Result<[u8; KEY_LEN]> {
    let entry = keyring::Entry::new("onebridge", "master-key").map_err(keyring_error)?;
    match entry.get_secret() {
        Ok(bytes) => decode_key(&bytes),
        Err(keyring::Error::NoEntry) => {
            let key = random_key();
            entry.set_secret(&key).map_err(keyring_error)?;
            Ok(key)
        }
        Err(err) => Err(keyring_error(err)),
    }
}

/// Seals and opens credential bytes. The key never leaves memory; each write gets a fresh
/// 96-bit nonce, so identical plaintexts never produce identical ciphertexts.
pub(crate) struct Sealer {
    cipher: Aes256Gcm,
}

impl Sealer {
    pub(crate) fn new(key: &Secret) -> Result<Self> {
        let key = decode_key(key.expose())?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|_| StoreError::MasterKey("master key must be 32 bytes".into()))?;
        Ok(Self { cipher })
    }

    pub(crate) fn seal(&self, aad: &str, plaintext: &[u8]) -> Result<Vec<u8>> {
        let mut nonce = [0u8; NONCE_LEN];
        rand::fill(&mut nonce[..]);
        let nonce = Nonce::from(nonce);
        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| StoreError::Seal)?;
        let mut sealed = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        sealed.extend_from_slice(nonce.as_slice());
        sealed.extend_from_slice(&ciphertext);
        Ok(sealed)
    }

    pub(crate) fn open(&self, aad: &str, sealed: &[u8]) -> Result<Secret> {
        if sealed.len() < NONCE_LEN + TAG_LEN {
            return Err(StoreError::Seal);
        }
        let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
        let nonce = Nonce::try_from(nonce).map_err(|_| StoreError::Seal)?;
        let plaintext = self
            .cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| StoreError::Seal)?;
        Ok(Secret::new(plaintext))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealer() -> Sealer {
        Sealer::new(&Secret::new([7u8; KEY_LEN].to_vec())).expect("32-byte test key")
    }

    #[test]
    fn round_trips_with_matching_aad() {
        let sealer = sealer();
        let sealed = sealer.seal("account:acc_1", b"cookie-jar").expect("seal");
        let opened = sealer.open("account:acc_1", &sealed).expect("open");
        assert_eq!(opened.expose(), b"cookie-jar");
    }

    #[test]
    fn rejects_wrong_aad_and_tampering() {
        let sealer = sealer();
        let sealed = sealer.seal("account:acc_1", b"cookie-jar").expect("seal");
        assert!(sealer.open("account:acc_2", &sealed).is_err());

        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(sealer.open("account:acc_1", &tampered).is_err());
    }

    #[test]
    fn fresh_nonce_per_write() {
        let sealer = sealer();
        let first = sealer.seal("account:acc_1", b"same").expect("seal");
        let second = sealer.seal("account:acc_1", b"same").expect("seal");
        assert_ne!(first, second);
    }
}
