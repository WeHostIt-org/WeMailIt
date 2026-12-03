//! The Scheduling Assistant's busy times: `mail_calendar_free_busy`
//! (`design/mockups/calendar-next.html`, view 4), the server's `POST
//! /mail/calendars/{calendarId}/free-busy`
//! (`crates/wemailit-server/src/api/calendar_freebusy.rs`) with the same wire
//! shapes, validation and error mapping.
//!
//! Order, as on the server: counted first (`calendar_free_busy`, 30 a
//! minute: each question goes to the mail server), then the calendar is
//! checked as the local owner's (a foreign, missing or malformed id is
//! `not_found` whatever else is sent), then the request. The question goes
//! only to the mail server of that calendar's account, about the account and
//! the people on its own mail server; the answer holds busy, tentative and
//! away times only, never what anyone's events are. Nothing of the people or
//! times is logged.

use serde::Deserialize;
use serde_json::Value;
use wemailit_core::calendar::freebusy::{check_fields, FreeBusy, FreeBusyQuery};
use wemailit_core::DavCollectionId;

use super::error::{mail_error, CommandError, FieldError};
use super::mail::{id, parse, MailHost};

/// The server's `POST /mail/calendars/{calendarId}/free-busy` body.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreeBusyRequest {
    /// The people of the meeting (email addresses, at most 100).
    pub people: Option<Vec<String>>,
    /// Start (Unix seconds).
    pub from: Option<i64>,
    /// End (Unix seconds), after `from` and at most two weeks later.
    pub to: Option<i64>,
}

/// `{ calendarId, request }` of `mail_calendar_free_busy`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreeBusyArgs {
    /// Calendar id (the one the meeting is in).
    pub calendar_id: i64,
    /// The server's body.
    pub request: FreeBusyRequest,
}

/// Runs `mail_calendar_free_busy`. The answer is the engine's, which has the
/// server's `FreeBusyView` shape field for field (every name is one word).
///
/// # Errors
///
/// `rate_limited`, `not_found` (not the owner's calendar), `invalid_body`,
/// `validation_failed` with the server's field codes, or the engine's error.
pub async fn free_busy(host: &MailHost, args: Value) -> Result<Value, CommandError> {
    host.hit_calendar_free_busy()?;
    let mail = host.mail()?;
    let raw = args
        .get("calendarId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let calendar = DavCollectionId(id(raw)?);
    mail.check_calendar(calendar)
        .await
        .map_err(|e| mail_error(&e))?;
    let args: FreeBusyArgs = parse(args)?;
    let request = args.request;
    let (people, from, to) = check_fields(request.people.as_deref(), request.from, request.to)
        .map_err(|list| {
            CommandError::validation(
                list.into_iter()
                    .map(|(field, code, message)| FieldError {
                        field: field.to_owned(),
                        code: code.to_owned(),
                        message,
                    })
                    .collect(),
            )
        })?;
    let found: FreeBusy = mail
        .calendar_free_busy(FreeBusyQuery {
            calendar,
            people,
            from,
            to,
        })
        .await
        .map_err(|e| mail_error(&e))?;
    serde_json::to_value(found).map_err(|_| CommandError::internal())
}
