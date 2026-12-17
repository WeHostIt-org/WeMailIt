//! Calendars subscribed by address and calendar files imported
//! (calendar-next.html, view 5, decisions 12 to 15), under
//! [`Access::Mail`](super::Access::Mail) like every mail route (see
//! [`super::calendar`]).
//!
//! # Rules
//!
//! - **Order.** Each request counts towards the person's
//!   `mail_calendar_write` rate limit first (lists towards `mail_calendar`),
//!   then every id in the path is looked up, and only then is the body
//!   read: another person's calendar or account, a missing one and a
//!   malformed id all give the same `404`.
//! - **Fetched by this server, never by the mail server or the browser.**
//!   `https` only, port 443, no private, loopback, link-local or cloud
//!   metadata address (also after every redirect and once the name is looked
//!   up), the operator's `WEMAILIT_IMAGES_DENY` too; at most 5 MB, 20
//!   seconds and 3 redirects (the engine's `calendar_feed`). A refused
//!   address is an answer (`refused`, with why), not an error, and nothing
//!   is kept.
//! - **The address is never sent back**: lists carry its host only (the
//!   rest may hold a private key), and it is never logged or audited.
//! - **Nothing is lost.** A refresh that fails keeps the events read before;
//!   a removed subscription is kept with its events under Recently Deleted
//!   for 30 days.
//! - **Imports** are read in full (at most 5 MB and 2,000 events, the body
//!   as `text/calendar`), previewed, and added in batches of at most 50 as
//!   the person's own events without people, only where nothing is, never
//!   twice (an identity already in the calendar is skipped).
//! - **Audit.** `mail.calendar_subscribed`,
//!   `mail.calendar_subscription_changed`, `mail.calendar_subscription_removed`,
//!   `mail.calendar_subscription_restored` and `mail.calendar_events_imported`
//!   record the person, the account and the calendar (and counts), never an
//!   address, a name or anything of an event.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, Request},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::calendar::subscribe::{
    FeedProblem, ImportAdded, ImportEvent, ImportPreview, ImportResult, Refresh,
    RemovedSubscription, SubscribeOutcome, SubscriptionInfo, MAX_ADDRESS_BYTES, MAX_IMPORT_BATCH,
    MAX_NAME_CHARS,
};
use wemailit_core::calendar::Calendar;
use wemailit_core::{AccountId, DavCollectionId};

use super::calendar::CalendarView;
use super::calendar_write::{write_error, MAX_SMALL_BODY_BYTES};
use super::contacts_write::read_json;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::mail::{mail_error, parse_id, MailAccess};

/// Largest calendar file read for an import (decision 15).
pub const MAX_IMPORT_FILE_BYTES: usize = wemailit_core::calendar::file::MAX_FILE_BYTES;
/// Largest body of an import batch (50 identities of at most 255 bytes).
const MAX_IMPORT_BODY_BYTES: usize = 64 * 1024;
/// Longest file name taken from its header (longer ones are cut), in
/// characters.
const MAX_FILE_NAME_CHARS: usize = 1024;
/// The header an imported file's name comes in (percent-encoded UTF-8),
/// never the address: addresses end up in access logs (security review L7).
pub const FILE_NAME_HEADER: &str = "x-file-name";

/// The name in an [`FILE_NAME_HEADER`] value: percent-decoded (bytes that
/// are not UTF-8 become U+FFFD), at most [`MAX_FILE_NAME_CHARS`].
fn file_name_of(value: &str) -> String {
    // `+` stays a plus: only `%XX` is decoded.
    let encoded = value.replace('+', "%2B");
    url::form_urlencoded::parse(format!("n={encoded}").as_bytes())
        .next()
        .map_or_else(String::new, |(_, v)| {
            v.chars().take(MAX_FILE_NAME_CHARS).collect()
        })
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// What the calendar list says of a subscribed calendar.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionView {
    /// The host of its address (the rest is never sent back).
    pub host: String,
    /// `six_hours`, `daily` or `weekly`.
    pub refresh: String,
    /// When its events were last read cleanly (Unix seconds).
    pub fetched_at: Option<i64>,
    /// Since when reading it fails (null: the last refresh worked).
    pub failing_since: Option<i64>,
    /// Why the last refresh failed (`problem` codes as for `refused`).
    pub problem: Option<String>,
    /// A fixed sentence for `problem`.
    pub problem_message: Option<String>,
    /// Events of the address left out (too large for one event).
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

/// How subscribing ended.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeView {
    /// `subscribed` or `refused` (nothing kept).
    pub outcome: String,
    /// `subscribed`: the new calendar.
    pub calendar: Option<CalendarView>,
    /// `refused`: `not_https`, `private_address` (an address written as
    /// numbers only; a name that leads to a private network is
    /// `unreachable`), `not_allowed`, `unreachable`, `timed_out`,
    /// `too_large`, `not_found`, `refused`, `too_many_redirects`,
    /// `not_calendar`, `too_many_events` or `busy` (too many calendars read
    /// at once, or more than 10 fetches asked for in 10 minutes: try again
    /// later).
    pub problem: Option<String>,
    /// `refused`: a fixed sentence to show.
    pub message: Option<String>,
}

/// How a refresh asked for ended.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefreshView {
    /// The calendar as it is now.
    pub calendar: CalendarView,
    /// Why it failed (the events read before are still there); null:
    /// refreshed. `busy` also when it was read less than a minute ago, or
    /// more than 10 fetches were asked for in 10 minutes (nothing was
    /// fetched); `emptied` when the site answered an empty calendar;
    /// `address_lost` when its address can no longer be read (subscribe
    /// again).
    pub problem: Option<String>,
    /// A fixed sentence for `problem`.
    pub message: Option<String>,
}

/// A subscription removed, kept under Recently Deleted.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemovedSubscriptionView {
    /// Calendar id (for Put Back).
    pub id: String,
    /// Mail account id.
    pub account_id: String,
    /// Its name (show as text only).
    pub name: String,
    /// The host of its address.
    pub host: String,
    /// Events kept with it.
    pub events: u32,
    /// When it was removed (Unix seconds).
    pub removed_at: i64,
}

/// The removed subscriptions.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemovedSubscriptionsView {
    /// The latest first.
    pub subscriptions: Vec<RemovedSubscriptionView>,
}

/// One event identity of a file read for an import.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportEventView {
    /// Its identity in the file (what an import names).
    pub uid: String,
    /// Title (show as text only).
    pub summary: String,
    /// Place (show as text only).
    pub location: String,
    /// Start (Unix seconds; all-day: UTC midnight).
    pub start: i64,
    /// End (Unix seconds; `start` when it has no length).
    pub end: i64,
    /// All day.
    pub all_day: bool,
    /// All day: the first day (`YYYY-MM-DD`).
    pub start_date: Option<String>,
    /// It repeats.
    pub repeats: bool,
    /// People named in it, left out when imported.
    pub people: u32,
    /// `new`, `already_there` (skipped) or `unreadable` (skipped).
    pub state: String,
}

/// A file read for an import, previewed for one calendar.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreviewView {
    /// Names the file for the preview and the import (kept 30 minutes, for
    /// you only).
    pub token: String,
    /// The file's name (show as text only).
    pub file_name: String,
    /// The calendar previewed.
    pub calendar_id: String,
    /// Every event identity of the file, in its order.
    pub events: Vec<ImportEventView>,
    /// Identities left out: too large for one event.
    pub left_out: u32,
}

/// What one import batch did with each event asked for.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportResultView {
    /// The identity asked for.
    pub uid: String,
    /// `added`, `already_there` (also when the mail server already has it
    /// at its address: an earlier import whose answer was lost),
    /// `unreadable`, `failed` (can be tried again) or `not_tried` (the batch
    /// stopped at a `failed` one; can be tried again).
    pub result: String,
}

/// What one import batch did.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportAddedView {
    /// In the order asked.
    pub results: Vec<ImportResultView>,
    /// The error of the `failed` one, worded for the person (the batch
    /// stops there).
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
// Requests
// ---------------------------------------------------------------------------

/// A calendar to subscribe to.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubscribeRequest {
    /// `https://…` (or `webcal://…`, read over https), at most 2,048 bytes.
    pub address: String,
    /// The name shown (else the calendar's own, else the host); at most 80
    /// characters.
    #[serde(default)]
    pub name: Option<String>,
    /// `six_hours`, `daily` (the default) or `weekly`.
    #[serde(default)]
    pub refresh: Option<String>,
}

/// A change to a subscription.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateSubscriptionRequest {
    /// A new name (at most 80 characters, not empty).
    #[serde(default)]
    pub name: Option<String>,
    /// `six_hours`, `daily` or `weekly`.
    #[serde(default)]
    pub refresh: Option<String>,
}

/// The calendar a file is previewed for.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportPreviewRequest {
    /// Calendar id.
    pub calendar_id: String,
}

/// One batch of an import.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportEventsRequest {
    /// Calendar id.
    pub calendar_id: String,
    /// 1 to 50 identities from the preview.
    pub uids: Vec<String>,
}

fn invalid(field: &'static str, code: &'static str, message: &str) -> AppError {
    let mut e = crate::settings::Errors::default();
    e.add(field, code, message);
    AppError::validation(e.into_vec())
}

fn refresh_of(text: Option<&str>) -> ApiResult<Option<Refresh>> {
    match text {
        None => Ok(None),
        Some(t) => Refresh::parse(t).map(Some).ok_or_else(|| {
            invalid(
                "refresh",
                "invalid",
                "Choose every 6 hours, every day or every week.",
            )
        }),
    }
}

fn name_of(name: Option<String>) -> ApiResult<Option<String>> {
    match name {
        Some(n) if n.chars().count() > MAX_NAME_CHARS => {
            Err(invalid("name", "too_long", "Use at most 80 characters."))
        }
        Some(n) if n.chars().any(char::is_control) => Err(invalid(
            "name",
            "control_characters",
            "Use one line of text.",
        )),
        other => Ok(other),
    }
}

/// Records a subscription or import change (never an address or a name).
async fn audit(
    mail: &MailAccess,
    action: &'static str,
    account: AccountId,
    calendar: DavCollectionId,
    extra: serde_json::Value,
) {
    let mut details = serde_json::json!({ "calendar": calendar.0 });
    if let (Some(d), serde_json::Value::Object(extra)) = (details.as_object_mut(), extra) {
        d.extend(extra);
    }
    if let Err(err) = mail.audit_contacts(action, account, None, details).await {
        tracing::error!(
            code = "calendar_audit_failed",
            action,
            account = %account.0,
            error = ?err,
            "a calendar change was made but its audit entry could not be written"
        );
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

/// The account of subscription `calendar`, from the calendar list (a
/// subscribed calendar of yours, not removed), else `404`.
async fn subscription_of(mail: &MailAccess, calendar: DavCollectionId) -> ApiResult<Calendar> {
    let list = mail.mail().calendars().await.map_err(|e| mail_error(&e))?;
    list.accounts
        .into_iter()
        .flat_map(|a| a.calendars)
        .find(|c| c.id == calendar && c.subscription.is_some())
        .ok_or_else(super::mail::not_found)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Subscribes one of your accounts to the calendar at an address: this
/// server reads it now (a refused address keeps nothing and is answered
/// `refused`, with why) and then by itself as often as asked.
#[utoipa::path(
    post,
    path = "/mail/accounts/{accountId}/calendars/subscriptions",
    operation_id = "subscribe_calendar",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("accountId" = String, Path, description = "Mail account id")),
    request_body = SubscribeRequest,
    responses(
        (status = 200, description = "Subscribed (`subscribed`) or refused (`refused`, nothing kept)", body = SubscribeView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 8 KiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`address`, `name`, `refresh`); or `mail_action_refused`: the account has 20 subscriptions", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute)", body = ApiError),
    )
)]
pub async fn subscribe(
    mail: MailAccess,
    Path(account): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let account = AccountId(parse_id(&account)?);
    mail.mail()
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .find(|a| a.id == account)
        .ok_or_else(super::mail::not_found)?;
    let request: SubscribeRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let address = request.address.trim().to_owned();
    if address.is_empty() {
        return Err(invalid(
            "address",
            "required",
            "Enter the calendar's address.",
        ));
    }
    if address.len() > MAX_ADDRESS_BYTES {
        return Err(invalid(
            "address",
            "too_long",
            "Use at most 2,048 characters.",
        ));
    }
    let name = name_of(request.name)?;
    let refresh = refresh_of(request.refresh.as_deref())?.unwrap_or(Refresh::Daily);
    let outcome = mail
        .mail()
        .subscribe_calendar(account, address, name, refresh)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(match outcome {
        SubscribeOutcome::Subscribed(cal) => {
            audit(
                &mail,
                "mail.calendar_subscribed",
                account,
                cal.id,
                serde_json::json!({ "events": cal.events, "refresh": refresh.as_str() }),
            )
            .await;
            SubscribeView {
                outcome: "subscribed".into(),
                calendar: Some(CalendarView::of(cal)),
                problem: None,
                message: None,
            }
        }
        SubscribeOutcome::Refused(p) => {
            // Security review L5: a refused attempt is recorded too, with
            // why only (never the address or the name).
            let details = serde_json::json!({ "problem": p.as_str() });
            if let Err(err) = mail
                .audit_contacts("mail.calendar_subscription_refused", account, None, details)
                .await
            {
                tracing::error!(
                    code = "calendar_audit_failed",
                    account = %account.0,
                    error = ?err,
                    "a refused calendar subscription could not be recorded"
                );
            }
            refused_view(p)
        }
    })
    .into_response())
}

/// Reads a subscribed calendar again now (Try Now). A failure keeps the
/// events read before and says why.
#[utoipa::path(
    post,
    path = "/mail/calendars/{calendarId}/subscription/refresh",
    operation_id = "refresh_calendar_subscription",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("calendarId" = String, Path, description = "Calendar id")),
    responses(
        (status = 200, description = "Refreshed, or why not", body = RefreshView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such subscribed calendar of yours", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute)", body = ApiError),
    )
)]
pub async fn refresh(
    mail: MailAccess,
    Path(calendar): Path<String>,
) -> ApiResult<Json<RefreshView>> {
    mail.count_calendar_write()?;
    let calendar = DavCollectionId(parse_id(&calendar)?);
    let out = mail
        .mail()
        .refresh_calendar_subscription(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(RefreshView {
        calendar: CalendarView::of(out.calendar),
        problem: out.problem.map(|p| p.as_str().to_owned()),
        message: out.problem.map(|p| p.reason().to_owned()),
    }))
}

/// Renames a subscribed calendar or changes how often it is read.
#[utoipa::path(
    put,
    path = "/mail/calendars/{calendarId}/subscription",
    operation_id = "update_calendar_subscription",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("calendarId" = String, Path, description = "Calendar id")),
    request_body = UpdateSubscriptionRequest,
    responses(
        (status = 200, description = "The calendar as it is now", body = CalendarView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such subscribed calendar of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 8 KiB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (`name`, `refresh`)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute)", body = ApiError),
    )
)]
pub async fn update(
    mail: MailAccess,
    Path(calendar): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let calendar = DavCollectionId(parse_id(&calendar)?);
    let before = subscription_of(&mail, calendar).await?;
    let request: UpdateSubscriptionRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let name = name_of(request.name)?;
    if name.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err(invalid("name", "required", "Enter a name."));
    }
    let refresh = refresh_of(request.refresh.as_deref())?;
    let cal = mail
        .mail()
        .update_calendar_subscription(calendar, name, refresh)
        .await
        .map_err(|e| write_error(&e))?;
    audit(
        &mail,
        "mail.calendar_subscription_changed",
        before.account,
        calendar,
        serde_json::json!({ "refresh": cal.subscription.as_ref().map(|s| s.refresh.as_str()) }),
    )
    .await;
    Ok(Json(CalendarView::of(cal)).into_response())
}

/// Removes a subscribed calendar: it leaves the list and is kept with its
/// events under Recently Deleted for 30 days (Put Back brings it back).
#[utoipa::path(
    delete,
    path = "/mail/calendars/{calendarId}/subscription",
    operation_id = "remove_calendar_subscription",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("calendarId" = String, Path, description = "Calendar id")),
    responses(
        (status = 204, description = "Removed (kept under Recently Deleted)"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such subscribed calendar of yours", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute)", body = ApiError),
    )
)]
pub async fn remove(mail: MailAccess, Path(calendar): Path<String>) -> ApiResult<StatusCode> {
    mail.count_calendar_write()?;
    let calendar = DavCollectionId(parse_id(&calendar)?);
    let before = subscription_of(&mail, calendar).await?;
    mail.mail()
        .remove_calendar_subscription(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    audit(
        &mail,
        "mail.calendar_subscription_removed",
        before.account,
        calendar,
        serde_json::json!({ "events": before.events }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// The subscriptions removed in the last 30 days, with their events kept.
#[utoipa::path(
    get,
    path = "/mail/calendars/subscriptions/removed",
    operation_id = "removed_calendar_subscriptions",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The removed subscriptions", body = RemovedSubscriptionsView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn removed(mail: MailAccess) -> ApiResult<Json<RemovedSubscriptionsView>> {
    mail.count_calendar(false)?;
    let list = mail
        .mail()
        .removed_calendar_subscriptions()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(RemovedSubscriptionsView {
        subscriptions: list.into_iter().map(removed_view).collect(),
    }))
}

/// Puts a removed subscription back, with its events, as it was.
#[utoipa::path(
    post,
    path = "/mail/calendars/{calendarId}/subscription/restore",
    operation_id = "restore_calendar_subscription",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("calendarId" = String, Path, description = "Calendar id")),
    responses(
        (status = 200, description = "The calendar as it is now", body = CalendarView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such removed subscription of yours", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute)", body = ApiError),
    )
)]
pub async fn restore(
    mail: MailAccess,
    Path(calendar): Path<String>,
) -> ApiResult<Json<CalendarView>> {
    mail.count_calendar_write()?;
    let calendar = DavCollectionId(parse_id(&calendar)?);
    let cal = mail
        .mail()
        .restore_calendar_subscription(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    audit(
        &mail,
        "mail.calendar_subscription_restored",
        cal.account,
        calendar,
        serde_json::json!({ "events": cal.events }),
    )
    .await;
    Ok(Json(CalendarView::of(cal)))
}

/// Reads a calendar file (`.ics`, the body as `text/calendar`) for an
/// import into one of your writable calendars, and previews it: what is
/// new, what is already there (skipped) and what cannot be read. Nothing
/// is written yet.
#[utoipa::path(
    post,
    path = "/mail/calendars/{calendarId}/import",
    operation_id = "read_calendar_file",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(
        ("calendarId" = String, Path, description = "Calendar id"),
        ("X-File-Name" = Option<String>, Header, description = "The file's name, shown with the preview, percent-encoded as UTF-8 (`encodeURIComponent`); never in the address, so it stays out of access logs"),
    ),
    request_body(content = String, content_type = "text/calendar", description = "The file, at most 5 MB"),
    responses(
        (status = 200, description = "The preview", body = ImportPreviewView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such calendar of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`: a file over 5 MB", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: not `text/calendar`", body = ApiError),
        (status = 422, description = "`mail_action_refused`: the calendar is read-only, or the file is not a calendar WeMailIt can read or has more than 2,000 events", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute)", body = ApiError),
    )
)]
pub async fn read_file(
    mail: MailAccess,
    Path(calendar): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let calendar = DavCollectionId(parse_id(&calendar)?);
    mail.mail()
        .check_calendar(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    let (parts, body) = req.into_parts();
    let file_name = parts
        .headers
        .get(FILE_NAME_HEADER)
        .and_then(|v| v.to_str().ok())
        .map_or_else(String::new, file_name_of);
    let calendar_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/calendar"));
    if !calendar_type {
        return Err(AppError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ErrorCode::UnsupportedMediaType,
            "Send the file as text/calendar.",
        ));
    }
    let declared = super::send::content_length(&parts.headers);
    if declared.is_some_and(|n| n > u64::try_from(MAX_IMPORT_FILE_BYTES).unwrap_or(u64::MAX)) {
        return Err(too_large());
    }
    let bytes = match super::send::read_body(body, MAX_IMPORT_FILE_BYTES, declared).await {
        Ok(b) => b,
        Err(res) => return Ok(*res),
    };
    let preview = mail
        .mail()
        .read_calendar_file(file_name, bytes.to_vec(), calendar)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(preview_view(preview)).into_response())
}

fn too_large() -> AppError {
    AppError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::PayloadTooLarge,
        "The file is larger than 5 MB.",
    )
}

/// The preview of a file read for an import, for another calendar (Add To).
#[utoipa::path(
    post,
    path = "/mail/calendars/imports/{token}/preview",
    operation_id = "preview_calendar_import",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("token" = String, Path, description = "The file read")),
    request_body = ImportPreviewRequest,
    responses(
        (status = 200, description = "The preview", body = ImportPreviewView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such calendar of yours, or no such file of yours (or no longer kept: 30 minutes)", body = ApiError),
        (status = 422, description = "`mail_action_refused`: the calendar is read-only", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn preview(
    mail: MailAccess,
    Path(token): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar(false)?;
    let request: ImportPreviewRequest = match read_json(req, MAX_SMALL_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let calendar = DavCollectionId(parse_id(&request.calendar_id)?);
    let preview = mail
        .mail()
        .preview_calendar_import(token, calendar)
        .await
        .map_err(|e| write_error(&e))?;
    Ok(Json(preview_view(preview)).into_response())
}

/// Adds events of a file read for an import (at most 50 a request) to one
/// of your writable calendars, each as your own event without people, only
/// where nothing is; one already in the calendar is skipped.
#[utoipa::path(
    post,
    path = "/mail/calendars/imports/{token}/events",
    operation_id = "import_calendar_events",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("token" = String, Path, description = "The file read")),
    request_body = ImportEventsRequest,
    responses(
        (status = 200, description = "What happened to each", body = ImportAddedView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such calendar of yours, or no such file of yours (or no longer kept: 30 minutes)", body = ApiError),
        (status = 413, description = "`payload_too_large`: a body over 64 KiB", body = ApiError),
        (status = 422, description = "`validation_failed` (`uids`: 1 to 50); or `mail_action_refused`: the calendar is read-only", body = ApiError),
        (status = 429, description = "`rate_limited` (60 calendar changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn import_events(
    mail: MailAccess,
    Path(token): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    mail.count_calendar_write()?;
    let request: ImportEventsRequest = match read_json(req, MAX_IMPORT_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let calendar = DavCollectionId(parse_id(&request.calendar_id)?);
    let target = mail
        .mail()
        .check_calendar(calendar)
        .await
        .map_err(|e| write_error(&e))?;
    if request.uids.is_empty() || request.uids.len() > MAX_IMPORT_BATCH {
        return Err(invalid("uids", "too_many", "Choose 1 to 50 events."));
    }
    let added = mail
        .mail()
        .import_calendar_events(token, calendar, request.uids)
        .await
        .map_err(|e| write_error(&e))?;
    let count = added
        .results
        .iter()
        .filter(|(_, r)| *r == ImportResult::Added)
        .count();
    if count > 0 {
        audit(
            &mail,
            "mail.calendar_events_imported",
            target.account,
            calendar,
            serde_json::json!({ "count": count }),
        )
        .await;
    }
    Ok(Json(added_view(added)).into_response())
}

/// Forgets a file read for an import (the window closed).
#[utoipa::path(
    delete,
    path = "/mail/calendars/imports/{token}",
    operation_id = "forget_calendar_import",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("token" = String, Path, description = "The file read")),
    responses(
        (status = 204, description = "Forgotten"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such file of yours (or no longer kept)", body = ApiError),
        (status = 429, description = "`rate_limited` (300 calendar requests a minute)", body = ApiError),
    )
)]
pub async fn forget_import(mail: MailAccess, Path(token): Path<String>) -> ApiResult<StatusCode> {
    mail.count_calendar(false)?;
    mail.mail()
        .forget_calendar_import(token)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(StatusCode::NO_CONTENT)
}
