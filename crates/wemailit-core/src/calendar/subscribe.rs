//! Subscribing to a calendar by its address, and importing a calendar file
//! (calendar-next.html, view 5 and decisions 12 to 15): what the engine
//! answers, and the address rules. The fetcher is [`crate::calendar_feed`];
//! the engine's side is `engine::calendar_subscribe`.
//!
//! - **Subscriptions are WeMailIt's own** (decision 13): kept in WeMailIt's
//!   store as a calendar of the account (read only, never synced with the
//!   mail server, never written to it), refreshed by WeMailIt from the
//!   address: by the server for the web client, by the app for the desktop
//!   (decision 12).
//! - **Addresses**: `https` only (`webcal://` and `webcals://` are read over
//!   `https`); port 443; no user name or password in it; a host name or a
//!   public address. The fetcher checks every address again after the name
//!   is looked up and after every redirect.
//! - **Refresh** every day by default; every 6 hours at most often, or every
//!   week (decision 14). A refresh that fails, or answers something that
//!   cannot be read, changes nothing stored: the events last fetched stay.
//! - **Nothing is removed for good.** Removing a subscription keeps it,
//!   with its events, under Recently Deleted for 30 days (Put Back brings it
//!   back as it was); an imported event is an ordinary event of the
//!   calendar it went into, deleted like any other (to Recently Deleted).
//! - **Imports** (decision 15) are read in full first and shown as a
//!   preview; events already in the calendar chosen (the same identity) are
//!   skipped, meetings are added as the person's own events without people
//!   (so the calendar server sends nothing), at most 5 MB and 2,000 events
//!   per file.

use serde::Serialize;

use super::file::FileProblem;
use crate::model::{AccountId, DavCollectionId};

/// The only port a subscribed calendar is fetched from (`https`).
pub const FEED_PORT: u16 = 443;
/// Longest calendar address kept.
pub const MAX_ADDRESS_BYTES: usize = 2_048;
/// Longest name of a subscribed calendar, in characters.
pub const MAX_NAME_CHARS: usize = 80;
/// Most subscribed calendars of one account (removed ones under Recently
/// Deleted included).
pub const MAX_SUBSCRIPTIONS_PER_ACCOUNT: usize = 20;
/// How long a removed subscription is kept under Recently Deleted.
pub const REMOVED_KEEP_SECS: i64 = 30 * 86_400;
/// Most events one import request adds (the window asks again for the
/// rest, so each request stays short).
pub const MAX_IMPORT_BATCH: usize = 50;
/// How long a file read for an import is kept for its preview and import.
pub const IMPORT_KEEP_SECS: i64 = 30 * 60;
/// Most bytes of a file name shown for an import.
pub const MAX_FILE_NAME_CHARS: usize = 120;

/// How often a subscribed calendar is refreshed (decision 14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Refresh {
    /// Every 6 hours, the most often.
    SixHours,
    /// Every day (the default).
    Daily,
    /// Every week.
    Weekly,
}

impl Refresh {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SixHours => "six_hours",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
        }
    }

    /// From the wire name.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "six_hours" => Some(Self::SixHours),
            "daily" => Some(Self::Daily),
            "weekly" => Some(Self::Weekly),
            _ => None,
        }
    }

    /// Seconds between two refreshes.
    pub fn seconds(self) -> i64 {
        match self {
            Self::SixHours => 6 * 3_600,
            Self::Daily => 86_400,
            Self::Weekly => 7 * 86_400,
        }
    }

    /// From stored seconds (anything else reads as daily).
    pub fn from_seconds(secs: i64) -> Self {
        match secs {
            s if s == Self::SixHours.seconds() => Self::SixHours,
            s if s == Self::Weekly.seconds() => Self::Weekly,
            _ => Self::Daily,
        }
    }
}

/// Why a subscribed calendar could not be fetched or read. Never the site's
/// own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedProblem {
    /// Not an `https` address (or one that redirected to another scheme).
    NotHttps,
    /// The address, or a name it resolves to, is on a private, loopback,
    /// link-local or other non-public network, or a cloud metadata address
    /// (also after a redirect).
    PrivateAddress,
    /// Not an address WeMailIt fetches from: another port, a user name or
    /// password in it, or not a plain host name.
    NotAllowed,
    /// The site could not be reached (no answer, a name not found, TLS
    /// failed).
    Unreachable,
    /// The site did not answer within 20 seconds.
    TimedOut,
    /// The answer is larger than 5 MB.
    TooLarge,
    /// The site has no calendar at that address (404, 410).
    NotFound,
    /// The site refused (sign-in asked for, forbidden, another error).
    Refused,
    /// More than 3 redirects.
    TooManyRedirects,
    /// The answer is not a calendar WeMailIt can read.
    NotCalendar,
    /// The calendar has more than 2,000 events.
    TooManyEvents,
    /// The calendar has no events at all while it had some before: the
    /// events fetched last are kept.
    Emptied,
    /// Held back by WeMailIt's own limits (too many fetches at once): the
    /// site was not asked. Try again in a moment.
    Busy,
    /// A storage limit was reached: what fits is stored.
    TooLargeToKeep,
    /// The address is kept sealed with a key of the account kept beside its
    /// mail password, and that key is gone (the passwords were removed, for
    /// example when the person was blocked): the address cannot be read
    /// again. The events stay; subscribing again brings them back.
    AddressLost,
}

impl FeedProblem {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotHttps => "not_https",
            Self::PrivateAddress => "private_address",
            Self::NotAllowed => "not_allowed",
            Self::Unreachable => "unreachable",
            Self::TimedOut => "timed_out",
            Self::TooLarge => "too_large",
            Self::NotFound => "not_found",
            Self::Refused => "refused",
            Self::TooManyRedirects => "too_many_redirects",
            Self::NotCalendar => "not_calendar",
            Self::TooManyEvents => "too_many_events",
            Self::Emptied => "emptied",
            Self::Busy => "busy",
            Self::TooLargeToKeep => "too_large_to_keep",
            Self::AddressLost => "address_lost",
        }
    }

    /// From the wire name.
    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::NotHttps,
            Self::PrivateAddress,
            Self::NotAllowed,
            Self::Unreachable,
            Self::TimedOut,
            Self::TooLarge,
            Self::NotFound,
            Self::Refused,
            Self::TooManyRedirects,
            Self::NotCalendar,
            Self::TooManyEvents,
            Self::Emptied,
            Self::Busy,
            Self::TooLargeToKeep,
            Self::AddressLost,
        ]
        .into_iter()
        .find(|p| p.as_str() == text)
    }

    /// What the person is told.
    pub fn reason(self) -> &'static str {
        match self {
            Self::NotHttps => "Only https addresses on the internet can be used.",
            Self::PrivateAddress => {
                "Only https addresses on the internet can be used. This one is on a private network."
            }
            Self::NotAllowed => {
                "This address cannot be used: only https addresses on the usual port, without a \
                 user name or password in them, can be read."
            }
            Self::Unreachable => "The site did not answer.",
            Self::TimedOut => "The site did not answer within 20 seconds.",
            Self::TooLarge => "The calendar is larger than 5 MB.",
            Self::NotFound => "The site has no calendar at this address.",
            Self::Refused => "The site refused to give the calendar.",
            Self::TooManyRedirects => "The site sent WeMailIt on to other addresses too many times.",
            Self::NotCalendar => "The address does not give a calendar WeMailIt can read.",
            Self::TooManyEvents => "The calendar has more than 2,000 events.",
            Self::Emptied => {
                "The site answered with an empty calendar, so the events read before are kept."
            }
            Self::Busy => "Many calendars are being read at once; try again in a moment.",
            Self::TooLargeToKeep => "There is no room to keep all of this calendar's events.",
            Self::AddressLost => {
                "WeMailIt can no longer read this calendar's address. Remove the subscription and \
                 subscribe again."
            }
        }
    }

    /// Whether the address itself is the problem, so trying it again as it
    /// is cannot help (the window keeps Subscribe off until it changes).
    pub fn of_address(self) -> bool {
        matches!(
            self,
            Self::NotHttps | Self::PrivateAddress | Self::NotAllowed | Self::NotFound
        )
    }

    /// The problem of a file that could not be read. (A subscribed
    /// calendar may be empty: [`FileProblem::NoEvents`] never comes from
    /// [`super::file::split`].)
    pub fn of_file(problem: FileProblem) -> Self {
        match problem {
            FileProblem::TooLarge => Self::TooLarge,
            FileProblem::TooManyEvents => Self::TooManyEvents,
            FileProblem::NotCalendar
            | FileProblem::Broken
            | FileProblem::NoEvents
            | FileProblem::TooComplex => Self::NotCalendar,
        }
    }
}

/// What a calendar list says of a subscribed calendar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubscriptionInfo {
    /// The host of its address (the rest of the address, which may hold a
    /// private key, is never sent back to a window).
    pub host: String,
    /// How often it is refreshed.
    pub refresh: Refresh,
    /// When its events were last fetched (Unix seconds); `None` before the
    /// first time.
    pub fetched_at: Option<i64>,
    /// Since when refreshing it fails (`None`: the last refresh worked).
    pub failing_since: Option<i64>,
    /// Why the last refresh failed.
    pub problem: Option<FeedProblem>,
    /// Events of its address left out (too large for one event).
    pub left_out: u32,
}

/// A subscription removed, kept under Recently Deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemovedSubscription {
    /// The calendar's id (Put Back uses it).
    pub id: DavCollectionId,
    /// Its account.
    pub account: AccountId,
    /// Its name.
    pub name: String,
    /// The host of its address.
    pub host: String,
    /// Events kept with it.
    pub events: u32,
    /// When it was removed (Unix seconds).
    pub removed_at: i64,
}

/// How subscribing ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscribeOutcome {
    /// Subscribed: the new calendar, with its events stored.
    Subscribed(super::Calendar),
    /// Not subscribed: nothing is kept.
    Refused(FeedProblem),
}

/// How a refresh asked for ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshOutcome {
    /// The calendar as it is now.
    pub calendar: super::Calendar,
    /// Why it failed (the events fetched before stay); `None`: refreshed.
    pub problem: Option<FeedProblem>,
}

/// What a background pass of refreshes did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubscriptionsRefreshed {
    /// Refreshed (or found unchanged).
    pub refreshed: u32,
    /// Failed (their events stay).
    pub failed: u32,
}

/// One event of a file read for an import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportEvent {
    /// Its identity in the file (what Import names).
    pub uid: String,
    /// Its title (one plain line).
    pub summary: String,
    /// Its place (one plain line).
    pub location: String,
    /// When it starts (Unix seconds; all-day: UTC midnight).
    pub start: i64,
    /// When it ends (Unix seconds; `start` when it has no length).
    pub end: i64,
    /// An all-day event.
    pub all_day: bool,
    /// Its first day (`YYYY-MM-DD`), all-day events only.
    pub start_date: Option<String>,
    /// It repeats.
    pub repeats: bool,
    /// The people named in it (organizer and attendees), left out when it
    /// is imported.
    pub people: u32,
    /// What Import does with it.
    pub state: ImportState,
}

/// What an import does with one event of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportState {
    /// Not in the calendar chosen: added.
    New,
    /// An event with the same identity is in the calendar chosen: skipped.
    AlreadyThere,
    /// It cannot be read as an event WeMailIt can write: skipped.
    Unreadable,
}

impl ImportState {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::AlreadyThere => "already_there",
            Self::Unreadable => "unreadable",
        }
    }
}

/// A file read for an import, as previewed for one calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreview {
    /// Names the file read (kept for [`IMPORT_KEEP_SECS`], for this person
    /// only).
    pub token: String,
    /// The file's name, as the window gave it (one plain line).
    pub file_name: String,
    /// The calendar the events would go to.
    pub calendar: DavCollectionId,
    /// Every event identity of the file, in the file's order.
    pub events: Vec<ImportEvent>,
    /// Identities left out: too large for one event.
    pub left_out: u32,
}

/// What one import request did with each event it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportResult {
    /// Added to the calendar.
    Added,
    /// Already in the calendar (found there now, or already at the address
    /// this event is written to on the calendar server): skipped.
    AlreadyThere,
    /// Cannot be written as an event: skipped.
    Unreadable,
    /// The calendar server did not take it (the reason is the request's
    /// problem); it can be tried again.
    Failed,
    /// Not tried: the request stopped at the first event the calendar
    /// server failed (the reason is the request's problem); it can be
    /// tried again.
    NotTried,
}

/// What one import request did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportAdded {
    /// Each event asked for, with what happened, in the order asked.
    pub results: Vec<(String, ImportResult)>,
    /// The error the calendar server gave, worded for the person, when one
    /// failed (the request stops there: the rest are not tried).
    pub problem: Option<String>,
}

/// Checks and normalises the calendar address the person typed: `webcal://`
/// and `webcals://` become `https://`; it must then be `https`, on port 443,
/// without a user name or password, with a plain host name or a public
/// address, at most [`MAX_ADDRESS_BYTES`]. A host name is checked again by
/// the fetcher once it is looked up.
///
/// # Errors
///
/// The [`FeedProblem`] that refuses it.
pub fn normalize_address(text: &str) -> Result<url::Url, FeedProblem> {
    normalize_address_with(
        text,
        |port| port == FEED_PORT,
        |ip, _| crate::calendar_feed::public_address(ip),
    )
}

/// [`normalize_address`] with the fetcher's own port and address rules (the
/// same in every release build; a test's fetcher also allows its loopback
/// listener).
pub(crate) fn normalize_address_with(
    text: &str,
    port_ok: impl Fn(u16) -> bool,
    literal_ok: impl Fn(std::net::IpAddr, u16) -> bool,
) -> Result<url::Url, FeedProblem> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_ADDRESS_BYTES || text.chars().any(char::is_control) {
        return Err(FeedProblem::NotAllowed);
    }
    let lower = text.to_ascii_lowercase();
    let text = if let Some(rest) = lower
        .strip_prefix("webcal://")
        .map(|_| &text["webcal://".len()..])
    {
        format!("https://{rest}")
    } else if let Some(rest) = lower
        .strip_prefix("webcals://")
        .map(|_| &text["webcals://".len()..])
    {
        format!("https://{rest}")
    } else {
        text.to_owned()
    };
    let url = url::Url::parse(&text).map_err(|_| FeedProblem::NotAllowed)?;
    if url.scheme() != "https" {
        return Err(FeedProblem::NotHttps);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(FeedProblem::NotAllowed);
    }
    if !crate::html::is_plain_link_host(&url) {
        return Err(FeedProblem::NotAllowed);
    }
    if !url.port_or_known_default().is_some_and(&port_ok) {
        return Err(FeedProblem::NotAllowed);
    }
    let literal = match url.host() {
        Some(url::Host::Ipv4(a)) => Some(std::net::IpAddr::V4(a)),
        Some(url::Host::Ipv6(a)) => Some(std::net::IpAddr::V6(a)),
        _ => None,
    };
    if let Some(ip) = literal {
        if !literal_ok(ip, url.port_or_known_default().unwrap_or(0)) {
            return Err(FeedProblem::PrivateAddress);
        }
    }
    if url.as_str().len() > MAX_ADDRESS_BYTES {
        return Err(FeedProblem::NotAllowed);
    }
    let mut url = url;
    // A fragment is never sent; it is not kept either.
    url.set_fragment(None);
    Ok(url)
}

/// The host of a calendar address (lower case, without a trailing dot), as
/// it is shown.
pub fn address_host(url: &url::Url) -> String {
    match url.host() {
        Some(url::Host::Domain(d)) => d.trim_end_matches('.').to_ascii_lowercase(),
        Some(url::Host::Ipv4(a)) => a.to_string(),
        Some(url::Host::Ipv6(a)) => format!("[{a}]"),
        None => String::new(),
    }
}

/// The name a subscribed calendar is given: the person's, else the
/// calendar's own (`X-WR-CALNAME`), else the host; one plain line of at
/// most [`MAX_NAME_CHARS`].
pub fn subscription_name(asked: Option<&str>, own: Option<&str>, host: &str) -> String {
    let pick = [asked, own]
        .into_iter()
        .flatten()
        .map(|n| crate::contacts::vcard::clean_line(n, MAX_NAME_CHARS))
        .find(|n| !n.trim().is_empty());
    pick.map_or_else(
        || crate::contacts::vcard::clean_line(host, MAX_NAME_CHARS),
        |n| n.trim().to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_addresses_on_port_443_are_taken() {
        let ok = normalize_address("  https://holidays.example.org/uk.ics#top ").unwrap();
        assert_eq!(ok.as_str(), "https://holidays.example.org/uk.ics");
        assert_eq!(
            normalize_address("webcal://Holidays.Example.org/uk.ics")
                .unwrap()
                .as_str(),
            "https://holidays.example.org/uk.ics"
        );
        assert_eq!(
            normalize_address("WEBCALS://cal.example.org/a?b=c")
                .unwrap()
                .as_str(),
            "https://cal.example.org/a?b=c"
        );
        assert_eq!(
            normalize_address("https://cal.example.org:443/x")
                .unwrap()
                .port(),
            None
        );
        let refused = [
            ("http://holidays.example.org/uk.ics", FeedProblem::NotHttps),
            ("ftp://example.org/a.ics", FeedProblem::NotHttps),
            ("file:///etc/passwd", FeedProblem::NotHttps),
            (
                "https://cal.example.org:8443/a.ics",
                FeedProblem::NotAllowed,
            ),
            (
                "https://user:pw@cal.example.org/a.ics",
                FeedProblem::NotAllowed,
            ),
            (
                "https://user@cal.example.org/a.ics",
                FeedProblem::NotAllowed,
            ),
            ("https://cal_ex.example.org/a.ics", FeedProblem::NotAllowed),
            ("not an address", FeedProblem::NotAllowed),
            ("", FeedProblem::NotAllowed),
            ("https://192.168.1.20/cal.ics", FeedProblem::PrivateAddress),
            ("https://10.0.0.1/cal.ics", FeedProblem::PrivateAddress),
            ("https://127.0.0.1/cal.ics", FeedProblem::PrivateAddress),
            ("https://[::1]/cal.ics", FeedProblem::PrivateAddress),
            (
                "https://169.254.169.254/latest",
                FeedProblem::PrivateAddress,
            ),
            ("https://[fe80::1]/cal.ics", FeedProblem::PrivateAddress),
            (
                "https://[::ffff:10.0.0.1]/cal.ics",
                FeedProblem::PrivateAddress,
            ),
            ("https://100.64.0.1/cal.ics", FeedProblem::PrivateAddress),
            ("https://0.0.0.0/cal.ics", FeedProblem::PrivateAddress),
            ("webcal://192.168.1.20/cal.ics", FeedProblem::PrivateAddress),
        ];
        for (address, problem) in refused {
            assert_eq!(normalize_address(address), Err(problem), "{address}");
        }
        let long = format!("https://example.org/{}", "a".repeat(MAX_ADDRESS_BYTES));
        assert_eq!(normalize_address(&long), Err(FeedProblem::NotAllowed));
    }

    #[test]
    fn a_subscription_is_named_by_the_person_then_the_calendar_then_the_host() {
        assert_eq!(
            subscription_name(Some(" UK Holidays "), Some("Feiertage"), "h.example"),
            "UK Holidays"
        );
        assert_eq!(
            subscription_name(Some("  "), Some("Feiertage"), "h"),
            "Feiertage"
        );
        assert_eq!(subscription_name(None, None, "h.example"), "h.example");
        assert_eq!(
            subscription_name(Some(&"x".repeat(200)), None, "h")
                .chars()
                .count(),
            MAX_NAME_CHARS
        );
    }

    #[test]
    fn refresh_choices_never_go_below_six_hours() {
        for r in [Refresh::SixHours, Refresh::Daily, Refresh::Weekly] {
            assert_eq!(Refresh::parse(r.as_str()), Some(r));
            assert_eq!(Refresh::from_seconds(r.seconds()), r);
            assert!(r.seconds() >= 6 * 3_600);
        }
        assert_eq!(Refresh::parse("hourly"), None);
        assert_eq!(Refresh::from_seconds(60), Refresh::Daily);
    }
}
