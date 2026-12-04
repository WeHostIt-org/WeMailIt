//! Calendars, round three: meetings. Answering an invitation in the
//! calendar, and the invitation card of a mail (`text/calendar` parts,
//! iTIP / iMIP): what it is, and Accept / Tentative / Decline, Update My
//! Calendar and Remove From Calendar, under
//! [`Access::Mail`](super::Access::Mail) like every mail route.
//!
//! # Rules
//!
//! - **Hostile input.** An invitation is the sender's text. Reading one
//!   never changes, adds or sends anything; every action is the person's
//!   own request. The card says who sent the mail and who the organizer is,
//!   and whether they match; when they do not, nothing can be done with it.
//!   A mail in Junk shows the details only.
//! - **Order.** Each request counts towards its rate limits first (an answer
//!   also checks the sending limits), then the message or event id in the
//!   path is looked up (another person's, a missing one and a malformed id
//!   all give the same `404`), then the body is read and a calendar id in it
//!   looked up the same way, then refusals, field problems and the revision.
//! - **Answers go to the organizer only**, through the normal send path
//!   (its checks and the sending limits) when WeMailIt sends them, or by the
//!   calendar server when it put the event there (RFC 6638). Never both.
//! - **Updates and cancellations** apply only to the same event in the
//!   person's own calendar, only from its organizer, and only when newer.
//! - **Audit.** `mail.calendar_event_answered`, `mail.invitation_answered`,
//!   `mail.invitation_added`, `mail.invitation_updated` and
//!   `mail.invitation_removed` record the
//!   person, the account, the answer and the outcome, never a title, an
//!   address or a comment.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::sync::Arc;

use axum::{
    extract::{Path, RawQuery, Request},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::calendar::meeting::{
    answer_named, AnswerOutcome, InvitationAction, InvitationAnswer, InvitationCard,
    InvitationOutcome, SendBudget, SendGate,
};
use wemailit_core::calendar::PartStat;
use wemailit_core::{AccountId, CalendarEventId, DavCollectionId, MessageId};

use super::calendar::{part_stat_name, replies_by_name, PartStatName, RepliesByName};
use super::calendar_write::{revision_ok, write_error, MAX_SMALL_BODY_BYTES};
use super::contacts_write::read_json;
use super::error::{ApiError, ApiResult, AppError};
use super::mail::{parse_id, MailAccess};

// ---------------------------------------------------------------------------
// Sending limits
// ---------------------------------------------------------------------------

/// The person's sending limits, for the engine to check and count the
/// people a calendar write tells ([`SendGate`]): the limit error of a
/// check that failed is kept, and answered instead of the engine's.
pub(super) struct RouteBudget {
    mail: MailAccess,
    refused: std::sync::Mutex<Option<AppError>>,
}

impl SendBudget for RouteBudget {
    fn check(&self, people: u32) -> bool {
        match self.mail.check_send_budget(people) {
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
        self.mail.count_send(people);
    }
}

impl RouteBudget {
    /// The engine's error `e`, or the limit error that caused it.
    pub(super) fn error(&self, e: &wemailit_core::MailError) -> AppError {
        self.refused
            .lock()
            .ok()
            .and_then(|mut r| r.take())
            .unwrap_or_else(|| write_error(e))
    }
}

/// The sending limits of `mail` as a gate for the engine.
pub(super) fn send_gate(mail: &MailAccess) -> (Arc<RouteBudget>, SendGate) {
    let budget = Arc::new(RouteBudget {
        mail: mail.clone(),
        refused: std::sync::Mutex::new(None),
    });
    (budget.clone(), SendGate::new(budget))
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// The answer named in a request (`accepted`, `tentative`, `declined`); any
/// other value is `422 validation_failed` on `answer`, as the engine and
/// the desktop answer.
fn answer_of(name: &str) -> ApiResult<PartStat> {
    answer_named(name).ok_or_else(|| {
        let mut e = crate::settings::Errors::default();
        e.add(
            "answer",
            "invalid",
            "Answer accepted, tentative or declined.",
        );
        AppError::validation(e.into_vec())
    })
}

fn yes() -> bool {
    true
}

/// Your answer to an invitation in your calendar.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventAnswerRequest {
    /// Your answer: `accepted`, `tentative` or `declined` (another value
    /// is `422`).
    pub answer: String,
    /// The event's `revision` as read.
    pub revision: String,
    /// Tell the organizer (default `true`). `false`: saved, nobody told.
    #[serde(default = "yes")]
    pub send_reply: bool,
    /// Answer As your own address: required when the event does not name
    /// your address among its people (`yourAnswer` is empty), else `422`
    /// on `answerAsSelf`. The address is always your account's; no other
    /// can be chosen.
    #[serde(default)]
    pub answer_as_self: bool,
}

/// Your answer to the invitation in a mail.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvitationAnswerRequest {
    /// Your answer: `accepted`, `tentative` or `declined` (another value
    /// is `422`).
    pub answer: String,
    /// Send A Reply To the organizer (default `true`).
    #[serde(default = "yes")]
    pub send_reply: bool,
    /// Add A Comment: only when WeMailIt sends the reply (`replyBy`
    /// `wemailit`), at most 500 characters, no control characters other
    /// than line breaks; otherwise empty.
    #[serde(default)]
    pub comment: String,
    /// A new invitation accepted or tentative: the calendar to add it to
    /// (one of `calendars`).
    #[serde(default)]
    pub calendar_id: Option<String>,
    /// The `event.revision` of the card (an invitation in your calendar).
    #[serde(default)]
    pub revision: Option<String>,
    /// Answer As your own address: required when the card has
    /// `youAnswerAs` (your address is not among the people invited), else
    /// `422` on `answerAsSelf`. The address is always your account's; no
    /// other can be chosen.
    #[serde(default)]
    pub answer_as_self: bool,
}

/// Add To My Calendar Only: a new invitation not addressed to you, added
/// as your own event.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvitationAddRequest {
    /// The calendar to add it to (one of `calendars`).
    pub calendar_id: String,
}

/// Update My Calendar or Remove From Calendar.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvitationChangeRequest {
    /// The `event.revision` of the card.
    pub revision: String,
    /// The person confirmed acting on a mail whose sender was not verified
    /// (`senderVerified` false): needed then, else `422` on
    /// `confirmUnverified`.
    #[serde(default)]
    pub confirm_unverified: bool,
}

/// The invitation card's query.
#[derive(Debug, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation only; the query is parsed by `invitation_zone`
pub struct InvitationQuery {
    /// The viewer's IANA zone: all-day conflicts are the days there
    /// (default: Settings → Calendar's zone, else UTC).
    #[param(rename = "timeZone")]
    time_zone: Option<String>,
}

/// The `timeZone` of the invitation card's query (others are ignored, as
/// on every query); a zone that is not one is `422` on `timeZone`.
fn invitation_zone(query: Option<&str>) -> ApiResult<Option<String>> {
    let mut zone = None;
    for (k, v) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if k == "timeZone" {
            zone = Some(v.into_owned());
        }
    }
    match zone {
        Some(z) if !wemailit_core::calendar::known_zone(&z) => {
            let mut e = crate::settings::Errors::default();
            e.add(
                "timeZone",
                "invalid",
                "Give an IANA time zone, such as Europe/Berlin.",
            );
            Err(AppError::validation(e.into_vec()))
        }
        other => Ok(other),
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// How answering an event ended.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventAnswerView {
    /// `saved`; `changed` (changed elsewhere since `revision`: nothing
    /// written or sent; reload); `gone` (no longer on the server).
    pub outcome: String,
    /// What became of your answer: `sent` (WeMailIt sent it), `not_sent`
    /// (nobody told), `failed` (WeMailIt could not send it: `replyError`;
    /// the calendar was still written), `by_server` (the calendar server
    /// tells the organizer).
    pub reply: String,
    /// Why sending failed (`reply` `failed`; show as text only).
    pub reply_error: Option<String>,
    /// An answer goes to the organizer (`reply` `sent` or `by_server`).
    pub sent: bool,
    /// The event.
    pub event_id: Option<String>,
}

/// The organizer of an invitation (show as text only).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationOrganizerView {
    /// Their name.
    pub name: Option<String>,
    /// Their address.
    pub address: Option<String>,
}

/// The event an invitation is about, in your calendar.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationEventView {
    /// Event id.
    pub event_id: String,
    /// Calendar id.
    pub calendar_id: String,
    /// The calendar's name (show as text only).
    pub calendar_name: String,
    /// The version to act against.
    pub revision: Option<String>,
    /// Cancelled already.
    pub cancelled: bool,
    /// Its calendar is read-only.
    pub read_only: bool,
}

/// An update: the event in your calendar before (the invitation has the new
/// values).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationChangesView {
    /// The title before.
    pub summary: String,
    /// The place before.
    pub location: String,
    /// The start before (Unix seconds).
    pub start: i64,
    /// The end before.
    pub end: i64,
    /// All day before.
    pub all_day: bool,
    /// All day: the first day before.
    pub start_date: Option<String>,
    /// All day: the day after the last before.
    pub end_date: Option<String>,
    /// The time changed: your earlier answer no longer holds.
    pub time_changed: bool,
}

/// An event of your day at the same time.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConflictView {
    /// Event id.
    pub event_id: String,
    /// Its title (show as text only).
    pub summary: String,
    /// Start (Unix seconds).
    pub start: i64,
    /// End.
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day (`YYYY-MM-DD`; show this, not `start`).
    pub start_date: Option<String>,
    /// All day: the day after the last.
    pub end_date: Option<String>,
}

/// Everyone's answers to your meeting, from your calendar.
#[derive(Debug, Clone, Serialize, ToSchema)]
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

/// An answer to your invitation.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationReplyView {
    /// Who answered (show as text only).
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

/// A calendar a new invitation can be added to.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationCalendarView {
    /// Calendar id.
    pub id: String,
    /// Its name (show as text only).
    pub name: String,
}

/// What can be done with the invitation now.
#[allow(clippy::struct_excessive_bools)] // one flag per button
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationActionsView {
    /// Accept / Tentative / Decline.
    pub answer: bool,
    /// Update My Calendar.
    pub update: bool,
    /// Remove From Calendar; about one day of a series (`occurrence`):
    /// Remove This Day From My Calendar.
    pub remove: bool,
    /// Add To My Calendar Only (your address is not among the people
    /// invited): adds it as your own event, without people; nothing is
    /// ever sent for it. Lead with this; answering is Answer As.
    pub add_only: bool,
}

/// The invitation card of a mail. All text is the sender's: show it as
/// text only, never as HTML or a link.
#[allow(clippy::struct_excessive_bools)] // one flag per fact
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationView {
    /// Message id.
    pub message_id: String,
    /// The account it arrived in.
    pub account_id: String,
    /// `request`, `cancel` or `reply`.
    pub method: String,
    /// `new` (not in your calendar), `current` (in your calendar, as new),
    /// `update` (newer than your copy), `cancel`, `reply` (an answer to
    /// your invitation).
    pub kind: String,
    /// The mail is in Junk: details only, no actions.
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
    /// All day: the first day (`YYYY-MM-DD`).
    pub start_date: Option<String>,
    /// All day: the day after the last.
    pub end_date: Option<String>,
    /// The organizer's zone, when made in one.
    pub time_zone: Option<String>,
    /// A series.
    pub repeats: bool,
    /// About one day of a series only. With the series in your calendar:
    /// Update This Day In My Calendar (`update`, your answer kept) or Remove
    /// This Day From My Calendar (`remove`, the day kept 30 days under
    /// Recently Deleted: `deletedId`); a day of a series you do not have is
    /// new to you and can be answered. "This day and every day after it"
    /// (a `RANGE`) offers nothing.
    pub occurrence: bool,
    /// The organizer.
    pub organizer: InvitationOrganizerView,
    /// The mail's sender.
    pub sender_address: Option<String>,
    /// The sender is the organizer (a reply: the person answering). False:
    /// flag it, "Sent by <senderAddress>, not by the organizer".
    pub sender_matches: bool,
    /// The person's own mail server verified the sender's domain (its
    /// topmost `Authentication-Results` says DMARC, or an aligned DKIM,
    /// passed). False: say so; Update and Remove then need
    /// `confirmUnverified`.
    pub sender_verified: bool,
    /// Older than the event in your calendar (`kind` `current`): changed
    /// since, nothing offered; `changes` holds your calendar's newer values.
    pub outdated: bool,
    /// The times are known (a reply or cancellation without them, and no
    /// copy: `start` and `end` are 0).
    pub times_known: bool,
    /// How many people are invited.
    pub attendee_count: u32,
    /// Your address is not among the people invited (a list, or another
    /// address of yours): answering is only as this address, your
    /// account's, and only with `answerAsSelf`. WeMailIt knows no aliases.
    pub you_answer_as: Option<String>,
    /// Not addressed to you: the list it most likely came through (an
    /// address of the mail's To or Cc among the people invited, else a
    /// group among them). Shown only; never answered as.
    pub via: Option<String>,
    /// Your address is among the people invited.
    pub addressed_to_you: bool,
    /// Your answer.
    pub your_answer: Option<PartStatName>,
    /// The event in your calendar.
    pub event: Option<InvitationEventView>,
    /// An update: the values before; `outdated`: your calendar's newer
    /// values.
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

fn invitation_view(c: InvitationCard) -> InvitationView {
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

/// The invitation of a mail, if it has one WeMailIt reads.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MessageInvitationView {
    /// `null`: no readable `text/calendar` part.
    pub invitation: Option<InvitationView>,
}

/// How an invitation action ended.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InvitationActionView {
    /// `saved` (the calendar was written), `sent` (nothing written, the
    /// answer mail was sent: a new invitation declined), `changed` (your
    /// copy changed since `revision`: nothing done), `gone`, `deleted`,
    /// `unavailable`, `copy_not_kept` (as for an event delete), `not_added`
    /// (a new invitation declined with no answer sent: nothing added,
    /// nothing sent).
    pub outcome: String,
    /// What became of your answer (as for an event answer).
    pub reply: String,
    /// Why sending failed (`reply` `failed`; show as text only).
    pub reply_error: Option<String>,
    /// Something was added to your calendar.
    pub added: bool,
    /// An answer goes to the organizer (`reply` `sent` or `by_server`).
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
// Audit
// ---------------------------------------------------------------------------

/// Records an answer or change, never any text of the event or the mail.
/// The change is done by then: an audit entry that cannot be written is
/// logged loudly, never answered as a failure.
async fn audit(
    mail: &MailAccess,
    action: &'static str,
    account: AccountId,
    calendar: Option<DavCollectionId>,
    extra: serde_json::Value,
) {
    let mut details = serde_json::json!({ "count": 1 });
    if let Some(c) = calendar {
        details["calendar"] = serde_json::json!(c.0);
    }
    if let (Some(d), serde_json::Value::Object(extra)) = (details.as_object_mut(), extra) {
        d.extend(extra);
    }
    if let Err(err) = mail.audit_contacts(action, account, None, details).await {
        tracing::error!(
            code = "calendar_audit_failed",
            action,
            account = %account.0,
            error = ?err,
            "a meeting answer or change was made but its audit entry could not be written"
        );
    }
}

/// The audit of an invitation action that wrote or sent something.
async fn audit_action(
    mail: &MailAccess,
    action: &'static str,
    account: AccountId,
    answer: Option<PartStat>,
    result: &InvitationAction,
) {
    let wrote = matches!(
        result.outcome,
        InvitationOutcome::Saved
            | InvitationOutcome::Sent
            | InvitationOutcome::NotAdded
            | InvitationOutcome::Deleted
            | InvitationOutcome::Unavailable
    );
    if !wrote {
        return;
    }
    audit(
        mail,
        action,
        account,
        None,
        serde_json::json!({
            "answer": answer.map(part_stat_name),
            "outcome": result.outcome.as_str(),
            "reply": result.reply.as_str(),
        }),
    )
    .await;
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Answers an invitation in your calendar (Accept / Tentative / Decline),
/// only over the version `revision`. The answer goes to the organizer only:
/// by the calendar server when it put the event there, else by WeMailIt
/// through the normal send path. After a decline the event is hidden from
/// the calendar views.
#[utoipa::path(
    post,
    path = "/mail/calendars/events/{eventId}/answer",
    operation_id = "answer_calendar_event",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("eventId" = String, Path, description = "Event id")),
    request_body = EventAnswerRequest,
    responses(
        (status = 200, description = "How it ended", body = EventAnswerView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such event of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`answer`, `revision`, `answerAsSelf`: the event does not name your address and Answer As was not chosen); or `mail_action_refused`: not an invitation to you, cancelled, in a calendar shared with you, or a read-only calendar", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute, or the sending limits) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn event_answer(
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
    let request: EventAnswerRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let part_stat = answer_of(&request.answer)?;
    revision_ok(&request.revision)?;
    // WeMailIt's own answer mail is checked and counted by the engine,
    // only when it sends one (never for an answer the server sends).
    let (budget, gate) = send_gate(&mail);
    let answer = mail
        .mail()
        .answer_calendar_event(
            id,
            part_stat,
            request.revision,
            request.send_reply,
            request.answer_as_self,
            gate,
        )
        .await
        .map_err(|e| budget.error(&e))?;
    let saved = answer.outcome == AnswerOutcome::Saved;
    if saved {
        audit(
            &mail,
            "mail.calendar_event_answered",
            target.account,
            Some(target.calendar),
            serde_json::json!({
                "answer": part_stat_name(part_stat),
                "reply": answer.reply.as_str(),
            }),
        )
        .await;
    }
    Ok(Json(EventAnswerView {
        outcome: answer.outcome.as_str().into(),
        reply: answer.reply.as_str().into(),
        reply_error: answer.reply_error,
        sent: answer.reply.reaches_organizer(),
        event_id: answer.event.map(|e| e.0.to_string()),
    })
    .into_response())
}

/// The invitation card of a mail: what the `text/calendar` part says, how
/// it stands against your calendar and what can be done. Reading never
/// changes, adds or sends anything.
#[utoipa::path(
    get,
    path = "/mail/messages/{messageId}/invitation",
    operation_id = "message_invitation",
    tag = "mail",
    security(("session" = [])),
    params(("messageId" = String, Path, description = "Message id"), InvitationQuery),
    responses(
        (status = 200, description = "The card, or `null`", body = MessageInvitationView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such message of yours", body = ApiError),
        (status = 422, description = "`validation_failed` (`timeZone`)", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute) or `mail_busy` (also while your own copy is looked for on the calendar server)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn message_invitation(
    mail: MailAccess,
    Path(message): Path<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<MessageInvitationView>> {
    mail.count_calendar(false)?;
    let id = MessageId(parse_id(&message)?);
    let zone = invitation_zone(query.as_deref())?;
    let card = mail
        .mail()
        .message_invitation(id, zone)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(MessageInvitationView {
        invitation: card.map(invitation_view),
    }))
}

/// The account a message arrived in (`404` for one not yours).
async fn message_account(mail: &MailAccess, id: MessageId) -> ApiResult<AccountId> {
    Ok(mail
        .mail()
        .message(id)
        .await
        .map_err(|e| write_error(&e))?
        .account_id)
}

/// Answers the invitation in a mail. A new one accepted or tentative is
/// added to `calendarId` and the answer sent by WeMailIt; declined, nothing
/// is added and only the answer is sent. One in your calendar has your
/// answer changed there. Nothing is ever sent to anyone but the organizer.
#[utoipa::path(
    post,
    path = "/mail/messages/{messageId}/invitation/answer",
    operation_id = "answer_message_invitation",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    request_body = InvitationAnswerRequest,
    responses(
        (status = 200, description = "How it ended", body = InvitationActionView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such message, or no such calendar, of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`answer`, `comment`, `calendarId`, `revision`, `answerAsSelf`); or `mail_action_refused`: in Junk, no invitation, not sent by the organizer, read-only, or not answerable now", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute, or the sending limits) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn invitation_answer(
    mail: MailAccess,
    Path(message): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let id = MessageId(parse_id(&message)?);
    let account = message_account(&mail, id).await?;
    let request: InvitationAnswerRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let part_stat = answer_of(&request.answer)?;
    // A calendar named is looked up like every id (404 when not yours).
    let calendar = match request.calendar_id.as_deref() {
        Some(raw) => {
            let cal = DavCollectionId(parse_id(raw)?);
            mail.mail()
                .check_calendar(cal)
                .await
                .map_err(|e| write_error(&e))?;
            Some(cal)
        }
        None => None,
    };
    if let Some(r) = &request.revision {
        revision_ok(r)?;
    }
    // The answer mail WeMailIt sends is checked and counted by the engine.
    let (budget, gate) = send_gate(&mail);
    let result = mail
        .mail()
        .answer_invitation(
            id,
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
    audit_action(
        &mail,
        "mail.invitation_answered",
        account,
        Some(part_stat),
        &result,
    )
    .await;
    Ok(Json(action_view(result)).into_response())
}

/// Update My Calendar: replaces your copy of the event with the newer
/// version in the mail (only from the organizer, only the same event, only
/// over `revision`). Nothing is sent.
#[utoipa::path(
    post,
    path = "/mail/messages/{messageId}/invitation/update",
    operation_id = "update_from_invitation",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    request_body = InvitationChangeRequest,
    responses(
        (status = 200, description = "How it ended", body = InvitationActionView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such message of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`revision`, `confirmUnverified`); or `mail_action_refused`: in Junk, no update, not sent by the organizer, a copy the calendar server updates, or read-only", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn invitation_update(
    mail: MailAccess,
    Path(message): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let id = MessageId(parse_id(&message)?);
    let account = message_account(&mail, id).await?;
    let request: InvitationChangeRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    revision_ok(&request.revision)?;
    let result = mail
        .mail()
        .update_from_invitation(id, request.revision, request.confirm_unverified)
        .await
        .map_err(|e| write_error(&e))?;
    audit_action(&mail, "mail.invitation_updated", account, None, &result).await;
    Ok(Json(action_view(result)).into_response())
}

/// Remove From Calendar: deletes a cancelled event (a copy is kept under
/// Recently Deleted; nobody is told), only from the organizer's
/// cancellation and only over `revision`.
#[utoipa::path(
    post,
    path = "/mail/messages/{messageId}/invitation/remove",
    operation_id = "remove_from_invitation",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    request_body = InvitationChangeRequest,
    responses(
        (status = 200, description = "How it ended", body = InvitationActionView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such message of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`revision`, `confirmUnverified`); or `mail_action_refused`: in Junk, no cancellation, not sent by the organizer, older than your copy, or read-only", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn invitation_remove(
    mail: MailAccess,
    Path(message): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let id = MessageId(parse_id(&message)?);
    let account = message_account(&mail, id).await?;
    let request: InvitationChangeRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    revision_ok(&request.revision)?;
    let result = mail
        .mail()
        .remove_from_invitation(id, request.revision, request.confirm_unverified)
        .await
        .map_err(|e| write_error(&e))?;
    audit_action(&mail, "mail.invitation_removed", account, None, &result).await;
    Ok(Json(action_view(result)).into_response())
}

/// Add To My Calendar Only: adds a new invitation that does not name your
/// address to `calendarId` as your own event, without organizer or people,
/// so nothing is ever sent for it (by WeMailIt or the calendar server).
/// Nothing is sent now.
#[utoipa::path(
    post,
    path = "/mail/messages/{messageId}/invitation/add",
    operation_id = "add_invitation_to_calendar",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    request_body = InvitationAddRequest,
    responses(
        (status = 200, description = "How it ended", body = InvitationActionView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such message, or no such calendar, of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`calendarId`); or `mail_action_refused`: in Junk, no invitation, addressed to you, not sent by the organizer, in your calendar already, or not one of your calendars for it", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn invitation_add(
    mail: MailAccess,
    Path(message): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let id = MessageId(parse_id(&message)?);
    let account = message_account(&mail, id).await?;
    let request: InvitationAddRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let calendar = DavCollectionId(parse_id(&request.calendar_id)?);
    mail.mail()
        .check_calendar(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    let result = mail
        .mail()
        .add_invitation_to_calendar(id, calendar)
        .await
        .map_err(|e| write_error(&e))?;
    audit_action(&mail, "mail.invitation_added", account, None, &result).await;
    Ok(Json(action_view(result)).into_response())
}
