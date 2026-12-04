//! Calendars, round two: adding, changing and deleting events on the
//! calendars on each account's mail server (one occurrence or the whole
//! series), Recently Deleted, Settings → Calendar and reminders, under
//! [`Access::Mail`](super::Access::Mail) like every mail route (see
//! [`super::calendar`]).
//!
//! # Rules
//!
//! - **Order.** Each change counts towards the person's
//!   `mail_calendar_write` rate limit first (reads towards `mail_calendar`),
//!   then every id in the path is looked up, and only then is the body read:
//!   another person's event or calendar, a missing one and a malformed id
//!   all give the same `404`, whatever the body. Ids in a body are looked up
//!   the same way.
//! - **Only writable calendars.** Read-only is the mail server's answer
//!   stored at the last sync, never the client's word: a read-only calendar
//!   is `422 mail_action_refused`, and so are changes to meetings organized
//!   by someone else, cancelled events and series WeMailIt cannot work out.
//!   Meetings the account organizes are written with their attendees; the
//!   calendar server sends the invitations, updates and cancellations
//!   (RFC 6638), never WeMailIt.
//! - **Never over a newer version.** A change and a delete carry the
//!   `revision` they were made on; the mail server is asked to write only
//!   over that version, a new event only where nothing is. Changed elsewhere
//!   is an outcome (`changed`, with the version there now) and nothing is
//!   written.
//! - **Line by line.** A change rewrites only the lines of the fields
//!   changed; everything else of the event stays byte for byte.
//! - **Deleting an event keeps a copy** under Recently Deleted for 30 days
//!   before the mail server is asked; no copy, no delete.
//! - **Moving and copying** to another calendar (`.../transfer`) is the
//!   engine's `calendar::transfer`: a move by the mail server's `MOVE`
//!   first, else copied, checked and the original removed (events without
//!   people only), a copy under Recently Deleted kept first; a copy is a new
//!   event without people.
//! - **Audit.** `mail.calendar_event_created`, `mail.calendar_event_changed`,
//!   `mail.calendar_event_deleted`, `mail.calendar_event_moved` and
//!   `mail.calendar_event_copied` record the person, the account, the
//!   calendar (and the other calendar, and how a move was done) and the
//!   scope (`single`, `series`, `occurrence`, `event`), never a title or
//!   anything else of an event. Every change written to the mail
//!   server is recorded (also one not stored here, and a delete that got no
//!   answer, as `unavailable`); a save that changed nothing is not. The
//!   account and calendar come from the id check before the change, and an
//!   audit entry that cannot be written after the change is logged, never
//!   answered as a failure (a retried create would make a second event).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, RawQuery, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::calendar::edit::{EditScope, EventFields, Repeat, RepeatFrequency, RepeatRule};
use wemailit_core::calendar::transfer::{
    EventTransfer, MoveWay, OpenTransfer, SeriesSplit, TransferChoice, TransferMode,
    TransferResolved,
};
use wemailit_core::calendar::write::{
    AllDayReminder, CalendarSettings, DeletedEvent, EventDelete, EventEditor, EventRestoreOutcome,
    EventTarget, EventWrite, OpenIn, Reminder, ReminderAction, WeekStart, MAX_RESTORE_EVENTS,
};
use wemailit_core::{CalendarEventId, DavCollectionId, ErrorCode as MailCode, MailError};

use super::contacts_write::read_json;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::mail::{mail_error, parse_id, MailAccess};

/// Largest body of a new or changed event (`fields`, and `base` too).
pub const MAX_EVENT_BODY_BYTES: usize = 256 * 1024;
/// Largest body of the other changes.
pub(super) const MAX_SMALL_BODY_BYTES: usize = 8 * 1024;

// ---------------------------------------------------------------------------
// Fields
// ---------------------------------------------------------------------------

/// How an event repeats.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepeatView {
    /// `none`; `kept` (a rule made elsewhere, kept as it is: send it back
    /// unchanged); or `rule`.
    pub kind: String,
    /// `rule`: `daily`, `weekly`, `monthly` or `yearly`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency: Option<String>,
    /// `rule`: every 1 to 99 days, weeks, months or years.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<u32>,
    /// `rule`: weekly, the days (`MO` … `SU`); monthly, one ordinal day
    /// (`4WE`: the fourth Wednesday).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_day: Vec<String>,
    /// `rule`: monthly, one day of the month (1 to 31).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_month_day: Vec<i8>,
    /// `rule`: the last day (`YYYY-MM-DD`), or none.
    #[serde(default)]
    pub until: Option<String>,
    /// `rule`: how many times (1 to 999), or none.
    #[serde(default)]
    pub count: Option<u32>,
}

/// The fields of the event editor.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventFieldsView {
    /// The title (required).
    #[serde(default)]
    pub summary: String,
    /// Where.
    #[serde(default)]
    pub location: String,
    /// Notes (line breaks as `\n`).
    #[serde(default)]
    pub description: String,
    /// An all-day event (no times or zones).
    #[serde(default)]
    pub all_day: bool,
    /// `YYYY-MM-DD`.
    #[serde(default)]
    pub start_date: String,
    /// `HH:MM` (empty for all-day).
    #[serde(default)]
    pub start_time: String,
    /// `YYYY-MM-DD`; all-day: the last day.
    #[serde(default)]
    pub end_date: String,
    /// `HH:MM` (empty for all-day).
    #[serde(default)]
    pub end_time: String,
    /// An IANA zone, `UTC`, or `null` (a floating time).
    #[serde(default)]
    pub start_zone: Option<String>,
    /// As `startZone`.
    #[serde(default)]
    pub end_zone: Option<String>,
    /// How it repeats.
    #[serde(default)]
    pub repeat: RepeatView,
    /// Minutes before the start (negative: after), or `null`: none.
    #[serde(default)]
    pub reminder: Option<i32>,
    /// Show As Free.
    #[serde(default)]
    pub free: bool,
    /// The people invited (`name@example.com`, no `mailto:`), in stored
    /// order; the organizer (you) is never in the list. At most 100. The
    /// calendar server sends them the invitations, updates and
    /// cancellations (not WeMailIt).
    #[serde(default)]
    pub attendees: Vec<String>,
}

/// A repeat that is not one of the kinds, as a field problem.
fn repeat_problem() -> AppError {
    let mut e = crate::settings::Errors::default();
    e.add("repeat", "repeat", "Choose how the event repeats.");
    AppError::validation(e.into_vec())
}

fn fields_of(v: EventFieldsView) -> ApiResult<EventFields> {
    let repeat = match v.repeat.kind.as_str() {
        "none" | "" => Repeat::None,
        "kept" => Repeat::Kept,
        "rule" => Repeat::Rule(RepeatRule {
            frequency: v
                .repeat
                .frequency
                .as_deref()
                .and_then(RepeatFrequency::parse)
                .ok_or_else(repeat_problem)?,
            interval: v.repeat.interval.unwrap_or(1),
            by_day: v.repeat.by_day,
            by_month_day: v.repeat.by_month_day,
            until: v.repeat.until,
            count: v.repeat.count,
        }),
        _ => return Err(repeat_problem()),
    };
    Ok(EventFields {
        summary: v.summary,
        location: v.location,
        description: v.description,
        all_day: v.all_day,
        start_date: v.start_date,
        start_time: v.start_time,
        end_date: v.end_date,
        end_time: v.end_time,
        start_zone: v.start_zone,
        end_zone: v.end_zone,
        repeat,
        reminder: v.reminder,
        free: v.free,
        attendees: v.attendees,
    })
}

/// The view of editor fields.
pub fn fields_view(f: EventFields) -> EventFieldsView {
    let repeat = match f.repeat {
        Repeat::None => RepeatView {
            kind: "none".into(),
            ..RepeatView::default()
        },
        Repeat::Kept => RepeatView {
            kind: "kept".into(),
            ..RepeatView::default()
        },
        Repeat::Rule(r) => RepeatView {
            kind: "rule".into(),
            frequency: Some(r.frequency.as_str().into()),
            interval: Some(r.interval),
            by_day: r.by_day,
            by_month_day: r.by_month_day,
            until: r.until,
            count: r.count,
        },
    };
    EventFieldsView {
        summary: f.summary,
        location: f.location,
        description: f.description,
        all_day: f.all_day,
        start_date: f.start_date,
        start_time: f.start_time,
        end_date: f.end_date,
        end_time: f.end_time,
        start_zone: f.start_zone,
        end_zone: f.end_zone,
        repeat,
        reminder: f.reminder,
        free: f.free,
        attendees: f.attendees,
    }
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// A new event.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateEventRequest {
    /// Its fields.
    pub fields: EventFieldsView,
}

/// A change to an event: the fields as read (`base`) and as edited
/// (`fields`); only what differs is written.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateEventRequest {
    /// "This Event Only" of a series: the occurrence (`occurrence` of the
    /// editor, from the occurrence's key). `null`: the event itself.
    #[serde(default)]
    pub occurrence: Option<i64>,
    /// The `revision` of the event as read.
    pub revision: String,
    /// The fields as read.
    pub base: EventFieldsView,
    /// The fields as edited.
    pub fields: EventFieldsView,
}

/// A delete.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteEventRequest {
    /// One occurrence of a series (frame seconds), or `null`.
    #[serde(default)]
    pub occurrence: Option<i64>,
    /// The whole event, every occurrence ("All Events In The Series").
    #[serde(default)]
    pub series: bool,
    /// The `revision` as read.
    pub revision: String,
    /// Tell the people concerned (default `true`). Your meeting: the
    /// server sends the attendees a cancellation (`false`, whole event
    /// only: nobody is told). An invitation: "Tell The Organizer I
    /// Decline". A cancelled event: ignored (nobody is told).
    #[serde(default = "told")]
    pub tell: bool,
}

fn told() -> bool {
    true
}

/// Moving or copying an event to another calendar.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TransferEventRequest {
    /// The calendar to move or copy it to (one of yours, not read-only).
    pub calendar_id: String,
    /// `move` (it leaves its calendar) or `copy` (a new event without
    /// people; the original stays).
    pub mode: String,
    /// `move`: the `revision` of the event as read (required). `copy`:
    /// ignored.
    #[serde(default)]
    pub revision: Option<String>,
}

/// "This One And All After It": a series split at one of its occurrences.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SplitSeriesRequest {
    /// The occurrence (frame seconds: the number after `@` in its key). The
    /// series' first one changes the whole series.
    pub occurrence: i64,
    /// The `revision` of the series as read.
    pub revision: String,
    /// The series' fields as read (its editor with no occurrence).
    pub base: EventFieldsView,
    /// The new series' fields: its start and end those of the occurrence
    /// (with the change), the rest as the series' or as edited. A repeat
    /// left as in `base` keeps what is left of it (a count counts on).
    pub fields: EventFieldsView,
}

/// Copies under Recently Deleted, by id.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeletedIdsRequest {
    /// 1 to 50 ids.
    pub ids: Vec<String>,
    /// Put Back And Invite Again: required when any copy is your meeting
    /// with people (`people` above 0), which the calendar server invites
    /// again; else `422` on `inviteAgain` and nothing is put back.
    #[serde(default)]
    pub invite_again: bool,
}

/// What the person did with a reminder.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReminderStateRequest {
    /// The event.
    pub event_id: String,
    /// The occurrence (the reminder's `occurrence`).
    pub occurrence: i64,
    /// `dismiss` or `snooze`.
    pub action: String,
    /// `snooze`: until when (Unix seconds, within a week).
    #[serde(default)]
    pub until: Option<i64>,
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// An event as the editor opens it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventEditorView {
    /// The event.
    pub event_id: String,
    /// A changed occurrence: its series' event (for "All Events").
    pub series_event_id: Option<String>,
    /// Its calendar.
    pub calendar_id: String,
    /// Its account.
    pub account_id: String,
    /// The calendar's name (the server's text: show it as text).
    pub calendar_name: String,
    /// `single`, `series` or `occurrence`.
    pub scope: String,
    /// "This Event Only" of an occurrence not changed on its own yet: send
    /// it back with the change.
    pub occurrence: Option<i64>,
    /// The version to save against.
    pub revision: Option<String>,
    /// Whether WeMailIt can change it.
    pub editable: bool,
    /// Why not: `read_only_calendar`, `meeting`, `cancelled`,
    /// `rule_unsupported`, `unreadable`, `no_version`, `too_large`,
    /// `not_kept`, `not_an_occurrence`.
    pub not_editable: Option<String>,
    /// What to say about it.
    pub reason: Option<String>,
    /// The fields as stored (`null` when they cannot be read).
    pub fields: Option<EventFieldsView>,
    /// Fields shown but never changed here: `summary`, `location`,
    /// `description`, `start`, `end`, `allDay`, `repeat`, `reminder`,
    /// `calendar`.
    pub locked: Vec<String>,
    /// A series: the days changed on their own (`YYYY-MM-DD`).
    pub changed_days: Vec<String>,
    /// A series: how many days are left out.
    pub removed_days: u32,
    /// Saving can tell the people invited (the event has attendees, or
    /// they can be added). `false`: nothing is ever sent for this save (do
    /// not say "Send Updates"); `true`: sent only when the times, repeat,
    /// place or attendees change (`SEQUENCE` goes up only for the times,
    /// repeat and place).
    pub sends_updates: bool,
}

/// The view of an editor.
pub fn editor_view(e: EventEditor) -> EventEditorView {
    EventEditorView {
        event_id: e.event.0.to_string(),
        series_event_id: e.series_event.map(|s| s.0.to_string()),
        calendar_id: e.calendar.0.to_string(),
        account_id: e.account.0.to_string(),
        calendar_name: e.calendar_name,
        scope: scope_name(e.scope).into(),
        occurrence: e.occurrence,
        revision: e.revision,
        editable: e.not_editable.is_none() && e.fields.is_some(),
        not_editable: e.not_editable.map(|n| n.as_str().to_owned()),
        reason: e.not_editable.map(|n| format!("{}.", n.reason())),
        fields: e.fields.map(fields_view),
        locked: e.locked.iter().map(|s| (*s).to_owned()).collect(),
        changed_days: e.changed_days,
        removed_days: e.removed_days,
        sends_updates: e.sends_updates,
    }
}

/// How saving an event ended.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventSaveView {
    /// `saved`; `changed` (changed on the mail server since it was read:
    /// nothing was written; `current` is the version there now, to show
    /// side by side; to save yours over it, send `{revision:
    /// current.revision, base: current.fields, fields: yours}`); `gone`.
    pub outcome: String,
    /// `saved`: the event's id here (`null` when not `kept`).
    pub event_id: Option<String>,
    /// `saved`: stored here too (else the next sync shows it; never save it
    /// again: it is on the server).
    pub kept: bool,
    /// The event as stored now (`saved`), or the newer version (`changed`).
    pub current: Option<EventEditorView>,
}

/// How deleting ended.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventDeleteView {
    /// `deleted`; `changed` (nothing deleted; `current` the version there
    /// now); `gone` (already gone); `unavailable` (no answer: it may have
    /// happened; the copy is kept); `copy_not_kept` (no copy could be kept
    /// under Recently Deleted, so nothing was deleted).
    pub outcome: String,
    /// The copy under Recently Deleted (a whole event).
    pub deleted_id: Option<String>,
    /// `changed`: the version there now.
    pub current: Option<EventEditorView>,
}

/// How moving or copying an event ended.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventTransferView {
    /// `moved`; `copied`; `half_done` (not finished, or not known whether it
    /// was: `transfer` says what is known and what can be done);
    /// `changed` (changed on the mail server since it was read: nothing was
    /// done; `current` the version there now); `gone` (no longer on the
    /// server); `copy_not_kept` (no copy could be kept under Recently
    /// Deleted, so nothing was done).
    pub outcome: String,
    /// `moved`, `copied`: the event in the new calendar (`null` until the
    /// next sync when it could not be stored here).
    pub event_id: Option<String>,
    /// `moved`: `server_move` (the mail server moved it) or
    /// `copy_then_remove` (copied, compared, then the original removed).
    pub way: Option<String>,
    /// `copied`: the organizer and attendees were left out.
    pub without_people: bool,
    /// `half_done`: the move as recorded (also listed by
    /// `GET /mail/calendars/transfers` until it is resolved).
    pub transfer: Option<OpenTransferView>,
    /// `changed`: the version there now.
    pub current: Option<EventEditorView>,
}

/// How splitting a series ("This One And All After It") ended.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SeriesSplitView {
    /// `split` (the new series written and checked, the original ended
    /// before the day; the first occurrence: the whole series changed);
    /// `half_done` (not finished, or not known whether it was: `transfer`
    /// says what is known and what can be done); `changed` (changed on the
    /// mail server since it was read: nothing was done; `current` the series
    /// there now); `gone`; `copy_not_kept` (no copy could be kept under
    /// Recently Deleted, so nothing was done).
    pub outcome: String,
    /// `split`: the new series here (`null` until the next sync when it
    /// could not be stored here).
    pub event_id: Option<String>,
    /// `half_done`: the split as recorded (also listed by
    /// `GET /mail/calendars/transfers` until it is resolved).
    pub transfer: Option<OpenTransferView>,
    /// `changed`: the version there now.
    pub current: Option<EventEditorView>,
}

/// A move between calendars that ended half done, whose outcome is not
/// known, or that stopped between its steps.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenTransferView {
    /// The open move (for `POST /mail/calendars/transfers/{transferId}`).
    pub id: String,
    /// The account of the original.
    pub account: String,
    /// The calendar the event was in.
    pub from_calendar_id: String,
    /// The calendar it was moving to.
    pub to_calendar_id: String,
    /// The event's title (the server's text: show it as text).
    pub summary: String,
    /// Why: `not_removed` (the original could not be removed),
    /// `original_changed` (the original changed meanwhile and was kept),
    /// `removal_unanswered` (removing the original got no answer),
    /// `not_checked` (the copy could not be read back), `copy_differs` (the
    /// copy read back is not what was sent), `copy_unanswered` (writing the
    /// copy got no answer), `move_unanswered` (the mail server's move got no
    /// answer that says), `interrupted` (the program stopped between the
    /// steps), `original_gone` (a split's original series is no longer in
    /// the calendar: deleted or moved elsewhere meanwhile, so not a split).
    pub why: String,
    /// Where the event is, as read just now: `both`, `target_only`,
    /// `source_only`, `neither` or `unknown` (a calendar could not be read).
    pub place: String,
    /// The original, in its old calendar (when it is there and stored).
    pub original_event_id: Option<String>,
    /// The event in the new calendar (when it is there and stored).
    pub event_id: Option<String>,
    /// Remove The Original is offered: in both calendars, the copy is the
    /// same as what was sent, and the original is the version copied.
    pub can_remove: bool,
    /// The copy of the original kept under Recently Deleted, if any.
    pub deleted_id: Option<String>,
    /// Unix seconds.
    pub started_at: i64,
    /// A series split by "This One And All After It": the occurrence it
    /// was split at (frame seconds, as an occurrence key); `null` for a
    /// move. Then both calendars are the series' own; the original is the
    /// series as it was, and `place` says whether it still has the days from
    /// the split on (`source`) and whether the new series is there
    /// (`target`): `target_only` is a finished split. `remove_original`
    /// ends the original before that day (Finish The Split); `keep_both`
    /// leaves both series as they are.
    pub split_at: Option<i64>,
}

/// The open moves.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenTransfersView {
    /// Oldest first.
    pub transfers: Vec<OpenTransferView>,
}

/// The person's choice for an open move.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveTransferRequest {
    /// `check` (read both calendars again), `remove_original` (only when
    /// `canRemove`), `keep_both`.
    pub choice: String,
}

/// How a choice for an open move ended.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TransferResolvedView {
    /// `moved` (the move, or the split, is finished), `closed` (forgotten as it is), `open`
    /// (still open: `transfer` as it is now).
    pub outcome: String,
    /// `open`: the move as it is now.
    pub transfer: Option<OpenTransferView>,
}

/// An event under Recently Deleted (the server's text: show it as text).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeletedEventView {
    /// The copy's id.
    pub id: String,
    /// Its title.
    pub summary: String,
    /// Its start (Unix seconds).
    pub start: i64,
    /// All day (`startDate` the day).
    pub all_day: bool,
    /// All day: the first day.
    pub start_date: Option<String>,
    /// Its calendar.
    pub calendar_id: String,
    /// That calendar's name.
    pub calendar_name: String,
    /// Mail account id.
    pub account: String,
    /// When it was deleted (Unix seconds); kept 30 days.
    pub deleted_at: i64,
    /// Your meeting: how many people Put Back invites again (the calendar
    /// server sends them the invitation; ask first). 0 otherwise.
    pub people: u32,
    /// Someone else's meeting you were invited to.
    pub invited: bool,
    /// `invited`: your answer in the copy.
    pub your_answer: Option<super::calendar::PartStatName>,
    /// `invited`: WeMailIt answers for it, so putting it back sends nothing.
    pub answers_by_wemailit: bool,
}

/// Recently Deleted events.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeletedEventsView {
    /// Newest first.
    pub items: Vec<DeletedEventView>,
}

/// One copy of a restore.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventRestoreView {
    /// The copy's id.
    pub id: String,
    /// `restored`, `exists` (something is at its place: the copy stays),
    /// `calendar_gone`, `unavailable`, `not_tried`.
    pub outcome: String,
    /// `restored`: the event's id (when kept here).
    pub event_id: Option<String>,
}

/// A restore, one entry per copy.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventRestoresView {
    /// In the order asked.
    pub results: Vec<EventRestoreView>,
}

/// Settings → Calendar.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarSettingsView {
    /// The reminder of a new timed event (minutes before), or `null`.
    pub timed_reminder: Option<i32>,
    /// The reminder of a new all-day event: `none`, `day_before` (09:00 the
    /// day before) or `on_the_day` (09:00).
    pub all_day_reminder: String,
    /// Also show system notifications (the browser asks once, when this is
    /// turned on).
    pub system_notifications: bool,
    /// Play a sound with a reminder.
    pub sound: bool,
    /// `auto`, `monday`, `sunday` or `saturday`.
    pub week_start: String,
    /// `last`, `day`, `work_week`, `week`, `month` or `agenda`.
    pub open_in: String,
    /// The work week (`MO` … `SU`).
    pub work_days: Vec<String>,
    /// `HH:MM`.
    pub work_start: String,
    /// `HH:MM`.
    pub work_end: String,
    /// The zone to show events in, or `null`: the browser's.
    pub time_zone: Option<String>,
}

fn wire<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn settings_view(s: CalendarSettings) -> CalendarSettingsView {
    CalendarSettingsView {
        timed_reminder: s.timed_reminder,
        all_day_reminder: wire(&s.all_day_reminder),
        system_notifications: s.system_notifications,
        sound: s.sound,
        week_start: wire(&s.week_start),
        open_in: wire(&s.open_in),
        work_days: s.work_days,
        work_start: s.work_start,
        work_end: s.work_end,
        time_zone: s.time_zone,
    }
}

fn settings_of(v: CalendarSettingsView) -> ApiResult<CalendarSettings> {
    fn pick<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
        serde_json::from_value(serde_json::Value::String(text.to_owned())).ok()
    }
    let mut e = crate::settings::Errors::default();
    let all_day: Option<AllDayReminder> = pick(&v.all_day_reminder);
    let week: Option<WeekStart> = pick(&v.week_start);
    let open: Option<OpenIn> = pick(&v.open_in);
    if all_day.is_none() {
        e.add(
            "allDayReminder",
            "invalid",
            "Choose a reminder from the list.",
        );
    }
    if week.is_none() {
        e.add("weekStart", "invalid", "Choose a day from the list.");
    }
    if open.is_none() {
        e.add("openIn", "invalid", "Choose a view from the list.");
    }
    match (all_day, week, open) {
        (Some(all_day_reminder), Some(week_start), Some(open_in)) => Ok(CalendarSettings {
            timed_reminder: v.timed_reminder,
            all_day_reminder,
            system_notifications: v.system_notifications,
            sound: v.sound,
            week_start,
            open_in,
            work_days: v.work_days,
            work_start: v.work_start,
            work_end: v.work_end,
            time_zone: v.time_zone,
        }),
        _ => Err(AppError::validation(e.into_vec())),
    }
}

/// A reminder due (the server's text: show it as text).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReminderView {
    /// A key for this reminder (event and occurrence).
    pub key: String,
    /// The event.
    pub event_id: String,
    /// The occurrence (send it back to dismiss or snooze).
    pub occurrence: i64,
    /// Its calendar.
    pub calendar_id: String,
    /// That calendar's name.
    pub calendar_name: String,
    /// Title.
    pub summary: String,
    /// Where.
    pub location: String,
    /// Start and end (Unix seconds).
    pub start: i64,
    /// End.
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day.
    pub start_date: Option<String>,
    /// When it is due (Unix seconds).
    pub alarm_at: i64,
    /// Snoozed: due at the snooze's end.
    pub snoozed: bool,
}

/// The reminders due in a window.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemindersView {
    /// Newest first (at most 200: when more are due, the oldest are left
    /// out). Reminders of events already over are not listed.
    pub items: Vec<ReminderView>,
}

fn reminder_view(r: Reminder) -> ReminderView {
    ReminderView {
        key: format!("{}@{}", r.event.0, r.occurrence),
        event_id: r.event.0.to_string(),
        occurrence: r.occurrence,
        calendar_id: r.calendar.0.to_string(),
        calendar_name: r.calendar_name,
        summary: r.summary,
        location: r.location,
        start: r.start,
        end: r.end,
        all_day: r.all_day,
        start_date: r.start_date,
        alarm_at: r.alarm_at,
        snoozed: r.snoozed,
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// An engine error of a calendar change: a refusal is
/// `422 mail_action_refused` (the engine's fixed text), a running sync
/// `429 mail_busy`, a wrong window or occurrence `422 validation_failed`.
pub(super) fn write_error(err: &MailError) -> AppError {
    match err.code {
        MailCode::Refused => AppError::Api {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            body: ApiError {
                code: ErrorCode::MailActionRefused,
                message: format!("{}.", err.message.trim_end_matches('.')),
                fields: None,
                retry_after_seconds: None,
            },
        },
        MailCode::Busy => {
            super::send::mail_busy("The calendar is being synced. Wait a moment and try again.")
        }
        MailCode::InvalidInput => {
            let mut e = crate::settings::Errors::default();
            // The fields of meetings name themselves; anything else is the
            // request as a whole.
            let (field, message) = match err.field {
                Some("tell") => (
                    "tell",
                    "The attendees are always told when one day of your meeting is deleted.",
                ),
                Some("answer") => ("answer", "Answer accepted, tentative or declined."),
                Some("comment") => (
                    "comment",
                    "A comment goes only with an answer WeMailIt sends, at most 500 characters.",
                ),
                Some("calendarId") => ("calendarId", "Choose a calendar to add it to."),
                Some("confirmUnverified") => (
                    "confirmUnverified",
                    "The sender could not be verified. Confirm to go on.",
                ),
                Some("timeZone") => ("timeZone", "Give an IANA time zone, such as Europe/Berlin."),
                // Meetings D3: answering an invitation not for your address.
                Some("answerAsSelf") => (
                    "answerAsSelf",
                    "Your address is not among the people invited. Choose Answer As to answer as \
                     your own address.",
                ),
                // Meetings D6: putting back a meeting with people.
                Some("inviteAgain") => (
                    "inviteAgain",
                    "Putting back a meeting with people invites them again; confirm with Put \
                     Back And Invite Again.",
                ),
                _ => ("request", "Check the request and try again."),
            };
            e.add(field, "invalid", message);
            AppError::validation(e.into_vec())
        }
        _ => mail_error(err),
    }
}

fn invalid(problems: Vec<wemailit_core::contacts::edit::FieldProblem>) -> AppError {
    let mut e = crate::settings::Errors::default();
    for p in problems {
        e.add(p.field, p.code, p.message);
    }
    AppError::validation(e.into_vec())
}

pub(super) fn revision_ok(revision: &str) -> ApiResult<()> {
    if revision.is_empty() || revision.len() > 1024 {
        let mut e = crate::settings::Errors::default();
        e.add("revision", "revision", "Open the event again, then save.");
        return Err(AppError::validation(e.into_vec()));
    }
    Ok(())
}

fn scope_name(scope: EditScope) -> &'static str {
    match scope {
        EditScope::Single => "single",
        EditScope::Series => "series",
        EditScope::Occurrence => "occurrence",
    }
}

/// Records a change made on the mail server, from the account and calendar
/// looked up before it (so every write is recorded, also one not stored
/// here). The change is done by then: an audit that cannot be written is
/// logged loudly, never answered as a failure (a client retrying a create
/// that did happen would make a second event).
async fn audit(
    mail: &MailAccess,
    action: &'static str,
    target: EventTarget,
    extra: serde_json::Value,
) {
    let mut details = serde_json::json!({ "calendar": target.calendar.0, "count": 1 });
    if let (Some(d), serde_json::Value::Object(extra)) = (details.as_object_mut(), extra) {
        d.extend(extra);
    }
    if let Err(err) = mail
        .audit_contacts(action, target.account, None, details)
        .await
    {
        tracing::error!(
            code = "calendar_audit_failed",
            action,
            account = %target.account.0,
            error = ?err,
            "a calendar change was made on the mail server but its audit entry could not be written"
        );
    }
}

async fn save_view(
    mail: &MailAccess,
    write: EventWrite,
    action: &'static str,
    target: EventTarget,
) -> ApiResult<Json<EventSaveView>> {
    Ok(Json(match write {
        EventWrite::Saved {
            kept,
            event,
            editor,
            changed,
            scope,
        } => {
            // Nothing differed: nothing was written, nothing to record.
            if changed {
                audit(
                    mail,
                    action,
                    target,
                    serde_json::json!({ "scope": scope_name(scope), "kept": kept }),
                )
                .await;
            }
            EventSaveView {
                outcome: "saved".into(),
                event_id: event.map(|e| e.0.to_string()),
                kept,
                current: editor.map(|e| editor_view(*e)),
            }
        }
        EventWrite::Changed(current) => EventSaveView {
            outcome: "changed".into(),
            event_id: None,
            kept: false,
            current: current.map(|e| editor_view(*e)),
        },
        EventWrite::Gone => EventSaveView {
            outcome: "gone".into(),
            event_id: None,
            kept: false,
            current: None,
        },
        EventWrite::Invalid(problems) => return Err(invalid(problems)),
    }))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// The editor of an event (or of one occurrence of its series): the fields
/// read from WeMailIt's copy of the event, which are locked, and why it
/// cannot be changed, if it cannot. Nothing is asked of the mail server.
#[utoipa::path(
    get,
    path = "/mail/calendars/events/{eventId}/editor",
    operation_id = "calendar_event_editor",
    tag = "mail",
    security(("session" = [])),
    params(
        ("eventId" = String, Path, description = "Event id"),
        ("occurrence" = Option<i64>, Query, description = "One occurrence of a series (the number after `@` in its key)"),
    ),
    responses(
        (status = 200, description = "The editor", body = EventEditorView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such event of yours", body = ApiError),
        (status = 422, description = "`validation_failed`: `occurrence` not a whole number", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn event_editor(
    mail: MailAccess,
    Path(event): Path<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<EventEditorView>> {
    mail.count_calendar(false)?;
    let id = CalendarEventId(parse_id(&event)?);
    mail.mail()
        .check_calendar_event(id)
        .await
        .map_err(|e| write_error(&e))?;
    let mut occurrence = None;
    for (k, v) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if k == "occurrence" {
            occurrence = Some(v.parse::<i64>().map_err(|_| {
                let mut e = crate::settings::Errors::default();
                e.add("occurrence", "invalid", "Use a whole number.");
                AppError::validation(e.into_vec())
            })?);
        }
    }
    let editor = mail
        .mail()
        .calendar_event_editor(id, occurrence)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(editor_view(editor)))
}

/// Adds an event to one of your calendars on its mail server, only where
/// nothing is yet. Field problems are `422 validation_failed` and nothing
/// is written.
#[utoipa::path(
    post,
    path = "/mail/calendars/{calendarId}/events",
    operation_id = "create_calendar_event",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("calendarId" = String, Path, description = "Calendar id")),
    request_body = CreateEventRequest,
    responses(
        (status = 200, description = "Saved (`saved`) or the calendar is gone (`gone`)", body = EventSaveView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such calendar of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 256 KiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: field problems (`required`, `end_before_start`, `date`, `time`, `time_zone`, `skipped_time`, `too_long`, `control_characters`, `repeat`, `reminder`, `item_too_large`); or `mail_action_refused`: the calendar is read-only", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute, or the sending limits for the people the calendar server tells) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn create_event(
    mail: MailAccess,
    Path(calendar): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let calendar = DavCollectionId(parse_id(&calendar)?);
    let target = mail
        .mail()
        .check_calendar(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    let request: CreateEventRequest = match read_json(req, MAX_EVENT_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let fields = fields_of(request.fields)?;
    // The invitations the calendar server sends count towards the sending
    // limits (checked by the engine before the write).
    let (budget, gate) = super::calendar_meeting::send_gate(&mail);
    let write = mail
        .mail()
        .create_calendar_event(calendar, fields, gate)
        .await
        .map_err(|e| budget.error(&e))?;
    Ok(
        save_view(&mail, write, "mail.calendar_event_created", target)
            .await?
            .into_response(),
    )
}

/// Saves the changes to an event (or to one occurrence of its series) on
/// its mail server: only the lines of the fields that differ between
/// `base` and `fields` are rewritten, and only over the version `revision`
/// (else `changed`, and nothing is written).
#[utoipa::path(
    put,
    path = "/mail/calendars/events/{eventId}",
    operation_id = "update_calendar_event",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("eventId" = String, Path, description = "Event id")),
    request_body = UpdateEventRequest,
    responses(
        (status = 200, description = "Saved (`saved`), changed on the server first (`changed`, nothing written) or gone (`gone`)", body = EventSaveView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such event of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 256 KiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: field problems (as for a new event, and `not_editable`: a locked field changed; `series_exceptions`: All Day or the repeat of a series with days changed on their own; `revision`); or `mail_action_refused`: a read-only calendar, a meeting, a cancelled event, a series WeMailIt cannot work out, a day not of the series", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute, or the sending limits for the people the calendar server tells) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn update_event(
    mail: MailAccess,
    Path(event): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let id = CalendarEventId(parse_id(&event)?);
    let target = mail
        .mail()
        .check_calendar_event(id)
        .await
        .map_err(|e| write_error(&e))?;
    let request: UpdateEventRequest = match read_json(req, MAX_EVENT_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    revision_ok(&request.revision)?;
    let base = fields_of(request.base)?;
    let fields = fields_of(request.fields)?;
    // Everyone the calendar server may tell counts towards the sending
    // limits.
    let (budget, gate) = super::calendar_meeting::send_gate(&mail);
    let write = mail
        .mail()
        .update_calendar_event(id, request.occurrence, request.revision, base, fields, gate)
        .await
        .map_err(|e| budget.error(&e))?;
    Ok(
        save_view(&mail, write, "mail.calendar_event_changed", target)
            .await?
            .into_response(),
    )
}

/// Deletes an event (`series`: every occurrence; a copy is kept under
/// Recently Deleted for 30 days first) or one occurrence of a series (the
/// series is changed to leave that day out), only if it was not changed on
/// the mail server since it was read. `tell`: your meeting, the server
/// sends the attendees a cancellation (`false`, whole event only: nobody is
/// told); an invitation, a decline goes to the organizer (whole event only;
/// counts towards the sending limits when WeMailIt sends it).
#[utoipa::path(
    post,
    path = "/mail/calendars/events/{eventId}/delete",
    operation_id = "delete_calendar_event",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("eventId" = String, Path, description = "Event id")),
    request_body = DeleteEventRequest,
    responses(
        (status = 200, description = "How it ended", body = EventDeleteView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such event of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`revision`; `tell`: false for one day of your meeting); or `mail_action_refused` (as for a change; one day of an invitation)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute, or the sending limits for the people told) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn delete_event(
    mail: MailAccess,
    Path(event): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let id = CalendarEventId(parse_id(&event)?);
    // The account and calendar for the audit, from the id check before the
    // delete.
    let target = mail
        .mail()
        .check_calendar_event(id)
        .await
        .map_err(|e| write_error(&e))?;
    let request: DeleteEventRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    revision_ok(&request.revision)?;
    // Who is told (everyone invited to your meeting; the organizer of an
    // invitation) counts towards the sending limits: the engine checks it
    // from the event it deletes, and counts it on the same condition it
    // tells them.
    let (budget, gate) = super::calendar_meeting::send_gate(&mail);
    let answer = mail
        .mail()
        .delete_calendar_event(
            id,
            request.occurrence,
            request.series,
            request.revision,
            request.tell,
            gate,
        )
        .await
        .map_err(|e| budget.error(&e))?;
    // A whole event deleted is `deleted`; one day of a series left out is a
    // change of the series. No answer (`unavailable`) may have happened, so
    // it is recorded as such; `gone` wrote nothing.
    let record = |whole: bool, outcome: &'static str, copy: Option<i64>| {
        let action = if whole {
            "mail.calendar_event_deleted"
        } else {
            "mail.calendar_event_changed"
        };
        let scope = if whole { "event" } else { "occurrence" };
        (
            action,
            serde_json::json!({ "scope": scope, "outcome": outcome, "copy": copy.is_some() }),
        )
    };
    let view = match answer {
        EventDelete::Deleted { copy, whole } => {
            let (action, extra) = record(whole, "deleted", copy);
            audit(&mail, action, target, extra).await;
            EventDeleteView {
                outcome: "deleted".into(),
                deleted_id: copy.map(|c| c.to_string()),
                current: None,
            }
        }
        EventDelete::Changed(current) => EventDeleteView {
            outcome: "changed".into(),
            deleted_id: None,
            current: current.map(|e| editor_view(*e)),
        },
        EventDelete::Gone { copy, .. } => EventDeleteView {
            outcome: "gone".into(),
            deleted_id: copy.map(|c| c.to_string()),
            current: None,
        },
        EventDelete::Unavailable { copy, whole } => {
            let (action, extra) = record(whole, "unavailable", copy);
            audit(&mail, action, target, extra).await;
            EventDeleteView {
                outcome: "unavailable".into(),
                deleted_id: copy.map(|c| c.to_string()),
                current: None,
            }
        }
        EventDelete::CopyNotKept => EventDeleteView {
            outcome: "copy_not_kept".into(),
            deleted_id: None,
            current: None,
        },
    };
    Ok(Json(view).into_response())
}

/// Moves or copies an event (the whole event, every occurrence) to another
/// of your calendars. A move keeps a copy under Recently Deleted first and
/// is made only over the version `revision`; how it is done (the mail
/// server's `MOVE`, or copy, check and remove) is the engine's
/// `calendar::transfer::move_plan`. A copy is a new event with no people.
#[utoipa::path(
    post,
    path = "/mail/calendars/events/{eventId}/transfer",
    operation_id = "transfer_calendar_event",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("eventId" = String, Path, description = "Event id")),
    request_body = TransferEventRequest,
    responses(
        (status = 200, description = "How it ended", body = EventTransferView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such event or calendar of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`calendarId`: the event is already there; `mode`; `revision`: a move needs it); or `mail_action_refused` (a read-only calendar on either side, a meeting to another account, a meeting the server did not move, something of the same name in the other calendar, a meeting organized by someone else)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn transfer_event(
    mail: MailAccess,
    Path(event): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let id = CalendarEventId(parse_id(&event)?);
    let source = mail
        .mail()
        .check_calendar_event(id)
        .await
        .map_err(|e| write_error(&e))?;
    let request: TransferEventRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    // The other calendar is looked up the same way as the path's ids.
    let to = DavCollectionId(parse_id(&request.calendar_id)?);
    let target = mail
        .mail()
        .check_calendar(to)
        .await
        .map_err(|e| write_error(&e))?;
    let mode = transfer_mode(&request, target.calendar == source.calendar)?;
    let answer = match mail
        .mail()
        .transfer_calendar_event(id, to, mode, request.revision)
        .await
    {
        Ok(answer) => answer,
        Err(e) => {
            // The mail server may have taken a write before the answer was
            // lost (review L10): recorded as not known.
            if matches!(
                e.code,
                MailCode::ConnectionFailed | MailCode::Timeout | MailCode::OutcomeUnknown
            ) {
                let action = if mode == TransferMode::Move {
                    "mail.calendar_event_moved"
                } else {
                    "mail.calendar_event_copied"
                };
                let extra = serde_json::json!({
                    "scope": "event",
                    "to": to.0,
                    "toAccount": target.account.0,
                    "outcome": "not_known",
                });
                audit(&mail, action, source, extra).await;
            }
            return Err(write_error(&e));
        }
    };
    let (view, record) = transfer_view(answer);
    if let Some(r) = record {
        let extra = serde_json::json!({
            "scope": "event",
            "to": to.0,
            "toAccount": target.account.0,
            "outcome": r.outcome,
            "way": r.way.map(MoveWay::as_str),
            "copy": r.copy,
        });
        audit(&mail, r.action, source, extra).await;
    }
    Ok(Json(view).into_response())
}

/// The body's checks of a transfer: another calendar, a known mode (one `422` naming
/// both), and a move's revision.
fn transfer_mode(request: &TransferEventRequest, same_calendar: bool) -> ApiResult<TransferMode> {
    let mut problems = crate::settings::Errors::default();
    if same_calendar {
        problems.add(
            "calendarId",
            "invalid",
            "The event is already in this calendar. Choose another one.",
        );
    }
    let mode = TransferMode::parse(&request.mode);
    if mode.is_none() {
        problems.add("mode", "invalid", "Choose move or copy.");
    }
    let problems = problems.into_vec();
    let mode = match mode {
        Some(mode) if problems.is_empty() => mode,
        _ => return Err(AppError::validation(problems)),
    };
    if mode == TransferMode::Move {
        revision_ok(request.revision.as_deref().unwrap_or_default())?;
    }
    Ok(mode)
}

/// What a transfer is recorded as (a change written on the mail server, or maybe written).
struct TransferRecord {
    action: &'static str,
    outcome: &'static str,
    way: Option<MoveWay>,
    copy: bool,
}

/// The view of an open move.
fn open_view(t: OpenTransfer) -> OpenTransferView {
    OpenTransferView {
        id: t.id.to_string(),
        account: t.account.0.to_string(),
        from_calendar_id: t.from_calendar.0.to_string(),
        to_calendar_id: t.to_calendar.0.to_string(),
        summary: t.summary,
        why: t.why.as_str().into(),
        place: t.place.as_str().into(),
        original_event_id: t.original.map(|e| e.0.to_string()),
        event_id: t.event.map(|e| e.0.to_string()),
        can_remove: t.can_remove,
        deleted_id: t.copy.map(|c| c.to_string()),
        started_at: t.started_at,
        split_at: t.split_at,
    }
}

/// The answer of a transfer, and what it is recorded as (nothing when nothing was written).
fn transfer_view(answer: EventTransfer) -> (EventTransferView, Option<TransferRecord>) {
    const MOVED: &str = "mail.calendar_event_moved";
    match answer {
        EventTransfer::Moved { event, way } => (
            EventTransferView {
                outcome: "moved".into(),
                event_id: event.map(|e| e.0.to_string()),
                way: Some(way.as_str().into()),
                ..EventTransferView::default()
            },
            Some(TransferRecord {
                action: MOVED,
                outcome: "moved",
                way: Some(way),
                copy: false,
            }),
        ),
        EventTransfer::Copied {
            event,
            without_people,
        } => (
            EventTransferView {
                outcome: "copied".into(),
                event_id: event.map(|e| e.0.to_string()),
                without_people,
                ..EventTransferView::default()
            },
            Some(TransferRecord {
                action: "mail.calendar_event_copied",
                outcome: "copied",
                way: None,
                copy: false,
            }),
        ),
        // Something may have been written: recorded as a move that
        // stopped half way (or whose outcome is not known).
        EventTransfer::Half(t) => {
            let (why, copy) = (t.why, t.copy.is_some());
            (
                EventTransferView {
                    outcome: "half_done".into(),
                    transfer: Some(open_view(*t)),
                    ..EventTransferView::default()
                },
                Some(TransferRecord {
                    action: MOVED,
                    outcome: why.as_str(),
                    way: None,
                    copy,
                }),
            )
        }
        EventTransfer::Changed(current) => (
            EventTransferView {
                outcome: "changed".into(),
                current: current.map(|e| editor_view(*e)),
                ..EventTransferView::default()
            },
            None,
        ),
        EventTransfer::Gone => (
            EventTransferView {
                outcome: "gone".into(),
                ..EventTransferView::default()
            },
            None,
        ),
        EventTransfer::CopyNotKept => (
            EventTransferView {
                outcome: "copy_not_kept".into(),
                ..EventTransferView::default()
            },
            None,
        ),
    }
}

/// "This One And All After It": splits a repeating event at one of its
/// occurrences. The new series (from that day on, with the change in
/// `fields`) is written first, read back and compared with what was sent;
/// only then is the original ended before that day (only over the version
/// `revision`). The split is recorded first and a copy of the series kept
/// under Recently Deleted until it is finished, so one that stops half way
/// is `half_done` and listed with the open moves. A meeting with people is
/// never split (`mail_action_refused`, with the reason).
#[utoipa::path(
    post,
    path = "/mail/calendars/events/{eventId}/split",
    operation_id = "split_calendar_series",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("eventId" = String, Path, description = "The series' event id")),
    request_body = SplitSeriesRequest,
    responses(
        (status = 200, description = "How it ended", body = SeriesSplitView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such event of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 256 KiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: field problems (as for a change; `revision`); or `mail_action_refused`: a meeting with people, a read-only calendar, a series WeMailIt does not split (extra days, a rule it cannot work out), a day not of the series", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn split_series(
    mail: MailAccess,
    Path(event): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let id = CalendarEventId(parse_id(&event)?);
    let target = mail
        .mail()
        .check_calendar_event(id)
        .await
        .map_err(|e| write_error(&e))?;
    let request: SplitSeriesRequest = match read_json(req, MAX_EVENT_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    revision_ok(&request.revision)?;
    let base = fields_of(request.base)?;
    let fields = fields_of(request.fields)?;
    // A meeting is never split; the first occurrence (the whole series) may
    // still be one the server tells nobody about: the gate as for a change.
    let (budget, gate) = super::calendar_meeting::send_gate(&mail);
    let answer = match mail
        .mail()
        .split_calendar_series(id, request.occurrence, request.revision, base, fields, gate)
        .await
    {
        Ok(answer) => answer,
        Err(e) => {
            // The mail server may have taken a write before the answer was
            // lost: recorded as not known.
            if matches!(
                e.code,
                MailCode::ConnectionFailed | MailCode::Timeout | MailCode::OutcomeUnknown
            ) {
                let extra = serde_json::json!({ "scope": "split", "outcome": "not_known" });
                audit(&mail, "mail.calendar_event_changed", target, extra).await;
            }
            return Err(budget.error(&e));
        }
    };
    let view = match answer {
        SeriesSplit::Split { event } => {
            audit(
                &mail,
                "mail.calendar_event_changed",
                target,
                serde_json::json!({ "scope": "split", "outcome": "split" }),
            )
            .await;
            SeriesSplitView {
                outcome: "split".into(),
                event_id: event.map(|e| e.0.to_string()),
                ..SeriesSplitView::default()
            }
        }
        SeriesSplit::Half(t) => {
            let extra = serde_json::json!({
                "scope": "split",
                "outcome": t.why.as_str(),
                "copy": t.copy.is_some(),
            });
            audit(&mail, "mail.calendar_event_changed", target, extra).await;
            SeriesSplitView {
                outcome: "half_done".into(),
                transfer: Some(open_view(*t)),
                ..SeriesSplitView::default()
            }
        }
        SeriesSplit::Changed(current) => SeriesSplitView {
            outcome: "changed".into(),
            current: current.map(|e| editor_view(*e)),
            ..SeriesSplitView::default()
        },
        SeriesSplit::Gone => SeriesSplitView {
            outcome: "gone".into(),
            ..SeriesSplitView::default()
        },
        SeriesSplit::CopyNotKept => SeriesSplitView {
            outcome: "copy_not_kept".into(),
            ..SeriesSplitView::default()
        },
        SeriesSplit::Invalid(problems) => return Err(invalid(problems)),
    };
    Ok(Json(view).into_response())
}

/// Moves between calendars that ended half done, whose outcome is not
/// known, or that stopped between their steps, each with where the event
/// is now (both calendars are read again).
#[utoipa::path(
    get,
    path = "/mail/calendars/transfers",
    operation_id = "open_calendar_transfers",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The open moves, oldest first", body = OpenTransfersView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn open_transfers(mail: MailAccess) -> ApiResult<Json<OpenTransfersView>> {
    mail.count_calendar(false)?;
    let list = mail
        .mail()
        .open_calendar_transfers()
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(OpenTransfersView {
        transfers: list.into_iter().map(open_view).collect(),
    }))
}

/// The person's choice for an open move: read both calendars again, remove
/// the original (only when `canRemove`, and only the version that was
/// copied), or keep both.
#[utoipa::path(
    post,
    path = "/mail/calendars/transfers/{transferId}",
    operation_id = "resolve_calendar_transfer",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("transferId" = String, Path, description = "Open move id")),
    request_body = ResolveTransferRequest,
    responses(
        (status = 200, description = "How it ended", body = TransferResolvedView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such open move of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`choice`)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute) or `mail_busy` (the move is still running)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn resolve_transfer(
    mail: MailAccess,
    Path(transfer): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let id = parse_id(&transfer)?;
    let request: ResolveTransferRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let Some(choice) = TransferChoice::parse(&request.choice) else {
        let mut e = crate::settings::Errors::default();
        e.add(
            "choice",
            "invalid",
            "Choose check, remove_original or keep_both.",
        );
        return Err(AppError::validation(e.into_vec()));
    };
    let answer = mail
        .mail()
        .resolve_calendar_transfer(id, choice)
        .await
        .map_err(|e| write_error(&e))?;
    let view = match answer {
        TransferResolved::Split { account, calendar } => {
            // The original series was ended (or found ended): recorded as
            // the end of the split.
            audit(
                &mail,
                "mail.calendar_event_changed",
                EventTarget { account, calendar },
                serde_json::json!({
                    "scope": "split",
                    "transfer": id,
                    "choice": request.choice,
                    "outcome": "finished",
                }),
            )
            .await;
            TransferResolvedView {
                outcome: "moved".into(),
                transfer: None,
            }
        }
        TransferResolved::Moved { account, calendar } => {
            // The original was removed (or found removed): recorded as the
            // end of the move.
            audit(
                &mail,
                "mail.calendar_event_moved",
                EventTarget { account, calendar },
                serde_json::json!({
                    "scope": "event",
                    "transfer": id,
                    "choice": request.choice,
                    "outcome": "finished",
                }),
            )
            .await;
            TransferResolvedView {
                outcome: "moved".into(),
                transfer: None,
            }
        }
        TransferResolved::Closed => TransferResolvedView {
            outcome: "closed".into(),
            transfer: None,
        },
        TransferResolved::Open(t) => TransferResolvedView {
            outcome: "open".into(),
            transfer: Some(open_view(*t)),
        },
    };
    Ok(Json(view).into_response())
}

/// Events under Recently Deleted (30 days), newest first.
#[utoipa::path(
    get,
    path = "/mail/calendars/deleted",
    operation_id = "deleted_calendar_events",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "Recently Deleted", body = DeletedEventsView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn deleted_events(mail: MailAccess) -> ApiResult<Json<DeletedEventsView>> {
    mail.count_calendar(false)?;
    let list = mail
        .mail()
        .deleted_calendar_events()
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(DeletedEventsView {
        items: list
            .into_iter()
            .map(|d: DeletedEvent| DeletedEventView {
                id: d.id.to_string(),
                summary: d.summary,
                start: d.start,
                all_day: d.all_day,
                start_date: d.start_date,
                calendar_id: d.calendar.0.to_string(),
                calendar_name: d.calendar_name,
                account: d.account.0.to_string(),
                deleted_at: d.deleted_at,
                people: d.people,
                invited: d.invited,
                your_answer: d.your_answer.map(super::calendar::part_stat_name),
                answers_by_wemailit: d.answers_by_wemailit,
            })
            .collect(),
    }))
}

/// Puts deleted events back on their calendars, only where nothing is.
/// When any copy is unknown, nothing is restored.
#[utoipa::path(
    post,
    path = "/mail/calendars/deleted/restore",
    operation_id = "restore_calendar_events",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = DeletedIdsRequest,
    responses(
        (status = 200, description = "One entry per copy", body = EventRestoresView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: a copy is not yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: no ids or more than 50 (`ids`), or a meeting of yours with people without `inviteAgain` (`inviteAgain`)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute, or the sending limits for the people the calendar server tells) or `mail_busy`", body = ApiError),
    )
)]
pub async fn restore_events(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let request: DeletedIdsRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    if request.ids.is_empty() || request.ids.len() > MAX_RESTORE_EVENTS {
        let mut e = crate::settings::Errors::default();
        e.add(
            "ids",
            if request.ids.is_empty() {
                "required"
            } else {
                "too_many"
            },
            format!("Choose 1 to {MAX_RESTORE_EVENTS} events."),
        );
        return Err(AppError::validation(e.into_vec()));
    }
    let ids = request
        .ids
        .iter()
        .map(|id| parse_id(id))
        .collect::<ApiResult<Vec<i64>>>()?;
    // Your meeting put back invites everyone again: counted.
    let (budget, gate) = super::calendar_meeting::send_gate(&mail);
    let results = mail
        .mail()
        .restore_calendar_events(ids, request.invite_again, gate)
        .await
        .map_err(|e| budget.error(&e))?;
    let mut restored: Vec<(wemailit_core::AccountId, DavCollectionId)> = Vec::new();
    let view = EventRestoresView {
        results: results
            .into_iter()
            .map(|r| {
                let (outcome, event_id) = match r.outcome {
                    EventRestoreOutcome::Restored(id) => {
                        restored.push((r.account, r.calendar));
                        ("restored", id.map(|i| i.0.to_string()))
                    }
                    EventRestoreOutcome::Exists => ("exists", None),
                    EventRestoreOutcome::CalendarGone => ("calendar_gone", None),
                    EventRestoreOutcome::Unavailable => ("unavailable", None),
                    EventRestoreOutcome::NotTried => ("not_tried", None),
                };
                EventRestoreView {
                    id: r.id.to_string(),
                    outcome: outcome.into(),
                    event_id,
                }
            })
            .collect(),
    };
    for (account, calendar) in restored {
        audit(
            &mail,
            "mail.calendar_event_created",
            EventTarget { account, calendar },
            serde_json::json!({ "restored": true }),
        )
        .await;
    }
    Ok(Json(view).into_response())
}

/// Settings → Calendar (the defaults until saved).
#[utoipa::path(
    get,
    path = "/mail/calendar-settings",
    operation_id = "calendar_settings",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The settings", body = CalendarSettingsView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn calendar_settings(mail: MailAccess) -> ApiResult<Json<CalendarSettingsView>> {
    mail.count_calendar(false)?;
    let s = mail
        .mail()
        .calendar_settings()
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(settings_view(s)))
}

/// Saves Settings → Calendar.
#[utoipa::path(
    put,
    path = "/mail/calendar-settings",
    operation_id = "set_calendar_settings",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = CalendarSettingsView,
    responses(
        (status = 200, description = "The settings saved", body = CalendarSettingsView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`invalid`)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute)", body = ApiError),
    )
)]
pub async fn set_calendar_settings(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let request: CalendarSettingsView = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let settings = settings_of(request)?;
    let saved = mail
        .mail()
        .set_calendar_settings(settings)
        .await
        .map_err(|e| write_error(&e))?
        .map_err(invalid)?;
    Ok(Json(settings_view(saved)).into_response())
}

/// The reminders due in a window of at most eight days (`from`, `to` in
/// Unix seconds, `timeZone`), not dismissed; a snoozed one at its snooze's
/// end. From WeMailIt's copy: nothing is asked of the mail server, and
/// reading changes nothing.
#[utoipa::path(
    get,
    path = "/mail/calendars/reminders",
    operation_id = "calendar_reminders",
    tag = "mail",
    security(("session" = [])),
    params(
        ("from" = i64, Query, description = "Start of the window (Unix seconds)"),
        ("to" = i64, Query, description = "End of the window (Unix seconds, exclusive; at most eight days after `from`)"),
        ("timeZone" = String, Query, description = "The viewer's IANA time zone (`Europe/Berlin`)"),
    ),
    responses(
        (status = 200, description = "The reminders", body = RemindersView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 422, description = "`validation_failed`: a wrong window (over eight days) or zone", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn reminders(
    mail: MailAccess,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<RemindersView>> {
    mail.count_calendar(false)?;
    let q = super::calendar::range_query(query.as_deref())?;
    let list = mail
        .mail()
        .calendar_reminders(q.from, q.to, q.time_zone)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(RemindersView {
        items: list.into_iter().map(reminder_view).collect(),
    }))
}

/// Dismisses or snoozes one reminder (kept by WeMailIt for the person,
/// never sent to the mail server).
#[utoipa::path(
    post,
    path = "/mail/calendars/reminders/state",
    operation_id = "set_reminder_state",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = ReminderStateRequest,
    responses(
        (status = 204, description = "Done"),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such event of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: a wrong action, occurrence or snooze", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute)", body = ApiError),
    )
)]
pub async fn set_reminder_state(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let request: ReminderStateRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    // The id in the body is looked up before anything else of it.
    let id = CalendarEventId(parse_id(&request.event_id)?);
    mail.mail()
        .check_calendar_event(id)
        .await
        .map_err(|e| write_error(&e))?;
    let action = match (request.action.as_str(), request.until) {
        ("dismiss", None) => ReminderAction::Dismiss,
        ("snooze", Some(until)) => ReminderAction::Snooze(until),
        _ => {
            let mut e = crate::settings::Errors::default();
            e.add("action", "invalid", "Dismiss, or snooze until a time.");
            return Err(AppError::validation(e.into_vec()));
        }
    };
    mail.mail()
        .set_reminder_state(id, request.occurrence, action)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
