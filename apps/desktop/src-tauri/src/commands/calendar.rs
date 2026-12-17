//! Calendars, round one: `mail_calendars`, `mail_calendar_sync`,
//! `mail_calendar_sync_status`, `mail_calendar_set_shown`,
//! `mail_calendar_events`, `mail_calendar_event` and `mail_calendar_search`
//! (the stored events, searched on this computer: works offline), the local
//! owner's read-only calendars found and synced through the DAV base
//! ([`wemailit_core::calendar`]). The server's `/mail/calendars`,
//! `/mail/accounts/{accountId}/calendars/sync` and `/mail/calendars/...`
//! routes (`crates/wemailit-server/src/api/calendar.rs`), with the same wire
//! shapes, validation and error mapping.
//!
//! Every command counts towards its window before anything is looked at:
//! `calendar` (300 a minute, the server's `mail_calendar`) for the reads and
//! show/hide, `calendar_sync` (20 in 5 minutes, `mail_calendar_sync`) for
//! starting a sync. Showing a hidden calendar (not downloaded while hidden)
//! also counts one `calendar_sync` and, when that window allows, starts the
//! account's calendar sync without waiting. Event text is never logged.
//!
//! All event text comes from the mail server: the web client shows it as
//! text only, and nothing named in an event is fetched.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::calendar::search::{
    EventSearch, SearchField, SearchResults, MAX_SEARCH_CHARS, MAX_SEARCH_WORDS,
};
use wemailit_core::calendar::{
    AccountCalendars, Calendar, CalendarList, CalendarOutcome, CalendarSync, CalendarSyncState,
    EventDetails, EventQuery, EventRange, EventStatus, Frequency, MeetingRole, Occurrence,
    PartStat, Person, RepliesBy, Role, RuleSummary, MAX_RANGE_SECONDS,
};
use wemailit_core::{AccountId, CalendarEventId, DavCollectionId};

use super::contacts::TriedView;
use super::error::{mail_error, CommandError, FieldError};
use super::mail::{id, parse, MailHost};
use super::wire::{AccountArgs, NoArgs};

/// How long `mail_calendar_sync` waits before answering with where the sync
/// stands (the server's `CALENDAR_SYNC_WAIT`).
pub const CALENDAR_SYNC_WAIT: Duration = Duration::from_secs(2);

/// The calendar command names, in [`dispatch`] order.
pub const CALENDAR_COMMANDS: &[&str] = &[
    "mail_calendars",
    "mail_calendar_sync",
    "mail_calendar_sync_status",
    "mail_calendar_set_shown",
    "mail_calendar_events",
    "mail_calendar_event",
    "mail_calendar_search",
];

// ---------------------------------------------------------------------------
// Views (the server's, field for field)
// ---------------------------------------------------------------------------

/// The calendars of every account the session sees.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarsView {
    /// The person has asked for calendars once (Find Calendars, or any
    /// calendar sync they started). Until then nothing is looked for by
    /// itself.
    pub found: bool,
    /// One entry per mail account, in the order of `GET /mail/accounts`.
    pub accounts: Vec<AccountCalendarsView>,
}

/// The calendars of one account.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountCalendarsView {
    /// Mail account id.
    pub account_id: String,
    /// Its event calendars (task-only ones left out), hidden ones too, in
    /// the order found.
    pub calendars: Vec<CalendarView>,
    /// Its calendar sync.
    pub sync: CalendarSyncView,
}

/// A calendar.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarView {
    /// Calendar id.
    pub id: String,
    /// Mail account id.
    pub account_id: String,
    /// Its name on the mail server (show as text only), or the last part of
    /// its address.
    pub name: String,
    /// The theme colour shown, 1 to 6 (`--cal-1` … `--cal-6`): the nearest
    /// to the server's colour, else one picked by the calendar's id (it
    /// does not change when other calendars come or go).
    pub color_index: u8,
    /// The server's colour (`#rrggbb`), when it gives one.
    pub server_color: Option<String>,
    /// The mail server does not let this account change it (shared with
    /// you read-only). Every calendar is read-only in WeMailIt for now.
    pub read_only: bool,
    /// Shown in WeMailIt (kept by WeMailIt, never sent to the server).
    /// Shared read-only calendars start hidden. A hidden calendar is not
    /// downloaded (`events` 0) until it is shown.
    pub shown: bool,
    /// Events stored (each series once).
    pub events: u32,
    /// When it was last brought up to date completely (Unix seconds).
    pub last_synced_at: Option<i64>,
    /// A calendar subscribed by address: WeMailIt's own, read only, never
    /// on the mail server (null for the mail server's calendars).
    pub subscription: Option<super::calendar_subscribe::SubscriptionView>,
}

/// Where a calendar sync stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarSyncStateName {
    /// None since the server started.
    Idle,
    /// Running.
    Running,
    /// Ended (see `outcome`).
    Finished,
}

/// How a calendar sync ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarOutcomeName {
    /// The calendars were found and synced.
    Synced,
    /// No calendar service was found on the account's mail host (`tried`).
    NoneFound,
    /// The mail server refused the saved mailbox password for calendars.
    SignInRefused,
    /// The calendar service could not be reached or used (`reason`).
    Unavailable,
    /// A storage limit was reached (`limit`); what was stored is kept.
    TooLargeToKeep,
    /// Another problem (`errorCode`).
    Failed,
}

/// The calendar sync of an account.
#[allow(clippy::struct_excessive_bools)] // the wire shape, one flag per fact
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarSyncView {
    /// Idle, running or finished.
    pub state: CalendarSyncStateName,
    /// Events of the account stored now.
    pub events: u32,
    /// While running: when it started (Unix seconds).
    pub started_at: Option<i64>,
    /// While running: still finding the calendars.
    pub finding: bool,
    /// While running: calendars done so far.
    pub calendars_done: u32,
    /// While running: calendars found (0 while finding).
    pub calendars_total: u32,
    /// When finished: when it ended (Unix seconds).
    pub finished_at: Option<i64>,
    /// When finished: how.
    pub outcome: Option<CalendarOutcomeName>,
    /// `synced`: whether every calendar is completely up to date.
    pub complete: bool,
    /// `none_found`: the addresses asked, always on the account's own mail
    /// host, and what each gave.
    pub tried: Vec<TriedView>,
    /// `unavailable`: `unreachable`, `no_answer`, `not_https`, `tls` or
    /// `not_allowed`.
    pub reason: Option<String>,
    /// `too_large_to_keep`: `collection`, `account` or `owner`.
    pub limit: Option<String>,
    /// `failed`: the error code.
    pub error_code: Option<String>,
    /// `failed`: a fixed message to show.
    pub error_message: Option<String>,
    /// A calendar sync of the account runs now.
    pub running: bool,
    /// The running sync was started by background sync.
    pub background: bool,
    /// When the account's calendars were last brought up to date (Unix
    /// seconds), also after a restart.
    pub last_synced_at: Option<i64>,
    /// When finished: the calendars that could not be synced (the others
    /// were).
    pub failed_calendars: Vec<String>,
}

/// Turns a value serialised as a plain string (a `snake_case` enum) into it.
fn wire_name<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The fixed text of a calendar sync that failed for another reason.
fn failed_message(code: wemailit_core::ErrorCode) -> String {
    use wemailit_core::ErrorCode as C;
    match code {
        C::AuthenticationFailed => {
            "No mailbox password is saved for this account. Sign in with your Mail Account again."
        }
        C::Busy => "The mail server connection is busy. Try again in a moment.",
        C::Timeout => "The mail server did not answer in time.",
        _ => "The calendars could not be synced. Try again later.",
    }
    .to_owned()
}

impl CalendarSyncView {
    /// The view of `sync`.
    pub fn of(sync: CalendarSync) -> Self {
        let mut view = Self {
            state: CalendarSyncStateName::Idle,
            events: sync.events,
            started_at: None,
            finding: false,
            calendars_done: 0,
            calendars_total: 0,
            finished_at: None,
            outcome: None,
            complete: false,
            tried: Vec::new(),
            reason: None,
            limit: None,
            error_code: None,
            error_message: None,
            running: sync.running(),
            background: sync.background,
            last_synced_at: sync.last_synced_at,
            failed_calendars: Vec::new(),
        };
        match sync.state {
            CalendarSyncState::Idle => {}
            CalendarSyncState::Running {
                started_at,
                finding,
                calendars_done,
                calendars_total,
            } => {
                view.state = CalendarSyncStateName::Running;
                view.started_at = Some(started_at);
                view.finding = finding;
                view.calendars_done = calendars_done;
                view.calendars_total = calendars_total;
            }
            CalendarSyncState::Finished {
                at,
                outcome,
                failed,
            } => {
                view.state = CalendarSyncStateName::Finished;
                view.finished_at = Some(at);
                view.failed_calendars = failed.into_iter().map(|c| c.0.to_string()).collect();
                view.outcome = Some(match outcome {
                    CalendarOutcome::Synced { complete, .. } => {
                        view.complete = complete;
                        CalendarOutcomeName::Synced
                    }
                    CalendarOutcome::NoneFound { tried } => {
                        view.tried = tried
                            .into_iter()
                            .map(|t| TriedView {
                                url: t.url,
                                reason: wire_name(&t.reason),
                            })
                            .collect();
                        CalendarOutcomeName::NoneFound
                    }
                    CalendarOutcome::SignInRefused => CalendarOutcomeName::SignInRefused,
                    CalendarOutcome::Unavailable { reason } => {
                        view.reason = Some(wire_name(&reason));
                        CalendarOutcomeName::Unavailable
                    }
                    CalendarOutcome::TooLargeToKeep { limit } => {
                        view.limit = Some(wire_name(&limit));
                        CalendarOutcomeName::TooLargeToKeep
                    }
                    CalendarOutcome::Failed { error } => {
                        view.error_code = Some(error.code.as_str().to_owned());
                        view.error_message = Some(failed_message(error.code));
                        CalendarOutcomeName::Failed
                    }
                });
            }
        }
        view
    }
}

impl CalendarView {
    /// The view of `c`.
    pub fn of(c: Calendar) -> Self {
        Self {
            id: c.id.0.to_string(),
            account_id: c.account.0.to_string(),
            name: c.name,
            color_index: c.color_index,
            server_color: c.server_color,
            read_only: c.read_only,
            shown: c.shown,
            events: c.events,
            last_synced_at: c.last_synced_at,
            subscription: c
                .subscription
                .map(super::calendar_subscribe::SubscriptionView::of),
        }
    }
}

/// The view of every calendar.
pub fn calendars_view(list: CalendarList) -> CalendarsView {
    CalendarsView {
        found: list.found,
        accounts: list
            .accounts
            .into_iter()
            .map(|a: AccountCalendars| AccountCalendarsView {
                account_id: a.account.0.to_string(),
                calendars: a.calendars.into_iter().map(CalendarView::of).collect(),
                sync: CalendarSyncView::of(a.sync),
            })
            .collect(),
    }
}

/// Confirmed, tentative or cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventStatusName {
    /// Confirmed (or no status given).
    Confirmed,
    /// Tentative (shown striped).
    Tentative,
    /// Cancelled by the organizer (shown struck through, never hidden).
    Cancelled,
}

fn status_name(s: EventStatus) -> EventStatusName {
    match s {
        EventStatus::Confirmed => EventStatusName::Confirmed,
        EventStatus::Tentative => EventStatusName::Tentative,
        EventStatus::Cancelled => EventStatusName::Cancelled,
    }
}

/// One occurrence of an event in a range.
#[allow(clippy::struct_excessive_bools)] // one flag per look
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OccurrenceView {
    /// Unique within the answer and stable across answers.
    pub key: String,
    /// The event (a series or one changed occurrence) for `GET
    /// /mail/calendars/events/{eventId}`.
    pub event_id: String,
    /// Calendar id.
    pub calendar_id: String,
    /// Mail account id.
    pub account_id: String,
    /// Title (show as text only).
    pub summary: String,
    /// Location (show as text only).
    pub location: String,
    /// Start (Unix seconds; floating and all-day times in the asked zone).
    pub start: i64,
    /// End (Unix seconds, never before the start).
    pub end: i64,
    /// All day: place it by `startDate` and `endDate`.
    pub all_day: bool,
    /// All day: the first day (`YYYY-MM-DD`).
    pub start_date: Option<String>,
    /// All day: the day after the last (`YYYY-MM-DD`, exclusive).
    pub end_date: Option<String>,
    /// The event's own IANA zone when it was made in one; null for UTC,
    /// floating and all-day events.
    pub time_zone: Option<String>,
    /// Confirmed, tentative or cancelled.
    pub status: EventStatusName,
    /// Shown as free (`TRANSP:TRANSPARENT`).
    pub free: bool,
    /// Part of a series.
    pub repeats: bool,
    /// One changed occurrence of a series.
    pub changed: bool,
    /// A series WeMailIt cannot expand: only its first occurrence is shown.
    pub rule_unsupported: bool,
    /// Its calendar is read-only.
    pub read_only: bool,
    /// Your answer when you are invited (null otherwise). Declined ones are
    /// returned only with `showDeclined`. `tentative` and `needs_action` are
    /// drawn tentative.
    pub my_answer: Option<PartStatName>,
    /// Someone else's meeting you declined (only in a range asked with
    /// `showDeclined`, and in its details).
    pub declined: bool,
}

fn occurrence_view(o: Occurrence) -> OccurrenceView {
    OccurrenceView {
        key: o.key,
        event_id: o.event.0.to_string(),
        calendar_id: o.calendar.0.to_string(),
        account_id: o.account.0.to_string(),
        summary: o.summary,
        location: o.location,
        start: o.start,
        end: o.end,
        all_day: o.all_day,
        start_date: o.start_date,
        end_date: o.end_date,
        time_zone: o.time_zone,
        status: status_name(o.status),
        free: o.free,
        repeats: o.repeats,
        changed: o.changed,
        rule_unsupported: o.rule_unsupported,
        read_only: o.read_only,
        my_answer: o.my_answer.map(part_stat_name),
        declined: o.declined,
    }
}

/// The occurrences of the shown calendars in a range.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventRangeView {
    /// The range asked for (Unix seconds).
    pub from: i64,
    /// The end of the range asked for (Unix seconds, exclusive).
    pub to: i64,
    /// The zone asked for.
    pub time_zone: String,
    /// In order: all-day ones first, then by start.
    pub occurrences: Vec<OccurrenceView>,
    /// Some were left out (at most 3 000 occurrences, 400 of one event, and
    /// a bounded amount of work and data, shared fairly between the
    /// calendars).
    pub truncated: bool,
}

fn range_view(range: EventRange, from: i64, to: i64, time_zone: String) -> EventRangeView {
    EventRangeView {
        from,
        to,
        time_zone,
        occurrences: range.occurrences.into_iter().map(occurrence_view).collect(),
        truncated: range.truncated,
    }
}

/// Where a search result matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchFieldName {
    /// The title.
    Title,
    /// The place.
    Place,
    /// The notes.
    Notes,
    /// The organizer or an attendee (name or address).
    People,
}

/// One event found by a search.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSearchHitView {
    /// The occurrence shown (a repeating event's next one, else its latest).
    pub occurrence: OccurrenceView,
    /// Not ended yet at `now`.
    pub upcoming: bool,
    /// Where the words were found.
    pub matched: Vec<SearchFieldName>,
    /// When the title did not match: a piece of the notes, or the person.
    pub excerpt: Option<String>,
    /// How a repeating event repeats (absent for one that does not, and for
    /// a day changed on its own).
    pub rule: Option<RuleView>,
}

/// What a search of events found.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSearchView {
    /// Start of the window searched (Unix seconds).
    pub from: i64,
    /// End of the window searched (Unix seconds).
    pub to: i64,
    /// When upcoming and past were told apart (Unix seconds).
    pub now: i64,
    /// The zone asked for.
    pub time_zone: String,
    /// Upcoming ones first (soonest first), then past ones (newest first).
    pub results: Vec<EventSearchHitView>,
    /// Not everything could be searched or shown: the results may be
    /// incomplete, even when there are none.
    pub truncated: bool,
}

fn search_view(found: SearchResults, time_zone: String) -> EventSearchView {
    EventSearchView {
        from: found.from,
        to: found.to,
        now: found.now,
        time_zone,
        results: found
            .hits
            .into_iter()
            .map(|h| EventSearchHitView {
                occurrence: occurrence_view(h.occurrence),
                upcoming: h.upcoming,
                matched: h
                    .matched
                    .into_iter()
                    .map(|f| match f {
                        SearchField::Title => SearchFieldName::Title,
                        SearchField::Place => SearchFieldName::Place,
                        SearchField::Notes => SearchFieldName::Notes,
                        SearchField::People => SearchFieldName::People,
                    })
                    .collect(),
                excerpt: h.excerpt,
                rule: h.rule.map(rule_view),
            })
            .collect(),
        truncated: found.truncated,
    }
}

/// An attendee's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PartStatName {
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

/// The wire name of an answer (the server's `part_stat_name`).
pub(super) fn part_stat_name(s: PartStat) -> PartStatName {
    match s {
        PartStat::Accepted => PartStatName::Accepted,
        PartStat::Declined => PartStatName::Declined,
        PartStat::Tentative => PartStatName::Tentative,
        PartStat::NeedsAction => PartStatName::NeedsAction,
        PartStat::Delegated => PartStatName::Delegated,
    }
}

/// Your part in a meeting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingRoleName {
    /// No attendees.
    None,
    /// Your meeting.
    Organizer,
    /// Someone else's meeting you are invited to.
    Attendee,
}

/// Who sends your answer to the organizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepliesByName {
    /// The calendar server.
    Server,
    /// WeMailIt (an answer mail through the normal send path).
    Wemailit,
}

/// The server's `replies_by_name`.
pub(super) fn replies_by_name(r: RepliesBy) -> RepliesByName {
    match r {
        RepliesBy::Server => RepliesByName::Server,
        RepliesBy::Wemailit => RepliesByName::Wemailit,
    }
}

/// An attendee's role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleName {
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
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonView {
    /// The name given (show as text only).
    pub name: Option<String>,
    /// The address, when it is a plain address (show as text only).
    pub address: Option<String>,
    /// The address is the account's own.
    pub you: bool,
    /// The answer, for an attendee.
    pub status: Option<PartStatName>,
    /// The role, for an attendee.
    pub role: Option<RoleName>,
}

fn person_view(p: Person) -> PersonView {
    PersonView {
        name: p.name,
        address: p.address,
        you: p.you,
        status: p.status.map(part_stat_name),
        role: p.role.map(|r| match r {
            Role::Chair => RoleName::Chair,
            Role::Required => RoleName::Required,
            Role::Optional => RoleName::Optional,
            Role::NonParticipant => RoleName::NonParticipant,
        }),
    }
}

/// How often a series repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FrequencyName {
    /// Days.
    Daily,
    /// Weeks.
    Weekly,
    /// Months.
    Monthly,
    /// Years.
    Yearly,
}

/// A series' rule, for showing it in words.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleView {
    /// How often.
    pub frequency: FrequencyName,
    /// Every this many.
    pub interval: u32,
    /// Ends after this many occurrences.
    pub count: Option<u32>,
    /// Ends at this time (Unix seconds).
    pub until: Option<i64>,
    /// Ends on this day (`YYYY-MM-DD`).
    pub until_date: Option<String>,
    /// Weekdays (`MO`, `2WE`, `-1FR`).
    pub by_day: Vec<String>,
    /// Days of the month (negative: from the end).
    pub by_month_day: Vec<i8>,
    /// Months (1 to 12).
    pub by_month: Vec<u8>,
    /// Positions within each period (`BYSETPOS`).
    pub by_set_pos: Vec<i16>,
}

fn rule_view(r: RuleSummary) -> RuleView {
    RuleView {
        frequency: match r.frequency {
            Frequency::Daily => FrequencyName::Daily,
            Frequency::Weekly => FrequencyName::Weekly,
            Frequency::Monthly => FrequencyName::Monthly,
            Frequency::Yearly => FrequencyName::Yearly,
        },
        interval: r.interval,
        count: r.count,
        until: r.until,
        until_date: r.until_date,
        by_day: r.by_day,
        by_month_day: r.by_month_day,
        by_month: r.by_month,
        by_set_pos: r.by_set_pos,
    }
}

/// One event with its details.
#[allow(clippy::struct_excessive_bools)] // one flag per fact
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventView {
    /// Event id.
    pub id: String,
    /// Calendar id.
    pub calendar_id: String,
    /// Mail account id.
    pub account_id: String,
    /// The calendar's name (show as text only).
    pub calendar_name: String,
    /// The calendar is read-only.
    pub read_only: bool,
    /// Title (show as text only).
    pub summary: String,
    /// Location (show as text only; a link only when it is a valid `http`
    /// or `https` address).
    pub location: String,
    /// Description as plain text (show as text only; HTML from other
    /// programs is not turned into markup), at most 16 000 characters.
    pub description: String,
    /// Confirmed, tentative or cancelled.
    pub status: EventStatusName,
    /// Shown as free.
    pub free: bool,
    /// This event's own start (a series: its first occurrence; floating
    /// times read as UTC). The window shows the occurrence's times.
    pub start: i64,
    /// This event's own end.
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day.
    pub start_date: Option<String>,
    /// All day: the day after the last.
    pub end_date: Option<String>,
    /// The event's own IANA zone, when it was made in one.
    pub time_zone: Option<String>,
    /// The organizer.
    pub organizer: Option<PersonView>,
    /// Attendees (at most 100).
    pub attendees: Vec<PersonView>,
    /// Attendees left out.
    pub attendees_more: u32,
    /// The series' rule (a changed occurrence: its series').
    pub rule: Option<RuleView>,
    /// A series WeMailIt cannot expand: only its first occurrence is shown.
    pub rule_unsupported: bool,
    /// Occurrences removed from the series.
    pub exceptions: u32,
    /// A changed occurrence of a series.
    pub changed: bool,
    /// A changed occurrence: when it was to start (Unix seconds).
    pub original_start: Option<i64>,
    /// Floating events: the wall-clock start (`YYYY-MM-DDTHH:MM:SS`, no
    /// zone; show as is).
    pub start_local: Option<String>,
    /// A changed occurrence of a floating series (`YYYY-MM-DDTHH:MM:SS`) or
    /// of an all-day series (`YYYY-MM-DD`): when it was to start.
    pub original_start_local: Option<String>,
    /// `organizer`: your meeting; `attendee`: someone else's meeting you are
    /// invited to; `none`: no attendees.
    pub role: MeetingRoleName,
    /// Your answer (attendee only).
    pub my_answer: Option<PartStatName>,
    /// Someone else's meeting you declined.
    pub declined: bool,
    /// Who sends your answer (attendee only).
    pub replies_by: Option<RepliesByName>,
    /// The version to answer against.
    pub revision: Option<String>,
}

fn event_view(e: EventDetails) -> EventView {
    EventView {
        id: e.id.0.to_string(),
        calendar_id: e.calendar.0.to_string(),
        account_id: e.account.0.to_string(),
        calendar_name: e.calendar_name,
        read_only: e.read_only,
        summary: e.summary,
        location: e.location,
        description: e.description,
        status: status_name(e.status),
        free: e.free,
        start: e.start,
        end: e.end,
        all_day: e.all_day,
        start_date: e.start_date,
        end_date: e.end_date,
        time_zone: e.time_zone,
        organizer: e.organizer.map(person_view),
        attendees: e.attendees.into_iter().map(person_view).collect(),
        attendees_more: e.attendees_more,
        rule: e.rule.map(rule_view),
        rule_unsupported: e.rule_unsupported,
        exceptions: e.exceptions,
        changed: e.changed,
        original_start: e.original_start,
        start_local: e.start_local,
        original_start_local: e.original_start_local,
        role: match e.role {
            MeetingRole::None => MeetingRoleName::None,
            MeetingRole::Organizer => MeetingRoleName::Organizer,
            MeetingRole::Attendee => MeetingRoleName::Attendee,
        },
        my_answer: e.my_answer.map(part_stat_name),
        declined: e.declined,
        replies_by: e.replies_by.map(replies_by_name),
        revision: e.revision,
    }
}

/// The server's `ShownRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShownRequest {
    /// Show (`true`) or hide (`false`) the calendar in WeMailIt.
    pub shown: bool,
}

/// `{ calendarId, request }` of `mail_calendar_set_shown`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShownArgs {
    /// Calendar id.
    pub calendar_id: i64,
    /// The server's body.
    pub request: ShownRequest,
}

/// `{ from, to, timeZone, showDeclined? }` of `mail_calendar_events` (the
/// server's query).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventsArgs {
    /// Start of the range (Unix seconds).
    pub from: i64,
    /// End of the range (Unix seconds, exclusive; at most 62 days later).
    pub to: i64,
    /// The viewer's IANA time zone.
    pub time_zone: String,
    /// Also the meetings you declined (`declined` set on them). Only
    /// `mail_calendar_events` reads it; reminders never include them.
    #[serde(default)]
    #[cfg_attr(test, serde(skip_serializing_if = "std::ops::Not::not"))]
    pub show_declined: bool,
}

/// The server's `POST /mail/calendars/search` body.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchRequest {
    /// What to look for (plain words).
    pub q: Option<String>,
    /// The viewer's IANA time zone.
    pub time_zone: Option<String>,
    /// Also the meetings you declined.
    #[serde(default)]
    #[cfg_attr(test, serde(skip_serializing_if = "std::ops::Not::not"))]
    pub show_declined: bool,
}

/// `{ request }` of `mail_calendar_search`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchArgs {
    /// The server's body.
    pub request: SearchRequest,
}

/// `{ eventId }` of `mail_calendar_event`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventArgs {
    /// Event id.
    pub event_id: i64,
}

fn problem(field: &str, code: &str, message: &str) -> FieldError {
    FieldError {
        field: field.to_owned(),
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

/// The server's `check_range`: `to` after `from` and at most 62 days
/// later, `timeZone` a known IANA zone.
pub(super) fn check_range(args: EventsArgs) -> Result<EventQuery, CommandError> {
    let mut errors = Vec::new();
    if args.to <= args.from {
        errors.push(problem("to", "invalid", "The end must be after the start."));
    } else if args.to.saturating_sub(args.from) > MAX_RANGE_SECONDS {
        errors.push(problem(
            "to",
            "too_long",
            &format!("Ask for at most {} days.", MAX_RANGE_SECONDS / 86_400),
        ));
    }
    if !wemailit_core::calendar::known_zone(&args.time_zone) {
        errors.push(problem(
            "timeZone",
            "invalid",
            "Use an IANA time zone such as Europe/Berlin.",
        ));
    }
    if errors.is_empty() {
        Ok(EventQuery {
            from: args.from,
            to: args.to,
            time_zone: args.time_zone,
            show_declined: args.show_declined,
        })
    } else {
        Err(CommandError::validation(errors))
    }
}

/// The message of a search text over the limits (the server's).
fn search_too_long() -> String {
    format!("Use at most {MAX_SEARCH_CHARS} characters and {MAX_SEARCH_WORDS} words.")
}

/// The server's `check_search`: `q` given, not blank and at most 200
/// characters; `timeZone` a known IANA zone.
pub(super) fn check_search(request: SearchRequest) -> Result<EventSearch, CommandError> {
    let mut errors = Vec::new();
    match request.q.as_deref() {
        Some(t) if !t.trim().is_empty() => {
            if t.chars().count() > MAX_SEARCH_CHARS {
                errors.push(problem("q", "too_long", &search_too_long()));
            }
        }
        _ => errors.push(problem("q", "required", "Enter something to search for.")),
    }
    match request.time_zone.as_deref() {
        None => errors.push(problem("timeZone", "required", "Give an IANA time zone.")),
        Some(z) if !wemailit_core::calendar::known_zone(z) => errors.push(problem(
            "timeZone",
            "invalid",
            "Use an IANA time zone such as Europe/Berlin.",
        )),
        Some(_) => {}
    }
    match (request.q, request.time_zone) {
        (Some(text), Some(time_zone)) if errors.is_empty() => Ok(EventSearch {
            text,
            time_zone,
            show_declined: request.show_declined,
        }),
        _ => Err(CommandError::validation(errors)),
    }
}

fn to_json<T: Serialize>(result: Result<T, CommandError>) -> Result<Value, CommandError> {
    serde_json::to_value(result?).map_err(|_| CommandError::internal())
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Runs calendar command `name` (one of [`CALENDAR_COMMANDS`]) with `args`.
///
/// # Errors
///
/// The command's error; `not_found` for another name.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_calendars" => to_json(calendars(host, parse(args)?).await),
        "mail_calendar_sync" => to_json(start_sync(host, parse(args)?).await),
        "mail_calendar_sync_status" => to_json(sync_status(host, parse(args)?).await),
        "mail_calendar_set_shown" => to_json(set_shown(host, args).await),
        "mail_calendar_events" => to_json(events(host, args).await),
        "mail_calendar_event" => to_json(event(host, args).await),
        "mail_calendar_search" => to_json(search(host, args).await),
        _ => Err(CommandError::not_found()),
    }
}

async fn calendars(host: &MailHost, _: NoArgs) -> Result<CalendarsView, CommandError> {
    host.hit_calendar()?;
    let list = host.mail()?.calendars().await.map_err(|e| mail_error(&e))?;
    Ok(calendars_view(list))
}

async fn start_sync(host: &MailHost, args: AccountArgs) -> Result<CalendarSyncView, CommandError> {
    host.hit_calendar_sync()?;
    let account = AccountId(id(args.account_id)?);
    let sync = host
        .mail()?
        .sync_calendars(account, CALENDAR_SYNC_WAIT)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(CalendarSyncView::of(sync))
}

async fn sync_status(host: &MailHost, args: AccountArgs) -> Result<CalendarSyncView, CommandError> {
    host.hit_calendar()?;
    let account = AccountId(id(args.account_id)?);
    let sync = host
        .mail()?
        .calendar_sync(account)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(CalendarSyncView::of(sync))
}

/// The calendar id is checked against the person's own calendars before the
/// rest of the arguments are read: a foreign or missing id is `not_found`
/// whatever else is sent (the server's order).
async fn set_shown(host: &MailHost, args: Value) -> Result<CalendarView, CommandError> {
    host.hit_calendar()?;
    let mail = host.mail()?;
    let raw = args
        .get("calendarId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let calendar = DavCollectionId(id(raw)?);
    let list = mail.calendars().await.map_err(|e| mail_error(&e))?;
    if !list
        .accounts
        .iter()
        .any(|a| a.calendars.iter().any(|c| c.id == calendar))
    {
        return Err(CommandError::not_found());
    }
    let was_shown = list
        .accounts
        .iter()
        .flat_map(|a| a.calendars.iter())
        .find(|c| c.id == calendar)
        .is_some_and(|c| c.shown);
    let args: ShownArgs = parse(args)?;
    let cal = mail
        .set_calendar_shown(calendar, args.request.shown)
        .await
        .map_err(|e| mail_error(&e))?;
    // Showing a hidden calendar brings its events: start the account's
    // calendar sync (without waiting) when the sync window allows.
    if args.request.shown && !was_shown && host.hit_calendar_sync().is_ok() {
        let _ = mail.sync_calendars(cal.account, Duration::ZERO).await;
    }
    Ok(CalendarView::of(cal))
}

async fn events(host: &MailHost, args: Value) -> Result<EventRangeView, CommandError> {
    host.hit_calendar()?;
    let query = check_range(parse(args)?)?;
    let (from, to, zone) = (query.from, query.to, query.time_zone.clone());
    let range = host
        .mail()?
        .calendar_events(query)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(range_view(range, from, to, zone))
}

/// Searches this computer's stored events (works offline). The words are
/// never logged.
async fn search(host: &MailHost, args: Value) -> Result<EventSearchView, CommandError> {
    host.hit_calendar()?;
    let args: SearchArgs = parse(args)?;
    let query = check_search(args.request)?;
    let zone = query.time_zone.clone();
    let found = match host.mail()?.search_calendar_events(query).await {
        Ok(found) => found,
        // The zone was checked: only the words can be over the limits.
        Err(e) if e.code == wemailit_core::ErrorCode::InvalidInput => {
            return Err(CommandError::validation(vec![problem(
                "q",
                "too_long",
                &search_too_long(),
            )]));
        }
        Err(e) => return Err(mail_error(&e)),
    };
    Ok(search_view(found, zone))
}

async fn event(host: &MailHost, args: Value) -> Result<EventView, CommandError> {
    host.hit_calendar()?;
    let args: EventArgs = parse(args)?;
    let event = CalendarEventId(id(args.event_id)?);
    let details = host
        .mail()?
        .calendar_event(event)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(event_view(details))
}
