//! Where the app window may go, and what happens to a link clicked in a mail.
//!
//! The mail sanitiser gives every link in a mail `target="_blank"` and `rel="noopener
//! noreferrer nofollow"`, and keeps only `http`, `https` (with a host and without a
//! user name or password) and `mailto` addresses (`wemailit-core`'s `html.rs`). In
//! the browser such a link opens in a new tab. In the desktop app a click asks the
//! webview for a new window; [`new_window`] decides instead:
//!
//! - **Never a new app window.** Every new-window request is refused.
//! - `http`, `https` (with a host that is not this computer: not `localhost` or a
//!   `*.localhost` name, which on Windows are the app's own origins) and `mailto`
//!   addresses open in the person's default browser or mail program
//!   ([`open_outside`]), from Rust; the window has no opener permission.
//! - Everything else (`file:`, `javascript:`, `data:`, UNC paths, other schemes,
//!   addresses with a user name or password) is refused and nothing opens.
//!
//! [`navigation`] guards the app window itself: it may load only the app's own
//! origin ([`app_origin`]). An external address it is asked to load opens outside
//! as above (the app never does that itself; the mail frame cannot navigate it, as
//! its sandbox has no `allow-top-navigation`), anything else is refused. The mail
//! frame's own scheme is not allowed as the window's page either: the mail document
//! is shown only inside the frame. (The frame's own loads are not top-level
//! navigations, so they do not pass through here.)
//!
//! Logs name the decision only, never the address.

use tauri::Url;

/// Longest address opened outside, in bytes (the sanitiser keeps at most 2048).
pub const MAX_OUTSIDE_URL_BYTES: usize = 8 * 1024;

/// What happens to an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkDecision {
    /// The app window may load it (its own origin; never for a new window).
    Allow,
    /// Opened in the default browser or mail program; the webview loads nothing.
    OpenOutside,
    /// Nothing happens.
    Refuse,
}

/// The origin the app window's page has: the development server's in a
/// development build, else Tauri's own (`http://tauri.localhost`, or `https://`
/// with `use_https_scheme`, on Windows; `tauri://localhost` elsewhere).
pub fn app_origin(dev_url: Option<&Url>, windows: bool, https: bool) -> String {
    if let Some(url) = dev_url {
        return origin_of(url);
    }
    if windows {
        let scheme = if https { "https" } else { "http" };
        format!("{scheme}://tauri.localhost")
    } else {
        "tauri://localhost".to_owned()
    }
}

/// `scheme://host[:port]` of `url` (also for `tauri:`, whose origin the URL
/// standard leaves opaque); empty without a host.
pub fn origin_of(url: &Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{}://{host}:{port}", url.scheme()),
        (Some(host), None) => format!("{}://{host}", url.scheme()),
        (None, _) => String::new(),
    }
}

/// A top-level navigation of the app window to `url`.
pub fn navigation(url: &Url, app_origin: &str) -> LinkDecision {
    if origin_of(url) == app_origin && matches!(url.scheme(), "http" | "https" | "tauri") {
        return LinkDecision::Allow;
    }
    outside(url)
}

/// A request for a new window (a clicked mail link): never [`LinkDecision::Allow`].
pub fn new_window(url: &Url) -> LinkDecision {
    outside(url)
}

/// Whether `url` may be opened in the default browser or mail program.
fn outside(url: &Url) -> LinkDecision {
    if url.as_str().len() > MAX_OUTSIDE_URL_BYTES {
        return LinkDecision::Refuse;
    }
    let allowed = match url.scheme() {
        "http" | "https" => {
            url.username().is_empty()
                && url.password().is_none()
                && url.host_str().is_some_and(|host| {
                    let host = host.trim_end_matches('.').to_ascii_lowercase();
                    !host.is_empty() && host != "localhost" && !host.ends_with(".localhost")
                })
        }
        // An address (`mailto:` with nothing else would only open an empty message).
        "mailto" => !url.path().is_empty() && !url.path().starts_with('/'),
        _ => false,
    };
    if allowed {
        LinkDecision::OpenOutside
    } else {
        LinkDecision::Refuse
    }
}

/// Opens `url` in the default browser or mail program, on a thread of its own
/// (the webview's thread does not wait). Only for addresses [`navigation`] or
/// [`new_window`] decided [`LinkDecision::OpenOutside`] for; checked again here.
pub fn open_outside(url: &Url) {
    if outside(url) != LinkDecision::OpenOutside {
        tracing::warn!(code = "link_refused", "a link was not opened");
        return;
    }
    let address = url.as_str().to_owned();
    let spawned = std::thread::Builder::new()
        .name("open-link".into())
        .spawn(move || {
            if open::that_detached(&address).is_err() {
                tracing::warn!(code = "link_open_failed", "a link could not be opened");
            }
        });
    if spawned.is_err() {
        tracing::warn!(code = "link_open_failed", "a link could not be opened");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use LinkDecision::{Allow, OpenOutside, Refuse};

    const APP: &str = "http://tauri.localhost";

    fn parse(raw: &str) -> Option<Url> {
        Url::parse(raw).ok()
    }

    #[test]
    fn the_app_origin_follows_the_platform_and_the_development_server() {
        let dev = Url::parse("http://localhost:5173/index.html").unwrap();
        assert_eq!(app_origin(Some(&dev), true, false), "http://localhost:5173");
        assert_eq!(app_origin(None, true, false), "http://tauri.localhost");
        assert_eq!(app_origin(None, true, true), "https://tauri.localhost");
        assert_eq!(app_origin(None, false, false), "tauri://localhost");
    }

    /// Every address a mail can hold, and more.
    const TABLE: &[(&str, LinkDecision, LinkDecision)] = &[
        // (address, as a new window (a clicked link), as the window's page)
        ("https://example.org/a?b=c#d", OpenOutside, OpenOutside),
        ("http://example.org", OpenOutside, OpenOutside),
        ("HTTPS://EXAMPLE.ORG/", OpenOutside, OpenOutside),
        ("https://192.0.2.1:8443/x", OpenOutside, OpenOutside),
        ("https://[2001:db8::1]/", OpenOutside, OpenOutside),
        ("mailto:ada@example.org", OpenOutside, OpenOutside),
        (
            "mailto:ada@example.org?subject=Hi",
            OpenOutside,
            OpenOutside,
        ),
        // The app's own origin: the window's page, never a new window.
        ("http://tauri.localhost/index.html", Refuse, Allow),
        ("http://tauri.localhost/", Refuse, Allow),
        ("https://tauri.localhost/", Refuse, Refuse),
        // The mail frame's scheme: only ever inside the frame.
        ("http://wemailit-mail.localhost/12", Refuse, Refuse),
        ("wemailit-mail://localhost/12", Refuse, Refuse),
        // This computer.
        ("http://localhost:8080/", Refuse, Refuse),
        ("http://LOCALHOST./", Refuse, Refuse),
        ("http://evil.localhost/", Refuse, Refuse),
        ("http://ipc.localhost/cmd", Refuse, Refuse),
        // Credentials in the address.
        ("https://bank.example@evil.example/", Refuse, Refuse),
        ("https://user:pw@example.org/", Refuse, Refuse),
        // Other schemes.
        ("file:///C:/Windows/System32/calc.exe", Refuse, Refuse),
        ("file://server/share/x.exe", Refuse, Refuse),
        ("javascript:alert(1)", Refuse, Refuse),
        ("data:text/html,<script>alert(1)</script>", Refuse, Refuse),
        ("about:blank", Refuse, Refuse),
        ("blob:http://tauri.localhost/1234", Refuse, Refuse),
        ("ftp://example.org/x", Refuse, Refuse),
        ("ms-settings:privacy", Refuse, Refuse),
        ("search-ms:query=x", Refuse, Refuse),
        ("tauri://localhost/", Refuse, Refuse),
        ("ipc://localhost/cmd", Refuse, Refuse),
        ("vbscript:msgbox", Refuse, Refuse),
        ("smb://server/share", Refuse, Refuse),
        ("mailto:", Refuse, Refuse),
        ("mailto:///etc", Refuse, Refuse),
    ];

    #[test]
    fn links_open_outside_only_for_http_https_and_mailto() {
        for (raw, as_window, as_page) in TABLE {
            let url = parse(raw).unwrap_or_else(|| panic!("{raw} parses"));
            assert_eq!(new_window(&url), *as_window, "new window: {raw}");
            assert_eq!(navigation(&url, APP), *as_page, "navigation: {raw}");
            assert_ne!(new_window(&url), Allow, "{raw}");
        }
    }

    #[test]
    fn unc_paths_and_backslashes_never_open() {
        // A UNC path is not a URL at all, or a `file:` one.
        for raw in [r"\\server\share\x.exe", r"\\?\C:\x", "//server/share"] {
            if let Some(url) = parse(raw) {
                assert_eq!(new_window(&url), Refuse, "{raw}");
            }
        }
        // In an http address, backslashes are path separators: the host is
        // still the one written, and a UNC-looking host is not this computer.
        let url = parse(r"https:\\example.org\x").unwrap();
        assert_eq!(url.host_str(), Some("example.org"));
        assert_eq!(new_window(&url), OpenOutside);
    }

    #[test]
    fn very_long_addresses_are_refused() {
        let url = parse(&format!("https://example.org/{}", "a".repeat(9000))).unwrap();
        assert_eq!(new_window(&url), Refuse);
    }

    #[test]
    fn in_development_only_the_development_server_is_the_page() {
        let dev = "http://localhost:5173";
        let page = parse("http://localhost:5173/").unwrap();
        assert_eq!(navigation(&page, dev), Allow);
        assert_eq!(
            navigation(&parse("http://localhost:5174/").unwrap(), dev),
            Refuse
        );
        assert_eq!(new_window(&page), Refuse);
    }

    #[test]
    fn elsewhere_the_tauri_scheme_is_the_page() {
        let app = app_origin(None, false, false);
        assert_eq!(
            navigation(&parse("tauri://localhost/index.html").unwrap(), &app),
            Allow
        );
        assert_eq!(navigation(&parse("tauri://evil/").unwrap(), &app), Refuse);
        assert_eq!(
            navigation(&parse("wemailit-mail://localhost/1").unwrap(), &app),
            Refuse
        );
        assert_eq!(origin_of(&parse("mailto:a@b.c").unwrap()), "");
    }
}
