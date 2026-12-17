//! Calendars, round one ("look at your calendars",
//! `design/mockups/calendar.html`): read-only calendars found and synced
//! through the DAV base ([`crate::dav`]), their events read from
//! iCalendar (RFC 5545) once, when stored, into an index of events by
//! calendar and time span, and occurrences of a time range answered from
//! that index. Nothing here writes to a calendar.
//!
//! - **Owner-scoped.** Every query joins the account on the owner and keeps
//!   to the accounts the handle sees, each on its current mail host;
//!   another owner's calendar or event is "not found", exactly like a
//!   missing one.
//! - **Asked once.** No calendar is looked for until the person asks once
//!   (Find Calendars: any calendar sync they start), remembered per owner
//!   (store migration 10). After that, background sync finds and syncs the
//!   calendars of every account (new ones too), after the account's mail
//!   and contacts, in the same slot.
//! - **The index** (store migration 10, `calendar_events`) is written in the
//!   same transaction as each item: one row per event of the item (the
//!   series and each changed occurrence) with its span in UTC (`span_start`,
//!   `span_end`; floating and all-day ones widened by 15 hours either side;
//!   a series without an end reaches the end of time), what a range needs
//!   (`data`) and what the details need (`details`), all read from the
//!   item once. Ranges and details never read a stored item. The index's
//!   bytes count toward the DAV storage caps.
//! - **Reading** ([`ical`], [`tz`], [`time`], [`rrule`], [`event`]): `VEVENT`
//!   with `VTIMEZONE` as needed; `VALARM`, `VTODO` and `VJOURNAL` are
//!   ignored. All text is cleaned of control and hidden characters and
//!   capped; HTML in a description stays text. Bounded on hostile input.
//! - **Expansion** for a range: at most [`MAX_OCCURRENCES_PER_EVENT`] of
//!   one event and [`MAX_OCCURRENCES`] in all, from at most
//!   [`MAX_RANGE_EVENTS`] index rows and [`MAX_RANGE_BYTES`] of them
//!   (shared fairly between the calendars), for a range of at most
//!   [`MAX_RANGE_SECONDS`], within one work budget per query
//!   ([`rrule::RANGE_WORK`]); [`RANGES_PER_OWNER`] queries of one owner and
//!   [`RANGES_ENGINE_WIDE`] in all run at once. Each item's rules are
//!   settled once, when it is stored, within [`rrule::ITEM_WORK`].
//! - **Safety.** Items are read before the store's writer is taken, and a
//!   panic while reading one makes only that item unreadable.
//! - **Hidden calendars** are listed but never downloaded; hiding one drops
//!   what was stored of it.
//! - **Search** ([`search`]) reads the same index, matched in Rust, for the
//!   shown calendars from two years back to two years ahead.

pub mod edit;
pub(crate) mod event;
pub mod export;
pub mod file;
pub mod freebusy;
pub(crate) mod ical;
pub mod itip;
pub mod meeting;
pub(crate) mod rrule;
pub mod search;
pub(crate) mod sender;
pub mod subscribe;
pub(crate) mod time;
pub mod transfer;
pub(crate) mod tz;
pub mod write;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod transfer_tests;

use serde::Serialize;

use crate::dav::{DavStorageLimit, DavTried, DavUnavailable};
use crate::error::MailError;
use crate::model::{AccountId, CalendarEventId, DavCollectionId};

/// Longest range of one events query: 62 days.
pub const MAX_RANGE_SECONDS: i64 = 62 * 86_400;
/// Most occurrences in one events answer (then `truncated`).
pub const MAX_OCCURRENCES: usize = 3_000;
/// Most occurrences of one event in one events answer.
pub const MAX_OCCURRENCES_PER_EVENT: usize = 400;
/// Most index rows one events query reads (then `truncated`).
pub const MAX_RANGE_EVENTS: usize = 20_000;
/// Most events (the series and its changed occurrences) of one item
/// indexed; the rest are left out.
pub const MAX_EVENTS_PER_ITEM: usize = 500;
/// Most characters of a summary or a location.
pub const MAX_SUMMARY_CHARS: usize = 1_000;
/// Most characters of a description.
pub const MAX_DESCRIPTION_CHARS: usize = 16_000;
/// Most attendees of one event kept for the details (the rest counted).
pub const MAX_ATTENDEES: usize = 100;
/// Most `EXDATE` and most `RDATE` values of one event.
pub const MAX_DATES: usize = 1_000;
/// Most characters of a time-zone name asked for.
pub const MAX_ZONE_CHARS: usize = 64;
/// Most bytes of index rows one events query loads (then `truncated`).
pub const MAX_RANGE_BYTES: usize = 16 * 1024 * 1024;
/// Events queries of one owner that run at once (more wait, then busy).
pub const RANGES_PER_OWNER: usize = 2;
/// Events queries that run at once in the whole engine.
pub const RANGES_ENGINE_WIDE: usize = 8;
/// How long an events query waits for its turn before it is busy.
pub const RANGE_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The six calendar colours of the theme (`--cal-1` … `--cal-6`): cyan,
/// green, blue, amber, pink, violet, as reference RGB values.
const PALETTE: [(u8, u8, u8); 6] = [
    (0x00, 0x78, 0x8c),
    (0x19, 0x65, 0x34),
    (0x30, 0x5d, 0x92),
    (0x79, 0x50, 0x00),
    (0xb0, 0x00, 0x89),
    (0x5b, 0x3d, 0x99),
];

/// Whether `name` is an IANA time zone WeMailIt knows (at most
/// [`MAX_ZONE_CHARS`] characters), as an events query's `timeZone` must be.
pub fn known_zone(name: &str) -> bool {
    name.chars().count() <= MAX_ZONE_CHARS
        && tz::plausible_zone_name(name)
        && jiff::tz::TimeZone::get(name).is_ok()
}

/// The theme colour (1 to 6) shown for a calendar: the nearest by hue to
/// the server's colour (`#rrggbb`), else the one `position` picks (the
/// store passes the calendar's id, so it never shifts).
pub fn color_index(server: Option<&str>, position: usize) -> u8 {
    let by_position = u8::try_from(position % 6).unwrap_or(0) + 1;
    let Some(rgb) = server.and_then(parse_rgb) else {
        return by_position;
    };
    let (h, s, _) = hsl(rgb);
    if s < 0.12 {
        // Grey: no hue to match.
        return by_position;
    }
    let mut best = (f64::MAX, by_position);
    for (i, c) in PALETTE.iter().enumerate() {
        let (ch, _, _) = hsl(*c);
        let d = (h - ch).abs();
        let d = d.min(360.0 - d);
        if d < best.0 {
            best = (d, u8::try_from(i).unwrap_or(0) + 1);
        }
    }
    best.1
}

/// The server's colour as `#rrggbb` (lower case), when it is one; anything
/// else is dropped, so only a checked value ever reaches a client.
pub(crate) fn normal_color(text: &str) -> Option<String> {
    parse_rgb(text).map(|(r, g, b)| format!("#{r:02x}{g:02x}{b:02x}"))
}

/// `#rrggbb`, or `#rrggbbaa` as Apple and `SOGo` send it (the alpha left
/// out).
fn parse_rgb(text: &str) -> Option<(u8, u8, u8)> {
    let hex = text.trim().strip_prefix('#')?;
    if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((
        u8::from_str_radix(&hex[0..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..6], 16).ok()?,
    ))
}

#[allow(clippy::many_single_char_names)] // the usual colour formula names
fn hsl((r, g, b): (u8, u8, u8)) -> (f64, f64, f64) {
    let (r, g, b) = (
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = f64::midpoint(max, min);
    let d = max - min;
    if d <= f64::EPSILON {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if (max - r).abs() <= f64::EPSILON {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if (max - g).abs() <= f64::EPSILON {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s, l)
}

/// A calendar of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Calendar {
    /// Its id (a DAV collection).
    pub id: DavCollectionId,
    /// The account it belongs to.
    pub account: AccountId,
    /// Its name on the server (cleaned), or the last part of its address.
    pub name: String,
    /// The theme colour shown (1 to 6), nearest to the server's.
    pub color_index: u8,
    /// The server's colour (`#rrggbb`), when it gives one.
    pub server_color: Option<String>,
    /// The server does not let this account change it (shared read-only).
    pub read_only: bool,
    /// Shown in WeMailIt (never sent to the server).
    pub shown: bool,
    /// Events stored (each series counts once).
    pub events: u32,
    /// When it was last brought up to date completely (Unix seconds).
    pub last_synced_at: Option<i64>,
    /// A calendar subscribed by address (WeMailIt's own, read only, never
    /// on the mail server); `None` for the mail server's calendars.
    pub subscription: Option<subscribe::SubscriptionInfo>,
}

/// The calendars of one account, with its calendar sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountCalendars {
    /// The account.
    pub account: AccountId,
    /// Its calendars (event calendars only), in the order found.
    pub calendars: Vec<Calendar>,
    /// The calendar sync of the account.
    pub sync: CalendarSync,
}

/// Every calendar the handle sees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CalendarList {
    /// The person has asked for calendars once (Find Calendars); until
    /// then nothing is looked for by itself.
    pub found: bool,
    /// One entry per account the handle sees.
    pub accounts: Vec<AccountCalendars>,
}

/// How a calendar sync of an account ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CalendarOutcome {
    /// The calendars were found and synced.
    Synced {
        /// How many calendars.
        calendars: u32,
        /// Whether every calendar is completely up to date.
        complete: bool,
    },
    /// No calendar service was found on the account's mail host.
    NoneFound {
        /// The addresses tried and why each did not do.
        tried: Vec<DavTried>,
    },
    /// The service refused the saved mail password.
    SignInRefused,
    /// The service could not be used.
    Unavailable {
        /// Why.
        reason: DavUnavailable,
    },
    /// A storage limit was reached; what was stored is kept.
    TooLargeToKeep {
        /// Which limit.
        limit: DavStorageLimit,
    },
    /// Another error (no saved password, busy, the store).
    Failed {
        /// The client-safe error.
        error: MailError,
    },
}

/// Where a calendar sync stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CalendarSyncState {
    /// None since the engine started.
    Idle,
    /// Running.
    Running {
        /// When it started (Unix seconds).
        started_at: i64,
        /// Finding the calendars (`true`), or downloading them.
        finding: bool,
        /// Calendars done so far.
        calendars_done: u32,
        /// Calendars found (0 while finding).
        calendars_total: u32,
    },
    /// Ended.
    Finished {
        /// When it ended (Unix seconds).
        at: i64,
        /// How: when some calendars failed, the worst of their problems
        /// (the others were synced).
        outcome: CalendarOutcome,
        /// The calendars that could not be synced.
        failed: Vec<DavCollectionId>,
    },
}

/// The calendar sync of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CalendarSync {
    /// Where it stands.
    pub state: CalendarSyncState,
    /// Events of the account stored now.
    pub events: u32,
    /// When the account's calendars were last brought up to date (Unix
    /// seconds, the latest of its calendars on its current mail host).
    pub last_synced_at: Option<i64>,
    /// The running sync was started by background sync.
    pub background: bool,
}

impl CalendarSync {
    /// Whether a calendar sync of the account runs now.
    pub fn running(&self) -> bool {
        matches!(self.state, CalendarSyncState::Running { .. })
    }
}

/// What a background calendar sync of an account did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarBackground {
    /// It ran, and ended so.
    Ran(CalendarOutcome),
    /// Not due yet ([`crate::contacts::CONTACTS_BACKGROUND_INTERVAL`] after
    /// a sync, [`crate::contacts::CONTACTS_BACKGROUND_RETRY`] after
    /// anything else: the same waits as contacts).
    NotDue,
    /// Another calendar or contacts sync of the account or the owner runs.
    Busy,
    /// The person has not asked for calendars yet: nothing is looked for.
    NotAsked,
}

/// Whether an event is confirmed, tentative or cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EventStatus {
    /// Confirmed, or no status given.
    #[default]
    Confirmed,
    /// Tentative.
    Tentative,
    /// Cancelled (shown struck through).
    Cancelled,
}

/// One occurrence of an event in a range.
#[allow(clippy::struct_excessive_bools)] // one flag per look
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Occurrence {
    /// Unique within the answer and stable: `<event id>@<original start>`.
    pub key: String,
    /// The event (series or changed occurrence) it comes from.
    pub event: CalendarEventId,
    /// Its calendar.
    pub calendar: DavCollectionId,
    /// Its account.
    pub account: AccountId,
    /// Title (cleaned text).
    pub summary: String,
    /// Location (cleaned text).
    pub location: String,
    /// Start (Unix seconds).
    pub start: i64,
    /// End (Unix seconds, never before the start).
    pub end: i64,
    /// An all-day event: place it by `start_date` and `end_date`.
    pub all_day: bool,
    /// All-day: the first day (`YYYY-MM-DD`).
    pub start_date: Option<String>,
    /// All-day: the day after the last (`YYYY-MM-DD`).
    pub end_date: Option<String>,
    /// The event's own IANA zone, when it was made in one.
    pub time_zone: Option<String>,
    /// Confirmed, tentative or cancelled.
    pub status: EventStatus,
    /// Shown as free (`TRANSP:TRANSPARENT`).
    pub free: bool,
    /// Part of a series.
    pub repeats: bool,
    /// A changed occurrence of a series.
    pub changed: bool,
    /// A series WeMailIt cannot expand: only its first occurrence is shown.
    pub rule_unsupported: bool,
    /// Its calendar is read-only.
    pub read_only: bool,
    /// Someone else's meeting: the account's answer (`Declined` only in a
    /// range asked with `show_declined`).
    pub my_answer: Option<PartStat>,
    /// Someone else's meeting the account declined (shown only when asked
    /// for: [`EventQuery::show_declined`]).
    pub declined: bool,
}

/// The occurrences of a range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventRange {
    /// In order of start.
    pub occurrences: Vec<Occurrence>,
    /// Some were left out ([`MAX_OCCURRENCES`], [`MAX_RANGE_EVENTS`] or
    /// [`MAX_OCCURRENCES_PER_EVENT`]).
    pub truncated: bool,
}

/// An events query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventQuery {
    /// Start of the range (Unix seconds).
    pub from: i64,
    /// End of the range (Unix seconds, after `from`, at most
    /// [`MAX_RANGE_SECONDS`] later).
    pub to: i64,
    /// The viewer's IANA zone: floating and all-day events are placed in it.
    pub time_zone: String,
    /// Also the meetings the account declined (left out by default; they
    /// come with `declined`). Reminders never include them.
    pub show_declined: bool,
}

/// An attendee's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartStat {
    /// Accepted.
    Accepted,
    /// Declined.
    Declined,
    /// Tentative.
    Tentative,
    /// Not answered yet.
    NeedsAction,
    /// Delegated.
    Delegated,
}

/// An attendee's role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Chair.
    Chair,
    /// Required.
    Required,
    /// Optional.
    Optional,
    /// For information only.
    NonParticipant,
}

/// The organizer or an attendee (display only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Person {
    /// The name given (`CN`, cleaned).
    pub name: Option<String>,
    /// The address (`mailto:` removed), when it is a plain address.
    pub address: Option<String>,
    /// The address is the account's own.
    pub you: bool,
    /// The answer, for an attendee.
    pub status: Option<PartStat>,
    /// The role, for an attendee.
    pub role: Option<Role>,
}

/// How often a series repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Frequency {
    /// Every day (or every N days).
    Daily,
    /// Every week.
    Weekly,
    /// Every month.
    Monthly,
    /// Every year.
    Yearly,
}

/// A series' rule, for showing it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleSummary {
    /// How often.
    pub frequency: Frequency,
    /// Every this many.
    pub interval: u32,
    /// Ends after this many occurrences.
    pub count: Option<u32>,
    /// Ends at this time (Unix seconds).
    pub until: Option<i64>,
    /// Ends on this day (`YYYY-MM-DD`), for all-day series.
    pub until_date: Option<String>,
    /// `BYDAY` (`MO`, `2WE`, `-1FR`).
    pub by_day: Vec<String>,
    /// `BYMONTHDAY`.
    pub by_month_day: Vec<i8>,
    /// `BYMONTH`.
    pub by_month: Vec<u8>,
    /// `BYSETPOS`.
    pub by_set_pos: Vec<i16>,
}

/// One event with what the details pane shows.
#[allow(clippy::struct_excessive_bools)] // one flag per fact
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventDetails {
    /// Its id.
    pub id: CalendarEventId,
    /// Its calendar.
    pub calendar: DavCollectionId,
    /// Its account.
    pub account: AccountId,
    /// The calendar's name.
    pub calendar_name: String,
    /// The calendar is read-only.
    pub read_only: bool,
    /// Title.
    pub summary: String,
    /// Location.
    pub location: String,
    /// Description as plain text (never HTML), cleaned.
    pub description: String,
    /// Confirmed, tentative or cancelled.
    pub status: EventStatus,
    /// Shown as free.
    pub free: bool,
    /// Start (the series' first occurrence, or this changed one's).
    pub start: i64,
    /// End.
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All-day: the first day.
    pub start_date: Option<String>,
    /// All-day: the day after the last.
    pub end_date: Option<String>,
    /// The event's own IANA zone, when it was made in one.
    pub time_zone: Option<String>,
    /// A floating event: its start as written (`YYYY-MM-DDTHH:MM:SS`, no
    /// zone).
    pub start_local: Option<String>,
    /// The organizer.
    pub organizer: Option<Person>,
    /// Attendees (at most [`MAX_ATTENDEES`]).
    pub attendees: Vec<Person>,
    /// Attendees left out.
    pub attendees_more: u32,
    /// The series' rule (for a changed occurrence, its series').
    pub rule: Option<RuleSummary>,
    /// A series WeMailIt cannot expand.
    pub rule_unsupported: bool,
    /// Occurrences removed from the series (`EXDATE`).
    pub exceptions: u32,
    /// A changed occurrence of a series.
    pub changed: bool,
    /// A changed occurrence: when it was to start.
    pub original_start: Option<i64>,
    /// A changed occurrence of a floating series (`YYYY-MM-DDTHH:MM:SS`)
    /// or of an all-day one (`YYYY-MM-DD`): when it was to start, as
    /// written.
    pub original_start_local: Option<String>,
    /// What the event is to the account.
    pub role: MeetingRole,
    /// Someone else's meeting: the account's answer.
    pub my_answer: Option<PartStat>,
    /// Someone else's meeting the account declined.
    pub declined: bool,
    /// Someone else's meeting: who sends the account's answer.
    pub replies_by: Option<RepliesBy>,
    /// The version to answer or change against.
    pub revision: Option<String>,
}

/// What an event is to the account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingRole {
    /// No one invited.
    None,
    /// The account's meeting.
    Organizer,
    /// Someone else's meeting the account is invited to.
    Attendee,
}

/// Who sends an answer to the organizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepliesBy {
    /// The calendar server (RFC 6638 implicit scheduling).
    Server,
    /// WeMailIt, as a mail (iMIP, RFC 6047).
    Wemailit,
}
