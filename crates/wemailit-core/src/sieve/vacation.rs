//! The vacation reply (out-of-office) in WeMailIt's own script
//! (`design/mockups/vacation-reply.html`): the model, its checks, the Sieve
//! it is written as (RFC 5230 `vacation`, RFC 5260 `date`, RFC 5231
//! `relational`), and a best-effort reading of a vacation reply in a script
//! made elsewhere (SOGo), which is only ever shown.
//!
//! # In the script
//!
//! The reply is the first block of WeMailIt's section, before every rule, so
//! each new message is considered even when a rule moves it or stops:
//!
//! ```text
//! # wemailit:vacation {"enabled":true,"dates":{…},"subject":"Away",…}
//! if allof (currentdate :zone "+0100" :value "ge" "date" "2026-12-21",
//!     currentdate :zone "+0100" :value "le" "date" "2027-01-03",
//!     not exists "list-id",
//!     not exists "list-unsubscribe",
//!     …) {
//!   vacation :days 7 :subject "Away" :addresses ["ada@example.org"] text:
//! The message, dot-stuffed.
//! .
//!   ;
//! }
//! ```
//!
//! Switched off, the first test is `false`: the text stays in the script and
//! never runs. A script with a vacation block is format
//! [`VACATION_FORMAT`] (`# WeMailIt filters, format 2.`), so an older
//! WeMailIt shows it read-only as made by a newer version and never drops it.
//!
//! # Never answered
//!
//! Every test of the `allof` must hold, and each is written so that one
//! header alone is enough to stop the reply. `exists` with a list of headers
//! is true only when **all** of them are there (RFC 5228 5.5), so each
//! header that stops the reply on its own has its own `not exists`. `header`
//! and `address` with lists are true when **any** header matches **any**
//! key, so `not header …` with lists stops the reply on any one of them.
//! Text is compared with Sieve's default `i;ascii-casemap` (case ignored).
//!
//! - `not exists "list-id"`, `not exists "list-unsubscribe"`: mailing lists
//!   and newsletters.
//! - `not header :is "precedence" ["bulk", "list", "junk"]`.
//! - `anyof (not exists "auto-submitted", header :is "auto-submitted" "no")`:
//!   automatic messages (RFC 3834), other vacation replies among them.
//! - `not header :contains "x-auto-response-suppress" ["all", "oof",
//!   "autoreply"]`: Exchange's request not to answer automatically.
//! - `not header :is ["x-spam-flag", "x-spam"] "yes"` and `not header
//!   :matches "x-spam-status" "yes*"`: marked as spam (by Rspamd or
//!   `SpamAssassin`).
//! - `not header :contains "content-type" "multipart/report"`: delivery and
//!   read reports (bounces).
//! - `not address :localpart :is "from"` [`NEVER_ANSWERED_LOCAL_PARTS`]:
//!   `no-reply`, `mailer-daemon`, `postmaster` and the like.
//!
//! The envelope sender is not tested: that needs the `envelope` extension,
//! which a server may lack, and the vacation extension itself never answers
//! an empty (`<>`) envelope sender (RFC 5230, following RFC 3834), which is
//! what a bounce has (not checked on a real Mailcow yet). A server without `envelope` therefore loses nothing
//! WeMailIt would write.
//!
//! The first format 2 scripts tested the list headers together (`not exists
//! ["list-id", "list-unsubscribe"]`, which let a message with only one of
//! them through), had fewer tests and never folded long lines
//! (`Guards::Legacy`). Such a script still
//! reads as WeMailIt's, and the next save of the vacation reply or of the
//! filters writes it in the current form; it is never written again.
//!
//! # Long lines
//!
//! A message line longer than [`MAX_LINE_BYTES`] (the most a line of mail
//! may have, RFC 5322 2.1.1) is folded when it is written: broken after its
//! last space within the limit (or, without one, at the last character
//! that fits). The message as stored in the comment line is never changed;
//! the fold is the same every time, so the script still reads back exactly.
//!
//! # Why no user text can inject Sieve
//!
//! - The subject and the addresses are Sieve quoted strings
//!   ([`super::writer::quoted`]: `"` and `\` escaped) and may hold no
//!   control character at all, so each stays on its line.
//! - The message is a multi-line `text:` string: every line that starts
//!   with `.` gets a second `.` (dot-stuffing, RFC 5228 2.4.2), so no line of
//!   it can end the string; it may hold line breaks (LF) but no other control
//!   character (no CR, NUL, tab).
//! - The script never requires `variables` or `encoded-character`, so `${…}`
//!   is plain text.
//! - Dates, offsets and the time zone are checked to their exact shapes
//!   before they are written; the comment line is JSON, which escapes every
//!   control character.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use super::writer::quoted;

/// Longest subject, in characters (Unicode scalar values).
pub const MAX_SUBJECT_CHARS: usize = 150;
/// Longest message, in characters (Unicode scalar values).
pub const MAX_MESSAGE_CHARS: usize = 4000;
/// Fewest days between two replies to the same sender (`:days`).
pub const MIN_DAYS: u32 = 1;
/// Most days between two replies to the same sender (`:days`).
pub const MAX_DAYS: u32 = 30;
/// Days between two replies to the same sender when nothing was chosen
/// (RFC 5230 suggests 7).
pub const DEFAULT_DAYS: u32 = 7;
/// Most addresses the reply answers for.
pub const MAX_ADDRESSES: usize = 20;
/// Longest address, in bytes.
pub const MAX_ADDRESS_BYTES: usize = 254;
/// Start of the vacation's comment line; the vacation as JSON follows.
pub const VACATION_PREFIX: &str = "# wemailit:vacation ";
/// The script format of a script with a vacation block.
pub const VACATION_FORMAT: u32 = 2;
/// Senders' local parts never answered (besides what the server skips).
pub const NEVER_ANSWERED_LOCAL_PARTS: [&str; 6] = [
    "no-reply",
    "noreply",
    "do-not-reply",
    "donotreply",
    "mailer-daemon",
    "postmaster",
];
/// The local parts the first format 2 scripts named (`Guards::Legacy`).
const LEGACY_LOCAL_PARTS: [&str; 5] = [
    "no-reply",
    "noreply",
    "do-not-reply",
    "donotreply",
    "mailer-daemon",
];
/// Headers whose value `yes` (any case) marks a message as spam: Rspamd's
/// `X-Spam-Flag` and `X-Spam` (Mailcow's name not checked on a real
/// server; writing both does no harm).
pub const SPAM_HEADERS: [&str; 2] = ["x-spam-flag", "x-spam"];
/// Values of `X-Auto-Response-Suppress` (Exchange) that ask for no automatic
/// reply (matched as parts of the header, any case).
pub const SUPPRESS_VALUES: [&str; 3] = ["all", "oof", "autoreply"];
/// The longest line of the reply's message, in bytes (RFC 5322 2.1.1,
/// without the line break): a longer one is folded when written.
pub const MAX_LINE_BYTES: usize = 998;
/// The most characters of a subject read from a script made elsewhere.
pub const MAX_SHOWN_SUBJECT_CHARS: usize = 1000;
/// The most addresses read from a script made elsewhere.
pub const MAX_SHOWN_ADDRESSES: usize = 50;

/// Which never-answer tests a vacation block has (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Guards {
    /// The tests WeMailIt writes.
    Current,
    /// The tests of the first format 2 scripts: still read as WeMailIt's,
    /// never written.
    Legacy,
}

/// The vacation reply as it is kept in WeMailIt's script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vacation {
    /// Off keeps everything in the script, never sent (`allof (false, …)`).
    pub enabled: bool,
    /// Only between these days; `None`: from saving until it is turned off.
    pub dates: Option<VacationDates>,
    /// The subject of every reply. Never the incoming subject.
    pub subject: String,
    /// The plain-text message, lines separated by LF.
    pub message: String,
    /// One reply to the same sender every this many days.
    pub days: u32,
    /// The addresses it answers for (`:addresses`), the account's main
    /// address first.
    pub addresses: Vec<String>,
}

/// Whole days in the person's time zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VacationDates {
    /// The first day, `YYYY-MM-DD`.
    pub first: String,
    /// The last day, `YYYY-MM-DD` (replies stop at its end).
    pub last: String,
    /// The IANA time zone the days are in (`Europe/Berlin`).
    pub zone: String,
    /// The offset for the start of the first day (`+0100`; see
    /// [`day_offsets`]).
    pub first_offset: String,
    /// The offset for the end of the last day (`+0100`; see
    /// [`day_offsets`]).
    pub last_offset: String,
}

/// Which part of a vacation a [`VacationIssue`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VacationField {
    /// The subject.
    Subject,
    /// The message.
    Message,
    /// Once every N days.
    Days,
    /// The first day.
    FirstDay,
    /// The last day.
    LastDay,
    /// The time zone of the days.
    TimeZone,
    /// The addresses answered for.
    Addresses,
}

/// What is wrong with a part of a vacation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum VacationProblem {
    /// No subject while it is on.
    #[error("Write a subject for the reply.")]
    EmptySubject,
    /// No message while it is on.
    #[error("Write the message people get. An empty reply is never sent.")]
    EmptyMessage,
    /// Longer than allowed.
    #[error("This is too long.")]
    TooLong,
    /// A control character (in the message: anything but a line break).
    #[error("Tabs and other control characters are not allowed here.")]
    ControlCharacter,
    /// Not a whole number from [`MIN_DAYS`] to [`MAX_DAYS`].
    #[error("Choose a whole number of days from {} to {}.", MIN_DAYS, MAX_DAYS)]
    BadDays,
    /// One day given without the other.
    #[error("Choose both days, or none.")]
    NoDay,
    /// Not a `YYYY-MM-DD` day of the calendar.
    #[error("This is not a day WeMailIt can use.")]
    BadDate,
    /// The last day is before the first.
    #[error("The last day is before the first day.")]
    LastBeforeFirst,
    /// Not an IANA time zone WeMailIt knows.
    #[error("Choose a time zone WeMailIt knows, such as Europe/Berlin.")]
    UnknownZone,
    /// Not one of the account's own addresses.
    #[error("WeMailIt only answers for this account's own addresses.")]
    UnknownAddress,
    /// More than [`MAX_ADDRESSES`].
    #[error("Answer for at most {} addresses.", MAX_ADDRESSES)]
    TooManyAddresses,
}

/// One problem of a vacation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct VacationIssue {
    /// Which part.
    pub field: VacationField,
    /// What is wrong.
    pub problem: VacationProblem,
}

impl VacationIssue {
    fn new(field: VacationField, problem: VacationProblem) -> Self {
        Self { field, problem }
    }

    /// WeMailIt's words for it (never a submitted value).
    pub fn message(&self) -> String {
        match (self.field, self.problem) {
            (VacationField::Subject, VacationProblem::TooLong) => {
                format!("Keep the subject to {MAX_SUBJECT_CHARS} characters or fewer.")
            }
            (VacationField::Message, VacationProblem::TooLong) => {
                "Keep the message to 4,000 characters or fewer.".to_owned()
            }
            (VacationField::Subject, VacationProblem::ControlCharacter) => {
                "Line breaks, tabs and other control characters are not allowed in the subject."
                    .to_owned()
            }
            (VacationField::Message, VacationProblem::ControlCharacter) => {
                "Tabs and other control characters are not allowed in the message; line breaks are fine."
                    .to_owned()
            }
            (VacationField::FirstDay, VacationProblem::NoDay) => {
                "Choose the first day, or untick Only Between These Dates.".to_owned()
            }
            (VacationField::LastDay, VacationProblem::NoDay) => {
                "Choose the last day, or untick Only Between These Dates.".to_owned()
            }
            (_, problem) => problem.to_string(),
        }
    }
}

/// The vacation as a person saves it, before it is checked: the form's
/// fields (the save request's `vacation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VacationInput {
    /// Send A Vacation Reply.
    pub enabled: bool,
    /// The first day, `YYYY-MM-DD`, or none.
    pub first_day: Option<String>,
    /// The last day, `YYYY-MM-DD`, or none.
    pub last_day: Option<String>,
    /// The subject.
    pub subject: String,
    /// The message (CRLF or LF line breaks).
    pub message: String,
    /// Once every this many days.
    pub days: i64,
    /// The addresses ticked besides the account's main one.
    pub addresses: Vec<String>,
}

/// The day `text` names, when it is exactly `YYYY-MM-DD` and a day of the
/// calendar (years 1000 to 9999).
pub fn parse_day(text: &str) -> Option<jiff::civil::Date> {
    let b = text.as_bytes();
    let shape = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
        && b[0] != b'0';
    if !shape {
        return None;
    }
    let year: i16 = text[0..4].parse().ok()?;
    let month: i8 = text[5..7].parse().ok()?;
    let day: i8 = text[8..10].parse().ok()?;
    jiff::civil::Date::new(year, month, day).ok()
}

/// An offset as Sieve's `:zone` takes it: `+hhmm` or `-hhmm` (seconds
/// dropped).
fn offset_text(seconds: i64) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let minutes = seconds.unsigned_abs() / 60;
    format!("{sign}{:02}{:02}", minutes / 60, minutes % 60)
}

/// The UTC offsets that make Sieve's `currentdate :zone` tests start at the
/// first instant of `first` and stop at the first instant of the day after
/// `last` in `zone`, as `+hhmm`.
///
/// A `currentdate :zone X` date turns over at midnight of the fixed offset
/// X. So each edge gets the offset X for which the day's first instant in
/// `zone` is exactly midnight: `X = day 00:00 (as if UTC) − that instant`.
/// On an ordinary day that is the offset in force then; a reply that starts
/// in winter and ends in summer time starts and stops at local midnight. A
/// day whose midnight is skipped (America/Santiago on 2026-09-06: 00:00
/// -0400 becomes 01:00 -0300) starts at its first instant, 04:00 UTC, so its
/// offset is `-0400`, not the `-0300` in force then (which would start the
/// reply an hour early).
pub fn day_offsets(
    zone: &str,
    first: jiff::civil::Date,
    last: jiff::civil::Date,
) -> Option<(String, String)> {
    let tz = jiff::tz::TimeZone::get(zone).ok()?;
    let edge = |day: jiff::civil::Date| -> Option<String> {
        let start = day.to_zoned(tz.clone()).ok()?.timestamp().as_second();
        let midnight = day
            .to_zoned(jiff::tz::TimeZone::UTC)
            .ok()?
            .timestamp()
            .as_second();
        Some(offset_text(midnight - start))
    };
    Some((edge(first)?, edge(last.tomorrow().ok()?)?))
}

/// A time zone name as it may be stored: its shape only, never whether this
/// machine's time zone database knows it (a script saved by a WeMailIt with
/// a newer database must still read as WeMailIt's).
fn stored_zone_shape(zone: &str) -> bool {
    zone.chars().count() <= crate::calendar::MAX_ZONE_CHARS
        && crate::calendar::tz::plausible_zone_name(zone)
}

fn valid_offset(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 5
        && (b[0] == b'+' || b[0] == b'-')
        && b[1..].iter().all(u8::is_ascii_digit)
        && text[3..5].parse::<u8>().is_ok_and(|m| m < 60)
        && text[1..3].parse::<u8>().is_ok_and(|h| h < 24)
}

/// A plausible address for `:addresses`: one `@`, no space or control
/// character, at most [`MAX_ADDRESS_BYTES`].
fn valid_address(address: &str) -> bool {
    !address.is_empty()
        && address.len() <= MAX_ADDRESS_BYTES
        && !address.chars().any(|c| c.is_control() || c.is_whitespace())
        && address.matches('@').count() == 1
        && !address.starts_with('@')
        && !address.ends_with('@')
}

fn check_subject(subject: &str, enabled: bool, issues: &mut Vec<VacationIssue>) {
    let problem = if subject.chars().any(char::is_control) {
        Some(VacationProblem::ControlCharacter)
    } else if subject.chars().count() > MAX_SUBJECT_CHARS {
        Some(VacationProblem::TooLong)
    } else if enabled && subject.trim().is_empty() {
        Some(VacationProblem::EmptySubject)
    } else {
        None
    };
    if let Some(p) = problem {
        issues.push(VacationIssue::new(VacationField::Subject, p));
    }
}

fn check_message(message: &str, enabled: bool, issues: &mut Vec<VacationIssue>) {
    let problem = if message.chars().any(|c| c.is_control() && c != '\n') {
        Some(VacationProblem::ControlCharacter)
    } else if message.chars().count() > MAX_MESSAGE_CHARS {
        Some(VacationProblem::TooLong)
    } else if enabled && message.trim().is_empty() {
        Some(VacationProblem::EmptyMessage)
    } else {
        None
    };
    if let Some(p) = problem {
        issues.push(VacationIssue::new(VacationField::Message, p));
    }
}

/// Checks a vacation as stored (the writer's and the reader's check): its
/// exact shapes and limits. A vacation that is off may have an empty
/// subject and message, and its days in any order.
///
/// # Errors
///
/// Every problem found, in field order.
pub fn validate_vacation(v: &Vacation) -> Result<(), Vec<VacationIssue>> {
    let mut issues = Vec::new();
    check_subject(&v.subject, v.enabled, &mut issues);
    check_message(&v.message, v.enabled, &mut issues);
    if !(MIN_DAYS..=MAX_DAYS).contains(&v.days) {
        issues.push(VacationIssue::new(
            VacationField::Days,
            VacationProblem::BadDays,
        ));
    }
    if let Some(d) = &v.dates {
        let first = parse_day(&d.first);
        let last = parse_day(&d.last);
        if first.is_none() {
            issues.push(VacationIssue::new(
                VacationField::FirstDay,
                VacationProblem::BadDate,
            ));
        }
        match (first, last) {
            (_, None) => issues.push(VacationIssue::new(
                VacationField::LastDay,
                VacationProblem::BadDate,
            )),
            (Some(f), Some(l)) if v.enabled && l < f => issues.push(VacationIssue::new(
                VacationField::LastDay,
                VacationProblem::LastBeforeFirst,
            )),
            _ => {}
        }
        if !stored_zone_shape(&d.zone)
            || !valid_offset(&d.first_offset)
            || !valid_offset(&d.last_offset)
        {
            issues.push(VacationIssue::new(
                VacationField::TimeZone,
                VacationProblem::UnknownZone,
            ));
        }
    }
    if v.addresses.is_empty() || !v.addresses.iter().all(|a| valid_address(a)) {
        issues.push(VacationIssue::new(
            VacationField::Addresses,
            VacationProblem::UnknownAddress,
        ));
    } else if v.addresses.len() > MAX_ADDRESSES {
        issues.push(VacationIssue::new(
            VacationField::Addresses,
            VacationProblem::TooManyAddresses,
        ));
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

/// Turns what a person saves into the [`Vacation`] to store: checks every
/// field (the server's limits, never the client's), turns CRLF into LF in
/// the message, works out the UTC offset of each day boundary in `zone`, and
/// answers for `main` (the account's address, always) and the ticked ones
/// of `known` (the account's other known addresses; nothing typed).
///
/// While it is off, only the shapes and the length limits of the subject and
/// the message are checked (a half-written text can be kept), and the days
/// are not checked at all: days that could not be used (one without the
/// other, not a day of the calendar, no usable time zone) are dropped, and
/// days in the wrong order are kept as they are.
///
/// # Errors
///
/// Every problem found, in field order.
pub fn prepare(
    input: &VacationInput,
    zone: Option<&str>,
    main: &str,
    known: &[String],
) -> Result<Vacation, Vec<VacationIssue>> {
    prepare_keeping(input, zone, main, known, None)
}

/// [`prepare`], for a reply whose days as saved before are `stored`.
///
/// The stored time zone is the truth: a request without a `zone` of its own
/// keeps it (and is refused, while on, when there is none). A zone this
/// machine's time zone database does not know is still accepted when it is
/// the stored one and the days are the stored ones: the stored offsets are
/// kept (a reply saved by a WeMailIt with a newer database can be saved
/// again unchanged, or switched off).
///
/// # Errors
///
/// Every problem found, in field order.
pub fn prepare_keeping(
    input: &VacationInput,
    zone: Option<&str>,
    main: &str,
    known: &[String],
    stored: Option<&VacationDates>,
) -> Result<Vacation, Vec<VacationIssue>> {
    let mut issues = Vec::new();
    let message = input.message.replace("\r\n", "\n");
    check_subject(&input.subject, input.enabled, &mut issues);
    check_message(&message, input.enabled, &mut issues);
    let days = u32::try_from(input.days)
        .ok()
        .filter(|d| (MIN_DAYS..=MAX_DAYS).contains(d));
    let dates = prepare_dates(input, zone, stored, &mut issues);
    if days.is_none() {
        // In field order: after the days.
        let at = issues
            .iter()
            .position(|i| {
                matches!(
                    i.field,
                    VacationField::FirstDay | VacationField::LastDay | VacationField::TimeZone
                )
            })
            .unwrap_or(issues.len());
        issues.insert(
            at,
            VacationIssue::new(VacationField::Days, VacationProblem::BadDays),
        );
    }
    let mut addresses = vec![main.to_owned()];
    for asked in &input.addresses {
        if asked.trim().eq_ignore_ascii_case(main) {
            continue;
        }
        let found = known
            .iter()
            .find(|k| k.eq_ignore_ascii_case(asked.trim()) && !k.eq_ignore_ascii_case(main));
        match found {
            Some(k) if !addresses.iter().any(|a| a.eq_ignore_ascii_case(k)) => {
                addresses.push(k.clone());
            }
            Some(_) => {}
            None => {
                issues.push(VacationIssue::new(
                    VacationField::Addresses,
                    VacationProblem::UnknownAddress,
                ));
                break;
            }
        }
    }
    if addresses.len() > MAX_ADDRESSES {
        issues.push(VacationIssue::new(
            VacationField::Addresses,
            VacationProblem::TooManyAddresses,
        ));
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    let vacation = Vacation {
        enabled: input.enabled,
        dates,
        subject: input.subject.clone(),
        message,
        days: days.unwrap_or(DEFAULT_DAYS),
        addresses,
    };
    validate_vacation(&vacation)?;
    Ok(vacation)
}

/// The zone checked in place of a missing one by [`precheck`]: any known
/// zone gives the same verdict for every other field.
const PLACEHOLDER_ZONE: &str = "UTC";

/// [`prepare`]'s checks before the stored reply is known (before
/// connecting): a request without a zone is checked as if it named a known
/// one, since it keeps the stored zone ([`prepare_keeping`] decides once the
/// script is read).
///
/// # Errors
///
/// Every problem found, in field order.
pub fn precheck(
    input: &VacationInput,
    zone: Option<&str>,
    main: &str,
    known: &[String],
) -> Result<(), Vec<VacationIssue>> {
    prepare(input, Some(zone.unwrap_or(PLACEHOLDER_ZONE)), main, known).map(drop)
}

/// [`precheck`] of every field but the addresses, for a caller that does
/// not know the account yet (the desktop app, before asking the engine,
/// which checks again with the account's addresses).
///
/// # Errors
///
/// Every problem found, in field order.
pub fn check_fields(input: &VacationInput, zone: Option<&str>) -> Result<(), Vec<VacationIssue>> {
    let without = VacationInput {
        addresses: Vec::new(),
        ..input.clone()
    };
    precheck(&without, zone, "check@example.invalid", &[])
}

/// Whether `input` names days (both or one), so its zone matters.
pub fn has_days(input: &VacationInput) -> bool {
    let chosen = |d: &Option<String>| d.as_deref().is_some_and(|s| !s.trim().is_empty());
    chosen(&input.first_day) || chosen(&input.last_day)
}

fn prepare_dates(
    input: &VacationInput,
    zone: Option<&str>,
    stored: Option<&VacationDates>,
    issues: &mut Vec<VacationIssue>,
) -> Option<VacationDates> {
    let blank = |d: &Option<String>| d.as_deref().is_none_or(|s| s.trim().is_empty());
    let (first_text, last_text) = match (blank(&input.first_day), blank(&input.last_day)) {
        (true, true) => return None,
        (false, false) => (
            input.first_day.clone().unwrap_or_default(),
            input.last_day.clone().unwrap_or_default(),
        ),
        (first_blank, _) => {
            // Off: a single day is not kept.
            if input.enabled {
                let field = if first_blank {
                    VacationField::FirstDay
                } else {
                    VacationField::LastDay
                };
                issues.push(VacationIssue::new(field, VacationProblem::NoDay));
            }
            return None;
        }
    };
    let mut found = Vec::new();
    let first = parse_day(&first_text);
    let last = parse_day(&last_text);
    if first.is_none() {
        found.push(VacationIssue::new(
            VacationField::FirstDay,
            VacationProblem::BadDate,
        ));
    }
    match (first, last) {
        (_, None) => found.push(VacationIssue::new(
            VacationField::LastDay,
            VacationProblem::BadDate,
        )),
        // Off: days in the wrong order are kept, never sent.
        (Some(f), Some(l)) if input.enabled && l < f => found.push(VacationIssue::new(
            VacationField::LastDay,
            VacationProblem::LastBeforeFirst,
        )),
        _ => {}
    }
    // The request's zone, else the stored one.
    let zone = zone.or(stored.map(|s| s.zone.as_str()));
    // The stored days, unchanged, in the stored zone: their offsets can be
    // kept even when this machine does not know the zone.
    let unchanged =
        |z: &str| stored.filter(|s| s.zone == z && s.first == first_text && s.last == last_text);
    let zone = zone.filter(|z| crate::calendar::known_zone(z) || unchanged(z).is_some());
    let offsets = match (zone, first, last) {
        (Some(z), Some(f), Some(l)) => day_offsets(z, f, l)
            .or_else(|| unchanged(z).map(|s| (s.first_offset.clone(), s.last_offset.clone()))),
        _ => None,
    };
    if zone.is_none() || (found.is_empty() && offsets.is_none()) {
        found.push(VacationIssue::new(
            VacationField::TimeZone,
            VacationProblem::UnknownZone,
        ));
    }
    if !found.is_empty() {
        // Off: days that cannot be used are dropped, not refused.
        if input.enabled {
            issues.extend(found);
        }
        return None;
    }
    let (zone, (first_offset, last_offset)) = (zone?, offsets?);
    Some(VacationDates {
        first: first_text,
        last: last_text,
        zone: zone.to_owned(),
        first_offset,
        last_offset,
    })
}

/// The Sieve extensions the vacation needs, in `require` order.
pub fn vacation_requires(v: &Vacation) -> Vec<&'static str> {
    if v.dates.is_some() {
        vec!["vacation", "date", "relational"]
    } else {
        vec!["vacation"]
    }
}

/// Whether any of the vacation's text that reaches the script holds `${`.
pub(crate) fn has_expansion_text(v: &Vacation) -> bool {
    v.subject.contains("${")
        || v.message.contains("${")
        || v.addresses.iter().any(|a| a.contains("${"))
}

/// Sieve line break.
const CRLF: &str = "\r\n";

/// The tests before the reply, in order (see the module docs).
fn tests(v: &Vacation, guards: Guards) -> Vec<String> {
    let list = |items: &[&str]| {
        let quoted: Vec<String> = items.iter().map(|i| quoted(i)).collect();
        format!("[{}]", quoted.join(", "))
    };
    let mut tests = Vec::new();
    if !v.enabled {
        tests.push("false".to_owned());
    }
    if let Some(d) = &v.dates {
        tests.push(format!(
            "currentdate :zone {} :value \"ge\" \"date\" {}",
            quoted(&d.first_offset),
            quoted(&d.first)
        ));
        tests.push(format!(
            "currentdate :zone {} :value \"le\" \"date\" {}",
            quoted(&d.last_offset),
            quoted(&d.last)
        ));
    }
    let precedence = format!(
        "not header :is \"precedence\" {}",
        list(&["bulk", "list", "junk"])
    );
    let auto_submitted =
        "anyof (not exists \"auto-submitted\", header :is \"auto-submitted\" \"no\")".to_owned();
    let spam_flag = format!("not header :is {} \"yes\"", list(&SPAM_HEADERS));
    match guards {
        Guards::Current => {
            // One `not exists` each: `exists` with a list needs all of them.
            tests.push("not exists \"list-id\"".to_owned());
            tests.push("not exists \"list-unsubscribe\"".to_owned());
            tests.push(precedence);
            tests.push(auto_submitted);
            tests.push(format!(
                "not header :contains \"x-auto-response-suppress\" {}",
                list(&SUPPRESS_VALUES)
            ));
            tests.push(spam_flag);
            tests.push("not header :matches \"x-spam-status\" \"yes*\"".to_owned());
            tests.push("not header :contains \"content-type\" \"multipart/report\"".to_owned());
            tests.push(format!(
                "not address :localpart :is \"from\" {}",
                list(&NEVER_ANSWERED_LOCAL_PARTS)
            ));
        }
        Guards::Legacy => {
            tests.push(format!(
                "not exists {}",
                list(&["list-id", "list-unsubscribe"])
            ));
            tests.push(precedence);
            tests.push(auto_submitted);
            tests.push(spam_flag);
            tests.push(format!(
                "not address :localpart :is \"from\" {}",
                list(&LEGACY_LOCAL_PARTS)
            ));
        }
    }
    tests
}

/// The lines of `message` as written: each at most [`MAX_LINE_BYTES`]
/// bytes. A longer line is broken after its last space within the limit
/// (the space stays at the end of the first part), or, without one, after
/// the last whole character that fits.
pub(crate) fn folded_lines(message: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in message.split('\n') {
        let mut rest = line;
        while rest.len() > MAX_LINE_BYTES {
            let mut cut = MAX_LINE_BYTES;
            while !rest.is_char_boundary(cut) {
                cut -= 1;
            }
            let at = rest[..cut].rfind(' ').map_or(cut, |i| i + 1);
            out.push(&rest[..at]);
            rest = &rest[at..];
        }
        out.push(rest);
    }
    out
}

/// Appends the vacation block (its comment line to the closing `}`, every
/// line ending in CRLF) with `guards`. `v` must be valid
/// ([`validate_vacation`]).
pub(crate) fn write_vacation(out: &mut String, v: &Vacation, guards: Guards) -> Option<()> {
    let json = serde_json::to_string(v).ok()?;
    debug_assert!(!json.contains(['\r', '\n']));
    out.push_str(VACATION_PREFIX);
    out.push_str(&json);
    out.push_str(CRLF);
    let joiner = format!(",{CRLF}    ");
    let _ = write!(
        out,
        "if allof ({}) {{{CRLF}",
        tests(v, guards).join(&joiner)
    );
    let addresses: Vec<String> = v.addresses.iter().map(|a| quoted(a)).collect();
    let _ = write!(
        out,
        "  vacation :days {} :subject {} :addresses [{}] text:{CRLF}",
        v.days,
        quoted(&v.subject),
        addresses.join(", ")
    );
    if !v.message.is_empty() {
        // The first format 2 scripts never folded.
        let lines = match guards {
            Guards::Current => folded_lines(&v.message),
            Guards::Legacy => v.message.split('\n').collect(),
        };
        for line in lines {
            if line.starts_with('.') {
                out.push('.');
            }
            out.push_str(line);
            out.push_str(CRLF);
        }
    }
    let _ = write!(out, ".{CRLF}  ;{CRLF}}}{CRLF}");
    Some(())
}

/// Whether `line` (without its line break) starts WeMailIt's multi-line
/// vacation text.
pub(crate) fn starts_text(line: &str) -> bool {
    line.starts_with("  vacation ") && line.ends_with(" text:")
}

// ---------------------------------------------------------------------------
// A vacation reply made elsewhere (read-only)
// ---------------------------------------------------------------------------

/// What WeMailIt could read of a vacation reply in a script it did not write
/// (SOGo's, a hand-written one). A best guess, shown read-only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ForeignVacation {
    /// `:subject`, if given.
    pub subject: Option<String>,
    /// `:days` (or `:seconds`, rounded up to days), if given.
    pub days: Option<u64>,
    /// `:addresses`.
    pub addresses: Vec<String>,
    /// The reason (the message), at most [`MAX_SHOWN_MESSAGE_CHARS`].
    pub message: Option<String>,
    /// The first day of a `currentdate … "ge" "date"` test, if one is there.
    pub first_day: Option<String>,
    /// The last day of a `currentdate … "le" "date"` test, if one is there.
    pub last_day: Option<String>,
}

/// The most characters of a foreign reply's message shown.
pub const MAX_SHOWN_MESSAGE_CHARS: usize = 10_000;

/// A vacation reply found in a script made elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Foreign {
    /// No `vacation` command appears as code.
    None,
    /// `vacation` appears, but its arguments could not be read.
    Unreadable,
    /// What could be read of the first one.
    Read(ForeignVacation),
}

/// A token of a script made elsewhere (also the tests' Sieve evaluator's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    Word(String),
    Tag(String),
    Str(String),
    Num(u64),
    Punct(u8),
}

/// A quoted string's text from `b[from..]` (just after the opening `"`),
/// unescaped, and the index after its closing `"`. `None` when unterminated.
fn quoted_string(b: &[u8], from: usize) -> Option<(String, usize)> {
    let mut s = Vec::new();
    let mut i = from;
    while i < b.len() {
        match b[i] {
            b'\\' if i + 1 < b.len() => {
                s.push(b[i + 1]);
                i += 2;
            }
            b'"' => return Some((String::from_utf8_lossy(&s).into_owned(), i + 1)),
            other => {
                s.push(other);
                i += 1;
            }
        }
    }
    None
}

/// A multi-line string's text from `b[from..]` (the line after `text:`) to
/// a line of only `.`, with leading dots unstuffed and lines joined by LF,
/// and the index after that line. `None` when unterminated.
fn multiline_string(b: &[u8], from: usize) -> Option<(String, usize)> {
    let mut lines: Vec<String> = Vec::new();
    let mut i = from;
    while i < b.len() {
        let end = b[i..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(b.len(), |p| i + p + 1);
        let raw = &b[i..end];
        i = end;
        let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw == b"." {
            return Some((lines.join("\n"), i));
        }
        let raw = raw
            .strip_prefix(b".")
            .filter(|r| r.starts_with(b"."))
            .unwrap_or(raw);
        lines.push(String::from_utf8_lossy(raw).into_owned());
    }
    None
}

/// The script's tokens, without comments: words, `:tags`, strings (quoted,
/// unescaped; multi-line, un-dot-stuffed), numbers (with `K`/`M`/`G`) and
/// punctuation. `None` on an unterminated string.
pub(super) fn tokenize(b: &[u8]) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut i = 0;
    let line_end = |from: usize| {
        b[from..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(b.len(), |p| from + p + 1)
    };
    while i < b.len() {
        let c = b[i];
        match c {
            b'#' => i = line_end(i),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = b[i + 2..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .map_or(b.len(), |p| i + 2 + p + 2);
            }
            b'"' => {
                let (s, next) = quoted_string(b, i + 1)?;
                out.push(Token::Str(s));
                i = next;
            }
            b':' => {
                let start = i + 1;
                i = start;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                out.push(Token::Tag(
                    String::from_utf8_lossy(&b[start..i]).to_ascii_lowercase(),
                ));
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                let mut n: u64 = std::str::from_utf8(&b[start..i]).ok()?.parse().ok()?;
                let scale = match b.get(i).map(u8::to_ascii_uppercase) {
                    Some(b'K') => 1 << 10,
                    Some(b'M') => 1 << 20,
                    Some(b'G') => 1 << 30,
                    _ => 1,
                };
                if scale > 1 {
                    i += 1;
                    n = n.saturating_mul(scale);
                }
                out.push(Token::Num(n));
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let word = String::from_utf8_lossy(&b[start..i]).to_ascii_lowercase();
                if word == "text" && b.get(i) == Some(&b':') {
                    let (s, next) = multiline_string(b, line_end(i))?;
                    out.push(Token::Str(s));
                    i = next;
                } else {
                    out.push(Token::Word(word));
                }
            }
            c if c.is_ascii_whitespace() => i += 1,
            other => {
                out.push(Token::Punct(other));
                i += 1;
            }
        }
    }
    Some(out)
}

/// A string or a string list at `tokens[i]`, and the index after it.
fn string_list(tokens: &[Token], i: usize) -> Option<(Vec<String>, usize)> {
    match tokens.get(i)? {
        Token::Str(s) => Some((vec![s.clone()], i + 1)),
        Token::Punct(b'[') => {
            let mut items = Vec::new();
            let mut j = i + 1;
            loop {
                match tokens.get(j)? {
                    Token::Str(s) => items.push(s.clone()),
                    Token::Punct(b',') => {}
                    Token::Punct(b']') => return Some((items, j + 1)),
                    _ => return None,
                }
                j += 1;
            }
        }
        _ => None,
    }
}

/// Reads the arguments of the `vacation` command at `tokens[at]`.
fn read_command(tokens: &[Token], at: usize) -> Option<ForeignVacation> {
    let mut found = ForeignVacation::default();
    let mut i = at + 1;
    loop {
        match tokens.get(i)? {
            Token::Tag(tag) => match tag.as_str() {
                "days" | "seconds" => {
                    let Token::Num(n) = tokens.get(i + 1)? else {
                        return None;
                    };
                    found.days = Some(if tag == "days" {
                        *n
                    } else {
                        n.div_ceil(86_400)
                    });
                    i += 2;
                }
                "subject" | "from" | "handle" => {
                    let Token::Str(s) = tokens.get(i + 1)? else {
                        return None;
                    };
                    if tag == "subject" {
                        found.subject = Some(s.chars().take(MAX_SHOWN_SUBJECT_CHARS).collect());
                    }
                    i += 2;
                }
                "addresses" => {
                    let (list, next) = string_list(tokens, i + 1)?;
                    found.addresses = list
                        .into_iter()
                        .take(MAX_SHOWN_ADDRESSES)
                        .map(|a| a.chars().take(MAX_ADDRESS_BYTES).collect())
                        .collect();
                    i = next;
                }
                "mime" => i += 1,
                _ => return None,
            },
            Token::Str(reason) => {
                let shown: String = reason.chars().take(MAX_SHOWN_MESSAGE_CHARS).collect();
                found.message = Some(shown);
                return matches!(tokens.get(i + 1), Some(Token::Punct(b';'))).then_some(found);
            }
            _ => return None,
        }
    }
}

/// The days of `currentdate … :value "ge"|"le" "date" "YYYY-MM-DD"` tests.
fn read_dates(tokens: &[Token], found: &mut ForeignVacation) {
    for (i, t) in tokens.iter().enumerate() {
        if *t != Token::Word("currentdate".into()) {
            continue;
        }
        let mut relation = None;
        let mut j = i + 1;
        while let Some(token) = tokens.get(j) {
            match token {
                Token::Tag(tag) if tag == "value" => {
                    if let Some(Token::Str(r)) = tokens.get(j + 1) {
                        relation = Some(r.to_ascii_lowercase());
                    }
                    j += 2;
                }
                Token::Tag(_) => j += 2,
                _ => break,
            }
        }
        let (Some(Token::Str(part)), Some(Token::Str(day))) = (tokens.get(j), tokens.get(j + 1))
        else {
            continue;
        };
        if !part.eq_ignore_ascii_case("date") || parse_day(day).is_none() {
            continue;
        }
        match relation.as_deref() {
            Some("ge") if found.first_day.is_none() => found.first_day = Some(day.clone()),
            Some("le") if found.last_day.is_none() => found.last_day = Some(day.clone()),
            _ => {}
        }
    }
}

/// Looks for a vacation reply in a script made elsewhere: the first
/// `vacation` command outside comments and strings, and the dates of
/// `currentdate` tests. A tokeniser's best guess, not a Sieve parser; what
/// it finds is only ever shown: the subject at most
/// [`MAX_SHOWN_SUBJECT_CHARS`], at most [`MAX_SHOWN_ADDRESSES`] addresses
/// of at most [`MAX_ADDRESS_BYTES`] characters each, the message at most
/// [`MAX_SHOWN_MESSAGE_CHARS`]. A script over
/// [`MAX_SCRIPT_BYTES`](super::MAX_SCRIPT_BYTES) (whose text is not shown
/// either) is not read: only whether `vacation` appears in it.
pub fn read_foreign(script: &[u8]) -> Foreign {
    let mentions = || {
        String::from_utf8_lossy(script)
            .to_ascii_lowercase()
            .contains("vacation")
    };
    if script.len() > super::MAX_SCRIPT_BYTES {
        return if mentions() {
            Foreign::Unreadable
        } else {
            Foreign::None
        };
    }
    let Some(tokens) = tokenize(script) else {
        // An unterminated string: `vacation` may still be in it.
        return if mentions() {
            Foreign::Unreadable
        } else {
            Foreign::None
        };
    };
    let Some(at) = tokens
        .iter()
        .position(|t| *t == Token::Word("vacation".into()))
    else {
        return Foreign::None;
    };
    match read_command(&tokens, at) {
        Some(mut found) => {
            read_dates(&tokens, &mut found);
            Foreign::Read(found)
        }
        None => Foreign::Unreadable,
    }
}
