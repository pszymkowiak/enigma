use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use enigma_core::config::ProviderConfig;
use enigma_core::manifest::ManifestDb;
use enigma_core::types::ProviderType;
use enigma_storage::local::LocalStorageProvider;
use enigma_storage::provider::StorageProvider;
use enigma_storage::s3::S3StorageProvider;

#[cfg(feature = "gdrive")]
use enigma_storage::gdrive::GDriveStorageProvider;
#[cfg(any(feature = "onedrive", feature = "gdrive"))]
use enigma_storage::oauth::{OAuthProvider, TokenStore};
#[cfg(feature = "onedrive")]
use enigma_storage::onedrive::OneDriveStorageProvider;

/// Default location of the encrypted OAuth token store inside the user's
/// Enigma config dir. Created by `enigma auth login`.
pub fn oauth_tokens_path(base_dir: &Path) -> std::path::PathBuf {
    base_dir.join("oauth_tokens.enc")
}

#[cfg(any(feature = "onedrive", feature = "gdrive"))]
fn open_oauth_store(
    base_dir: &Path,
    passphrase: Option<&str>,
) -> anyhow::Result<Arc<tokio::sync::Mutex<TokenStore>>> {
    let pp = passphrase.ok_or_else(|| {
        anyhow::anyhow!(
            "An OAuth provider (onedrive/gdrive) requires a passphrase to unlock \
             the encrypted token store; rerun with a passphrase or set ENIGMA_PASSPHRASE."
        )
    })?;
    let path = oauth_tokens_path(base_dir);
    if !path.exists() {
        anyhow::bail!(
            "No OAuth token store found at {} — run `enigma auth login <provider>` first.",
            path.display()
        );
    }
    let store = TokenStore::open_or_create(&path, pp)?;
    Ok(Arc::new(tokio::sync::Mutex::new(store)))
}

/// Initialize storage providers from config, register them in the DB, and test connections.
///
/// `passphrase` is required if any OAuth-based provider (onedrive, gdrive) is
/// configured, to unlock the encrypted token store. For non-OAuth providers
/// it can be `None`.
pub async fn init_providers(
    provider_configs: &[ProviderConfig],
    db: &ManifestDb,
    base_dir: &Path,
    passphrase: Option<&str>,
) -> anyhow::Result<HashMap<i64, Box<dyn StorageProvider>>> {
    let mut storage_providers: HashMap<i64, Box<dyn StorageProvider>> = HashMap::new();

    // Open the OAuth store lazily — only if at least one OAuth provider is configured.
    #[cfg(any(feature = "onedrive", feature = "gdrive"))]
    let oauth_store = if provider_configs.iter().any(|p| {
        matches!(
            p.provider_type,
            ProviderType::Onedrive | ProviderType::Gdrive
        )
    }) {
        Some(open_oauth_store(base_dir, passphrase)?)
    } else {
        None
    };
    #[cfg(not(any(feature = "onedrive", feature = "gdrive")))]
    {
        // Silence unused-var warnings when both features are off.
        let _ = (base_dir, passphrase);
    }

    for pc in provider_configs {
        let existing = db.list_providers()?;
        let pid = match existing.iter().find(|p| p.name == pc.name) {
            Some(p) => p.id,
            None => db.insert_provider(
                &pc.name,
                pc.provider_type,
                &pc.bucket,
                pc.region.as_deref(),
                pc.weight,
            )?,
        };

        let provider: Box<dyn StorageProvider> = match pc.provider_type {
            ProviderType::Local => {
                Box::new(LocalStorageProvider::new(Path::new(&pc.bucket), &pc.name)?)
            }
            ProviderType::S3 => {
                Box::new(S3StorageProvider::new(&pc.bucket, pc.region.as_deref(), &pc.name).await?)
            }
            ProviderType::S3Compatible => {
                let endpoint = pc.endpoint_url.as_deref().ok_or_else(|| {
                    anyhow::anyhow!(
                        "Provider '{}': S3Compatible requires 'endpoint_url'",
                        pc.name
                    )
                })?;
                Box::new(
                    S3StorageProvider::s3_compatible(
                        &pc.bucket,
                        endpoint,
                        pc.region.as_deref(),
                        &pc.name,
                        pc.access_key.as_deref(),
                        pc.secret_key.as_deref(),
                    )
                    .await?,
                )
            }
            ProviderType::Azure => {
                anyhow::bail!(
                    "Azure provider '{}' not yet wired in CLI — coming soon.",
                    pc.name
                );
            }
            ProviderType::Gcs => {
                anyhow::bail!(
                    "GCS provider '{}' not yet wired in CLI — coming soon.",
                    pc.name
                );
            }
            #[cfg(feature = "onedrive")]
            ProviderType::Onedrive => {
                let store = oauth_store.as_ref().expect("OAuth store opened above");
                let tokens = {
                    let s = store.lock().await;
                    s.get(OAuthProvider::Microsoft.store_key())
                        .cloned()
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "OneDrive provider '{}' configured but no OAuth tokens — run `enigma auth login onedrive`.",
                                pc.name
                            )
                        })?
                };
                Box::new(OneDriveStorageProvider::from_store(
                    &pc.name,
                    Arc::clone(store),
                    tokens,
                )?)
            }
            #[cfg(not(feature = "onedrive"))]
            ProviderType::Onedrive => {
                anyhow::bail!(
                    "OneDrive provider '{}' requires building enigma-storage with the `onedrive` feature.",
                    pc.name
                );
            }
            #[cfg(feature = "gdrive")]
            ProviderType::Gdrive => {
                let store = oauth_store.as_ref().expect("OAuth store opened above");
                let tokens = {
                    let s = store.lock().await;
                    s.get(OAuthProvider::Google.store_key())
                        .cloned()
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "Google Drive provider '{}' configured but no OAuth tokens — run `enigma auth login gdrive`.",
                                pc.name
                            )
                        })?
                };
                Box::new(GDriveStorageProvider::from_store(
                    &pc.name,
                    Arc::clone(store),
                    tokens,
                )?)
            }
            #[cfg(not(feature = "gdrive"))]
            ProviderType::Gdrive => {
                anyhow::bail!(
                    "Google Drive provider '{}' requires building enigma-storage with the `gdrive` feature.",
                    pc.name
                );
            }
        };

        provider.test_connection().await?;
        storage_providers.insert(pid, provider);
    }

    Ok(storage_providers)
}
