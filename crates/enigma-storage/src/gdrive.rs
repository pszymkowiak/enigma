//! Google Drive storage backend via Drive v3 + OAuth2 device code flow.
//!
//! Drive has no native folder paths in its API — files are looked up by ID. We
//! store all Enigma chunks as flat files inside one dedicated folder
//! ("enigma-chunks") at the user's Drive root, and maintain an in-memory
//! `chunk_key -> file_id` cache that is populated lazily on first use.
//!
//! Scope `drive.file` restricts the app to files it created itself, so this
//! backend cannot see or touch the rest of the user's Drive.
//!
//! Reference: https://developers.google.com/drive/api/v3/reference

#![cfg(feature = "gdrive")]

use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

use crate::oauth::{OAuthClient, OAuthError, OAuthProvider, TokenSet, TokenStore};
use crate::provider::StorageProvider;

const DRIVE_BASE: &str = "https://www.googleapis.com/drive/v3";
const UPLOAD_BASE: &str = "https://www.googleapis.com/upload/drive/v3";
const FOLDER_NAME: &str = "enigma-chunks";
const FOLDER_MIME: &str = "application/vnd.google-apps.folder";

pub struct GDriveStorageProvider {
    http: reqwest::Client,
    client: OAuthClient,
    tokens: Arc<RwLock<TokenSet>>,
    token_store: Arc<Mutex<TokenStore>>,
    name: String,
    /// Resolved on first access — Drive folder ID for the enigma-chunks folder.
    folder_id: Arc<RwLock<Option<String>>>,
    /// chunk_key (with `/` already replaced by `_`) → drive file_id.
    file_cache: Arc<RwLock<HashMap<String, String>>>,
    /// True once the cache has been bulk-populated from a list call.
    cache_populated: Arc<RwLock<bool>>,
}

impl GDriveStorageProvider {
    /// Build a Google Drive provider from a token store holding a valid
    /// refresh token for the "gdrive" key.
    pub fn from_store(
        name: &str,
        token_store: Arc<Mutex<TokenStore>>,
        tokens: TokenSet,
    ) -> anyhow::Result<Self> {
        let client = OAuthClient::new(
            OAuthProvider::Google,
            tokens.client_id.clone(),
            tokens.client_secret.clone(),
        );
        let http = reqwest::Client::builder()
            .user_agent(concat!("enigma/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            client,
            tokens: Arc::new(RwLock::new(tokens)),
            token_store,
            name: name.to_string(),
            folder_id: Arc::new(RwLock::new(None)),
            file_cache: Arc::new(RwLock::new(HashMap::new())),
            cache_populated: Arc::new(RwLock::new(false)),
        })
    }

    async fn access_token(&self) -> Result<String, OAuthError> {
        {
            let guard = self.tokens.read().await;
            if !guard.is_expired() {
                return Ok(guard.access_token.clone());
            }
        }
        let mut guard = self.tokens.write().await;
        if !guard.is_expired() {
            return Ok(guard.access_token.clone());
        }
        let refreshed = self.client.refresh(&guard.refresh_token).await?;
        *guard = refreshed.clone();
        drop(guard);
        let mut store = self.token_store.lock().await;
        if let Err(e) = store.set(OAuthProvider::Google.store_key(), refreshed.clone()) {
            tracing::error!("GDrive: failed to persist refreshed tokens: {e}");
        }
        Ok(refreshed.access_token)
    }

    /// Returns the enigma-chunks folder ID, finding or creating it on first use.
    async fn ensure_folder(&self) -> anyhow::Result<String> {
        {
            let guard = self.folder_id.read().await;
            if let Some(id) = guard.as_ref() {
                return Ok(id.clone());
            }
        }
        let mut guard = self.folder_id.write().await;
        if let Some(id) = guard.as_ref() {
            return Ok(id.clone());
        }
        let token = self.access_token().await?;
        // Look up the folder.
        let q = format!("name='{FOLDER_NAME}' and mimeType='{FOLDER_MIME}' and trashed=false");
        let list: serde_json::Value = self
            .http
            .get(format!("{DRIVE_BASE}/files"))
            .bearer_auth(&token)
            .query(&[
                ("q", q.as_str()),
                ("spaces", "drive"),
                ("fields", "files(id)"),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let id = if let Some(files) = list.get("files").and_then(|v| v.as_array()) {
            if let Some(first) = files.first() {
                first
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            } else {
                None
            }
        } else {
            None
        };

        let folder_id = match id {
            Some(id) => id,
            None => {
                // Create the folder.
                let body = serde_json::json!({
                    "name": FOLDER_NAME,
                    "mimeType": FOLDER_MIME,
                });
                let created: serde_json::Value = self
                    .http
                    .post(format!("{DRIVE_BASE}/files"))
                    .bearer_auth(&token)
                    .json(&body)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                created
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Drive: folder create returned no id"))?
                    .to_string()
            }
        };
        *guard = Some(folder_id.clone());
        Ok(folder_id)
    }

    /// Populate the file_cache from a paginated list of all files in the folder.
    async fn ensure_cache_populated(&self) -> anyhow::Result<()> {
        {
            let g = self.cache_populated.read().await;
            if *g {
                return Ok(());
            }
        }
        let mut populated = self.cache_populated.write().await;
        if *populated {
            return Ok(());
        }
        let folder_id = self.ensure_folder().await?;
        let token = self.access_token().await?;
        let mut cache = self.file_cache.write().await;
        let mut page_token: Option<String> = None;
        let q = format!("'{folder_id}' in parents and trashed=false");
        loop {
            let mut query: Vec<(&str, String)> = vec![
                ("q", q.clone()),
                ("fields", "nextPageToken,files(id,name)".to_string()),
                ("pageSize", "1000".to_string()),
            ];
            if let Some(tok) = &page_token {
                query.push(("pageToken", tok.clone()));
            }
            let resp: serde_json::Value = self
                .http
                .get(format!("{DRIVE_BASE}/files"))
                .bearer_auth(&token)
                .query(&query)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            if let Some(files) = resp.get("files").and_then(|v| v.as_array()) {
                for f in files {
                    if let (Some(id), Some(name)) = (
                        f.get("id").and_then(|v| v.as_str()),
                        f.get("name").and_then(|v| v.as_str()),
                    ) {
                        cache.insert(name.to_string(), id.to_string());
                    }
                }
            }
            page_token = resp
                .get("nextPageToken")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            if page_token.is_none() {
                break;
            }
        }
        *populated = true;
        Ok(())
    }

    /// Look up a file id by chunk key, populating the cache on first miss.
    async fn lookup_id(&self, name: &str) -> anyhow::Result<Option<String>> {
        // Fast path: cache hit.
        {
            let g = self.file_cache.read().await;
            if let Some(id) = g.get(name) {
                return Ok(Some(id.clone()));
            }
        }
        // Otherwise populate the full cache and try again.
        self.ensure_cache_populated().await?;
        let g = self.file_cache.read().await;
        Ok(g.get(name).cloned())
    }

    fn encode_name(key: &str) -> String {
        // Drive does not have folder paths; flatten the chunk key by
        // replacing `/` with `_`. Hex chunk keys never contain `_`, so this
        // round-trip is unambiguous.
        key.replace('/', "_")
    }
}

impl GDriveStorageProvider {
    /// Google Drive simple/multipart uploads are limited to 5 MiB.
    const MULTIPART_LIMIT_BYTES: usize = 5 * 1024 * 1024;

    async fn resumable_upload(
        &self,
        token: &str,
        init_url: &str,
        method: reqwest::Method,
        metadata: Option<&serde_json::Value>,
        data: &[u8],
    ) -> anyhow::Result<Option<String>> {
        let mut init_req = self
            .http
            .request(method, init_url)
            .bearer_auth(token)
            .header("X-Upload-Content-Type", "application/octet-stream")
            .header("X-Upload-Content-Length", data.len().to_string());

        if let Some(meta) = metadata {
            init_req = init_req.json(meta);
        }

        let init_resp = init_req.send().await?;
        if !init_resp.status().is_success() {
            let status = init_resp.status();
            let text = init_resp.text().await.unwrap_or_default();
            anyhow::bail!("Drive resumable upload init failed ({status}): {text}");
        }

        let session_uri = init_resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| anyhow::anyhow!("Drive resumable init missing Location header"))?
            .to_string();

        let put_resp = self
            .http
            .put(&session_uri)
            .header("Content-Type", "application/octet-stream")
            .header("Content-Length", data.len().to_string())
            .body(data.to_vec())
            .send()
            .await?;

        if !put_resp.status().is_success() {
            let status = put_resp.status();
            let text = put_resp.text().await.unwrap_or_default();
            anyhow::bail!("Drive resumable upload PUT failed ({status}): {text}");
        }

        let body: serde_json::Value = put_resp.json().await.unwrap_or_default();
        Ok(body.get("id").and_then(|v| v.as_str()).map(String::from))
    }
}

#[async_trait]
impl StorageProvider for GDriveStorageProvider {
    async fn upload_chunk(&self, key: &str, data: &[u8]) -> anyhow::Result<()> {
        let name = Self::encode_name(key);
        let folder_id = self.ensure_folder().await?;
        let token = self.access_token().await?;

        // If a file with this name already exists, update its content.
        if let Some(existing_id) = self.lookup_id(&name).await? {
            if data.len() > Self::MULTIPART_LIMIT_BYTES {
                let url = format!("{UPLOAD_BASE}/files/{existing_id}?uploadType=resumable");
                self.resumable_upload(&token, &url, reqwest::Method::PATCH, None, data)
                    .await?;
                return Ok(());
            }
            let url = format!("{UPLOAD_BASE}/files/{existing_id}?uploadType=media");
            let resp = self
                .http
                .patch(&url)
                .bearer_auth(&token)
                .header("Content-Type", "application/octet-stream")
                .body(data.to_vec())
                .send()
                .await?;
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                anyhow::bail!("Drive PATCH {existing_id} failed ({status}): {text}");
            }
            return Ok(());
        }

        let metadata = serde_json::json!({
            "name": name,
            "parents": [folder_id],
        });

        // Use resumable upload for chunks exceeding the 5 MiB multipart limit.
        if data.len() > Self::MULTIPART_LIMIT_BYTES {
            let url = format!("{UPLOAD_BASE}/files?uploadType=resumable");
            let new_id = self
                .resumable_upload(&token, &url, reqwest::Method::POST, Some(&metadata), data)
                .await?
                .ok_or_else(|| anyhow::anyhow!("Drive resumable upload returned no file id"))?;
            let mut cache = self.file_cache.write().await;
            cache.insert(name, new_id);
            return Ok(());
        }

        // New file <= 5 MiB: multipart upload (metadata + bytes in one request).
        let boundary = format!("enigma_{}", uuid_short());
        let mut body: Vec<u8> = Vec::with_capacity(data.len() + 512);
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(b"Content-Type: application/json; charset=UTF-8\r\n\r\n");
        body.extend_from_slice(serde_json::to_vec(&metadata)?.as_slice());
        body.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
        body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
        body.extend_from_slice(data);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let resp = self
            .http
            .post(format!("{UPLOAD_BASE}/files?uploadType=multipart"))
            .bearer_auth(&token)
            .header(
                "Content-Type",
                format!("multipart/related; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Drive multipart upload failed ({status}): {text}");
        }
        let created: serde_json::Value = resp.json().await?;
        let new_id = created
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Drive upload returned no file id"))?
            .to_string();
        let mut cache = self.file_cache.write().await;
        cache.insert(name, new_id);
        Ok(())
    }

    async fn download_chunk(&self, key: &str) -> anyhow::Result<Vec<u8>> {
        let name = Self::encode_name(key);
        let id = self
            .lookup_id(&name)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Drive: chunk {name} not found"))?;
        let token = self.access_token().await?;
        let resp = self
            .http
            .get(format!("{DRIVE_BASE}/files/{id}"))
            .bearer_auth(&token)
            .query(&[("alt", "media")])
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Drive GET {id} failed ({status}): {text}");
        }
        Ok(resp.bytes().await?.to_vec())
    }

    async fn delete_chunk(&self, key: &str) -> anyhow::Result<()> {
        let name = Self::encode_name(key);
        let id = match self.lookup_id(&name).await? {
            Some(id) => id,
            None => return Ok(()), // already absent
        };
        let token = self.access_token().await?;
        let resp = self
            .http
            .delete(format!("{DRIVE_BASE}/files/{id}"))
            .bearer_auth(&token)
            .send()
            .await?;
        let status = resp.status();
        if status.is_success() || status.as_u16() == 404 {
            let mut cache = self.file_cache.write().await;
            cache.remove(&name);
            Ok(())
        } else {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Drive DELETE {id} failed ({status}): {text}");
        }
    }

    async fn chunk_exists(&self, key: &str) -> anyhow::Result<bool> {
        let name = Self::encode_name(key);
        Ok(self.lookup_id(&name).await?.is_some())
    }

    async fn test_connection(&self) -> anyhow::Result<()> {
        let token = self.access_token().await?;
        let resp = self
            .http
            .get(format!("{DRIVE_BASE}/about"))
            .bearer_auth(&token)
            .query(&[("fields", "user")])
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Drive test_connection failed ({status}): {text}");
        }
        // Eagerly resolve the folder so that the first chunk upload doesn't
        // pay that latency.
        let _ = self.ensure_folder().await?;
        Ok(())
    }

    fn name(&self) -> &str {
        &self.name
    }
}

/// 8-byte uniqueness suffix for multipart boundaries — does not need to be
/// cryptographically strong; just non-colliding within a single request.
fn uuid_short() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_name_flattens_slashes() {
        assert_eq!(
            GDriveStorageProvider::encode_name("enigma/chunks/ab/cd/abcdef"),
            "enigma_chunks_ab_cd_abcdef"
        );
    }

    #[test]
    fn encode_name_is_idempotent_for_safe_names() {
        assert_eq!(
            GDriveStorageProvider::encode_name("enigma-manifest.enc"),
            "enigma-manifest.enc"
        );
    }

    #[test]
    fn uuid_short_is_16_hex_chars() {
        let s = uuid_short();
        assert_eq!(s.len(), 16);
        assert!(s.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
