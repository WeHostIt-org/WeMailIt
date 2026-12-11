//! Send Later and Snooze in the desktop app
//! (design/mockups/send-later-snooze.html, D1 to D33): the desktop's
//! counterparts of the server's routes
//! (`crates/wemailit-server/src/api/later.rs`), with the same wire shapes,
//! order of checks and codes:
//!
//! - `mail_scheduled` `{}` (`ScheduledListView`);
//! - `mail_schedule_send` `{ accountId, request: { draft, sendAt, timeZone } }`
//!   (`ScheduleSavedView`): the draft is saved exactly as `mail_save_draft`
//!   saves it, with its time;
//! - `mail_scheduled_pause`, `mail_scheduled_keep` `{ scheduledId }`;
//!   `mail_scheduled_send_now` `{ scheduledId, maySendTwice? }`;
//!   `mail_scheduled_time` `{ scheduledId, request: { sendAt, timeZone,
//!   maySendTwice? } }` (a message that May Have Been Sent goes again only
//!   with `maySendTwice`, the person's confirmation that it may go twice);
//! - `mail_snoozed` `{}`; `mail_snooze` `{ folderId, request: { messageIds,
//!   conversationIds, wakeAt, timeZone } }`; `mail_snooze_time`
//!   `{ snoozeId, request }`; `mail_snooze_wake` `{ snoozeId }`;
//!   `mail_snoozed_folder` `{ accountId }` and `mail_set_snoozed_folder`
//!   `{ accountId, request: { create } | { folderId } }`.
//!
//! **Sending (D9, D10).** The desktop app sends scheduled messages and wakes
//! snoozed mail only while it runs ([`spawn_scheduler`], every 30 seconds),
//! with the password saved on this computer. A message more than an hour
//! late when the app opens is never sent by itself: it waits as Not Sent
//! (Late) for the person's choice. Each message is claimed in one write
//! before it is sent, so it goes out at most once (also with the app
//! started twice on the same mail store), and the draft leaves Drafts only
//! after the Sent copy is saved. The sending limits count every recipient
//! of the copy, checked right before it goes. Held For Your Check (a
//! server's sign-in events) never happens here: the desktop app has no
//! administrator and no WeMailIt password.
//!
//! **Security.** An id that is not the owner's (or of an account not on this
//! computer) is `404`, the same as a missing one. Nothing of a message is
//! logged.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::later::{
    HostCheck, ScheduleProblem, ScheduleState, ScheduledRun, ScheduledSend, SendBudget, SendChecks,
    SnoozeState, SnoozedFolderChoice, SnoozedItem, WakeReason, WakeReport,
};
use wemailit_core::{AccountId, ErrorCode as MailCode, FolderId, MailError, OwnerId};

use super::drafts::{checked_account, prepare_save, save_error, PreparedSave};
use super::error::{action_error, mail_error, CommandError};
use super::mail::{id, own_folder, parse, selection, to_json, MailHost};
use super::wire::{addresses, AccountArgs, DraftSavedView, MailAddressView, NoArgs};

/// The Send Later and Snooze commands, each one server operation.
pub const LATER_COMMANDS: &[&str] = &[
    "mail_scheduled",
    "mail_schedule_send",
    "mail_scheduled_pause",
    "mail_scheduled_time",
    "mail_scheduled_send_now",
    "mail_scheduled_keep",
    "mail_snoozed",
    "mail_snooze",
    "mail_snooze_time",
    "mail_snooze_wake",
    "mail_snoozed_folder",
    "mail_set_snoozed_folder",
];

/// The reach kept with an item made in the desktop app: everything of this
/// computer.
const SCOPE: &str = "everything";

/// How often the scheduler looks for due items.
pub const TICK: Duration = Duration::from_secs(30);

/// Every how many ticks snoozes are checked for new replies.
const REPLY_EVERY: u32 = 10;

// ---------------------------------------------------------------- views

/// The server's `ScheduleStateView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleStateView {
    Waiting,
    Paused,
    Sending,
    Sent,
    NotSent,
    Kept,
    MaybeSent,
    Held,
}

/// The server's `ScheduleProblemView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleProblemView {
    Unavailable,
    PasswordRefused,
    NoPassword,
    ChangedElsewhere,
    DraftGone,
    Limits,
    RecipientsRefused,
    SomeRefused,
    Held,
    PausedByAdministrator,
    Late,
    TimePassedWhileEditing,
    CredentialsChanged,
}

fn state_view(s: ScheduleState) -> ScheduleStateView {
    match s {
        ScheduleState::Waiting => ScheduleStateView::Waiting,
        ScheduleState::Paused => ScheduleStateView::Paused,
        ScheduleState::Sending => ScheduleStateView::Sending,
        ScheduleState::Sent => ScheduleStateView::Sent,
        ScheduleState::NotSent => ScheduleStateView::NotSent,
        ScheduleState::Kept => ScheduleStateView::Kept,
        ScheduleState::MaybeSent => ScheduleStateView::MaybeSent,
        ScheduleState::Held => ScheduleStateView::Held,
    }
}

fn problem_view(p: ScheduleProblem) -> ScheduleProblemView {
    use ScheduleProblem as P;
    use ScheduleProblemView as V;
    match p {
        P::Unavailable => V::Unavailable,
        P::PasswordRefused => V::PasswordRefused,
        P::NoPassword => V::NoPassword,
        P::ChangedElsewhere => V::ChangedElsewhere,
        P::DraftGone => V::DraftGone,
        P::Limits => V::Limits,
        P::RecipientsRefused => V::RecipientsRefused,
        P::SomeRefused => V::SomeRefused,
        P::Held => V::Held,
        P::PausedByAdministrator => V::PausedByAdministrator,
        P::Late => V::Late,
        P::TimePassedWhileEditing => V::TimePassedWhileEditing,
        P::CredentialsChanged => V::CredentialsChanged,
    }
}

/// The server's `ScheduledView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledView {
    pub id: String,
    pub account_id: String,
    pub message_id: String,
    pub message_stored: bool,
    pub draft_id: String,
    pub send_at: i64,
    pub time_zone: String,
    pub state: ScheduleStateView,
    pub problem: Option<ScheduleProblemView>,
    pub attempts: u32,
    pub next_try_at: i64,
    pub sent_at: Option<i64>,
    pub refused: Vec<String>,
    pub subject: String,
    pub to: Vec<MailAddressView>,
}

impl From<&ScheduledSend> for ScheduledView {
    fn from(s: &ScheduledSend) -> Self {
        Self {
            id: s.id.to_string(),
            account_id: s.account_id.0.to_string(),
            message_id: s.message.0.to_string(),
            message_stored: s.message_stored,
            draft_id: s.draft_id.clone(),
            send_at: s.send_at,
            time_zone: s.time_zone.clone(),
            state: state_view(s.state),
            problem: s.problem.map(problem_view),
            attempts: s.attempts,
            next_try_at: s.next_try_at,
            sent_at: s.sent_at,
            refused: s.refused.clone(),
            subject: s.subject.clone(),
            to: addresses(&s.to),
        }
    }
}

/// The server's `ScheduleAbilityView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleAbilityView {
    pub account_id: String,
    pub can_schedule: bool,
    pub can_snooze: bool,
    pub reason: Option<String>,
}

/// The server's `ScheduledListView`. The desktop app has no administrator:
/// `pausedByAdministrator` is always false.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledListView {
    pub items: Vec<ScheduledView>,
    pub accounts: Vec<ScheduleAbilityView>,
    pub paused_by_administrator: bool,
}

/// The server's `ScheduleRequest` (no `Debug`: it carries the message).
#[allow(missing_docs)] // the server's fields, described there
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleRequest {
    pub draft: super::wire::SaveDraftRequest,
    pub send_at: i64,
    #[serde(default)]
    pub time_zone: String,
    #[serde(default)]
    pub may_send_twice: bool,
}

/// `{ accountId, request }`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleArgs {
    pub account_id: i64,
    pub request: ScheduleRequest,
}

/// The server's `ScheduleSavedView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleSavedView {
    pub saved: DraftSavedView,
    pub item: ScheduledView,
}

/// `{ scheduledId }`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduledArgs {
    pub scheduled_id: i64,
}

/// The server's `ScheduleTimeRequest`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleTimeRequest {
    pub send_at: i64,
    #[serde(default)]
    pub time_zone: String,
    #[serde(default)]
    pub may_send_twice: bool,
}

/// `{ scheduledId, maySendTwice? }` (the server's query `maySendTwice`).
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendNowArgs {
    pub scheduled_id: i64,
    #[serde(default)]
    pub may_send_twice: bool,
}

/// `{ scheduledId, request }`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScheduleTimeArgs {
    pub scheduled_id: i64,
    pub request: ScheduleTimeRequest,
}

/// The server's `RunOutcomeView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcomeView {
    Sent,
    NotSent,
}

/// The server's `ScheduledRunView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledRunView {
    pub outcome: RunOutcomeView,
    pub item: ScheduledView,
}

/// The server's `SnoozeStateView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnoozeStateView {
    Snoozed,
    Waking,
    Woken,
    Ended,
}

/// The server's `WakeReasonView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeReasonView {
    Time,
    ByHand,
    NewReply,
}

/// The server's `SnoozedView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnoozedView {
    pub id: String,
    pub account_id: String,
    pub wake_at: i64,
    pub time_zone: String,
    pub state: SnoozeStateView,
    pub origin_name: String,
    pub woke_because: Option<WakeReasonView>,
    pub woke_at: Option<i64>,
    pub back_in_folder_id: Option<String>,
    pub message_ids: Vec<String>,
    pub conversation_id: Option<String>,
    pub subject: String,
    pub from: Option<MailAddressView>,
    pub count: u32,
    pub folder_missing: bool,
}

impl From<&SnoozedItem> for SnoozedView {
    fn from(s: &SnoozedItem) -> Self {
        Self {
            id: s.id.to_string(),
            account_id: s.account_id.0.to_string(),
            wake_at: s.wake_at,
            time_zone: s.time_zone.clone(),
            state: match s.state {
                SnoozeState::Snoozed => SnoozeStateView::Snoozed,
                SnoozeState::Waking => SnoozeStateView::Waking,
                SnoozeState::Woken => SnoozeStateView::Woken,
                SnoozeState::Ended => SnoozeStateView::Ended,
            },
            origin_name: s.origin_name.clone(),
            woke_because: s.woke_because.map(|w| match w {
                WakeReason::Time => WakeReasonView::Time,
                WakeReason::ByHand => WakeReasonView::ByHand,
                WakeReason::NewReply => WakeReasonView::NewReply,
            }),
            woke_at: s.woke_at,
            back_in_folder_id: s.back_in.map(|f| f.0.to_string()),
            message_ids: s.messages.iter().map(|m| m.0.to_string()).collect(),
            conversation_id: s.conversation.map(|c| c.0.to_string()),
            subject: s.subject.clone(),
            from: s
                .from
                .as_ref()
                .and_then(|f| addresses(std::slice::from_ref(f)).into_iter().next()),
            count: s.count,
            folder_missing: s.folder_missing,
        }
    }
}

/// The server's `SnoozedListView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnoozedListView {
    pub items: Vec<SnoozedView>,
    pub paused_by_administrator: bool,
}

/// The server's `SnoozeRequest`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozeRequest {
    #[serde(default)]
    pub message_ids: Vec<i64>,
    #[serde(default)]
    pub conversation_ids: Vec<i64>,
    pub wake_at: i64,
    #[serde(default)]
    pub time_zone: String,
}

/// `{ folderId, request }`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozeArgs {
    pub folder_id: i64,
    pub request: SnoozeRequest,
}

/// The server's `SnoozeReportView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnoozeReportView {
    pub snoozed: Vec<SnoozedView>,
    pub failed: Vec<String>,
}

/// `{ snoozeId }`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozeIdArgs {
    pub snooze_id: i64,
}

/// The server's `SnoozeTimeRequest`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozeTimeRequest {
    pub wake_at: i64,
    #[serde(default)]
    pub time_zone: String,
}

/// `{ snoozeId, request }`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozeTimeArgs {
    pub snooze_id: i64,
    pub request: SnoozeTimeRequest,
}

/// The server's `WakeReportView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeReportView {
    pub item: SnoozedView,
    pub to_inbox_instead: bool,
}

impl From<&WakeReport> for WakeReportView {
    fn from(w: &WakeReport) -> Self {
        Self {
            item: (&w.item).into(),
            to_inbox_instead: w.to_inbox_instead,
        }
    }
}

/// The server's `SnoozedFolderView`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnoozedFolderView {
    pub folder_id: Option<String>,
    pub suggested_folder_id: Option<String>,
}

impl From<&wemailit_core::SnoozedFolder> for SnoozedFolderView {
    fn from(f: &wemailit_core::SnoozedFolder) -> Self {
        Self {
            folder_id: f.folder.map(|x| x.0.to_string()),
            suggested_folder_id: f.suggested.map(|x| x.0.to_string()),
        }
    }
}

/// The server's `SnoozedFolderRequest`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozedFolderRequest {
    #[serde(default)]
    pub create: bool,
    #[serde(default)]
    pub folder_id: Option<i64>,
}

/// `{ accountId, request }`.
#[allow(missing_docs)] // the server's fields, described there
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetSnoozedFolderArgs {
    pub account_id: i64,
    pub request: SnoozedFolderRequest,
}

// --------------------------------------------------------------- errors

/// The server's `later_error`.
fn later_error(err: &MailError, time_field: &str) -> CommandError {
    match (err.code, err.field) {
        (MailCode::InvalidInput, Some("time")) => {
            CommandError::problem(time_field, "out_of_range", &err.message)
        }
        (MailCode::InvalidInput, Some("snoozed_folder")) => {
            CommandError::problem("snoozedFolder", "required", &err.message)
        }
        (MailCode::InvalidInput, Some("folder")) => {
            CommandError::problem("folderId", "not_allowed", &err.message)
        }
        (MailCode::TooLarge, _) if err.message.contains("At most 100") => {
            CommandError::problem(time_field, "too_many", &err.message)
        }
        (MailCode::InvalidInput, Some("may_send_twice")) => {
            CommandError::problem("maySendTwice", "confirm_required", &err.message)
        }
        _ => mail_error(err),
    }
}

// ------------------------------------------------------------- commands

/// Runs Send Later or Snooze command `name`.
///
/// # Errors
///
/// The command's error.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_scheduled" => to_json(scheduled(host, parse(args)?).await),
        "mail_schedule_send" => to_json(schedule_send(host, args).await),
        "mail_scheduled_pause" => to_json(pause(host, parse(args)?).await),
        "mail_scheduled_time" => to_json(reschedule(host, parse(args)?).await),
        "mail_scheduled_send_now" => to_json(send_now(host, parse(args)?).await),
        "mail_scheduled_keep" => to_json(keep(host, parse(args)?).await),
        "mail_snoozed" => to_json(snoozed(host, parse(args)?).await),
        "mail_snooze" => to_json(snooze(host, parse(args)?).await),
        "mail_snooze_time" => to_json(snooze_time(host, parse(args)?).await),
        "mail_snooze_wake" => to_json(wake(host, parse(args)?).await),
        "mail_snoozed_folder" => to_json(snoozed_folder(host, parse(args)?).await),
        "mail_set_snoozed_folder" => to_json(set_snoozed_folder(host, args).await),
        _ => Err(CommandError::not_found()),
    }
}

async fn scheduled(host: &MailHost, _: NoArgs) -> Result<ScheduledListView, CommandError> {
    let mail = host.mail()?;
    let items = mail.scheduled_sends().await.map_err(|e| mail_error(&e))?;
    let accounts = mail
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .map(|a| ScheduleAbilityView {
            account_id: a.id.0.to_string(),
            can_schedule: true,
            can_snooze: true,
            reason: None,
        })
        .collect();
    Ok(ScheduledListView {
        items: items.iter().map(Into::into).collect(),
        accounts,
        paused_by_administrator: false,
    })
}

async fn schedule_send(host: &MailHost, args: Value) -> Result<ScheduleSavedView, CommandError> {
    host.hit_drafts()?;
    let mail = host.mail()?;
    let account = checked_account(host, &args).await?;
    let slot = host.action_slot()?;
    let args: ScheduleArgs = parse(args)?;
    let limits = host.engine()?.limits().clone();
    let ScheduleRequest {
        draft,
        send_at,
        time_zone,
        may_send_twice,
    } = args.request;
    let PreparedSave {
        draft,
        has_link,
        draft_id,
        manual: _,
    } = prepare_save(&mail, &account, draft, &limits).await?;
    let account_id = account.id;
    let guard = host.in_flight().start();
    let task = tokio::spawn(async move {
        let _slot = slot;
        let _guard = guard;
        mail.schedule_send(
            account_id,
            draft_id,
            draft,
            send_at,
            time_zone,
            SCOPE.into(),
            may_send_twice,
        )
        .await
    });
    match task.await {
        Ok(Ok(s)) => Ok(ScheduleSavedView {
            item: (&s.item).into(),
            saved: s.saved.into(),
        }),
        Ok(Err(e))
            if e.field == Some("time")
                || e.field == Some("may_send_twice")
                || e.message.contains("At most 100") =>
        {
            Err(later_error(&e, "sendAt"))
        }
        Ok(Err(e)) => Err(save_error(&e, has_link, &limits)),
        Err(_) => Err(CommandError::internal()),
    }
}

async fn pause(host: &MailHost, args: ScheduledArgs) -> Result<ScheduledView, CommandError> {
    host.hit_action()?;
    let id = id(args.scheduled_id)?;
    host.mail()?
        .pause_scheduled(id)
        .await
        .map(|i| (&i).into())
        .map_err(|e| mail_error(&e))
}

async fn reschedule(
    host: &MailHost,
    args: ScheduleTimeArgs,
) -> Result<ScheduledView, CommandError> {
    host.hit_drafts()?;
    let id = id(args.scheduled_id)?;
    let mail = host.mail()?;
    let _slot = host.action_slot()?;
    mail.reschedule_send(
        id,
        args.request.send_at,
        args.request.time_zone,
        SCOPE.into(),
        args.request.may_send_twice,
    )
    .await
    .map(|i| (&i).into())
    .map_err(|e| later_error(&e, "sendAt"))
}

async fn keep(host: &MailHost, args: ScheduledArgs) -> Result<ScheduledView, CommandError> {
    host.hit_action()?;
    let id = id(args.scheduled_id)?;
    let mail = host.mail()?;
    let _slot = host.action_slot()?;
    mail.keep_scheduled_as_draft(id)
        .await
        .map(|i| (&i).into())
        .map_err(|e| mail_error(&e))
}

/// The sending limits for every recipient of a scheduled copy, asked right
/// before it goes (as the server's).
fn budget(host: &MailHost) -> SendBudget {
    let host = host.clone();
    std::sync::Arc::new(move |n| host.check_send_budget(n).is_ok())
}

async fn send_now(host: &MailHost, args: SendNowArgs) -> Result<ScheduledRunView, CommandError> {
    host.hit_action()?;
    let id = id(args.scheduled_id)?;
    let twice = args.may_send_twice;
    let mail = host.mail()?;
    host.check_send_budget(1)?;
    let slot = host.send_slot()?;
    let guard = host.in_flight().start();
    let budget = budget(host);
    let task = tokio::spawn(async move {
        let _slot = slot;
        let _guard = guard;
        mail.send_scheduled_now(id, twice, Some(budget)).await
    });
    let run = match task.await {
        Ok(r) => r.map_err(|e| later_error(&e, "sendAt"))?,
        Err(_) => return Err(CommandError::internal()),
    };
    match run {
        ScheduledRun::Sent { item, recipients } => {
            host.count_send(recipients);
            Ok(ScheduledRunView {
                outcome: RunOutcomeView::Sent,
                item: (&item).into(),
            })
        }
        ScheduledRun::NotSent { item } => Ok(ScheduledRunView {
            outcome: RunOutcomeView::NotSent,
            item: (&item).into(),
        }),
        ScheduledRun::NotDue => Err(CommandError::not_found()),
    }
}

async fn snoozed(host: &MailHost, _: NoArgs) -> Result<SnoozedListView, CommandError> {
    let items = host
        .mail()?
        .snoozed_items()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(SnoozedListView {
        items: items.iter().map(Into::into).collect(),
        paused_by_administrator: false,
    })
}

async fn snooze(host: &MailHost, args: SnoozeArgs) -> Result<SnoozeReportView, CommandError> {
    host.hit_action()?;
    let mail = host.mail()?;
    // The folder is the owner's (else `404`), as on the server.
    let folder = own_folder(&mail, args.folder_id).await?;
    let request = args.request;
    let max = host.engine()?.limits().max_action_messages;
    let selection = selection(folder, &request.message_ids, &request.conversation_ids, max)?;
    let _slot = host.action_slot()?;
    match mail
        .snooze_messages(selection, request.wake_at, request.time_zone, SCOPE.into())
        .await
    {
        Ok(report) => Ok(SnoozeReportView {
            snoozed: report.snoozed.iter().map(Into::into).collect(),
            failed: report.failed.iter().map(|m| m.0.to_string()).collect(),
        }),
        Err(e) if e.code == MailCode::InvalidInput || e.message.contains("At most 100") => {
            Err(later_error(&e, "wakeAt"))
        }
        Err(e) => Err(action_error(&e)),
    }
}

async fn snooze_time(host: &MailHost, args: SnoozeTimeArgs) -> Result<SnoozedView, CommandError> {
    host.hit_action()?;
    let id = id(args.snooze_id)?;
    host.mail()?
        .change_snooze_time(id, args.request.wake_at, args.request.time_zone)
        .await
        .map(|i| (&i).into())
        .map_err(|e| later_error(&e, "wakeAt"))
}

async fn wake(host: &MailHost, args: SnoozeIdArgs) -> Result<WakeReportView, CommandError> {
    host.hit_action()?;
    let id = id(args.snooze_id)?;
    let mail = host.mail()?;
    let _slot = host.action_slot()?;
    match mail.wake_snoozed(id).await {
        Ok(w) => Ok((&w).into()),
        Err(e) if e.code == MailCode::NotFound => Err(CommandError::not_found()),
        Err(e) => Err(action_error(&e)),
    }
}

async fn snoozed_folder(
    host: &MailHost,
    args: AccountArgs,
) -> Result<SnoozedFolderView, CommandError> {
    let account = AccountId(id(args.account_id)?);
    host.mail()?
        .snoozed_folder(account)
        .await
        .map(|f| (&f).into())
        .map_err(|e| mail_error(&e))
}

async fn set_snoozed_folder(
    host: &MailHost,
    args: Value,
) -> Result<SnoozedFolderView, CommandError> {
    host.hit_action()?;
    let parsed: SetSnoozedFolderArgs = parse(args.clone())?;
    host.mail()?;
    let account = checked_account(host, &args).await?;
    let args = parsed;
    let choice = match (args.request.create, args.request.folder_id) {
        (true, None) => SnoozedFolderChoice::Create,
        (false, Some(raw)) => SnoozedFolderChoice::Choose(FolderId(id(raw)?)),
        _ => {
            return Err(CommandError::problem(
                "folderId",
                "required",
                "Give either create or folderId.",
            ))
        }
    };
    let mail = host.mail()?;
    let _slot = host.action_slot()?;
    match mail.set_snoozed_folder(account.id, choice).await {
        Ok(f) => Ok((&f).into()),
        Err(e) if e.code == MailCode::InvalidInput => Err(CommandError::problem(
            "folderId",
            "not_allowed",
            "Snoozed mail cannot be kept in that folder.",
        )),
        Err(e) => Err(action_error(&e)),
    }
}

// ------------------------------------------------------------ scheduler

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The longest one snooze wake may take in the desktop's scheduler, below
/// the 15-minute stale rule of a wake.
const WAKE_LIMIT: std::time::Duration = std::time::Duration::from_mins(12);

/// One round of the desktop's scheduler (see the module docs): sends the
/// due scheduled messages of this computer's owner, wakes the due snoozes,
/// and with `replies` brings back the snoozes that got a new reply.
/// Nothing while the app is locked.
pub async fn run_once(host: &MailHost, replies: bool) {
    if host.is_locked() {
        return;
    }
    let (Ok(engine), Ok(mail)) = (host.engine(), host.mail()) else {
        return;
    };
    let local = OwnerId::local();
    let now = unix_now();
    if let Ok(stale) = engine.stale_scheduled(now).await {
        for item in stale.into_iter().filter(|i| i.owner == local) {
            let _ = mail.release_stale_send(item.id).await;
        }
    }
    match engine.due_scheduled(now, 50).await {
        Ok(due) => {
            for item in due.into_iter().filter(|i| i.owner == local) {
                let run = mail
                    .run_scheduled_send(
                        item.id,
                        HostCheck::Allowed,
                        Some(SendChecks::budget(budget(host))),
                    )
                    .await;
                match run {
                    Ok(ScheduledRun::Sent { recipients, .. }) => host.count_send(recipients),
                    Ok(_) => {}
                    Err(err) => tracing::info!(
                        code = err.code.as_str(),
                        item = item.id,
                        "a scheduled send failed"
                    ),
                }
            }
        }
        Err(err) => tracing::warn!(error = %err, "cannot list due scheduled messages"),
    }
    if let Ok(due) = engine.due_snoozes(now, 50).await {
        for item in due.into_iter().filter(|i| i.owner == local) {
            // Within a time limit, below the stale rule for `waking`
            // (re-review N7): a second wake only repeats the same move.
            match tokio::time::timeout(WAKE_LIMIT, mail.run_snooze_wake(item.id)).await {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    tracing::info!(code = err.code.as_str(), "a snooze was not woken now");
                }
                Err(_) => tracing::info!(item = item.id, "a snooze wake took too long"),
            }
        }
    }
    if replies {
        if let Err(err) = mail.wake_for_replies().await {
            tracing::info!(code = err.code.as_str(), "new replies not checked now");
        }
    }
}

/// Starts the scheduler on `runtime` (D9: only while the app runs).
pub fn spawn_scheduler(
    host: MailHost,
    runtime: &tokio::runtime::Handle,
) -> tokio::task::JoinHandle<()> {
    runtime.spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut n: u32 = 0;
        loop {
            tick.tick().await;
            run_once(&host, n.is_multiple_of(REPLY_EVERY)).await;
            n = n.wrapping_add(1);
        }
    })
}
