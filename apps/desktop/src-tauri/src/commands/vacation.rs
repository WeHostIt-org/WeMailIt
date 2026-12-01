//! Vacation Reply (Settings → Vacation Reply): `mail_vacation` and
//! `mail_save_vacation`, an account's out-of-office reply kept in WeMailIt's
//! filter script on its mail server ([`wemailit_core::vacation`]). The
//! server's `GET` and `PUT /mail/accounts/{accountId}/vacation`
//! (`crates/wemailit-server/src/api/vacation.rs`), with the same wire shapes,
//! validation and error mapping.
//!
//! Before the account is looked at, every save counts towards the `filters`
//! window (30 a minute, shared with the filters, the server's
//! `mail_filters`) and every read towards `vacation_reads` (60 a minute, its
//! own, the server's `mail_vacation_read`), so the mail window's reads never
//! use up the saves. The desktop app keeps no audit log (the server records
//! `mail.vacation_on`, `mail.vacation_off`, `mail.vacation_changed` and
//! `mail.vacation_unknown`).
//!
//! A save with `timeZone: null` keeps the stored reply's zone; the days are
//! checked only while the reply is on (the engine's
//! [`prepare_keeping`](wemailit_core::sieve::vacation::prepare_keeping)).
//!
//! # Validation
//!
//! A `version` of 1 to [`MAX_VERSION_CHARS`] characters, arguments of at
//! most [`MAX_VACATION_ARGS_BYTES`], and every field as the engine checks it
//! (subject, message, days, dates, time zone): `422 validation_failed` with
//! one field error per problem (`vacation.subject`, code like `too_long`),
//! before anything is connected to. The addresses are checked by the engine
//! against the account's own (also before connecting). Nothing typed is
//! echoed.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::filters::MAX_VERSION_CHARS;
use wemailit_core::sieve::vacation::{
    check_fields, Foreign, DEFAULT_DAYS, MAX_ADDRESSES, MAX_DAYS, MAX_MESSAGE_CHARS,
    MAX_SUBJECT_CHARS, MIN_DAYS,
};
use wemailit_core::sieve::{self, Vacation, VacationField, VacationInput, VacationIssue};
use wemailit_core::vacation::{
    VacationContent, VacationInfo, VacationSave, VacationSaveOutcome, VacationSet, VacationState,
};
use wemailit_core::{AccountId, ErrorCode as MailCode, MailError};

use super::error::{CommandError, FieldError};
use super::filters::{elsewhere_reason, filters_error, FiltersStatus, MadeElsewhereView};
use super::mail::{id, MailHost};
use super::wire::AccountArgs;

/// Largest arguments of `mail_save_vacation`, in bytes of JSON: the
/// server's body limit (64 KiB).
pub const MAX_VACATION_ARGS_BYTES: usize = 64 * 1024;

/// The longest time zone name accepted (the server's).
const MAX_ZONE_CHARS: usize = 64;

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// `VacationReplyView`: a vacation reply as WeMailIt keeps it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VacationReplyView {
    /// Replies are sent (between the days, when set).
    pub enabled: bool,
    /// The first day, `YYYY-MM-DD`; `null`: from saving.
    pub start_date: Option<String>,
    /// The last day, `YYYY-MM-DD`; `null`: until it is turned off.
    pub end_date: Option<String>,
    /// The IANA time zone of the days (kept by a save without `timeZone`).
    pub time_zone: Option<String>,
    /// Whether the time zone database knows `timeZone` (`true` without
    /// days).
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

/// `ForeignVacationView`: a vacation reply in a script made elsewhere.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForeignVacationView {
    /// Its arguments could be read.
    pub readable: bool,
    /// `:subject`.
    pub subject: Option<String>,
    /// `:days`.
    pub days: Option<u64>,
    /// `:addresses`.
    pub addresses: Vec<String>,
    /// The message.
    pub message: Option<String>,
    /// The first day of a date test.
    pub start_date: Option<String>,
    /// The last day of a date test.
    pub end_date: Option<String>,
}

/// `VacationLimitsView`.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VacationLimitsView {
    /// Longest subject, in characters.
    pub max_subject_chars: u32,
    /// Longest message, in characters.
    pub max_message_chars: u32,
    /// Fewest days.
    pub min_days: u32,
    /// Most days.
    pub max_days: u32,
    /// The default.
    pub default_days: u32,
}

impl VacationLimitsView {
    /// The engine's limits.
    pub fn current() -> Self {
        let n = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
        Self {
            max_subject_chars: n(MAX_SUBJECT_CHARS),
            max_message_chars: n(MAX_MESSAGE_CHARS),
            min_days: MIN_DAYS,
            max_days: MAX_DAYS,
            default_days: DEFAULT_DAYS,
        }
    }
}

/// `VacationView`: an account's vacation reply.
#[derive(Debug, Clone, Serialize)]
#[allow(clippy::struct_excessive_bools)] // a JSON view: independent facts
#[serde(rename_all = "camelCase")]
pub struct VacationView {
    /// The account.
    pub account_id: String,
    /// The host the filters are kept on.
    pub host: String,
    /// The filter service's port.
    pub port: u16,
    /// Whether the account names its own filter server.
    pub custom_server: bool,
    /// Whether it could be read.
    pub status: FiltersStatus,
    /// `ready`: the version to send back when saving.
    pub version: Option<String>,
    /// The server can send vacation replies.
    pub supported: bool,
    /// The server can check dates.
    pub dates: bool,
    /// It can be edited.
    pub editable: bool,
    /// The reply as saved; `null` when none was ever saved.
    pub vacation: Option<VacationReplyView>,
    /// Show Sieve Code.
    pub code: Option<String>,
    /// The active script when it was made elsewhere.
    pub made_elsewhere: Option<MadeElsewhereView>,
    /// A vacation reply found in that script.
    pub found: Option<ForeignVacationView>,
    /// The account's main address.
    pub main_address: String,
    /// The addresses that may be ticked.
    pub addresses: Vec<String>,
    /// The limits.
    pub limits: VacationLimitsView,
}

impl VacationView {
    fn new(account: AccountId, status: FiltersStatus, main: String) -> Self {
        Self {
            account_id: account.0.to_string(),
            host: String::new(),
            port: wemailit_core::managesieve::DEFAULT_PORT,
            custom_server: false,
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

    fn ready(account: AccountId, main: String, set: VacationSet) -> Self {
        let mut view = Self::new(account, FiltersStatus::Ready, main);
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
        let mut view = match info.state {
            VacationState::Ready(set) => Self::ready(account, info.main_address, *set),
            VacationState::SignInRefused => {
                Self::new(account, FiltersStatus::SignInRefused, info.main_address)
            }
            _ => Self::new(account, FiltersStatus::Unavailable, info.main_address),
        };
        view.host = info.host;
        view.port = info.port;
        view.custom_server = info.custom_server;
        if !info.addresses.is_empty() {
            view.addresses = info.addresses;
        }
        view
    }

    /// Where `config`'s filters are kept, and its address, on this view.
    fn kept_at(mut self, config: &wemailit_core::AccountConfig) -> Self {
        let (server, custom) = config.filter_server();
        self.host = server.host;
        self.port = server.port;
        self.custom_server = custom;
        self.main_address.clone_from(&config.email);
        self.addresses = vec![config.email.clone()];
        self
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

/// `VacationInputView`: the reply's fields as the page sends them.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VacationInputView {
    /// Send A Vacation Reply.
    pub enabled: bool,
    /// The first day, or `null`.
    pub start_date: Option<String>,
    /// The last day, or `null`.
    pub end_date: Option<String>,
    /// At most 150 characters.
    pub subject: String,
    /// At most 4,000 characters.
    pub message: String,
    /// From 1 to 30.
    pub days: i64,
    /// The addresses ticked.
    pub addresses: Vec<String>,
}

/// `VacationSaveRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VacationSaveRequest {
    /// `version` from the reply as loaded.
    pub version: String,
    /// The person's IANA time zone.
    pub time_zone: Option<String>,
    /// The reply.
    pub vacation: VacationInputView,
}

/// `{ accountId, request }` (the server's path and body).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveVacationArgs {
    /// Account id.
    pub account_id: i64,
    /// The reply.
    pub request: VacationSaveRequest,
}

/// `VacationSaveOutcomeView`: what a save did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VacationSaveOutcomeView {
    /// Saved.
    Saved,
    /// The script on the server changed since it was loaded.
    ChangedElsewhere,
    /// The active script was made elsewhere.
    ReadOnly,
    /// The server's Sieve lacks `missingExtensions`.
    MissingExtensions,
    /// The mail server did not accept it.
    NotAccepted,
    /// Not enough room.
    NoSpace,
    /// A script named `scriptName` is in the way.
    NameTaken,
    /// As the `unavailable` status.
    Unavailable,
    /// As the `sign_in_refused` status.
    SignInRefused,
}

/// `VacationSaveResult`: the answer to a save.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VacationSaveResult {
    /// What happened.
    pub outcome: VacationSaveOutcomeView,
    /// `saved`: the reply now.
    pub vacation: Option<VacationView>,
    /// `saved`: accepted with a warning.
    pub warnings: bool,
    /// `missing_extensions`: the Sieve extensions missing.
    pub missing_extensions: Vec<String>,
    /// `not_accepted`: over the server's limits.
    pub over_quota: bool,
    /// `name_taken`: the script in the way.
    pub script_name: Option<String>,
}

impl VacationSaveResult {
    /// A result with only `outcome` set.
    pub fn outcome(outcome: VacationSaveOutcomeView) -> Self {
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

fn field_error(field: impl Into<String>, code: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        field: field.into(),
        code: code.to_owned(),
        message: message.into(),
    }
}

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

/// The `422` for invalid fields (the server's `invalid_vacation`).
pub(super) fn invalid_vacation(issues: &[VacationIssue]) -> CommandError {
    CommandError::validation(
        issues
            .iter()
            .map(|i| {
                let code = serde_json::to_value(i.problem)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "invalid".to_owned());
                field_error(issue_field(i.field), &code, i.message())
            })
            .collect(),
    )
}

/// Checks a save request before anything is connected to (the server's
/// checks before the engine). Returns the engine's request.
///
/// # Errors
///
/// `422 validation_failed` with the problems.
pub fn check_request(request: VacationSaveRequest) -> Result<VacationSave, CommandError> {
    if request.version.is_empty() || request.version.chars().count() > MAX_VERSION_CHARS {
        return Err(CommandError::validation(vec![field_error(
            "version",
            "invalid",
            "Load the vacation reply again, then save.",
        )]));
    }
    if request
        .time_zone
        .as_ref()
        .is_some_and(|z| z.chars().count() > MAX_ZONE_CHARS)
    {
        let issue = wemailit_core::sieve::VacationIssue {
            field: wemailit_core::sieve::VacationField::TimeZone,
            problem: wemailit_core::sieve::VacationProblem::UnknownZone,
        };
        return Err(CommandError::validation(vec![field_error(
            "timeZone",
            "unknown_zone",
            issue.message(),
        )]));
    }
    if request.vacation.addresses.len() > MAX_ADDRESSES {
        return Err(CommandError::validation(vec![field_error(
            "vacation.addresses",
            "too_many_addresses",
            format!("Answer for at most {MAX_ADDRESSES} addresses."),
        )]));
    }
    let v = request.vacation;
    let input = VacationInput {
        enabled: v.enabled,
        first_day: v.start_date,
        last_day: v.end_date,
        subject: v.subject,
        message: v.message,
        days: v.days,
        addresses: v.addresses,
    };
    if let Err(issues) = check_fields(&input, request.time_zone.as_deref()) {
        return Err(invalid_vacation(&issues));
    }
    Ok(VacationSave {
        version: request.version,
        time_zone: request.time_zone,
        vacation: input,
    })
}

/// What the engine's `busy` means for a save.
const BUSY_SAVING: &str = "The vacation reply or the filters of this account are being saved, \
     or too many connections to mail servers are open right now. Wait a moment and try again.";

/// Maps an engine error (the server's `vacation_error`).
pub(super) fn vacation_error(err: &MailError, saving: bool) -> CommandError {
    match err.code {
        MailCode::Busy if saving => CommandError::mail_busy(BUSY_SAVING),
        MailCode::TooLarge if err.field == Some(sieve::SCRIPT_FIELD) => {
            CommandError::validation(vec![field_error(
                "vacation",
                "script_too_large",
                "With this vacation reply the filter script would be larger than WeMailIt writes. \
                 Shorten the message, or use fewer filter rules.",
            )])
        }
        MailCode::InvalidInput if saving && err.field == Some("vacation.version") => {
            CommandError::validation(vec![field_error(
                "version",
                "invalid",
                "Load the vacation reply again, then save.",
            )])
        }
        _ => filters_error(err, saving),
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// `mail_vacation`: the account's vacation reply, read from its mail server.
pub(super) async fn vacation(
    host: &MailHost,
    args: AccountArgs,
) -> Result<VacationView, CommandError> {
    host.hit_vacation_reads()?;
    let account = AccountId(id(args.account_id)?);
    let info = host
        .mail()?
        .vacation(account)
        .await
        .map_err(|e| vacation_error(&e, false))?;
    Ok(VacationView::of(account, info))
}

/// `mail_save_vacation`: saves the account's vacation reply. `args` is the
/// raw JSON: like the server, only an object is read as the request.
pub(super) async fn save_vacation(
    host: &MailHost,
    args: Value,
) -> Result<VacationSaveResult, CommandError> {
    host.hit_filters()?;
    if !args.get("request").is_some_and(Value::is_object) {
        return Err(CommandError::invalid_body());
    }
    let args: SaveVacationArgs = super::mail::parse(args)?;
    let account = AccountId(id(args.account_id)?);
    let save = check_request(args.request)?;
    let mail = host.mail()?;
    let outcome = mail
        .save_vacation(account, save)
        .await
        .map_err(|e| vacation_error(&e, true))?;
    Ok(match outcome {
        VacationSaveOutcome::Saved {
            vacation, warnings, ..
        } => {
            // Where the filters are kept, as read. The reply is saved: a
            // failed lookup leaves the host empty, never an error.
            let config = mail
                .accounts()
                .await
                .ok()
                .and_then(|accounts| accounts.into_iter().find(|a| a.id == account))
                .map(|a| a.config);
            let mut view = VacationView::ready(account, String::new(), *vacation);
            if let Some(config) = &config {
                view = view.kept_at(config);
            }
            VacationSaveResult {
                vacation: Some(view),
                warnings,
                ..VacationSaveResult::outcome(VacationSaveOutcomeView::Saved)
            }
        }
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
    use std::time::Duration;

    use serde_json::json;

    use super::super::limits::{Policy, WindowLimit};
    use super::super::mail::dispatch;
    use super::*;

    fn reply() -> Value {
        json!({
            "enabled": true, "startDate": "2026-12-21", "endDate": "2027-01-03",
            "subject": "Away", "message": "I am away.", "days": 7, "addresses": []
        })
    }

    fn request(v: &Value) -> VacationSaveRequest {
        serde_json::from_value(
            json!({ "version": "none", "timeZone": "Europe/Berlin", "vacation": v }),
        )
        .unwrap()
    }

    fn fields(e: &CommandError) -> Vec<(String, String)> {
        e.fields
            .iter()
            .flatten()
            .map(|f| (f.field.clone(), f.code.clone()))
            .collect()
    }

    #[test]
    fn a_valid_request_passes() {
        let save = check_request(request(&reply())).unwrap();
        assert_eq!(save.version, "none");
        assert_eq!(save.time_zone.as_deref(), Some("Europe/Berlin"));
        assert_eq!(save.vacation.first_day.as_deref(), Some("2026-12-21"));
    }

    #[test]
    fn bad_fields_name_the_field_and_never_the_value() {
        let mut v = reply();
        v["subject"] = json!(format!("secret\r\n{}", "x".repeat(10)));
        v["message"] = json!("secret ".repeat(700));
        v["days"] = json!(0);
        v["endDate"] = json!("2026-12-01");
        let e = check_request(request(&v)).unwrap_err();
        assert_eq!(e.status, 422);
        assert_eq!(
            fields(&e),
            [
                (
                    "vacation.subject".to_owned(),
                    "control_character".to_owned()
                ),
                ("vacation.message".to_owned(), "too_long".to_owned()),
                ("vacation.days".to_owned(), "bad_days".to_owned()),
                (
                    "vacation.endDate".to_owned(),
                    "last_before_first".to_owned()
                ),
            ]
        );
        assert!(!serde_json::to_string(&e).unwrap().contains("secret"));
        let e = check_request(
            serde_json::from_value(
                json!({ "version": "none", "timeZone": "Nowhere/Land", "vacation": reply() }),
            )
            .unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            fields(&e),
            [("timeZone".to_owned(), "unknown_zone".to_owned())]
        );
        let e = check_request(
            serde_json::from_value(json!({ "version": "", "timeZone": null, "vacation": reply() }))
                .unwrap(),
        )
        .unwrap_err();
        assert_eq!(fields(&e), [("version".to_owned(), "invalid".to_owned())]);
        // Off keeps an empty text.
        let mut off = reply();
        off["enabled"] = json!(false);
        off["subject"] = json!("");
        off["message"] = json!("");
        assert!(check_request(request(&off)).is_ok());
    }

    #[test]
    fn errors_keep_the_filter_services_codes() {
        let with = |code, field| MailError {
            retry_after: None,
            picture: None,
            code,
            message: "The filter service could not be reached.".into(),
            field,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        };
        let e = vacation_error(&with(MailCode::ConnectionFailed, None), false);
        assert_eq!((e.status, e.code.as_str()), (502, "filter_service_failed"));
        let e = vacation_error(
            &with(MailCode::InvalidInput, Some("vacation.version")),
            true,
        );
        assert_eq!(fields(&e), [("version".to_owned(), "invalid".to_owned())]);
        let e = vacation_error(&with(MailCode::TooLarge, Some(sieve::SCRIPT_FIELD)), true);
        assert_eq!(
            fields(&e),
            [("vacation".to_owned(), "script_too_large".to_owned())]
        );
        let e = vacation_error(&with(MailCode::Busy, None), true);
        assert!(e.message.contains("vacation reply"), "{}", e.message);
    }

    #[tokio::test]
    async fn reads_have_their_own_window_and_saves_share_the_filters() {
        let policy = Policy {
            filters: WindowLimit {
                max: 2,
                window: Duration::from_secs(60),
            },
            vacation_reads: WindowLimit {
                max: 1,
                window: Duration::from_secs(60),
            },
            ..Policy::desktop()
        };
        let mail = MailHost::with_policy(None, policy);
        let e = dispatch(&mail, "mail_vacation", json!({ "accountId": 1 }))
            .await
            .unwrap_err();
        assert_eq!(e.code.as_str(), "internal");
        let e = dispatch(&mail, "mail_vacation", json!({ "accountId": 1 }))
            .await
            .unwrap_err();
        assert_eq!((e.code.as_str(), e.status), ("rate_limited", 429));
        // The reads used up their own window, not the saves'.
        let e = dispatch(
            &mail,
            "mail_save_vacation",
            json!({ "accountId": 1, "request": { "version": "", "timeZone": null, "vacation": reply() } }),
        )
        .await
        .unwrap_err();
        assert_eq!(fields(&e), [("version".to_owned(), "invalid".to_owned())]);
        let e = dispatch(&mail, "mail_filters", json!({ "accountId": 1 }))
            .await
            .unwrap_err();
        assert_eq!(e.code.as_str(), "internal");
        for name in ["mail_save_vacation", "mail_filters"] {
            let e = dispatch(&mail, name, json!({ "accountId": 1 }))
                .await
                .unwrap_err();
            assert_eq!((e.code.as_str(), e.status), ("rate_limited", 429), "{name}");
        }
    }

    #[tokio::test]
    async fn save_arguments_are_checked_before_the_engine() {
        let mail = MailHost::new(None);
        for bad in [
            json!({ "accountId": 1 }),
            json!({ "accountId": 1, "request": [] }),
            json!({ "accountId": 1, "request": { "version": "none", "timeZone": null } }),
            json!({ "accountId": "1", "request": { "version": "none", "timeZone": null, "vacation": reply() } }),
            json!({ "accountId": 1, "request": { "version": "none", "timeZone": null, "vacation": reply(), "x": 1 } }),
        ] {
            let e = dispatch(&mail, "mail_save_vacation", bad.clone())
                .await
                .unwrap_err();
            assert_eq!(e.code.as_str(), "invalid_body", "{bad}");
        }
        let mut fraction = reply();
        fraction["days"] = json!(1.5);
        let e = dispatch(
            &mail,
            "mail_save_vacation",
            json!({ "accountId": 1, "request": { "version": "none", "timeZone": null, "vacation": fraction } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code.as_str(), "invalid_body");
        let e = dispatch(
            &mail,
            "mail_save_vacation",
            json!({ "accountId": 0, "request": { "version": "none", "timeZone": "Europe/Berlin", "vacation": reply() } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code.as_str(), "not_found");
        // Valid: only now is the (missing) engine needed.
        let e = dispatch(
            &mail,
            "mail_save_vacation",
            json!({ "accountId": 1, "request": { "version": "none", "timeZone": "Europe/Berlin", "vacation": reply() } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code.as_str(), "internal");
        let mut big = reply();
        big["message"] = json!("x".repeat(MAX_VACATION_ARGS_BYTES + 1));
        let e = dispatch(
            &mail,
            "mail_save_vacation",
            json!({ "accountId": 1, "request": { "version": "none", "timeZone": null, "vacation": big } }),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code.as_str(), "payload_too_large");
    }
}
