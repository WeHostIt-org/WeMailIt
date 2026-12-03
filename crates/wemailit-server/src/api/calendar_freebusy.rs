//! The Scheduling Assistant's busy times (`design/mockups/calendar-next.html`,
//! view 4, decisions 10 and 11): `POST /mail/calendars/{calendarId}/free-busy`,
//! under [`Access::Mail`](super::Access::Mail) like every mail route.
//!
//! - Counted first (`mail_calendar_free_busy`, 30 a minute: each request asks
//!   a mail server), then the calendar is checked as the person's (another
//!   person's, a missing or malformed id: the same `404`), then the body.
//! - The question goes only to the mail server of that calendar's account,
//!   through that account, about the account and the people on its own mail
//!   server; anyone else is answered `outside` without being named to any
//!   server.
//! - The answer holds busy, tentative and away times only, never a title,
//!   place or anything else of anyone's events (the engine reads nothing
//!   else). Nothing is stored, audited or logged of the people or times.
//! - A `POST` so the addresses travel in the body, never in an address.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{body::Bytes, extract::Path, http::HeaderMap, Json};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::calendar::freebusy::{
    check_fields, BusyKind, FreeBusy, FreeBusyOutcome, FreeBusyQuery, PersonState,
};
use wemailit_core::DavCollectionId;

use super::error::{ApiError, ApiResult, AppError};
use super::extract::{parse_json, require_json};
use super::mail::{mail_error, parse_id, MailAccess};

/// `POST /mail/calendars/{calendarId}/free-busy`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreeBusyRequest {
    /// The people of the meeting (email addresses, at most 100; may be
    /// empty). Your own address is left out (your row always comes first).
    pub people: Option<Vec<String>>,
    /// Start of the time asked about (Unix seconds).
    pub from: Option<i64>,
    /// End of the time asked about (Unix seconds), after `from` and at most
    /// two weeks later.
    pub to: Option<i64>,
}

/// How the calendar service answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FreeBusyOutcomeName {
    /// It answered; each person's `state` says what it said about them.
    Answered,
    /// It does not answer busy-time questions ("Busy Times Are Not
    /// Available"); people can still be invited.
    NotOffered,
    /// It refused the account's saved password for calendars.
    SignInRefused,
    /// It could not be reached, or did not answer in time.
    Unavailable,
}

/// What is known of one person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PersonStateName {
    /// The busy times are listed (none: free all the time asked about).
    Known,
    /// Not on your mail server: never asked ("Not known: outside your mail
    /// server").
    Outside,
    /// Asked, but not answered for this person, or the service did not
    /// answer (`outcome`).
    NotKnown,
}

/// How busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BusyKindName {
    /// Busy.
    Busy,
    /// Tentatively busy (draw it striped, not only lighter).
    Tentative,
    /// Out of the office, not working.
    Away,
}

/// One busy time: when and how busy, nothing else.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BusyPeriodView {
    /// Unix seconds, within `from` and `to`.
    pub start: i64,
    /// Unix seconds, after `start`.
    pub end: i64,
    /// How busy.
    pub kind: BusyKindName,
}

/// One person's row.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonBusyView {
    /// The address as asked (yours for the first row).
    pub address: String,
    /// Your own row (the first).
    pub you: bool,
    /// What is known of them.
    pub state: PersonStateName,
    /// The busy times, by start (only when `known`). Free time is not
    /// listed.
    pub busy: Vec<BusyPeriodView>,
    /// More than 1,000 busy times: the rest are left out.
    pub truncated: bool,
}

/// The busy times found.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FreeBusyView {
    /// How the calendar service answered.
    pub outcome: FreeBusyOutcomeName,
    /// Start of the time asked about (Unix seconds).
    pub from: i64,
    /// End of the time asked about (Unix seconds).
    pub to: i64,
    /// Your row first, then the people in the order asked (each once).
    pub people: Vec<PersonBusyView>,
}

/// The view of the engine's answer, field for field.
pub fn free_busy_view(found: FreeBusy) -> FreeBusyView {
    FreeBusyView {
        outcome: match found.outcome {
            FreeBusyOutcome::Answered => FreeBusyOutcomeName::Answered,
            FreeBusyOutcome::NotOffered => FreeBusyOutcomeName::NotOffered,
            FreeBusyOutcome::SignInRefused => FreeBusyOutcomeName::SignInRefused,
            FreeBusyOutcome::Unavailable => FreeBusyOutcomeName::Unavailable,
        },
        from: found.from,
        to: found.to,
        people: found
            .people
            .into_iter()
            .map(|p| PersonBusyView {
                address: p.address,
                you: p.you,
                state: match p.state {
                    PersonState::Known => PersonStateName::Known,
                    PersonState::Outside => PersonStateName::Outside,
                    PersonState::NotKnown => PersonStateName::NotKnown,
                },
                busy: p
                    .busy
                    .into_iter()
                    .map(|b| BusyPeriodView {
                        start: b.start,
                        end: b.end,
                        kind: match b.kind {
                            BusyKind::Busy => BusyKindName::Busy,
                            BusyKind::Tentative => BusyKindName::Tentative,
                            BusyKind::Away => BusyKindName::Away,
                        },
                    })
                    .collect(),
                truncated: p.truncated,
            })
            .collect(),
    }
}

/// The busy times of the people of a meeting, for the Scheduling Assistant:
/// asked of the mail server of the calendar's account (yours), through that
/// account, about you and the people on that mail server only. People
/// outside it are `outside` and are never named to any server. Only busy,
/// tentative and away times come back, never what anyone's events are.
/// How the calendar service answered is `outcome`; whether Mailcow (`SOGo`)
/// answers busy times for other people is not known yet (`not_offered`
/// when it does not).
#[utoipa::path(
    post,
    path = "/mail/calendars/{calendarId}/free-busy",
    operation_id = "calendar_free_busy",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("calendarId" = String, Path, description = "Calendar id (the one the meeting is in)")),
    request_body = FreeBusyRequest,
    responses(
        (status = 200, description = "The busy times, or why there are none (`outcome`)", body = FreeBusyView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such calendar of yours (or not in an account this sign-in opens)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `people` missing (`required`), over 100 (`too_many`) or not all email addresses (`invalid_address`); `from` or `to` missing (`required`), `to` not after `from` or outside 1970 to 9999 (`invalid`), over two weeks after it (`too_long`)", body = ApiError),
        (status = 429, description = "`rate_limited` (30 busy-time questions a minute)", body = ApiError),
    )
)]
pub async fn free_busy(
    mail: MailAccess,
    Path(calendar): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<FreeBusyView>> {
    mail.count_calendar_free_busy()?;
    let calendar = DavCollectionId(parse_id(&calendar)?);
    // The calendar must be the person's before the body is looked at.
    mail.mail()
        .check_calendar(calendar)
        .await
        .map_err(|e| mail_error(&e))?;
    require_json(&headers)?;
    let request: FreeBusyRequest = parse_json(&body)?;
    let (people, from, to) = check_fields(request.people.as_deref(), request.from, request.to)
        .map_err(|list| {
            let mut errors = crate::settings::Errors::default();
            for (field, code, message) in list {
                errors.add(field, code, message);
            }
            AppError::validation(errors.into_vec())
        })?;
    let found = mail
        .mail()
        .calendar_free_busy(FreeBusyQuery {
            calendar,
            people,
            from,
            to,
        })
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(free_busy_view(found)))
}
