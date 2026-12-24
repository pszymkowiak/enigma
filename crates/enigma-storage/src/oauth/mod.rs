//! OAuth2 device code flow + encrypted token persistence.
//!
//! Shared between the OneDrive (Microsoft Graph) and Google Drive backends.
//! User authenticates once in a browser via a short user code; refresh tokens
//! are stored AES-256-GCM-encrypted on disk and auto-refreshed before each call.

#![cfg(feature = "oauth")]

pub mod device_flow;
pub mod retry;
pub mod token_store;

pub use device_flow::{CachedToken, DeviceAuthorization, OAuthClient, OAuthError, TokenSet};
pub use retry::{RetryOutcome, parse_retry_after, with_retry};
pub use token_store::{TokenStore, TokenStoreError};

use serde::{Deserialize, Serialize};

/// Which OAuth provider — selects the right endpoint URLs and request shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OAuthProvider {
    /// Microsoft identity platform (works for personal MSA + AAD work/school).
    Microsoft,
    /// Google OAuth 2.0 (works for personal + Workspace accounts).
    Google,
}

impl OAuthProvider {
    /// Stable string used as the JSON key inside the encrypted token store.
    pub fn store_key(&self) -> &'static str {
        match self {
            OAuthProvider::Microsoft => "onedrive",
            OAuthProvider::Google => "gdrive",
        }
    }

    pub fn from_store_key(key: &str) -> Option<Self> {
        match key {
            "onedrive" => Some(OAuthProvider::Microsoft),
            "gdrive" => Some(OAuthProvider::Google),
            _ => None,
        }
    }

    pub(crate) fn device_auth_url(&self) -> &'static str {
        match self {
            OAuthProvider::Microsoft => {
                "https://login.microsoftonline.com/common/oauth2/v2.0/devicecode"
            }
            OAuthProvider::Google => "https://oauth2.googleapis.com/device/code",
        }
    }

    pub(crate) fn token_url(&self) -> &'static str {
        match self {
            OAuthProvider::Microsoft => {
                "https://login.microsoftonline.com/common/oauth2/v2.0/token"
            }
            OAuthProvider::Google => "https://oauth2.googleapis.com/token",
        }
    }

    /// Default scopes requested at login.
    pub fn default_scopes(&self) -> &'static str {
        match self {
            // AppFolder isolates Enigma to /Apps/Enigma/ in the user's OneDrive.
            // offline_access is required to receive a refresh_token.
            OAuthProvider::Microsoft => "Files.ReadWrite.AppFolder offline_access",
            // drive.file restricts the app to files/folders it created itself.
            OAuthProvider::Google => "https://www.googleapis.com/auth/drive.file",
        }
    }

    /// Google requires a client secret in device flow; Microsoft does not.
    pub fn requires_client_secret(&self) -> bool {
        matches!(self, OAuthProvider::Google)
    }
}
