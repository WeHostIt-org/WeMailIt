//! Busy times for the Scheduling Assistant (`design/mockups/calendar-next.html`,
//! view 4, decisions 10 and 11).
//!
//! - **Busy, tentative, away or free only** (decision 10). The calendar
//!   server's answer is read for the `FREEBUSY` lines of its `VFREEBUSY`
//!   components and nothing else: a title, place, note, attendee or any other
//!   property the server might add is never read into these types, so it can
//!   never reach a client, a log or a screen. The person's own row is the
//!   same.
//! - **Only the person's own mail server is asked** (decision 11), through
//!   their own account: the request goes to the account's own calendar
//!   service with the account's own sign-in, as the account (`ORGANIZER`).
//!   People whose address is not in the account's own mail domain are never
//!   named in a request: they are [`PersonState::Outside`] ("Not known:
//!   outside your mail server").
//! - The request is the standard CalDAV scheduling free/busy query (RFC 6638
//!   section 5, RFC 5546 `VFREEBUSY` `METHOD:REQUEST`): a `POST` to the
//!   account's `schedule-outbox-URL`. Whether a Mailcow (`SOGo`) server
//!   answers it for other people is **not known yet**: a server that does not
//!   is [`FreeBusyOutcome::NotOffered`] ("Busy Times Are Not Available").
//!
//! Everything here is pure (no network): the engine
//! (`engine/calendar_freebusy.rs`) asks the server.

use std::collections::HashMap;
use std::time::Duration;

use serde::Serialize;

use super::ical;
use super::time::{parse_date_time, parse_duration, DAY};
use crate::model::DavCollectionId;

/// Most people asked about at once (the person's own row not counted). Kept
/// well below the most attendees a meeting can have, so the question cannot
/// be used to try many addresses of the mail domain at once; a meeting with
/// more people shows the first ones and says so.
pub const MAX_FREE_BUSY_PEOPLE: usize = 30;
/// Longest time asked about at once: two weeks.
pub const MAX_FREE_BUSY_SECONDS: i64 = 14 * DAY;
/// Most busy times kept for one person (more: `truncated`).
pub const MAX_BUSY_PERIODS: usize = 1_000;
/// Most `FREEBUSY` lines and periods read from one answer, all people
/// together (more are not read).
pub const MAX_ANSWER_PERIODS: usize = 20_000;
/// The latest time asked about: the end of the year 9999 (Unix seconds).
pub const MAX_INSTANT: i64 = 253_402_300_799;
/// Longest a free/busy query may take, from opening the session to the
/// answer read.
pub const FREE_BUSY_TIME: Duration = Duration::from_secs(20);

/// What the Scheduling Assistant asks: the busy times of `people` between
/// `from` and `to` (Unix seconds), through the account of `calendar` (the
/// calendar the meeting is in). The account itself is always asked too
/// (its row comes first) and is never one of `people`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreeBusyQuery {
    /// The calendar the meeting is in (its account is the one asking).
    pub calendar: DavCollectionId,
    /// The people of the meeting (email addresses).
    pub people: Vec<String>,
    /// Start (Unix seconds).
    pub from: i64,
    /// End (Unix seconds).
    pub to: i64,
}

/// How busy a time is. Free time is not listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BusyKind {
    /// `FBTYPE=BUSY` (also any type WeMailIt does not know, as RFC 5545
    /// asks).
    Busy,
    /// `FBTYPE=BUSY-TENTATIVE`.
    Tentative,
    /// `FBTYPE=BUSY-UNAVAILABLE` (out of the office, not working).
    Away,
}

/// One busy time: nothing but when and how busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BusyPeriod {
    /// Unix seconds, within the query's range.
    pub start: i64,
    /// Unix seconds, after `start`, within the query's range.
    pub end: i64,
    /// How busy.
    pub kind: BusyKind,
}

/// What is known of one person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonState {
    /// The server answered: the busy times are listed (none: free all the
    /// time asked about).
    Known,
    /// Not in the account's own mail domain: never asked (decision 11).
    Outside,
    /// Asked, but not answered for this person (unknown to the server, no
    /// right to see, the server answered nothing usable), or the query as a
    /// whole was not answered ([`FreeBusy::outcome`]).
    NotKnown,
}

/// One person's row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PersonBusy {
    /// The address as asked (the account's own for the first row).
    pub address: String,
    /// The person asking (the account): the first row.
    pub you: bool,
    /// What is known of them.
    pub state: PersonState,
    /// [`PersonState::Known`] only: the busy times, by start.
    pub busy: Vec<BusyPeriod>,
    /// More busy times than [`MAX_BUSY_PERIODS`]: the rest are left out.
    pub truncated: bool,
}

/// How the query as a whole went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FreeBusyOutcome {
    /// The calendar server answered (each person's state says what it said
    /// about them).
    Answered,
    /// The calendar service does not answer busy-time questions: it names
    /// no `schedule-outbox-URL`, refuses the question (`403`, `404`, `405`,
    /// `415`, `501`, a redirect) or answers with something that is not a
    /// schedule response ("Busy Times Are Not Available").
    NotOffered,
    /// The calendar server refused the account's saved password for
    /// calendars.
    SignInRefused,
    /// The calendar service could not be reached, or did not answer in time.
    Unavailable,
}

/// The busy times found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FreeBusy {
    /// How the calendar service answered.
    pub outcome: FreeBusyOutcome,
    /// Start asked about (Unix seconds).
    pub from: i64,
    /// End asked about (Unix seconds).
    pub to: i64,
    /// The account's own row first, then `people` in the order asked.
    pub people: Vec<PersonBusy>,
}

/// Why a query is refused before anything is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryProblem {
    /// `to` not after `from`, or a time before 1970 or after 9999.
    EmptyRange,
    /// More than [`MAX_FREE_BUSY_SECONDS`].
    RangeTooLong,
    /// More than [`MAX_FREE_BUSY_PEOPLE`] people.
    TooManyPeople,
    /// Not an email address (the index in `people`).
    NotAnAddress(usize),
}

impl QueryProblem {
    /// A fixed description (never the address).
    pub fn describe(&self) -> &'static str {
        match self {
            Self::EmptyRange => "the time asked about is not a range of usable dates",
            Self::RangeTooLong => "busy times can be asked for at most two weeks at once",
            Self::TooManyPeople => "busy times can be asked for at most 30 people at once",
            Self::NotAnAddress(_) => "one of the people is not an email address",
        }
    }
}

/// One problem of a request's fields: the field, its code and the message
/// (never the value).
pub type FieldProblem = (&'static str, &'static str, String);

/// The checks of a busy-time request as the server and the desktop app make
/// them, before anything is asked (the same codes on both): `people`
/// `required`, `too_many` (over [`MAX_FREE_BUSY_PEOPLE`]) or
/// `invalid_address`; `from` and `to` `required`; `to` `invalid` (not after
/// `from`) or `too_long` (over [`MAX_FREE_BUSY_SECONDS`]).
///
/// # Errors
///
/// Every problem found.
pub fn check_fields(
    people: Option<&[String]>,
    from: Option<i64>,
    to: Option<i64>,
) -> Result<(Vec<String>, i64, i64), Vec<FieldProblem>> {
    let mut e: Vec<FieldProblem> = Vec::new();
    match people {
        None => e.push((
            "people",
            "required",
            "List the people to look up (it may be empty).".to_owned(),
        )),
        Some(list) if list.len() > MAX_FREE_BUSY_PEOPLE => e.push((
            "people",
            "too_many",
            format!("Look up at most {MAX_FREE_BUSY_PEOPLE} people at once."),
        )),
        Some(list) => {
            if list
                .iter()
                .any(|p| !super::edit::attendee_address_ok(p.trim()))
            {
                e.push((
                    "people",
                    "invalid_address",
                    "Every person must be an email address.".to_owned(),
                ));
            }
        }
    }
    if from.is_none() {
        e.push((
            "from",
            "required",
            "Give the start as Unix seconds.".to_owned(),
        ));
    }
    match (from, to) {
        (_, None) => e.push(("to", "required", "Give the end as Unix seconds.".to_owned())),
        (Some(f), Some(t)) if t <= f || f < 0 || t > MAX_INSTANT => e.push((
            "to",
            "invalid",
            "The end must be after the start, both between 1970 and 9999.".to_owned(),
        )),
        (Some(f), Some(t)) if t.saturating_sub(f) > MAX_FREE_BUSY_SECONDS => e.push((
            "to",
            "too_long",
            "Look up at most two weeks at once.".to_owned(),
        )),
        _ => {}
    }
    match (people, from, to) {
        (Some(p), Some(f), Some(t)) if e.is_empty() => Ok((p.to_vec(), f, t)),
        _ => Err(e),
    }
}

/// The domain of an address, in lower case.
fn domain_of(address: &str) -> Option<String> {
    address
        .rsplit_once('@')
        .map(|(_, d)| d.trim_end_matches('.').to_lowercase())
        .filter(|d| !d.is_empty())
}

/// The comparison key of an address (lower case, no `mailto:`).
pub(crate) fn address_key(address: &str) -> String {
    let a = address.trim();
    // Never cut by byte count: byte 7 may fall inside a letter.
    let a = match a.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("mailto:") => &a[7..],
        _ => a,
    };
    a.to_lowercase()
}

/// Whether `address` is on the account's own mail server: its domain is
/// the domain of the account's address `own` (decision 11). Anything else
/// is never named in a request.
pub fn on_own_server(address: &str, own: &str) -> bool {
    matches!((domain_of(address), domain_of(own)), (Some(a), Some(b)) if a == b)
}

/// Checks a query: the range and the people. Answers the people to show,
/// trimmed, each once (compared without case), the account's own address
/// left out.
///
/// # Errors
///
/// The first [`QueryProblem`].
pub fn check_query(
    people: &[String],
    own: &str,
    from: i64,
    to: i64,
) -> Result<Vec<String>, QueryProblem> {
    if to <= from || from < 0 || to > MAX_INSTANT {
        return Err(QueryProblem::EmptyRange);
    }
    if to.saturating_sub(from) > MAX_FREE_BUSY_SECONDS {
        return Err(QueryProblem::RangeTooLong);
    }
    if people.len() > MAX_FREE_BUSY_PEOPLE {
        return Err(QueryProblem::TooManyPeople);
    }
    let own_key = address_key(own);
    let mut seen: Vec<String> = vec![own_key];
    let mut out = Vec::with_capacity(people.len());
    for (i, p) in people.iter().enumerate() {
        let p = p.trim();
        if !super::edit::attendee_address_ok(p) {
            return Err(QueryProblem::NotAnAddress(i));
        }
        let key = address_key(p);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(p.to_owned());
    }
    Ok(out)
}

/// The request body: a `VFREEBUSY` `REQUEST` (RFC 5546 3.3.1, RFC 6638 5)
/// from `own` (the organizer) about `asked` (addresses checked by
/// [`check_query`] and the account's own), between `from` and `to`.
pub(crate) fn request_body(
    uid: &str,
    now: i64,
    own: &str,
    asked: &[String],
    from: i64,
    to: i64,
) -> Vec<u8> {
    use crate::dav::xml::ical_utc;
    let eol = "\r\n";
    let mut out = String::new();
    for line in [
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        format!("PRODID:{}", super::edit::PRODID),
        "METHOD:REQUEST".to_owned(),
        "BEGIN:VFREEBUSY".to_owned(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", ical_utc(now)),
        format!("DTSTART:{}", ical_utc(from)),
        format!("DTEND:{}", ical_utc(to)),
        format!("ORGANIZER:mailto:{own}"),
    ] {
        out.push_str(&super::edit::fold(&line, eol));
    }
    for a in asked {
        out.push_str(&super::edit::fold(&format!("ATTENDEE:mailto:{a}"), eol));
    }
    out.push_str("END:VFREEBUSY\r\nEND:VCALENDAR\r\n");
    out.into_bytes()
}

/// What the answer said about one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    Known {
        busy: Vec<BusyPeriod>,
        truncated: bool,
    },
    NotKnown,
}

/// A UTC `DATE-TIME` as Unix seconds (a local or zoned time is not read:
/// RFC 5545 3.8.2.6 asks for UTC).
fn utc_instant(text: &str) -> Option<i64> {
    match parse_date_time(text.trim()) {
        Some((t, true)) => Some(t),
        _ => None,
    }
}

/// One `PERIOD` value (`start/end` or `start/duration`).
fn period(text: &str) -> Option<(i64, i64)> {
    let (a, b) = text.split_once('/')?;
    let start = utc_instant(a)?;
    let end = if let Some(end) = utc_instant(b) {
        end
    } else {
        let (days, secs) = parse_duration(b)?;
        start
            .checked_add(days.checked_mul(DAY)?)?
            .checked_add(secs)?
    };
    (end > start).then_some((start, end))
}

/// The kind of a `FREEBUSY` line; `None` for free time.
fn kind_of(prop: &ical::Property) -> Option<BusyKind> {
    match prop.param("FBTYPE").map(str::to_ascii_uppercase).as_deref() {
        Some("FREE") => None,
        Some("BUSY-TENTATIVE") => Some(BusyKind::Tentative),
        Some("BUSY-UNAVAILABLE") => Some(BusyKind::Away),
        // BUSY, none, and any other (RFC 5545 3.2.9: treated as BUSY).
        _ => Some(BusyKind::Busy),
    }
}

/// The busy times in one `calendar-data` (an iCalendar `REPLY`): only the
/// `FREEBUSY` lines of its `VFREEBUSY` components, clipped to
/// `[from, to)`, by start; `budget` counts periods read across the answer.
fn busy_times(
    data: &str,
    from: i64,
    to: i64,
    budget: &mut usize,
) -> Option<(Vec<BusyPeriod>, bool)> {
    let calendar = ical::parse(data.as_bytes()).ok()?;
    let mut busy = Vec::new();
    let mut truncated = false;
    let mut any = false;
    for fb in calendar.children.iter().filter(|c| c.name == "VFREEBUSY") {
        any = true;
        for prop in fb.all("FREEBUSY") {
            let Some(kind) = kind_of(prop) else {
                continue;
            };
            for value in ical::split_list(&prop.value) {
                if *budget == 0 {
                    // Cut off before anything was read: not known, never
                    // "free".
                    return (!busy.is_empty()).then(|| (sorted(busy), true));
                }
                *budget -= 1;
                let Some((start, end)) = period(value) else {
                    continue;
                };
                let (start, end) = (start.max(from), end.min(to));
                if end <= start {
                    continue;
                }
                if busy.len() == MAX_BUSY_PERIODS {
                    truncated = true;
                    continue;
                }
                busy.push(BusyPeriod { start, end, kind });
            }
        }
    }
    any.then(|| (sorted(busy), truncated))
}

fn sorted(mut busy: Vec<BusyPeriod>) -> Vec<BusyPeriod> {
    busy.sort_by_key(|p| (p.start, p.end));
    busy
}

/// Reads a `CALDAV:schedule-response` (RFC 6638 5): for each person asked
/// (by [`address_key`]) what the server said. A recipient that was not
/// asked is ignored; a person the answer leaves out is not in the map.
/// `None` when the answer is not a schedule response.
pub(crate) fn read_answer(
    body: &[u8],
    asked: &[String],
    from: i64,
    to: i64,
) -> Option<HashMap<String, Answer>> {
    use crate::dav::xml::{self, Ns};
    let root = xml::parse(body).ok()?;
    if !root.is(Ns::CalDav, "schedule-response") {
        return None;
    }
    let keys: Vec<String> = asked.iter().map(|a| address_key(a)).collect();
    let mut out: HashMap<String, Answer> = HashMap::new();
    let mut budget = MAX_ANSWER_PERIODS;
    for response in root.children_named(Ns::CalDav, "response") {
        let Some(recipient) = response.child(Ns::CalDav, "recipient") else {
            continue;
        };
        // RFC 6638: a DAV:href inside; earlier drafts put the address as
        // the element's own text.
        let named = recipient
            .child(Ns::Dav, "href")
            .map_or_else(|| recipient.trimmed(), xml::Element::trimmed);
        let key = address_key(named);
        if !keys.contains(&key) || out.contains_key(&key) {
            continue;
        }
        let success = response
            .child(Ns::CalDav, "request-status")
            .is_some_and(|s| s.trimmed().starts_with("2."));
        let read = success
            .then(|| response.child(Ns::CalDav, "calendar-data"))
            .flatten()
            .and_then(|d| busy_times(&d.text, from, to, &mut budget));
        out.insert(
            key,
            match read {
                Some((busy, truncated)) => Answer::Known { busy, truncated },
                None => Answer::NotKnown,
            },
        );
    }
    Some(out)
}

/// The rows of a query: the account's own first, then `people` (checked);
/// each person on the own server takes what `answers` says, anyone outside
/// is [`PersonState::Outside`], and with no answers everyone asked is
/// [`PersonState::NotKnown`].
pub(crate) fn rows(
    own: &str,
    people: &[String],
    mut answers: Option<HashMap<String, Answer>>,
) -> Vec<PersonBusy> {
    let mut row = |address: &str, you: bool| {
        if !you && !on_own_server(address, own) {
            return PersonBusy {
                address: address.to_owned(),
                you,
                state: PersonState::Outside,
                busy: Vec::new(),
                truncated: false,
            };
        }
        match answers
            .as_mut()
            .and_then(|a| a.remove(&address_key(address)))
        {
            Some(Answer::Known { busy, truncated }) => PersonBusy {
                address: address.to_owned(),
                you,
                state: PersonState::Known,
                busy,
                truncated,
            },
            _ => PersonBusy {
                address: address.to_owned(),
                you,
                state: PersonState::NotKnown,
                busy: Vec::new(),
                truncated: false,
            },
        }
    };
    let mut out = Vec::with_capacity(people.len() + 1);
    out.push(row(own, true));
    for p in people {
        out.push(row(p, false));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: &str = "ada@example.org";
    const FROM: i64 = 1_796_256_000; // 2026-12-03T00:00:00Z
    const TO: i64 = FROM + DAY;

    fn people(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn answer(responses: &str) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
             <C:schedule-response xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\">\
             {responses}</C:schedule-response>"
        )
        .into_bytes()
    }

    fn response(who: &str, status: &str, data: &str) -> String {
        format!(
            "<C:response><C:recipient><D:href>mailto:{who}</D:href></C:recipient>\
             <C:request-status>{status}</C:request-status>\
             <C:calendar-data>{data}</C:calendar-data></C:response>"
        )
    }

    fn reply(lines: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REPLY\r\nBEGIN:VFREEBUSY\r\n\
             UID:x\r\nDTSTART:20261203T000000Z\r\nDTEND:20261204T000000Z\r\n{lines}\
             END:VFREEBUSY\r\nEND:VCALENDAR\r\n"
        )
    }

    #[test]
    fn the_query_is_checked_before_anything_is_asked() {
        assert_eq!(
            check_query(&[], OWN, TO, FROM),
            Err(QueryProblem::EmptyRange)
        );
        assert_eq!(
            check_query(&[], OWN, FROM, FROM + MAX_FREE_BUSY_SECONDS + 1),
            Err(QueryProblem::RangeTooLong)
        );
        let many: Vec<String> = (0..=MAX_FREE_BUSY_PEOPLE)
            .map(|i| format!("p{i}@example.org"))
            .collect();
        assert_eq!(
            check_query(&many, OWN, FROM, TO),
            Err(QueryProblem::TooManyPeople)
        );
        assert_eq!(
            check_query(
                &people(&["lee@example.org", "not an address"]),
                OWN,
                FROM,
                TO
            ),
            Err(QueryProblem::NotAnAddress(1))
        );
        // A line break could add a line to the request: refused.
        assert_eq!(
            check_query(&people(&["lee@example.org\r\nSUMMARY:x"]), OWN, FROM, TO),
            Err(QueryProblem::NotAnAddress(0))
        );
        // Each once, the account's own left out, trimmed.
        assert_eq!(
            check_query(
                &people(&[
                    " lee@example.org",
                    "LEE@example.org",
                    "Ada@Example.org",
                    "sam@example.org"
                ]),
                OWN,
                FROM,
                TO
            ),
            Ok(people(&["lee@example.org", "sam@example.org"]))
        );
    }

    #[test]
    fn request_fields_are_checked_with_codes() {
        let codes = |p: Option<&[String]>, f: Option<i64>, t: Option<i64>| {
            check_fields(p, f, t)
                .err()
                .unwrap_or_default()
                .into_iter()
                .map(|(field, code, _)| (field, code))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            codes(None, None, None),
            vec![
                ("people", "required"),
                ("from", "required"),
                ("to", "required")
            ]
        );
        let bad = people(&["x"]);
        assert_eq!(
            codes(Some(&bad), Some(TO), Some(FROM)),
            vec![("people", "invalid_address"), ("to", "invalid")]
        );
        assert_eq!(
            codes(Some(&[]), Some(-5), Some(FROM)),
            vec![("to", "invalid")]
        );
        assert_eq!(
            codes(
                Some(&[]),
                Some(FROM),
                Some(FROM + MAX_FREE_BUSY_SECONDS + 1)
            ),
            vec![("to", "too_long")]
        );
        let many: Vec<String> = (0..=MAX_FREE_BUSY_PEOPLE)
            .map(|i| format!("p{i}@example.org"))
            .collect();
        assert_eq!(
            codes(Some(&many), Some(FROM), Some(TO)),
            vec![("people", "too_many")]
        );
        assert!(check_fields(Some(&people(&["lee@example.org"])), Some(FROM), Some(TO)).is_ok());
    }

    #[test]
    fn only_the_own_domain_is_on_the_own_server() {
        assert!(on_own_server("lee@example.org", OWN));
        assert!(on_own_server("Lee@EXAMPLE.org", OWN));
        assert!(!on_own_server("mira@harbour-hall.example.org", OWN));
        assert!(!on_own_server("mira@example.org.evil.test", OWN));
        assert!(!on_own_server("no-domain", OWN));
    }

    #[test]
    fn the_request_names_only_the_people_asked() {
        let body = request_body(
            "uid-1",
            FROM,
            OWN,
            &people(&[OWN, "lee@example.org"]),
            FROM,
            TO,
        );
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("METHOD:REQUEST\r\nBEGIN:VFREEBUSY\r\n"));
        assert!(text.contains("ORGANIZER:mailto:ada@example.org\r\n"));
        assert!(text.contains("ATTENDEE:mailto:ada@example.org\r\n"));
        assert!(text.contains("ATTENDEE:mailto:lee@example.org\r\n"));
        assert!(text.contains("DTSTART:20261203T000000Z\r\nDTEND:20261204T000000Z\r\n"));
        assert_eq!(text.matches("ATTENDEE").count(), 2);
        for line in text.split("\r\n") {
            assert!(line.len() <= 75);
        }
        // A long address is folded, never cut.
        let long = format!("{}@example.org", "a".repeat(80));
        let text = String::from_utf8(request_body(
            "u",
            FROM,
            OWN,
            std::slice::from_ref(&long),
            FROM,
            TO,
        ))
        .unwrap();
        let unfolded = text.replace("\r\n ", "");
        assert!(unfolded.contains(&format!("ATTENDEE:mailto:{long}\r\n")));
    }

    #[test]
    fn only_busy_times_are_read_never_anything_else() {
        let data = reply(
            "SUMMARY:Secret Board Meeting\r\nLOCATION:Room 42\r\nDESCRIPTION:Layoffs\r\n\
             COMMENT:Private\r\nATTENDEE;CN=Hidden Person:mailto:hidden@example.org\r\n\
             X-TITLE:Secret Title\r\n\
             FREEBUSY;FBTYPE=BUSY:20261203T090000Z/20261203T100000Z,20261203T110000Z/PT1H\r\n\
             FREEBUSY;FBTYPE=BUSY-TENTATIVE:20261203T150000Z/20261203T160000Z\r\n\
             FREEBUSY;FBTYPE=BUSY-UNAVAILABLE:20261203T170000Z/20261203T190000Z\r\n\
             FREEBUSY;FBTYPE=FREE:20261203T120000Z/20261203T130000Z\r\n\
             FREEBUSY:20261203T130000Z/20261203T143000Z\r\n",
        );
        let body = answer(&response("lee@example.org", "2.0;Success", &data));
        let asked = people(&["lee@example.org"]);
        let read = read_answer(&body, &asked, FROM, TO).unwrap();
        let Answer::Known { busy, truncated } = read.get("lee@example.org").unwrap() else {
            panic!("not known");
        };
        assert!(!truncated);
        let h = |n: i64| FROM + n * 3600;
        assert_eq!(
            busy.iter()
                .map(|p| (p.start, p.end, p.kind))
                .collect::<Vec<_>>(),
            vec![
                (h(9), h(10), BusyKind::Busy),
                (h(11), h(12), BusyKind::Busy),
                (h(13), h(14) + 1800, BusyKind::Busy),
                (h(15), h(16), BusyKind::Tentative),
                (h(17), h(19), BusyKind::Away),
            ]
        );
        // Nothing but times and kinds can reach a client.
        let rows = rows(OWN, &asked, Some(read));
        let json = serde_json::to_string(&rows).unwrap();
        for secret in [
            "Secret", "Room 42", "Layoffs", "Private", "Hidden", "hidden@",
        ] {
            assert!(!json.contains(secret), "{secret} leaked: {json}");
        }
    }

    #[test]
    fn times_are_clipped_and_odd_values_left_out() {
        let data = reply(
            "FREEBUSY:20261202T230000Z/20261203T010000Z\r\n\
             FREEBUSY:20261203T230000Z/P1D\r\n\
             FREEBUSY;TZID=Europe/Berlin:20261203T090000/20261203T100000\r\n\
             FREEBUSY:20261203T100000Z/20261203T090000Z\r\n\
             FREEBUSY:garbage\r\n\
             FREEBUSY:20271203T100000Z/20271203T110000Z\r\n",
        );
        let body = answer(&response("lee@example.org", "2.0;Success", &data));
        let read = read_answer(&body, &people(&["lee@example.org"]), FROM, TO).unwrap();
        let Answer::Known { busy, .. } = read.get("lee@example.org").unwrap() else {
            panic!("not known");
        };
        assert_eq!(
            busy.iter().map(|p| (p.start, p.end)).collect::<Vec<_>>(),
            vec![(FROM, FROM + 3600), (TO - 3600, TO)]
        );
    }

    #[test]
    fn people_not_answered_or_not_asked() {
        let ok = reply("FREEBUSY:20261203T090000Z/20261203T100000Z\r\n");
        let body = answer(&format!(
            "{}{}{}{}",
            response("lee@example.org", "3.7;Invalid calendar user", &ok),
            response("sam@example.org", "2.0;Success", "not a calendar"),
            // Never asked: ignored, whatever it says.
            response("eve@example.org", "2.0;Success", &ok),
            // The address as the element's own text (an older draft).
            "<C:response><C:recipient>mailto:kim@example.org</C:recipient>\
             <C:request-status>2.0;Success</C:request-status>\
             <C:calendar-data>BEGIN:VCALENDAR\r\nBEGIN:VFREEBUSY\r\nEND:VFREEBUSY\r\nEND:VCALENDAR\r\n\
             </C:calendar-data></C:response>",
        ));
        let asked = people(&[
            "lee@example.org",
            "sam@example.org",
            "kim@example.org",
            "max@example.org",
        ]);
        let read = read_answer(&body, &asked, FROM, TO).unwrap();
        assert_eq!(read.get("lee@example.org"), Some(&Answer::NotKnown));
        assert_eq!(read.get("sam@example.org"), Some(&Answer::NotKnown));
        assert_eq!(
            read.get("kim@example.org"),
            Some(&Answer::Known {
                busy: Vec::new(),
                truncated: false
            })
        );
        assert!(!read.contains_key("eve@example.org"));
        let rows = rows(OWN, &asked, Some(read));
        let states: Vec<(&str, PersonState)> =
            rows.iter().map(|r| (r.address.as_str(), r.state)).collect();
        assert_eq!(
            states,
            vec![
                (OWN, PersonState::NotKnown),
                ("lee@example.org", PersonState::NotKnown),
                ("sam@example.org", PersonState::NotKnown),
                ("kim@example.org", PersonState::Known),
                ("max@example.org", PersonState::NotKnown),
            ]
        );
        assert!(rows[0].you);
    }

    #[test]
    fn outside_people_are_never_known() {
        let asked = people(&["lee@example.org", "mira@harbour-hall.example.org"]);
        // Even an answer naming the outside person changes nothing.
        let ok = reply("FREEBUSY:20261203T090000Z/20261203T100000Z\r\n");
        let body = answer(&response(
            "mira@harbour-hall.example.org",
            "2.0;Success",
            &ok,
        ));
        let read = read_answer(&body, &asked, FROM, TO).unwrap();
        let rows = rows(OWN, &asked, Some(read));
        assert_eq!(rows[2].state, PersonState::Outside);
        assert_eq!(rows[2].busy, Vec::new());
    }

    #[test]
    fn answers_that_are_not_schedule_responses_are_not_read() {
        let asked = people(&["lee@example.org"]);
        assert!(read_answer(b"<html>no</html>", &asked, FROM, TO).is_none());
        assert!(read_answer(b"", &asked, FROM, TO).is_none());
        assert!(read_answer(
            b"<?xml version=\"1.0\"?><!DOCTYPE x [<!ENTITY a \"b\">]><x/>",
            &asked,
            FROM,
            TO
        )
        .is_none());
    }

    #[test]
    fn busy_times_are_capped_per_person() {
        let mut lines = String::new();
        for i in 0..(MAX_BUSY_PERIODS + 5) {
            let s = FROM + i64::try_from(i).unwrap() * 60;
            lines.push_str("FREEBUSY:");
            lines.push_str(&crate::dav::xml::ical_utc(s));
            lines.push_str("/PT1M\r\n");
        }
        let body = answer(&response("lee@example.org", "2.0", &reply(&lines)));
        let read = read_answer(&body, &people(&["lee@example.org"]), FROM, TO).unwrap();
        let Answer::Known { busy, truncated } = read.get("lee@example.org").unwrap() else {
            panic!("not known");
        };
        assert_eq!(busy.len(), MAX_BUSY_PERIODS);
        assert!(truncated);
    }

    #[test]
    fn a_person_cut_off_by_the_answer_budget_is_not_known() {
        // The first person uses the whole budget; the second has busy
        // times the budget leaves unread: not known, never free.
        let mut lines = String::new();
        for i in 0..MAX_ANSWER_PERIODS {
            let s = FROM + i64::try_from(i % 1440).unwrap() * 60;
            lines.push_str("FREEBUSY:");
            lines.push_str(&crate::dav::xml::ical_utc(s));
            lines.push_str("/PT1M\r\n");
        }
        let late = reply("FREEBUSY:20261203T090000Z/20261203T100000Z\r\n");
        let body = answer(&format!(
            "{}{}",
            response("lee@example.org", "2.0", &reply(&lines)),
            response("sam@example.org", "2.0", &late),
        ));
        let asked = people(&["lee@example.org", "sam@example.org"]);
        let read = read_answer(&body, &asked, FROM, TO).unwrap();
        assert!(matches!(
            read.get("lee@example.org"),
            Some(Answer::Known {
                truncated: true,
                ..
            })
        ));
        assert_eq!(read.get("sam@example.org"), Some(&Answer::NotKnown));
        let rows = rows(OWN, &asked, Some(read));
        assert_eq!(rows[2].state, PersonState::NotKnown);
    }

    #[test]
    fn addresses_with_letters_beyond_ascii_never_panic() {
        // Byte 7 of each falls inside a letter.
        let odd = "почта@example.org";
        let own = "анна@example.org";
        assert_eq!(address_key(odd), odd);
        assert_eq!(address_key("mailto:ПОЧТА@example.org"), odd);
        assert_eq!(address_key("aaaaaaé@example.org"), "aaaaaaé@example.org");
        // As a person.
        assert_eq!(
            check_query(&people(&[odd]), OWN, FROM, TO),
            Ok(people(&[odd]))
        );
        // As the account's own address.
        assert_eq!(
            check_query(&people(&["lee@example.org"]), own, FROM, TO),
            Ok(people(&["lee@example.org"]))
        );
        // As a recipient in the server's answer.
        let ok = reply("FREEBUSY:20261203T090000Z/20261203T100000Z\r\n");
        let body = answer(&format!(
            "{}<C:response><C:recipient>éééé@example.org</C:recipient>\
             <C:request-status>2.0</C:request-status>\
             <C:calendar-data>{ok}</C:calendar-data></C:response>{}",
            response("ПОЧТА@example.org", "2.0", &ok),
            response(own, "2.0", &ok),
        ));
        let asked = people(&[own, odd]);
        let read = read_answer(&body, &asked, FROM, TO).unwrap();
        assert!(matches!(read.get(odd), Some(Answer::Known { .. })));
        let rows = rows(own, &people(&[odd]), Some(read));
        assert_eq!(rows[0].state, PersonState::Known);
        assert_eq!(rows[1].state, PersonState::Known);
        // The domain compares without case beyond ASCII too.
        assert!(on_own_server("x@EXÄMPLE.org", "y@exämple.org"));
    }
}
