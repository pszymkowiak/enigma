// Hide the console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod state;

use state::AppState;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("enigma=info".parse().unwrap())
                .add_directive("enigma_gui=info".parse().unwrap()),
        )
        .init();

    let app_state = AppState::new().expect("Failed to initialize application state");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            commands::enigma_is_initialized,
            commands::enigma_init,
            commands::enigma_backup,
            commands::enigma_restore,
            commands::enigma_list,
            commands::enigma_status,
            commands::enigma_get_config,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Enigma GUI");
}
