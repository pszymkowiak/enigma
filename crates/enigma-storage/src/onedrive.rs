//! OneDrive storage backend via Microsoft Graph + OAuth2 device code flow.
//!
//! Chunks are stored under the app's isolated folder at `/Apps/Enigma/` (via
//! the `Files.ReadWrite.AppFolder` scope), which means Enigma cannot see or
//! touch the rest of the user's OneDrive. Chunk keys with `/` separators
//! become OneDrive subfolders naturally.
//!
//! Reference: https://learn.microsoft.com/en-us/onedrive/developer/rest-api/

#![cfg(feature = "onedrive")]

use async_trait::async_trait;
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::oauth::retry::{RetryOutcome, parse_retry_after};
use crate::oauth::{OAuthClient, OAuthError, OAuthProvider, TokenSet, TokenStore, with_retry};
use crate::provider::StorageProvider;

const GRAPH_BASE: &str = "https://graph.microsoft.com/v1.0";
/// 4 MiB — the inline-upload threshold. Files larger than this must use an
/// upload session.
const INLINE_UPLOAD_LIMIT: usize = 4 * 1024 * 1024;
/// 10 MiB per upload-session segment (must be a multiple of 320 KiB and ≤ 60 MiB).
const SESSION_CHUNK_SIZE: usize = 10 * 1024 * 1024;

pub struct OneDriveStorageProvider {
    http: reqwest::Client,
    client: OAuthClient,
    tokens: Arc<tokio::sync::RwLock<TokenSet>>,
    token_store: Arc<Mutex<TokenStore>>,
    name: String,
}

impl OneDriveStorageProvider {
    /// Build a OneDrive provider from a token store already holding a valid
    /// refresh token for the "onedrive" key.
    pub fn from_store(
        name: &str,
        token_store: Arc<Mutex<TokenStore>>,
        tokens: TokenSet,
    ) -> anyhow::Result<Self> {
        let client = OAuthClient::new(
            OAuthProvider::Microsoft,
            tokens.client_id.clone(),
            tokens.client_secret.clone(),
        );
        let http = reqwest::Client::builder()
            .user_agent(concat!("enigma/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            client,
            tokens: Arc::new(tokio::sync::RwLock::new(tokens)),
            token_store,
            name: name.to_string(),
        })
    }

    /// Returns a current access token, refreshing + persisting if needed.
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
        // Persist the new tokens. A persistence failure is logged but does
        // not abort the request — the access token in memory is still valid.
        let mut store = self.token_store.lock().await;
        if let Err(e) = store.set(OAuthProvider::Microsoft.store_key(), refreshed.clone()) {
            tracing::error!("OneDrive: failed to persist refreshed tokens: {e}");
        }
        Ok(refreshed.access_token)
    }

    fn graph_url(path: &str) -> String {
        let encoded = encode_path(path);
        format!("{GRAPH_BASE}/me/drive/special/approot:/{encoded}:")
    }

    /// Inline upload (<= 4 MiB). Uses PUT to the content endpoint.
    async fn upload_inline(&self, path: &str, data: &[u8]) -> anyhow::Result<()> {
        let token = self.access_token().await?;
        let url = format!("{}/content", Self::graph_url(path));
        with_retry(3, "onedrive.upload_inline", |_attempt| async {
            let resp = self
                .http
                .put(&url)
                .bearer_auth(&token)
                .header("Content-Type", "application/octet-stream")
                .body(data.to_vec())
                .send()
                .await;
            classify(resp).await
        })
        .await?;
        Ok(())
    }

    /// Upload session (> 4 MiB). Creates a session then PUTs chunks.
    async fn upload_session(&self, path: &str, data: &[u8]) -> anyhow::Result<()> {
        let token = self.access_token().await?;
        let url = format!("{}/createUploadSession", Self::graph_url(path));

        // 1. Create session.
        let create_body = serde_json::json!({
            "item": {
                "@microsoft.graph.conflictBehavior": "replace",
            }
        });
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&token)
            .json(&create_body)
            .send()
            .await?
            .error_for_status()?;
        let body: serde_json::Value = resp.json().await?;
        let upload_url = body
            .get("uploadUrl")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("OneDrive createUploadSession: no uploadUrl"))?
            .to_string();

        // 2. PUT chunks. No bearer auth on the uploadUrl (it's pre-signed).
        let total = data.len();
        let mut offset = 0usize;
        while offset < total {
            let end = (offset + SESSION_CHUNK_SIZE).min(total);
            let chunk = &data[offset..end];
            let content_range = format!("bytes {}-{}/{}", offset, end - 1, total);
            let r = self
                .http
                .put(&upload_url)
                .header("Content-Length", chunk.len().to_string())
                .header("Content-Range", content_range)
                .body(chunk.to_vec())
                .send()
                .await?;
            if !r.status().is_success() {
                let status = r.status();
                let text = r.text().await.unwrap_or_default();
                anyhow::bail!("OneDrive upload session chunk failed ({status}): {text}");
            }
            offset = end;
        }
        Ok(())
    }
}

#[async_trait]
impl StorageProvider for OneDriveStorageProvider {
    async fn upload_chunk(&self, key: &str, data: &[u8]) -> anyhow::Result<()> {
        if data.len() <= INLINE_UPLOAD_LIMIT {
            self.upload_inline(key, data).await
        } else {
            self.upload_session(key, data).await
        }
    }

    async fn download_chunk(&self, key: &str) -> anyhow::Result<Vec<u8>> {
        let token = self.access_token().await?;
        let url = format!("{}/content", Self::graph_url(key));
        let bytes = with_retry(3, "onedrive.download", |_attempt| async {
            let resp = self.http.get(&url).bearer_auth(&token).send().await;
            match resp {
                Ok(r) if r.status().is_success() => match r.bytes().await {
                    Ok(b) => RetryOutcome::Ok(b.to_vec()),
                    Err(e) => RetryOutcome::Retry {
                        error: anyhow::Error::from(e),
                        after: None,
                    },
                },
                Ok(r) => {
                    let status = r.status();
                    let retry_after = r
                        .headers()
                        .get("Retry-After")
                        .and_then(|h| h.to_str().ok())
                        .and_then(parse_retry_after);
                    let text = r.text().await.unwrap_or_default();
                    let err = anyhow::anyhow!("OneDrive GET {url} -> {status}: {text}");
                    if status.as_u16() == 429 || status.is_server_error() {
                        RetryOutcome::Retry {
                            error: err,
                            after: retry_after,
                        }
                    } else {
                        RetryOutcome::Fatal(err)
                    }
                }
                Err(e) => RetryOutcome::Retry {
                    error: anyhow::Error::from(e),
                    after: None,
                },
            }
        })
        .await?;
        Ok(bytes)
    }

    async fn delete_chunk(&self, key: &str) -> anyhow::Result<()> {
        let token = self.access_token().await?;
        let url = Self::graph_url(key);
        let resp = self.http.delete(&url).bearer_auth(&token).send().await?;
        if resp.status().is_success() || resp.status().as_u16() == 404 {
            Ok(())
        } else {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("OneDrive DELETE failed ({status}): {text}");
        }
    }

    async fn chunk_exists(&self, key: &str) -> anyhow::Result<bool> {
        let token = self.access_token().await?;
        let url = Self::graph_url(key);
        let resp = self.http.get(&url).bearer_auth(&token).send().await?;
        match resp.status().as_u16() {
            200 => Ok(true),
            404 => Ok(false),
            s => {
                let text = resp.text().await.unwrap_or_default();
                anyhow::bail!("OneDrive HEAD-equivalent GET failed ({s}): {text}");
            }
        }
    }

    async fn test_connection(&self) -> anyhow::Result<()> {
        let token = self.access_token().await?;
        // GET /me/drive returns the drive metadata; cheap and a clear auth check.
        let resp = self
            .http
            .get(format!("{GRAPH_BASE}/me/drive"))
            .bearer_auth(&token)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("OneDrive test_connection failed ({status}): {text}");
        }
        Ok(())
    }

    fn name(&self) -> &str {
        &self.name
    }
}

/// URL-encode a path while keeping `/` as a path separator. Graph's
/// `:/{path}:/` syntax preserves slashes as folder boundaries, so we only
/// encode each segment.
fn encode_path(path: &str) -> String {
    path.split('/')
        .map(|seg| urlencoding::encode(seg).into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Classify a reqwest response for use with `with_retry`.
async fn classify(
    resp: Result<reqwest::Response, reqwest::Error>,
) -> RetryOutcome<(), anyhow::Error> {
    match resp {
        Ok(r) if r.status().is_success() => RetryOutcome::Ok(()),
        Ok(r) => {
            let status = r.status();
            let retry_after = r
                .headers()
                .get("Retry-After")
                .and_then(|h| h.to_str().ok())
                .and_then(parse_retry_after);
            let text = r.text().await.unwrap_or_default();
            let err = anyhow::anyhow!("HTTP {status}: {text}");
            if status.as_u16() == 429 || status.is_server_error() {
                RetryOutcome::Retry {
                    error: err,
                    after: retry_after,
                }
            } else {
                RetryOutcome::Fatal(err)
            }
        }
        Err(e) => RetryOutcome::Retry {
            error: anyhow::Error::from(e),
            after: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_keeps_slashes() {
        assert_eq!(
            encode_path("enigma/chunks/ab/cd/abcdef1234"),
            "enigma/chunks/ab/cd/abcdef1234"
        );
    }

    #[test]
    fn encode_escapes_unsafe() {
        let s = encode_path("foo bar/baz?qux");
        assert!(s.contains("foo%20bar"), "got: {s}");
        assert!(s.contains("baz%3Fqux"), "got: {s}");
    }
}
