//! Shared application state for the Tauri runtime.
//!
//! Holds the base directory (`~/.enigma` by default) and a single Tokio
//! runtime that is reused for all async command invocations. The runtime is
//! used to bridge between Tauri's synchronous command dispatch and the async
//! APIs in `enigma-core` / `enigma-keys` / `enigma-storage`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::runtime::Runtime;

/// Application state held by Tauri.
pub struct AppState {
    /// Base directory where the Enigma config + keyfile live (default `~/.enigma`).
    pub base_dir: PathBuf,
    /// A dedicated Tokio runtime used by all `#[tauri::command]` handlers
    /// that need to drive async code from the synchronous Tauri thread.
    pub runtime: Arc<Runtime>,
}

impl AppState {
    /// Initialize with the default base directory (`~/.enigma`).
    pub fn new() -> anyhow::Result<Self> {
        let base_dir = enigma_core::config::EnigmaConfig::default_base_dir()
            .map_err(|e| anyhow::anyhow!("Failed to determine base directory: {e}"))?;
        let runtime = Arc::new(Runtime::new()?);
        Ok(Self { base_dir, runtime })
    }

    /// The path to the TOML config file inside `base_dir`.
    pub fn config_path(&self) -> PathBuf {
        enigma_core::config::EnigmaConfig::default_path(&self.base_dir)
    }

    /// Borrow base_dir as `&Path`.
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }
}
