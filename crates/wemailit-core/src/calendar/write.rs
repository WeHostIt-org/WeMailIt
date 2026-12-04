//! What writing events answers (Calendar round two): the editor, the
//! outcome of a save or a delete, Recently Deleted, Settings → Calendar and
//! reminders. The engine's side is `engine::calendar_write`; the text work
//! is [`super::edit`].
//!
//! The fields are named as on the wire (`docs/api` and the views), so they
//! are not documented one by one.
#![allow(missing_docs)]

use serde::{Deserialize, Serialize};

use super::edit::{EditScope, EventFields, NotEditable};
use crate::contacts::edit::FieldProblem;
use crate::model::{AccountId, CalendarEventId, DavCollectionId};

/// Largest item WeMailIt writes (bytes).
pub const MAX_EVENT_ITEM_BYTES: usize = 1024 * 1024;
/// Most copies one restore request puts back.
pub const MAX_RESTORE_EVENTS: usize = 50;
/// Longest reminders window asked for at once (seconds).
pub const MAX_REMINDER_WINDOW: i64 = 8 * 86_400;
/// Most reminders answered at once.
pub const MAX_REMINDERS: usize = 200;
/// Latest a reminder may be snoozed to, from now (seconds).
pub const MAX_SNOOZE: i64 = 7 * 86_400;

/// An event as the editor opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventEditor {
    /// The event (a series, an event, or a changed occurrence).
    pub event: CalendarEventId,
    /// For a changed occurrence: its series' event, when stored.
    pub series_event: Option<CalendarEventId>,
    pub calendar: DavCollectionId,
    pub account: AccountId,
    pub calendar_name: String,
    /// Which event a save changes.
    pub scope: EditScope,
    /// The occurrence of the series edited ("This Event Only"), frame
    /// seconds, when it is not changed on its own yet.
    pub occurrence: Option<i64>,
    /// The version saved against (the stored `ETag`).
    pub revision: Option<String>,
    /// Why it cannot be changed, if it cannot.
    pub not_editable: Option<NotEditable>,
    /// The fields as stored (`None` when not editable).
    pub fields: Option<EventFields>,
    pub locked: Vec<&'static str>,
    pub changed_days: Vec<String>,
    pub removed_days: u32,
    /// Saving can send the people invited something: the event has
    /// attendees, or attendees can be added. `false`: nothing is ever sent
    /// for this event's save (the web then never says "Send Updates"); when
    /// `true`, it is sent only when the times, repeat, place or attendees
    /// change ([`crate::calendar::edit::UPDATE_FIELDS`]).
    pub sends_updates: bool,
}

/// The calendar of an event or a new event, as looked up before a change
/// (what an audit entry names, whatever the change ends as).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventTarget {
    pub account: AccountId,
    pub calendar: DavCollectionId,
}

/// How a save ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventWrite {
    /// Saved on the server. `kept`: stored here too (else it shows after
    /// the next sync); `editor`: the event as stored now; `changed`: the
    /// mail server was written to (`false`: nothing differed, nothing was
    /// written); `scope`: which event was changed.
    Saved {
        kept: bool,
        event: Option<CalendarEventId>,
        editor: Option<Box<EventEditor>>,
        changed: bool,
        scope: EditScope,
    },
    /// Changed elsewhere: nothing written; the version there now, if read.
    Changed(Option<Box<EventEditor>>),
    /// Gone from the server.
    Gone,
    /// The fields are not right.
    Invalid(Vec<FieldProblem>),
}

/// How a delete ended. `whole`: the whole event (its item) was deleted,
/// else one day of a series (the series changed); `copy`: the copy under
/// Recently Deleted (a whole event, or a day changed on its own, kept as an
/// event of its own).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventDelete {
    /// Deleted.
    Deleted { copy: Option<i64>, whole: bool },
    /// Changed elsewhere: nothing deleted; the version there now, if read.
    Changed(Option<Box<EventEditor>>),
    /// Gone from the server already (the copy kept, if one was).
    Gone { copy: Option<i64>, whole: bool },
    /// No answer from the server: it may have happened; the copy is kept in
    /// case it did.
    Unavailable { copy: Option<i64>, whole: bool },
    /// No copy could be kept, so nothing was deleted.
    CopyNotKept,
}

/// An event under Recently Deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedEvent {
    pub id: i64,
    pub account: AccountId,
    pub calendar: DavCollectionId,
    pub calendar_name: String,
    pub summary: String,
    /// Its start (instant; all-day: UTC midnight).
    pub start: i64,
    pub all_day: bool,
    pub start_date: Option<String>,
    pub deleted_at: i64,
    /// The account's own meeting: how many people Put Back invites again
    /// (the calendar server sends them the invitation; Meetings D6). 0
    /// otherwise.
    pub people: u32,
    /// Someone else's meeting the account was invited to.
    pub invited: bool,
    /// `invited`: the account's answer in the copy.
    pub your_answer: Option<crate::calendar::PartStat>,
    /// `invited`: WeMailIt answers for the copy (`SCHEDULE-AGENT=CLIENT`),
    /// so putting it back sends nothing.
    pub answers_by_wemailit: bool,
}

/// How restoring one deleted event ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventRestoreOutcome {
    /// Put back (its id here, if kept).
    Restored(Option<CalendarEventId>),
    /// Something is at its address on the server already (the copy stays).
    Exists,
    /// Its calendar is gone, hidden or read-only now.
    CalendarGone,
    /// No answer (the copy stays).
    Unavailable,
    /// Not tried: an earlier one could not be done.
    NotTried,
}

/// One copy of a restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRestoreResult {
    pub id: i64,
    pub account: AccountId,
    pub calendar: DavCollectionId,
    pub outcome: EventRestoreOutcome,
}

/// The day a calendar week starts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WeekStart {
    /// As the browser or computer's language says.
    #[default]
    Auto,
    Monday,
    Sunday,
    Saturday,
}

/// The view Calendar opens in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OpenIn {
    /// The last view used.
    #[default]
    Last,
    Day,
    WorkWeek,
    Week,
    Month,
    Agenda,
}

/// The reminder new all-day events get.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AllDayReminder {
    /// None.
    #[default]
    None,
    /// 09:00 the day before (900 minutes before the day starts).
    DayBefore,
    /// 09:00 on the day (540 minutes after it starts).
    OnTheDay,
}

/// Settings → Calendar of one person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarSettings {
    /// Minutes before a new timed event's start (`None`: no reminder).
    pub timed_reminder: Option<i32>,
    pub all_day_reminder: AllDayReminder,
    /// Also show system notifications (as the browser allows).
    pub system_notifications: bool,
    /// Play a sound with a reminder.
    pub sound: bool,
    pub week_start: WeekStart,
    pub open_in: OpenIn,
    /// The work week's days (`MO` … `SU`).
    pub work_days: Vec<String>,
    /// `HH:MM`.
    pub work_start: String,
    /// `HH:MM`.
    pub work_end: String,
    /// The zone events are shown in (`None`: the browser's or computer's).
    pub time_zone: Option<String>,
}

impl Default for CalendarSettings {
    fn default() -> Self {
        Self {
            timed_reminder: Some(15),
            all_day_reminder: AllDayReminder::None,
            system_notifications: false,
            sound: false,
            week_start: WeekStart::Auto,
            open_in: OpenIn::Last,
            work_days: ["MO", "TU", "WE", "TH", "FR"]
                .iter()
                .map(|d| (*d).to_owned())
                .collect(),
            work_start: "08:00".to_owned(),
            work_end: "18:00".to_owned(),
            time_zone: None,
        }
    }
}

impl CalendarSettings {
    /// What is wrong with these settings (field names as sent).
    pub fn problems(&self) -> Vec<FieldProblem> {
        let mut out = Vec::new();
        let bad = |field: &str, message: &str| FieldProblem {
            field: field.to_owned(),
            code: "invalid",
            message: message.to_owned(),
        };
        if let Some(m) = self.timed_reminder {
            if !(0..=super::edit::MAX_REMINDER_BEFORE).contains(&m) {
                out.push(bad("timedReminder", "Choose a reminder from the list."));
            }
        }
        let days = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
        let mut seen: Vec<&str> = Vec::new();
        for d in &self.work_days {
            if !days.contains(&d.as_str()) || seen.contains(&d.as_str()) {
                out.push(bad("workDays", "Choose the days of the work week."));
                break;
            }
            seen.push(d);
        }
        if self.work_days.is_empty() {
            out.push(bad("workDays", "Choose at least one day."));
        }
        let hm = |t: &str| -> Option<u32> {
            let (h, m) = t.split_once(':')?;
            // Two digits each: `parse` would take a sign (`+8`).
            if h.len() != 2
                || m.len() != 2
                || !h.bytes().chain(m.bytes()).all(|c| c.is_ascii_digit())
            {
                return None;
            }
            let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
            (h < 24 && m < 60).then_some(h * 60 + m)
        };
        match (hm(&self.work_start), hm(&self.work_end)) {
            (Some(s), Some(e)) if s < e => {}
            (Some(_), Some(_)) => out.push(bad("workEnd", "The end must be after the start.")),
            _ => out.push(bad("workStart", "Enter a time (HH:MM).")),
        }
        if let Some(z) = &self.time_zone {
            if z.chars().count() > super::MAX_ZONE_CHARS || !super::known_zone(z) {
                out.push(bad("timeZone", "Choose a time zone from the list."));
            }
        }
        out
    }
}

/// A reminder due in a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    pub event: CalendarEventId,
    /// The occurrence (frame seconds; the event's own start when it does
    /// not repeat).
    pub occurrence: i64,
    pub calendar: DavCollectionId,
    pub calendar_name: String,
    pub summary: String,
    pub location: String,
    /// The occurrence's start and end (instants).
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub start_date: Option<String>,
    /// When it is due (instant): the alarm, or the end of a snooze.
    pub alarm_at: i64,
    pub snoozed: bool,
}

/// What the person did with a reminder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReminderAction {
    Dismiss,
    /// Until this instant.
    Snooze(i64),
}
