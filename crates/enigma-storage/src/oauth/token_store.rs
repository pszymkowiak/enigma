//! Encrypted on-disk persistence for OAuth refresh tokens.
//!
//! File layout: `salt(32B) | nonce(12B) | AES-256-GCM(JSON)`
//! where JSON = `{ "onedrive": TokenSet?, "gdrive": TokenSet? }`.
//!
//! The encryption key is derived from the user's passphrase via Argon2id +
//! HKDF-SHA256 with `info = "enigma-oauth-v1"`. The same passphrase is already
//! used to unlock the main keystore in `enigma-keys`.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use hkdf::Hkdf;
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use thiserror::Error;
use zeroize::Zeroize;

use super::device_flow::TokenSet;

const HKDF_INFO: &[u8] = b"enigma-oauth-v1";
const SALT_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

#[derive(Debug, Error)]
pub enum TokenStoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("key derivation failed: {0}")]
    KeyDerivation(String),
    #[error("decryption failed — wrong passphrase or corrupted store")]
    Decrypt,
    #[error("encryption failed: {0}")]
    Encrypt(String),
    #[error("invalid token store format: file too short")]
    InvalidFormat,
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct TokensFile {
    #[serde(default)]
    tokens: HashMap<String, TokenSet>,
}

/// Encrypted file holding OAuth refresh tokens for one or more providers.
pub struct TokenStore {
    path: PathBuf,
    /// Argon2id salt, persisted at the head of the file.
    salt: [u8; SALT_LEN],
    /// The derived 32-byte encryption key (zeroized on drop).
    key: [u8; KEY_LEN],
    /// In-memory decrypted contents.
    file: TokensFile,
}

impl Drop for TokenStore {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl std::fmt::Debug for TokenStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenStore")
            .field("path", &self.path)
            .field("key", &"[REDACTED]")
            .field("providers", &self.file.tokens.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl TokenStore {
    /// Open an existing store or create a new empty one. The passphrase is
    /// only used here and is not retained.
    pub fn open_or_create(path: &Path, passphrase: &str) -> Result<Self, TokenStoreError> {
        if path.exists() {
            Self::open(path, passphrase)
        } else {
            Self::create(path, passphrase)
        }
    }

    fn create(path: &Path, passphrase: &str) -> Result<Self, TokenStoreError> {
        let mut salt = [0u8; SALT_LEN];
        OsRng.fill_bytes(&mut salt);
        let key = derive_key(passphrase.as_bytes(), &salt)?;
        let store = Self {
            path: path.to_path_buf(),
            salt,
            key,
            file: TokensFile::default(),
        };
        store.save()?;
        Ok(store)
    }

    fn open(path: &Path, passphrase: &str) -> Result<Self, TokenStoreError> {
        let raw = std::fs::read(path)?;
        if raw.len() < SALT_LEN + NONCE_LEN + 16 {
            return Err(TokenStoreError::InvalidFormat);
        }
        let mut salt = [0u8; SALT_LEN];
        salt.copy_from_slice(&raw[..SALT_LEN]);
        let nonce_bytes = &raw[SALT_LEN..SALT_LEN + NONCE_LEN];
        let ct = &raw[SALT_LEN + NONCE_LEN..];

        let key = derive_key(passphrase.as_bytes(), &salt)?;
        let cipher = Aes256Gcm::new(&key.into());
        let plaintext = cipher
            .decrypt(Nonce::from_slice(nonce_bytes), ct)
            .map_err(|_| TokenStoreError::Decrypt)?;

        let file: TokensFile = serde_json::from_slice(&plaintext)?;
        Ok(Self {
            path: path.to_path_buf(),
            salt,
            key,
            file,
        })
    }

    /// Persist current state to disk.
    pub fn save(&self) -> Result<(), TokenStoreError> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        OsRng.fill_bytes(&mut nonce_bytes);
        let cipher = Aes256Gcm::new(&self.key.into());
        let plaintext = serde_json::to_vec(&self.file)?;
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_slice())
            .map_err(|e| TokenStoreError::Encrypt(e.to_string()))?;
        let mut out = Vec::with_capacity(SALT_LEN + NONCE_LEN + ct.len());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);

        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Atomic write: write to .tmp then rename.
        let tmp = self.path.with_extension("enc.tmp");
        std::fs::write(&tmp, &out)?;
        // Restrict permissions on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(&tmp, perms)?;
        }
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn get(&self, store_key: &str) -> Option<&TokenSet> {
        self.file.tokens.get(store_key)
    }

    pub fn set(&mut self, store_key: &str, tokens: TokenSet) -> Result<(), TokenStoreError> {
        self.file.tokens.insert(store_key.to_string(), tokens);
        self.save()
    }

    pub fn remove(&mut self, store_key: &str) -> Result<bool, TokenStoreError> {
        let removed = self.file.tokens.remove(store_key).is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn providers(&self) -> Vec<String> {
        self.file.tokens.keys().cloned().collect()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn derive_key(passphrase: &[u8], salt: &[u8]) -> Result<[u8; KEY_LEN], TokenStoreError> {
    // Argon2id with parameters matching enigma-keys defaults
    // (m=64 MiB, t=3, p=4) — interactive-grade for a backup tool.
    let params = Params::new(64 * 1024, 3, 4, Some(KEY_LEN))
        .map_err(|e| TokenStoreError::KeyDerivation(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut argon_out = [0u8; KEY_LEN];
    argon2
        .hash_password_into(passphrase, salt, &mut argon_out)
        .map_err(|e| TokenStoreError::KeyDerivation(e.to_string()))?;

    // HKDF-SHA256 to bind the final key to the "enigma-oauth-v1" context,
    // so the same passphrase deriving a keystore key yields a different
    // value here.
    let hk = Hkdf::<Sha256>::new(Some(salt), &argon_out);
    let mut out = [0u8; KEY_LEN];
    hk.expand(HKDF_INFO, &mut out)
        .map_err(|e| TokenStoreError::KeyDerivation(e.to_string()))?;

    // Zeroize the intermediate.
    argon_out.zeroize();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use tempfile::TempDir;

    fn sample_token(scope: &str) -> TokenSet {
        TokenSet {
            access_token: "access-xyz".to_string(),
            refresh_token: "refresh-abc".to_string(),
            expires_at: Utc::now() + Duration::hours(1),
            client_id: "client-123".to_string(),
            client_secret: Some("secret-456".to_string()),
            scope: scope.to_string(),
        }
    }

    #[test]
    fn create_then_open_roundtrip() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("oauth_tokens.enc");

        let mut store = TokenStore::open_or_create(&path, "correct-horse").unwrap();
        store
            .set("onedrive", sample_token("Files.ReadWrite.AppFolder"))
            .unwrap();

        // Drop and reopen.
        drop(store);
        let store2 = TokenStore::open_or_create(&path, "correct-horse").unwrap();
        let t = store2.get("onedrive").expect("token present");
        assert_eq!(t.client_id, "client-123");
        assert_eq!(t.scope, "Files.ReadWrite.AppFolder");
    }

    #[test]
    fn wrong_passphrase_fails() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("oauth_tokens.enc");
        let mut store = TokenStore::open_or_create(&path, "pw1").unwrap();
        store.set("gdrive", sample_token("drive.file")).unwrap();
        drop(store);

        let err = TokenStore::open_or_create(&path, "pw2").unwrap_err();
        assert!(matches!(err, TokenStoreError::Decrypt));
    }

    #[test]
    fn remove_works() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("oauth_tokens.enc");
        let mut store = TokenStore::open_or_create(&path, "pw").unwrap();
        store.set("onedrive", sample_token("a")).unwrap();
        store.set("gdrive", sample_token("b")).unwrap();
        assert_eq!(store.providers().len(), 2);
        assert!(store.remove("onedrive").unwrap());
        assert_eq!(store.providers(), vec!["gdrive".to_string()]);
        assert!(!store.remove("onedrive").unwrap());
    }

    #[test]
    fn corrupted_file_fails_cleanly() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("oauth_tokens.enc");
        std::fs::write(&path, b"too short").unwrap();
        let err = TokenStore::open_or_create(&path, "pw").unwrap_err();
        assert!(matches!(err, TokenStoreError::InvalidFormat));
    }
}
