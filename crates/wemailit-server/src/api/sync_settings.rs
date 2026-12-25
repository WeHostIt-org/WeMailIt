//! Background sync as the mail window shows it (design/mockups/background-sync.html):
//! the person's choice of how often their mail syncs by itself (Settings →
//! Mail), and whether a background sync of theirs runs now and when the next
//! one is due (the sync chip and the status bar, asked every few seconds).
//!
//! Same access class and guard as reading mail
//! ([`Access::Mail`](super::Access::Mail)): the signed-in person's own only,
//! CSRF on the `PUT`, recovery and single sign-on sessions refused. The choice
//! belongs to the person (every browser and session of theirs shows the same);
//! nobody can read or change another person's, and nothing here takes a person
//! or account id. A Mailbox Login session's status covers only the accounts it
//! can open, and it may change the choice only when it opens every one of the
//! person's accounts (`403 partial_mail_access` otherwise). Handlers reach the
//! choice and the status only through [`MailAccess`]'s narrow methods, which
//! use the session's own person.
//!
//! `GET /mail/sync-status` is a passive route: asking does not keep the
//! session from idling out and does not count as the person using WeMailIt.
//!
//! The choice can only make syncing **less** frequent than the server's
//! `WEMAILIT_BACKGROUND_SYNC_MINUTES`: choices more frequent than it are not
//! offered and are refused (`422`). "Only When I Press Sync" (`manual`) takes
//! all of the person's accounts out of background sync. The background sync
//! loop reads the choice again at its next refresh (within a minute) and
//! before every sync, and plans the next sync from the last one.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use std::time::Duration;

use axum::Json;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::background::SyncChoice;
use wemailit_core::AccountId;

use super::error::{ApiError, ApiResult, AppError};
use super::mail::{mail_error, MailAccess};

/// How often a person's mail syncs by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SyncChoiceName {
    /// Every 5 minutes (the default), or as often as the server when it is
    /// set more frequent.
    Every5,
    /// Every 15 minutes.
    Every15,
    /// Every 30 minutes.
    Every30,
    /// Only when the person presses Sync: no background sync.
    Manual,
}

impl From<SyncChoice> for SyncChoiceName {
    fn from(c: SyncChoice) -> Self {
        match c {
            SyncChoice::Every5 => Self::Every5,
            SyncChoice::Every15 => Self::Every15,
            SyncChoice::Every30 => Self::Every30,
            SyncChoice::Manual => Self::Manual,
        }
    }
}

impl From<SyncChoiceName> for SyncChoice {
    fn from(c: SyncChoiceName) -> Self {
        match c {
            SyncChoiceName::Every5 => Self::Every5,
            SyncChoiceName::Every15 => Self::Every15,
            SyncChoiceName::Every30 => Self::Every30,
            SyncChoiceName::Manual => Self::Manual,
        }
    }
}

/// One choice the server offers.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncChoiceView {
    /// The choice.
    pub choice: SyncChoiceName,
    /// How often it syncs here, in minutes (never more often than the
    /// server allows); `null` for `manual`.
    pub minutes: Option<u32>,
}

/// The person's background sync choice and what they can choose.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncSettingsView {
    /// Their choice, as one of `choices`: the default (`every5`) when they
    /// made none, and the offered one that syncs as often when theirs is more
    /// frequent than this server allows.
    pub choice: SyncChoiceName,
    /// What they can choose: only intervals the server allows, most frequent
    /// first, each once, then `manual`.
    pub choices: Vec<SyncChoiceView>,
    /// The server's interval in minutes (`WEMAILIT_BACKGROUND_SYNC_MINUTES`);
    /// `null` when background sync is off on this server (the choice is kept
    /// for when it is on again).
    pub server_minutes: Option<u32>,
}

/// The body of `PUT /mail/sync-settings`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncSettingsRequest {
    /// The new choice; one of the offered `choices`.
    pub choice: SyncChoiceName,
}

/// Why one of the person's accounts is not syncing by itself now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SyncProblemCode {
    /// Its last background sync failed (the mail server was not reached, did
    /// not answer in time, or answered unexpectedly); it is tried again at
    /// `nextTryAt`, waiting twice as long after each failure in a row, at most
    /// an hour.
    NotSynced,
    /// The mail server refused its password: it is not synced by itself until
    /// the password changes.
    PasswordRefused,
}

/// One of the person's accounts that background sync cannot sync now.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncProblemView {
    /// The account.
    pub account_id: String,
    /// What is wrong, as a code (never the mail server's text).
    pub problem: SyncProblemCode,
    /// When background sync tries it again (Unix seconds); `null` when it does
    /// not until something changes, or when that time has come (it waits for
    /// another sync of yours to end).
    pub next_try_at: Option<i64>,
}

/// Whether the person's mail syncs by itself now, and when next.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusView {
    /// A background sync of one of their accounts runs now.
    pub running: bool,
    /// When the next background sync of one of their accounts is due (Unix
    /// seconds); `null` when none is planned (only when they press Sync,
    /// background sync off, or no account with a stored password), and when
    /// the time has come but the sync has not started yet (it waits for another
    /// sync of yours to end): only a time in the future is answered.
    pub next_sync_at: Option<i64>,
    /// When one of their folders last synced (Unix seconds), if ever.
    pub last_synced_at: Option<i64>,
    /// How often their mail syncs by itself now, in minutes; `null` for only
    /// when they press Sync, or when background sync is off on this server.
    pub interval_minutes: Option<u32>,
    /// Changes when a sync changed their stored mail (new, changed or removed
    /// messages or folders). The mail window loads its lists again only when
    /// this differs from the last one it saw; compare for equality only.
    pub change_marker: String,
    /// Their accounts that background sync cannot sync now, with why; empty
    /// when every one syncs (or background sync is off).
    pub problems: Vec<SyncProblemView>,
}

/// The floor a choice is measured against: the server's interval, or the
/// default 5 minutes while background sync is off.
fn floor(server: Option<Duration>) -> Duration {
    server.unwrap_or(wemailit_core::background::DEFAULT_INTERVAL)
}

fn minutes(d: Duration) -> u32 {
    u32::try_from(d.as_secs().div_ceil(60)).unwrap_or(u32::MAX)
}

/// The view of `choice` on a server whose background sync runs every
/// `server` (`None`: off).
pub(crate) fn settings_view(choice: SyncChoice, server: Option<Duration>) -> SyncSettingsView {
    let floor = floor(server);
    SyncSettingsView {
        choice: choice.shown(floor).into(),
        choices: SyncChoice::offered(floor)
            .into_iter()
            .map(|(c, i)| SyncChoiceView {
                choice: c.into(),
                minutes: i.map(minutes),
            })
            .collect(),
        server_minutes: server.map(minutes),
    }
}

/// Your background sync choice (Settings → Mail).
#[utoipa::path(
    get,
    path = "/mail/sync-settings",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "Your choice and what you can choose", body = SyncSettingsView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
    )
)]
pub async fn get_sync_settings(mail: MailAccess) -> ApiResult<Json<SyncSettingsView>> {
    let choice = mail.sync_choice().await?;
    Ok(Json(settings_view(choice, mail.server_sync_interval())))
}

/// Changes how often your mail syncs by itself. Saved at once; the next
/// background sync is planned from the last one (within a minute).
#[utoipa::path(
    put,
    path = "/mail/sync-settings",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = SyncSettingsRequest,
    responses(
        (status = 200, description = "Saved; your choice and what you can choose", body = SyncSettingsView),
        (status = 400, description = "`invalid_body` (also for unknown fields or an unknown choice)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session), `csrf_rejected`, or `partial_mail_access` (a Mailbox Login session that opens only some of your mail accounts: the choice applies to all of them)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: a choice more frequent than this server allows (`choice`, `not_offered`)", body = ApiError),
        (status = 429, description = "`rate_limited` (counted with changes to your mail, 120 a minute)", body = ApiError),
    )
)]
pub async fn put_sync_settings(
    mail: MailAccess,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<SyncSettingsView>> {
    mail.count_action()?;
    super::extract::require_json(&headers)?;
    // Only a JSON object: serde would also read a struct from an array
    // (`["every5"]`).
    let _: serde_json::Map<String, serde_json::Value> = super::extract::parse_json(&body)?;
    let body: SyncSettingsRequest = super::extract::parse_json(&body)?;
    let choice = SyncChoice::from(body.choice);
    let server = mail.server_sync_interval();
    if !SyncChoice::offered(floor(server))
        .iter()
        .any(|(c, _)| *c == choice)
    {
        let mut e = crate::settings::Errors::default();
        e.add(
            "choice",
            "not_offered",
            "This server does not sync that often. Choose one of the offered choices.",
        );
        return Err(AppError::validation(e.into_vec()));
    }
    mail.set_sync_choice(choice).await?;
    Ok(Json(settings_view(choice, server)))
}

/// Whether your mail syncs by itself now, when next, when it last synced, and
/// which accounts it cannot sync. Cheap, and **passive**: a visible mail window
/// asks every few seconds by itself, so this request does not extend the
/// session's idle time. It does keep your accounts in background sync, also
/// more than 30 minutes after you last used WeMailIt, until the window has not
/// asked for 3 minutes or the session ends. The window loads its lists again
/// only when `changeMarker` differs from the last one it saw.
#[utoipa::path(
    get,
    path = "/mail/sync-status",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "Background sync now", body = SyncStatusView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
    )
)]
pub async fn sync_status(mail: MailAccess) -> ApiResult<Json<SyncStatusView>> {
    mail.note_open_window();
    let accounts = mail.mail().accounts().await.map_err(|e| mail_error(&e))?;
    let mut last: Option<i64> = None;
    for account in &accounts {
        let folders = mail
            .mail()
            .list_folders(account.id)
            .await
            .map_err(|e| mail_error(&e))?;
        for at in folders.iter().filter_map(|f| f.last_synced_at) {
            last = Some(last.map_or(at, |l| l.max(at)));
        }
    }
    let marker = mail
        .mail()
        .change_marker()
        .await
        .map_err(|e| mail_error(&e))?;
    let choice = mail.sync_choice().await?;
    let ids: Vec<AccountId> = accounts.iter().map(|a| a.id).collect();
    let now = mail.now();
    // A time is answered only while it is in the future: a due time that has
    // passed (the account waits for another sync of the person to end) is
    // left out rather than answered as "now", which would tell when other
    // syncs run.
    let instant_now = tokio::time::Instant::now();
    let at = |instant: tokio::time::Instant| {
        wemailit_core::background::unix_if_future(instant, instant_now, now)
    };
    let (running, next, interval, problems) =
        match (mail.server_sync_interval(), mail.background_accounts(&ids)) {
            (Some(server), Some(mut entries)) => {
                let interval = choice.interval(server);
                let running = entries.iter().any(|(_, s)| s.running);
                // The loop leaves a "manual" person out at its next refresh;
                // until then nothing is planned or reported for them either.
                if interval.is_none() {
                    entries.clear();
                }
                entries.sort_by_key(|(id, _)| id.0);
                let next = entries
                    .iter()
                    .filter_map(|(_, s)| s.next)
                    .min()
                    .and_then(at);
                let problems: Vec<SyncProblemView> = entries
                    .iter()
                    .filter_map(|(id, s)| {
                        let problem = if s.password_refused {
                            SyncProblemCode::PasswordRefused
                        } else if s.failing {
                            SyncProblemCode::NotSynced
                        } else {
                            return None;
                        };
                        Some(SyncProblemView {
                            account_id: id.0.to_string(),
                            problem,
                            next_try_at: s.next.and_then(at),
                        })
                    })
                    .collect();
                (running, next, interval.map(minutes), problems)
            }
            _ => (false, None, None, Vec::new()),
        };
    Ok(Json(SyncStatusView {
        running,
        next_sync_at: next,
        last_synced_at: last,
        interval_minutes: interval,
        change_marker: marker.to_string(),
        problems,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_mins(1);

    fn names(v: &SyncSettingsView) -> Vec<(SyncChoiceName, Option<u32>)> {
        v.choices.iter().map(|c| (c.choice, c.minutes)).collect()
    }

    #[test]
    fn a_five_minute_server_offers_all_four() {
        let v = settings_view(SyncChoice::default(), Some(5 * MIN));
        assert_eq!(v.choice, SyncChoiceName::Every5);
        assert_eq!(v.server_minutes, Some(5));
        assert_eq!(
            names(&v),
            [
                (SyncChoiceName::Every5, Some(5)),
                (SyncChoiceName::Every15, Some(15)),
                (SyncChoiceName::Every30, Some(30)),
                (SyncChoiceName::Manual, None),
            ]
        );
    }

    #[test]
    fn choices_more_frequent_than_the_server_are_not_offered() {
        let v = settings_view(SyncChoice::Every5, Some(15 * MIN));
        assert_eq!(v.choice, SyncChoiceName::Every15, "shown as what it does");
        assert_eq!(
            names(&v),
            [
                (SyncChoiceName::Every15, Some(15)),
                (SyncChoiceName::Every30, Some(30)),
                (SyncChoiceName::Manual, None),
            ]
        );
    }

    #[test]
    fn background_sync_off_keeps_the_choices_and_says_so() {
        let v = settings_view(SyncChoice::Manual, None);
        assert_eq!(v.server_minutes, None);
        assert_eq!(v.choice, SyncChoiceName::Manual);
        assert_eq!(v.choices.len(), 4);
    }

    #[test]
    fn the_wire_names_are_the_engines() {
        for c in SyncChoice::ALL {
            let name = serde_json::to_value(SyncChoiceName::from(c)).unwrap();
            assert_eq!(name, c.as_str());
            assert_eq!(SyncChoice::from(SyncChoiceName::from(c)), c);
        }
        assert!(serde_json::from_str::<SyncChoiceName>("\"Every5\"").is_err());
        assert!(serde_json::from_str::<SyncChoiceName>("\"every10\"").is_err());
        assert!(serde_json::from_str::<SyncSettingsRequest>(
            r#"{"choice":"every5","user":"someone-else"}"#
        )
        .is_err());
    }
}
