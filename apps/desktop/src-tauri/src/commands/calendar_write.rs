//! Calendars, round two: `mail_calendar_event_editor`,
//! `mail_calendar_event_create`, `mail_calendar_event_update`,
//! `mail_calendar_event_delete`, `mail_calendar_event_transfer`,
//! `mail_calendar_event_split`, `mail_calendar_deleted`,
//! `mail_calendar_restore`, `mail_calendar_settings`,
//! `mail_calendar_set_settings`, `mail_calendar_reminders` and
//! `mail_calendar_reminder_state`, the server's
//! `GET /mail/calendars/events/{eventId}/editor`,
//! `POST /mail/calendars/{calendarId}/events`,
//! `PUT /mail/calendars/events/{eventId}`,
//! `POST /mail/calendars/events/{eventId}/delete`,
//! `POST /mail/calendars/events/{eventId}/transfer`,
//! `POST /mail/calendars/events/{eventId}/split`,
//! `GET /mail/calendars/deleted`, `POST /mail/calendars/deleted/restore`,
//! `GET` and `PUT /mail/calendar-settings`, `GET /mail/calendars/reminders`
//! and `POST /mail/calendars/reminders/state`
//! (`crates/wemailit-server/src/api/calendar_write.rs`), with the same wire
//! shapes, order of checks and error mapping.
//!
//! Each change counts towards `calendar_write` first (60 a minute, the
//! server's `mail_calendar_write`; the reads towards `calendar`), then needs
//! the engine, then looks up the ids in its arguments (and in its `request`
//! where the server's body carries one), and only then reads the `request`.
//! The engine checks the rest: only writable calendars (as the last sync
//! stored them), never over a newer version, line by line, meetings
//! organized by someone else read-only, a copy kept under Recently Deleted
//! before a delete. Titles, places and notes are never logged.
//!
//! A create, update, delete or restore that tells people (the calendar
//! server's invitations, updates and cancellations, or the decline WeMailIt
//! sends itself) is checked against and counted in the sending limits by the
//! engine through a [`SendGate`](wemailit_core::calendar::meeting::SendGate),
//! as on the server ([`super::calendar_meeting::send_gate`]).
//!
//! `mail_calendar_reminder_state` answers `null` (the server's `204`).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::calendar::edit::{EditScope, EventFields, Repeat, RepeatFrequency, RepeatRule};
use wemailit_core::calendar::transfer::{
    EventTransfer, OpenTransfer, SeriesSplit, TransferChoice, TransferMode, TransferResolved,
};
use wemailit_core::calendar::write::{
    AllDayReminder, CalendarSettings, DeletedEvent, EventDelete, EventEditor, EventRestoreOutcome,
    EventWrite, OpenIn, Reminder, ReminderAction, WeekStart, MAX_RESTORE_EVENTS,
};

use wemailit_core::contacts::edit::FieldProblem;
use wemailit_core::{CalendarEventId, DavCollectionId, ErrorCode as MailCode, MailError};

use super::calendar::{check_range, EventsArgs};
use super::error::{mail_error, CommandError, ErrorCode, FieldError};
use super::mail::{id, parse, to_json, MailHost};
use super::wire::NoArgs;

/// The calendar change command names, in [`dispatch`] order.
pub const CALENDAR_WRITE_COMMANDS: &[&str] = &[
    "mail_calendar_event_editor",
    "mail_calendar_event_create",
    "mail_calendar_event_update",
    "mail_calendar_event_delete",
    "mail_calendar_event_transfer",
    "mail_calendar_event_split",
    "mail_calendar_transfers",
    "mail_calendar_transfer_resolve",
    "mail_calendar_deleted",
    "mail_calendar_restore",
    "mail_calendar_settings",
    "mail_calendar_set_settings",
    "mail_calendar_reminders",
    "mail_calendar_reminder_state",
];

/// Largest arguments of `mail_calendar_event_create` and
/// `mail_calendar_event_update`, in bytes of JSON (the server's
/// `MAX_EVENT_BODY_BYTES`).
pub const MAX_EVENT_ARGS_BYTES: usize = 256 * 1024;

// ---------------------------------------------------------------------------
// Fields (the server's)
// ---------------------------------------------------------------------------

/// The server's `RepeatView`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepeatView {
    /// `none`, `kept` or `rule`.
    pub kind: String,
    /// `rule`: `daily`, `weekly`, `monthly` or `yearly`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency: Option<String>,
    /// `rule`: every 1 to 99.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<u32>,
    /// `rule`: the days.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_day: Vec<String>,
    /// `rule`: one day of the month.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_month_day: Vec<i8>,
    /// `rule`: the last day.
    #[serde(default)]
    pub until: Option<String>,
    /// `rule`: how many times.
    #[serde(default)]
    pub count: Option<u32>,
}

/// The server's `EventFieldsView`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventFieldsView {
    /// The title.
    #[serde(default)]
    pub summary: String,
    /// Where.
    #[serde(default)]
    pub location: String,
    /// Notes.
    #[serde(default)]
    pub description: String,
    /// All day.
    #[serde(default)]
    pub all_day: bool,
    /// `YYYY-MM-DD`.
    #[serde(default)]
    pub start_date: String,
    /// `HH:MM`.
    #[serde(default)]
    pub start_time: String,
    /// `YYYY-MM-DD`.
    #[serde(default)]
    pub end_date: String,
    /// `HH:MM`.
    #[serde(default)]
    pub end_time: String,
    /// IANA zone, `UTC` or `null`.
    #[serde(default)]
    pub start_zone: Option<String>,
    /// As `startZone`.
    #[serde(default)]
    pub end_zone: Option<String>,
    /// How it repeats.
    #[serde(default)]
    pub repeat: RepeatView,
    /// Minutes before the start, or `null`.
    #[serde(default)]
    pub reminder: Option<i32>,
    /// Show As Free.
    #[serde(default)]
    pub free: bool,
    /// The people invited (`name@example.com`, no `mailto:`), in stored
    /// order; the organizer (you) is never in the list. At most 100.
    #[serde(default)]
    pub attendees: Vec<String>,
}

fn repeat_problem() -> CommandError {
    CommandError::problem("repeat", "repeat", "Choose how the event repeats.")
}

fn fields_of(v: EventFieldsView) -> Result<EventFields, CommandError> {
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

fn fields_view(f: EventFields) -> EventFieldsView {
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
// Arguments (the server's bodies, ids as numbers)
// ---------------------------------------------------------------------------

/// The server's `CreateEventRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateEventRequest {
    /// Its fields.
    pub fields: EventFieldsView,
}

/// The server's `UpdateEventRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateEventRequest {
    /// One occurrence of a series, or `null`.
    #[serde(default)]
    pub occurrence: Option<i64>,
    /// The revision read.
    pub revision: String,
    /// The fields as read.
    pub base: EventFieldsView,
    /// The fields as edited.
    pub fields: EventFieldsView,
}

/// The server's `DeleteEventRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteEventRequest {
    /// One occurrence of a series, or `null`.
    #[serde(default)]
    pub occurrence: Option<i64>,
    /// Every occurrence.
    #[serde(default)]
    pub series: bool,
    /// The revision read.
    pub revision: String,
    /// Tell the people concerned (default `true`): your meeting, the
    /// attendees get a cancellation; an invitation, a decline goes to the
    /// organizer; a cancelled event, ignored.
    #[serde(default = "told")]
    pub tell: bool,
}

fn told() -> bool {
    true
}

/// The server's `TransferEventRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TransferEventRequest {
    /// The calendar to move or copy it to.
    pub calendar_id: i64,
    /// `move` or `copy`.
    pub mode: String,
    /// `move`: the revision read (required).
    #[serde(default)]
    pub revision: Option<String>,
}

/// The server's `DeletedIdsRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeletedIdsRequest {
    /// 1 to 50 ids.
    pub ids: Vec<i64>,
    /// Put Back And Invite Again: required when any copy is your meeting
    /// with people (Meetings D6).
    #[serde(default)]
    pub invite_again: bool,
}

/// The server's `ReminderStateRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReminderStateRequest {
    /// The event.
    pub event_id: i64,
    /// The occurrence.
    pub occurrence: i64,
    /// `dismiss` or `snooze`.
    pub action: String,
    /// `snooze`: until when (Unix seconds).
    #[serde(default)]
    pub until: Option<i64>,
}

/// `{ eventId, occurrence? }` of `mail_calendar_event_editor` (the server's
/// path and query).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditorArgs {
    /// Event id.
    pub event_id: i64,
    /// One occurrence of a series.
    #[serde(default)]
    pub occurrence: Option<i64>,
}

/// `{ calendarId, request }` of `mail_calendar_event_create`; `request` is
/// read after the id is checked.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarRequestArgs<T = Value> {
    /// Calendar id.
    pub calendar_id: i64,
    /// The server's body.
    pub request: T,
}

/// `{ eventId, request }` of `mail_calendar_event_update` and `_delete`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventRequestArgs<T = Value> {
    /// Event id.
    pub event_id: i64,
    /// The server's body.
    pub request: T,
}

/// `{ request }` of the commands without ids outside their body.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestArgs<T = Value> {
    /// The server's body.
    pub request: T,
}

// ---------------------------------------------------------------------------
// Views (the server's)
// ---------------------------------------------------------------------------

/// The server's `EventEditorView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventEditorView {
    /// The event.
    pub event_id: String,
    /// A changed occurrence: its series' event.
    pub series_event_id: Option<String>,
    /// Its calendar.
    pub calendar_id: String,
    /// Its account.
    pub account_id: String,
    /// The calendar's name.
    pub calendar_name: String,
    /// `single`, `series` or `occurrence`.
    pub scope: String,
    /// The occurrence to send back.
    pub occurrence: Option<i64>,
    /// The version to save against.
    pub revision: Option<String>,
    /// Whether WeMailIt can change it.
    pub editable: bool,
    /// Why not.
    pub not_editable: Option<String>,
    /// What to say about it.
    pub reason: Option<String>,
    /// The fields as stored.
    pub fields: Option<EventFieldsView>,
    /// Fields shown but never changed here.
    pub locked: Vec<String>,
    /// A series: the days changed on their own.
    pub changed_days: Vec<String>,
    /// A series: how many days are left out.
    pub removed_days: u32,
    /// Saving can send the people invited something (`false`: never).
    pub sends_updates: bool,
}

/// The server's `editor_view`.
pub fn editor_view(e: EventEditor) -> EventEditorView {
    EventEditorView {
        event_id: e.event.0.to_string(),
        series_event_id: e.series_event.map(|s| s.0.to_string()),
        calendar_id: e.calendar.0.to_string(),
        account_id: e.account.0.to_string(),
        calendar_name: e.calendar_name,
        scope: match e.scope {
            EditScope::Single => "single",
            EditScope::Series => "series",
            EditScope::Occurrence => "occurrence",
        }
        .into(),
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

/// The server's `EventSaveView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSaveView {
    /// `saved`, `changed` or `gone`.
    pub outcome: String,
    /// `saved`: the event's id here.
    pub event_id: Option<String>,
    /// Stored here too.
    pub kept: bool,
    /// The event as stored now, or the newer version.
    pub current: Option<EventEditorView>,
}

/// The server's `EventDeleteView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventDeleteView {
    /// `deleted`, `changed`, `gone`, `unavailable` or `copy_not_kept`.
    pub outcome: String,
    /// The copy under Recently Deleted.
    pub deleted_id: Option<String>,
    /// `changed`: the version there now.
    pub current: Option<EventEditorView>,
}

/// The server's `EventTransferView`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventTransferView {
    /// `moved`, `copied`, `half_done`, `changed`, `gone` or
    /// `copy_not_kept`.
    pub outcome: String,
    /// The event in the new calendar.
    pub event_id: Option<String>,
    /// `moved`: `server_move` or `copy_then_remove`.
    pub way: Option<String>,
    /// `copied`: the organizer and attendees were left out.
    pub without_people: bool,
    /// `half_done`: the move as recorded.
    pub transfer: Option<OpenTransferView>,
    /// `changed`: the version there now.
    pub current: Option<EventEditorView>,
}

/// The server's `OpenTransferView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(missing_docs)] // the server's fields, described there
pub struct OpenTransferView {
    pub id: String,
    pub account: String,
    pub from_calendar_id: String,
    pub to_calendar_id: String,
    pub summary: String,
    pub why: String,
    pub place: String,
    pub original_event_id: Option<String>,
    pub event_id: Option<String>,
    pub can_remove: bool,
    pub deleted_id: Option<String>,
    pub started_at: i64,
    pub split_at: Option<i64>,
}

/// The server's `SplitSeriesRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(missing_docs)] // the server's fields, described there
pub struct SplitSeriesRequest {
    pub occurrence: i64,
    pub revision: String,
    pub base: EventFieldsView,
    pub fields: EventFieldsView,
}

/// The server's `SeriesSplitView`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(missing_docs)] // the server's fields, described there
pub struct SeriesSplitView {
    /// `split`, `half_done`, `changed`, `gone` or `copy_not_kept`.
    pub outcome: String,
    pub event_id: Option<String>,
    pub transfer: Option<OpenTransferView>,
    pub current: Option<EventEditorView>,
}

/// The server's `OpenTransfersView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(missing_docs)] // the server's fields, described there
pub struct OpenTransfersView {
    pub transfers: Vec<OpenTransferView>,
}

/// The server's `ResolveTransferRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveTransferRequest {
    /// `check`, `remove_original` or `keep_both`.
    pub choice: String,
}

/// `{ transferId, request }` of `mail_calendar_transfer_resolve`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(missing_docs)] // the server's fields, described there
pub struct ResolveTransferArgs {
    pub transfer_id: i64,
    pub request: ResolveTransferRequest,
}

/// The server's `TransferResolvedView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(missing_docs)] // the server's fields, described there
pub struct TransferResolvedView {
    /// `moved`, `closed` or `open`.
    pub outcome: String,
    pub transfer: Option<OpenTransferView>,
}

/// The server's `DeletedEventView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedEventView {
    /// The copy's id.
    pub id: String,
    /// Its title.
    pub summary: String,
    /// Its start (Unix seconds).
    pub start: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day.
    pub start_date: Option<String>,
    /// Its calendar.
    pub calendar_id: String,
    /// That calendar's name.
    pub calendar_name: String,
    /// Mail account id.
    pub account: String,
    /// When it was deleted.
    pub deleted_at: i64,
    /// Your meeting: how many people Put Back invites again.
    pub people: u32,
    /// Someone else's meeting you were invited to.
    pub invited: bool,
    /// `invited`: your answer in the copy.
    pub your_answer: Option<super::calendar::PartStatName>,
    /// `invited`: WeMailIt answers for it, so putting it back sends nothing.
    pub answers_by_wemailit: bool,
}

/// The server's `DeletedEventsView`.
#[derive(Debug, Clone, Serialize)]
pub struct DeletedEventsView {
    /// Newest first.
    pub items: Vec<DeletedEventView>,
}

/// The server's `EventRestoreView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventRestoreView {
    /// The copy's id.
    pub id: String,
    /// `restored`, `exists`, `calendar_gone`, `unavailable`, `not_tried`.
    pub outcome: String,
    /// `restored`: the event's id.
    pub event_id: Option<String>,
}

/// The server's `EventRestoresView`.
#[derive(Debug, Clone, Serialize)]
pub struct EventRestoresView {
    /// In the order asked.
    pub results: Vec<EventRestoreView>,
}

/// The server's `CalendarSettingsView`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarSettingsView {
    /// Minutes before a new timed event, or `null`.
    pub timed_reminder: Option<i32>,
    /// `none`, `day_before` or `on_the_day`.
    pub all_day_reminder: String,
    /// Also show system notifications.
    pub system_notifications: bool,
    /// Play a sound.
    pub sound: bool,
    /// `auto`, `monday`, `sunday` or `saturday`.
    pub week_start: String,
    /// `last`, `day`, `work_week`, `week`, `month` or `agenda`.
    pub open_in: String,
    /// The work week.
    pub work_days: Vec<String>,
    /// `HH:MM`.
    pub work_start: String,
    /// `HH:MM`.
    pub work_end: String,
    /// The zone to show events in, or `null`.
    pub time_zone: Option<String>,
}

fn wire<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn pick<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_value(Value::String(text.to_owned())).ok()
}

/// The server's `settings_view`.
pub fn settings_view(s: CalendarSettings) -> CalendarSettingsView {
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

fn settings_of(v: CalendarSettingsView) -> Result<CalendarSettings, CommandError> {
    let all_day: Option<AllDayReminder> = pick(&v.all_day_reminder);
    let week: Option<WeekStart> = pick(&v.week_start);
    let open: Option<OpenIn> = pick(&v.open_in);
    let mut errors = Vec::new();
    if all_day.is_none() {
        errors.push(problem(
            "allDayReminder",
            "Choose a reminder from the list.",
        ));
    }
    if week.is_none() {
        errors.push(problem("weekStart", "Choose a day from the list."));
    }
    if open.is_none() {
        errors.push(problem("openIn", "Choose a view from the list."));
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
        _ => Err(CommandError::validation(errors)),
    }
}

fn problem(field: &str, message: &str) -> FieldError {
    FieldError {
        field: field.to_owned(),
        code: "invalid".to_owned(),
        message: message.to_owned(),
    }
}

/// The server's `ReminderView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderView {
    /// Event and occurrence.
    pub key: String,
    /// The event.
    pub event_id: String,
    /// The occurrence.
    pub occurrence: i64,
    /// Its calendar.
    pub calendar_id: String,
    /// That calendar's name.
    pub calendar_name: String,
    /// Title.
    pub summary: String,
    /// Where.
    pub location: String,
    /// Start (Unix seconds).
    pub start: i64,
    /// End.
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day.
    pub start_date: Option<String>,
    /// When it is due.
    pub alarm_at: i64,
    /// Snoozed.
    pub snoozed: bool,
}

/// The server's `RemindersView`.
#[derive(Debug, Clone, Serialize)]
pub struct RemindersView {
    /// Earliest first.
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

/// The server's `write_error`.
pub(super) fn write_error(err: &MailError) -> CommandError {
    match err.code {
        MailCode::Refused => CommandError::new(
            422,
            ErrorCode::MailActionRefused,
            &format!("{}.", err.message.trim_end_matches('.')),
        ),
        MailCode::Busy => {
            CommandError::mail_busy("The calendar is being synced. Wait a moment and try again.")
        }
        MailCode::InvalidInput => {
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
            CommandError::problem(field, "invalid", message)
        }
        _ => mail_error(err),
    }
}

/// The server's `invalid`.
pub(super) fn invalid(problems: Vec<FieldProblem>) -> CommandError {
    CommandError::validation(
        problems
            .into_iter()
            .map(|p| FieldError {
                field: p.field,
                code: p.code.to_owned(),
                message: p.message,
            })
            .collect(),
    )
}

pub(super) fn revision_ok(revision: &str) -> Result<(), CommandError> {
    if revision.is_empty() || revision.len() > 1024 {
        return Err(CommandError::problem(
            "revision",
            "revision",
            "Open the event again, then save.",
        ));
    }
    Ok(())
}

fn save_view(write: EventWrite) -> Result<EventSaveView, CommandError> {
    Ok(match write {
        EventWrite::Saved {
            kept,
            event,
            editor,
            ..
        } => EventSaveView {
            outcome: "saved".into(),
            event_id: event.map(|e| e.0.to_string()),
            kept,
            current: editor.map(|e| editor_view(*e)),
        },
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
    })
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Runs calendar change command `name` (one of [`CALENDAR_WRITE_COMMANDS`]).
///
/// # Errors
///
/// The command's error; `not_found` for another name.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_calendar_event_editor" => to_json(event_editor(host, args).await),
        "mail_calendar_event_create" => to_json(create(host, args).await),
        "mail_calendar_event_update" => to_json(update(host, args).await),
        "mail_calendar_event_delete" => to_json(delete(host, args).await),
        "mail_calendar_event_transfer" => to_json(transfer(host, args).await),
        "mail_calendar_event_split" => to_json(split(host, args).await),
        "mail_calendar_transfers" => to_json(transfers(host, args).await),
        "mail_calendar_transfer_resolve" => to_json(resolve_transfer(host, args).await),
        "mail_calendar_deleted" => to_json(deleted(host, args).await),
        "mail_calendar_restore" => to_json(restore(host, args).await),
        "mail_calendar_settings" => to_json(settings(host, args).await),
        "mail_calendar_set_settings" => to_json(set_settings(host, args).await),
        "mail_calendar_reminders" => to_json(reminders(host, args).await),
        "mail_calendar_reminder_state" => to_json(reminder_state(host, args).await),
        _ => Err(CommandError::not_found()),
    }
}

/// The `eventId` of `args`, looked up before anything else of them is read
/// (a foreign, missing or malformed id: `not_found`).
async fn checked_event(
    mail: &wemailit_core::OwnerHandle,
    args: &Value,
) -> Result<CalendarEventId, CommandError> {
    let raw = args
        .get("eventId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let event = CalendarEventId(id(raw)?);
    mail.check_calendar_event(event)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(event)
}

async fn event_editor(host: &MailHost, args: Value) -> Result<EventEditorView, CommandError> {
    host.hit_calendar()?;
    let mail = host.mail()?;
    let event = checked_event(&mail, &args).await?;
    let args: EditorArgs = parse(args)?;
    let editor = mail
        .calendar_event_editor(event, args.occurrence)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(editor_view(editor))
}

async fn create(host: &MailHost, args: Value) -> Result<EventSaveView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let raw = args
        .get("calendarId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let calendar = DavCollectionId(id(raw)?);
    mail.check_calendar(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    let args: CalendarRequestArgs<CreateEventRequest> = parse(args)?;
    let fields = fields_of(args.request.fields)?;
    let (budget, gate) = super::calendar_meeting::send_gate(host);
    let write = mail
        .create_calendar_event(calendar, fields, gate)
        .await
        .map_err(|e| budget.error(&e))?;
    save_view(write)
}

async fn update(host: &MailHost, args: Value) -> Result<EventSaveView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let event = checked_event(&mail, &args).await?;
    let args: EventRequestArgs<UpdateEventRequest> = parse(args)?;
    let request = args.request;
    revision_ok(&request.revision)?;
    let base = fields_of(request.base)?;
    let fields = fields_of(request.fields)?;
    let (budget, gate) = super::calendar_meeting::send_gate(host);
    let write = mail
        .update_calendar_event(
            event,
            request.occurrence,
            request.revision,
            base,
            fields,
            gate,
        )
        .await
        .map_err(|e| budget.error(&e))?;
    save_view(write)
}

async fn delete(host: &MailHost, args: Value) -> Result<EventDeleteView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let event = checked_event(&mail, &args).await?;
    let args: EventRequestArgs<DeleteEventRequest> = parse(args)?;
    let request = args.request;
    revision_ok(&request.revision)?;
    // Whoever is told (a decline WeMailIt sends, or the server's
    // cancellation to the attendees) is checked and counted by the engine.
    let (budget, gate) = super::calendar_meeting::send_gate(host);
    let answer = mail
        .delete_calendar_event(
            event,
            request.occurrence,
            request.series,
            request.revision,
            request.tell,
            gate,
        )
        .await
        .map_err(|e| budget.error(&e))?;
    Ok(match answer {
        EventDelete::Deleted { copy, .. } => EventDeleteView {
            outcome: "deleted".into(),
            deleted_id: copy.map(|c| c.to_string()),
            current: None,
        },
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
        EventDelete::Unavailable { copy, .. } => EventDeleteView {
            outcome: "unavailable".into(),
            deleted_id: copy.map(|c| c.to_string()),
            current: None,
        },
        EventDelete::CopyNotKept => EventDeleteView {
            outcome: "copy_not_kept".into(),
            deleted_id: None,
            current: None,
        },
    })
}

async fn transfer(host: &MailHost, args: Value) -> Result<EventTransferView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let event = checked_event(&mail, &args).await?;
    // The other calendar is looked up the same way, before the rest of the
    // request is read.
    let (to, same) = checked_target(&mail, &args, event).await?;
    let args: EventRequestArgs<TransferEventRequest> = parse(args)?;
    let request = args.request;
    let mode = TransferMode::parse(&request.mode);
    let mut problems = Vec::new();
    if same {
        problems.push(FieldError {
            field: "calendarId".into(),
            code: "invalid".into(),
            message: "The event is already in this calendar. Choose another one.".into(),
        });
    }
    if mode.is_none() {
        problems.push(FieldError {
            field: "mode".into(),
            code: "invalid".into(),
            message: "Choose move or copy.".into(),
        });
    }
    let mode = match mode {
        Some(mode) if problems.is_empty() => mode,
        _ => return Err(CommandError::validation(problems)),
    };
    if mode == TransferMode::Move {
        revision_ok(request.revision.as_deref().unwrap_or_default())?;
    }
    let answer = mail
        .transfer_calendar_event(event, to, mode, request.revision)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(transfer_view(answer))
}

/// The `request.calendarId` of a transfer, looked up like the event (a
/// foreign, missing or malformed id: `not_found`), and whether it is the
/// calendar the event is in already.
async fn checked_target(
    mail: &wemailit_core::OwnerHandle,
    args: &Value,
    event: CalendarEventId,
) -> Result<(DavCollectionId, bool), CommandError> {
    // No calendar named is a malformed body, as on the server (review L9);
    // one that is not an id is not found.
    let named = args
        .get("request")
        .and_then(|r| r.get("calendarId"))
        .ok_or_else(CommandError::invalid_body)?;
    let raw = named.as_i64().ok_or_else(CommandError::not_found)?;
    let to = DavCollectionId(id(raw)?);
    let target = mail.check_calendar(to).await.map_err(|e| write_error(&e))?;
    let source = mail
        .check_calendar_event(event)
        .await
        .map_err(|e| write_error(&e))?;
    Ok((to, target.calendar == source.calendar))
}

/// The server's view of an open move.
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

async fn split(host: &MailHost, args: Value) -> Result<SeriesSplitView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let event = checked_event(&mail, &args).await?;
    let args: EventRequestArgs<SplitSeriesRequest> = parse(args)?;
    let request = args.request;
    revision_ok(&request.revision)?;
    let base = fields_of(request.base)?;
    let fields = fields_of(request.fields)?;
    let (budget, gate) = super::calendar_meeting::send_gate(host);
    let answer = mail
        .split_calendar_series(
            event,
            request.occurrence,
            request.revision,
            base,
            fields,
            gate,
        )
        .await
        .map_err(|e| budget.error(&e))?;
    Ok(match answer {
        SeriesSplit::Split { event } => SeriesSplitView {
            outcome: "split".into(),
            event_id: event.map(|e| e.0.to_string()),
            ..SeriesSplitView::default()
        },
        SeriesSplit::Half(t) => SeriesSplitView {
            outcome: "half_done".into(),
            transfer: Some(open_view(*t)),
            ..SeriesSplitView::default()
        },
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
    })
}

async fn transfers(host: &MailHost, args: Value) -> Result<OpenTransfersView, CommandError> {
    host.hit_calendar()?;
    let mail = host.mail()?;
    let _: NoArgs = parse(args)?;
    let list = mail
        .open_calendar_transfers()
        .await
        .map_err(|e| write_error(&e))?;
    Ok(OpenTransfersView {
        transfers: list.into_iter().map(open_view).collect(),
    })
}

async fn resolve_transfer(
    host: &MailHost,
    args: Value,
) -> Result<TransferResolvedView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let args: ResolveTransferArgs = parse(args)?;
    let transfer = id(args.transfer_id)?;
    let Some(choice) = TransferChoice::parse(&args.request.choice) else {
        return Err(CommandError::problem(
            "choice",
            "invalid",
            "Choose check, remove_original or keep_both.",
        ));
    };
    let answer = mail
        .resolve_calendar_transfer(transfer, choice)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(match answer {
        TransferResolved::Moved { .. } | TransferResolved::Split { .. } => TransferResolvedView {
            outcome: "moved".into(),
            transfer: None,
        },
        TransferResolved::Closed => TransferResolvedView {
            outcome: "closed".into(),
            transfer: None,
        },
        TransferResolved::Open(t) => TransferResolvedView {
            outcome: "open".into(),
            transfer: Some(open_view(*t)),
        },
    })
}

/// The server's view of how a transfer ended.
fn transfer_view(answer: EventTransfer) -> EventTransferView {
    match answer {
        EventTransfer::Moved { event, way } => EventTransferView {
            outcome: "moved".into(),
            event_id: event.map(|e| e.0.to_string()),
            way: Some(way.as_str().into()),
            ..EventTransferView::default()
        },
        EventTransfer::Copied {
            event,
            without_people,
        } => EventTransferView {
            outcome: "copied".into(),
            event_id: event.map(|e| e.0.to_string()),
            without_people,
            ..EventTransferView::default()
        },
        EventTransfer::Half(t) => EventTransferView {
            outcome: "half_done".into(),
            transfer: Some(open_view(*t)),
            ..EventTransferView::default()
        },
        EventTransfer::Changed(current) => EventTransferView {
            outcome: "changed".into(),
            current: current.map(|e| editor_view(*e)),
            ..EventTransferView::default()
        },
        EventTransfer::Gone => EventTransferView {
            outcome: "gone".into(),
            ..EventTransferView::default()
        },
        EventTransfer::CopyNotKept => EventTransferView {
            outcome: "copy_not_kept".into(),
            ..EventTransferView::default()
        },
    }
}

async fn deleted(host: &MailHost, args: Value) -> Result<DeletedEventsView, CommandError> {
    host.hit_calendar()?;
    let mail = host.mail()?;
    let _: NoArgs = parse(args)?;
    let list = mail
        .deleted_calendar_events()
        .await
        .map_err(|e| write_error(&e))?;
    Ok(DeletedEventsView {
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
    })
}

async fn restore(host: &MailHost, args: Value) -> Result<EventRestoresView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let args: RequestArgs<DeletedIdsRequest> = parse(args)?;
    let raw = args.request.ids;
    let invite_again = args.request.invite_again;
    if raw.is_empty() || raw.len() > MAX_RESTORE_EVENTS {
        return Err(CommandError::problem(
            "ids",
            if raw.is_empty() {
                "required"
            } else {
                "too_many"
            },
            &format!("Choose 1 to {MAX_RESTORE_EVENTS} events."),
        ));
    }
    let ids = raw
        .iter()
        .map(|v| id(*v))
        .collect::<Result<Vec<i64>, _>>()?;
    let (budget, gate) = super::calendar_meeting::send_gate(host);
    let results = mail
        .restore_calendar_events(ids, invite_again, gate)
        .await
        .map_err(|e| budget.error(&e))?;
    Ok(EventRestoresView {
        results: results
            .into_iter()
            .map(|r| {
                let (outcome, event_id) = match r.outcome {
                    EventRestoreOutcome::Restored(id) => ("restored", id.map(|i| i.0.to_string())),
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
    })
}

async fn settings(host: &MailHost, args: Value) -> Result<CalendarSettingsView, CommandError> {
    host.hit_calendar()?;
    let mail = host.mail()?;
    let _: NoArgs = parse(args)?;
    let s = mail
        .calendar_settings()
        .await
        .map_err(|e| write_error(&e))?;
    Ok(settings_view(s))
}

async fn set_settings(host: &MailHost, args: Value) -> Result<CalendarSettingsView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let args: RequestArgs<CalendarSettingsView> = parse(args)?;
    let settings = settings_of(args.request)?;
    let saved = mail
        .set_calendar_settings(settings)
        .await
        .map_err(|e| write_error(&e))?
        .map_err(invalid)?;
    Ok(settings_view(saved))
}

async fn reminders(host: &MailHost, args: Value) -> Result<RemindersView, CommandError> {
    host.hit_calendar()?;
    let args: EventsArgs = parse(args)?;
    // Reminders never include declined meetings.
    let q = check_range(EventsArgs {
        show_declined: false,
        ..args
    })?;
    let list = host
        .mail()?
        .calendar_reminders(q.from, q.to, q.time_zone)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(RemindersView {
        items: list.into_iter().map(reminder_view).collect(),
    })
}

async fn reminder_state(host: &MailHost, args: Value) -> Result<(), CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    // The id in the request is looked up before anything else of it.
    let raw = args
        .get("request")
        .and_then(|r| r.get("eventId"))
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let event = CalendarEventId(id(raw)?);
    mail.check_calendar_event(event)
        .await
        .map_err(|e| write_error(&e))?;
    let args: RequestArgs<ReminderStateRequest> = parse(args)?;
    let request = args.request;
    let action = match (request.action.as_str(), request.until) {
        ("dismiss", None) => ReminderAction::Dismiss,
        ("snooze", Some(until)) => ReminderAction::Snooze(until),
        _ => {
            return Err(CommandError::problem(
                "action",
                "invalid",
                "Dismiss, or snooze until a time.",
            ))
        }
    };
    mail.set_reminder_state(event, request.occurrence, action)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeat_must_be_one_of_the_kinds() {
        let mut v = EventFieldsView::default();
        v.repeat.kind = "sometimes".into();
        assert_eq!(fields_of(v).unwrap_err().status, 422);
        let mut v = EventFieldsView::default();
        v.repeat.kind = "rule".into();
        v.repeat.frequency = Some("hourly".into());
        assert_eq!(fields_of(v).unwrap_err().status, 422);
        let mut v = EventFieldsView::default();
        v.repeat.kind = "rule".into();
        v.repeat.frequency = Some("weekly".into());
        assert!(matches!(fields_of(v).unwrap().repeat, Repeat::Rule(_)));
    }

    #[test]
    fn fields_go_there_and_back() {
        let mut v = EventFieldsView {
            summary: "Stand-up".into(),
            start_date: "2026-03-29".into(),
            start_time: "09:00".into(),
            end_date: "2026-03-29".into(),
            end_time: "09:15".into(),
            start_zone: Some("Europe/Berlin".into()),
            end_zone: Some("Europe/Berlin".into()),
            reminder: Some(15),
            ..EventFieldsView::default()
        };
        v.repeat.kind = "none".into();
        let back = fields_view(fields_of(v.clone()).unwrap());
        assert_eq!(
            serde_json::to_value(back).unwrap(),
            serde_json::to_value(v).unwrap()
        );
    }

    #[test]
    fn a_delete_tells_unless_asked_not_to() {
        let told: DeleteEventRequest =
            serde_json::from_value(serde_json::json!({ "revision": "\"1\"" })).unwrap();
        assert!(told.tell && !told.series && told.occurrence.is_none());
        let quiet: DeleteEventRequest =
            serde_json::from_value(serde_json::json!({ "revision": "\"1\"", "tell": false }))
                .unwrap();
        assert!(!quiet.tell);
        assert!(serde_json::from_value::<DeleteEventRequest>(
            serde_json::json!({ "revision": "\"1\"", "tell": "no" })
        )
        .is_err());
    }

    #[test]
    fn invalid_input_of_a_meeting_names_its_field() {
        let err = |field| MailError {
            retry_after: None,
            picture: None,
            code: MailCode::InvalidInput,
            message: "x".into(),
            field,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        };
        for (field, wire) in [
            (Some("tell"), "tell"),
            (Some("answer"), "answer"),
            (Some("comment"), "comment"),
            (Some("calendarId"), "calendarId"),
            (Some("confirmUnverified"), "confirmUnverified"),
            (Some("timeZone"), "timeZone"),
            (Some("answerAsSelf"), "answerAsSelf"),
            (Some("inviteAgain"), "inviteAgain"),
            (Some("folder"), "request"),
            (None, "request"),
        ] {
            let e = write_error(&err(field));
            assert_eq!(e.status, 422);
            assert_eq!(e.fields.unwrap()[0].field, wire, "{field:?}");
        }
    }

    #[test]
    fn settings_need_known_choices() {
        let mut view = settings_view(CalendarSettings::default());
        assert!(settings_of(view.clone()).is_ok());
        view.week_start = "friday".into();
        view.open_in = "year".into();
        let err = settings_of(view).unwrap_err();
        assert_eq!(err.status, 422);
    }

    #[test]
    fn a_revision_is_bounded() {
        assert!(revision_ok("\"1\"").is_ok());
        assert!(revision_ok("").is_err());
        assert!(revision_ok(&"x".repeat(1025)).is_err());
    }
}
