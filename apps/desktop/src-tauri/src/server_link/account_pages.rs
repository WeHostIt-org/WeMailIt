//! Open In Your Browser (`design/mockups/desktop-open-in-browser.html`): the
//! person's Mail Accounts and Sign-In Methods stay on the WeMailIt server; a
//! linked app only opens them in the system browser, where the person signs
//! in as on the web. The app gets no new authority: nothing is sent to the
//! server, the device token is not used, and the browser gets nothing but
//! the address.
//!
//! The address is the linked server's origin, as the app saved it when it
//! linked, and one of exactly two paths written here ([`AccountPage`]). The
//! window chooses only which of the two; it never passes an address.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::Url;

use super::{lock, view, LinkHost};
use crate::commands::error::CommandError;

/// How long the app waits for the system to hand the address to a browser.
/// The call returns at once when a browser takes it; a system dialog (no
/// default browser, a refused handler) can hold it for as long as the dialog
/// is open. After this the card shows Your Browser Could Not Be Opened with
/// the address, as when the system answered no.
pub const OPEN_WAIT: Duration = Duration::from_secs(5);

/// The message when the saved server's address is not one the app opens
/// (`links::server_page_allowed`): no address is given back, so it is never
/// offered for copying either.
const NOT_OPENABLE: &str = "This app cannot open your WeMailIt server's address.";

/// The pages Open In Your Browser may open: the whole allow-list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountPage {
    /// Settings → Mail Accounts on the server.
    MailAccounts,
    /// Settings → Sign-In Methods on the server.
    SignInMethods,
}

impl AccountPage {
    /// The page's path on the server (the web client opens the page from
    /// there once signed in: `web/src/settings/returnPage.ts` with
    /// `web/src/App.tsx`).
    pub const fn path(self) -> &'static str {
        match self {
            Self::MailAccounts => "/settings/mail-accounts",
            Self::SignInMethods => "/settings/sign-in-methods",
        }
    }
}

/// `link_open_account_page`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPageView {
    /// Which page.
    pub page: AccountPage,
    /// The full address (the server's public address and the fixed path:
    /// shown so the person can open it by hand when the browser did not
    /// open). Never a token or a code.
    pub address: String,
    /// The system handed the address to a browser (it does not say the page
    /// loaded).
    pub opened: bool,
}

/// The page's address on `server` (an origin as saved), or `None` when the
/// result would not be that origin with exactly the page's path.
pub fn page_address(server: &str, page: AccountPage) -> Option<Url> {
    let base = Url::parse(server).ok()?;
    if !matches!(base.scheme(), "https" | "http")
        || !base.username().is_empty()
        || base.password().is_some()
        || base.path() != "/"
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return None;
    }
    let url = base.join(page.path()).ok()?;
    (url.origin() == base.origin()
        && url.path() == page.path()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

/// The address Open In Your Browser may open for `page`, or the error to show
/// instead (with no address in it). Besides [`page_address`], the address must
/// pass the app's own rule for server pages (`https`, a plain host;
/// `plain_loopback`: also `http` to this computer, debug builds only).
///
/// # Errors
///
/// `409 conflict` when the app's rule refuses the address; `500` when the
/// saved server is not a bare origin (never with what the app saves).
pub fn openable_address(
    server: &str,
    page: AccountPage,
    plain_loopback: bool,
) -> Result<Url, CommandError> {
    let url = page_address(server, page).ok_or_else(CommandError::internal)?;
    if !crate::links::server_page_allowed(&url, plain_loopback) {
        tracing::warn!(
            code = "account_page_refused",
            "the saved server's address is not one the app opens"
        );
        return Err(CommandError::conflict(NOT_OPENABLE));
    }
    Ok(url)
}

impl LinkHost {
    /// Opens `page` of the linked server in the browser and waits for the
    /// system's answer, at most [`Browser::answer_within`] (then `opened` is
    /// `false`, and the card shows the address to open by hand).
    ///
    /// # Errors
    ///
    /// `409 conflict` when the app is not linked or is locked (the page then
    /// shows no such button), or when its address is not one the app opens
    /// ([`openable_address`]: no address then); `429` when asked faster than
    /// a person clicks (paced with the other link commands).
    ///
    /// [`Browser::answer_within`]: super::Browser::answer_within
    pub async fn open_account_page(
        &self,
        page: AccountPage,
    ) -> Result<AccountPageView, CommandError> {
        let server = {
            let live = lock(&self.inner.live);
            let state = view(&live, self.inner.clock.wall());
            match state.state {
                "linked" => state.server,
                "locked" => return Err(CommandError::conflict("This app is locked.")),
                _ => None,
            }
        }
        .ok_or_else(|| CommandError::conflict("This app is not linked to a WeMailIt server."))?;
        let url = openable_address(&server, page, cfg!(debug_assertions))?;
        self.paced()?;
        let browser = self.inner.browser.clone();
        let limit = browser.answer_within();
        let target = url.clone();
        let task = tokio::task::spawn_blocking(move || browser.open_and_wait(&target));
        // The blocking call cannot be stopped; on a time-out it ends on its
        // own thread when the system answers, and its answer is dropped.
        let opened = match tokio::time::timeout(limit, task).await {
            Ok(Ok(opened)) => opened,
            Ok(Err(_)) => {
                tracing::warn!(
                    code = "account_page_open_task_failed",
                    "opening the browser ended without an answer"
                );
                false
            }
            Err(_) => {
                tracing::info!(
                    code = "account_page_open_timed_out",
                    "the system did not answer in time"
                );
                false
            }
        };
        Ok(AccountPageView {
            page,
            address: url.to_string(),
            opened,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_is_the_saved_origin_and_the_fixed_path_only() {
        let at = |server: &str, page| page_address(server, page).map(|u| u.to_string());
        assert_eq!(
            at("https://webmail.example.com", AccountPage::MailAccounts).as_deref(),
            Some("https://webmail.example.com/settings/mail-accounts")
        );
        assert_eq!(
            at(
                "https://webmail.example.com:8443",
                AccountPage::SignInMethods
            )
            .as_deref(),
            Some("https://webmail.example.com:8443/settings/sign-in-methods")
        );
        // A saved server that is not a bare origin is never used.
        for bad in [
            "https://webmail.example.com/other",
            "https://u:p@webmail.example.com",
            "https://webmail.example.com/?next=//evil.example",
            "https://webmail.example.com/#x",
            "file:///C:/Windows",
            "javascript:alert(1)",
            "not an address",
        ] {
            assert_eq!(at(bad, AccountPage::MailAccounts), None, "{bad}");
        }
    }

    #[test]
    fn an_address_the_app_will_not_open_is_an_error_with_no_address() {
        let page = AccountPage::MailAccounts;
        assert_eq!(
            openable_address("https://webmail.example.com", page, false)
                .unwrap()
                .as_str(),
            "https://webmail.example.com/settings/mail-accounts"
        );
        // Plain http to another computer: never opened, and never offered for
        // copying (the error carries no address).
        for (server, plain_loopback) in [
            ("http://webmail.example.com", false),
            ("http://webmail.example.com", true),
            ("http://127.0.0.1:8080", false),
        ] {
            let err = openable_address(server, page, plain_loopback).unwrap_err();
            assert_eq!(err.status, 409, "{server}");
            let shown = serde_json::to_string(&err).unwrap();
            assert!(!shown.contains("webmail.example.com"), "{shown}");
            assert!(!shown.contains("127.0.0.1"), "{shown}");
            assert!(!shown.contains("/settings/"), "{shown}");
        }
        // This computer over http: in debug builds only.
        assert!(openable_address("http://127.0.0.1:8080", page, true).is_ok());
        // Not a bare origin: 500.
        assert_eq!(
            openable_address("https://webmail.example.com/x", page, true)
                .unwrap_err()
                .status,
            500
        );
    }

    #[test]
    fn only_the_two_pages_can_be_named() {
        for (wire, page) in [
            ("mailAccounts", AccountPage::MailAccounts),
            ("signInMethods", AccountPage::SignInMethods),
        ] {
            let read: AccountPage = serde_json::from_value(serde_json::json!(wire)).unwrap();
            assert_eq!(read, page);
        }
        for other in [
            "mail-accounts",
            "/settings/mail-accounts",
            "https://evil.example/",
            "//evil.example",
            "security",
            "",
        ] {
            assert!(
                serde_json::from_value::<AccountPage>(serde_json::json!(other)).is_err(),
                "{other}"
            );
        }
    }
}
