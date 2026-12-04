//! Account setup from an email address: finds the IMAP and SMTP settings a
//! mail domain publishes, as a **suggestion** the person confirms before
//! anything is checked or saved ([`crate::OwnerHandle::lookup_mail_settings`]).
//!
//! # Where it looks, in this order
//!
//! 1. **The domain's own autoconfig host** (what Mailcow serves, in
//!    Thunderbird's `config-v1.1` format):
//!    `https://autoconfig.<domain>/mail/config-v1.1.xml?emailaddress=<address>`.
//!    First because it is the mail provider's own answer for exactly this
//!    address (Mailcow's answer is made for the address asked), from a host
//!    that exists only to answer it.
//! 2. **The domain's web site**:
//!    `https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml`, without
//!    the address. Second because the web site is often run by someone else
//!    than the mail server (a web host), so it is the weaker source.
//!
//! The first source with usable settings wins. The second is asked **only
//! when the first was not there** ([`SourceProblem::asks_next`]): no answer,
//! not found, an error status, too large, or an answer that is not a
//! settings file at all (what a catch-all web host serves for every name).
//! A first source that is `busy` (over WeMailIt's budget for that host, or
//! holding WeMailIt off) stops the lookup: it may answer in a moment, and
//! the weaker source never gets its turn that way.
//! When the first source answered with a settings file WeMailIt cannot use
//! (only unencrypted servers, say), redirected outside the domain, or named
//! a server WeMailIt refuses, the provider has spoken: the web site is not
//! asked to overrule it.
//!
//! Nothing else is asked: **no DNS SRV records** (RFC 6186; WeMailIt has no
//! DNS resolver that reads SRV records, only the system's address lookup,
//! and adding one is a dependency of its own), **no Microsoft
//! autodiscover**, **no guessed host names** (`mail.`, `imap.` …), and
//! **never the public Thunderbird database** (that would tell a third party
//! which domain the person uses).
//!
//! # What is sent, and where redirects may go
//!
//! Only the domain part decides where WeMailIt looks. The whole address is
//! sent once, in the query of source 1, because the Mailcow format asks for
//! it: it goes to the person's own mail domain (`autoconfig.<domain>`). A
//! redirect carries only what its `Location` holds, so the address goes on
//! only if that host puts it there. No password, no cookie, no sign-in: both
//! requests are plain `GET`s as the calendar fetcher makes them
//! ([`crate::calendar_feed`]): `https` only, on port 443, every address of a
//! name checked and refused when any is private, loopback, link-local, cloud
//! metadata or reserved (also after each of at most three redirects), the
//! connection pinned to the checked address, the certificate verified, at
//! most [`MAX_BYTES`] and [`FETCH_TIME`] each.
//!
//! **A redirect is followed only within the domain**: to `<domain>` itself
//! or one of its subdomains. A redirect anywhere else is not followed
//! (nothing is asked of that host) and the source gives
//! [`SourceProblem::RedirectedElsewhere`]. The settings are a claim about
//! the person's own domain, so they must come from it: a redirect to a third
//! party would make that party the author of the servers the person is
//! offered, and would hand it whatever the `Location` carries. Showing such
//! a host instead was weighed and refused: the person would have to judge a
//! name they have never heard of, at the moment they are most inclined to
//! click on. [`SuggestedSettings::source_address`] is the address that
//! answered, after any redirects.
//!
//! # What is accepted
//!
//! The answer is read with the bounded XML reader of [`crate::dav::xml`]
//! (no document type, no entities but the five predefined ones, UTF-8 only,
//! limits on depth and size). From it only:
//!
//! | Server | Accepted | Security |
//! |---|---|---|
//! | IMAP (`incomingServer type="imap"`) | port 993, `SSL` | TLS |
//! | IMAP | port 143, `STARTTLS` | STARTTLS |
//! | SMTP (`outgoingServer type="smtp"`) | port 465, `SSL` | TLS |
//! | SMTP | port 587, `STARTTLS` | STARTTLS |
//!
//! and only with a sign-in WeMailIt can do: a password sent inside the
//! encrypted connection (`password-cleartext`, its older name `plain`, or no
//! `authentication` named). WeMailIt signs in with IMAP `AUTHENTICATE
//! PLAIN`/`LOGIN` and SMTP `AUTH PLAIN`/`LOGIN` only, so
//! `password-encrypted` (CRAM-MD5) and its older name `secure` are refused:
//! the suggestion would fail at sign-in. OAuth and the others are refused
//! too. IMAP and SMTP entries refused for any of these reasons (or a host
//! name that is not a plain DNS name, or beyond the first [`MAX_SERVERS`])
//! are counted in [`SuggestedSettings::refused`]; usable entries that were
//! not chosen are not counted, nor entries of other protocols (POP3).
//! TLS from the first byte is preferred over STARTTLS (owner's decision D7:
//! with Mailcow's file this suggests SMTP 465); otherwise the file's own
//! order counts. Both an IMAP and an SMTP server must be found, or the
//! source gives nothing.
//!
//! # Host names: data to show, checked before they are shown
//!
//! Each host must be a plain DNS name of at most 253 characters with at least
//! one dot (no IP address, no `localhost`); an international name is kept in
//! its ASCII (punycode) form, which is the form to show. For each suggested
//! host the result says ([`HostCheck`]):
//!
//! - whether it is **inside the address's domain** (`<domain>` or a
//!   subdomain) **or elsewhere**: a provider may run mail on another domain,
//!   but the screen must make the person confirm that deliberately;
//! - what its addresses are, looked up once (without connecting):
//!   **public**, **not public** (any private, loopback, link-local, reserved
//!   or denied address), or **not found**.
//!
//! On the **server** a suggestion with a host that is not public is dropped
//! ([`SourceProblem::ServerNotPublic`]): the server's connect policy would
//! refuse it anyway, and naming it would tell a stranger's file which
//! internal names exist. On the **desktop** it is kept and flagged
//! ([`HostAddresses::NotPublic`]): a Mailcow at home is often reached by a
//! name that resolves to the home network, and the desktop may connect
//! there for settings typed in. The flag is never silently allowed: the
//! screen that shows the suggestion must ask for a deliberate confirmation
//! before such a host is used.
//!
//! A login name other than the address is kept only when it is printable
//! ASCII (no spaces, no invisible or direction-changing characters) of at
//! most [`MAX_LOGIN_CHARS`]; IMAP's and SMTP's are kept apart. The person sees
//! where the settings came from ([`SuggestedSettings::source_address`]) and
//! confirms or changes them; the servers are then checked as for settings
//! typed in (signing in, under the connect policy).
//!
//! # How long
//!
//! Each source has [`FETCH_TIME`] (10 seconds); the host check takes at most
//! the DNS time (5 seconds, both hosts at once). With the wait for a fetch
//! slot (2 seconds) a whole lookup can take about 27 seconds when the first
//! source does not answer; the screen's Looking Up state must allow for it.

use std::time::Duration;

use serde::Serialize;

use crate::calendar::subscribe::FeedProblem;
use crate::calendar_feed::{Ask, Document, FeedFetcher, FetchError};
use crate::config::{ServerEndpoint, TransportSecurity};
use crate::dav::xml::{Element, Ns};

/// Most bytes of one answer (a `config-v1.1` file is a few kilobytes).
pub const MAX_BYTES: usize = 64 * 1024;
/// Time limit of one fetch, redirects included.
pub const FETCH_TIME: Duration = Duration::from_secs(10);
/// Longest login name kept from an answer.
pub const MAX_LOGIN_CHARS: usize = 256;
/// Most servers of one kind read from an answer (the rest are refused).
pub const MAX_SERVERS: usize = 16;
/// Longest email address looked up (RFC 5321's path limit).
const MAX_ADDRESS_CHARS: usize = 254;
/// Longest local part (RFC 5321).
const MAX_LOCAL_CHARS: usize = 64;
/// The `Accept` of a lookup.
const ACCEPT: &str = "application/xml, text/xml;q=0.9, */*;q=0.1";

/// Where suggested settings came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSource {
    /// `https://autoconfig.<domain>/mail/config-v1.1.xml` (Mailcow's).
    AutoconfigHost,
    /// `https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml`.
    WellKnown,
}

impl SettingsSource {
    /// Every source, in the order they are asked.
    pub const ORDER: [Self; 2] = [Self::AutoconfigHost, Self::WellKnown];

    /// The wire and log name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AutoconfigHost => "autoconfig_host",
            Self::WellKnown => "well_known",
        }
    }
}

/// Why a source gave no settings. Never the site's own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceProblem {
    /// The site has no settings there (404, 410).
    NotPublished,
    /// No answer: the name does not exist, the connection or TLS failed,
    /// or the address is one WeMailIt never fetches from (a private or
    /// local network; told apart only in the debug log).
    Unreachable,
    /// No answer within [`FETCH_TIME`].
    TimedOut,
    /// The site refused (another error status).
    Refused,
    /// The answer is larger than [`MAX_BYTES`].
    TooLarge,
    /// The answer is not a `config-v1.1` file WeMailIt reads.
    NotSettings,
    /// The file has no IMAP and SMTP pair WeMailIt accepts (encrypted, on
    /// the usual ports, with a password sign-in WeMailIt can do).
    NoSecureSettings,
    /// The source redirected outside the address's domain; the redirect
    /// was not followed.
    RedirectedElsewhere,
    /// Server only: a suggested host has an address that is not public, so
    /// the suggestion was dropped.
    ServerNotPublic,
    /// Not asked: the site had its share of WeMailIt's requests for now, or
    /// asked WeMailIt to wait ([`crate::calendar_feed::SiteBudget`]). Try
    /// again later; the lookup stops here.
    Busy,
}

impl SourceProblem {
    /// The wire and log name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotPublished => "not_published",
            Self::Unreachable => "unreachable",
            Self::TimedOut => "timed_out",
            Self::Refused => "refused",
            Self::TooLarge => "too_large",
            Self::NotSettings => "not_settings",
            Self::NoSecureSettings => "no_secure_settings",
            Self::RedirectedElsewhere => "redirected_elsewhere",
            Self::ServerNotPublic => "server_not_public",
            Self::Busy => "busy",
        }
    }

    /// Whether the next source is asked after this one: only when the
    /// source was not there (see the module docs), never when it answered
    /// with settings WeMailIt will not use.
    pub fn asks_next(self) -> bool {
        match self {
            Self::NotPublished
            | Self::Unreachable
            | Self::TimedOut
            | Self::Refused
            | Self::TooLarge
            | Self::NotSettings => true,
            // Busy stops too (security recheck N3): the provider's own
            // source may answer in a moment, and making it busy must never
            // hand the lookup to the weaker web-site source.
            Self::NoSecureSettings
            | Self::RedirectedElsewhere
            | Self::ServerNotPublic
            | Self::Busy => false,
        }
    }

    fn of_fetch(error: FetchError) -> Self {
        let problem = match error {
            // The site's budget or its own hold: busy, never "unreachable"
            // (it may answer in a moment).
            FetchError::SiteBusy | FetchError::Throttled(_) => return Self::Busy,
            FetchError::Problem(p) => p,
        };
        match problem {
            FeedProblem::NotFound => Self::NotPublished,
            FeedProblem::TimedOut => Self::TimedOut,
            FeedProblem::TooLarge => Self::TooLarge,
            FeedProblem::Refused => Self::Refused,
            // Private and refused addresses read as no answer (as for
            // calendars: what a name resolves to is not told).
            FeedProblem::NotHttps
            | FeedProblem::PrivateAddress
            | FeedProblem::NotAllowed
            | FeedProblem::Unreachable
            | FeedProblem::TooManyRedirects
            | FeedProblem::AddressLost => Self::Unreachable,
            FeedProblem::Busy => Self::Busy,
            FeedProblem::NotCalendar
            | FeedProblem::TooManyEvents
            | FeedProblem::Emptied
            | FeedProblem::TooLargeToKeep => Self::NotSettings,
        }
    }
}

/// One source that gave no settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SourceTried {
    /// The source.
    pub source: SettingsSource,
    /// Why it gave nothing.
    pub problem: SourceProblem,
}

/// Where a suggested host is, against the address's domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostPlace {
    /// The domain itself or one of its subdomains.
    InDomain,
    /// Any other domain: the screen must make the person confirm it.
    Elsewhere,
}

/// What a suggested host's addresses are (looked up once, not connected to).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostAddresses {
    /// Every address is public (and none is on the operator's deny list).
    Public,
    /// At least one address is private, local, reserved or denied. Dropped
    /// on the server; on the desktop the screen must ask for a deliberate
    /// confirmation.
    NotPublic,
    /// The name has no address now (or did not answer in time).
    NotFound,
}

/// The facts about one suggested host, for the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HostCheck {
    /// Inside the address's domain or elsewhere.
    pub place: HostPlace,
    /// What its addresses are.
    pub addresses: HostAddresses,
}

/// Settings found for an address: a suggestion to show and confirm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SuggestedSettings {
    /// Where they came from.
    pub source: SettingsSource,
    /// The address that answered (after any redirects, all within the
    /// domain), without its query (so without the email address), as shown
    /// to the person.
    pub source_address: String,
    /// The incoming server: 993 with TLS or 143 with STARTTLS. Its host is
    /// in ASCII (punycode).
    pub imap: ServerEndpoint,
    /// The facts about the incoming server's host.
    pub imap_host: HostCheck,
    /// The incoming server's login name, if the file names one other than
    /// the email address.
    pub imap_username: Option<String>,
    /// The outgoing server: 465 with TLS or 587 with STARTTLS. Its host is
    /// in ASCII (punycode).
    pub smtp: ServerEndpoint,
    /// The facts about the outgoing server's host.
    pub smtp_host: HostCheck,
    /// The outgoing server's login name, if the file names one other than
    /// the email address.
    pub smtp_username: Option<String>,
    /// IMAP and SMTP entries of the file WeMailIt refused (unencrypted,
    /// another port, a sign-in it cannot do, a host that is not a plain
    /// name, beyond [`MAX_SERVERS`]). Usable entries not chosen and other
    /// protocols are not counted.
    pub refused: u32,
}

/// What a lookup found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MailSettingsLookup {
    /// The settings, if a source gave usable ones.
    pub found: Option<SuggestedSettings>,
    /// The sources asked that gave none, in the order asked.
    pub tried: Vec<SourceTried>,
}

/// An email address split for a lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LookupAddress {
    /// The address as sent to source 1 (local part as typed, the domain in
    /// its ASCII form).
    pub email: String,
    /// The part before the `@`.
    pub local: String,
    /// The domain in its ASCII (punycode) form, lower case.
    pub domain: String,
}

/// Whether `host` is a plain DNS name a suggestion may name: an
/// international name in its ASCII (punycode) form, lower case after
/// [`crate::detect::normalise`], with at least one dot, not an IP address
/// and not `localhost`.
fn plain_dns_name(host: &str) -> Option<String> {
    let host = host.trim();
    if host.is_empty() || host.starts_with('[') {
        return None;
    }
    let ascii = match url::Host::parse(host).ok()? {
        url::Host::Domain(d) => d,
        url::Host::Ipv4(_) | url::Host::Ipv6(_) => return None,
    };
    let host = crate::detect::normalise(&ascii)?;
    if host.parse::<std::net::IpAddr>().is_ok()
        || !host.contains('.')
        || host == "localhost"
        || host.ends_with(".localhost")
    {
        return None;
    }
    Some(host)
}

/// Whether `host` (a plain DNS name) is `domain` or one of its subdomains.
pub(crate) fn in_domain(host: &str, domain: &str) -> bool {
    let host = host.trim_end_matches('.');
    host.eq_ignore_ascii_case(domain)
        || host.len().checked_sub(domain.len() + 1).is_some_and(|cut| {
            host.as_bytes()[cut] == b'.' && host[cut + 1..].eq_ignore_ascii_case(domain)
        })
}

/// Whether `text` is printable ASCII only (no space, no control, nothing
/// outside ASCII): what a login name or a local part may hold.
fn printable_ascii(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_graphic())
}

/// Splits and checks an email address for a lookup: one `@`, a local part
/// of printable ASCII without `%`, a domain that is a plain DNS name (an
/// international one in its ASCII form). `None` otherwise.
pub(crate) fn lookup_address(text: &str) -> Option<LookupAddress> {
    let text = text.trim();
    if text.is_empty()
        || text.chars().count() > MAX_ADDRESS_CHARS
        || text
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '%')
    {
        return None;
    }
    let (local, domain) = text.split_once('@')?;
    if local.is_empty()
        || local.len() > MAX_LOCAL_CHARS
        || !printable_ascii(local)
        || domain.contains('@')
    {
        return None;
    }
    let domain = plain_dns_name(domain)?;
    // `autoconfig.` must still make a name of at most 253 characters.
    if domain.len() > 253 - "autoconfig.".len() {
        return None;
    }
    Some(LookupAddress {
        email: format!("{local}@{domain}"),
        local: local.to_owned(),
        domain,
    })
}

/// The domain a lookup of `email` asks, in its ASCII (punycode) form, or
/// `None` when `email` is not an address that can be looked up (the same
/// checks as [`crate::OwnerHandle::lookup_mail_settings`]): for a host's
/// audit entry, which keeps the domain and never the address.
pub fn lookup_domain(email: &str) -> Option<String> {
    lookup_address(email).map(|a| a.domain)
}

/// The address `source` is read from for `address`, on `port` (tests: the
/// local listener's; otherwise the default, 443).
pub(crate) fn source_url(
    source: SettingsSource,
    address: &LookupAddress,
    port: Option<u16>,
) -> Option<url::Url> {
    let authority = |host: &str| match port {
        Some(p) => format!("https://{host}:{p}"),
        None => format!("https://{host}"),
    };
    let mut url = match source {
        SettingsSource::AutoconfigHost => url::Url::parse(&format!(
            "{}/mail/config-v1.1.xml",
            authority(&format!("autoconfig.{}", address.domain))
        )),
        SettingsSource::WellKnown => url::Url::parse(&format!(
            "{}/.well-known/autoconfig/mail/config-v1.1.xml",
            authority(&address.domain)
        )),
    }
    .ok()?;
    if source == SettingsSource::AutoconfigHost {
        url.query_pairs_mut()
            .append_pair("emailaddress", &address.email);
    }
    Some(url)
}

/// `url` without its query and fragment: what the person is shown.
fn shown_address(url: &url::Url) -> String {
    let mut shown = url.clone();
    shown.set_query(None);
    shown.set_fragment(None);
    shown.to_string()
}

/// The server kinds of a `config-v1.1` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Imap,
    Smtp,
}

/// One server accepted from a file, with its rank (lower is better).
struct Candidate {
    endpoint: ServerEndpoint,
    username: Option<String>,
    rank: u8,
}

/// What a file offers: the best IMAP and SMTP server, each with its login
/// name, and how many IMAP and SMTP entries were refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileSettings {
    pub imap: ServerEndpoint,
    pub imap_username: Option<String>,
    pub smtp: ServerEndpoint,
    pub smtp_username: Option<String>,
    pub refused: u32,
}

/// `text` with the placeholders of the format filled in for `address`.
fn fill(text: &str, address: &LookupAddress) -> String {
    text.replace("%EMAILADDRESS%", &address.email)
        .replace("%EMAILLOCALPART%", &address.local)
        .replace("%EMAILDOMAIN%", &address.domain)
}

/// The security a server entry may be used with, if any.
fn accepted(kind: Kind, port: u16, socket: &str) -> Option<TransportSecurity> {
    let socket = socket.to_ascii_uppercase();
    match (kind, port, socket.as_str()) {
        (Kind::Imap, 993, "SSL") | (Kind::Smtp, 465, "SSL") => Some(TransportSecurity::Tls),
        (Kind::Imap, 143, "STARTTLS") | (Kind::Smtp, 587, "STARTTLS") => {
            Some(TransportSecurity::StartTls)
        }
        _ => None,
    }
}

/// Whether the entry's sign-in is one WeMailIt can do: a password sent
/// inside the encrypted connection (`password-cleartext`, or the format's
/// older name `plain`), or none named. `password-encrypted` and its older
/// name `secure` mean CRAM-MD5, which WeMailIt does not speak.
fn password_sign_in(server: &Element) -> bool {
    let mut named = server
        .children_named(Ns::Other, "authentication")
        .map(|a| a.trimmed().to_ascii_lowercase())
        .peekable();
    if named.peek().is_none() {
        return true;
    }
    named.any(|a| a == "password-cleartext" || a == "plain")
}

/// A login name from the file: filled in, printable ASCII of at most
/// [`MAX_LOGIN_CHARS`], with no placeholder left; `None` (the address is
/// used) otherwise, or when it is the address itself.
fn login_of(server: &Element, address: &LookupAddress) -> Option<String> {
    let raw = server.child(Ns::Other, "username")?.trimmed();
    let login = fill(raw, address);
    if login.is_empty()
        || login.contains('%')
        || login.len() > MAX_LOGIN_CHARS
        || !printable_ascii(&login)
        || login.eq_ignore_ascii_case(&address.email)
    {
        return None;
    }
    Some(login)
}

/// The server an entry describes, if WeMailIt accepts it.
fn candidate(server: &Element, kind: Kind, address: &LookupAddress) -> Option<Candidate> {
    let host = fill(server.child(Ns::Other, "hostname")?.trimmed(), address);
    let host = plain_dns_name(&host)?;
    let port_text = server.child(Ns::Other, "port")?.trimmed();
    if port_text.is_empty() || port_text.len() > 5 || !port_text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let port: u16 = port_text.parse().ok()?;
    let socket = server.child(Ns::Other, "socketType")?.trimmed();
    let security = accepted(kind, port, socket)?;
    if !password_sign_in(server) {
        return None;
    }
    Some(Candidate {
        endpoint: ServerEndpoint::new(host, port, security),
        username: login_of(server, address),
        rank: u8::from(security != TransportSecurity::Tls),
    })
}

/// Reads a `config-v1.1` file for `address`: the best IMAP and SMTP server
/// it offers, and how many IMAP and SMTP entries were refused.
pub(crate) fn read_config(
    bytes: &[u8],
    address: &LookupAddress,
) -> Result<FileSettings, SourceProblem> {
    let root = crate::dav::xml::parse(bytes).map_err(|_| SourceProblem::NotSettings)?;
    if !root.is(Ns::Other, "clientConfig") {
        return Err(SourceProblem::NotSettings);
    }
    let provider = root
        .child(Ns::Other, "emailProvider")
        .ok_or(SourceProblem::NotSettings)?;
    let mut refused = 0u32;
    let mut best = |kind: Kind, element: &str, kind_attr: &str| -> Option<Candidate> {
        let mut found: Option<Candidate> = None;
        let mut seen = 0usize;
        for server in provider.children_named(Ns::Other, element) {
            // Other protocols (POP3 …) are not WeMailIt's: not counted.
            if !server
                .attr("type")
                .is_some_and(|t| t.eq_ignore_ascii_case(kind_attr))
            {
                continue;
            }
            seen += 1;
            let usable = (seen <= MAX_SERVERS)
                .then(|| candidate(server, kind, address))
                .flatten();
            match usable {
                None => refused = refused.saturating_add(1),
                Some(c) => {
                    // A usable entry ranked lower is an alternative, not a
                    // refusal: not counted.
                    if found.as_ref().is_none_or(|f| c.rank < f.rank) {
                        found = Some(c);
                    }
                }
            }
        }
        found
    };
    let imap = best(Kind::Imap, "incomingServer", "imap");
    let smtp = best(Kind::Smtp, "outgoingServer", "smtp");
    let (Some(imap), Some(smtp)) = (imap, smtp) else {
        return Err(SourceProblem::NoSecureSettings);
    };
    Ok(FileSettings {
        imap: imap.endpoint,
        imap_username: imap.username,
        smtp: smtp.endpoint,
        smtp_username: smtp.username,
        refused,
    })
}

/// The facts about the two suggested hosts: their place against `domain`
/// and their addresses (both looked up at once; once when they are the
/// same host).
async fn check_hosts(
    fetcher: &FeedFetcher,
    imap: &str,
    smtp: &str,
    domain: &str,
) -> (HostCheck, HostCheck) {
    let (imap_addresses, smtp_addresses) = if imap == smtp {
        let one = fetcher.host_addresses(imap).await;
        (one, one)
    } else {
        tokio::join!(fetcher.host_addresses(imap), fetcher.host_addresses(smtp))
    };
    let place = |host: &str| {
        if in_domain(host, domain) {
            HostPlace::InDomain
        } else {
            HostPlace::Elsewhere
        }
    };
    (
        HostCheck {
            place: place(imap),
            addresses: imap_addresses,
        },
        HostCheck {
            place: place(smtp),
            addresses: smtp_addresses,
        },
    )
}

/// Looks the settings of `address` up with `fetcher`, source by source in
/// [`SettingsSource::ORDER`], until one gives usable settings or answers
/// with settings WeMailIt will not use. `server`: the engine is the
/// WeMailIt server (a suggestion with a host that is not public is dropped,
/// not flagged).
#[cfg(test)]
pub(crate) async fn lookup(
    fetcher: &FeedFetcher,
    address: &LookupAddress,
    server: bool,
) -> MailSettingsLookup {
    lookup_as(fetcher, "test", address, server).await
}

/// [`lookup`] for `who` (the person's id): each request is counted in the
/// fetcher's budget per site for them, and honours its holds
/// ([`crate::calendar_feed::SiteBudget`]).
pub(crate) async fn lookup_as(
    fetcher: &FeedFetcher,
    who: &str,
    address: &LookupAddress,
    server: bool,
) -> MailSettingsLookup {
    let port = fetcher.test_loopback_port();
    let ask = Ask {
        accept: ACCEPT,
        max_bytes: MAX_BYTES,
        time_limit: FETCH_TIME,
        what: "mail settings",
    };
    let within = |next: &url::Url| {
        next.host_str()
            .is_some_and(|h| in_domain(h, &address.domain))
    };
    let mut tried = Vec::new();
    for source in SettingsSource::ORDER {
        let problem = match source_url(source, address, port).map(|u| fetcher.normalize(u.as_str()))
        {
            None | Some(Err(_)) => SourceProblem::Unreachable,
            Some(Ok(url)) => match fetcher.fetch_document(who, &url, ask, &within).await {
                Err(p) => SourceProblem::of_fetch(p),
                Ok(Document::RedirectRefused) => SourceProblem::RedirectedElsewhere,
                Ok(Document::Body(bytes, answered)) => match read_config(&bytes, address) {
                    Err(p) => p,
                    Ok(file) => {
                        let (imap_host, smtp_host) =
                            check_hosts(fetcher, &file.imap.host, &file.smtp.host, &address.domain)
                                .await;
                        let not_public = |c: HostCheck| c.addresses == HostAddresses::NotPublic;
                        if server && (not_public(imap_host) || not_public(smtp_host)) {
                            SourceProblem::ServerNotPublic
                        } else {
                            return MailSettingsLookup {
                                found: Some(SuggestedSettings {
                                    source,
                                    source_address: shown_address(&answered),
                                    imap: file.imap,
                                    imap_host,
                                    imap_username: file.imap_username,
                                    smtp: file.smtp,
                                    smtp_host,
                                    smtp_username: file.smtp_username,
                                    refused: file.refused,
                                }),
                                tried,
                            };
                        }
                    }
                },
            },
        };
        tracing::debug!(
            source = source.as_str(),
            problem = problem.as_str(),
            "mail settings: nothing usable from this source"
        );
        tried.push(SourceTried { source, problem });
        if !problem.asks_next() {
            break;
        }
    }
    MailSettingsLookup { found: None, tried }
}

#[cfg(test)]
#[path = "autoconfig_tests.rs"]
mod tests;
