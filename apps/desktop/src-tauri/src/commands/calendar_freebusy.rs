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
use serde_json::{json, Value};
use wemailit_core::calendar::freebusy::{check_fields, FreeBusy, FreeBusyQuery};
use wemailit_core::DavCollectionId;

use super::error::{mail_error, CommandError, FieldError};
use super::mail::{id, parse, MailHost};

/// The server's `POST /mail/calendars/{calendarId}/free-busy` body.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreeBusyRequest {
    /// The people of the meeting (email addresses, at most 30).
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

/// Runs `mail_calendar_free_busy`. The answer is the server's
/// `FreeBusyView` shape, built field by field ([`view`]).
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
    Ok(view(found))
}

/// The server's `FreeBusyView`, built field by field: a field added to the
/// engine's types later never reaches the window unless it is named here.
fn view(found: FreeBusy) -> Value {
    let people: Vec<Value> = found
        .people
        .into_iter()
        .map(|p| {
            let busy: Vec<Value> = p
                .busy
                .into_iter()
                .map(|b| json!({ "start": b.start, "end": b.end, "kind": b.kind }))
                .collect();
            json!({
                "address": p.address,
                "you": p.you,
                "state": p.state,
                "busy": busy,
                "truncated": p.truncated,
            })
        })
        .collect();
    json!({
        "outcome": found.outcome,
        "from": found.from,
        "to": found.to,
        "people": people,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wemailit_core::calendar::freebusy::{
        BusyKind, BusyPeriod, FreeBusyOutcome, PersonBusy, PersonState,
    };

    fn keys(v: &Value) -> Vec<&str> {
        let mut k: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        k.sort_unstable();
        k
    }

    #[test]
    fn the_answer_has_exactly_the_servers_keys() {
        let found = FreeBusy {
            outcome: FreeBusyOutcome::NotOffered,
            from: 10,
            to: 20,
            people: vec![PersonBusy {
                address: "ada@example.org".into(),
                you: true,
                state: PersonState::NotKnown,
                busy: vec![BusyPeriod {
                    start: 11,
                    end: 12,
                    kind: BusyKind::Away,
                }],
                truncated: true,
            }],
        };
        let v = view(found);
        assert_eq!(keys(&v), ["from", "outcome", "people", "to"]);
        assert_eq!(v["outcome"], "not_offered");
        let person = &v["people"][0];
        assert_eq!(
            keys(person),
            ["address", "busy", "state", "truncated", "you"]
        );
        assert_eq!(person["state"], "not_known");
        assert_eq!(keys(&person["busy"][0]), ["end", "kind", "start"]);
        assert_eq!(person["busy"][0]["kind"], "away");
    }
}
