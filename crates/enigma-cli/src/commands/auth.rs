//! `enigma auth` subcommand — OAuth2 device code login for OneDrive / Google Drive.
//!
//! On `login`, prints the verification URL + user code, optionally opens the
//! user's browser, then polls until the user grants access (or the device code
//! expires). Tokens are stored AES-256-GCM-encrypted in
//! `<config_dir>/oauth_tokens.enc` under the same passphrase as the keystore.

use anyhow::{Result, bail};
use std::path::Path;

use enigma_storage::oauth::{OAuthClient, OAuthProvider, TokenStore};

use super::providers::oauth_tokens_path;

fn parse_provider(name: &str) -> Result<OAuthProvider> {
    match name.to_lowercase().as_str() {
        "onedrive" | "one-drive" | "msgraph" => Ok(OAuthProvider::Microsoft),
        "gdrive" | "google-drive" | "googledrive" => Ok(OAuthProvider::Google),
        other => bail!(
            "Unknown provider '{other}'. Expected one of: onedrive, gdrive."
        ),
    }
}

pub async fn login(
    provider_name: &str,
    client_id: &str,
    client_secret: Option<&str>,
    base_dir: &Path,
    cli_passphrase: &Option<String>,
) -> Result<()> {
    let provider = parse_provider(provider_name)?;

    if provider.requires_client_secret() && client_secret.is_none() {
        bail!(
            "{:?} requires --client-secret (Google's device flow needs it even for public clients).",
            provider
        );
    }

    let passphrase = crate::get_passphrase(cli_passphrase)?;
    let path = oauth_tokens_path(base_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut store = TokenStore::open_or_create(&path, &passphrase)?;

    let client = OAuthClient::new(
        provider,
        client_id.to_string(),
        client_secret.map(|s| s.to_string()),
    );

    println!("Starting {} device flow…", provider_name);
    let auth = client.start_device_flow().await?;

    // Display the code + URL to the user.
    let url = auth
        .verification_uri_complete
        .clone()
        .unwrap_or_else(|| auth.verification_uri.clone());
    println!();
    println!("  1. Open this URL in a browser:");
    println!("       {}", auth.verification_uri);
    println!();
    println!("  2. Enter this code when prompted:");
    println!("       {}", auth.user_code);
    println!();
    if let Some(msg) = &auth.message {
        println!("  ({msg})");
        println!();
    }

    // Best effort: open the browser. We open the verification_uri_complete if
    // available (saves the user from typing the code), otherwise the plain URI.
    #[cfg(feature = "browser-open")]
    {
        if let Err(e) = webbrowser::open(&url) {
            tracing::debug!("Could not open browser: {e}");
        }
    }
    #[cfg(not(feature = "browser-open"))]
    let _ = url;

    println!(
        "Waiting for authorization (this code expires in {}s)…",
        auth.expires_in
    );

    let tokens = client
        .poll_for_token(&auth.device_code, auth.interval, auth.expires_in)
        .await?;

    store.set(provider.store_key(), tokens)?;
    println!();
    println!("✓ Logged in. Tokens saved to {}.", path.display());
    println!();
    println!("Add this to your TOML config to use the provider:");
    println!();
    println!("  [[providers]]");
    println!("  name = \"my-{provider_name}\"");
    println!("  type = \"{provider_name}\"");
    println!("  bucket = \"\"");
    Ok(())
}

pub async fn status(base_dir: &Path, cli_passphrase: &Option<String>) -> Result<()> {
    let path = oauth_tokens_path(base_dir);
    if !path.exists() {
        println!("No OAuth tokens stored yet ({}).", path.display());
        return Ok(());
    }
    let passphrase = crate::get_passphrase(cli_passphrase)?;
    let store = TokenStore::open_or_create(&path, &passphrase)?;
    let providers = store.providers();
    if providers.is_empty() {
        println!("Token store opened but is empty.");
        return Ok(());
    }
    println!("OAuth login status:");
    for key in providers {
        if let Some(tokens) = store.get(&key) {
            let when = tokens.expires_at;
            let now = chrono::Utc::now();
            let state = if tokens.is_expired() {
                "access token expired (will refresh on next use)"
            } else {
                "valid"
            };
            let remaining = (when - now).num_minutes();
            println!(
                "  {key}: {state} — access token expires {when} ({remaining} min)"
            );
            println!(
                "    client_id={} scope={}",
                tokens.client_id, tokens.scope
            );
        }
    }
    Ok(())
}

pub async fn logout(
    provider_name: &str,
    base_dir: &Path,
    cli_passphrase: &Option<String>,
) -> Result<()> {
    let provider = parse_provider(provider_name)?;
    let path = oauth_tokens_path(base_dir);
    if !path.exists() {
        println!("No OAuth tokens to remove.");
        return Ok(());
    }
    let passphrase = crate::get_passphrase(cli_passphrase)?;
    let mut store = TokenStore::open_or_create(&path, &passphrase)?;
    let removed = store.remove(provider.store_key())?;
    if removed {
        println!("✓ Removed OAuth tokens for {provider_name}.");
    } else {
        println!("No tokens were stored for {provider_name}.");
    }
    Ok(())
}
