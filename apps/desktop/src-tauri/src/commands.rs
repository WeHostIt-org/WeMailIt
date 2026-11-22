//! The commands the web client calls through `invoke`.
//!
//! Every command must also be listed in `build.rs` (the app manifest) and allowed
//! in `capabilities/default.json`; the webview cannot call anything else.

use wemailit_core::EngineInfo;

use crate::engine_host::{EngineState, StartupStatus};

/// The names in [`crate::run`]'s `generate_handler!` and in `build.rs`.
pub const COMMANDS: &[&str] = &["engine_info", "startup_status"];

/// Returns the engine name and version. Works also when the engine did not start.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri injects `State` by value.
pub fn engine_info(state: tauri::State<'_, EngineState>) -> EngineInfo {
    state.engine().map_or(
        EngineInfo {
            name: wemailit_core::PRODUCT_NAME,
            version: wemailit_core::VERSION,
        },
        wemailit_core::Engine::info,
    )
}

/// Whether the engine started: `{"status":"ok","dataDir":…}` or
/// `{"status":"error","kind":…,"message":…,"dataDir":…}` (fixed text, no detail,
/// never a secret).
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri injects `State` by value.
pub fn startup_status(state: tauri::State<'_, EngineState>) -> StartupStatus {
    state.status()
}

#[cfg(test)]
mod tests {
    use super::COMMANDS;

    #[test]
    fn every_command_is_in_the_manifest_and_allowed_and_nothing_else_is() {
        let build = include_str!("../build.rs");
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        let permissions: Vec<&str> = capability["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        for command in COMMANDS {
            assert!(
                build.contains(&format!("\"{command}\"")),
                "{command} not in build.rs"
            );
            let permission = format!("allow-{}", command.replace('_', "-"));
            assert!(permissions.contains(&permission.as_str()), "{permission}");
        }
        // Only core defaults and the app's own commands.
        let expected: Vec<String> = std::iter::once("core:default".to_owned())
            .chain(
                COMMANDS
                    .iter()
                    .map(|c| format!("allow-{}", c.replace('_', "-"))),
            )
            .collect();
        assert_eq!(permissions, expected);
    }
}
