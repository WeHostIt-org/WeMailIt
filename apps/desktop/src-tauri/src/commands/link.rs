//! The WeMailIt server commands (`crate::server_link`): what the Settings page
//! WeMailIt Server and the lock screen call. They answer also while the app is
//! locked (they are the way out of a lock); nothing they return opens mail.
//!
//! - `link_state` `{}`: [`LinkStateView`] (no token, no poll token).
//! - `link_check_address` `{serverAddress}`: `{serverAddress}` exactly as it
//!   will be used, or `422` on `serverAddress`.
//! - `link_start` `{serverAddress}`: the person confirms the server in a
//!   native dialog (nothing is sent before; `409` when declined), then it
//!   asks the server, opens its page in the browser, returns [`PendingView`]
//!   (the code to show). Standalone only, or to link again to the same server
//!   after it forgot this app. Paced like links opened from mail (`429`).
//! - `link_wait` `{}`: waits until the request is `linked`, `denied`,
//!   `expired` or `cancelled`: `{outcome, state}`. A second call joins the
//!   first; an answer that came while nobody waited is given to the next.
//! - `link_open_browser` `{}`: Open The Browser Again (paced, `429`).
//! - `link_cancel` `{}`: stops waiting (nothing is linked).
//! - `link_sign_in_again` `{}`: Sign In Again ([`PendingView`]).
//! - `link_check_now` `{}`: Try Again / Check Again: checks in now (paced
//!   with the commands above, `429`), returns [`LinkStateView`].
//! - `link_open_account_page` `{page}`: Open In Your Browser while linked
//!   (not locked): `page` is `mailAccounts` or `signInMethods`, nothing else;
//!   the address is the saved server origin plus that page's fixed path
//!   ([`AccountPage`]). Waits for the system's answer and returns
//!   [`AccountPageView`] `{page, address, opened}`; `409` when not linked or
//!   locked, `429` when paced.
//! - `link_state` counts the offline time but saves it only once a minute of
//!   count or when the lock changes, so asking often writes nothing.
//!
//! Same argument and error rules as the mail commands: one JSON object,
//! unknown fields refused, the server's error shape.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::error::CommandError;
use crate::server_link::{
    origin, AccountPage, AccountPageView, LinkHost, LinkStateView, PendingView, WaitOutcome,
};

/// The link command names.
pub const LINK_COMMANDS: &[&str] = &[
    "link_state",
    "link_check_address",
    "link_start",
    "link_wait",
    "link_open_browser",
    "link_cancel",
    "link_sign_in_again",
    "link_check_now",
    "link_open_account_page",
];

/// Which account page to open: one of the allow-list, never an address.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccountPageArgs {
    page: AccountPage,
}

/// No arguments.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

/// A typed server address.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddressArgs {
    server_address: String,
}

/// `link_check_address`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressView {
    /// The address as it will be used.
    pub server_address: String,
}

/// `link_wait`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitView {
    /// How it ended.
    pub outcome: WaitOutcome,
    /// The state after it.
    pub state: LinkStateView,
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T, CommandError> {
    if !args.is_object() {
        return Err(CommandError::invalid_body());
    }
    serde_json::from_value(args).map_err(|_| CommandError::invalid_body())
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, CommandError> {
    serde_json::to_value(value).map_err(|_| CommandError::internal())
}

/// Runs link command `name` with `args`.
///
/// # Errors
///
/// The command's error; `not_found` for a name that is not a link command.
pub async fn dispatch(host: &LinkHost, name: &str, args: Value) -> Result<Value, CommandError> {
    if serde_json::to_vec(&args).map_or(usize::MAX, |v| v.len()) > 4096 {
        return Err(CommandError::payload_too_large());
    }
    let result = run(host, name, args).await;
    if let Err(err) = &result {
        // The command and the code only: never an address or a code.
        tracing::debug!(
            command = name,
            code = err.code.as_str(),
            "link command refused"
        );
    }
    result
}

async fn run(host: &LinkHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "link_state" => {
            parse::<NoArgs>(args)?;
            host.tick();
            to_json(&host.state())
        }
        "link_check_address" => {
            let args: AddressArgs = parse(args)?;
            let url = host.check_address(&args.server_address)?;
            to_json(&AddressView {
                server_address: origin(&url),
            })
        }
        "link_start" => {
            let args: AddressArgs = parse(args)?;
            let view: PendingView = host.start_link(&args.server_address).await?;
            to_json(&view)
        }
        "link_wait" => {
            parse::<NoArgs>(args)?;
            let outcome = host.wait().await?;
            to_json(&WaitView {
                outcome,
                state: host.state(),
            })
        }
        "link_open_browser" => {
            parse::<NoArgs>(args)?;
            host.open_browser_again()?;
            to_json(&serde_json::json!({}))
        }
        "link_cancel" => {
            parse::<NoArgs>(args)?;
            host.cancel();
            to_json(&host.state())
        }
        "link_sign_in_again" => {
            parse::<NoArgs>(args)?;
            to_json(&host.start_sign_in_again().await?)
        }
        "link_check_now" => {
            parse::<NoArgs>(args)?;
            host.check_now().await?;
            to_json(&host.state())
        }
        "link_open_account_page" => {
            let args: AccountPageArgs = parse(args)?;
            let view: AccountPageView = host.open_account_page(args.page).await?;
            to_json(&view)
        }
        _ => Err(CommandError::not_found()),
    }
}
