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
//! The first source with usable settings wins; the second is asked only when
//! the first gave none. Nothing else is asked: **no DNS SRV records** (RFC
//! 6186; WeMailIt has no DNS resolver that reads SRV records, only the
//! system's address lookup, and adding one is a dependency of its own), **no
//! Microsoft autodiscover**, **no guessed host names** (`mail.`, `imap.`
//! …), and **never the public Thunderbird database** (that would tell a
//! third party which domain the person uses).
//!
//! # What is sent
//!
//! Only the domain part decides where WeMailIt looks. The whole address is
//! sent once, in the query of source 1, because the Mailcow format asks for
//! it: it goes to the person's own mail domain (`autoconfig.<domain>`), and
//! to wherever that host redirects (each redirect is checked like the first
//! address). No password, no cookie, no sign-in: both requests are plain
//! `GET`s as the calendar fetcher makes them ([`crate::calendar_feed`]):
//! `https` only, on port 443, every address of a name checked and refused
//! when any is private, loopback, link-local, cloud metadata or reserved (also
//! after each of at most three redirects), the connection pinned to the
//! checked address, the certificate verified, at most [`MAX_BYTES`] and
//! [`FETCH_TIME`] each.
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
//! and only with a password sign-in (`password-cleartext`,
//! `password-encrypted`, or none named). Anything else (`plain`, other
//! ports, OAuth, POP3) is left out and counted in
//! [`SuggestedSettings::left_out`]; it is never offered. TLS from the first
//! byte is preferred over STARTTLS; otherwise the file's own order counts.
//! Both an IMAP and an SMTP server must be found, or the source gives
//! nothing.
//!
//! Host names in the answer are data to show, not to trust: each must be a
//! plain DNS name of at most 253 characters with at least one dot (no IP
//! address, no `localhost`), or the server is left out. A login name other
//! than the address is kept only when it is one plain line of at most
//! [`MAX_LOGIN_CHARS`]. The person sees where the settings came from
//! ([`SuggestedSettings::source_address`]) and confirms or changes them; the
//! servers are then checked as for settings typed in (signing in, under the
//! connect policy).

use std::time::Duration;

use serde::Serialize;

use crate::calendar::subscribe::FeedProblem;
use crate::calendar_feed::{Ask, FeedFetcher};
use crate::config::{ServerEndpoint, TransportSecurity};
use crate::dav::xml::{Element, Ns};

/// Most bytes of one answer (a `config-v1.1` file is a few kilobytes).
pub const MAX_BYTES: usize = 64 * 1024;
/// Time limit of one fetch, redirects included.
pub const FETCH_TIME: Duration = Duration::from_secs(10);
/// Longest login name kept from an answer.
pub const MAX_LOGIN_CHARS: usize = 256;
/// Most servers of one kind read from an answer (the rest are left out).
const MAX_SERVERS: usize = 16;
/// Longest email address looked up (RFC 5321's path limit).
const MAX_ADDRESS_CHARS: usize = 254;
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
    /// the usual ports, with a password sign-in).
    NoSecureSettings,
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
        }
    }

    fn of_fetch(problem: FeedProblem) -> Self {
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
            | FeedProblem::Busy
            | FeedProblem::AddressLost => Self::Unreachable,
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

/// Settings found for an address: a suggestion to show and confirm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SuggestedSettings {
    /// Where they came from.
    pub source: SettingsSource,
    /// The address they were read from, without its query (so without the
    /// email address), as shown to the person.
    pub source_address: String,
    /// The incoming server: 993 with TLS or 143 with STARTTLS.
    pub imap: ServerEndpoint,
    /// The outgoing server: 465 with TLS or 587 with STARTTLS.
    pub smtp: ServerEndpoint,
    /// A login name other than the email address, if the file names one.
    pub username: Option<String>,
    /// Servers in the file WeMailIt left out (unencrypted, another port,
    /// another sign-in, another protocol).
    pub left_out: u32,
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

/// Whether `host` is a plain DNS name a suggestion may name: lower case
/// after [`crate::detect::normalise`], with at least one dot, not an IP
/// address and not `localhost`.
fn plain_dns_name(host: &str) -> Option<String> {
    let host = crate::detect::normalise(host)?;
    if host.parse::<std::net::IpAddr>().is_ok()
        || !host.contains('.')
        || host == "localhost"
        || host.ends_with(".localhost")
    {
        return None;
    }
    Some(host)
}

/// Splits and checks an email address for a lookup: one `@`, a local part
/// of one plain line, a domain that is a plain DNS name (an international
/// one in its ASCII form). `None` otherwise.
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
    if local.is_empty() || local.chars().count() > 64 || domain.contains('@') {
        return None;
    }
    let ascii = match url::Host::parse(domain).ok()? {
        url::Host::Domain(d) => d,
        url::Host::Ipv4(_) | url::Host::Ipv6(_) => return None,
    };
    let domain = plain_dns_name(&ascii)?;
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

/// Whether the entry's sign-in is a password (or not named).
fn password_sign_in(server: &Element) -> bool {
    let mut named = server
        .children_named(Ns::Other, "authentication")
        .map(|a| a.trimmed().to_ascii_lowercase())
        .peekable();
    if named.peek().is_none() {
        return true;
    }
    named.any(|a| a == "password-cleartext" || a == "password-encrypted")
}

/// A login name from the file: filled in, one plain line of at most
/// [`MAX_LOGIN_CHARS`], with no placeholder left; `None` (the address is
/// used) otherwise, or when it is the address itself.
fn login_of(server: &Element, address: &LookupAddress) -> Option<String> {
    let raw = server.child(Ns::Other, "username")?.trimmed();
    let login = fill(raw, address);
    if login.is_empty()
        || login.contains('%')
        || login.chars().count() > MAX_LOGIN_CHARS
        || login.chars().any(|c| c.is_control() || c.is_whitespace())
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
/// it offers, and how many entries were left out.
pub(crate) fn read_config(
    bytes: &[u8],
    address: &LookupAddress,
) -> Result<(ServerEndpoint, ServerEndpoint, Option<String>, u32), SourceProblem> {
    let root = crate::dav::xml::parse(bytes).map_err(|_| SourceProblem::NotSettings)?;
    if !root.is(Ns::Other, "clientConfig") {
        return Err(SourceProblem::NotSettings);
    }
    let provider = root
        .child(Ns::Other, "emailProvider")
        .ok_or(SourceProblem::NotSettings)?;
    let mut left_out = 0u32;
    let mut best = |kind: Kind, element: &str, kind_attr: &str| -> Option<Candidate> {
        let mut found: Option<Candidate> = None;
        for (i, server) in provider.children_named(Ns::Other, element).enumerate() {
            let usable = (i < MAX_SERVERS)
                .then(|| {
                    server
                        .attr("type")
                        .is_some_and(|t| t.eq_ignore_ascii_case(kind_attr))
                        .then(|| candidate(server, kind, address))
                        .flatten()
                })
                .flatten();
            match usable {
                Some(c) if found.as_ref().is_none_or(|f| c.rank < f.rank) => {
                    if found.is_some() {
                        left_out = left_out.saturating_add(1);
                    }
                    found = Some(c);
                }
                _ => left_out = left_out.saturating_add(1),
            }
        }
        found
    };
    let imap = best(Kind::Imap, "incomingServer", "imap");
    let smtp = best(Kind::Smtp, "outgoingServer", "smtp");
    let (Some(imap), Some(smtp)) = (imap, smtp) else {
        return Err(SourceProblem::NoSecureSettings);
    };
    let username = imap.username.or(smtp.username);
    Ok((imap.endpoint, smtp.endpoint, username, left_out))
}

/// Looks the settings of `address` up with `fetcher`, source by source in
/// [`SettingsSource::ORDER`], until one gives usable settings.
pub(crate) async fn lookup(fetcher: &FeedFetcher, address: &LookupAddress) -> MailSettingsLookup {
    let port = fetcher.test_loopback_port();
    let ask = Ask {
        accept: ACCEPT,
        max_bytes: MAX_BYTES,
        time_limit: FETCH_TIME,
        what: "mail settings",
    };
    let mut tried = Vec::new();
    for source in SettingsSource::ORDER {
        let problem = match source_url(source, address, port).map(|u| fetcher.normalize(u.as_str()))
        {
            None | Some(Err(_)) => SourceProblem::Unreachable,
            Some(Ok(url)) => match fetcher.fetch_document(&url, ask).await {
                Err(p) => SourceProblem::of_fetch(p),
                Ok(bytes) => match read_config(&bytes, address) {
                    Err(p) => p,
                    Ok((imap, smtp, username, left_out)) => {
                        return MailSettingsLookup {
                            found: Some(SuggestedSettings {
                                source,
                                source_address: shown_address(&url),
                                imap,
                                smtp,
                                username,
                                left_out,
                            }),
                            tried,
                        };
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
    }
    MailSettingsLookup { found: None, tried }
}

#[cfg(test)]
#[path = "autoconfig_tests.rs"]
mod tests;
