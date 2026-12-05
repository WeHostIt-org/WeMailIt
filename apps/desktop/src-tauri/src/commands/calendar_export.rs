//! Export As Calendar File (calendar-export-save-all.html, views 1 and 2):
//! `mail_calendar_export`, the server's
//! `POST /mail/calendars/{calendarId}/export`
//! (`crates/wemailit-server/src/api/calendar_export.rs`), with the same
//! request, order of checks and error mapping. Dispatched with the
//! subscription and import commands ([`super::calendar_subscribe`]).
//!
//! Made from this computer's own copy, so it works offline: nothing is
//! asked of the mail server. The app saves the file itself: the person
//! chooses where in the Save dialog
//! ([`SaveDialog`](super::attachments::SaveDialog)), never the webview, and
//! the file is written in chunks within the download deadline, at most
//! [`MAX_EXPORT_BYTES`]. With no event to export no dialog is shown.

use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::calendar::export::{export_dates_problem, ExportDates, MAX_EXPORT_BYTES};
use wemailit_core::{DavCollectionId, ErrorCode as MailCode, MailError};

use super::attachments::{save_name, write_file, SaveDialog, WriteError, WRITE_CHUNK_BYTES};
use super::calendar_write::{write_error, CalendarRequestArgs};
use super::error::{mail_error, CommandError, ErrorCode};
use super::mail::{id, parse, MailHost};

/// The server's `CalendarExportRequest`: every event (no fields), or only
/// the events with a day between two dates (all three fields).
#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarExportRequest {
    /// The first day, `YYYY-MM-DD`.
    #[serde(default)]
    pub from: Option<String>,
    /// The last day, `YYYY-MM-DD`.
    #[serde(default)]
    pub to: Option<String>,
    /// The IANA time zone the days are in.
    #[serde(default)]
    pub time_zone: Option<String>,
}

/// What an export ended with: the file is saved by the app itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarExportSavedView {
    /// Written where the person chose (false: the Save dialog was
    /// cancelled, or there was nothing to export; nothing was written).
    pub saved: bool,
    /// The file name offered in the Save dialog (with `.ics`).
    pub file_name: String,
    /// Events in the file.
    pub count: u32,
    /// Stored events left out because they could not be read.
    pub skipped: u32,
    /// The name of the folder it was saved in (such as `Downloads`), for
    /// the toast; only when saved.
    pub folder: Option<String>,
}

/// The dates of a request: none, or all three, and good ones (the server's
/// `dates_of`: checked before the export counts as a download).
fn dates_of(request: CalendarExportRequest) -> Result<Option<ExportDates>, CommandError> {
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
        (from, to, _) => Err(field_error(if from.is_none() {
            "from"
        } else if to.is_none() {
            "to"
        } else {
            "timeZone"
        })),
    }
}

/// `422 validation_failed` on one field (the server's messages).
fn field_error(field: &'static str) -> CommandError {
    let message = match field {
        "from" => "Give the first day as YYYY-MM-DD.",
        "to" => {
            "Give the last day as YYYY-MM-DD, on or after the first and at most 10 years later."
        }
        "timeZone" => "Give an IANA time zone, such as Europe/Berlin.",
        _ => "Check the request and try again.",
    };
    CommandError::problem(field, "invalid", message)
}

/// The server's `export_error`.
fn export_error(err: &MailError) -> CommandError {
    match err.code {
        MailCode::TooLarge => CommandError::new(
            413,
            ErrorCode::PayloadTooLarge,
            "These events are more than WeMailIt exports at once (16 MB). Choose fewer dates and \
             export again.",
        ),
        MailCode::InvalidInput => match err.field {
            Some(f @ ("from" | "to" | "timeZone")) => field_error(f),
            _ => field_error("request"),
        },
        MailCode::Refused => write_error(err),
        _ => mail_error(err),
    }
}

fn not_saved() -> CommandError {
    CommandError::new(
        500,
        ErrorCode::Internal,
        "The calendar file could not be saved there. Choose another folder and try again.",
    )
}

/// `mail_calendar_export`: `{ calendarId, request }`.
pub(super) async fn export(
    host: &MailHost,
    args: Value,
) -> Result<CalendarExportSavedView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    // The calendar first (another person's or a missing one is "not found"
    // before anything else of the arguments is read).
    let raw = args
        .get("calendarId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let calendar = DavCollectionId(id(raw)?);
    mail.check_calendar(calendar)
        .await
        .map_err(|e| export_error(&e))?;
    let args: CalendarRequestArgs<CalendarExportRequest> = parse(args)?;
    let dates = dates_of(args.request)?;
    host.hit_download()?;
    let file = mail
        .export_calendar(calendar, dates)
        .await
        .map_err(|e| export_error(&e))?;
    let (count, skipped) = (file.count, file.skipped);
    // Already named by the app's rule; checked again as every name offered.
    let name = save_name(Some(&file.file_name));
    if count == 0 {
        return Ok(CalendarExportSavedView {
            saved: false,
            file_name: name,
            count,
            skipped,
            folder: None,
        });
    }
    let dialog: Arc<dyn SaveDialog> = host.save_dialog()?;
    let offered = name.clone();
    let chosen = tokio::task::spawn_blocking(move || dialog.choose(&offered))
        .await
        .map_err(|_| CommandError::internal())?;
    let Some(target) = chosen else {
        return Ok(CalendarExportSavedView {
            saved: false,
            file_name: name,
            count,
            skipped,
            folder: None,
        });
    };
    // The folder's own name only (never the whole path), for the toast.
    let folder = target
        .parent()
        .and_then(std::path::Path::file_name)
        .map(|f| f.to_string_lossy().into_owned())
        .filter(|f| !f.is_empty());
    let policy = host.policy();
    let deadline = Instant::now() + policy.download_send_time;
    let guard = host.in_flight().start();
    let data = file.ics.into_bytes();
    let written = tokio::task::spawn_blocking(move || {
        let _held = guard;
        write_file(
            &target,
            data.chunks(WRITE_CHUNK_BYTES).map(Ok::<_, WriteError>),
            MAX_EXPORT_BYTES,
            deadline,
        )
    })
    .await
    .map_err(|_| CommandError::internal())?;
    match written {
        Ok(_) => Ok(CalendarExportSavedView {
            saved: true,
            file_name: name,
            count,
            skipped,
            folder,
        }),
        Err(err) => {
            tracing::warn!(
                command = "mail_calendar_export",
                code = err.code(),
                "writing the calendar file failed"
            );
            Err(not_saved())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_come_all_three_or_none() {
        assert_eq!(dates_of(CalendarExportRequest::default()).unwrap(), None);
        let some =
            |from: Option<&str>, to: Option<&str>, zone: Option<&str>| CalendarExportRequest {
                from: from.map(Into::into),
                to: to.map(Into::into),
                time_zone: zone.map(Into::into),
            };
        assert!(
            dates_of(some(Some("2026-01-01"), Some("2026-01-02"), Some("UTC")))
                .unwrap()
                .is_some()
        );
        for (req, field) in [
            (some(None, Some("2026-01-02"), None), "from"),
            (some(Some("2026-01-01"), None, Some("UTC")), "to"),
            (
                some(Some("2026-01-01"), Some("2026-01-02"), None),
                "timeZone",
            ),
        ] {
            let e = dates_of(req).unwrap_err();
            assert_eq!(e.status, 422);
            assert_eq!(e.fields.unwrap()[0].field, field);
        }
    }
}
