//! The commands the web client calls through `invoke`.
//!
//! Every command must also be listed in `build.rs` (the app manifest) and allowed
//! in `capabilities/default.json`; the webview cannot call anything else. A test
//! below keeps the three lists equal.
//!
//! - `engine_info`, `startup_status`: always available.
//! - The mail commands ([`mail::MAIL_COMMANDS`]): the local owner's mail, see
//!   [`mail`]. Each takes one JSON object of arguments; wrong or unknown fields
//!   are refused, and every error has the server's `{code, message, fields?}`
//!   shape ([`error::CommandError`]).
//! - The account commands ([`accounts::ACCOUNT_COMMANDS`]): add, change the
//!   password of and remove the local owner's accounts, see [`accounts`]. Same
//!   argument and error rules as the mail commands.

pub mod accounts;
pub mod error;
pub mod limits;
pub mod mail;
pub mod send;
pub mod sent_copies;
pub mod wire;

#[cfg(test)]
mod contract_tests;

use serde_json::Value;
use tauri::ipc::{InvokeBody, Request};
use tauri::State;
use wemailit_core::EngineInfo;

use crate::engine_host::{EngineState, StartupStatus};
use error::CommandError;
pub use mail::MailHost;

/// The names in [`crate::run`]'s `generate_handler!` and in `build.rs`.
pub const COMMANDS: &[&str] = &[
    "engine_info",
    "startup_status",
    "mail_accounts",
    "mail_folders",
    "mail_conversations",
    "mail_conversation",
    "mail_search",
    "mail_body",
    "mail_limits",
    "mail_sync_account",
    "mail_set_flags",
    "mail_move",
    "mail_send",
    "mail_sent_copy",
    "account_list",
    "account_detect",
    "account_add",
    "account_add_cancel",
    "account_change_password",
    "account_remove",
    "account_update_servers",
];

/// Returns the engine name and version. Works also when the engine did not start.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // Tauri injects `State` by value.
pub fn engine_info(state: State<'_, EngineState>) -> EngineInfo {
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
pub fn startup_status(state: State<'_, EngineState>) -> StartupStatus {
    state.status()
}

/// The JSON arguments of a mail command: `invoke(name, args)` sends an object;
/// a raw (binary) body is refused.
fn arguments(request: &Request<'_>) -> Result<Value, CommandError> {
    match request.body() {
        InvokeBody::Json(value) => Ok(value.clone()),
        InvokeBody::Raw(_) => Err(CommandError::invalid_body()),
    }
}

/// One Tauri command per mail command, each a thin wrapper over
/// [`mail::dispatch`] (the arguments are read from the request so that unknown
/// fields can be refused).
macro_rules! mail_commands {
    ($($name:ident),* $(,)?) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` mail command (see [`mail`]).")]
            #[doc = ""]
            #[doc = "# Errors"]
            #[doc = ""]
            #[doc = "The command's error, in the server's error shape."]
            #[tauri::command]
            pub async fn $name(
                host: State<'_, MailHost>,
                request: Request<'_>,
            ) -> Result<Value, CommandError> {
                let args = arguments(&request)?;
                let host = host.inner().clone();
                mail::dispatch(&host, stringify!($name), args).await
            }
        )*
    };
}

mail_commands!(
    mail_accounts,
    mail_folders,
    mail_conversations,
    mail_conversation,
    mail_search,
    mail_body,
    mail_limits,
    mail_sync_account,
    mail_set_flags,
    mail_move,
    mail_send,
    mail_sent_copy,
);

/// One Tauri command per account command, each a thin wrapper over
/// [`accounts::dispatch`].
macro_rules! account_commands {
    ($($name:ident),* $(,)?) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` account command (see [`accounts`]).")]
            #[doc = ""]
            #[doc = "# Errors"]
            #[doc = ""]
            #[doc = "The command's error, in the server's error shape."]
            #[tauri::command]
            pub async fn $name(
                host: State<'_, MailHost>,
                request: Request<'_>,
            ) -> Result<Value, CommandError> {
                let args = arguments(&request)?;
                let host = host.inner().clone();
                accounts::dispatch(&host, stringify!($name), args).await
            }
        )*
    };
}

account_commands!(
    account_list,
    account_detect,
    account_add,
    account_add_cancel,
    account_change_password,
    account_remove,
    account_update_servers,
);

#[cfg(test)]
mod tests {
    use super::{accounts::ACCOUNT_COMMANDS, mail::MAIL_COMMANDS, COMMANDS};

    #[test]
    fn every_command_is_in_the_manifest_and_allowed_and_nothing_else_is() {
        let build = include_str!("../../build.rs");
        let lib = include_str!("../lib.rs");
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../../capabilities/default.json")).unwrap();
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
            assert!(
                lib.contains(&format!("commands::{command}")),
                "{command} not registered in lib.rs"
            );
        }
        // The app's own commands only: no core permission set, nothing else.
        let expected: Vec<String> = COMMANDS
            .iter()
            .map(|c| format!("allow-{}", c.replace('_', "-")))
            .collect();
        assert_eq!(permissions, expected);
        // The main window only, and never remote content.
        assert_eq!(capability["windows"], serde_json::json!(["main"]));
        assert!(capability.get("remote").is_none());
        assert!(capability.get("webviews").is_none());
        // Then the mail commands, then the account commands, in order.
        let mail_end = 2 + MAIL_COMMANDS.len();
        assert_eq!(&COMMANDS[2..mail_end], MAIL_COMMANDS);
        assert_eq!(&COMMANDS[mail_end..], ACCOUNT_COMMANDS);
    }
}
