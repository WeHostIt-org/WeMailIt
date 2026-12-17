//! Where the app window may go, and what happens to a link clicked in a mail.
//!
//! The mail sanitiser gives every link in a mail `target="_blank"` and `rel="noopener
//! noreferrer nofollow"`, and keeps only `http`, `https` (with a host and without a
//! user name or password) and `mailto` addresses (`wemailit-core`'s `html.rs`). In
//! the browser such a link opens in a new tab. In the desktop app a click asks the
//! webview for a new window; [`new_window`] decides instead:
//!
//! - **Never a new app window.** Every new-window request is refused.
//! - `http` and `https` addresses whose host is not this computer (not
//!   `localhost` or a `*.localhost` name, which on Windows are the app's own
//!   origins, and not a loopback or unspecified IP address: `127.0.0.0/8`,
//!   `0.0.0.0`, `::1`, `::` and their IPv4-mapped forms) and is an IP address
//!   or a name of ASCII letters, digits, `.` and `-` only, and `mailto`
//!   addresses of one plausible address with no `?` query or `#` fragment (the
//!   sanitiser drops those from the mail links it keeps), at most
//!   [`MAX_OUTSIDE_URL_BYTES`] long, open in the person's
//!   default browser or mail program ([`open_outside`]), from Rust; the window
//!   has no opener permission. Any address with `"`, `^`, `|`, `<`, `>`, a
//!   backtick, whitespace, a control character or a `%` not followed by two hex
//!   digits is refused first. On Windows the address goes to `ShellExecuteExW`
//!   (`open`'s `shellexecute-on-windows`): no shell or PowerShell is started.
//! - [`open_outside`] opens at most [`OUTSIDE_BURST`] addresses in a row, then
//!   one per [`OUTSIDE_EVERY`]; beyond that it quietly opens nothing.
//! - Everything else (`file:`, `javascript:`, `data:`, UNC paths, other schemes,
//!   addresses with a user name or password) is refused and nothing opens.
//!
//! [`navigation`] guards the app window itself: it may load only the app's own
//! origin ([`app_origin`]); every other address is refused outright and is
//! **not** handed to the browser. The app never navigates its window away, and
//! the mail frame cannot (its sandbox has no `allow-top-navigation`), so such a
//! navigation can only come from content that should not run in the window, and
//! opening its address outside would let it carry data out through the browser.
//! The mail frame's own scheme is not allowed as the window's page either: the
//! mail document is shown only inside the frame. (The frame's own loads are not
//! top-level navigations, so they do not pass through here.)
//!
//! Logs name the decision only, never the address.

use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tauri::Url;

/// Longest address opened outside, in bytes: the sanitiser's limit for the
/// links it keeps ([`wemailit_core::MAX_HREF_BYTES`]).
pub const MAX_OUTSIDE_URL_BYTES: usize = wemailit_core::MAX_HREF_BYTES;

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

/// A top-level navigation of the app window to `url`: [`LinkDecision::Allow`]
/// for the app's own origin, else [`LinkDecision::Refuse`]. Never
/// [`LinkDecision::OpenOutside`]: the app never navigates its window away, so
/// such a navigation can only come from content that should not be there (a
/// script that escaped the sanitiser, a compromised dependency), and handing
/// its address to the browser would let it carry data out of the app.
pub fn navigation(url: &Url, app_origin: &str) -> LinkDecision {
    if origin_of(url) == app_origin && matches!(url.scheme(), "http" | "https" | "tauri") {
        LinkDecision::Allow
    } else {
        LinkDecision::Refuse
    }
}

/// A request for a new window (a clicked mail link): never [`LinkDecision::Allow`].
pub fn new_window(url: &Url) -> LinkDecision {
    outside(url)
}

/// Whether `address` is free of what a program receiving it might read as
/// something other than an address: `"`, `^`, `|`, `<`, `>`, a backtick,
/// whitespace, control characters, and a `%` not followed by two hex digits.
/// (The URL parser percent-encodes most of these in a path, but not `^` or `|`,
/// and keeps a stray `%` as it is.)
fn plain_characters(address: &str) -> bool {
    let bytes = address.as_bytes();
    bytes.iter().enumerate().all(|(i, &b)| match b {
        b'"' | b'^' | b'|' | b'<' | b'>' | b'`' => false,
        b'%' => {
            bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
                && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
        }
        _ => b.is_ascii_graphic() || b >= 0x80,
    }) && !address.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Whether the path of a `mailto:` address is one plausible address:
/// `local@domain` after percent-decoding, the local part of ASCII letters,
/// digits and `. ! ' * + _ ~ -`, the domain of dot-separated labels of ASCII
/// letters, digits and `-` (the sanitiser's rule for the links it keeps).
fn plausible_mail_address(path: &str) -> bool {
    let Some(decoded) = percent_decode(path) else {
        return false;
    };
    let Some((local, domain)) = decoded.split_once('@') else {
        return false;
    };
    let local_ok = !local.is_empty()
        && local.len() <= 64
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".!'*+_~-".contains(&b));
    let domain_ok = !domain.is_empty()
        && domain.len() <= 255
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    local_ok && domain_ok
}

/// `%XX` sequences decoded; `None` for a malformed one or text that is not
/// UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Whether `host` is this computer: `localhost` or a `*.localhost` name (on
/// Windows the app's own origins), or a loopback or unspecified IP address
/// (`127.0.0.0/8`, `0.0.0.0`, `::1`, `::`, and those as IPv4-mapped IPv6).
/// `host` is the parsed URL's host as it serialises it: an IPv4 address in
/// dotted form (whatever form the address had), an IPv6 one in brackets.
fn is_this_computer(host: &str) -> bool {
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    match unbracketed.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Ok(IpAddr::V6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
        }
        Err(_) => {
            let name = host.trim_end_matches('.').to_ascii_lowercase();
            name.is_empty() || name == "localhost" || name.ends_with(".localhost")
        }
    }
}

/// Whether `url` may be opened in the default browser or mail program.
fn outside(url: &Url) -> LinkDecision {
    let address = url.as_str();
    if address.len() > MAX_OUTSIDE_URL_BYTES || !plain_characters(address) {
        return LinkDecision::Refuse;
    }
    let allowed = match url.scheme() {
        "http" | "https" => {
            url.username().is_empty()
                && url.password().is_none()
                // An IP address or a name of letters, digits, `.` and `-` (the
                // sanitiser's rule; Punycode is fine).
                && wemailit_core::is_plain_link_host(url)
                && url.host_str().is_some_and(|host| !is_this_computer(host))
        }
        // One plausible address (`mailto:` with nothing else would only open an
        // empty message), and nothing else: the sanitiser drops a mail link's
        // query and fragment, so one that still has them did not come from it.
        "mailto" => {
            url.query().is_none() && url.fragment().is_none() && plausible_mail_address(url.path())
        }
        _ => false,
    };
    if allowed {
        LinkDecision::OpenOutside
    } else {
        LinkDecision::Refuse
    }
}

/// How many addresses [`open_outside`] opens in a row before it waits for
/// [`OUTSIDE_EVERY`] per further one.
pub const OUTSIDE_BURST: u32 = 3;

/// The pace of [`open_outside`] beyond [`OUTSIDE_BURST`]: one address per this.
pub const OUTSIDE_EVERY: Duration = Duration::from_secs(1);

/// At most `burst` at once, then one per `every` (a token bucket, kept as the
/// time the bucket is full again). Content that keeps asking to open addresses
/// cannot use the browser as a channel faster than a person clicks.
#[derive(Debug)]
pub struct OutsideLimiter {
    burst: u32,
    every: Duration,
    /// When every token is back; `None` while the bucket is full.
    full_at: Option<Instant>,
}

impl OutsideLimiter {
    /// A full bucket of `burst`.
    pub const fn new(burst: u32, every: Duration) -> Self {
        Self {
            burst,
            every,
            full_at: None,
        }
    }

    /// Whether one more address may be opened at `now` (and counts it if so).
    pub fn allow(&mut self, now: Instant) -> bool {
        let full_at = self.full_at.filter(|t| *t > now).unwrap_or(now);
        // Each address used moves "full again" one `every` later; at most
        // `burst` of them may be outstanding.
        let next = full_at + self.every;
        if next.saturating_duration_since(now) > self.every * self.burst {
            return false;
        }
        self.full_at = Some(next);
        true
    }
}

/// The process's [`OutsideLimiter`] for [`open_outside`].
static OUTSIDE: Mutex<OutsideLimiter> =
    Mutex::new(OutsideLimiter::new(OUTSIDE_BURST, OUTSIDE_EVERY));

/// Opens `url` in the default browser or mail program, on a thread of its own
/// (the webview's thread does not wait). Only for addresses [`new_window`]
/// decided [`LinkDecision::OpenOutside`] for; checked again here. At most
/// [`OUTSIDE_BURST`] in a row, then one per [`OUTSIDE_EVERY`]; beyond that the
/// address is quietly not opened.
pub fn open_outside(url: &Url) {
    if outside(url) != LinkDecision::OpenOutside {
        tracing::warn!(code = "link_refused", "a link was not opened");
        return;
    }
    let allowed = OUTSIDE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .allow(Instant::now());
    if !allowed {
        tracing::debug!(code = "link_rate_limited", "a link was not opened");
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

/// Whether `url` may be opened as a WeMailIt server's page (Link To A Server,
/// Sign In Again; `crate::server_link`): `https` without a user name or
/// password, with an IP address or a plain host name, nothing a program might
/// read as anything but an address; `http` only to this computer when
/// `plain_loopback` (debug builds, for development and tests).
pub fn server_page_allowed(url: &Url, plain_loopback: bool) -> bool {
    let address = url.as_str();
    if address.len() > MAX_OUTSIDE_URL_BYTES || !plain_characters(address) {
        return false;
    }
    let local = url.host_str().is_some_and(is_this_computer);
    let scheme_ok = match url.scheme() {
        "https" => true,
        "http" => plain_loopback && local,
        _ => false,
    };
    scheme_ok
        && url.username().is_empty()
        && url.password().is_none()
        && wemailit_core::is_plain_link_host(url)
}

/// Opens a WeMailIt server's page in the default browser, on a thread of its
/// own (see [`server_page_allowed`]). Not paced like [`open_outside`]: only
/// the app's own link screens ask, one request at a time. Returns whether the
/// address was handed to the browser.
pub fn open_server_page(url: &Url, plain_loopback: bool) -> bool {
    if !server_page_allowed(url, plain_loopback) {
        tracing::warn!(code = "server_page_refused", "a server page was not opened");
        return false;
    }
    let address = url.as_str().to_owned();
    std::thread::Builder::new()
        .name("open-server-page".into())
        .spawn(move || {
            if open::that_detached(&address).is_err() {
                tracing::warn!(
                    code = "server_page_open_failed",
                    "the browser could not be opened"
                );
            }
        })
        .is_ok()
}

/// Why [`open_server_page_and_wait`] did not open a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerPageNotOpened {
    /// The address is not one a server page may have ([`server_page_allowed`]).
    Refused,
    /// The system did not hand it to a browser (on Windows `ShellExecuteExW`
    /// failed, for example with no program for `https`).
    Failed,
}

/// Opens a WeMailIt server's page in the default browser and waits for the
/// system's answer: `Ok` once the address was handed to a browser, the
/// reason otherwise (see [`server_page_allowed`]). Blocks: call it on a
/// blocking thread. On Windows (`open`'s `shellexecute-on-windows`) the
/// answer is `ShellExecuteExW`'s; it says the address was handed over, not
/// that the page loaded.
///
/// # Errors
///
/// [`ServerPageNotOpened`].
pub fn open_server_page_and_wait(
    url: &Url,
    plain_loopback: bool,
) -> Result<(), ServerPageNotOpened> {
    open_server_page_with(url, plain_loopback, |address| {
        open::that_detached(address).is_ok()
    })
}

/// [`open_server_page_and_wait`] with the opener given (tests pass a fake;
/// nothing is opened before the address is allowed).
///
/// # Errors
///
/// [`ServerPageNotOpened`].
pub fn open_server_page_with(
    url: &Url,
    plain_loopback: bool,
    opener: impl FnOnce(&str) -> bool,
) -> Result<(), ServerPageNotOpened> {
    if !server_page_allowed(url, plain_loopback) {
        tracing::warn!(code = "server_page_refused", "a server page was not opened");
        return Err(ServerPageNotOpened::Refused);
    }
    if opener(url.as_str()) {
        Ok(())
    } else {
        tracing::warn!(
            code = "server_page_open_failed",
            "the browser could not be opened"
        );
        Err(ServerPageNotOpened::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use LinkDecision::{Allow, OpenOutside, Refuse};

    #[test]
    fn server_pages_are_https_or_this_computer_in_development() {
        let ok = |raw: &str, local: bool| server_page_allowed(&Url::parse(raw).unwrap(), local);
        assert!(ok(
            "https://webmail.example.com/link-device?request=abc",
            false
        ));
        assert!(!ok("http://webmail.example.com/link-device", true));
        assert!(!ok("http://127.0.0.1:8080/link-device?request=a", false));
        assert!(ok("http://127.0.0.1:8080/link-device?request=a", true));
        assert!(!ok("https://u:p@webmail.example.com/", false));
        assert!(!ok("file:///C:/Windows", true));
        assert!(!ok("https://webmail.example.com/a|b", false));
    }

    /// The opener's answer is the result; a refused address never reaches it.
    #[test]
    fn a_server_page_reports_what_the_opener_answered() {
        let page = Url::parse("https://webmail.example.com/settings/mail-accounts").unwrap();
        let mut asked = Vec::new();
        let ok = open_server_page_with(&page, false, |a| {
            asked.push(a.to_owned());
            true
        });
        assert_eq!(ok, Ok(()));
        let failed = open_server_page_with(&page, false, |a| {
            asked.push(a.to_owned());
            false
        });
        assert_eq!(failed, Err(ServerPageNotOpened::Failed));
        assert_eq!(asked, [page.as_str(), page.as_str()]);

        let refused = Url::parse("http://webmail.example.com/settings/mail-accounts").unwrap();
        let mut reached = false;
        let answer = open_server_page_with(&refused, false, |_| {
            reached = true;
            true
        });
        assert_eq!(answer, Err(ServerPageNotOpened::Refused));
        assert!(!reached, "a refused address was handed to the opener");
    }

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
        // An outside address is never the window's page, and is not opened
        // outside either when the window itself is sent there.
        ("https://example.org/a?b=c#d", OpenOutside, Refuse),
        ("http://example.org", OpenOutside, Refuse),
        ("HTTPS://EXAMPLE.ORG/", OpenOutside, Refuse),
        ("https://192.0.2.1:8443/x", OpenOutside, Refuse),
        ("https://[2001:db8::1]/", OpenOutside, Refuse),
        ("https://xn--bcher-kva.example/", OpenOutside, Refuse),
        ("https://bücher.example/", OpenOutside, Refuse),
        ("https://example.org/a%20b%2F", OpenOutside, Refuse),
        ("mailto:ada@example.org", OpenOutside, Refuse),
        // A mail link's query or fragment: the sanitiser drops them.
        ("mailto:ada@example.org?subject=Hi", Refuse, Refuse),
        ("mailto:ada@example.org?bcc=eve@example.org", Refuse, Refuse),
        ("mailto:ada@example.org?", Refuse, Refuse),
        ("mailto:ada@example.org#x", Refuse, Refuse),
        ("mailto:ada%40example.org", OpenOutside, Refuse),
        // Characters a receiving program might read as more than an address.
        ("https://example.org/a^b", Refuse, Refuse),
        ("https://example.org/a|b", Refuse, Refuse),
        ("https://example.org/?q=a|calc", Refuse, Refuse),
        ("https://example.org/#a^b", Refuse, Refuse),
        ("https://example.org/%zz", Refuse, Refuse),
        ("https://example.org/%4", Refuse, Refuse),
        ("https://example.org/a%", Refuse, Refuse),
        // The parser percent-encodes a backtick in the fragment (`%60`).
        ("https://example.org/#a`b", OpenOutside, Refuse),
        ("mailto:ada@example.org?subject=a|b", Refuse, Refuse),
        ("mailto:ada@example.org?subject=%zz", Refuse, Refuse),
        // Host names with characters a name never needs.
        ("https://a_b.example/", Refuse, Refuse),
        ("https://ex!ample.org/", Refuse, Refuse),
        ("https://a~b.example/", Refuse, Refuse),
        ("https://a$b.example/", Refuse, Refuse),
        ("https://a&b.example/", Refuse, Refuse),
        ("https://a*b.example/", Refuse, Refuse),
        ("https://a,b.example/", Refuse, Refuse),
        ("https://a;b.example/", Refuse, Refuse),
        ("https://a=b.example/", Refuse, Refuse),
        ("https://a`b.example/", Refuse, Refuse),
        // `mailto:` needs one plausible address.
        ("mailto:ada", Refuse, Refuse),
        ("mailto:ada@", Refuse, Refuse),
        ("mailto:@example.org", Refuse, Refuse),
        ("mailto:ada@example.org,bob@example.org", Refuse, Refuse),
        ("mailto:ada@example.org%2Cbob@example.org", Refuse, Refuse),
        ("mailto:%22a%20b%22@example.org", Refuse, Refuse),
        ("mailto:ada%0A@example.org", Refuse, Refuse),
        ("mailto:ada@exa%C3%A4mple.org", Refuse, Refuse),
        ("mailto:ada@example..org", Refuse, Refuse),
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
        ("http://127.0.0.1:8080/", Refuse, Refuse),
        ("http://127.1.2.3/", Refuse, Refuse),
        ("http://2130706433/", Refuse, Refuse),
        ("http://0x7f000001/", Refuse, Refuse),
        ("http://0.0.0.0:3000/", Refuse, Refuse),
        ("http://0/", Refuse, Refuse),
        ("http://[::1]/", Refuse, Refuse),
        ("http://[::]/", Refuse, Refuse),
        ("http://[::ffff:127.0.0.1]/", Refuse, Refuse),
        ("http://[::ffff:0.0.0.0]/", Refuse, Refuse),
        ("http://[0:0:0:0:0:0:0:1]/", Refuse, Refuse),
        // Near this computer, but not it.
        ("http://128.0.0.1/", OpenOutside, Refuse),
        ("http://[::2]/", OpenOutside, Refuse),
        ("http://[::ffff:192.0.2.1]/", OpenOutside, Refuse),
        ("http://localhost.example/", OpenOutside, Refuse),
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
    fn opening_outside_is_rate_limited() {
        let start = Instant::now();
        let mut limiter = OutsideLimiter::new(3, Duration::from_secs(1));
        // A small burst, then nothing...
        assert!(limiter.allow(start));
        assert!(limiter.allow(start));
        assert!(limiter.allow(start));
        for _ in 0..100 {
            assert!(!limiter.allow(start));
        }
        assert!(!limiter.allow(start + Duration::from_millis(900)));
        // ...then one per second.
        let later = start + Duration::from_secs(1);
        assert!(limiter.allow(later));
        assert!(!limiter.allow(later));
        assert!(limiter.allow(later + Duration::from_secs(1)));
        // A long pause refills the burst, never more.
        let rested = start + Duration::from_secs(60);
        for _ in 0..3 {
            assert!(limiter.allow(rested));
        }
        assert!(!limiter.allow(rested));
    }

    #[test]
    fn plain_characters_and_mail_addresses() {
        assert!(plain_characters("https://example.org/a%20b?c=d#e"));
        for bad in [
            "https://example.org/\"",
            "https://example.org/ a",
            "https://example.org/\u{7f}",
            "https://example.org/\u{85}",
            "https://example.org/\u{a0}",
            "https://example.org/%g0",
        ] {
            assert!(!plain_characters(bad), "{bad:?}");
        }
        assert!(plausible_mail_address("ada.l+x@mail.example.org"));
        assert!(!plausible_mail_address("ada@example.org%"));
        assert!(!plausible_mail_address("ada@example.org?x"));
    }

    #[test]
    fn very_long_addresses_are_refused() {
        let url = parse(&format!("https://example.org/{}", "a".repeat(9000))).unwrap();
        assert_eq!(new_window(&url), Refuse);
        // The sanitiser's limit, not more.
        assert_eq!(MAX_OUTSIDE_URL_BYTES, 2048);
        let prefix = "https://example.org/";
        let at_limit = format!(
            "{prefix}{}",
            "a".repeat(MAX_OUTSIDE_URL_BYTES - prefix.len())
        );
        assert_eq!(new_window(&parse(&at_limit).unwrap()), OpenOutside);
        let over = format!("{at_limit}a");
        assert_eq!(new_window(&parse(&over).unwrap()), Refuse);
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
