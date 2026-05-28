//! Tauri command handlers exposed to the Svelte frontend.
//!
//! These commands wrap the same `enigma-core` / `enigma-storage` / `enigma-keys`
//! APIs that the `enigma` CLI uses, but receive the passphrase directly from the
//! UI instead of prompting through `rpassword`. Errors are stringified at this
//! boundary because Tauri requires `Serialize` for command return types.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::State;

use enigma_core::chunk::{CdcChunkEngine, ChunkEngine, FixedSizeChunkEngine};
use enigma_core::config::{EnigmaConfig, ProviderConfig};
use enigma_core::crypto::{decrypt_chunk, encrypt_chunk};
use enigma_core::dedup::compute_hash;
use enigma_core::distributor::Distributor;
use enigma_core::manifest::ManifestDb;
use enigma_core::types::{
    BackupRecord, ChunkHash, ChunkStrategy, DistributionStrategy, EncryptedChunk, KeyMaterial,
    ProviderType,
};
use enigma_storage::local::LocalStorageProvider;
use enigma_storage::provider::StorageProvider;
use enigma_storage::s3::S3StorageProvider;

use crate::state::AppState;

// ---------- DTOs (serializable for the frontend) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupInfo {
    pub id: String,
    pub source_path: String,
    pub status: String,
    pub total_files: u64,
    pub total_bytes: u64,
    pub total_chunks: u64,
    pub dedup_chunks: u64,
    pub created_at: String,
    pub completed_at: Option<String>,
}

impl From<BackupRecord> for BackupInfo {
    fn from(b: BackupRecord) -> Self {
        Self {
            id: b.id,
            source_path: b.source_path,
            status: b.status.to_string(),
            total_files: b.total_files,
            total_bytes: b.total_bytes,
            total_chunks: b.total_chunks,
            dedup_chunks: b.dedup_chunks,
            created_at: b.created_at,
            completed_at: b.completed_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfoDto {
    pub id: i64,
    pub name: String,
    pub provider_type: String,
    pub bucket: String,
    pub region: Option<String>,
    pub weight: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusInfo {
    pub latest: Option<BackupInfo>,
    pub providers: Vec<ProviderInfoDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigView {
    pub config_path: String,
    pub db_path: String,
    pub key_provider: String,
    pub keyfile_path: String,
    pub chunk_strategy: String,
    pub distribution: String,
    pub compression_enabled: bool,
    pub compression_level: i32,
    pub replication_factor: u32,
    pub providers: Vec<ProviderInfoDto>,
    pub raw_toml: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupResult {
    pub backup_id: String,
    pub files: u64,
    pub total_bytes: u64,
    pub total_chunks: u64,
    pub dedup_chunks: u64,
}

// ---------- helpers ----------

fn map_err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn provider_dto(p: &enigma_core::types::ProviderInfo) -> ProviderInfoDto {
    ProviderInfoDto {
        id: p.id,
        name: p.name.clone(),
        provider_type: p.provider_type.to_string(),
        bucket: p.bucket.clone(),
        region: p.region.clone(),
        weight: p.weight,
    }
}

/// Initialize storage providers from config (mirrors `enigma-cli`).
async fn init_providers(
    provider_configs: &[ProviderConfig],
    db: &ManifestDb,
) -> anyhow::Result<HashMap<i64, Box<dyn StorageProvider>>> {
    let mut storage_providers: HashMap<i64, Box<dyn StorageProvider>> = HashMap::new();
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
            ProviderType::S3 => Box::new(
                S3StorageProvider::new(&pc.bucket, pc.region.as_deref(), &pc.name).await?,
            ),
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
                anyhow::bail!("Azure provider not yet wired in GUI scaffold");
            }
            ProviderType::Gcs => {
                anyhow::bail!("GCS provider not yet wired in GUI scaffold");
            }
        };

        provider.test_connection().await?;
        storage_providers.insert(pid, provider);
    }
    Ok(storage_providers)
}

fn open_db(base_dir: &Path) -> anyhow::Result<ManifestDb> {
    let config_path = EnigmaConfig::default_path(base_dir);
    let config = EnigmaConfig::load(&config_path)?;
    let db = ManifestDb::open(Path::new(&config.enigma.db_path))?;
    Ok(db)
}

fn walk_files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    walk_recursive(dir, &mut files)?;
    files.sort();
    Ok(files)
}

fn walk_recursive(dir: &Path, files: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    if !dir.is_dir() {
        files.push(dir.to_path_buf());
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            walk_recursive(&path, files)?;
        } else if path.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

// ---------- Tauri commands ----------

/// Returns `true` once the config TOML + keyfile exist for the default base dir.
#[tauri::command]
pub fn enigma_is_initialized(state: State<AppState>) -> Result<bool, String> {
    let config_path = state.config_path();
    if !config_path.exists() {
        return Ok(false);
    }
    let cfg = EnigmaConfig::load(&config_path).map_err(map_err)?;
    if cfg.enigma.key_provider == "local" {
        Ok(Path::new(&cfg.enigma.keyfile_path).exists())
    } else {
        // External key provider: presence of config is enough to consider initialized.
        Ok(true)
    }
}

/// Initialize Enigma (creates base dir, default config, DB schema, local keyfile).
#[tauri::command]
pub fn enigma_init(passphrase: String, state: State<AppState>) -> Result<(), String> {
    let base_dir = state.base_dir().to_path_buf();
    let rt = state.runtime.clone();
    rt.block_on(async move {
        std::fs::create_dir_all(&base_dir)?;

        let config_path = EnigmaConfig::default_path(&base_dir);
        if !config_path.exists() {
            let config = EnigmaConfig::default_config(&base_dir);
            config.save(&config_path)?;
        }

        let config = EnigmaConfig::load(&config_path)?;
        let _db = ManifestDb::open(Path::new(&config.enigma.db_path))?;

        if config.enigma.key_provider == "local" {
            let keyfile_path = Path::new(&config.enigma.keyfile_path);
            if !keyfile_path.exists() {
                enigma_keys::factory::create_key_provider(
                    "local",
                    Some(passphrase.as_bytes()),
                    &config.enigma.keyfile_path,
                    None,
                    None,
                    None,
                    None,
                )
                .await?;
            }
        }
        anyhow::Ok(())
    })
    .map_err(map_err)
}

/// Run a backup of `path`. Returns a JSON summary with the new backup id.
#[tauri::command]
pub fn enigma_backup(
    path: String,
    passphrase: String,
    state: State<AppState>,
) -> Result<BackupResult, String> {
    let base_dir = state.base_dir().to_path_buf();
    let rt = state.runtime.clone();
    rt.block_on(async move { backup_inner(Path::new(&path), &base_dir, &passphrase).await })
        .map_err(map_err)
}

async fn backup_inner(
    source: &Path,
    base_dir: &Path,
    passphrase: &str,
) -> anyhow::Result<BackupResult> {
    let source = source.canonicalize()?;

    let config_path = EnigmaConfig::default_path(base_dir);
    let config = EnigmaConfig::load(&config_path)?;
    let db = ManifestDb::open(Path::new(&config.enigma.db_path))?;

    let pp_opt: Option<&[u8]> = if config.enigma.key_provider == "local" {
        Some(passphrase.as_bytes())
    } else {
        None
    };
    let key_provider = enigma_keys::factory::create_key_provider(
        &config.enigma.key_provider,
        pp_opt,
        &config.enigma.keyfile_path,
        config.enigma.vault_url.as_deref(),
        config.enigma.gcp_project_id.as_deref(),
        config.enigma.aws_region.as_deref(),
        config.enigma.secret_prefix.as_deref(),
    )
    .await?;
    let managed_key = key_provider.get_current_key().await?;
    let key_material = KeyMaterial {
        id: managed_key.id.clone(),
        key: managed_key.key,
    };

    // Storage providers: same fallback as CLI when none configured.
    let storage_providers = if config.providers.is_empty() {
        let local_storage_path = base_dir.join("storage");
        let provider = LocalStorageProvider::new(&local_storage_path, "local-default")?;
        let pid = match db.list_providers()?.first() {
            Some(p) => p.id,
            None => db.insert_provider(
                "local-default",
                ProviderType::Local,
                local_storage_path.to_str().unwrap_or(""),
                None,
                1,
            )?,
        };
        let mut map: HashMap<i64, Box<dyn StorageProvider>> = HashMap::new();
        map.insert(pid, Box::new(provider) as Box<dyn StorageProvider>);
        map
    } else {
        init_providers(&config.providers, &db).await?
    };

    let provider_infos = db.list_providers()?;
    let distributor = match config.enigma.distribution {
        DistributionStrategy::RoundRobin => Distributor::round_robin(provider_infos)?,
        DistributionStrategy::Weighted => Distributor::weighted(provider_infos)?,
    };

    let chunk_engine: Box<dyn ChunkEngine> = match config.enigma.chunk_strategy {
        ChunkStrategy::Cdc { target_size } => Box::new(CdcChunkEngine::new(target_size)?),
        ChunkStrategy::Fixed { size } => Box::new(FixedSizeChunkEngine::new(size)?),
    };

    let backup_id = uuid::Uuid::now_v7().to_string();
    db.create_backup(&backup_id, source.to_str().unwrap_or(""))?;
    db.log(Some(&backup_id), "INFO", "Backup started")?;

    let files = walk_files(&source)?;

    let result = backup_run(
        &db,
        &backup_id,
        &source,
        &files,
        &*chunk_engine,
        &config,
        &key_material,
        &storage_providers,
        &distributor,
    )
    .await;

    match result {
        Ok((total_bytes, total_chunks, dedup_chunks)) => {
            db.complete_backup(
                &backup_id,
                files.len() as u64,
                total_bytes,
                total_chunks,
                dedup_chunks,
            )?;
            db.log(Some(&backup_id), "INFO", "Backup completed")?;
            Ok(BackupResult {
                backup_id,
                files: files.len() as u64,
                total_bytes,
                total_chunks,
                dedup_chunks,
            })
        }
        Err(e) => {
            let _ = db.fail_backup(&backup_id);
            let _ = db.log(Some(&backup_id), "ERROR", &format!("Backup failed: {e}"));
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn backup_run(
    db: &ManifestDb,
    backup_id: &str,
    source: &Path,
    files: &[PathBuf],
    chunk_engine: &dyn ChunkEngine,
    config: &EnigmaConfig,
    key_material: &KeyMaterial,
    storage_providers: &HashMap<i64, Box<dyn StorageProvider>>,
    distributor: &Distributor,
) -> anyhow::Result<(u64, u64, u64)> {
    let mut total_bytes = 0u64;
    let mut total_chunks = 0u64;
    let mut dedup_chunks = 0u64;

    for file_path in files {
        let relative = file_path.strip_prefix(source).unwrap_or(file_path);
        let metadata = std::fs::metadata(file_path)?;
        let file_size = metadata.len();
        total_bytes += file_size;

        let chunks = chunk_engine.chunk_file(file_path)?;
        let chunk_count = chunks.len() as u32;

        let file_hash = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            for chunk in &chunks {
                hasher.update(&chunk.data);
            }
            format!("{:x}", hasher.finalize())
        };

        let mtime = metadata.modified().ok().and_then(|t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs().to_string())
        });
        let file_id = db.insert_backup_file(
            backup_id,
            relative.to_str().unwrap_or(""),
            file_size,
            mtime.as_deref(),
            &file_hash,
            chunk_count,
        )?;

        let compression = &config.enigma.compression;
        db.begin_transaction()?;
        for (idx, chunk) in chunks.iter().enumerate() {
            let hash_hex = chunk.hash.to_hex();
            total_chunks += 1;

            let storage_key = chunk.hash.storage_key();
            let replication = config.enigma.replication_factor.max(1) as usize;
            let targets = distributor.next_providers(replication);
            let primary = targets[0];

            let (data_to_encrypt, size_compressed) = if compression.enabled {
                let compressed =
                    enigma_core::compression::compress_chunk(&chunk.data, compression.level)?;
                let sz = compressed.len() as u64;
                (compressed, Some(sz))
            } else {
                (chunk.data.clone(), None)
            };

            let encrypted = encrypt_chunk(&data_to_encrypt, &chunk.hash, key_material)?;

            let is_new = db.insert_or_dedup_chunk(
                &hash_hex,
                &encrypted.nonce,
                &key_material.id,
                primary.id,
                &storage_key,
                chunk.length as u64,
                encrypted.ciphertext.len() as u64,
                size_compressed,
            )?;

            if is_new {
                let upload_futures: Vec<(i64, _)> = targets
                    .iter()
                    .filter_map(|target| {
                        storage_providers.get(&target.id).map(|provider| {
                            (
                                target.id,
                                provider.upload_chunk(&storage_key, &encrypted.ciphertext),
                            )
                        })
                    })
                    .collect();

                let ids: Vec<i64> = upload_futures.iter().map(|(id, _)| *id).collect();
                let futures_only: Vec<_> =
                    upload_futures.into_iter().map(|(_, fut)| fut).collect();
                let results = futures::future::join_all(futures_only).await;

                for (provider_id, result) in ids.into_iter().zip(results) {
                    match result {
                        Ok(_) => {}
                        Err(e) if provider_id == primary.id => return Err(e.into()),
                        Err(e) => {
                            tracing::warn!(
                                "Replica upload to provider {} failed: {e}",
                                provider_id
                            );
                        }
                    }
                }
                if targets.len() > 1 {
                    let replicas: Vec<(i64, &str)> = targets
                        .iter()
                        .map(|t| (t.id, storage_key.as_str()))
                        .collect();
                    db.insert_chunk_replicas(&hash_hex, &replicas)?;
                }
            } else {
                dedup_chunks += 1;
            }

            db.insert_file_chunk(file_id, &hash_hex, idx as u32, chunk.offset)?;
        }
        db.commit_transaction()?;
    }

    Ok((total_bytes, total_chunks, dedup_chunks))
}

/// Restore a backup into `dest`.
#[tauri::command]
pub fn enigma_restore(
    backup_id: String,
    dest: String,
    passphrase: String,
    state: State<AppState>,
) -> Result<(), String> {
    let base_dir = state.base_dir().to_path_buf();
    let rt = state.runtime.clone();
    rt.block_on(async move {
        restore_inner(&backup_id, Path::new(&dest), &base_dir, &passphrase).await
    })
    .map_err(map_err)
}

async fn restore_inner(
    backup_id: &str,
    dest: &Path,
    base_dir: &Path,
    passphrase: &str,
) -> anyhow::Result<()> {
    let config_path = EnigmaConfig::default_path(base_dir);
    let config = EnigmaConfig::load(&config_path)?;
    let db = ManifestDb::open(Path::new(&config.enigma.db_path))?;

    let _backup = db.get_backup(backup_id)?;

    let pp_opt: Option<&[u8]> = if config.enigma.key_provider == "local" {
        Some(passphrase.as_bytes())
    } else {
        None
    };
    let key_provider = enigma_keys::factory::create_key_provider(
        &config.enigma.key_provider,
        pp_opt,
        &config.enigma.keyfile_path,
        config.enigma.vault_url.as_deref(),
        config.enigma.gcp_project_id.as_deref(),
        config.enigma.aws_region.as_deref(),
        config.enigma.secret_prefix.as_deref(),
    )
    .await?;

    // Storage providers: use configured providers, falling back to local default if none
    // (must match what backup_inner would have used).
    let storage_providers = if config.providers.is_empty() {
        let local_storage_path = base_dir.join("storage");
        let provider = LocalStorageProvider::new(&local_storage_path, "local-default")?;
        let pid = match db.list_providers()?.first() {
            Some(p) => p.id,
            None => db.insert_provider(
                "local-default",
                ProviderType::Local,
                local_storage_path.to_str().unwrap_or(""),
                None,
                1,
            )?,
        };
        let mut map: HashMap<i64, Box<dyn StorageProvider>> = HashMap::new();
        map.insert(pid, Box::new(provider) as Box<dyn StorageProvider>);
        map
    } else {
        init_providers(&config.providers, &db).await?
    };

    std::fs::create_dir_all(dest)?;

    let files = db.list_backup_files(backup_id)?;

    for (file_id, file_path, _file_size, file_hash) in &files {
        let dest_file = dest.join(file_path);
        if let Some(parent) = dest_file.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let file_chunks = db.get_file_chunks(*file_id)?;
        let mut file_data = Vec::new();
        for (chunk_hash, _chunk_index, _offset) in &file_chunks {
            let (nonce, key_id, locations, _size_enc, size_compressed) = db
                .get_chunk_locations(chunk_hash)?
                .ok_or_else(|| anyhow::anyhow!("Chunk {chunk_hash} not found in database"))?;

            let mut ciphertext = None;
            for (pid, skey) in &locations {
                if let Some(provider) = storage_providers.get(pid) {
                    if let Ok(data) = provider.download_chunk(skey).await {
                        ciphertext = Some(data);
                        break;
                    }
                }
            }
            let ciphertext = ciphertext
                .ok_or_else(|| anyhow::anyhow!("All providers failed for chunk {chunk_hash}"))?;

            let managed_key = key_provider.get_key_by_id(&key_id).await?;
            let key_material = KeyMaterial {
                id: managed_key.id.clone(),
                key: managed_key.key,
            };

            let nonce_arr: [u8; 12] = nonce
                .try_into()
                .map_err(|_| anyhow::anyhow!("Invalid nonce length"))?;
            let hash_bytes: [u8; 32] = hex::decode(chunk_hash)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("Invalid hash length"))?;
            let encrypted = EncryptedChunk {
                hash: ChunkHash(hash_bytes),
                nonce: nonce_arr,
                ciphertext,
                key_id: key_material.id.clone(),
            };

            let decrypted = decrypt_chunk(&encrypted, &key_material)?;
            let plaintext = if size_compressed.is_some() {
                enigma_core::compression::decompress_chunk(&decrypted)?
            } else {
                decrypted
            };

            let computed = compute_hash(&plaintext);
            if computed.to_hex() != *chunk_hash {
                anyhow::bail!(
                    "Hash mismatch for chunk {chunk_hash}: got {}",
                    computed.to_hex()
                );
            }

            file_data.extend_from_slice(&plaintext);
        }

        std::fs::write(&dest_file, &file_data)?;

        let restored_hash = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(&file_data);
            format!("{:x}", hasher.finalize())
        };
        if restored_hash != *file_hash {
            anyhow::bail!(
                "File hash mismatch for {file_path}: expected {file_hash}, got {restored_hash}"
            );
        }
    }
    Ok(())
}

/// List all backups (most recent first, status to_string()'d to a plain string).
///
/// Passphrase is accepted to keep the signature stable but is unused right now —
/// this is purely a manifest read. We may use it later if the manifest is gated
/// behind an unlocked keyfile.
#[tauri::command]
pub fn enigma_list(
    _passphrase: String,
    state: State<AppState>,
) -> Result<Vec<BackupInfo>, String> {
    let db = open_db(state.base_dir()).map_err(map_err)?;
    let backups = db.list_backups().map_err(map_err)?;
    Ok(backups.into_iter().map(BackupInfo::from).collect())
}

/// Latest backup + registered providers.
#[tauri::command]
pub fn enigma_status(
    _passphrase: String,
    state: State<AppState>,
) -> Result<StatusInfo, String> {
    let db = open_db(state.base_dir()).map_err(map_err)?;
    let latest = db.latest_backup().map_err(map_err)?.map(BackupInfo::from);
    let providers = db
        .list_providers()
        .map_err(map_err)?
        .iter()
        .map(provider_dto)
        .collect();
    Ok(StatusInfo { latest, providers })
}

/// Read the on-disk config and return a structured + raw view.
#[tauri::command]
pub fn enigma_get_config(state: State<AppState>) -> Result<ConfigView, String> {
    let config_path = state.config_path();
    let config = EnigmaConfig::load(&config_path).map_err(map_err)?;
    let raw_toml = std::fs::read_to_string(&config_path).map_err(map_err)?;

    let providers = config
        .providers
        .iter()
        .enumerate()
        .map(|(i, p)| ProviderInfoDto {
            id: i as i64,
            name: p.name.clone(),
            provider_type: p.provider_type.to_string(),
            bucket: p.bucket.clone(),
            region: p.region.clone(),
            weight: p.weight,
        })
        .collect();

    Ok(ConfigView {
        config_path: config_path.display().to_string(),
        db_path: config.enigma.db_path,
        key_provider: config.enigma.key_provider,
        keyfile_path: config.enigma.keyfile_path,
        chunk_strategy: format!("{:?}", config.enigma.chunk_strategy),
        distribution: format!("{:?}", config.enigma.distribution),
        compression_enabled: config.enigma.compression.enabled,
        compression_level: config.enigma.compression.level,
        replication_factor: config.enigma.replication_factor,
        providers,
        raw_toml,
    })
}
