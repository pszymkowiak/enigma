mod auth;
mod models;
mod routes;
mod state;
mod static_files;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub use state::WebConfig;

use state::AppState;

/// Start the web UI server. Opens its own ManifestDb connection to the same SQLite file.
pub async fn start_web_server(
    config: WebConfig,
    db_path: &str,
    enigma_config: enigma_core::config::EnigmaSettings,
) -> anyhow::Result<()> {
    let db = enigma_core::manifest::ManifestDb::open(Path::new(db_path))?;

    let state = Arc::new(AppState {
        db: Mutex::new(db),
        config: enigma_config,
        jwt_secret: config.jwt_secret.clone(),
        admin_user: config.admin_user.clone(),
        admin_pass: config.admin_pass.clone(),
    });

    let addr: SocketAddr = config.listen_addr.parse()?;
    let is_loopback = addr.ip().is_loopback();

    let using_default_jwt = state.jwt_secret == "enigma-jwt-secret-change-me";
    let using_default_admin = state.admin_user == "admin" && state.admin_pass == "enigma";

    if !is_loopback {
        if using_default_jwt {
            anyhow::bail!(
                "Refusing to start web server on non-loopback address {addr} with default jwt_secret"
            );
        }
        if state.jwt_secret.len() < 32 {
            anyhow::bail!(
                "Refusing to start web server on non-loopback address {addr}: jwt_secret must be at least 32 bytes"
            );
        }
        if using_default_admin {
            anyhow::bail!(
                "Refusing to start web server on non-loopback address {addr} with default admin credentials"
            );
        }
    } else {
        if using_default_jwt {
            tracing::warn!("Using default JWT secret — set jwt_secret in config for production!");
        } else if state.jwt_secret.len() < 32 {
            tracing::warn!(
                "JWT secret is shorter than 32 bytes — use a stronger secret in production!"
            );
        }
        if using_default_admin {
            tracing::warn!(
                "Using default admin credentials — change admin_user/admin_pass in config for production!"
            );
        }
    }

    let app = routes::build_router(state);

    tracing::info!("Starting web interface on http://{addr}");

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}
