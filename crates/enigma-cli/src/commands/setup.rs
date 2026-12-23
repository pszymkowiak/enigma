use anyhow::Result;
use std::io::{self, Write};
use std::path::Path;

use enigma_core::config::{EnigmaConfig, KeyReplicaConfig, ProviderConfig};
use enigma_core::manifest::ManifestDb;
use enigma_core::types::ProviderType;

fn prompt_line(label: &str, default: Option<&str>) -> Result<String> {
    match default {
        Some(d) => print!("  {label} [{d}]: "),
        None => print!("  {label}: "),
    }
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    let trimmed = buf.trim();
    if trimmed.is_empty() {
        Ok(default.unwrap_or("").to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

fn prompt_yes_no(label: &str, default_yes: bool) -> Result<bool> {
    let hint = if default_yes { "Y/n" } else { "y/N" };
    let ans = prompt_line(&format!("{label} ({hint})"), None)?;
    if ans.is_empty() {
        Ok(default_yes)
    } else {
        Ok(matches!(
            ans.to_ascii_lowercase().as_str(),
            "y" | "yes" | "o" | "oui"
        ))
    }
}

fn header(step: usize, total: usize, title: &str) {
    println!();
    println!("┌──────────────────────────────────────────────────────────┐");
    println!("│ [{step}/{total}] {title:<50} │");
    println!("└──────────────────────────────────────────────────────────┘");
}

fn password_strength(pass: &str) -> &'static str {
    let len = pass.len();
    let has_upper = pass.chars().any(|c| c.is_ascii_uppercase());
    let has_digit = pass.chars().any(|c| c.is_ascii_digit());
    let has_sym = pass.chars().any(|c| !c.is_ascii_alphanumeric());
    let score =
        (len >= 12) as u8 + (len >= 16) as u8 + has_upper as u8 + has_digit as u8 + has_sym as u8;
    match score {
        0..=1 => "weak",
        2..=3 => "medium",
        _ => "strong",
    }
}

fn prompt_confirmed_passphrase() -> Result<String> {
    loop {
        let p1 = rpassword::prompt_password_stdout("  Enter master passphrase: ")?;
        if p1.is_empty() {
            println!("  Passphrase cannot be empty.");
            continue;
        }
        println!("  Strength: {}", password_strength(&p1));
        let p2 = rpassword::prompt_password_stdout("  Confirm master passphrase: ")?;
        if p1 != p2 {
            println!("  Passphrases do not match, please retry.");
            continue;
        }
        return Ok(p1);
    }
}

pub async fn run(base_dir: &Path, cli_passphrase: &Option<String>) -> Result<()> {
    println!("╔══════════════════════════════════════════════════════════╗");
    println!("║                ENIGMA — Interactive Setup                ║");
    println!("╚══════════════════════════════════════════════════════════╝");
    println!("Config directory: {}", base_dir.display());

    std::fs::create_dir_all(base_dir)?;
    let config_path = EnigmaConfig::default_path(base_dir);
    let mut config = if config_path.exists() {
        EnigmaConfig::load(&config_path)?
    } else {
        EnigmaConfig::default_config(base_dir)
    };

    // Step 1: Primary Key Manager
    header(1, 5, "Primary Key Manager");
    println!("  Options: local | aws-secretsmanager | azure-keyvault | gcp-secretmanager");
    let primary_type = prompt_line("Primary key provider", Some(&config.enigma.key_provider))?;
    config.enigma.key_provider = primary_type.clone();
    match primary_type.as_str() {
        "aws-secretsmanager" => {
            config.enigma.aws_region = Some(prompt_line("AWS region", Some("eu-west-1"))?);
        }
        "azure-keyvault" => {
            config.enigma.vault_url = Some(prompt_line("Azure Key Vault URL", None)?);
        }
        "gcp-secretmanager" => {
            config.enigma.gcp_project_id = Some(prompt_line("GCP project ID", None)?);
        }
        _ => {}
    }

    // Step 2: Key Manager Replication
    header(2, 5, "Multi-Key-Manager Replication (optional)");
    if prompt_yes_no(
        "Add replica key manager(s) for HA / disaster recovery?",
        !config.enigma.key_replicas.is_empty(),
    )? {
        let policy = prompt_line(
            "Write policy (all | quorum | best_effort)",
            config.enigma.key_write_policy.as_deref().or(Some("quorum")),
        )?;
        config.enigma.key_write_policy = Some(policy);

        loop {
            let name = prompt_line("Replica name (e.g. aws-eu, azure-backup)", None)?;
            if name.is_empty() {
                break;
            }
            let rtype = prompt_line(
                "Type (local | aws-secretsmanager | azure-keyvault | gcp-secretmanager)",
                Some("local"),
            )?;
            let mut replica = KeyReplicaConfig {
                name,
                provider_type: rtype.clone(),
                keyfile_path: None,
                vault_url: None,
                gcp_project_id: None,
                aws_region: None,
                secret_prefix: None,
            };
            match rtype.as_str() {
                "local" => {
                    let default_path = base_dir
                        .join(format!(
                            "keys-replica-{}.enc",
                            config.enigma.key_replicas.len() + 1
                        ))
                        .display()
                        .to_string();
                    replica.keyfile_path =
                        Some(prompt_line("Replica keyfile path", Some(&default_path))?);
                }
                "aws-secretsmanager" => {
                    replica.aws_region = Some(prompt_line("AWS region", Some("eu-west-1"))?);
                }
                "azure-keyvault" => {
                    replica.vault_url = Some(prompt_line("Azure Key Vault URL", None)?);
                }
                "gcp-secretmanager" => {
                    replica.gcp_project_id = Some(prompt_line("GCP project ID", None)?);
                }
                _ => {}
            }
            config.enigma.key_replicas.push(replica);
            if !prompt_yes_no("Add another key manager replica?", false)? {
                break;
            }
        }
    }

    // Step 3: Storage Backends
    header(3, 5, "Storage Backends");
    if prompt_yes_no("Add a storage backend now?", config.providers.is_empty())? {
        loop {
            let name = prompt_line("Provider name (e.g. local, minio, aws-s3)", Some("local"))?;
            let ptype = prompt_line(
                "Type (Local | S3Compatible | S3 | Azure | Gcs)",
                Some("Local"),
            )?;
            let provider_type = match ptype.to_ascii_lowercase().as_str() {
                "s3compatible" | "s3-compatible" | "minio" => ProviderType::S3Compatible,
                "s3" | "aws" => ProviderType::S3,
                "azure" => ProviderType::Azure,
                "gcs" | "gcp" => ProviderType::Gcs,
                _ => ProviderType::Local,
            };
            let bucket = match provider_type {
                ProviderType::Local => {
                    let default_dir = base_dir.join("storage").display().to_string();
                    prompt_line("Local storage directory", Some(&default_dir))?
                }
                _ => prompt_line("Bucket / container name", None)?,
            };
            let endpoint_url = match provider_type {
                ProviderType::S3Compatible => {
                    let ep = prompt_line("Endpoint URL (e.g. http://127.0.0.1:9000)", None)?;
                    if ep.is_empty() { None } else { Some(ep) }
                }
                _ => None,
            };
            let region = match provider_type {
                ProviderType::S3 | ProviderType::S3Compatible => {
                    let r = prompt_line("Region", Some("us-east-1"))?;
                    if r.is_empty() { None } else { Some(r) }
                }
                _ => None,
            };
            let path_style = matches!(provider_type, ProviderType::S3Compatible).then_some(true);

            config.providers.push(ProviderConfig {
                name,
                provider_type,
                bucket,
                region,
                weight: 1,
                endpoint_url,
                path_style,
                access_key: None,
                secret_key: None,
                credential_ref: None,
            });
            if !prompt_yes_no("Add another storage backend?", false)? {
                break;
            }
        }
    }

    // Step 4: Compression & Replication
    header(4, 5, "Compression & Chunk Replication");
    config.enigma.compression.enabled = prompt_yes_no("Enable zstd compression?", true)?;
    if config.enigma.compression.enabled {
        let lvl = prompt_line("Compression level (1-22)", Some("3"))?;
        config.enigma.compression.level = lvl.parse().unwrap_or(3).clamp(1, 22);
    }
    let rf = prompt_line(
        "Chunk replication factor (>= 1)",
        Some(&config.enigma.replication_factor.to_string()),
    )?;
    config.enigma.replication_factor = rf.parse().unwrap_or(1).max(1);

    // Step 5: Summary & Confirm
    header(5, 5, "Review & Save");
    println!("  Config path:        {}", config_path.display());
    println!("  Primary key mgr:    {}", config.enigma.key_provider);
    println!("  Key replicas:       {}", config.enigma.key_replicas.len());
    println!("  Storage backends:   {}", config.providers.len());
    println!(
        "  Compression:        {} (level {})",
        config.enigma.compression.enabled, config.enigma.compression.level
    );
    println!("  Replication factor: {}", config.enigma.replication_factor);

    if !prompt_yes_no("\nWrite configuration and initialize Enigma?", true)? {
        println!("Setup cancelled — no changes written.");
        return Ok(());
    }

    config.save(&config_path)?;
    let _db = ManifestDb::open(Path::new(&config.enigma.db_path))?;

    if config.enigma.key_provider == "local" && !Path::new(&config.enigma.keyfile_path).exists() {
        let pass = match cli_passphrase {
            Some(p) => p.clone(),
            None => prompt_confirmed_passphrase()?,
        };
        enigma_keys::factory::create_key_provider(
            "local",
            Some(pass.as_bytes()),
            &config.enigma.keyfile_path,
            None,
            None,
            None,
            None,
        )
        .await?;
        println!("Created primary keyfile: {}", config.enigma.keyfile_path);
    }

    println!("\nSetup complete! Next steps:");
    println!("  • enigma backup <path>   — run your first backup");
    println!("  • enigma keys status     — inspect key manager replication");
    println!("  • enigma update --check  — check for new releases");
    Ok(())
}
