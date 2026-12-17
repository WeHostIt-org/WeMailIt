//! Invitations (Calendar round three): the calendar parts of a mail (iMIP,
//! RFC 6047) read as iTIP (RFC 5546) requests, cancellations and replies,
//! and the items and answers WeMailIt writes from them.
//!
//! Invitations are hostile input:
//!
//! - **Read only on the blocking pool** (the engine runs every function here
//!   under `catch_unwind`), capped: at most [`MAX_PARTS`] parts of at most
//!   [`MAX_PART_BYTES`] each, read with the item readers' own caps.
//! - **Nothing is acted on here.** These functions only read and write text;
//!   the engine decides (the sender, the organizer, the version) and only on
//!   the person's explicit action.
//! - **What is stored is the invitation's text, cleaned**: one `UID`'s
//!   `VEVENT`s and the `VTIMEZONE`s, no `METHOD`, no other components and
//!   **no `VALARM`** (the sender's reminders are never kept: RFC 5546 lets an
//!   attendee drop them, and a mail alarm could have the calendar server
//!   write to addresses the sender chose); every other line is kept as it is
//!   (properties WeMailIt does not know included). Nothing in it is fetched
//!   or opened.
//! - **The person's answer is the person's**: the stored item always says
//!   `NEEDS-ACTION` for the account until the person answers, whatever the
//!   invitation's own line for them says.
//! - **An answer** is a new `METHOD:REPLY` object made from scratch with only
//!   what RFC 5546 3.2.3 needs (`UID`, `SEQUENCE`, `DTSTAMP`, `ORGANIZER`,
//!   the one `ATTENDEE`, the times and `RECURRENCE-ID` of the event answered,
//!   `SUMMARY`, `COMMENT`); addresses are checked, text escaped, lines
//!   folded.
//!
//! # Needs A Real SOGo Test
//!
//! Who sends what rests on four assumptions about SOGo that the fakes cannot
//! settle (`docs/development.md`, "Needs A Real SOGo Test", has the steps to
//! check each with two mailboxes). Every place that relies on one names the
//! constant here:
//!
//! - [`SOGO_HONOURS_CLIENT_AGENT`]: `SCHEDULE-AGENT=CLIENT` on the
//!   `ORGANIZER` of an attendee's copy keeps SOGo from sending that
//!   attendee's answers (WeMailIt sends them).
//! - [`SOGO_HONOURS_NONE_AGENT`]: `SCHEDULE-AGENT=NONE` on attendees, written
//!   just before a delete, keeps SOGo from sending them a cancellation.
//! - [`SOGO_HONOURS_SCHEDULE_REPLY`]: the `Schedule-Reply: T` / `F` header of
//!   an attendee's delete decides whether SOGo sends the organizer a decline.
//! - [`SCHEDULE_INBOX_READ`]: WeMailIt does not read the RFC 6638 schedule
//!   inbox; invitations come only from mail.

use mail_parser::MessageParser;

use super::edit::{
    address, attendee_address_ok, escape, fold, is_own, property_line, vtimezone, with_params, Doc,
    Edit, NotEditable, Written, PRODID,
};
use super::event::{day_text, event_key, index_rows, moment, occurrences, Indexed, Kind, Zones};
use super::ical::{self, unescape_text, Component};
use super::MAX_SUMMARY_CHARS;
use crate::contacts::vcard::{clean_line, clean_multiline};

/// Assumed, not tested against SOGo: `SCHEDULE-AGENT=CLIENT` on the
/// `ORGANIZER` of an attendee copy stops SOGo sending answers for it.
pub const SOGO_HONOURS_CLIENT_AGENT: bool = true;
/// Assumed, not tested against SOGo: `SCHEDULE-AGENT=NONE` on attendees
/// before a `DELETE` stops SOGo sending them a cancellation.
pub const SOGO_HONOURS_NONE_AGENT: bool = true;
/// Assumed, not tested against SOGo: `Schedule-Reply: T` / `F` on an
/// attendee's `DELETE` decides whether SOGo tells the organizer.
pub const SOGO_HONOURS_SCHEDULE_REPLY: bool = true;
/// Not built: the RFC 6638 schedule inbox is never read (invitations come
/// from mail only).
pub const SCHEDULE_INBOX_READ: bool = false;

/// Most calendar parts of one mail read.
pub const MAX_PARTS: usize = 4;
/// Largest calendar part read (decoded).
pub const MAX_PART_BYTES: usize = 512 * 1024;
/// Longest comment sent with an answer.
pub const MAX_COMMENT_CHARS: usize = 500;

/// An invitation's method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// An invitation or an update (`REQUEST`).
    Request,
    /// A cancellation (`CANCEL`).
    Cancel,
    /// An answer to the account's invitation (`REPLY`).
    Reply,
}

impl Method {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Cancel => "cancel",
            Self::Reply => "reply",
        }
    }
}

/// One person of an invitation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitee {
    /// The address, lower case.
    pub address: String,
    /// The name given (`CN`, cleaned).
    pub name: Option<String>,
    /// The answer, upper case (`ACCEPTED`, `NEEDS-ACTION` …).
    pub answer: String,
}

/// A calendar part read.
#[derive(Debug, Clone)]
pub(crate) struct Invitation {
    /// What it asks.
    pub method: Method,
    /// The key of its main event (the series' when it holds one).
    pub key: String,
    /// The main event's `UID`.
    pub uid: String,
    /// About one day of a series only (`RECURRENCE-ID`, no series).
    pub occurrence: bool,
    /// `SEQUENCE` of the main event.
    pub sequence: i64,
    /// `DTSTAMP` of the main event (Unix seconds).
    pub stamp: Option<i64>,
    /// The organizer.
    pub organizer: Option<Invitee>,
    /// Every `VEVENT` names the same organizer as the main one (a changed
    /// day naming another is refused).
    pub organizers_agree: bool,
    /// The people invited (at most [`super::MAX_ATTENDEES`], for the card).
    pub attendees: Vec<Invitee>,
    /// Every `ATTENDEE` line's address (lower case) and answer, however
    /// many: who the invitation is addressed to is found among all of them.
    pub everyone: Vec<(String, String)>,
    /// The `ATTENDEE`s that are groups (`CUTYPE=GROUP`: a list), lower
    /// case, at most a few.
    pub groups: Vec<String>,
    /// How many people are invited in all.
    pub attendee_count: usize,
    /// The title (cleaned text).
    pub summary: String,
    /// The place (cleaned text).
    pub location: String,
    /// The main event as the index reads it (times); `None` for a reply or
    /// a cancellation without `DTSTART` (RFC 5546 makes it optional there).
    pub indexed: Option<Indexed>,
    /// `REQUEST`: the item WeMailIt would store (cleaned).
    pub item: Option<Vec<u8>>,
}

/// The decoded calendar parts of a whole mail (`text/calendar`, or
/// `application/ics`), at most [`MAX_PARTS`] of at most [`MAX_PART_BYTES`].
pub fn calendar_parts(raw: &[u8]) -> Vec<Vec<u8>> {
    let Some(message) = MessageParser::new().parse(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for part in message.parts().take(500) {
        let Some(ct) = part.content_type() else {
            continue;
        };
        let main = ct.ctype().to_ascii_lowercase();
        let sub = ct.subtype().unwrap_or_default().to_ascii_lowercase();
        let calendar = (main == "text" && sub == "calendar")
            || (main == "application" && (sub == "ics" || sub == "calendar"));
        if !calendar || part.decoded_len() > MAX_PART_BYTES {
            continue;
        }
        let data = part.decoded();
        if data.len() > MAX_PART_BYTES || data.is_empty() {
            continue;
        }
        out.push(data.to_vec());
        if out.len() >= MAX_PARTS {
            break;
        }
    }
    out
}

/// The first part of `parts` that reads as an invitation.
pub(crate) fn first_invitation(parts: &[Vec<u8>], now: i64) -> Option<Invitation> {
    parts.iter().find_map(|p| read(p, now))
}

/// Whether a mail holds a calendar part WeMailIt reads as an invitation
/// (the message view's `hasInvitation`).
pub fn has_invitation(raw: &[u8]) -> bool {
    first_invitation(&calendar_parts(raw), 0).is_some()
}

/// `DTSTAMP`-style UTC time (`YYYYMMDDTHHMMSSZ`) as Unix seconds.
fn utc_seconds(value: &str) -> Option<i64> {
    match super::time::parse_date_time(value.trim())? {
        (t, true) => Some(t),
        (_, false) => None,
    }
}

fn invitee(p: &ical::Property) -> Option<Invitee> {
    let a = address(p).to_lowercase();
    if !attendee_address_ok(&a) {
        return None;
    }
    Some(Invitee {
        address: a,
        name: p
            .param("CN")
            .map(|n| clean_line(n, 200))
            .filter(|n| !n.is_empty()),
        answer: answer_param(p),
    })
}

fn answer_param(p: &ical::Property) -> String {
    p.param("PARTSTAT")
        .unwrap_or("NEEDS-ACTION")
        .trim()
        .to_ascii_uppercase()
}

fn sequence_of(c: &Component) -> i64 {
    c.first("SEQUENCE")
        .and_then(|p| p.value.trim().parse::<i64>().ok())
        .unwrap_or(0)
        .max(0)
}

fn text_of(c: &Component, name: &str) -> String {
    c.first(name).map_or_else(String::new, |p| {
        clean_line(&unescape_text(&p.value), MAX_SUMMARY_CHARS)
    })
}

/// Reads one calendar part as an invitation (`None`: not one WeMailIt
/// reads: no `METHOD` it knows, no event, several `UID`s, too large, a
/// request without times); `now` stamps the item it would store.
pub(crate) fn read(part: &[u8], now: i64) -> Option<Invitation> {
    if part.len() > MAX_PART_BYTES {
        return None;
    }
    let cal = ical::parse(part).ok()?;
    let method = match cal
        .first("METHOD")?
        .value
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "REQUEST" => Method::Request,
        "CANCEL" => Method::Cancel,
        "REPLY" => Method::Reply,
        _ => return None,
    };
    let events: Vec<&Component> = cal.children.iter().filter(|c| c.name == "VEVENT").collect();
    let uid = events.first()?.first("UID")?.value.trim().to_owned();
    if uid.is_empty()
        || uid.len() > 1024
        || events
            .iter()
            .any(|e| e.first("UID").map(|p| p.value.trim()) != Some(uid.as_str()))
    {
        return None;
    }
    let main = events
        .iter()
        .find(|e| e.first("RECURRENCE-ID").is_none())
        .or_else(|| events.first())?;
    let rid = main.first("RECURRENCE-ID");
    let key = event_key(Some(&uid), rid);
    // The times as the index reads them; a reply or a cancellation may
    // leave them out (RFC 5546 3.2.3, 3.2.5).
    let indexed: Option<Indexed> = index_rows(part).ok().and_then(|rows| {
        rows.iter()
            .find(|r| r.key == key)
            .and_then(|row| serde_json::from_str(&row.data).ok())
    });
    if method == Method::Request && indexed.is_none() {
        return None;
    }
    let organizer = main.first("ORGANIZER").and_then(invitee);
    let organizer_of = |e: &Component| e.first("ORGANIZER").map(|p| address(p).to_lowercase());
    let main_organizer = organizer_of(main);
    // One organizer for every event, each naming it once (review L7: only
    // the first of two `ORGANIZER` lines would be checked and marked).
    let organizers_agree = events
        .iter()
        .all(|e| organizer_of(e) == main_organizer && e.all("ORGANIZER").count() <= 1);
    let mut attendees = Vec::new();
    let mut everyone = Vec::new();
    let mut groups = Vec::new();
    for p in main.all("ATTENDEE") {
        everyone.push((address(p).to_lowercase(), answer_param(p)));
        if groups.len() < 4
            && p.param("CUTYPE")
                .is_some_and(|c| c.trim().eq_ignore_ascii_case("GROUP"))
        {
            groups.push(address(p).to_lowercase());
        }
        if attendees.len() < super::MAX_ATTENDEES {
            if let Some(i) = invitee(p) {
                attendees.push(i);
            }
        }
    }
    let item = if method == Method::Request {
        cleaned_item(part, now).ok()
    } else {
        None
    };
    Some(Invitation {
        method,
        key,
        uid,
        occurrence: rid.is_some(),
        sequence: sequence_of(main),
        stamp: main.first("DTSTAMP").and_then(|p| utc_seconds(&p.value)),
        organizer,
        organizers_agree,
        attendee_count: everyone.len(),
        attendees,
        everyone,
        groups,
        summary: text_of(main, "SUMMARY"),
        location: text_of(main, "LOCATION"),
        indexed,
        item,
    })
}

/// Times of an index reading: start, end, all day, first day, day after.
/// All-day events give their days as dates (`YYYY-MM-DD`): the start and
/// end seconds are UTC midnights, never to be shown as a local time.
pub(crate) fn times_of(ev: &Indexed) -> (i64, i64, bool, Option<String>, Option<String>) {
    let (occ, _) = occurrences(
        &Indexed {
            rule: None,
            rdates: Vec::new(),
            exdates: Vec::new(),
            exdate_days: Vec::new(),
            overridden: Vec::new(),
            ..ev.clone()
        },
        i64::MIN / 4,
        i64::MAX / 4,
        &jiff::tz::TimeZone::UTC,
        1,
    );
    let first = occ.first();
    (
        first.map_or(ev.start, |o| o.start),
        first.map_or(ev.start, |o| o.end),
        first.is_some_and(|o| o.days.is_some()),
        first.and_then(|o| o.days).map(|d| day_text(d.0)),
        first.and_then(|o| o.days).map(|d| day_text(d.1)),
    )
}

/// Whether the invitation `(sequence, stamp)` is newer than the stored
/// copy's (RFC 5546 2.1.5: a higher `SEQUENCE`, or the same and a later
/// `DTSTAMP`).
pub fn is_newer(invite: (i64, Option<i64>), copy: (i64, Option<i64>)) -> bool {
    invite.0 > copy.0
        || (invite.0 == copy.0 && matches!((invite.1, copy.1), (Some(a), Some(b)) if a > b))
}

/// Whether a cancellation `(sequence, stamp)` still applies to the stored
/// copy: a higher `SEQUENCE`, or the same and a `DTSTAMP` not older than
/// the copy's (an old cancellation never removes a later invitation).
pub fn cancel_applies(cancel: (i64, Option<i64>), copy: (i64, Option<i64>)) -> bool {
    cancel.0 > copy.0
        || (cancel.0 == copy.0
            && match (cancel.1, copy.1) {
                (Some(a), Some(b)) => a >= b,
                (_, None) => true,
                (None, Some(_)) => false,
            })
}

/// The `SEQUENCE` and `DTSTAMP` of the event with key `key` of `raw`.
pub fn version_of(raw: &[u8], key: &str) -> Option<(i64, Option<i64>)> {
    let cal = ical::parse(raw).ok()?;
    let v = cal.children.iter().find(|c| {
        c.name == "VEVENT"
            && event_key(
                c.first("UID").map(|p| p.value.trim()),
                c.first("RECURRENCE-ID"),
            ) == key
    })?;
    Some((
        sequence_of(v),
        v.first("DTSTAMP").and_then(|p| utc_seconds(&p.value)),
    ))
}

/// The invitation's text as an item to store: its one `UID`'s `VEVENT`s
/// (without their `VALARM`s) and the `VTIMEZONE`s, no `METHOD`, nothing
/// else; `VERSION`, `PRODID` and `DTSTAMP` added when missing; checked to
/// read as events.
///
/// # Errors
///
/// [`NotEditable::Unreadable`] when it does not read; [`NotEditable::TooLarge`].
pub fn cleaned_item(part: &[u8], now: i64) -> Result<Vec<u8>, NotEditable> {
    let mut doc = Doc::parse(part)?;
    for i in doc.props(0, "METHOD") {
        doc.set(i, Edit::Remove);
    }
    let top: Vec<usize> = (0..doc.comps.len())
        .filter(|c| doc.comps.get(*c).is_some_and(|x| x.parent == Some(0)))
        .collect();
    for c in top {
        let name = doc
            .comps
            .get(c)
            .map_or_else(String::new, |x| x.name.clone());
        if name != "VEVENT" && name != "VTIMEZONE" {
            doc.remove_comp(c);
        }
    }
    for c in doc.events() {
        for a in doc.children(c, "VALARM") {
            doc.remove_comp(a);
        }
    }
    if doc.first(0, "VERSION").is_none() {
        doc.set_or_add(0, "VERSION", "2.0");
    }
    if doc.first(0, "PRODID").is_none() {
        doc.set_or_add(0, "PRODID", PRODID);
    }
    for c in doc.events() {
        if doc.first(c, "DTSTAMP").is_none() {
            doc.set_or_add(c, "DTSTAMP", &crate::dav::xml::ical_utc(now));
        }
    }
    let out = doc.render();
    if out.len() > super::write::MAX_EVENT_ITEM_BYTES {
        return Err(NotEditable::TooLarge);
    }
    // Security recheck N1: lines WeMailIt does not read (a grouped name, a
    // lone CR, a component nested in an event) are never stored, so no copy
    // made from the item can carry them.
    if !super::file::reads_one_way(&out) {
        return Err(NotEditable::Unreadable);
    }
    index_rows(&out).map_err(|_| NotEditable::Unreadable)?;
    Ok(out)
}

/// Item `raw` with the account's answer set: in every event, the
/// `ATTENDEE` that is `own` gets `PARTSTAT=answer` (one is added when none
/// is: "You Answer As"; `NEEDS-ACTION` also asks `RSVP=TRUE`); with
/// `client`, the `ORGANIZER` gets `SCHEDULE-AGENT=CLIENT` (WeMailIt sends
/// the answers from now on, RFC 6638 7.1, so the server never also does:
/// [`SOGO_HONOURS_CLIENT_AGENT`]). Every other line is kept.
///
/// # Errors
///
/// Why it cannot be written.
pub fn with_answer(
    raw: &[u8],
    own: &str,
    answer: &str,
    client: bool,
) -> Result<Vec<u8>, NotEditable> {
    with_answer_of(raw, own, answer, client, true)
}

/// [`with_answer`]; with `add` false, an event that does not name `own` is
/// left without it (Meetings D2: the account is never added to a day the
/// organizer left it out of). With `add`, the account is added only to the
/// main event (the one without `RECURRENCE-ID`; every event when there is
/// none, as in an invitation to one day): a changed day that does not name
/// it stays without it (recheck, L6 residual).
///
/// # Errors
///
/// Why it cannot be written.
pub fn with_answer_of(
    raw: &[u8],
    own: &str,
    answer: &str,
    client: bool,
    add: bool,
) -> Result<Vec<u8>, NotEditable> {
    let mut doc = Doc::parse(raw)?;
    let asks = answer == "NEEDS-ACTION";
    let has_main = doc
        .events()
        .into_iter()
        .any(|c| doc.first(c, "RECURRENCE-ID").is_none());
    for c in doc.events() {
        let add = add && (!has_main || doc.first(c, "RECURRENCE-ID").is_none());
        let mine: Vec<usize> = doc
            .props(c, "ATTENDEE")
            .into_iter()
            .filter(|i| doc.prop(*i).is_some_and(|p| is_own(p, own)))
            .collect();
        if mine.is_empty() && add {
            if let Some(at) = doc.property_slot(c) {
                let rsvp = if asks { ";RSVP=TRUE" } else { "" };
                doc.insert_before(
                    at,
                    Written::Line(format!(
                        "ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT={answer}{rsvp}:mailto:{}",
                        own.trim()
                    )),
                );
            }
        }
        for i in mine {
            if let Some(p) = doc.prop(i).cloned() {
                let line = if asks {
                    property_line(&with_params(
                        &p,
                        &[("PARTSTAT", answer), ("RSVP", "TRUE")],
                        &[],
                    ))
                } else {
                    property_line(&with_params(&p, &[("PARTSTAT", answer)], &["RSVP"]))
                };
                doc.set(i, Edit::Replace(line));
            }
        }
        if client {
            if let Some(i) = doc.first(c, "ORGANIZER") {
                if let Some(p) = doc.prop(i).cloned() {
                    let line =
                        property_line(&with_params(&p, &[("SCHEDULE-AGENT", "CLIENT")], &[]));
                    doc.set(i, Edit::Replace(line));
                }
            }
        }
    }
    let out = doc.render();
    if out.len() > super::write::MAX_EVENT_ITEM_BYTES {
        return Err(NotEditable::TooLarge);
    }
    index_rows(&out).map_err(|_| NotEditable::Unreadable)?;
    Ok(out)
}

/// Item `raw` with nobody told of what happens to it next: every
/// `ATTENDEE` other than `own` gets `SCHEDULE-AGENT=NONE` (RFC 6638 7.1), so
/// the calendar server sends no cancellation when it is then deleted
/// ([`SOGO_HONOURS_NONE_AGENT`]).
///
/// # Errors
///
/// Why it cannot be written.
pub fn without_scheduling(raw: &[u8], own: &str) -> Result<Vec<u8>, NotEditable> {
    let mut doc = Doc::parse(raw)?;
    for c in doc.events() {
        for i in doc.props(c, "ATTENDEE") {
            if let Some(p) = doc.prop(i).cloned() {
                if !is_own(&p, own) {
                    let line = property_line(&with_params(&p, &[("SCHEDULE-AGENT", "NONE")], &[]));
                    doc.set(i, Edit::Replace(line));
                }
            }
        }
    }
    Ok(doc.render())
}

/// An answer to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The `METHOD:REPLY` object.
    pub text: String,
    /// Where it goes: the organizer in the item.
    pub organizer: String,
    /// The organizer's name, when given.
    pub organizer_name: Option<String>,
    /// The event's title (cleaned), for the mail's subject.
    pub summary: String,
}

/// The `DTSTART` / `DTEND` lines of a reply: UTC times, or dates for an
/// all-day event.
fn reply_times(ev: &Indexed) -> Vec<String> {
    let (start, end, all_day, start_date, end_date) = times_of(ev);
    if all_day {
        let date = |d: Option<String>| d.map(|d| d.replace('-', ""));
        match (date(start_date), date(end_date)) {
            (Some(s), Some(e)) => vec![
                format!("DTSTART;VALUE=DATE:{s}"),
                format!("DTEND;VALUE=DATE:{e}"),
            ],
            _ => Vec::new(),
        }
    } else {
        vec![
            format!("DTSTART:{}", crate::dav::xml::ical_utc(start)),
            format!("DTEND:{}", crate::dav::xml::ical_utc(end.max(start))),
        ]
    }
}

/// The `RECURRENCE-ID` line (and the `VTIMEZONE` it needs) of a reply
/// about one day: as written when it names no zone or a zone WeMailIt can
/// describe, else as UTC.
fn reply_recurrence(cal: &Component, rid: &ical::Property) -> (Option<String>, Vec<String>) {
    let value = rid.value.trim();
    if value.chars().any(|c| !(c.is_ascii_alphanumeric())) {
        return (None, Vec::new());
    }
    let Some(tzid) = rid.param("TZID") else {
        let line = if rid
            .param("VALUE")
            .is_some_and(|v| v.eq_ignore_ascii_case("DATE"))
            || value.len() == 8
        {
            format!("RECURRENCE-ID;VALUE=DATE:{value}")
        } else {
            format!("RECURRENCE-ID:{value}")
        };
        return (Some(line), Vec::new());
    };
    let year = value.get(..4).and_then(|y| y.parse().ok()).unwrap_or(2026);
    if tzid
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/_-+".contains(c))
    {
        if let Some(zone) = vtimezone(tzid, year) {
            return (Some(format!("RECURRENCE-ID;TZID={tzid}:{value}")), zone);
        }
    }
    let zones = Zones::new(
        cal.children
            .iter()
            .filter(|c| c.name == "VTIMEZONE")
            .take(50)
            .collect(),
    );
    match moment(rid, &zones) {
        Some(m) if m.kind == Kind::Date => (
            Some(format!("RECURRENCE-ID;VALUE=DATE:{value}")),
            Vec::new(),
        ),
        Some(m) => (
            Some(format!(
                "RECURRENCE-ID:{}",
                crate::dav::xml::ical_utc(m.instant_or_local())
            )),
            Vec::new(),
        ),
        None => (None, Vec::new()),
    }
}

/// The answer `answer` (`ACCEPTED`, `TENTATIVE`, `DECLINED`) of `own` to
/// the main event of item or invitation `raw` (RFC 5546 3.2.3), with an
/// optional comment; `now` for its `DTSTAMP`. `None` when it cannot be
/// made (no organizer with a usable address, no `UID`).
pub fn reply(
    raw: &[u8],
    own: &str,
    answer: &str,
    comment: Option<&str>,
    now: i64,
) -> Option<Reply> {
    let cal = ical::parse(raw).ok()?;
    let main = cal
        .children
        .iter()
        .filter(|c| c.name == "VEVENT")
        .find(|e| e.first("RECURRENCE-ID").is_none())
        .or_else(|| cal.children.iter().find(|c| c.name == "VEVENT"))?;
    let uid = main.first("UID")?.value.trim().to_owned();
    if uid.is_empty() || uid.chars().any(char::is_control) {
        return None;
    }
    let organizer = main.first("ORGANIZER").and_then(invitee)?;
    let own = own.trim().to_lowercase();
    if !attendee_address_ok(&own) || !matches!(answer, "ACCEPTED" | "TENTATIVE" | "DECLINED") {
        return None;
    }
    let summary = text_of(main, "SUMMARY");
    let rid = main.first("RECURRENCE-ID");
    let key = event_key(Some(&uid), rid);
    let indexed: Option<Indexed> = index_rows(raw).ok().and_then(|rows| {
        rows.iter()
            .find(|r| r.key == key)
            .and_then(|row| serde_json::from_str(&row.data).ok())
    });
    let (rid_line, zone) = match rid {
        Some(p) => reply_recurrence(&cal, p),
        None => (None, Vec::new()),
    };
    let mut lines: Vec<String> = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        format!("PRODID:{PRODID}"),
        "METHOD:REPLY".to_owned(),
    ];
    lines.extend(zone);
    lines.extend([
        "BEGIN:VEVENT".to_owned(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", crate::dav::xml::ical_utc(now)),
        format!("SEQUENCE:{}", sequence_of(main)),
    ]);
    lines.extend(rid_line);
    if let Some(ev) = &indexed {
        lines.extend(reply_times(ev));
    }
    lines.push(format!("ORGANIZER:mailto:{}", organizer.address));
    lines.push(format!("ATTENDEE;PARTSTAT={answer}:mailto:{own}"));
    if !summary.is_empty() {
        lines.push(format!("SUMMARY:{}", escape(&summary)));
    }
    if let Some(c) = comment.map(str::trim).filter(|c| !c.is_empty()) {
        lines.push(format!(
            "COMMENT:{}",
            escape(&clean_multiline(c, MAX_COMMENT_CHARS))
        ));
    }
    lines.push("END:VEVENT".to_owned());
    lines.push("END:VCALENDAR".to_owned());
    Some(Reply {
        text: lines.iter().map(|l| fold(l, "\r\n")).collect(),
        organizer: organizer.address,
        organizer_name: organizer.name,
        summary,
    })
}

/// The answer of `own` in the event with key `key` of item `raw`, upper
/// case (`None`: not among the people invited).
pub fn answer_of(raw: &[u8], key: &str, own: &str) -> Option<String> {
    super::edit::meeting_of(raw, key, own)?.answer
}

/// Whether the times of two index readings differ: the instants the first
/// time starts and ends, the kind (all day or not), the length and the
/// repeat. The zone's name alone is no change (review M4: a zone spelled
/// otherwise, for the same instants, does not move the event).
pub(crate) fn times_differ(a: &Indexed, b: &Indexed) -> bool {
    let (a_start, a_end, a_days, a_first, _) = times_of(a);
    let (b_start, b_end, b_days, b_first, _) = times_of(b);
    a_start != b_start
        || a_end != b_end
        || a_days != b_days
        || a_first != b_first
        // All day or not; a time in UTC and the same instant in a zone is no change.
        || (a.kind == super::event::Kind::Date) != (b.kind == super::event::Kind::Date)
        || a.dur_days != b.dur_days
        || a.dur_secs != b.dur_secs
        || a.rule != b.rule
        || a.rdates != b.rdates
        || a.exdates != b.exdates
}

/// The `VALARM`s of each event of `raw`, by event key, as written (the
/// person's own reminders on their copy).
fn alarms_by_key(raw: &[u8]) -> Vec<(String, Vec<u8>)> {
    let Ok(doc) = Doc::parse(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in doc.events() {
        let comp = doc.component(c);
        let key = event_key(
            comp.first("UID").map(|p| p.value.trim()),
            comp.first("RECURRENCE-ID"),
        );
        let mut bytes = Vec::new();
        for a in doc.children(c, "VALARM") {
            if let Some(x) = doc.comps.get(a) {
                for i in x.begin..=x.end {
                    bytes.extend(doc.line_bytes(i));
                }
            }
        }
        if !bytes.is_empty() {
            out.push((key, bytes));
        }
    }
    out
}

/// The stored copy `copy` updated from invitation item `item` (key `key`,
/// already without the sender's `VALARM`s): the invitation's text, with
/// the copy's own reminders kept, the account's answer of the copy kept
/// unless the times changed or the copy was not answered (then
/// `NEEDS-ACTION`, never the invitation's own line for the account), and
/// WeMailIt's answering kept when the copy had it.
///
/// # Errors
///
/// Why it cannot be written.
pub fn updated_item(
    copy: &[u8],
    item: &[u8],
    key: &str,
    own: &str,
    times_changed: bool,
) -> Result<Vec<u8>, NotEditable> {
    let facts = super::edit::meeting_of(copy, key, own).ok_or(NotEditable::Unreadable)?;
    let answer = if times_changed {
        None
    } else {
        facts
            .answer
            .filter(|a| matches!(a.as_str(), "ACCEPTED" | "TENTATIVE" | "DECLINED"))
    };
    // Recheck N5: a new version that no longer names the account does not
    // get it added back; the card and the calendar then ask Answer As again.
    let answered = with_answer_of(
        item,
        own,
        answer.as_deref().unwrap_or("NEEDS-ACTION"),
        facts.client_replies,
        false,
    )?;
    // The person's own reminders, back into the events they were on.
    let alarms = alarms_by_key(copy);
    if alarms.is_empty() {
        return Ok(answered);
    }
    let mut doc = Doc::parse(&answered)?;
    for c in doc.events() {
        let comp = doc.component(c);
        let k = event_key(
            comp.first("UID").map(|p| p.value.trim()),
            comp.first("RECURRENCE-ID"),
        );
        if let Some((_, bytes)) = alarms.iter().find(|(a, _)| *a == k) {
            if let Some(end) = doc.comps.get(c).map(|x| x.end) {
                doc.insert_before(end, Written::Raw(bytes.clone()));
            }
        }
    }
    let out = doc.render();
    if out.len() > super::write::MAX_EVENT_ITEM_BYTES {
        return Err(NotEditable::TooLarge);
    }
    index_rows(&out).map_err(|_| NotEditable::Unreadable)?;
    Ok(out)
}

#[cfg(test)]
#[path = "itip_tests.rs"]
mod tests;
