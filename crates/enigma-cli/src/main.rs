mod commands;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "enigma")]
#[command(about = "Multi-cloud encrypted backup tool")]
#[command(version)]
struct Cli {
    /// Path to the Enigma config directory (default: ~/.enigma)
    #[arg(long, global = true)]
    config_dir: Option<PathBuf>,

    /// Passphrase for key encryption (or set ENIGMA_PASSPHRASE env var).
    /// If not provided, will prompt interactively.
    #[arg(long, global = true, env = "ENIGMA_PASSPHRASE")]
    passphrase: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize Enigma configuration and keyfile
    Init,

    /// Interactive setup wizard (TUI) for key managers, replication, and backends
    Setup,

    /// Manage encryption keys and multi-key-manager replication
    Keys {
        #[command(subcommand)]
        action: KeysAction,
    },

    /// Check for or install Enigma updates from GitHub Releases
    Update {
        /// Only check if a newer version is available
        #[arg(long)]
        check: bool,
        /// Install a specific version tag (e.g. v0.1.4)
        #[arg(long)]
        version: Option<String>,
    },

    /// Backup a directory
    Backup {
        /// Path to the directory or file to backup
        path: PathBuf,
    },

    /// Restore a backup
    Restore {
        /// Backup ID to restore
        backup_id: String,
        /// Destination directory
        dest: PathBuf,
        /// Only restore files matching this path prefix
        #[arg(long)]
        path: Option<String>,
        /// Only restore files matching this glob pattern
        #[arg(long)]
        glob: Option<String>,
        /// List matching files without restoring
        #[arg(long)]
        list: bool,
    },

    /// List all backups
    List,

    /// Show status of the latest backup
    Status,

    /// Verify integrity of a backup
    Verify {
        /// Backup ID to verify
        backup_id: String,
    },

    /// Show current configuration
    Config,

    /// Garbage collect orphaned chunks
    Gc {
        /// List orphans without deleting
        #[arg(long)]
        dry_run: bool,
    },

    /// Encrypt a credential value for use in TOML config
    EncryptCred {
        /// The plaintext value to encrypt
        value: String,
    },

    /// Manage OAuth credentials for cloud backends (OneDrive, Google Drive)
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
}

#[derive(Subcommand)]
enum AuthAction {
    /// Log in to a cloud provider via OAuth2 device code flow.
    Login {
        /// Provider: `onedrive` or `gdrive`.
        provider: String,
        /// OAuth client_id (from your Microsoft Entra ID or Google Cloud app registration).
        #[arg(long)]
        client_id: String,
        /// OAuth client_secret (required for Google; not used for Microsoft).
        #[arg(long)]
        client_secret: Option<String>,
    },
    /// Show OAuth login status for all providers.
    Status,
    /// Forget OAuth credentials for a provider.
    Logout {
        /// Provider: `onedrive` or `gdrive`.
        provider: String,
    },
}

#[derive(Subcommand)]
enum KeysAction {
    /// Show reachability and sync status across primary and replica key managers
    Status,
    /// Backfill missing keys from primary to replicas and detect key drift
    Sync,
    /// Rotate the active encryption key and replicate according to policy
    Rotate,
}

/// Get passphrase from CLI arg, env var, or interactive prompt.
pub fn get_passphrase(cli_passphrase: &Option<String>) -> anyhow::Result<String> {
    if let Some(p) = cli_passphrase {
        return Ok(p.clone());
    }
    // Interactive prompt with echo suppression
    let pass = rpassword::prompt_password_stdout("Enter passphrase: ")?;
    Ok(pass)
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("enigma=info".parse().unwrap()),
        )
        .init();

    let cli = Cli::parse();

    if std::env::var("ENIGMA_PASSPHRASE").is_err() && cli.passphrase.is_some() {
        eprintln!(
            "Warning: passing --passphrase on the command line exposes it in process listings. Use ENIGMA_PASSPHRASE env var instead."
        );
    }

    let base_dir = match cli.config_dir {
        Some(ref dir) => dir.clone(),
        None => enigma_core::config::EnigmaConfig::default_base_dir()?,
    };

    let rt = tokio::runtime::Runtime::new()?;

    match cli.command {
        Commands::Init => rt.block_on(commands::init::run(&base_dir, &cli.passphrase)),
        Commands::Setup => rt.block_on(commands::setup::run(&base_dir, &cli.passphrase)),
        Commands::Keys { ref action } => match action {
            KeysAction::Status => rt.block_on(commands::keys::status(&base_dir, &cli.passphrase)),
            KeysAction::Sync => rt.block_on(commands::keys::sync(&base_dir, &cli.passphrase)),
            KeysAction::Rotate => rt.block_on(commands::keys::rotate(&base_dir, &cli.passphrase)),
        },
        Commands::Update { check, ref version } => {
            rt.block_on(commands::update::run(check, version.as_deref()))
        }
        Commands::Backup { ref path } => {
            rt.block_on(commands::backup::run(path, &base_dir, &cli.passphrase))
        }
        Commands::Restore {
            ref backup_id,
            ref dest,
            ref path,
            ref glob,
            list,
        } => rt.block_on(commands::restore::run(
            backup_id,
            dest,
            &base_dir,
            &cli.passphrase,
            path.as_deref(),
            glob.as_deref(),
            list,
        )),
        Commands::List => commands::list::run(&base_dir),
        Commands::Status => commands::status::run(&base_dir),
        Commands::Verify { ref backup_id } => {
            rt.block_on(commands::verify::run(backup_id, &base_dir, &cli.passphrase))
        }
        Commands::Config => commands::config::run(&base_dir),
        Commands::Gc { dry_run } => {
            rt.block_on(commands::gc::run(&base_dir, dry_run, &cli.passphrase))
        }
        Commands::EncryptCred { ref value } => rt.block_on(commands::encrypt_cred::run(
            value,
            &base_dir,
            &cli.passphrase,
        )),
        Commands::Auth { ref action } => match action {
            AuthAction::Login {
                provider,
                client_id,
                client_secret,
            } => rt.block_on(commands::auth::login(
                provider,
                client_id,
                client_secret.as_deref(),
                &base_dir,
                &cli.passphrase,
            )),
            AuthAction::Status => rt.block_on(commands::auth::status(&base_dir, &cli.passphrase)),
            AuthAction::Logout { provider } => {
                rt.block_on(commands::auth::logout(provider, &base_dir, &cli.passphrase))
            }
        },
    }
}
