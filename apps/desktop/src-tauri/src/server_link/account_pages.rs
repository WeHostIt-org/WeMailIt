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

use serde::{Deserialize, Serialize};
use tauri::Url;

use super::{lock, view, LinkHost};
use crate::commands::error::CommandError;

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
    /// The page's path on the server (the web client opens it from there;
    /// `web/src/settings/ownPages.ts`).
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

impl LinkHost {
    /// Opens `page` of the linked server in the browser and waits for the
    /// system's answer.
    ///
    /// # Errors
    ///
    /// `409 conflict` when the app is not linked or is locked (the page then
    /// shows no such button); `429` when asked faster than a person clicks
    /// (paced with the other link commands).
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
        let url = page_address(&server, page).ok_or_else(CommandError::internal)?;
        self.paced()?;
        let browser = self.inner.browser.clone();
        let target = url.clone();
        let opened = tokio::task::spawn_blocking(move || browser.open_and_wait(&target))
            .await
            .unwrap_or(false);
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
