//! Calendars, round three: meetings. `mail_calendar_event_answer`,
//! `mail_message_invitation`, `mail_message_invitation_answer`,
//! `mail_message_invitation_update`, `mail_message_invitation_remove` and
//! `mail_message_invitation_add`, the server's
//! `POST /mail/calendars/events/{eventId}/answer`,
//! `GET /mail/messages/{messageId}/invitation` and
//! `POST /mail/messages/{messageId}/invitation/{answer,update,remove,add}`
//! (`crates/wemailit-server/src/api/calendar_meeting.rs`), with the same wire
//! shapes, order of checks and error mapping.
//!
//! Order: the rate windows first (an answer counts `calendar_write` and
//! checks the sending limits; reading counts `calendar`; Update My Calendar
//! and Remove From Calendar count `calendar_write`), then the engine, then
//! the event or message id in the arguments (a foreign, missing or malformed
//! one: `not_found`), then the `request`, then a `calendarId` in it (looked
//! up the same way), then the engine's refusals, field problems and the
//! revision. The engine checks and counts the sending limits through a
//! [`SendGate`] ([`send_gate`]), only for mail WeMailIt sends: an answer the
//! calendar server sends needs no room in them.
//!
//! An invitation is the sender's text: reading one never changes, adds or
//! sends anything, and nothing of it is logged.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::calendar::meeting::{
    answer_named, InvitationAction, InvitationAnswer, InvitationCard, SendBudget, SendGate,
};
use wemailit_core::calendar::PartStat;
use wemailit_core::{CalendarEventId, DavCollectionId, MailError, MessageId};

use super::calendar::{part_stat_name, replies_by_name, PartStatName, RepliesByName};
use super::calendar_write::{revision_ok, write_error, EventRequestArgs};
use super::error::CommandError;
use super::mail::{id, parse, to_json, MailHost};

/// The meeting command names, in [`dispatch`] order.
pub const CALENDAR_MEETING_COMMANDS: &[&str] = &[
    "mail_calendar_event_answer",
    "mail_message_invitation",
    "mail_message_invitation_answer",
    "mail_message_invitation_update",
    "mail_message_invitation_remove",
    "mail_message_invitation_add",
];

// ---------------------------------------------------------------------------
// Sending limits
// ---------------------------------------------------------------------------

/// The server's `RouteBudget`: the host's sending limits for the engine to
/// check and count the people a calendar write tells; the limit error of a
/// check that failed is kept and answered instead of the engine's.
pub(super) struct HostBudget {
    host: MailHost,
    refused: Mutex<Option<CommandError>>,
}

impl SendBudget for HostBudget {
    fn check(&self, people: u32) -> bool {
        match self.host.check_send_budget(people) {
            Ok(()) => true,
            Err(e) => {
                if let Ok(mut r) = self.refused.lock() {
                    *r = Some(e);
                }
                false
            }
        }
    }

    fn count(&self, people: u32) {
        self.host.count_send(people);
    }
}

impl HostBudget {
    /// The engine's error `e`, or the limit error that caused it.
    pub(super) fn error(&self, e: &MailError) -> CommandError {
        self.refused
            .lock()
            .ok()
            .and_then(|mut r| r.take())
            .unwrap_or_else(|| write_error(e))
    }
}

/// The server's `send_gate`.
pub(super) fn send_gate(host: &MailHost) -> (Arc<HostBudget>, SendGate) {
    let budget = Arc::new(HostBudget {
        host: host.clone(),
        refused: Mutex::new(None),
    });
    (budget.clone(), SendGate::new(budget))
}

// ---------------------------------------------------------------------------
// Arguments (the server's bodies, ids as numbers)
// ---------------------------------------------------------------------------

/// The server's `answer_of`: `accepted`, `tentative` or `declined`; any
/// other value is `422` on `answer`.
fn answer_of(name: &str) -> Result<PartStat, CommandError> {
    answer_named(name).ok_or_else(|| {
        CommandError::problem(
            "answer",
            "invalid",
            "Answer accepted, tentative or declined.",
        )
    })
}

fn yes() -> bool {
    true
}

/// The server's `EventAnswerRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventAnswerRequest {
    /// Your answer (another value than the three: `422`).
    pub answer: String,
    /// The event's `revision` as read.
    pub revision: String,
    /// Tell the organizer (default `true`).
    #[serde(default = "yes")]
    pub send_reply: bool,
    /// Answer As your own address: required when the event does not name
    /// your address (else `422` on `answerAsSelf`).
    #[serde(default)]
    pub answer_as_self: bool,
}

/// An id inside a `request`: a whole number like every desktop id, or a
/// decimal string as the server takes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(untagged)]
pub enum BodyId {
    /// `3`.
    Number(i64),
    /// `"3"`.
    Text(String),
}

impl BodyId {
    /// The id (anything but a positive decimal: `not_found`, as the server's
    /// `parse_id`).
    fn value(&self) -> Result<i64, CommandError> {
        match self {
            Self::Number(n) => id(*n),
            Self::Text(s) => {
                if s.is_empty() || s.len() > 19 || !s.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(CommandError::not_found());
                }
                id(s.parse().map_err(|_| CommandError::not_found())?)
            }
        }
    }
}

/// The server's `InvitationAnswerRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvitationAnswerRequest {
    /// Your answer (another value than the three: `422`).
    pub answer: String,
    /// Send A Reply To the organizer (default `true`).
    #[serde(default = "yes")]
    pub send_reply: bool,
    /// Add A Comment (only when WeMailIt sends the reply).
    #[serde(default)]
    pub comment: String,
    /// A new invitation accepted or tentative: the calendar to add it to.
    #[serde(default)]
    pub calendar_id: Option<BodyId>,
    /// The `event.revision` of the card.
    #[serde(default)]
    pub revision: Option<String>,
    /// Answer As your own address: required when the card has
    /// `youAnswerAs` (Meetings D3).
    #[serde(default)]
    pub answer_as_self: bool,
}

/// The server's `InvitationAddRequest` (Add To My Calendar Only).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvitationAddRequest {
    /// The calendar to add it to.
    pub calendar_id: BodyId,
}

/// The server's `InvitationChangeRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvitationChangeRequest {
    /// The `event.revision` of the card.
    pub revision: String,
    /// Confirmed acting on a mail whose sender was not verified.
    #[serde(default)]
    pub confirm_unverified: bool,
}

/// `{ messageId, timeZone? }` of reading the card.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvitationArgs {
    /// Message id.
    pub message_id: i64,
    /// The viewer's IANA zone (all-day conflicts are the days there).
    #[serde(default)]
    pub time_zone: Option<String>,
}

/// `{ messageId, request }` of the invitation actions; `request` is read
/// after the id is checked.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageRequestArgs<T = Value> {
    /// Message id.
    pub message_id: i64,
    /// The server's body.
    pub request: T,
}

// ---------------------------------------------------------------------------
// Views (the server's, field for field)
// ---------------------------------------------------------------------------

/// The server's `EventAnswerView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventAnswerView {
    /// `saved`, `changed` or `gone`.
    pub outcome: String,
    /// `sent`, `not_sent`, `failed` or `by_server`.
    pub reply: String,
    /// Why sending failed.
    pub reply_error: Option<String>,
    /// An answer goes to the organizer.
    pub sent: bool,
    /// The event.
    pub event_id: Option<String>,
}

/// The server's `InvitationOrganizerView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationOrganizerView {
    /// Their name.
    pub name: Option<String>,
    /// Their address.
    pub address: Option<String>,
}

/// The server's `InvitationEventView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationEventView {
    /// Event id.
    pub event_id: String,
    /// Calendar id.
    pub calendar_id: String,
    /// The calendar's name.
    pub calendar_name: String,
    /// The version to act against.
    pub revision: Option<String>,
    /// Cancelled already.
    pub cancelled: bool,
    /// Its calendar is read-only.
    pub read_only: bool,
}

/// The server's `InvitationChangesView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationChangesView {
    /// The title before.
    pub summary: String,
    /// The place before.
    pub location: String,
    /// The start before.
    pub start: i64,
    /// The end before.
    pub end: i64,
    /// All day before.
    pub all_day: bool,
    /// All day: the first day before.
    pub start_date: Option<String>,
    /// All day: the day after the last before.
    pub end_date: Option<String>,
    /// The time changed.
    pub time_changed: bool,
}

/// The server's `ConflictView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictView {
    /// Event id.
    pub event_id: String,
    /// Its title.
    pub summary: String,
    /// Start.
    pub start: i64,
    /// End.
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day.
    pub start_date: Option<String>,
    /// All day: the day after the last.
    pub end_date: Option<String>,
}

/// The server's `TallyView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TallyView {
    /// Accepted.
    pub accepted: u32,
    /// Tentative.
    pub tentative: u32,
    /// Declined.
    pub declined: u32,
    /// Not answered yet.
    pub waiting: u32,
}

/// The server's `InvitationReplyView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationReplyView {
    /// Who answered.
    pub name: Option<String>,
    /// Their address.
    pub address: String,
    /// Their answer.
    pub answer: PartStatName,
    /// Your calendar shows this answer already.
    pub recorded: bool,
    /// Everyone's answers.
    pub tally: TallyView,
}

/// The server's `InvitationCalendarView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationCalendarView {
    /// Calendar id.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// The server's `InvitationActionsView`.
#[allow(clippy::struct_excessive_bools)] // one flag per button
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationActionsView {
    /// Accept / Tentative / Decline.
    pub answer: bool,
    /// Update My Calendar.
    pub update: bool,
    /// Remove From Calendar (one day of a series: Remove This Day From My
    /// Calendar).
    pub remove: bool,
    /// Add To My Calendar Only.
    pub add_only: bool,
}

/// The server's `InvitationView`. All text is the sender's.
#[allow(clippy::struct_excessive_bools)] // one flag per fact
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationView {
    /// Message id.
    pub message_id: String,
    /// The account it arrived in.
    pub account_id: String,
    /// `request`, `cancel` or `reply`.
    pub method: String,
    /// `new`, `current`, `update`, `cancel` or `reply`.
    pub kind: String,
    /// The mail is in Junk.
    pub junk: bool,
    /// Title.
    pub summary: String,
    /// Place.
    pub location: String,
    /// Start (Unix seconds).
    pub start: i64,
    /// End.
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day.
    pub start_date: Option<String>,
    /// All day: the day after the last.
    pub end_date: Option<String>,
    /// The organizer's zone.
    pub time_zone: Option<String>,
    /// A series.
    pub repeats: bool,
    /// About one day of a series only.
    pub occurrence: bool,
    /// The organizer.
    pub organizer: InvitationOrganizerView,
    /// The mail's sender.
    pub sender_address: Option<String>,
    /// The sender is the organizer.
    pub sender_matches: bool,
    /// The person's own mail server verified the sender's domain.
    pub sender_verified: bool,
    /// Older than the event in your calendar.
    pub outdated: bool,
    /// The times are known.
    pub times_known: bool,
    /// How many people are invited.
    pub attendee_count: u32,
    /// Your address is not among the people invited: answering is only as
    /// this address, your account's, and only with `answerAsSelf`.
    pub you_answer_as: Option<String>,
    /// Not addressed to you: the list it most likely came through.
    pub via: Option<String>,
    /// Your address is among the people invited.
    pub addressed_to_you: bool,
    /// Your answer.
    pub your_answer: Option<PartStatName>,
    /// The event in your calendar.
    pub event: Option<InvitationEventView>,
    /// An update: the values before.
    pub changes: Option<InvitationChangesView>,
    /// Events of your day at the same time (at most 3).
    pub conflicts: Vec<ConflictView>,
    /// A reply: who answered what.
    pub reply: Option<InvitationReplyView>,
    /// A new invitation: the calendars it can be added to.
    pub calendars: Vec<InvitationCalendarView>,
    /// Who sends your answer.
    pub reply_by: Option<RepliesByName>,
    /// What can be done now.
    pub actions: InvitationActionsView,
    /// Why nothing (or less) can be done.
    pub reason: Option<String>,
}

/// The server's `invitation_view`.
pub fn invitation_view(c: InvitationCard) -> InvitationView {
    InvitationView {
        message_id: c.message.0.to_string(),
        account_id: c.account.0.to_string(),
        method: c.method.as_str().into(),
        kind: c.kind.as_str().into(),
        junk: c.junk,
        summary: c.summary,
        location: c.location,
        start: c.start,
        end: c.end,
        all_day: c.all_day,
        start_date: c.start_date,
        end_date: c.end_date,
        time_zone: c.time_zone,
        repeats: c.repeats,
        occurrence: c.occurrence,
        organizer: InvitationOrganizerView {
            name: c.organizer_name,
            address: c.organizer_address,
        },
        sender_address: c.sender_address,
        sender_matches: c.sender_matches,
        sender_verified: c.sender_verified,
        outdated: c.outdated,
        times_known: c.times_known,
        attendee_count: c.attendee_count,
        you_answer_as: c.you_answer_as,
        via: c.via,
        addressed_to_you: c.addressed_to_you,
        your_answer: c.your_answer.map(part_stat_name),
        event: c.event.map(|e| InvitationEventView {
            event_id: e.event.0.to_string(),
            calendar_id: e.calendar.0.to_string(),
            calendar_name: e.calendar_name,
            revision: e.revision,
            cancelled: e.cancelled,
            read_only: e.read_only,
        }),
        changes: c.changes.map(|o| InvitationChangesView {
            summary: o.summary,
            location: o.location,
            start: o.start,
            end: o.end,
            all_day: o.all_day,
            start_date: o.start_date,
            end_date: o.end_date,
            time_changed: o.time_changed,
        }),
        conflicts: c
            .conflicts
            .into_iter()
            .map(|x| ConflictView {
                event_id: x.event.0.to_string(),
                summary: x.summary,
                start: x.start,
                end: x.end,
                all_day: x.all_day,
                start_date: x.start_date,
                end_date: x.end_date,
            })
            .collect(),
        reply: c.reply.map(|r| InvitationReplyView {
            name: r.name,
            address: r.address,
            answer: part_stat_name(r.answer),
            recorded: r.recorded,
            tally: TallyView {
                accepted: r.tally.accepted,
                tentative: r.tally.tentative,
                declined: r.tally.declined,
                waiting: r.tally.waiting,
            },
        }),
        calendars: c
            .calendars
            .into_iter()
            .map(|(id, name)| InvitationCalendarView {
                id: id.0.to_string(),
                name,
            })
            .collect(),
        reply_by: c.replies_by.map(replies_by_name),
        actions: InvitationActionsView {
            answer: c.actions.answer,
            update: c.actions.update,
            remove: c.actions.remove,
            add_only: c.actions.add_only,
        },
        reason: c.reason,
    }
}

/// The server's `MessageInvitationView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageInvitationView {
    /// `null`: no readable `text/calendar` part.
    pub invitation: Option<InvitationView>,
}

/// The server's `InvitationActionView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationActionView {
    /// `saved`, `sent`, `changed`, `gone`, `deleted`, `unavailable`,
    /// `copy_not_kept` or `not_added`.
    pub outcome: String,
    /// `sent`, `not_sent`, `failed` or `by_server`.
    pub reply: String,
    /// Why sending failed.
    pub reply_error: Option<String>,
    /// Something was added to your calendar.
    pub added: bool,
    /// An answer goes to the organizer.
    pub sent: bool,
    /// The event in your calendar now.
    pub event_id: Option<String>,
    /// Removed: the copy under Recently Deleted.
    pub deleted_id: Option<String>,
    /// The card as it reads now.
    pub invitation: Option<InvitationView>,
}

fn action_view(a: InvitationAction) -> InvitationActionView {
    InvitationActionView {
        outcome: a.outcome.as_str().into(),
        reply: a.reply.as_str().into(),
        reply_error: a.reply_error,
        added: a.added,
        sent: a.reply.reaches_organizer(),
        event_id: a.event.map(|e| e.0.to_string()),
        deleted_id: a.deleted.map(|d| d.to_string()),
        invitation: a.card.map(|c| invitation_view(*c)),
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Runs meeting command `name` (one of [`CALENDAR_MEETING_COMMANDS`]).
///
/// # Errors
///
/// The command's error; `not_found` for another name.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_calendar_event_answer" => to_json(event_answer(host, args).await),
        "mail_message_invitation" => to_json(message_invitation(host, args).await),
        "mail_message_invitation_answer" => to_json(invitation_answer(host, args).await),
        "mail_message_invitation_update" => to_json(invitation_update(host, args).await),
        "mail_message_invitation_remove" => to_json(invitation_remove(host, args).await),
        "mail_message_invitation_add" => to_json(invitation_add(host, args).await),
        _ => Err(CommandError::not_found()),
    }
}

/// The `messageId` of `args`, looked up before anything else of them is
/// read (a foreign, missing or malformed id: `not_found`).
async fn checked_message(
    mail: &wemailit_core::OwnerHandle,
    args: &Value,
) -> Result<MessageId, CommandError> {
    let raw = args
        .get("messageId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let message = MessageId(id(raw)?);
    mail.message(message).await.map_err(|e| write_error(&e))?;
    Ok(message)
}

async fn event_answer(host: &MailHost, args: Value) -> Result<EventAnswerView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let raw = args
        .get("eventId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let event = CalendarEventId(id(raw)?);
    mail.check_calendar_event(event)
        .await
        .map_err(|e| write_error(&e))?;
    let args: EventRequestArgs<EventAnswerRequest> = parse(args)?;
    let request = args.request;
    let part_stat = answer_of(&request.answer)?;
    revision_ok(&request.revision)?;
    let (budget, gate) = send_gate(host);
    let answer = mail
        .answer_calendar_event(
            event,
            part_stat,
            request.revision,
            request.send_reply,
            request.answer_as_self,
            gate,
        )
        .await
        .map_err(|e| budget.error(&e))?;
    Ok(EventAnswerView {
        outcome: answer.outcome.as_str().into(),
        reply: answer.reply.as_str().into(),
        reply_error: answer.reply_error,
        sent: answer.reply.reaches_organizer(),
        event_id: answer.event.map(|e| e.0.to_string()),
    })
}

async fn message_invitation(
    host: &MailHost,
    args: Value,
) -> Result<MessageInvitationView, CommandError> {
    host.hit_calendar()?;
    let mail = host.mail()?;
    let message = checked_message(&mail, &args).await?;
    let args: InvitationArgs = parse(args)?;
    if let Some(z) = &args.time_zone {
        if !wemailit_core::calendar::known_zone(z) {
            return Err(CommandError::problem(
                "timeZone",
                "invalid",
                "Give an IANA time zone, such as Europe/Berlin.",
            ));
        }
    }
    let card = mail
        .message_invitation(message, args.time_zone)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(MessageInvitationView {
        invitation: card.map(invitation_view),
    })
}

async fn invitation_answer(
    host: &MailHost,
    args: Value,
) -> Result<InvitationActionView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let message = checked_message(&mail, &args).await?;
    let args: MessageRequestArgs<InvitationAnswerRequest> = parse(args)?;
    let request = args.request;
    let part_stat = answer_of(&request.answer)?;
    // A calendar named is looked up like every id (`not_found` when not
    // yours).
    let calendar = match &request.calendar_id {
        Some(raw) => {
            let cal = DavCollectionId(raw.value()?);
            mail.check_calendar(cal)
                .await
                .map_err(|e| write_error(&e))?;
            Some(cal)
        }
        None => None,
    };
    if let Some(r) = &request.revision {
        revision_ok(r)?;
    }
    let (budget, gate) = send_gate(host);
    let result = mail
        .answer_invitation(
            message,
            InvitationAnswer {
                answer: part_stat,
                send_reply: request.send_reply,
                comment: request.comment,
                calendar,
                revision: request.revision,
                answer_as_self: request.answer_as_self,
            },
            gate,
        )
        .await
        .map_err(|e| budget.error(&e))?;
    Ok(action_view(result))
}

async fn invitation_update(
    host: &MailHost,
    args: Value,
) -> Result<InvitationActionView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let message = checked_message(&mail, &args).await?;
    let args: MessageRequestArgs<InvitationChangeRequest> = parse(args)?;
    revision_ok(&args.request.revision)?;
    let result = mail
        .update_from_invitation(
            message,
            args.request.revision,
            args.request.confirm_unverified,
        )
        .await
        .map_err(|e| write_error(&e))?;
    Ok(action_view(result))
}

async fn invitation_remove(
    host: &MailHost,
    args: Value,
) -> Result<InvitationActionView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let message = checked_message(&mail, &args).await?;
    let args: MessageRequestArgs<InvitationChangeRequest> = parse(args)?;
    revision_ok(&args.request.revision)?;
    let result = mail
        .remove_from_invitation(
            message,
            args.request.revision,
            args.request.confirm_unverified,
        )
        .await
        .map_err(|e| write_error(&e))?;
    Ok(action_view(result))
}

/// Add To My Calendar Only (Meetings D3): the server's `invitation_add`.
async fn invitation_add(
    host: &MailHost,
    args: Value,
) -> Result<InvitationActionView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let message = checked_message(&mail, &args).await?;
    let args: MessageRequestArgs<InvitationAddRequest> = parse(args)?;
    let calendar = DavCollectionId(args.request.calendar_id.value()?);
    mail.check_calendar(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    let result = mail
        .add_invitation_to_calendar(message, calendar)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(action_view(result))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::commands::limits::{Policy, WindowLimit};

    #[test]
    fn a_calendar_id_in_the_request_is_a_number_or_a_decimal_string() {
        assert_eq!(BodyId::Number(3).value().unwrap(), 3);
        assert_eq!(BodyId::Text("3".into()).value().unwrap(), 3);
        for bad in ["", "0", "-3", "+3", " 3", "3x", "99999999999999999999"] {
            assert_eq!(
                BodyId::Text(bad.into()).value().unwrap_err(),
                CommandError::not_found(),
                "{bad}"
            );
        }
        assert_eq!(
            BodyId::Number(0).value().unwrap_err(),
            CommandError::not_found()
        );
        let both: Vec<InvitationAnswerRequest> = [
            json!({ "answer": "accepted", "calendarId": 3 }),
            json!({ "answer": "accepted", "calendarId": "3" }),
        ]
        .into_iter()
        .map(|v| serde_json::from_value(v).unwrap())
        .collect();
        for r in both {
            assert_eq!(r.calendar_id.unwrap().value().unwrap(), 3);
            assert!(r.send_reply);
            assert!(r.comment.is_empty() && r.revision.is_none());
            assert!(!r.answer_as_self, "Answer As is never assumed");
        }
        let r: InvitationAnswerRequest =
            serde_json::from_value(json!({ "answer": "accepted", "answerAsSelf": true })).unwrap();
        assert!(r.answer_as_self);
        // The calendar's answer too (review M1): never assumed, carried when chosen.
        let r: EventAnswerRequest =
            serde_json::from_value(json!({ "answer": "accepted", "revision": "\"1\"" })).unwrap();
        assert!(!r.answer_as_self, "Answer As is never assumed");
        let r: EventAnswerRequest = serde_json::from_value(
            json!({ "answer": "accepted", "revision": "\"1\"", "answerAsSelf": true }),
        )
        .unwrap();
        assert!(r.answer_as_self);
        assert!(serde_json::from_value::<EventAnswerRequest>(
            json!({ "answer": "accepted", "revision": "\"1\"", "answerAs": "boss@example.com" })
        )
        .is_err());
        // Add To My Calendar Only names a calendar and nothing else: no
        // address can be given.
        let r: InvitationAddRequest = serde_json::from_value(json!({ "calendarId": "3" })).unwrap();
        assert_eq!(r.calendar_id.value().unwrap(), 3);
        for bad in [
            json!({}),
            json!({ "calendarId": 3, "answerAs": "boss@example.com" }),
        ] {
            assert!(serde_json::from_value::<InvitationAddRequest>(bad).is_err());
        }
        // Not an id at all, or an unknown field, is not a request.
        for bad in [
            json!({ "answer": "accepted", "calendarId": true }),
            json!({ "answer": "accepted", "x": 1 }),
        ] {
            assert!(serde_json::from_value::<InvitationAnswerRequest>(bad).is_err());
        }
    }

    /// Another answer is a request, answered `422` on `answer` (as the
    /// server and the engine answer), not `400`.
    #[test]
    fn an_unknown_answer_is_a_field_problem() {
        let r: InvitationAnswerRequest =
            serde_json::from_value(json!({ "answer": "delegated" })).unwrap();
        let e = answer_of(&r.answer).unwrap_err();
        assert_eq!(e.status, 422);
        assert_eq!(e.fields.unwrap()[0].field, "answer");
        for good in ["accepted", "tentative", "declined"] {
            assert!(answer_of(good).is_ok(), "{good}");
        }
        assert!(answer_of("Accepted").is_err());
    }

    /// A check of the gate that fails keeps the limit's own error, answered
    /// instead of the engine's; counting counts.
    #[test]
    fn the_gate_answers_the_limits_own_error() {
        let policy = Policy {
            sends: WindowLimit {
                max: 1,
                window: Duration::from_mins(10),
            },
            ..Policy::desktop()
        };
        let host = MailHost::with_policy(None, policy);
        let (budget, gate) = send_gate(&host);
        assert!(gate.check(1));
        gate.count(1);
        assert!(!gate.check(1));
        let engine = MailError {
            retry_after: None,
            picture: None,
            code: wemailit_core::ErrorCode::TooLarge,
            message: "x".into(),
            field: None,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        };
        assert_eq!(budget.error(&engine).code.as_str(), "rate_limited");
        // Taken once: a later error is the engine's own.
        assert_ne!(budget.error(&engine).code.as_str(), "rate_limited");
    }

    #[test]
    fn the_card_takes_the_viewers_zone() {
        let a: InvitationArgs =
            serde_json::from_value(json!({ "messageId": 1, "timeZone": "Europe/Berlin" })).unwrap();
        assert_eq!(a.time_zone.as_deref(), Some("Europe/Berlin"));
        let a: InvitationArgs = serde_json::from_value(json!({ "messageId": 1 })).unwrap();
        assert!(a.time_zone.is_none());
        let c: InvitationChangeRequest =
            serde_json::from_value(json!({ "revision": "\"1\"" })).unwrap();
        assert!(!c.confirm_unverified);
        let c: InvitationChangeRequest =
            serde_json::from_value(json!({ "revision": "\"1\"", "confirmUnverified": true }))
                .unwrap();
        assert!(c.confirm_unverified);
    }

    /// The windows count first, before the engine is needed (there is none
    /// here): an answer counts `calendar_write` and checks the sending
    /// limits, reading counts `calendar`.
    #[tokio::test]
    async fn the_windows_count_before_anything_else() {
        let policy = Policy {
            calendar_write: WindowLimit {
                max: 2,
                window: Duration::from_secs(60),
            },
            calendar: WindowLimit {
                max: 1,
                window: Duration::from_secs(60),
            },
            ..Policy::desktop()
        };
        let host = MailHost::with_policy(None, policy);
        for name in [
            "mail_message_invitation_update",
            "mail_message_invitation_remove",
        ] {
            let e = dispatch(&host, name, json!({})).await.unwrap_err();
            assert_eq!(e, CommandError::engine_not_running(), "{name}");
        }
        for name in [
            "mail_calendar_event_answer",
            "mail_message_invitation_answer",
            "mail_message_invitation_update",
            "mail_message_invitation_add",
        ] {
            let e = dispatch(&host, name, json!({ "messageId": 1, "eventId": 1 }))
                .await
                .unwrap_err();
            assert_eq!((e.code.as_str(), e.status), ("rate_limited", 429), "{name}");
        }
        let e = dispatch(&host, "mail_message_invitation", json!({ "messageId": 0 }))
            .await
            .unwrap_err();
        assert_eq!(e, CommandError::engine_not_running());
        let e = dispatch(&host, "mail_message_invitation", json!({ "messageId": 1 }))
            .await
            .unwrap_err();
        assert_eq!(e.code.as_str(), "rate_limited");
        let e = dispatch(&host, "mail_drop_tables", json!({}))
            .await
            .unwrap_err();
        assert_eq!(e, CommandError::not_found());
    }

    /// The sending limits are no longer checked before an answer: the
    /// engine checks them only for an answer WeMailIt sends (one the
    /// calendar server sends needs no room), so with the limits used up the
    /// command still gets as far as the engine.
    #[tokio::test]
    async fn an_answer_is_checked_by_the_engine_not_up_front() {
        let policy = Policy {
            sends: WindowLimit {
                max: 1,
                window: Duration::from_mins(10),
            },
            ..Policy::desktop()
        };
        let host = MailHost::with_policy(None, policy);
        // Checking alone counts nothing.
        for _ in 0..3 {
            let e = dispatch(&host, "mail_calendar_event_answer", json!({}))
                .await
                .unwrap_err();
            assert_eq!(e, CommandError::engine_not_running());
        }
        host.count_send(1);
        for name in [
            "mail_calendar_event_answer",
            "mail_message_invitation_answer",
        ] {
            let e = dispatch(&host, name, json!({})).await.unwrap_err();
            assert_eq!(e, CommandError::engine_not_running(), "{name}");
        }
        // Update My Calendar and Remove From Calendar send nothing.
        let e = dispatch(&host, "mail_message_invitation_update", json!({}))
            .await
            .unwrap_err();
        assert_eq!(e, CommandError::engine_not_running());
    }
}
