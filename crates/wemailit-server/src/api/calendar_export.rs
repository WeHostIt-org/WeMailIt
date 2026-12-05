//! Exporting a calendar as a calendar file (`.ics`,
//! `design/mockups/calendar-export-save-all.html`, views 1 and 2, decisions
//! D1 to D11), under [`Access::Mail`](super::Access::Mail) like every mail
//! route.
//!
//! # Rules
//!
//! - **Order.** The request counts towards the person's
//!   `mail_calendar_write` rate limit first, then the calendar in the path is
//!   looked up, and only then is the body read: another person's calendar, a
//!   missing or hidden one and a malformed id all give the same `404`.
//! - **A download.** Once the request is known to be good (the dates and
//!   the zone checked too) it counts towards
//!   the person's `mail_download` rate limit and takes a download slot, held
//!   until the answer has been sent (or its sending deadline passed), so a
//!   person cannot keep many 16 MB answers in memory at once.
//! - **Made from WeMailIt's stored copy.** Nothing is asked of the mail
//!   server and nothing is changed. Subscriptions are refused (`422`): the
//!   site publishes its own file. Recently Deleted is never included.
//! - **At most 16 MB**
//!   ([`MAX_EXPORT_BYTES`](wemailit_core::calendar::export::MAX_EXPORT_BYTES)),
//!   and at most 32 MB once escaped in the JSON answer: more is `413`, and
//!   nothing is sent. One export is made at a time in the engine (it holds
//!   a reader connection while it reads); another waits briefly, then gets
//!   `429 mail_busy`.
//! - **Audit.** `mail.calendar_exported` records the person, the account,
//!   the calendar, the counts and whether dates were chosen, never a name or
//!   anything of an event.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    body::{Body, Bytes},
    extract::{Path, Request},
    http::{header, HeaderValue, StatusCode},
    response::Response,
    Extension,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::calendar::export::{export_dates_problem, CalendarExport, ExportDates};
use wemailit_core::{DavCollectionId, ErrorCode as MailCode, MailError};

use super::calendar_write::{write_error, MAX_SMALL_BODY_BYTES};
use super::contacts_write::read_json;
use super::download::{send_time, DeadlineBody};
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::mail::{mail_error, parse_id, MailAccess};
use crate::serve::ResponseDeadline;

/// What to export: every event (no fields), or only the events with a day
/// between two dates (all three fields).
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarExportRequest {
    /// The first day, `YYYY-MM-DD`.
    pub from: Option<String>,
    /// The last day, `YYYY-MM-DD`, at most 10 years after `from`.
    pub to: Option<String>,
    /// The IANA time zone the days are in, such as `Europe/Berlin`.
    pub time_zone: Option<String>,
}

/// A calendar file.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CalendarExportView {
    /// The file name WITH `.ics`: the calendar's name (and the dates, if
    /// chosen), already cleaned with the app's rule for names offered for
    /// saving, or `calendar.ics`.
    pub file_name: String,
    /// The file: one `VCALENDAR` with each event as stored (WeMailIt's own
    /// `X-WEMAILIT-` lines left out) and each time zone once. Empty when
    /// `count` is 0.
    pub ics: String,
    /// Events (a repeating event with its changed days counts once).
    pub count: u32,
    /// Stored events left out because they could not be read.
    pub skipped: u32,
}

/// The dates of a request: none, or all three, and good ones (checked here,
/// before the export counts as a download).
fn dates_of(request: CalendarExportRequest) -> ApiResult<Option<ExportDates>> {
    match (request.from, request.to, request.time_zone) {
        (None, None, None) => Ok(None),
        (Some(from), Some(to), Some(time_zone)) => {
            let dates = ExportDates {
                from,
                to,
                time_zone,
            };
            match export_dates_problem(&dates) {
                Some(field) => Err(field_error(field)),
                None => Ok(Some(dates)),
            }
        }
        (from, to, _) => {
            let field = if from.is_none() {
                "from"
            } else if to.is_none() {
                "to"
            } else {
                "timeZone"
            };
            Err(field_error(field))
        }
    }
}

/// `422 validation_failed` on one field of the request.
fn field_error(field: &'static str) -> AppError {
    let message = match field {
        "from" => "Give the first day as YYYY-MM-DD.",
        "to" => {
            "Give the last day as YYYY-MM-DD, on or after the first and at most 10 years later."
        }
        "timeZone" => "Give an IANA time zone, such as Europe/Berlin.",
        _ => "Check the request and try again.",
    };
    let mut e = crate::settings::Errors::default();
    e.add(field, "invalid", message);
    AppError::validation(e.into_vec())
}

/// An engine error of an export.
fn export_error(err: &MailError) -> AppError {
    match err.code {
        MailCode::TooLarge => AppError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::PayloadTooLarge,
            "These events are more than WeMailIt exports at once (16 MB). Choose fewer dates and \
             export again.",
        ),
        MailCode::InvalidInput => match err.field {
            Some(f @ ("from" | "to" | "timeZone")) => field_error(f),
            _ => field_error("request"),
        },
        MailCode::Refused => write_error(err),
        // Another export holds the engine's turn (exports never hold every
        // reader connection).
        MailCode::Busy => super::send::mail_busy(EXPORT_BUSY),
        _ => mail_error(err),
    }
}

/// The `429 mail_busy` message of an export that found no turn.
const EXPORT_BUSY: &str =
    "Other calendar files are being made on the server right now. Wait a moment and try again.";

/// Exports a calendar as one calendar file (`.ics`): every event, or only
/// the events with a day between two dates (a repeating event comes whole).
/// For your own calendars and calendars shared with you, read-only ones
/// too; never a subscribed calendar. Made from WeMailIt's stored copy:
/// nothing is asked of the mail server and nothing is changed. Counted as a
/// download.
#[utoipa::path(
    post,
    path = "/mail/calendars/{calendarId}/export",
    operation_id = "export_calendar",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("calendarId" = String, Path, description = "Calendar id")),
    request_body = CalendarExportRequest,
    responses(
        (status = 200, description = "The file (`count` 0 and an empty `ics` when no event is in it)", body = CalendarExportView,
            headers(("Cache-Control" = String, description = "`no-store`"))),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such calendar of yours (or it is hidden)", body = ApiError),
        (status = 413, description = "`payload_too_large`: the events are over 16 MB together (or 32 MB once escaped in this JSON answer), or the body is too large", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed` (`from`, `to`, `timeZone`: only some of them, not days, `to` before `from` or more than 10 years later, an unknown zone) or `mail_action_refused` (a subscribed calendar)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes and exports, or 60 downloads, a minute) or `mail_busy` (too many downloads, or another calendar file being made on the server)", body = ApiError),
    )
)]
pub async fn export_calendar(
    mail: MailAccess,
    deadline: Option<Extension<ResponseDeadline>>,
    Path(calendar): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let calendar = DavCollectionId(parse_id(&calendar)?);
    let target = mail
        .mail()
        .check_calendar(calendar)
        .await
        .map_err(|e| export_error(&e))?;
    let request: CalendarExportRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let dates = dates_of(request)?;
    let chose_dates = dates.is_some();
    let slot = mail.begin_download()?;
    let CalendarExport {
        file_name,
        ics,
        count,
        skipped,
    } = mail
        .mail()
        .export_calendar(calendar, dates)
        .await
        .map_err(|e| export_error(&e))?;
    let details = serde_json::json!({
        "calendar": calendar.0,
        "count": count,
        "skipped": skipped,
        "dates": chose_dates,
    });
    if let Err(err) = mail
        .audit_contacts("mail.calendar_exported", target.account, None, details)
        .await
    {
        tracing::error!(
            code = "calendar_audit_failed",
            action = "mail.calendar_exported",
            account = %target.account.0,
            error = ?err,
            "a calendar was exported but its audit entry could not be written"
        );
    }
    let data = serde_json::to_vec(&CalendarExportView {
        file_name,
        ics,
        count,
        skipped,
    })
    .map_err(|e| AppError::Internal(anyhow::anyhow!("calendar export: {e}")))?;
    Ok(json_holding(&mail, deadline, slot, data))
}

/// `data` (JSON) as the answer, holding the download `slot` until it has
/// been sent, never past its sending deadline (as a file download does,
/// see [`super::download`]); the connection closes after it.
fn json_holding(
    mail: &MailAccess,
    deadline: Option<Extension<ResponseDeadline>>,
    slot: super::mail::DownloadSlot,
    data: Vec<u8>,
) -> Response {
    let length = data.len();
    let at = tokio::time::Instant::now()
        + send_time(mail.download_send_time(), mail.download_min_rate(), length);
    let slot = match deadline {
        Some(Extension(d)) => {
            d.set(at);
            d.hold(slot);
            None
        }
        None => Some(slot),
    };
    let mut res = Response::new(Body::new(DeadlineBody::new(Bytes::from(data), slot, at)));
    let h = res.headers_mut();
    h.insert(header::CONNECTION, HeaderValue::from_static("close"));
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_come_all_three_or_none() {
        assert_eq!(dates_of(CalendarExportRequest::default()).unwrap(), None);
        let all = CalendarExportRequest {
            from: Some("2026-01-01".into()),
            to: Some("2026-01-31".into()),
            time_zone: Some("Europe/Berlin".into()),
        };
        assert!(dates_of(all).unwrap().is_some());
        for (req, field) in [
            (
                CalendarExportRequest {
                    to: Some("2026-01-31".into()),
                    ..Default::default()
                },
                "from",
            ),
            (
                CalendarExportRequest {
                    from: Some("2026-01-01".into()),
                    time_zone: Some("UTC".into()),
                    ..Default::default()
                },
                "to",
            ),
            (
                CalendarExportRequest {
                    from: Some("2026-01-01".into()),
                    to: Some("2026-01-31".into()),
                    ..Default::default()
                },
                "timeZone",
            ),
        ] {
            let err = dates_of(req).unwrap_err();
            assert!(format!("{err:?}").contains(field), "{field}");
        }
        // Bad dates are refused here, before the export counts as a
        // download.
        let bad = CalendarExportRequest {
            from: Some("2026-01-01".into()),
            to: Some("2036-01-01".into()),
            time_zone: Some("Europe/Berlin".into()),
        };
        assert!(format!("{:?}", dates_of(bad).unwrap_err()).contains("\"to\""));
        let zone = CalendarExportRequest {
            from: Some("2026-01-01".into()),
            to: Some("2026-01-02".into()),
            time_zone: Some("Mars/Olympus".into()),
        };
        assert!(format!("{:?}", dates_of(zone).unwrap_err()).contains("timeZone"));
    }

    #[test]
    fn a_busy_export_is_mail_busy() {
        let err = MailError {
            code: MailCode::Busy,
            message: "engine text".into(),
            field: None,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
            retry_after: None,
            picture: None,
        };
        let AppError::Api { status, body } = export_error(&err) else {
            panic!("an API error");
        };
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body.code, ErrorCode::MailBusy);
        assert_eq!(body.message, EXPORT_BUSY);
    }
}
