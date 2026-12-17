//! Calendars subscribed by address and calendar files imported
//! (calendar-next.html, view 5): `mail_calendar_subscribe`,
//! `mail_calendar_subscription_refresh`, `_update`, `_remove`, `_restore`,
//! `mail_calendar_subscriptions_removed`, `mail_calendar_import_read`,
//! `_preview`, `_events` and `_forget`, the server's
//! `POST /mail/accounts/{accountId}/calendars/subscriptions`,
//! `POST /mail/calendars/{calendarId}/subscription/refresh`,
//! `PUT` and `DELETE /mail/calendars/{calendarId}/subscription`,
//! `POST /mail/calendars/{calendarId}/subscription/restore`,
//! `GET /mail/calendars/subscriptions/removed`,
//! `POST /mail/calendars/{calendarId}/import`,
//! `POST /mail/calendars/imports/{token}/preview`, `.../events` and
//! `DELETE /mail/calendars/imports/{token}`
//! (`crates/wemailit-server/src/api/calendar_subscribe.rs`), with the same
//! wire shapes, order of checks and error mapping.
//!
//! In the desktop app this computer reads a subscribed calendar (never the
//! mail server, never the webview): the engine's `calendar_feed`, `https`
//! on port 443 to public addresses only (also after every redirect and once
//! the name is looked up), at most 5 MB, 20 seconds and 3 redirects. The
//! address is never logged and never sent back (its host only); it is kept
//! sealed with the account's calendar feed key, which Windows Credential
//! Manager keeps beside the mail password.
//!
//! A calendar file comes as text (`text`, at most 5 MB): the webview reads
//! the file the person chose or dropped; this app opens no path.
//! `mail_calendar_subscription_remove` and `mail_calendar_import_forget`
//! answer `null` (the server's `204`).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::calendar::subscribe::{
    FeedProblem, ImportAdded, ImportEvent, ImportPreview, ImportResult, Refresh,
    RemovedSubscription, SubscribeOutcome, SubscriptionInfo, MAX_ADDRESS_BYTES, MAX_IMPORT_BATCH,
    MAX_NAME_CHARS,
};
use wemailit_core::{AccountId, DavCollectionId};

use super::calendar::CalendarView;
use super::calendar_write::write_error;
use super::error::{mail_error, CommandError};
use super::mail::{id, parse, to_json, MailHost};
use super::wire::NoArgs;

/// The subscription, import and export command names, in [`dispatch`]
/// order.
pub const CALENDAR_SUBSCRIBE_COMMANDS: &[&str] = &[
    "mail_calendar_subscribe",
    "mail_calendar_subscription_refresh",
    "mail_calendar_subscription_update",
    "mail_calendar_subscription_remove",
    "mail_calendar_subscription_restore",
    "mail_calendar_subscriptions_removed",
    "mail_calendar_import_read",
    "mail_calendar_import_preview",
    "mail_calendar_import_events",
    "mail_calendar_import_forget",
    "mail_calendar_export",
];

/// Largest calendar file read for an import (the server's
/// `MAX_IMPORT_FILE_BYTES`).
pub const MAX_IMPORT_FILE_BYTES: usize = wemailit_core::calendar::file::MAX_FILE_BYTES;
/// Largest arguments of `mail_calendar_import_read`: the file and a little
/// more for the rest.
pub const MAX_IMPORT_ARGS_BYTES: usize = MAX_IMPORT_FILE_BYTES + 8 * 1024;
/// Longest file name kept from the arguments.
const MAX_FILE_NAME_CHARS: usize = 1024;

// ---------------------------------------------------------------------------
// Views (the server's)
// ---------------------------------------------------------------------------

/// The server's `SubscriptionView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionView {
    /// The host of its address.
    pub host: String,
    /// `six_hours`, `daily` or `weekly`.
    pub refresh: String,
    /// When its events were last read cleanly.
    pub fetched_at: Option<i64>,
    /// Since when reading it fails.
    pub failing_since: Option<i64>,
    /// Why the last refresh failed.
    pub problem: Option<String>,
    /// A fixed sentence for `problem`.
    pub problem_message: Option<String>,
    /// Events left out (too large for one event).
    pub left_out: u32,
}

impl SubscriptionView {
    /// The view of `s`.
    pub fn of(s: SubscriptionInfo) -> Self {
        Self {
            host: s.host,
            refresh: s.refresh.as_str().to_owned(),
            fetched_at: s.fetched_at,
            failing_since: s.failing_since,
            problem: s.problem.map(|p| p.as_str().to_owned()),
            problem_message: s.problem.map(|p| p.reason().to_owned()),
            left_out: s.left_out,
        }
    }
}

/// The server's `SubscribeView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeView {
    /// `subscribed` or `refused`.
    pub outcome: String,
    /// `subscribed`: the new calendar.
    pub calendar: Option<CalendarView>,
    /// `refused`: why.
    pub problem: Option<String>,
    /// `refused`: a fixed sentence.
    pub message: Option<String>,
}

/// The server's `RefreshView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshView {
    /// The calendar as it is now.
    pub calendar: CalendarView,
    /// Why it failed; null: refreshed.
    pub problem: Option<String>,
    /// A fixed sentence for `problem`.
    pub message: Option<String>,
}

/// The server's `RemovedSubscriptionView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedSubscriptionView {
    /// Calendar id.
    pub id: String,
    /// Mail account id.
    pub account_id: String,
    /// Its name.
    pub name: String,
    /// The host of its address.
    pub host: String,
    /// Events kept with it.
    pub events: u32,
    /// When it was removed.
    pub removed_at: i64,
}

/// The server's `RemovedSubscriptionsView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedSubscriptionsView {
    /// The latest first.
    pub subscriptions: Vec<RemovedSubscriptionView>,
}

/// The server's `ImportEventView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportEventView {
    /// Its identity in the file.
    pub uid: String,
    /// Title.
    pub summary: String,
    /// Place.
    pub location: String,
    /// Start (Unix seconds).
    pub start: i64,
    /// End (Unix seconds; `start` when it has no length).
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day.
    pub start_date: Option<String>,
    /// It repeats.
    pub repeats: bool,
    /// People named in it, left out when imported.
    pub people: u32,
    /// `new`, `already_there` or `unreadable`.
    pub state: String,
}

/// The server's `ImportPreviewView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreviewView {
    /// Names the file read.
    pub token: String,
    /// The file's name.
    pub file_name: String,
    /// The calendar previewed.
    pub calendar_id: String,
    /// Every event identity of the file.
    pub events: Vec<ImportEventView>,
    /// Identities left out.
    pub left_out: u32,
}

/// The server's `ImportResultView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResultView {
    /// The identity asked for.
    pub uid: String,
    /// `added`, `already_there`, `unreadable`, `failed` or `not_tried`.
    pub result: String,
}

/// The server's `ImportAddedView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportAddedView {
    /// In the order asked.
    pub results: Vec<ImportResultView>,
    /// The error of the `failed` one (the batch stops there).
    pub problem: Option<String>,
}

fn import_event_view(e: ImportEvent) -> ImportEventView {
    ImportEventView {
        uid: e.uid,
        summary: e.summary,
        location: e.location,
        start: e.start,
        end: e.end,
        all_day: e.all_day,
        start_date: e.start_date,
        repeats: e.repeats,
        people: e.people,
        state: e.state.as_str().to_owned(),
    }
}

fn preview_view(p: ImportPreview) -> ImportPreviewView {
    ImportPreviewView {
        token: p.token,
        file_name: p.file_name,
        calendar_id: p.calendar.0.to_string(),
        events: p.events.into_iter().map(import_event_view).collect(),
        left_out: p.left_out,
    }
}

fn added_view(a: ImportAdded) -> ImportAddedView {
    ImportAddedView {
        results: a
            .results
            .into_iter()
            .map(|(uid, r)| ImportResultView {
                uid,
                result: match r {
                    ImportResult::Added => "added",
                    ImportResult::AlreadyThere => "already_there",
                    ImportResult::Unreadable => "unreadable",
                    ImportResult::Failed => "failed",
                    ImportResult::NotTried => "not_tried",
                }
                .to_owned(),
            })
            .collect(),
        problem: a.problem,
    }
}

fn removed_view(r: RemovedSubscription) -> RemovedSubscriptionView {
    RemovedSubscriptionView {
        id: r.id.0.to_string(),
        account_id: r.account.0.to_string(),
        name: r.name,
        host: r.host,
        events: r.events,
        removed_at: r.removed_at,
    }
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

/// The server's `SubscribeRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscribeRequest {
    /// `https://…` or `webcal://…`.
    pub address: String,
    /// The name shown.
    #[serde(default)]
    pub name: Option<String>,
    /// `six_hours`, `daily` (the default) or `weekly`.
    #[serde(default)]
    pub refresh: Option<String>,
}

/// The server's `UpdateSubscriptionRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateSubscriptionRequest {
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// `six_hours`, `daily` or `weekly`.
    #[serde(default)]
    pub refresh: Option<String>,
}

/// The server's `ImportPreviewRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportPreviewRequest {
    /// Calendar id.
    pub calendar_id: i64,
}

/// The server's `ImportEventsRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportEventsRequest {
    /// Calendar id.
    pub calendar_id: i64,
    /// 1 to 50 identities.
    pub uids: Vec<String>,
}

/// `{ accountId, request }` of `mail_calendar_subscribe`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountRequestArgs<T = Value> {
    /// Mail account id.
    pub account_id: i64,
    /// The server's body.
    pub request: T,
}

/// `{ calendarId }` of the subscription commands without a body.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarArgs {
    /// Calendar id.
    pub calendar_id: i64,
}

/// `{ calendarId, request }` of `mail_calendar_subscription_update`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarBodyArgs<T = Value> {
    /// Calendar id.
    pub calendar_id: i64,
    /// The server's body.
    pub request: T,
}

/// `{ calendarId, fileName?, text }` of `mail_calendar_import_read` (the
/// server's path, query and `text/calendar` body).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportReadArgs {
    /// Calendar id.
    pub calendar_id: i64,
    /// The file's name, shown with the preview.
    #[serde(default)]
    pub file_name: Option<String>,
    /// The file, at most 5 MB.
    pub text: String,
}

/// `{ token, request }` of `mail_calendar_import_preview` and `_events`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenRequestArgs<T = Value> {
    /// The file read.
    pub token: String,
    /// The server's body.
    pub request: T,
}

/// `{ token }` of `mail_calendar_import_forget`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenArgs {
    /// The file read.
    pub token: String,
}

fn refresh_of(text: Option<&str>) -> Result<Option<Refresh>, CommandError> {
    match text {
        None => Ok(None),
        Some(t) => Refresh::parse(t).map(Some).ok_or_else(|| {
            CommandError::problem(
                "refresh",
                "invalid",
                "Choose every 6 hours, every day or every week.",
            )
        }),
    }
}

fn name_of(name: Option<String>) -> Result<Option<String>, CommandError> {
    match name {
        Some(n) if n.chars().count() > MAX_NAME_CHARS => Err(CommandError::problem(
            "name",
            "too_long",
            "Use at most 80 characters.",
        )),
        Some(n) if n.chars().any(char::is_control) => Err(CommandError::problem(
            "name",
            "control_characters",
            "Use one line of text.",
        )),
        other => Ok(other),
    }
}

fn refused_view(p: FeedProblem) -> SubscribeView {
    SubscribeView {
        outcome: "refused".into(),
        calendar: None,
        problem: Some(p.as_str().to_owned()),
        message: Some(p.reason().to_owned()),
    }
}

/// The `calendarId` of `args` (before anything else of them is read).
fn calendar_of(args: &Value) -> Result<DavCollectionId, CommandError> {
    let raw = args
        .get("calendarId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    Ok(DavCollectionId(id(raw)?))
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Runs subscription or import command `name` (one of
/// [`CALENDAR_SUBSCRIBE_COMMANDS`]).
///
/// # Errors
///
/// The command's error; `not_found` for another name.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_calendar_subscribe" => to_json(subscribe(host, args).await),
        "mail_calendar_subscription_refresh" => to_json(refresh(host, args).await),
        "mail_calendar_subscription_update" => to_json(update(host, args).await),
        "mail_calendar_subscription_remove" => to_json(remove(host, args).await),
        "mail_calendar_subscription_restore" => to_json(restore(host, args).await),
        "mail_calendar_subscriptions_removed" => to_json(removed(host, args).await),
        "mail_calendar_import_read" => to_json(read_file(host, args).await),
        "mail_calendar_import_preview" => to_json(preview(host, args).await),
        "mail_calendar_import_events" => to_json(import_events(host, args).await),
        "mail_calendar_import_forget" => to_json(forget(host, args).await),
        // Export As Calendar File (`super::calendar_export`).
        "mail_calendar_export" => to_json(super::calendar_export::export(host, args).await),
        _ => Err(CommandError::not_found()),
    }
}

async fn subscribe(host: &MailHost, args: Value) -> Result<SubscribeView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let raw = args
        .get("accountId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let account = AccountId(id(raw)?);
    mail.accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .find(|a| a.id == account)
        .ok_or_else(CommandError::not_found)?;
    let args: AccountRequestArgs<SubscribeRequest> = parse(args)?;
    let address = args.request.address.trim().to_owned();
    if address.is_empty() {
        return Err(CommandError::problem(
            "address",
            "required",
            "Enter the calendar's address.",
        ));
    }
    if address.len() > MAX_ADDRESS_BYTES {
        return Err(CommandError::problem(
            "address",
            "too_long",
            "Use at most 2,048 characters.",
        ));
    }
    let name = name_of(args.request.name)?;
    let refresh = refresh_of(args.request.refresh.as_deref())?.unwrap_or(Refresh::Daily);
    let outcome = mail
        .subscribe_calendar(account, address, name, refresh)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(match outcome {
        SubscribeOutcome::Subscribed(cal) => SubscribeView {
            outcome: "subscribed".into(),
            calendar: Some(CalendarView::of(cal)),
            problem: None,
            message: None,
        },
        SubscribeOutcome::Refused(p) => refused_view(p),
    })
}

async fn refresh(host: &MailHost, args: Value) -> Result<RefreshView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let calendar = calendar_of(&args)?;
    let _: CalendarArgs = parse(args)?;
    let out = mail
        .refresh_calendar_subscription(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(RefreshView {
        calendar: CalendarView::of(out.calendar),
        problem: out.problem.map(|p| p.as_str().to_owned()),
        message: out.problem.map(|p| p.reason().to_owned()),
    })
}

/// Checks that `calendar` is one of the owner's subscribed calendars (not
/// removed), else `not_found`.
async fn check_subscription(
    mail: &wemailit_core::OwnerHandle,
    calendar: DavCollectionId,
) -> Result<(), CommandError> {
    let list = mail.calendars().await.map_err(|e| mail_error(&e))?;
    list.accounts
        .into_iter()
        .flat_map(|a| a.calendars)
        .find(|c| c.id == calendar && c.subscription.is_some())
        .map(drop)
        .ok_or_else(CommandError::not_found)
}

async fn update(host: &MailHost, args: Value) -> Result<CalendarView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let calendar = calendar_of(&args)?;
    check_subscription(&mail, calendar).await?;
    let args: CalendarBodyArgs<UpdateSubscriptionRequest> = parse(args)?;
    let name = name_of(args.request.name)?;
    if name.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err(CommandError::problem("name", "required", "Enter a name."));
    }
    let refresh = refresh_of(args.request.refresh.as_deref())?;
    let cal = mail
        .update_calendar_subscription(calendar, name, refresh)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(CalendarView::of(cal))
}

async fn remove(host: &MailHost, args: Value) -> Result<(), CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let calendar = calendar_of(&args)?;
    let _: CalendarArgs = parse(args)?;
    check_subscription(&mail, calendar).await?;
    mail.remove_calendar_subscription(calendar)
        .await
        .map_err(|e| write_error(&e))
}

async fn restore(host: &MailHost, args: Value) -> Result<CalendarView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let calendar = calendar_of(&args)?;
    let _: CalendarArgs = parse(args)?;
    let cal = mail
        .restore_calendar_subscription(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(CalendarView::of(cal))
}

async fn removed(host: &MailHost, args: Value) -> Result<RemovedSubscriptionsView, CommandError> {
    host.hit_calendar()?;
    let mail = host.mail()?;
    let _: NoArgs = parse(args)?;
    let list = mail
        .removed_calendar_subscriptions()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(RemovedSubscriptionsView {
        subscriptions: list.into_iter().map(removed_view).collect(),
    })
}

async fn read_file(host: &MailHost, args: Value) -> Result<ImportPreviewView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let calendar = calendar_of(&args)?;
    mail.check_calendar(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    let args: ImportReadArgs = parse(args)?;
    if args.text.len() > MAX_IMPORT_FILE_BYTES {
        return Err(CommandError::payload_too_large());
    }
    let file_name: String = args
        .file_name
        .unwrap_or_default()
        .chars()
        .take(MAX_FILE_NAME_CHARS)
        .collect();
    let preview = mail
        .read_calendar_file(file_name, args.text.into_bytes(), calendar)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(preview_view(preview))
}

async fn preview(host: &MailHost, args: Value) -> Result<ImportPreviewView, CommandError> {
    host.hit_calendar()?;
    let mail = host.mail()?;
    let args: TokenRequestArgs<ImportPreviewRequest> = parse(args)?;
    let calendar = DavCollectionId(id(args.request.calendar_id)?);
    let preview = mail
        .preview_calendar_import(args.token, calendar)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(preview_view(preview))
}

async fn import_events(host: &MailHost, args: Value) -> Result<ImportAddedView, CommandError> {
    host.hit_calendar_write()?;
    let mail = host.mail()?;
    let args: TokenRequestArgs<ImportEventsRequest> = parse(args)?;
    let calendar = DavCollectionId(id(args.request.calendar_id)?);
    mail.check_calendar(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    let uids = args.request.uids;
    if uids.is_empty() || uids.len() > MAX_IMPORT_BATCH {
        return Err(CommandError::problem(
            "uids",
            "too_many",
            "Choose 1 to 50 events.",
        ));
    }
    let added = mail
        .import_calendar_events(args.token, calendar, uids)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(added_view(added))
}

async fn forget(host: &MailHost, args: Value) -> Result<(), CommandError> {
    host.hit_calendar()?;
    let mail = host.mail()?;
    let args: TokenArgs = parse(args)?;
    mail.forget_calendar_import(args.token)
        .await
        .map_err(|e| mail_error(&e))
}
