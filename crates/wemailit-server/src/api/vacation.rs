//! Vacation Reply (Settings → Vacation Reply,
//! `design/mockups/vacation-reply.html`): `GET` and
//! `PUT /mail/accounts/{accountId}/vacation`, an account's out-of-office
//! reply, kept in WeMailIt's filter script on its mail server
//! ([`wemailit_core::vacation`]).
//!
//! # Access
//!
//! Exactly as the filters (`super::filters`): the mail access class, the
//! signed-in person's own accounts only (another person's is `404
//! not_found`), never a recovery or single sign-on session (`403
//! forbidden`); the `PUT` is CSRF-protected. Before the account is looked
//! at, every `PUT` counts towards the person's `mail_filters` limit (30 a
//! minute, shared with the filters) and every `GET` towards
//! `mail_vacation_read` (60 a minute, its own): the mail window reads every
//! account's reply when it opens, and those reads must never use up the
//! saves (Turn Off). No mail password is asked: the save uses the account's
//! saved one, like the filters.
//!
//! # Validation
//!
//! Before any connection, on the server whatever the client checked: a body
//! of at most [`MAX_VACATION_BODY_BYTES`], a subject of at most 150
//! characters without control characters (Unicode `Cc`, C1 included), a
//! message of at most 4,000 (line breaks allowed, no other control
//! character), once every 1 to 30 days, and only the account's own
//! addresses: `422 validation_failed` with one field error per problem
//! (`vacation.subject`, code like `too_long`). Nothing typed is echoed.
//!
//! The days are checked only while the reply is on: both or none
//! (`YYYY-MM-DD`), the last not before the first, every problem reported
//! together, with a time zone. While it is off, days that cannot be used
//! are dropped and days in the wrong order are kept. The cases are in
//! `api/vacation-validation-vectors.json`, which the web fake is tested
//! against too.
//!
//! # Time zone
//!
//! The stored zone is the truth. The `GET` returns it (`vacation.timeZone`,
//! with `timeZoneKnown` false when this server's time zone database does not
//! know it). A `PUT` with `timeZone: null` keeps it; only a `PUT` that names
//! a zone changes it. With days, while on, and no zone stored or named, the
//! save is refused (`timeZone`, `unknown_zone`). A stored zone this server
//! does not know is still WeMailIt's: the reply can be saved again with the
//! same days (the stored offsets are kept) or switched off.
//!
//! # Audit log
//!
//! A save that switched the reply on records `mail.vacation_on`, off
//! `mail.vacation_off`, and one that changed a reply that stays on
//! `mail.vacation_changed` (with the names of the fields changed): the
//! person, the account, `method`, the client's address, the days and the
//! time zone. Never the subject, the message or the addresses.
//!
//! The save and its record run in a task of their own that the handler
//! waits for: a client that goes away, or the request's time limit (30
//! seconds, shorter than the engine's), cannot leave a reply saved but not
//! recorded. A save that timed out in the engine may have reached the mail
//! server all the same: it records `mail.vacation_unknown` (`outcome:
//! unknown`, with what was asked: on or off, the days, `days`).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, Request},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::filters::MAX_VERSION_CHARS;
use wemailit_core::sieve::vacation::{
    Foreign, MAX_DAYS, MAX_MESSAGE_CHARS, MAX_SUBJECT_CHARS, MIN_DAYS,
};
use wemailit_core::sieve::{self, Vacation, VacationField, VacationInput, VacationIssue};
use wemailit_core::vacation::{
    VacationContent, VacationInfo, VacationSave, VacationSaveOutcome, VacationSet, VacationState,
};
use wemailit_core::{AccountId, ErrorCode as MailCode, MailError};

use super::error::{ApiError, ApiResult, AppError};
use super::extract::{parse_json, payload_too_large, require_json};
use super::filters::{elsewhere_reason, filters_error, FiltersStatus, MadeElsewhereView, Where};
use super::mail::{mail_error, not_found, parse_id, MailAccess};
use super::send::mail_busy;

/// Largest `PUT` body (a 4,000-character message escaped as JSON fits many
/// times over).
pub const MAX_VACATION_BODY_BYTES: usize = 64 * 1024;

/// The longest time zone name accepted.
const MAX_ZONE_CHARS: usize = 64;

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// A vacation reply as WeMailIt keeps it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VacationReplyView {
    /// Replies are sent (between the days, when set).
    pub enabled: bool,
    /// The first day, `YYYY-MM-DD`; `null`: from saving.
    pub start_date: Option<String>,
    /// The last day, `YYYY-MM-DD` (replies stop at its end); `null`: until
    /// it is turned off.
    pub end_date: Option<String>,
    /// The IANA time zone of the days (`null` without days). It is kept by a
    /// save whose `timeZone` is `null`.
    pub time_zone: Option<String>,
    /// Whether this server's time zone database knows `timeZone` (`true`
    /// without days). When not, the reply can be saved with the same days or
    /// switched off; other days need a zone it knows.
    pub time_zone_known: bool,
    /// The subject of every reply.
    pub subject: String,
    /// The plain-text message (LF line breaks).
    pub message: String,
    /// One reply to the same sender every this many days.
    pub days: u32,
    /// The addresses answered for, the main one first.
    pub addresses: Vec<String>,
}

impl From<Vacation> for VacationReplyView {
    fn from(v: Vacation) -> Self {
        let (start_date, end_date, time_zone) = match v.dates {
            Some(d) => (Some(d.first), Some(d.last), Some(d.zone)),
            None => (None, None, None),
        };
        let time_zone_known = time_zone
            .as_deref()
            .is_none_or(wemailit_core::calendar::known_zone);
        Self {
            enabled: v.enabled,
            start_date,
            end_date,
            time_zone,
            time_zone_known,
            subject: v.subject,
            message: v.message,
            days: v.days,
            addresses: v.addresses,
        }
    }
}

/// What WeMailIt could read of a vacation reply in a script made elsewhere:
/// a best guess, shown read-only.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForeignVacationView {
    /// Its arguments could be read (else only that there is one).
    pub readable: bool,
    /// `:subject`.
    pub subject: Option<String>,
    /// `:days` (or `:seconds` in whole days).
    pub days: Option<u64>,
    /// `:addresses`.
    pub addresses: Vec<String>,
    /// The message (at most 10,000 characters shown).
    pub message: Option<String>,
    /// The first day of a date test, if one was found.
    pub start_date: Option<String>,
    /// The last day of a date test, if one was found.
    pub end_date: Option<String>,
}

/// The limits the reply must keep (the same the server checks).
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VacationLimitsView {
    /// Longest subject, in characters.
    pub max_subject_chars: u32,
    /// Longest message, in characters.
    pub max_message_chars: u32,
    /// Fewest days between two replies to one sender.
    pub min_days: u32,
    /// Most days between two replies to one sender.
    pub max_days: u32,
    /// The days when nothing was chosen.
    pub default_days: u32,
}

impl VacationLimitsView {
    fn current() -> Self {
        let n = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
        Self {
            max_subject_chars: n(MAX_SUBJECT_CHARS),
            max_message_chars: n(MAX_MESSAGE_CHARS),
            min_days: MIN_DAYS,
            max_days: MAX_DAYS,
            default_days: sieve::vacation::DEFAULT_DAYS,
        }
    }
}

/// An account's vacation reply.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[allow(clippy::struct_excessive_bools)] // a JSON view: independent facts
#[serde(rename_all = "camelCase")]
pub struct VacationView {
    /// The account.
    pub account_id: String,
    /// The host the filters are kept on.
    pub host: String,
    /// The filter service's port.
    pub port: u16,
    /// Whether the filters are kept on another host or port than the IMAP
    /// host on 4190.
    pub custom_server: bool,
    /// Whether it could be read (as the filters').
    pub status: FiltersStatus,
    /// `ready`: the version to send back when saving (the filters' version:
    /// one script); `null` otherwise.
    pub version: Option<String>,
    /// The mail server can send vacation replies (Sieve `vacation`).
    pub supported: bool,
    /// The mail server can check dates (Sieve `date` and `relational`).
    pub dates: bool,
    /// `ready` and WeMailIt's own script (or none): it can be edited.
    pub editable: bool,
    /// The reply as saved (on or off); `null` when none was ever saved.
    pub vacation: Option<VacationReplyView>,
    /// Show Sieve Code: the reply's part of the stored script, as text.
    pub code: Option<String>,
    /// The active script when it was made elsewhere: read-only.
    pub made_elsewhere: Option<MadeElsewhereView>,
    /// A vacation reply found in that script; `null` when none was found.
    pub found: Option<ForeignVacationView>,
    /// The account's main address: always answered for.
    pub main_address: String,
    /// The addresses that may be ticked, the main one first.
    pub addresses: Vec<String>,
    /// The limits.
    pub limits: VacationLimitsView,
}

impl VacationView {
    fn new(account: AccountId, host: Where, status: FiltersStatus, main: String) -> Self {
        Self {
            account_id: account.0.to_string(),
            host: host.host,
            port: host.port,
            custom_server: host.custom,
            status,
            version: None,
            supported: false,
            dates: false,
            editable: false,
            vacation: None,
            code: None,
            made_elsewhere: None,
            found: None,
            addresses: vec![main.clone()],
            main_address: main,
            limits: VacationLimitsView::current(),
        }
    }

    fn ready(account: AccountId, host: Where, main: String, set: VacationSet) -> Self {
        let mut view = Self::new(account, host, FiltersStatus::Ready, main);
        view.version = Some(set.version);
        view.supported = set.supported;
        view.dates = set.dates;
        match set.content {
            VacationContent::Editable(v) => {
                view.editable = true;
                view.vacation = v.map(Into::into);
                view.code = set.code;
            }
            VacationContent::MadeElsewhere { script, found } => {
                let (reason, format_version) = elsewhere_reason(script.reason);
                view.made_elsewhere = Some(MadeElsewhereView {
                    script_name: script.script,
                    reason,
                    format_version,
                    text: script.text,
                    forwards_mail: script.forwards_mail,
                });
                view.found = foreign_view(found);
            }
            // Anything a newer engine adds: not editable, nothing shown.
            _ => {}
        }
        view
    }

    fn of(account: AccountId, info: VacationInfo) -> Self {
        let host = Where {
            host: info.host,
            port: info.port,
            custom: info.custom_server,
        };
        let mut view = match info.state {
            VacationState::Ready(set) => Self::ready(account, host, info.main_address, *set),
            VacationState::SignInRefused => Self::new(
                account,
                host,
                FiltersStatus::SignInRefused,
                info.main_address,
            ),
            _ => Self::new(account, host, FiltersStatus::Unavailable, info.main_address),
        };
        if !info.addresses.is_empty() {
            view.addresses = info.addresses;
        }
        view
    }
}

fn foreign_view(found: Foreign) -> Option<ForeignVacationView> {
    match found {
        Foreign::Read(f) => Some(ForeignVacationView {
            readable: true,
            subject: f.subject,
            days: f.days,
            addresses: f.addresses,
            message: f.message,
            start_date: f.first_day,
            end_date: f.last_day,
        }),
        Foreign::Unreadable => Some(ForeignVacationView {
            readable: false,
            subject: None,
            days: None,
            addresses: Vec::new(),
            message: None,
            start_date: None,
            end_date: None,
        }),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------

/// The reply's fields as the page sends them.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VacationInputView {
    /// Send A Vacation Reply. Off keeps the text on the server, never sent.
    pub enabled: bool,
    /// The first day, `YYYY-MM-DD`, or `null` (with `endDate`: Only Between
    /// These Dates).
    pub start_date: Option<String>,
    /// The last day, `YYYY-MM-DD`, or `null`.
    pub end_date: Option<String>,
    /// At most 150 characters; required while on.
    pub subject: String,
    /// Plain text, at most 4,000 characters; required while on.
    pub message: String,
    /// From 1 to 30.
    pub days: i64,
    /// The addresses ticked: the account's own only (the main one is always
    /// included).
    pub addresses: Vec<String>,
}

/// The body of `PUT /mail/accounts/{accountId}/vacation`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VacationSaveRequest {
    /// `version` from the reply as loaded.
    pub version: String,
    /// The person's IANA time zone (`Europe/Berlin`): the days are whole
    /// days in it. Required with days.
    pub time_zone: Option<String>,
    /// The reply.
    pub vacation: VacationInputView,
}

/// What a save did. Only `saved` changed anything on the mail server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VacationSaveOutcomeView {
    /// Saved; `vacation` is how it is now.
    Saved,
    /// The script on the server changed since it was loaded. Nothing was
    /// saved: load it again.
    ChangedElsewhere,
    /// The active script was made elsewhere; WeMailIt never changes it.
    ReadOnly,
    /// The mail server's Sieve lacks `missingExtensions` (`vacation`; with
    /// days, `date` and `relational`).
    MissingExtensions,
    /// The mail server did not accept it (`overQuota`: over its limits).
    NotAccepted,
    /// Not enough room on the mail server.
    NoSpace,
    /// A script named `scriptName` that WeMailIt did not make is in the way.
    NameTaken,
    /// As the `unavailable` status.
    Unavailable,
    /// As the `sign_in_refused` status.
    SignInRefused,
}

/// The answer to a save.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VacationSaveResult {
    /// What happened.
    pub outcome: VacationSaveOutcomeView,
    /// `saved`: the reply now; otherwise `null`.
    pub vacation: Option<VacationView>,
    /// `saved`: the server accepted it with a warning (its text is not
    /// shown), or the script before could not be kept.
    pub warnings: bool,
    /// `missing_extensions`: the Sieve extensions missing.
    pub missing_extensions: Vec<String>,
    /// `not_accepted`: over the server's limits.
    pub over_quota: bool,
    /// `name_taken`: the script in the way.
    pub script_name: Option<String>,
}

impl VacationSaveResult {
    fn outcome(outcome: VacationSaveOutcomeView) -> Self {
        Self {
            outcome,
            vacation: None,
            warnings: false,
            missing_extensions: Vec::new(),
            over_quota: false,
            script_name: None,
        }
    }
}

/// The request path of a field.
fn issue_field(field: VacationField) -> &'static str {
    match field {
        VacationField::Subject => "vacation.subject",
        VacationField::Message => "vacation.message",
        VacationField::Days => "vacation.days",
        VacationField::FirstDay => "vacation.startDate",
        VacationField::LastDay => "vacation.endDate",
        VacationField::TimeZone => "timeZone",
        VacationField::Addresses => "vacation.addresses",
    }
}

/// The `422` for invalid fields: field paths, the problem's code and
/// WeMailIt's message (never a submitted value).
pub(crate) fn invalid_vacation(issues: &[VacationIssue]) -> AppError {
    let mut e = crate::settings::Errors::default();
    for i in issues {
        let code = serde_json::to_value(i.problem)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "invalid".to_owned());
        e.add(issue_field(i.field), &code, i.message());
    }
    AppError::validation(e.into_vec())
}

/// The audit event for a save that went from `before` to `after`: on, off,
/// or changed while on (`None`: still off, or nothing changed). The details
/// never hold the subject, the message or the addresses.
pub(crate) fn audit_event(
    account: AccountId,
    before: Option<&Vacation>,
    after: &Vacation,
) -> Option<(&'static str, serde_json::Value)> {
    let was_on = before.is_some_and(|v| v.enabled);
    let (start, end, zone) = match &after.dates {
        Some(d) => (
            Some(d.first.clone()),
            Some(d.last.clone()),
            Some(d.zone.clone()),
        ),
        None => (None, None, None),
    };
    let mut details = serde_json::json!({
        "account": account.0,
        "startDate": start,
        "endDate": end,
        "timeZone": zone,
        "days": after.days,
    });
    let action = match (was_on, after.enabled) {
        (false, true) => "mail.vacation_on",
        (true, false) => "mail.vacation_off",
        (true, true) => {
            let before = before?;
            let mut changed = Vec::new();
            if before.subject != after.subject {
                changed.push("subject");
            }
            if before.message != after.message {
                changed.push("message");
            }
            if before.days != after.days {
                changed.push("days");
            }
            if before.dates != after.dates {
                changed.push("dates");
            }
            if before.addresses != after.addresses {
                changed.push("addresses");
            }
            if changed.is_empty() {
                return None;
            }
            details["changed"] = serde_json::Value::from(changed);
            "mail.vacation_changed"
        }
        (false, false) => return None,
    };
    Some((action, details))
}

/// What the engine's `busy` means for a save.
const BUSY_SAVING: &str = "The vacation reply or the filters of this account are being saved, \
     or too many connections to mail servers are open right now. Wait a moment and try again.";

/// The `422` for a reply whose script would be too large.
const SCRIPT_TOO_LARGE: &str = "With this vacation reply the filter script would be larger than \
     WeMailIt writes. Shorten the message, or use fewer filter rules.";

/// Maps an engine error: the filters' mapping, with the vacation's fields.
fn vacation_error(err: &MailError, saving: bool) -> AppError {
    match err.code {
        MailCode::Busy if saving => mail_busy(BUSY_SAVING),
        MailCode::TooLarge if err.field == Some(sieve::SCRIPT_FIELD) => {
            let mut e = crate::settings::Errors::default();
            e.add("vacation", "script_too_large", SCRIPT_TOO_LARGE);
            AppError::validation(e.into_vec())
        }
        MailCode::InvalidInput if saving && err.field == Some("vacation.version") => {
            let mut e = crate::settings::Errors::default();
            e.add(
                "version",
                "invalid",
                "Load the vacation reply again, then save.",
            );
            AppError::validation(e.into_vec())
        }
        _ => filters_error(err, saving),
    }
}

/// Your vacation reply (out-of-office) of one mail account, read from its
/// mail server.
///
/// A server without a filter service (`unavailable`) and one that refuses
/// the sign-in for filters (`sign_in_refused`) are answered with `200` and
/// that `status`. A server without the Sieve `vacation` extension has
/// `supported: false`; one without `date` and `relational` has
/// `dates: false`. When the active script was made elsewhere (SOGo), it is
/// returned read-only in `madeElsewhere`, with what could be read of a
/// vacation reply in it in `found`.
#[utoipa::path(
    get,
    path = "/mail/accounts/{accountId}/vacation",
    tag = "mail",
    security(("session" = [])),
    params(("accountId" = String, Path, description = "Mail account id")),
    responses(
        (status = 200, description = "The vacation reply, or why it cannot be read", body = VacationView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours (or not one this sign-in opens)", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`: no password is saved for the account", body = ApiError),
        (status = 429, description = "`rate_limited` (60 vacation reply reads a minute, a window of their own: reads never use up the saves), or `mail_busy`", body = ApiError),
        (status = 502, description = "`filter_service_failed`: the filter service could not be reached securely or answered unexpectedly", body = ApiError),
        (status = 504, description = "`filter_service_failed`: the filter service did not answer in time", body = ApiError),
    )
)]
pub async fn get_vacation(
    mail: MailAccess,
    Path(account): Path<String>,
) -> ApiResult<Json<VacationView>> {
    mail.count_vacation_reads()?;
    let id = AccountId(parse_id(&account)?);
    let info = mail
        .mail()
        .vacation(id)
        .await
        .map_err(|e| vacation_error(&e, false))?;
    Ok(Json(VacationView::of(id, info)))
}

/// Saves your vacation reply of one mail account: on or off (off keeps the
/// text on the server, never sent), the days, the subject, the message.
///
/// Read, compare, write as the filters: when the script on the server is
/// not the `version` loaded, nothing is saved (`changed_elsewhere`); a
/// script made elsewhere is never changed (`read_only`); the filter rules in
/// WeMailIt's script are kept as they are. No script is ever deleted.
///
/// `timeZone: null` keeps the stored reply's time zone; a zone named here
/// replaces it. The days are checked only while the reply is on.
#[utoipa::path(
    put,
    path = "/mail/accounts/{accountId}/vacation",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Mail account id")),
    request_body = VacationSaveRequest,
    responses(
        (status = 200, description = "Saved, or why not (see `outcome`)", body = VacationSaveResult),
        (status = 400, description = "`invalid_body` (also for unknown fields, or `days` not a whole number)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours (or not one this sign-in opens)", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 64 KiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: a field is invalid (`vacation.subject`, `vacation.message`, `vacation.days`, `vacation.startDate`, `vacation.endDate`, `timeZone`, `vacation.addresses`; codes such as `empty_subject`, `too_long`, `control_character`, `bad_days`, `no_day`, `bad_date`, `last_before_first`, `unknown_zone`, `unknown_address`, `too_many_addresses`), the script would be too large (`vacation`, `script_too_large`), or an empty or overlong `version` (`version`, `invalid`); nothing was saved (and, except for days without a `timeZone` and none stored, nothing was connected to). Or `mail_authentication_failed`: no password is saved for the account", body = ApiError),
        (status = 429, description = "`rate_limited` (30 filter requests a minute, shared with the filters' reads and saves), or `mail_busy` (another save of this account's filters or vacation reply runs, or too many connections are open)", body = ApiError),
        (status = 502, description = "`filter_service_failed`: the filter service could not be reached securely, refused a request or answered unexpectedly", body = ApiError),
        (status = 504, description = "`filter_service_failed`: the filter service did not answer in time (load the reply again to see whether the save finished; it is recorded as `mail.vacation_unknown`)", body = ApiError),
    )
)]
pub async fn put_vacation(
    mail: MailAccess,
    Path(account): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_filters()?;
    let id = AccountId(parse_id(&account)?);
    // Another person's account (or one this sign-in does not open) is the
    // same `404` as a missing one, before the body is looked at.
    let config = mail
        .mail()
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .find(|a| a.id == id)
        .map(|a| a.config)
        .ok_or_else(not_found)?;
    let (parts, body) = req.into_parts();
    require_json(&parts.headers)?;
    let declared = super::send::content_length(&parts.headers);
    if declared.is_some_and(|n| n > u64::try_from(MAX_VACATION_BODY_BYTES).unwrap_or(u64::MAX)) {
        return Err(payload_too_large());
    }
    let bytes = match super::send::read_body(body, MAX_VACATION_BODY_BYTES, declared).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    // Only a JSON object: serde would also read a struct from an array.
    let _: serde_json::Map<String, serde_json::Value> = parse_json(&bytes)?;
    let request: VacationSaveRequest = parse_json(&bytes)?;
    drop(bytes);
    check_sizes(&request)?;
    let input = input_of(request.vacation);
    // Checked here too, so an invalid request is a `422` before the engine
    // is asked (the engine checks again before connecting; without a zone,
    // the stored one is used once the script is read).
    let main_address = config.email.clone();
    if let Err(issues) = sieve::precheck_vacation(
        &input,
        request.time_zone.as_deref(),
        &main_address,
        std::slice::from_ref(&main_address),
    ) {
        return Err(invalid_vacation(&issues));
    }
    let host = Where::of(&config);
    let save = VacationSave {
        version: request.version,
        time_zone: request.time_zone,
        vacation: input,
    };
    // The save and its audit event run in a task of their own: a client
    // that goes away, or the request's time limit, cannot leave a reply
    // saved but not recorded.
    let task_mail = mail.clone();
    let outcome = tokio::spawn(async move { save_and_record(&task_mail, id, save).await })
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("vacation save task failed: {e}")))??;
    let result = match outcome {
        VacationSaveOutcome::Saved {
            vacation, warnings, ..
        } => VacationSaveResult {
            vacation: Some(VacationView::ready(id, host, main_address, *vacation)),
            warnings,
            ..VacationSaveResult::outcome(VacationSaveOutcomeView::Saved)
        },
        other => not_saved(other)?,
    };
    Ok(Json(result).into_response())
}

/// The details of `mail.vacation_unknown`: what was asked (on or off, the
/// days and their zone as sent, `days`), never the text or the addresses.
fn unknown_event(account: AccountId, save: &VacationSave) -> serde_json::Value {
    let v = &save.vacation;
    serde_json::json!({
        "account": account.0,
        "outcome": "unknown",
        "enabled": v.enabled,
        "startDate": v.first_day,
        "endDate": v.last_day,
        "timeZone": save.time_zone,
        "days": v.days,
    })
}

/// Saves `save` and records what it did ([`audit_event`]). Saved: a failure
/// to record it is logged, not answered as a failed save. Timed out in the
/// engine (the script may have reached the mail server after all):
/// `mail.vacation_unknown`.
async fn save_and_record(
    mail: &MailAccess,
    id: AccountId,
    save: VacationSave,
) -> ApiResult<VacationSaveOutcome> {
    let unknown = unknown_event(id, &save);
    match mail.mail().save_vacation(id, save).await {
        Ok(outcome) => {
            if let VacationSaveOutcome::Saved {
                saved, replaced, ..
            } = &outcome
            {
                if let Some((action, details)) = audit_event(id, replaced.as_deref(), saved) {
                    if let Err(err) = mail.audit_vacation(action, details).await {
                        tracing::error!(error = ?err, "recording a vacation reply save failed");
                    }
                }
            }
            Ok(outcome)
        }
        Err(e) => {
            if e.code == MailCode::Timeout {
                if let Err(err) = mail.audit_vacation("mail.vacation_unknown", unknown).await {
                    tracing::error!(error = ?err, "recording a timed-out vacation reply save failed");
                }
            }
            Err(vacation_error(&e, true))
        }
    }
}

/// The engine's form of the request's fields.
fn input_of(v: VacationInputView) -> VacationInput {
    VacationInput {
        enabled: v.enabled,
        first_day: v.start_date,
        last_day: v.end_date,
        subject: v.subject,
        message: v.message,
        days: v.days,
        addresses: v.addresses,
    }
}

/// The sizes checked before the fields: the version, the zone's length and
/// the number of addresses.
fn check_sizes(request: &VacationSaveRequest) -> ApiResult<()> {
    let mut e = crate::settings::Errors::default();
    if request.version.is_empty() || request.version.chars().count() > MAX_VERSION_CHARS {
        e.add(
            "version",
            "invalid",
            "Load the vacation reply again, then save.",
        );
    } else if request
        .time_zone
        .as_ref()
        .is_some_and(|z| z.chars().count() > MAX_ZONE_CHARS)
    {
        let issue = VacationIssue {
            field: VacationField::TimeZone,
            problem: sieve::VacationProblem::UnknownZone,
        };
        e.add("timeZone", "unknown_zone", issue.message());
    } else if request.vacation.addresses.len() > sieve::vacation::MAX_ADDRESSES {
        e.add(
            "vacation.addresses",
            "too_many_addresses",
            format!(
                "Answer for at most {} addresses.",
                sieve::vacation::MAX_ADDRESSES
            ),
        );
    } else {
        return Ok(());
    }
    Err(AppError::validation(e.into_vec()))
}

/// The answer to a save that changed nothing.
fn not_saved(outcome: VacationSaveOutcome) -> ApiResult<VacationSaveResult> {
    Ok(match outcome {
        VacationSaveOutcome::Invalid(issues) => return Err(invalid_vacation(&issues)),
        VacationSaveOutcome::ChangedElsewhere => {
            VacationSaveResult::outcome(VacationSaveOutcomeView::ChangedElsewhere)
        }
        VacationSaveOutcome::ReadOnly => {
            VacationSaveResult::outcome(VacationSaveOutcomeView::ReadOnly)
        }
        VacationSaveOutcome::MissingExtensions(missing) => VacationSaveResult {
            missing_extensions: missing,
            ..VacationSaveResult::outcome(VacationSaveOutcomeView::MissingExtensions)
        },
        VacationSaveOutcome::NotAccepted { quota } => VacationSaveResult {
            over_quota: quota,
            ..VacationSaveResult::outcome(VacationSaveOutcomeView::NotAccepted)
        },
        VacationSaveOutcome::NoSpace => {
            VacationSaveResult::outcome(VacationSaveOutcomeView::NoSpace)
        }
        VacationSaveOutcome::NameTaken(name) => VacationSaveResult {
            script_name: Some(name),
            ..VacationSaveResult::outcome(VacationSaveOutcomeView::NameTaken)
        },
        VacationSaveOutcome::SignInRefused => {
            VacationSaveResult::outcome(VacationSaveOutcomeView::SignInRefused)
        }
        // `Unavailable`, and anything a newer engine adds: nothing saved.
        _ => VacationSaveResult::outcome(VacationSaveOutcomeView::Unavailable),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(enabled: bool) -> Vacation {
        Vacation {
            enabled,
            dates: None,
            subject: "secret subject".into(),
            message: "secret message".into(),
            days: 7,
            addresses: vec!["secret@example.org".into()],
        }
    }

    #[test]
    fn audit_events_never_hold_the_text() {
        let a = AccountId(3);
        let (action, details) = audit_event(a, None, &reply(true)).unwrap();
        assert_eq!(action, "mail.vacation_on");
        assert_eq!(details["account"], 3);
        assert!(!details.to_string().contains("secret"));
        assert_eq!(
            audit_event(a, Some(&reply(true)), &reply(false)).unwrap().0,
            "mail.vacation_off"
        );
        assert_eq!(audit_event(a, Some(&reply(false)), &reply(false)), None);
        assert_eq!(audit_event(a, None, &reply(false)), None);
        assert_eq!(audit_event(a, Some(&reply(true)), &reply(true)), None);
        let mut changed = reply(true);
        changed.message = "secret other".into();
        changed.days = 3;
        let (action, details) = audit_event(a, Some(&reply(true)), &changed).unwrap();
        assert_eq!(action, "mail.vacation_changed");
        assert_eq!(details["changed"], serde_json::json!(["message", "days"]));
        assert!(!details.to_string().contains("secret"));

        let unknown = unknown_event(
            a,
            &VacationSave {
                version: "v".into(),
                time_zone: None,
                vacation: VacationInput {
                    enabled: true,
                    first_day: None,
                    last_day: None,
                    subject: "secret subject".into(),
                    message: "secret message".into(),
                    days: 7,
                    addresses: vec!["secret@example.org".into()],
                },
            },
        );
        assert_eq!(unknown["outcome"], "unknown");
        assert_eq!(unknown["enabled"], true);
        assert!(!unknown.to_string().contains("secret"));
    }

    /// The `422` field problems of an `AppError`, as `(field, code, message)`.
    fn fields_of(e: AppError) -> Vec<(String, String, String)> {
        match e {
            AppError::Api { body, .. } => body
                .fields
                .unwrap_or_default()
                .into_iter()
                .map(|f| (f.field, f.code, f.message))
                .collect(),
            other @ AppError::Internal(_) => panic!("not a validation error: {other:?}"),
        }
    }

    /// What the `PUT` answers before anything is saved, with a reply stored
    /// in `stored_zone` (other days): the checks before connecting, then the
    /// engine's once the script is read.
    fn verdict(
        request: VacationSaveRequest,
        main: &str,
        stored_zone: Option<&str>,
    ) -> Vec<(String, String, String)> {
        if let Err(e) = check_sizes(&request) {
            return fields_of(e);
        }
        let zone = request.time_zone.clone();
        let input = input_of(request.vacation);
        let known = [main.to_owned()];
        if let Err(issues) = sieve::precheck_vacation(&input, zone.as_deref(), main, &known) {
            return fields_of(invalid_vacation(&issues));
        }
        let stored = stored_zone.map(|zone| sieve::VacationDates {
            first: "2026-07-01".into(),
            last: "2026-07-14".into(),
            zone: zone.into(),
            first_offset: "+0200".into(),
            last_offset: "+0200".into(),
        });
        match sieve::prepare_vacation_keeping(
            &input,
            zone.as_deref(),
            main,
            &known,
            stored.as_ref(),
        ) {
            Ok(_) => Vec::new(),
            Err(issues) => fields_of(invalid_vacation(&issues)),
        }
    }

    /// `{"repeat": text, "times": n}` as text repeated, else the value.
    fn expand(v: &serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Object(o) if o.contains_key("repeat") => {
                let text = o["repeat"].as_str().unwrap();
                let times = usize::try_from(o["times"].as_u64().unwrap()).unwrap();
                serde_json::Value::from(text.repeat(times))
            }
            serde_json::Value::Object(o) => {
                serde_json::Value::Object(o.iter().map(|(k, v)| (k.clone(), expand(v))).collect())
            }
            serde_json::Value::Array(a) => serde_json::Value::Array(a.iter().map(expand).collect()),
            other => other.clone(),
        }
    }

    /// `api/vacation-validation-vectors.json` holds the server's answers:
    /// the web fake is tested against the same file.
    #[test]
    fn the_validation_vectors_are_the_servers_answers() {
        let vectors: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../api/vacation-validation-vectors.json"
        ))
        .unwrap();
        let main = vectors["main"].as_str().unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() > 10);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let request = serde_json::json!({
                "version": case.get("version").cloned().unwrap_or_else(|| "v1".into()),
                "timeZone": expand(&case["timeZone"]),
                "vacation": expand(&case["vacation"]),
            });
            let request: VacationSaveRequest = serde_json::from_value(request).unwrap();
            let expected: Vec<(String, String, String)> = case["fields"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| {
                    let s = |k: &str| f[k].as_str().unwrap().to_owned();
                    (s("field"), s("code"), s("message"))
                })
                .collect();
            let stored = case.get("storedZone").and_then(serde_json::Value::as_str);
            assert_eq!(verdict(request, main, stored), expected, "{name}");
        }
    }
}
