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

/// Why a move stopped half way: the copy is in the new calendar and the
/// original is still in its old one (or may be).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HalfDone {
    /// The original could not be removed (an error, or no copy could be
    /// kept under Recently Deleted): it is still there.
    NotRemoved,
    /// The original changed on the server meanwhile: it was not removed.
    OriginalChanged,
    /// Removing the original got no answer: it may still be there (its copy
    /// is kept under Recently Deleted).
    RemovalUnanswered,
    /// The new copy could not be read back to check it, so the original was
    /// not removed.
    NotChecked,
}

impl HalfDone {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRemoved => "not_removed",
            Self::OriginalChanged => "original_changed",
            Self::RemovalUnanswered => "removal_unanswered",
            Self::NotChecked => "not_checked",
        }
    }
}

/// How moving or copying an event ended.
#[allow(missing_docs)] // the fields are described on each variant
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventTransfer {
    /// Moved: `event` its id in the new calendar (`None` until the next
    /// sync when it could not be stored here); `copy` the copy of the
    /// original kept under Recently Deleted.
    Moved {
        event: Option<CalendarEventId>,
        way: MoveWay,
        copy: Option<i64>,
    },
    /// Copied as a new event (`event`, as above); `without_people`: the
    /// organizer and attendees were left out.
    Copied {
        event: Option<CalendarEventId>,
        without_people: bool,
    },
    /// Copied to the new calendar, but the original was not (or may not
    /// have been) removed: both exist. `original` is the event in its old
    /// calendar.
    Half {
        event: Option<CalendarEventId>,
        original: CalendarEventId,
        why: HalfDone,
        copy: Option<i64>,
    },
    /// Changed elsewhere since it was read: nothing was done; the version
    /// there now, if read.
    Changed(Option<Box<EventEditor>>),
    /// The event is no longer on the server.
    Gone,
    /// No copy could be kept under Recently Deleted, so nothing was done.
    CopyNotKept,
    /// The server's `MOVE` got no answer: the event may have moved or not
    /// (the next sync shows where); the copy under Recently Deleted is kept.
    Unavailable { copy: Option<i64> },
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
pub fn origin_note(calendar: &str, account: &str, day: &str) -> String {
    let calendar = crate::contacts::vcard::clean_line(calendar, 80);
    let account = crate::contacts::vcard::clean_line(account, 254);
    let from = if account.is_empty() {
        format!("\"{calendar}\"")
    } else {
        format!("\"{calendar}\" of the account {account}")
    };
    format!(
        "Copied by WeMailIt from the calendar {from} on {day}. This copy does not follow \
         later changes and has no people invited."
    )
}

/// Whether the item `raw` names people: an organizer or an attendee in any
/// of its events.
pub fn names_people(raw: &[u8]) -> bool {
    let Ok(doc) = Doc::parse(raw) else {
        return true;
    };
    doc.events()
        .into_iter()
        .any(|c| doc.first(c, "ORGANIZER").is_some() || doc.first(c, "ATTENDEE").is_some())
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
        // E-mail reminders name people too: left out.
        for alarm in doc.children(c, "VALARM") {
            let email = doc
                .first(alarm, "ACTION")
                .and_then(|i| doc.prop(i))
                .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("EMAIL"));
            if email || doc.first(alarm, "ATTENDEE").is_some() {
                doc.remove_comp(alarm);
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
                    let existing = doc.prop(i).map(|p| p.value.clone()).unwrap_or_default();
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
