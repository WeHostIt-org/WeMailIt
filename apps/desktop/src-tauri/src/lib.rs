//! WeMailIt desktop shell.
//!
//! Hosts the web client (`web/`) in a Tauri webview and embeds `wemailit-core`
//! directly, so the desktop app does not need the HTTP server. The web client calls
//! the commands below through `invoke` when it detects it is running inside Tauri.

use wemailit_core::{Engine, EngineInfo};

/// Returns the engine name and version. Invoked from the web client as `engine_info`.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri injects `State` by value.
fn engine_info(engine: tauri::State<'_, Engine>) -> EngineInfo {
    engine.info()
}

/// Builds and runs the Tauri application.
///
/// # Panics
///
/// Panics if the Tauri runtime fails to start (for example, no webview available).
pub fn run() {
    tauri::Builder::default()
        .manage(Engine::new())
        .invoke_handler(tauri::generate_handler![engine_info])
        .run(tauri::generate_context!())
        .expect("error while running the WeMailIt desktop app");
}
