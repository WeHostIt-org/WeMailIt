//! Moving and copying an event to another calendar (calendar-next.html,
//! decisions 5 to 7): what the engine answers, how a move is done, and the
//! text work of a copy. The engine's side is `engine::calendar_transfer`.
//!
//! - **How a move is done** is decided in one place, [`move_plan`]: within
//!   one account the calendar server is asked to `MOVE` the item first
//!   ([`TRY_SERVER_MOVE`]); when it does not (any answer but success, a
//!   changed version or a missing item), an event without people is copied,
//!   the copy checked, and the original removed the way a delete removes it
//!   (a copy under Recently Deleted first). Whether `SOGo` moves items
//!   between calendars is not known yet (decision 5): this is where that
//!   choice changes after a test on a real Mailcow.
//! - **Meetings** (people invited, by the account or by someone else) move
//!   only by the server's `MOVE`, and only within one account: copying and
//!   removing one would make the calendar server send invitations and
//!   cancellations, and the people's answers go to the organizer's address
//!   (decision 6). They can be copied without people instead.
//! - **A copy is a new event** ([`copy_as_own`]): a new `UID`, no organizer,
//!   no attendees, no e-mail reminders, and a line in the notes saying where
//!   it came from when it was someone else's or had people (decision 7).
//!   It never follows later changes and is never an invitation.
//!
//! Nothing here panics on any input.

use super::edit::{escape, fold, Doc, Edit, NotEditable, Written, PRODID};
use super::write::EventEditor;
use crate::model::CalendarEventId;

/// Whether a move within one account asks the calendar server to `MOVE`
/// the item first (decision 5). Untested on a real `SOGo`: when it turns out
/// not to move items between calendars, the fallback (copy, check, remove)
/// is what happens anyway for events without people.
pub const TRY_SERVER_MOVE: bool = true;

/// Move or copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferMode {
    /// The event leaves its calendar.
    Move,
    /// A new event in the other calendar; the original stays.
    Copy,
}

impl TransferMode {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::Copy => "copy",
        }
    }

    /// From the wire name.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "move" => Some(Self::Move),
            "copy" => Some(Self::Copy),
            _ => None,
        }
    }
}

/// How a move was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveWay {
    /// The calendar server moved the item (`MOVE`).
    ServerMove,
    /// Copied, checked, then the original removed.
    CopyThenRemove,
}

impl MoveWay {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ServerMove => "server_move",
            Self::CopyThenRemove => "copy_then_remove",
        }
    }
}

/// What a move tries, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovePlan {
    /// `MOVE`; when the server does not, copy, check and remove.
    ServerMoveThenCopy,
    /// `MOVE` only (a meeting): when the server does not, nothing changes.
    ServerMoveOnly,
    /// Copy, check and remove (another account).
    CopyThenRemove,
    /// Not moved: a meeting to another account (Copy Without People).
    NotAllowed,
}

/// How a move between two calendars is done (decisions 5 and 6), the one
/// place this is decided. `same_account`: both calendars are the same
/// account's on the same server; `people`: the event is a meeting.
pub fn move_plan(same_account: bool, people: bool) -> MovePlan {
    match (same_account, people, TRY_SERVER_MOVE) {
        (true, false, true) => MovePlan::ServerMoveThenCopy,
        (true, true, true) => MovePlan::ServerMoveOnly,
        (true, false, false) | (false, false, _) => MovePlan::CopyThenRemove,
        (true, true, false) | (false, true, _) => MovePlan::NotAllowed,
    }
}

/// Why a move stopped half way (or its outcome is not known).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HalfDone {
    /// The original could not be removed (an error, or no copy could be
    /// kept under Recently Deleted).
    NotRemoved,
    /// The original changed on the server meanwhile: it was not removed.
    OriginalChanged,
    /// Removing the original got no answer.
    RemovalUnanswered,
    /// The new copy could not be read back to check it, so the original was
    /// not removed.
    NotChecked,
    /// The new copy read back is not the same as what was sent (the server
    /// left something out or changed it), so the original was not removed.
    CopyDiffers,
    /// Writing the copy got no answer.
    CopyUnanswered,
    /// The server's `MOVE` got no answer (or one that does not say).
    MoveUnanswered,
    /// The program stopped between the steps of the move.
    Interrupted,
    /// A split's original series is no longer in the calendar (deleted or
    /// moved elsewhere meanwhile); its copy is under Recently Deleted.
    OriginalGone,
}

impl HalfDone {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRemoved => "not_removed",
            Self::OriginalChanged => "original_changed",
            Self::RemovalUnanswered => "removal_unanswered",
            Self::NotChecked => "not_checked",
            Self::CopyDiffers => "copy_differs",
            Self::CopyUnanswered => "copy_unanswered",
            Self::MoveUnanswered => "move_unanswered",
            Self::Interrupted => "interrupted",
            Self::OriginalGone => "original_gone",
        }
    }

    /// From the wire name (an unknown one reads as [`Self::Interrupted`]).
    pub fn parse(text: &str) -> Self {
        match text {
            "not_removed" => Self::NotRemoved,
            "original_changed" => Self::OriginalChanged,
            "removal_unanswered" => Self::RemovalUnanswered,
            "not_checked" => Self::NotChecked,
            "copy_differs" => Self::CopyDiffers,
            "copy_unanswered" => Self::CopyUnanswered,
            "move_unanswered" => Self::MoveUnanswered,
            "original_gone" => Self::OriginalGone,
            _ => Self::Interrupted,
        }
    }
}

/// Where the event is, as far as is known (review M5): only what a read
/// of both calendars showed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// In both calendars.
    Both,
    /// Only in the new calendar (the move is done).
    TargetOnly,
    /// Only in its old calendar (nothing moved).
    SourceOnly,
    /// In neither.
    Neither,
    /// Not known (a calendar could not be read).
    Unknown,
}

impl Place {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::TargetOnly => "target_only",
            Self::SourceOnly => "source_only",
            Self::Neither => "neither",
            Self::Unknown => "unknown",
        }
    }

    /// From what a read of the old (`source`) and new (`target`) calendar
    /// showed (`None`: not known).
    pub fn of(source: Option<bool>, target: Option<bool>) -> Self {
        match (source, target) {
            (Some(true), Some(true)) => Self::Both,
            (Some(false), Some(true)) => Self::TargetOnly,
            (Some(true), Some(false)) => Self::SourceOnly,
            (Some(false), Some(false)) => Self::Neither,
            _ => Self::Unknown,
        }
    }
}

/// A move that ended half done, with an unknown outcome, or stopped
/// between its steps (review M5, M8), as shown with its choices.
#[allow(missing_docs)] // the fields say what they are
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTransfer {
    pub id: i64,
    pub account: crate::model::AccountId,
    pub from_calendar: crate::model::DavCollectionId,
    pub to_calendar: crate::model::DavCollectionId,
    pub summary: String,
    pub why: HalfDone,
    /// Where the event is now, as read just now.
    pub place: Place,
    /// The original here (when stored).
    pub original: Option<CalendarEventId>,
    /// The copy in the new calendar here (when stored).
    pub event: Option<CalendarEventId>,
    /// Removing the original is offered: it is in both calendars, the copy
    /// read back is the same as what was sent, and the original is still
    /// the version that was copied.
    pub can_remove: bool,
    /// The copy of the original kept under Recently Deleted, if any.
    pub copy: Option<i64>,
    pub started_at: i64,
    /// A split series ("This One And All After It", [`SeriesSplit`]): the
    /// occurrence it was split at (frame seconds). Then the "original" is
    /// the series as it was, "removing" it means ending it before that
    /// day, and the "copy" is the new series in the same calendar.
    pub split_at: Option<i64>,
}

/// How "This One And All After It" ended (a series split in two,
/// [`super::edit::split_series`]).
#[allow(missing_docs)] // the fields are described on each variant
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeriesSplit {
    /// Done: the new series written and checked, the original ended before
    /// the day. `event` is the new series here (`None` until the next sync
    /// when it could not be stored here). The first occurrence of a series
    /// is the whole series: it is changed as All Events In The Series and
    /// answered so.
    Split { event: Option<CalendarEventId> },
    /// Not finished, or not known whether it was: the recorded split, with
    /// where both series are as far as known.
    Half(Box<OpenTransfer>),
    /// Changed elsewhere since it was read: nothing was done; the series as
    /// it is there now, if read.
    Changed(Option<Box<EventEditor>>),
    /// The series is no longer on the server.
    Gone,
    /// The fields asked for have problems: nothing was done.
    Invalid(Vec<crate::contacts::edit::FieldProblem>),
    /// No copy could be kept under Recently Deleted, so nothing was done.
    CopyNotKept,
}

/// The occurrence a recorded transfer's `way` splits at (`split:<frame
/// seconds>`), when it is a split.
pub fn split_of(way: &str) -> Option<i64> {
    way.strip_prefix("split:")?.parse().ok()
}

/// The `way` recorded for a split at `occurrence`.
pub fn split_way(occurrence: i64) -> String {
    format!("split:{occurrence}")
}

/// What the person chose for an [`OpenTransfer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferChoice {
    /// Read both calendars again.
    Check,
    /// Remove the original (only as [`OpenTransfer::can_remove`] says).
    RemoveOriginal,
    /// Keep both (or leave it as it is): the move is forgotten.
    KeepBoth,
}

impl TransferChoice {
    /// From the wire name.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "check" => Some(Self::Check),
            "remove_original" => Some(Self::RemoveOriginal),
            "keep_both" => Some(Self::KeepBoth),
            _ => None,
        }
    }
}

/// How a choice for an [`OpenTransfer`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferResolved {
    /// The move is finished (the original removed, or it was found done):
    /// the original's account and calendar.
    Moved {
        /// The original's account.
        account: crate::model::AccountId,
        /// The original's calendar.
        calendar: crate::model::DavCollectionId,
    },
    /// The split is finished (the original series ended before the day, or
    /// found so): its account and calendar.
    Split {
        /// The series' account.
        account: crate::model::AccountId,
        /// The series' calendar.
        calendar: crate::model::DavCollectionId,
    },
    /// Forgotten as it is (Keep Both, or nothing moved).
    Closed,
    /// Still open: as it is now (the original was not removed when
    /// [`OpenTransfer::can_remove`] is `false`).
    Open(Box<OpenTransfer>),
}

/// How moving or copying an event ended.
#[allow(missing_docs)] // the fields are described on each variant
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventTransfer {
    /// Moved: `event` its id in the new calendar (`None` until the next
    /// sync when it could not be stored here). Nothing of it is kept under
    /// Recently Deleted (review H1).
    Moved {
        event: Option<CalendarEventId>,
        way: MoveWay,
    },
    /// Copied as a new event (`event`, as above); `without_people`: the
    /// organizer and attendees were left out.
    Copied {
        event: Option<CalendarEventId>,
        without_people: bool,
    },
    /// Not finished, or not known whether it was: `transfer` the
    /// [`OpenTransfer`] recorded, with where the event is as far as known.
    Half(Box<OpenTransfer>),
    /// Changed elsewhere since it was read: nothing was done; the version
    /// there now, if read.
    Changed(Option<Box<EventEditor>>),
    /// The event is no longer on the server.
    Gone,
    /// No copy could be kept under Recently Deleted, so nothing was done.
    CopyNotKept,
}

/// The name of the item at `href` (its last path segment), when it is one
/// that can be reused in another calendar of the same server.
pub fn resource_name(href: &str) -> Option<String> {
    let name = href.trim_end_matches('/').rsplit('/').next()?;
    let ok = !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.@%+=~".contains(&b));
    ok.then(|| name.to_owned())
}

/// The note added to a copy's description (decision 7): where it came
/// from and that it does not follow changes. `calendar` is the server's
/// text (made one plain line here).
/// `shared`: the calendar is someone else's, shared with the account (so
/// it is not called the account's own).
pub fn origin_note(calendar: &str, account: &str, day: &str, shared: bool) -> String {
    let calendar = crate::contacts::vcard::clean_line(calendar, 80);
    let account = crate::contacts::vcard::clean_line(account, 254);
    let from = if account.is_empty() {
        format!("\"{calendar}\"")
    } else if shared {
        format!("\"{calendar}\" shared with the account {account}")
    } else {
        format!("\"{calendar}\" of the account {account}")
    };
    format!(
        "Copied by WeMailIt from the calendar {from} on {day}. This copy does not follow \
         later changes and has no people invited."
    )
}

/// Whether the item `raw` names people: an organizer or an attendee in any
/// of its events (the series and every changed day). Unreadable counts as
/// naming people.
pub fn names_people(raw: &[u8]) -> bool {
    let Ok(doc) = Doc::parse(raw) else {
        return true;
    };
    doc.events()
        .into_iter()
        .any(|c| doc.first(c, "ORGANIZER").is_some() || doc.first(c, "ATTENDEE").is_some())
}

/// Whether the item `raw` is a meeting for a move (review M4): any of its
/// events (the series and every changed day) has an attendee, or an
/// organizer that is not `own`. Unreadable counts as a meeting. An item
/// whose only people line is the account's own organizer is not one (see
/// [`without_organizer`] for a move to another account).
pub fn is_meeting(raw: &[u8], own: &str) -> bool {
    if !names_people(raw) {
        return false;
    }
    let Ok(doc) = Doc::parse(raw) else {
        return true;
    };
    doc.events().into_iter().any(|c| {
        doc.first(c, "ATTENDEE").is_some()
            || doc
                .first(c, "ORGANIZER")
                .and_then(|i| doc.prop(i))
                .is_some_and(|o| !super::edit::is_own(o, own))
    })
}

/// The item `raw` with every `ORGANIZER` line left out (an event of the
/// account's own with no attendees, moving to another account: there it
/// would read as someone else's invitation). Everything else is as it was.
///
/// # Errors
///
/// [`NotEditable::Unreadable`] for an item that cannot be read.
pub fn without_organizer(raw: &[u8]) -> Result<Vec<u8>, NotEditable> {
    let mut doc = Doc::parse(raw)?;
    for c in doc.events() {
        for i in doc.props(c, "ORGANIZER") {
            doc.set(i, Edit::Remove);
        }
    }
    Ok(doc.render())
}

/// The properties the copy check compares (review M2), per event of the
/// item (the series and each changed day, matched by `UID` and
/// `RECURRENCE-ID`): times, rule, extra and removed days, text, status,
/// people, and every reminder (`ACTION`, `TRIGGER`) and attachment count.
/// The value is compared as written (trimmed; the days of `EXDATE` /
/// `RDATE` as a set) with its `TZID` and `VALUE` parameters.
///
/// Not compared, because calendar servers rewrite them: `DTSTAMP`,
/// `LAST-MODIFIED`, `CREATED`, `SEQUENCE`, `PRODID`, the `VTIMEZONE`
/// definitions, `X-` properties, other parameters, line folding and the
/// order of lines. A server that renames time zones or re-escapes text
/// makes the check fail: the original is then kept (the safe side).
pub const COMPARED: &[&str] = &[
    "DTSTART",
    "DTEND",
    "DUE",
    "DURATION",
    "RRULE",
    "RDATE",
    "EXDATE",
    "SUMMARY",
    "LOCATION",
    "DESCRIPTION",
    "STATUS",
    "TRANSP",
    "CLASS",
    "ORGANIZER",
    "ATTENDEE",
];

/// The facts [`same_copy`] compares, per event key; `None` when unreadable.
fn copy_facts(raw: &[u8]) -> Option<Vec<(String, Vec<String>)>> {
    let doc = Doc::parse(raw).ok()?;
    let mut out = Vec::new();
    for c in doc.events() {
        let comp = doc.component(c);
        let uid = comp.first("UID").map(|p| p.value.trim().to_owned());
        let rid = comp.first("RECURRENCE-ID");
        let key = super::event::event_key(uid.as_deref(), rid);
        let mut facts = Vec::new();
        for name in COMPARED {
            for p in comp.all(name) {
                let value_type = p
                    .param("VALUE")
                    .map(|v| v.trim().to_ascii_uppercase())
                    .filter(|v| v != "DATE-TIME")
                    .unwrap_or_default();
                let zone = p.param("TZID").map_or_default(str::trim);
                let mut values: Vec<&str> = if matches!(*name, "EXDATE" | "RDATE") {
                    p.value.split(',').map(str::trim).collect()
                } else {
                    vec![p.value.trim()]
                };
                values.sort_unstable();
                for v in values {
                    facts.push(format!("{name};{zone};{value_type}:{v}"));
                }
            }
        }
        facts.push(format!("ATTACH:{}", comp.all("ATTACH").count()));
        let mut alarms: Vec<String> = comp
            .children
            .iter()
            .filter(|a| a.name == "VALARM")
            .map(|a| {
                let action = a
                    .first("ACTION")
                    .map_or_default(|p| p.value.trim().to_ascii_uppercase());
                let trigger = a.first("TRIGGER").map_or_default(|p| {
                    format!(
                        "{};{}",
                        p.param("RELATED").unwrap_or("START").trim(),
                        p.value.trim()
                    )
                });
                format!("VALARM:{action}:{trigger}")
            })
            .collect();
        alarms.sort();
        facts.extend(alarms);
        facts.sort();
        out.push((key, facts));
    }
    out.sort();
    Some(out)
}

/// Whether the copy read back `got` holds what was sent (`sent`): every
/// event of the item with the same [`COMPARED`] properties, reminders and
/// attachment count. `false` when either cannot be read.
pub fn same_copy(sent: &[u8], got: &[u8]) -> bool {
    match (copy_facts(sent), copy_facts(got)) {
        (Some(a), Some(b)) => !a.is_empty() && a == b,
        _ => false,
    }
}

/// Lines a calendar program keeps about its own state of an event, left
/// out of a copy (review L8): answers received, reminders seen or put off.
const CLIENT_STATE: &[&str] = &[
    "REQUEST-STATUS",
    "X-MOZ-LASTACK",
    "X-MOZ-SNOOZE-TIME",
    "X-MOZ-RECEIVED-SEQUENCE",
    "X-MOZ-RECEIVED-DTSTAMP",
    "X-MOZ-GENERATION",
    "X-MOZ-SEND-INVITATIONS",
    "X-MOZ-SEND-INVITATIONS-UNDISCLOSED",
];

/// Leaves out of event `c` of `doc` what one calendar program noted for
/// itself ([`CLIENT_STATE`]; a reminder seen); with `alarm_ids`, also its
/// reminders' own identities (`UID`, `X-WR-ALARMUID`), so two items never
/// share them (a split's new series, review L3).
pub(super) fn drop_client_state(doc: &mut Doc<'_>, c: usize, alarm_ids: bool) {
    for name in CLIENT_STATE {
        for i in doc.props(c, name) {
            doc.set(i, Edit::Remove);
        }
    }
    let alarm_lines: &[&str] = if alarm_ids {
        &["ACKNOWLEDGED", "X-MOZ-LASTACK", "UID", "X-WR-ALARMUID"]
    } else {
        &["ACKNOWLEDGED", "X-MOZ-LASTACK"]
    };
    for alarm in doc.children(c, "VALARM") {
        for name in alarm_lines {
            for i in doc.props(alarm, name) {
                doc.set(i, Edit::Remove);
            }
        }
    }
}

/// The item `raw` as a new event of its own (decision 7): every event of it
/// (the series and its changed days) gets `uid`; organizer and attendee
/// lines, e-mail reminders and a `METHOD` are left out; `SEQUENCE` starts
/// again at 0 and `DTSTAMP` / `LAST-MODIFIED` are `now`; `note`, when given,
/// is added to each event's description. Everything else (times, zones,
/// rules, reminders, unknown properties) is copied as it is.
///
/// # Errors
///
/// [`NotEditable::Unreadable`] for an item that cannot be read or holds
/// more than one event identity; [`NotEditable::TooLarge`].
pub fn copy_as_own(
    raw: &[u8],
    uid: &str,
    now: i64,
    note: Option<&str>,
) -> Result<Vec<u8>, NotEditable> {
    let mut doc = Doc::parse(raw)?;
    let events = doc.events();
    if events.is_empty() {
        return Err(NotEditable::Unreadable);
    }
    // One identity only: the copy is one event (and its changed days).
    let first_uid = doc
        .first(events[0], "UID")
        .and_then(|i| doc.prop(i))
        .map(|p| p.value.trim().to_owned());
    for c in &events {
        let this = doc
            .first(*c, "UID")
            .and_then(|i| doc.prop(i))
            .map(|p| p.value.trim().to_owned());
        if this != first_uid {
            return Err(NotEditable::Unreadable);
        }
    }
    for i in doc.props(0, "METHOD") {
        doc.set(i, Edit::Remove);
    }
    let utc = crate::dav::xml::ical_utc(now);
    let uid_value = escape(uid);
    let note_value = note.map(|n| escape(&crate::contacts::vcard::clean_line(n, 400)));
    for c in events {
        for name in ["ORGANIZER", "ATTENDEE"] {
            for i in doc.props(c, name) {
                doc.set(i, Edit::Remove);
            }
        }
        // What one calendar program noted for itself (answers received,
        // reminders seen or put off) is not the new event's.
        for name in CLIENT_STATE {
            for i in doc.props(c, name) {
                doc.set(i, Edit::Remove);
            }
        }
        // E-mail reminders name people too: left out.
        for alarm in doc.children(c, "VALARM") {
            let email = doc
                .first(alarm, "ACTION")
                .and_then(|i| doc.prop(i))
                .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("EMAIL"));
            if email || doc.first(alarm, "ATTENDEE").is_some() {
                doc.remove_comp(alarm);
                continue;
            }
            for name in ["ACKNOWLEDGED", "X-MOZ-LASTACK"] {
                for i in doc.props(alarm, name) {
                    doc.set(i, Edit::Remove);
                }
            }
        }
        doc.set_or_add(c, "UID", &uid_value);
        doc.set_or_add(c, "DTSTAMP", &utc);
        if doc.first(c, "LAST-MODIFIED").is_some() {
            doc.set_or_add(c, "LAST-MODIFIED", &utc);
        }
        if doc.first(c, "SEQUENCE").is_some() {
            doc.set_or_add(c, "SEQUENCE", "0");
        }
        if let Some(note) = &note_value {
            match doc.first(c, "DESCRIPTION") {
                Some(i) => {
                    let existing = doc.prop(i).map_or_default(|p| p.value.clone());
                    let value = if existing.trim().is_empty() {
                        note.clone()
                    } else {
                        format!("{existing}\\n\\n{note}")
                    };
                    if let Some(text) = doc.with_value(i, &value) {
                        doc.set(i, Edit::Replace(text));
                    }
                }
                None => {
                    if let Some(at) = doc.property_slot(c) {
                        doc.insert_before(at, Written::Line(format!("DESCRIPTION:{note}")));
                    }
                }
            }
        }
    }
    // A copy written by WeMailIt says so (the original's `PRODID` would
    // claim another program wrote it).
    match doc.first(0, "PRODID") {
        Some(i) => {
            if let Some(text) = doc.with_value(i, PRODID) {
                doc.set(i, Edit::Replace(text));
            }
        }
        None => {
            if let Some(at) = doc.property_slot(0) {
                let eol = doc.eol;
                doc.insert_before(
                    at,
                    Written::Raw(fold(&format!("PRODID:{PRODID}"), eol).into_bytes()),
                );
            }
        }
    }
    let out = doc.render();
    if out.len() > super::write::MAX_EVENT_ITEM_BYTES {
        return Err(NotEditable::TooLarge);
    }
    Ok(out)
}
