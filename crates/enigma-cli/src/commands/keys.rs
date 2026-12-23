use anyhow::Result;
use std::path::Path;

use enigma_core::config::EnigmaConfig;
use enigma_keys::replicated::{NamedKeyProvider, ReplicatedKeyProvider, ReplicationPolicy};

async fn build_replicated(
    config: &EnigmaConfig,
    cli_passphrase: &Option<String>,
) -> Result<ReplicatedKeyProvider> {
    let needs_passphrase = config.enigma.key_provider == "local"
        || config
            .enigma
            .key_replicas
            .iter()
            .any(|r| r.provider_type == "local");
    let passphrase = if needs_passphrase {
        Some(crate::get_passphrase(cli_passphrase)?)
    } else {
        None
    };

    let primary_provider = enigma_keys::factory::create_key_provider(
        &config.enigma.key_provider,
        passphrase.as_deref().map(|s| s.as_bytes()),
        &config.enigma.keyfile_path,
        config.enigma.vault_url.as_deref(),
        config.enigma.gcp_project_id.as_deref(),
        config.enigma.aws_region.as_deref(),
        config.enigma.secret_prefix.as_deref(),
    )
    .await?;

    let mut replicas = Vec::with_capacity(config.enigma.key_replicas.len());
    for r in &config.enigma.key_replicas {
        let keyfile = r
            .keyfile_path
            .as_deref()
            .unwrap_or(&config.enigma.keyfile_path);
        let provider = enigma_keys::factory::create_key_provider(
            &r.provider_type,
            passphrase.as_deref().map(|s| s.as_bytes()),
            keyfile,
            r.vault_url.as_deref(),
            r.gcp_project_id.as_deref(),
            r.aws_region.as_deref(),
            r.secret_prefix.as_deref(),
        )
        .await?;
        replicas.push(NamedKeyProvider {
            name: r.name.clone(),
            provider,
        });
    }

    let policy = ReplicationPolicy::from_config(config.enigma.key_write_policy.as_deref())?;
    Ok(ReplicatedKeyProvider::new(
        NamedKeyProvider {
            name: format!("primary ({})", config.enigma.key_provider),
            provider: primary_provider,
        },
        replicas,
        policy,
    ))
}

pub async fn status(base_dir: &Path, cli_passphrase: &Option<String>) -> Result<()> {
    let config = EnigmaConfig::load(&EnigmaConfig::default_path(base_dir))?;
    let repl = build_replicated(&config, cli_passphrase).await?;

    println!("Key replication policy: {:?}", repl.policy());
    println!();
    for s in repl.status().await {
        let role = if s.is_primary { "PRIMARY" } else { "REPLICA" };
        if s.reachable {
            if s.missing_key_ids.is_empty() {
                println!("  [{role}] {} — OK ({} keys, in sync)", s.name, s.key_count);
            } else {
                println!(
                    "  [{role}] {} — OUT OF SYNC ({} keys, missing: {})",
                    s.name,
                    s.key_count,
                    s.missing_key_ids.join(", ")
                );
            }
        } else {
            println!(
                "  [{role}] {} — UNREACHABLE ({})",
                s.name,
                s.error.unwrap_or_else(|| "unknown error".into())
            );
        }
    }

    Ok(())
}

pub async fn sync(base_dir: &Path, cli_passphrase: &Option<String>) -> Result<()> {
    let config = EnigmaConfig::load(&EnigmaConfig::default_path(base_dir))?;
    if config.enigma.key_replicas.is_empty() {
        println!("No key_replicas configured in enigma.toml — nothing to sync.");
        return Ok(());
    }

    let mut repl = build_replicated(&config, cli_passphrase).await?;
    let report = repl.sync_replicas().await?;

    println!("Keys replicated: {}", report.keys_replicated);
    for f in &report.failures {
        eprintln!("FAIL: {f}");
    }
    for d in &report.drift_errors {
        eprintln!("DRIFT: {d}");
    }

    if !report.drift_errors.is_empty() {
        anyhow::bail!(
            "Detected {} key drift error(s) — investigate immediately!",
            report.drift_errors.len()
        );
    }
    if !report.failures.is_empty() {
        anyhow::bail!("{} replica sync failure(s)", report.failures.len());
    }

    Ok(())
}

pub async fn rotate(base_dir: &Path, cli_passphrase: &Option<String>) -> Result<()> {
    use enigma_keys::provider::KeyProvider;

    let config = EnigmaConfig::load(&EnigmaConfig::default_path(base_dir))?;
    let mut repl = build_replicated(&config, cli_passphrase).await?;
    let key = repl.rotate_key().await?;
    println!(
        "Rotated encryption key successfully: id={} fingerprint={}",
        key.id,
        enigma_keys::replicated::key_fingerprint(&key.key)
    );
    Ok(())
}
