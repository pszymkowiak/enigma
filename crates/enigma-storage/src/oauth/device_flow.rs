use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;
use tokio::sync::RwLock;

use super::OAuthProvider;

#[derive(Debug, Error)]
pub enum OAuthError {
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("oauth server returned {status}: {body}")]
    Server { status: u16, body: String },
    #[error("device flow timed out (user did not complete authorization)")]
    Timeout,
    #[error("user denied access")]
    AccessDenied,
    #[error("refresh token is invalid or expired — re-run `enigma auth login`")]
    RefreshExpired,
    #[error("response missing field: {0}")]
    MissingField(&'static str),
}

/// Result of the initial device-code request: what to show the user.
#[derive(Debug, Clone)]
pub struct DeviceAuthorization {
    pub user_code: String,
    pub verification_uri: String,
    /// Some providers include a complete URL with the code embedded.
    pub verification_uri_complete: Option<String>,
    pub device_code: String,
    pub expires_in: u64,
    pub interval: u64,
    /// A human-readable message from the IdP, if provided.
    pub message: Option<String>,
}

/// Access + refresh token pair returned after successful device flow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: DateTime<Utc>,
    pub client_id: String,
    /// Stored so refresh can use it (Google requires it).
    #[serde(default)]
    pub client_secret: Option<String>,
    pub scope: String,
}

impl TokenSet {
    /// Treat tokens as "about to expire" 60s before their stated expiry, so
    /// we refresh proactively rather than racing the network.
    pub fn is_expired(&self) -> bool {
        Utc::now() >= self.expires_at - Duration::seconds(60)
    }
}

#[derive(Deserialize)]
struct DeviceAuthResponse {
    device_code: String,
    user_code: String,
    // Microsoft returns `verification_uri`; Google returns `verification_url`.
    #[serde(default)]
    verification_uri: Option<String>,
    #[serde(default)]
    verification_url: Option<String>,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    expires_in: u64,
    interval: u64,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    expires_in: i64,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Deserialize)]
struct TokenError {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

/// HTTP client wrapping device flow + refresh for a given (provider, client_id) pair.
#[derive(Clone)]
pub struct OAuthClient {
    http: reqwest::Client,
    provider: OAuthProvider,
    client_id: String,
    client_secret: Option<String>,
    /// Override URLs for tests; `None` in production uses provider defaults.
    endpoints_override: Option<(String, String)>,
}

impl OAuthClient {
    pub fn new(provider: OAuthProvider, client_id: String, client_secret: Option<String>) -> Self {
        if provider.requires_client_secret() && client_secret.is_none() {
            tracing::warn!(
                "OAuth provider {:?} usually requires a client_secret; device flow will likely fail",
                provider
            );
        }
        let http = reqwest::Client::builder()
            .user_agent(concat!("enigma/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("reqwest client should build with default config");
        Self {
            http,
            provider,
            client_id,
            client_secret,
            endpoints_override: None,
        }
    }

    /// Construct a client with explicit endpoint URLs — used by tests with wiremock.
    pub fn with_endpoints(
        provider: OAuthProvider,
        client_id: String,
        client_secret: Option<String>,
        device_auth_url: String,
        token_url: String,
    ) -> Self {
        let mut s = Self::new(provider, client_id, client_secret);
        s.endpoints_override = Some((device_auth_url, token_url));
        s
    }

    pub fn provider(&self) -> OAuthProvider {
        self.provider
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn client_secret(&self) -> Option<&str> {
        self.client_secret.as_deref()
    }

    fn device_auth_url(&self) -> String {
        if let Some((url, _)) = &self.endpoints_override {
            return url.clone();
        }
        self.provider.device_auth_url().to_string()
    }

    fn token_url(&self) -> String {
        if let Some((_, url)) = &self.endpoints_override {
            return url.clone();
        }
        self.provider.token_url().to_string()
    }

    /// Start the device flow. Returns codes/URLs to display to the user.
    pub async fn start_device_flow(&self) -> Result<DeviceAuthorization, OAuthError> {
        let mut form = vec![
            ("client_id", self.client_id.as_str()),
            ("scope", self.provider.default_scopes()),
        ];
        // Microsoft uses tenant-specific endpoints; Google ignores tenant.
        // No tenant param needed on form — already baked in URL.

        // Google requires the client_id in the body too (which we already have).
        let _ = &mut form; // keep mutable shape if we later add tenant overrides

        let resp = self
            .http
            .post(self.device_auth_url())
            .form(&form)
            .send()
            .await?;

        let status = resp.status();
        let body = resp.text().await?;
        if !status.is_success() {
            return Err(OAuthError::Server {
                status: status.as_u16(),
                body,
            });
        }
        let parsed: DeviceAuthResponse =
            serde_json::from_str(&body).map_err(|_| OAuthError::Server {
                status: status.as_u16(),
                body,
            })?;

        let verification_uri = parsed
            .verification_uri
            .or(parsed.verification_url)
            .ok_or(OAuthError::MissingField("verification_uri/verification_url"))?;

        Ok(DeviceAuthorization {
            user_code: parsed.user_code,
            verification_uri,
            verification_uri_complete: parsed.verification_uri_complete,
            device_code: parsed.device_code,
            expires_in: parsed.expires_in,
            interval: parsed.interval,
            message: parsed.message,
        })
    }

    /// Poll the token endpoint until the user completes authorization or the
    /// device code expires. Honors `slow_down` by doubling the interval.
    pub async fn poll_for_token(
        &self,
        device_code: &str,
        initial_interval: u64,
        expires_in: u64,
    ) -> Result<TokenSet, OAuthError> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(expires_in);
        let mut interval = std::time::Duration::from_secs(initial_interval.max(1));

        loop {
            if std::time::Instant::now() >= deadline {
                return Err(OAuthError::Timeout);
            }
            tokio::time::sleep(interval).await;

            let mut form: Vec<(&str, &str)> = vec![
                ("client_id", self.client_id.as_str()),
                ("device_code", device_code),
                (
                    "grant_type",
                    "urn:ietf:params:oauth:grant-type:device_code",
                ),
            ];
            if let Some(secret) = &self.client_secret {
                form.push(("client_secret", secret.as_str()));
            }

            let resp = self.http.post(self.token_url()).form(&form).send().await?;
            let status = resp.status();
            let body = resp.text().await?;

            if status.is_success() {
                let parsed: TokenResponse =
                    serde_json::from_str(&body).map_err(|_| OAuthError::Server {
                        status: status.as_u16(),
                        body: body.clone(),
                    })?;
                let refresh = parsed
                    .refresh_token
                    .ok_or(OAuthError::MissingField("refresh_token"))?;
                return Ok(TokenSet {
                    access_token: parsed.access_token,
                    refresh_token: refresh,
                    expires_at: Utc::now() + Duration::seconds(parsed.expires_in),
                    client_id: self.client_id.clone(),
                    client_secret: self.client_secret.clone(),
                    scope: parsed
                        .scope
                        .unwrap_or_else(|| self.provider.default_scopes().to_string()),
                });
            }

            // Both Microsoft and Google return 400 with a JSON `error` field
            // for the polling control states.
            if let Ok(err) = serde_json::from_str::<TokenError>(&body) {
                match err.error.as_str() {
                    "authorization_pending" => continue,
                    "slow_down" => {
                        interval += std::time::Duration::from_secs(5);
                        continue;
                    }
                    "expired_token" => return Err(OAuthError::Timeout),
                    "access_denied" => return Err(OAuthError::AccessDenied),
                    _ => {
                        return Err(OAuthError::Server {
                            status: status.as_u16(),
                            body: err
                                .error_description
                                .unwrap_or_else(|| err.error.clone()),
                        });
                    }
                }
            }

            return Err(OAuthError::Server {
                status: status.as_u16(),
                body,
            });
        }
    }

    /// Exchange a refresh token for a new access token (and possibly a new
    /// refresh token, which we persist if present).
    pub async fn refresh(&self, refresh_token: &str) -> Result<TokenSet, OAuthError> {
        let mut form: Vec<(&str, &str)> = vec![
            ("client_id", self.client_id.as_str()),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
            ("scope", self.provider.default_scopes()),
        ];
        if let Some(secret) = &self.client_secret {
            form.push(("client_secret", secret.as_str()));
        }

        let resp = self.http.post(self.token_url()).form(&form).send().await?;
        let status = resp.status();
        let body = resp.text().await?;
        if !status.is_success() {
            if body.contains("invalid_grant") {
                return Err(OAuthError::RefreshExpired);
            }
            return Err(OAuthError::Server {
                status: status.as_u16(),
                body,
            });
        }
        let parsed: TokenResponse =
            serde_json::from_str(&body).map_err(|_| OAuthError::Server {
                status: status.as_u16(),
                body: body.clone(),
            })?;
        // Microsoft always returns a new refresh_token; Google sometimes omits it
        // (keep the existing one in that case).
        let refresh = parsed
            .refresh_token
            .unwrap_or_else(|| refresh_token.to_string());

        Ok(TokenSet {
            access_token: parsed.access_token,
            refresh_token: refresh,
            expires_at: Utc::now() + Duration::seconds(parsed.expires_in),
            client_id: self.client_id.clone(),
            client_secret: self.client_secret.clone(),
            scope: parsed
                .scope
                .unwrap_or_else(|| self.provider.default_scopes().to_string()),
        })
    }
}

/// Cached, refresh-on-demand access token wrapper used by the storage backends.
#[derive(Clone)]
pub struct CachedToken {
    inner: Arc<RwLock<TokenSet>>,
    client: OAuthClient,
}

impl CachedToken {
    pub fn new(client: OAuthClient, initial: TokenSet) -> Self {
        Self {
            inner: Arc::new(RwLock::new(initial)),
            client,
        }
    }

    /// Returns a valid access token, refreshing if needed. The refreshed
    /// TokenSet is written back through `on_refresh` so callers can persist it.
    pub async fn access_token<F, Fut>(&self, on_refresh: F) -> Result<String, OAuthError>
    where
        F: FnOnce(TokenSet) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        {
            let guard = self.inner.read().await;
            if !guard.is_expired() {
                return Ok(guard.access_token.clone());
            }
        }
        // Drop read lock before acquiring write.
        let mut guard = self.inner.write().await;
        // Double-check after acquiring write lock (another task may have refreshed).
        if !guard.is_expired() {
            return Ok(guard.access_token.clone());
        }
        let refreshed = self.client.refresh(&guard.refresh_token).await?;
        *guard = refreshed.clone();
        drop(guard);
        on_refresh(refreshed.clone()).await;
        Ok(refreshed.access_token)
    }
}
