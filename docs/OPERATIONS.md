# Enigma Operations & Runbook

This guide covers day-to-day operations for **Enigma** across Linux, macOS, and Windows.

## 1. Installation

| Platform | Method |
| :--- | :--- |
| **macOS / Linux** | Homebrew: `brew install pszymkowiak/tap/enigma` |
| **Linux (x86_64 / arm64)** | Download `enigma-<target>.tar.gz` + `checksums.txt` from [GitHub Releases](https://github.com/pszymkowiak/enigma/releases) |
| **Windows (x86_64)** | Download `enigma-x86_64-pc-windows-msvc.zip` + `checksums.txt` from [GitHub Releases](https://github.com/pszymkowiak/enigma/releases) |
| **Desktop GUI (`egui`)** | `cargo build --release -p enigma-gui` (100% Rust, single binary, no Node/WebView) |

## 2. First-Time Setup

Run the interactive 5-step wizard:

```bash
enigma setup
```

It guides you through:
1. Primary key manager (`local`, `aws-secretsmanager`, `azure-keyvault`, `gcp-secretmanager`)
2. Optional multi-key-manager replication & write policy (`all`, `quorum`, `best_effort`)
3. Storage backends (`Local`, `S3Compatible`, `S3`, `Azure`, `Gcs`, `Onedrive`, `Gdrive`)
4. zstd compression & chunk replication factor
5. Summary review, SQLite manifest creation, and confirmed master passphrase

For CI / non-interactive environments, use `enigma init` with `ENIGMA_PASSPHRASE`.

## 3. Multi-Key-Manager Replication & Recovery

Configure one primary key manager and any number of replicas in `enigma.toml`:

```toml
[enigma]
key_provider = "local"
keyfile_path = "~/.enigma/keys.enc"
key_write_policy = "quorum" # "all" | "quorum" | "best_effort"

[[enigma.key_replicas]]
name = "local-backup"
type = "local"
keyfile_path = "/secure/backup/keys-replica.enc"

[[enigma.key_replicas]]
name = "aws-eu"
type = "aws-secretsmanager"
aws_region = "eu-west-1"
```

Operational commands:

```bash
enigma keys status   # Check reachability & missing keys on every vault
enigma keys sync     # Backfill missing keys from primary & detect SHA-256 drift
enigma keys rotate   # Rotate active key and replicate according to policy
```

- **Read failover** is automatic: if the primary vault is unreachable, Enigma reads from healthy replicas in order.
- **Drift detection**: `enigma keys sync` compares key bytes in constant time and reports short SHA-256 fingerprints if any replica diverges.

## 4. Self-Upgrade & Rollback

```bash
enigma update --check          # Check if a newer GitHub release is available
enigma update                  # Download, verify SHA-256 against checksums.txt, atomic replace
enigma update --version v0.1.4 # Install or roll back to a specific tag
```

Enigma keeps a `.bak` copy of the previous executable during replacement and restores it automatically if copying fails.

## 5. Backup, Restore & Verify

```bash
enigma backup /path/to/data
enigma list
enigma status
enigma verify <backup_id>
enigma restore <backup_id> /path/to/restore --list
enigma restore <backup_id> /path/to/restore --glob "*.pdf"
enigma gc --dry-run
```

## 6. OneDrive & Google Drive (OAuth2 Device Code)

```bash
enigma auth login onedrive
enigma auth login gdrive
enigma auth status
enigma auth logout onedrive
```

Tokens are stored encrypted at rest using Argon2id + HKDF-SHA256 + AES-256-GCM. Google Drive automatically uses resumable uploads for chunks larger than 5 MiB.
