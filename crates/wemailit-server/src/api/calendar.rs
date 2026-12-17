//! Calendars, round one: the routes under `/mail/calendars` and the
//! calendar sync of an account, under [`Access::Mail`](super::Access::Mail)
//! like every mail route (see [`super::mail`]: the signed-in person's own
//! only, recovery and single sign-on sessions refused, a Mailbox Login
//! session sees only the accounts at the IMAP server that checked it).
//!
//! # What is exposed
//!
//! Read-only calendars found on each account's own mail host through the
//! DAV base, their show/hide choice (kept by WeMailIt, never sent to the
//! server), the occurrences of a time range and one event's details, all
//! answered from the engine's index (no stored item is read per request).
//! Nothing here writes to a calendar.
//!
//! Every id (in the path) is looked up within the person's own accounts
//! that the session sees: another person's calendar, event or account, a
//! missing one and a malformed id all give the same `404`. Each request
//! counts towards a per-person rate limit first, then the id is checked,
//! before any body is read.
//!
//! All event text comes from the mail server and is untrusted: clients show
//! it as text only (a description holding HTML is shown as its text), and
//! no address, link or attachment named in an event is ever fetched.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::time::Duration;

use axum::{
    body::Bytes,
    extract::{Path, RawQuery},
    http::HeaderMap,
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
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
use super::error::{ApiError, ApiResult, AppError};
use super::extract::{parse_json, require_json};
use super::mail::{mail_error, not_found, parse_id, MailAccess};

/// How long `POST /mail/accounts/{accountId}/calendars/sync` waits before
/// answering with where the sync stands.
pub const CALENDAR_SYNC_WAIT: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// The calendars of every account the session sees.
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
    /// When finished: the calendars that could not be synced (the others
    /// were; `outcome` is then the worst of their problems). Empty
    /// otherwise.
    pub failed_calendars: Vec<String>,
    /// A calendar sync of the account runs now.
    pub running: bool,
    /// The running sync was started by background sync.
    pub background: bool,
    /// When the account's calendars were last brought up to date (Unix
    /// seconds), also after a restart.
    pub last_synced_at: Option<i64>,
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
            failed_calendars: Vec::new(),
            running: sync.running(),
            background: sync.background,
            last_synced_at: sync.last_synced_at,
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
                view.failed_calendars = failed.iter().map(|c| c.0.to_string()).collect();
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
    /// returned only with `showDeclined`. `tentative` and `needs_action` are drawn tentative.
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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

/// `POST /mail/calendars/search`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventSearchRequest {
    /// What to look for: plain words, never query syntax (at most 200
    /// characters and 10 words). Every word must be found as a whole word,
    /// the last one also as the start of a longer word; case and accents
    /// are ignored.
    pub q: Option<String>,
    /// The viewer's IANA time zone (`Europe/Berlin`): floating and all-day
    /// events are placed in it.
    pub time_zone: Option<String>,
    /// Also the meetings you declined (default `false`): they come with
    /// `declined`.
    #[serde(default)]
    pub show_declined: bool,
}

/// Where a search result matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventSearchHitView {
    /// The occurrence shown: a repeating event's next one (or, with none
    /// ahead, its latest one); a day changed on its own, its own. Open it as
    /// an occurrence of a range (`key`, `eventId`).
    pub occurrence: OccurrenceView,
    /// Not ended yet at `now`.
    pub upcoming: bool,
    /// Where the words were found, in the order title, place, notes,
    /// people.
    pub matched: Vec<SearchFieldName>,
    /// When the title did not match: a short piece of the notes, or the
    /// person (`Name <address>`), where a word was found. Show as text only.
    pub excerpt: Option<String>,
    /// How a repeating event repeats, to show in words; absent for one that
    /// does not repeat and for a day changed on its own.
    pub rule: Option<RuleView>,
}

/// What a search of events found.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventSearchView {
    /// Start of the window searched: two years back (Unix seconds).
    pub from: i64,
    /// End of the window searched: two years ahead (Unix seconds).
    pub to: i64,
    /// When upcoming and past were told apart (Unix seconds).
    pub now: i64,
    /// The zone asked for.
    pub time_zone: String,
    /// Upcoming ones first (soonest first), then past ones (newest first);
    /// each event once. At most 100 of each.
    pub results: Vec<EventSearchHitView>,
    /// Not everything could be searched or shown (more than 100 of a kind,
    /// or the search read as much, or ran as long, as it may): the results
    /// may be incomplete, even when there are none. Never show such an
    /// answer as complete.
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

/// Checks a search of events (the same checks as the desktop's
/// `mail_calendar_search`): `q` given, not blank and at most 200
/// characters; `timeZone` a known IANA zone. The word count is checked by
/// the engine (`too_long` too).
pub fn check_search(
    q: Option<&str>,
    zone: Option<&str>,
    show_declined: bool,
) -> Result<EventSearch, Vec<(&'static str, &'static str, String)>> {
    let mut e = Vec::new();
    match q {
        Some(t) if !t.trim().is_empty() => {
            if t.chars().count() > MAX_SEARCH_CHARS {
                e.push(("q", "too_long", search_too_long()));
            }
        }
        _ => e.push(("q", "required", "Enter something to search for.".to_owned())),
    }
    let zone_ok = zone.is_some_and(wemailit_core::calendar::known_zone);
    match zone {
        None => e.push(("timeZone", "required", "Give an IANA time zone.".to_owned())),
        Some(_) if !zone_ok => e.push((
            "timeZone",
            "invalid",
            "Use an IANA time zone such as Europe/Berlin.".to_owned(),
        )),
        Some(_) => {}
    }
    match (q, zone) {
        (Some(q), Some(z)) if e.is_empty() => Ok(EventSearch {
            text: q.to_owned(),
            time_zone: z.to_owned(),
            show_declined,
        }),
        _ => Err(e),
    }
}

/// The message of a search text over the limits.
pub fn search_too_long() -> String {
    format!("Use at most {MAX_SEARCH_CHARS} characters and {MAX_SEARCH_WORDS} words.")
}

/// An attendee's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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

/// The wire name of an answer.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RepliesByName {
    /// The calendar server.
    Server,
    /// WeMailIt (an answer mail through the normal send path).
    Wemailit,
}

pub(super) fn replies_by_name(r: RepliesBy) -> RepliesByName {
    match r {
        RepliesBy::Server => RepliesByName::Server,
        RepliesBy::Wemailit => RepliesByName::Wemailit,
    }
}

/// An attendee's role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
#[derive(Debug, Clone, Serialize, ToSchema)]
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
    /// A floating event (no zone): its start as written,
    /// `YYYY-MM-DDTHH:MM:SS`, to show as it is (word a repeat rule from it,
    /// not from `start`). Null otherwise; an all-day event has `startDate`.
    pub start_local: Option<String>,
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
    /// A changed occurrence: when it was to start (Unix seconds; a
    /// floating or all-day one read as UTC: use `originalStartLocal`).
    pub original_start: Option<i64>,
    /// A changed occurrence of a floating series (`YYYY-MM-DDTHH:MM:SS`) or
    /// of an all-day one (`YYYY-MM-DD`): when it was to start, as written
    /// (show as it is). Null otherwise: show `originalStart` in the
    /// viewer's zone.
    pub original_start_local: Option<String>,
    /// `organizer`: your meeting; `attendee`: someone else's meeting you are
    /// invited to; `none`: no attendees.
    pub role: MeetingRoleName,
    /// Your answer (attendee only).
    pub my_answer: Option<PartStatName>,
    /// Someone else's meeting you declined (only in a range asked with
    /// `showDeclined`, and in its details).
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
        start_local: e.start_local,
        organizer: e.organizer.map(person_view),
        attendees: e.attendees.into_iter().map(person_view).collect(),
        attendees_more: e.attendees_more,
        rule: e.rule.map(rule_view),
        rule_unsupported: e.rule_unsupported,
        exceptions: e.exceptions,
        changed: e.changed,
        original_start: e.original_start,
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

/// `POST /mail/calendars/{calendarId}/shown`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShownRequest {
    /// Show (`true`) or hide (`false`) the calendar in WeMailIt.
    pub shown: bool,
}

/// The range of `GET /mail/calendars/events`.
#[derive(Debug, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation only; the query is parsed by `range_query`
pub struct RangeParams {
    /// Start of the range (Unix seconds).
    from: i64,
    /// End of the range (Unix seconds, exclusive; at most 62 days after
    /// `from`).
    to: i64,
    /// The viewer's IANA time zone (`Europe/Berlin`): floating and all-day
    /// events are placed in it.
    #[param(rename = "timeZone")]
    time_zone: String,
    /// Also the meetings you declined (`true`; default `false`): they come
    /// with `declined`.
    #[param(rename = "showDeclined")]
    show_declined: Option<bool>,
}

/// Reads and checks the range of an events query (the same checks as the
/// desktop's `mail_calendar_events`).
pub fn check_range(
    from: Option<i64>,
    to: Option<i64>,
    zone: Option<&str>,
) -> Result<EventQuery, Vec<(&'static str, &'static str, String)>> {
    let mut e = Vec::new();
    if from.is_none() {
        e.push((
            "from",
            "required",
            "Give the start as Unix seconds.".to_owned(),
        ));
    }
    if to.is_none() {
        e.push(("to", "required", "Give the end as Unix seconds.".to_owned()));
    }
    if let (Some(f), Some(t)) = (from, to) {
        if t <= f {
            e.push((
                "to",
                "invalid",
                "The end must be after the start.".to_owned(),
            ));
        } else if t.saturating_sub(f) > MAX_RANGE_SECONDS {
            e.push((
                "to",
                "too_long",
                format!("Ask for at most {} days.", MAX_RANGE_SECONDS / 86_400),
            ));
        }
    }
    let zone_ok = zone.is_some_and(wemailit_core::calendar::known_zone);
    match zone {
        None => e.push(("timeZone", "required", "Give an IANA time zone.".to_owned())),
        Some(_) if !zone_ok => e.push((
            "timeZone",
            "invalid",
            "Use an IANA time zone such as Europe/Berlin.".to_owned(),
        )),
        Some(_) => {}
    }
    match (from, to, zone) {
        (Some(from), Some(to), Some(z)) if e.is_empty() => Ok(EventQuery {
            from,
            to,
            time_zone: z.to_owned(),
            show_declined: false,
        }),
        _ => Err(e),
    }
}

pub(super) fn range_query(query: Option<&str>) -> ApiResult<EventQuery> {
    let (mut from, mut to, mut zone, mut declined) = (None, None, None, false);
    let mut bad: Vec<&'static str> = Vec::new();
    for (k, v) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match k.as_ref() {
            "from" => match v.parse::<i64>() {
                Ok(n) => from = Some(n),
                Err(_) => bad.push("from"),
            },
            "to" => match v.parse::<i64>() {
                Ok(n) => to = Some(n),
                Err(_) => bad.push("to"),
            },
            "timeZone" => zone = Some(v.into_owned()),
            "showDeclined" => match v.as_ref() {
                "true" => declined = true,
                "false" => declined = false,
                _ => bad.push("showDeclined"),
            },
            _ => {}
        }
    }
    let mut errors = crate::settings::Errors::default();
    for field in &bad {
        if *field == "showDeclined" {
            errors.add(*field, "invalid", "Use true or false.");
        } else {
            errors.add(*field, "invalid", "Use whole Unix seconds.");
        }
    }
    if !errors.is_empty() {
        return Err(AppError::validation(errors.into_vec()));
    }
    check_range(from, to, zone.as_deref())
        .map(|q| EventQuery {
            show_declined: declined,
            ..q
        })
        .map_err(|list| {
            let mut errors = crate::settings::Errors::default();
            for (field, code, message) in list {
                errors.add(field, code, message);
            }
            AppError::validation(errors.into_vec())
        })
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// The calendars of every mail account this sign-in opens, with each
/// account's calendar sync. Nothing is asked of a mail server.
#[utoipa::path(
    get,
    path = "/mail/calendars",
    operation_id = "calendars",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The calendars", body = CalendarsView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn calendars(mail: MailAccess) -> ApiResult<Json<CalendarsView>> {
    mail.count_calendar(false)?;
    let list = mail.mail().calendars().await.map_err(|e| mail_error(&e))?;
    Ok(Json(calendars_view(list)))
}

/// Starts a calendar sync of one account: finds its calendars on the
/// account's own mail host and downloads them (read-only), and remembers
/// that the person asked for calendars (Find Calendars). Joins a sync of
/// the account that is running. Waits up to 2 seconds, then answers with
/// where it stands; it goes on by itself.
#[utoipa::path(
    post,
    path = "/mail/accounts/{accountId}/calendars/sync",
    operation_id = "start_calendar_sync",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Mail account id")),
    responses(
        (status = 200, description = "Where the sync stands", body = CalendarSyncView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours (or not one this sign-in opens)", body = ApiError),
        (status = 429, description = "`rate_limited` (20 calendar syncs in 5 minutes)", body = ApiError),
    )
)]
pub async fn start_sync(
    mail: MailAccess,
    Path(account): Path<String>,
) -> ApiResult<Json<CalendarSyncView>> {
    mail.count_calendar(true)?;
    let id = AccountId(parse_id(&account)?);
    let sync = mail
        .mail()
        .sync_calendars(id, CALENDAR_SYNC_WAIT)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(CalendarSyncView::of(sync)))
}

/// Where the calendar sync of one account stands, and its events stored.
#[utoipa::path(
    get,
    path = "/mail/accounts/{accountId}/calendars/sync",
    operation_id = "calendar_sync_status",
    tag = "mail",
    security(("session" = [])),
    params(("accountId" = String, Path, description = "Mail account id")),
    responses(
        (status = 200, description = "Where the sync stands", body = CalendarSyncView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours (or not one this sign-in opens)", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn sync_status(
    mail: MailAccess,
    Path(account): Path<String>,
) -> ApiResult<Json<CalendarSyncView>> {
    mail.count_calendar(false)?;
    let id = AccountId(parse_id(&account)?);
    let sync = mail
        .mail()
        .calendar_sync(id)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(CalendarSyncView::of(sync)))
}

/// Shows or hides a calendar in WeMailIt. Kept by the WeMailIt server for
/// the person; never sent to the mail server (SOGo and phones keep their
/// own choice). A hidden calendar is never downloaded: hiding one drops its
/// stored events, and showing a hidden one starts the account's calendar
/// sync (counted in the calendar sync window, 20 in 5 minutes; when that is
/// used up nothing is started and the next sync brings the events). Poll
/// `GET /mail/accounts/{accountId}/calendars/sync` after showing one.
#[utoipa::path(
    post,
    path = "/mail/calendars/{calendarId}/shown",
    operation_id = "set_calendar_shown",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("calendarId" = String, Path, description = "Calendar id")),
    request_body = ShownRequest,
    responses(
        (status = 200, description = "The calendar", body = CalendarView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such calendar of yours (or not in an account this sign-in opens)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn set_shown(
    mail: MailAccess,
    Path(calendar): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<CalendarView>> {
    mail.count_calendar(false)?;
    let id = DavCollectionId(parse_id(&calendar)?);
    // The calendar must be the person's (and one this sign-in opens) before
    // the body is looked at: a foreign id is the same 404 whatever is sent.
    let list = mail.mail().calendars().await.map_err(|e| mail_error(&e))?;
    let Some(was_shown) = list
        .accounts
        .iter()
        .flat_map(|a| a.calendars.iter())
        .find(|c| c.id == id)
        .map(|c| c.shown)
    else {
        return Err(not_found());
    };
    require_json(&headers)?;
    let _: serde_json::Map<String, serde_json::Value> = parse_json(&body)?;
    let request: ShownRequest = parse_json(&body)?;
    let cal = mail
        .mail()
        .set_calendar_shown(id, request.shown)
        .await
        .map_err(|e| mail_error(&e))?;
    // A hidden calendar was never downloaded: showing it starts the
    // account's calendar sync, within the sync window (when that is used
    // up, the next sync brings the events).
    if request.shown && !was_shown && mail.count_calendar(true).is_ok() {
        let _ = mail
            .mail()
            .sync_calendars(cal.account, Duration::ZERO)
            .await;
    }
    Ok(Json(CalendarView::of(cal)))
}

/// The occurrences of the events of the shown calendars in a range of at
/// most 62 days, from WeMailIt's copy (nothing is asked of the mail
/// server). At most 3 000 occurrences, 400 of one event, and a bounded
/// amount of work and data shared fairly between the calendars
/// (`truncated`). Two ranges of a person are read at once (a third waits up
/// to 2 seconds, then `429`).
#[utoipa::path(
    get,
    path = "/mail/calendars/events",
    operation_id = "calendar_events",
    tag = "mail",
    security(("session" = [])),
    params(RangeParams),
    responses(
        (status = 200, description = "The occurrences", body = EventRangeView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 422, description = "`validation_failed`: `from` or `to` missing or not whole seconds, `to` not after `from` (`invalid`) or over 62 days later (`too_long`), `timeZone` missing or unknown", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute, or 2 of the person's ranges, or too many on the server, are being read already)", body = ApiError),
    )
)]
pub async fn events(
    mail: MailAccess,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<EventRangeView>> {
    mail.count_calendar(false)?;
    let q = range_query(query.as_deref())?;
    let (from, to, zone) = (q.from, q.to, q.time_zone.clone());
    let range = mail
        .mail()
        .calendar_events(q)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(range_view(range, from, to, zone)))
}

/// Searches the events of the shown calendars in WeMailIt's copy, from two
/// years back to two years ahead (nothing is asked of the mail server):
/// titles, places, notes, and the organizer's and attendees' names and
/// addresses. Hidden calendars are not searched (they are not downloaded);
/// show one to search it. A repeating event is found once, at its next
/// occurrence (a day changed on its own by its own text, at its own time).
/// Bounded: at most 100 upcoming and 100 past results, and a bounded amount
/// of reading and time (`truncated`, which may come with no results: show
/// that the search did not finish, never "nothing found"); a search takes
/// one of the person's two events-query turns and one of the server's few
/// search turns (`429` with `retryAfterSeconds` when they are taken, or no
/// database connection is free in time: ask again).
///
/// The words travel in the body, so they are not part of the URL that a
/// reverse proxy logs; WeMailIt never logs or audits them. A `POST` that
/// changes nothing (it needs the CSRF token like every `POST`).
#[utoipa::path(
    post,
    path = "/mail/calendars/search",
    operation_id = "search_calendar_events",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = EventSearchRequest,
    responses(
        (status = 200, description = "The events found", body = EventSearchView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `q` missing or blank (`required`), over 200 characters or 10 words (`too_long`); `timeZone` missing or unknown", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute, or 2 of the person's ranges or searches, or too many on the server, are being read already)", body = ApiError),
    )
)]
pub async fn search(
    mail: MailAccess,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<EventSearchView>> {
    mail.count_calendar(false)?;
    require_json(&headers)?;
    let request: EventSearchRequest = parse_json(&body)?;
    let validation = |list: Vec<(&'static str, &'static str, String)>| {
        let mut errors = crate::settings::Errors::default();
        for (field, code, message) in list {
            errors.add(field, code, message);
        }
        AppError::validation(errors.into_vec())
    };
    let search = check_search(
        request.q.as_deref(),
        request.time_zone.as_deref(),
        request.show_declined,
    )
    .map_err(validation)?;
    let zone = search.time_zone.clone();
    let found = match mail.mail().search_calendar_events(search).await {
        Ok(found) => found,
        // The zone was checked: only the words can be over the limits.
        Err(e) if e.code == wemailit_core::ErrorCode::InvalidInput => {
            return Err(validation(vec![("q", "too_long", search_too_long())]));
        }
        // Too many searches or reads at once: ask again in a moment (never
        // an empty answer).
        Err(e) if e.code == wemailit_core::ErrorCode::Busy => {
            return Err(AppError::Api {
                status: axum::http::StatusCode::TOO_MANY_REQUESTS,
                body: ApiError {
                    code: super::error::ErrorCode::RateLimited,
                    message: "Searching is busy. Wait a moment and try again.".to_owned(),
                    fields: None,
                    retry_after_seconds: Some(2),
                },
            });
        }
        Err(e) => return Err(mail_error(&e)),
    };
    Ok(Json(search_view(found, zone)))
}

/// One event (a series or one changed occurrence) with its details, from
/// WeMailIt's copy.
#[utoipa::path(
    get,
    path = "/mail/calendars/events/{eventId}",
    operation_id = "calendar_event",
    tag = "mail",
    security(("session" = [])),
    params(("eventId" = String, Path, description = "Event id")),
    responses(
        (status = 200, description = "The event", body = EventView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such event of yours (or in a hidden calendar, or not in an account this sign-in opens)", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn event(mail: MailAccess, Path(event): Path<String>) -> ApiResult<Json<EventView>> {
    mail.count_calendar(false)?;
    let id = CalendarEventId(parse_id(&event)?);
    let details = mail
        .mail()
        .calendar_event(id)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(event_view(details)))
}
