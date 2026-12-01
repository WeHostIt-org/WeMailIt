//! Administration · People and Administration · Devices.
//!
//! - `GET /admin/people`: everyone, how they sign in, their Mailcow mailbox,
//!   linked desktop apps, last activity and status, plus the Mailcow status
//!   card and (when Mailcow can be read) the mailboxes without an account.
//! - `GET /admin/people/{userId}`: one person's panel.
//! - `POST /admin/people`: Add Person from a Mailcow mailbox.
//! - `POST /admin/people/{userId}/block` and `.../unblock`: Block Person and
//!   Unblock. Nobody is ever deleted: blocking sets `users.disabled`.
//! - `POST /admin/people/{userId}/mailcow/block` and `.../mailcow/allow`: Try
//!   Again: Block In Mailcow, and Allow Sign-In In Mailcow Again.
//! - `GET /admin/devices` and `POST /admin/devices/{deviceId}/lock`, `unlock`,
//!   `unlink`: linked desktop apps. Lock and Unlink take effect at the app's
//!   next check-in; nothing is deleted.
//!
//! # Rules (enforced here, inside one write transaction each)
//!
//! - Administrators only (the route class), never from a recovery sign-in,
//!   for reading as for changing.
//! - An administrator cannot block themselves, and the last administrator who
//!   can sign in cannot be blocked: checked inside [`store::write_tx`], which
//!   serialises every writer, so two administrators blocking each other at
//!   once leave one of them able to sign in.
//! - Block, Unblock and the Mailcow changes need a fresh "Confirm It Is You"
//!   when the administrator has two-step verification on (decision 9).
//! - Blocking ends every session (web, Mailbox Login, single sign-on), refuses
//!   every sign-in method from the next request on, and makes every linked
//!   desktop app lock at its next check-in.
//! - The Mailcow block is asked only when Mailcow allows changes (or did not
//!   answer the last check), after WeMailIt's own block is committed, and its
//!   outcome is recorded in a second audit row: the audit log is append-only.
//!   The first transaction already records the Mailcow step as pending
//!   ("asked, outcome not known"), so a request cut off before the outcome is
//!   written leaves that, never a silent "unchanged"; Mailcow not answering in
//!   time is recorded the same way (`person.mailcow_block_unknown`), not as
//!   failed. Only failure classes are stored, never Mailcow's text.
//! - Blocking drops mailbox passwords waiting in memory for the person's
//!   pending sign-ins at once (the trigger deleted those sign-ins).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_sql::Conn;

use super::admin::{audit_admin, new_public_id};
use super::auth::CurrentSession;
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::extract::{ApiJson, ClientIp};
use crate::mailcow_control::{self as mc, MailcowFailure, MailcowState};
use crate::settings::{is_ascii_email, normalize_email, FieldError};
use crate::store::people::{self as pp, DeviceRow, MailcowSignIn, PersonRow};
use crate::store::{self, Role, SessionKind};
use crate::AppState;

/// How often a linked desktop app checks in (seconds).
pub const CHECK_IN_SECONDS: i64 = 5 * 60;
/// How long a linked desktop app works without reaching the server (seconds).
pub const OFFLINE_LIMIT_SECONDS: i64 = 7 * 24 * 3600;
/// How long before that limit the app starts counting down (seconds).
pub const OFFLINE_WARNING_SECONDS: i64 = 3 * 24 * 3600;
/// After this long without a check-in a device shows "Not Seen For N Days".
pub const NOT_SEEN_AFTER_SECONDS: i64 = 24 * 3600;

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// What WeMailIt can do in Mailcow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailcowStateView {
    /// Mailcow control is not set up.
    NotSetUp,
    /// Mailboxes can be read; sign-in cannot be blocked.
    ReadOnly,
    /// Mailboxes can be read and sign-in blocked or allowed.
    ChangesAllowed,
    /// Set up, but Mailcow did not answer the last check.
    NotAnswering,
}

impl From<MailcowState> for MailcowStateView {
    fn from(s: MailcowState) -> Self {
        match s {
            MailcowState::NotSetUp => Self::NotSetUp,
            MailcowState::ReadOnly => Self::ReadOnly,
            MailcowState::ChangesAllowed => Self::ChangesAllowed,
            MailcowState::NotAnswering => Self::NotAnswering,
        }
    }
}

/// The Mailcow status card.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailcowStatusView {
    /// What WeMailIt can do.
    pub state: MailcowStateView,
    /// When Mailcow was last checked, if ever.
    pub checked_at: Option<i64>,
    /// Block Person may offer "Block Sign-In To The Mailbox In Mailcow"
    /// (changes allowed, or not answering: then it tries and reports).
    pub can_block: bool,
}

/// A way a person can sign in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SignInMethodView {
    /// A WeMailIt password.
    WemailitPassword,
    /// Their mailbox password (Mailbox Login).
    MailAccount,
    /// A single sign-on provider.
    SingleSignOn,
}

/// The Mailcow Mailbox column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailboxView {
    /// Their mailbox is linked (a mail password is stored).
    Linked,
    /// No mailbox is linked.
    NotLinked,
    /// Mailcow has no mailbox with their address.
    NoSuchMailbox,
    /// Sign-in to their mailbox is blocked in Mailcow.
    SignInBlocked,
    /// Blocking in Mailcow was asked and did not happen.
    BlockFailed,
    /// Allowing again in Mailcow was asked and did not happen.
    AllowFailed,
    /// Mailcow cannot be read, so whether it is blocked is not known.
    Unknown,
}

/// Active or blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PersonStatus {
    /// Can sign in.
    Active,
    /// WeMailIt sign-in is blocked.
    Blocked,
}

/// One row of the People table.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonSummary {
    /// Person id.
    pub id: String,
    /// Full name.
    pub name: String,
    /// Address (lower case).
    pub email: String,
    /// Role.
    pub role: Role,
    /// How they sign in.
    pub signs_in_with: Vec<SignInMethodView>,
    /// Two-step verification is on.
    pub two_step_enabled: bool,
    /// The Mailcow Mailbox column.
    pub mailbox: MailboxView,
    /// Linked desktop apps.
    pub devices: i64,
    /// Last sign-in or activity of a session.
    pub last_active_at: Option<i64>,
    /// Active or blocked.
    pub status: PersonStatus,
}

/// A Mailcow mailbox with no WeMailIt account.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrphanMailbox {
    /// Its address.
    pub address: String,
    /// Its name in Mailcow.
    pub name: String,
    /// When it was made in Mailcow, if known.
    pub created_at: Option<i64>,
}

/// What Sync With Mailcow found.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailcowSync {
    /// When Mailcow was read.
    pub read_at: i64,
    /// How many mailboxes Mailcow has.
    pub mailboxes: usize,
    /// Mailboxes without a WeMailIt account.
    pub without_account: Vec<OrphanMailbox>,
}

/// `GET /admin/people`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PeopleResponse {
    /// The Mailcow status card.
    pub mailcow: MailcowStatusView,
    /// Everyone, administrators first.
    pub people: Vec<PersonSummary>,
    /// Sync With Mailcow (only when Mailcow could be read).
    pub sync: Option<MailcowSync>,
    /// The signed-in administrator's id (they cannot block themselves).
    pub you: String,
}

/// A web session in a person's panel (no token, no address).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonSessionView {
    /// Browser label.
    pub label: String,
    /// How it signed in.
    pub method: super::auth::SessionMethod,
    /// Last activity.
    pub last_seen_at: i64,
}

/// An entry of a person's Recent Activity.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActivityView {
    /// When.
    pub at: i64,
    /// Who did it (an address, or `system`).
    pub actor: String,
    /// What: the audit log action. Only these are shown in a person's panel.
    pub action: ActivityAction,
    /// Whether the person of the panel did it (`by_them`) or it was done to them by
    /// someone else (`to_them`). An entry they did to themselves is `by_them`.
    pub role: ActivityRole,
    /// The other person, when `by_them` names someone else (for example whom they
    /// blocked); otherwise null.
    pub target: Option<String>,
}

/// The audit actions shown in Recent Activity (`store::people::PANEL_ACTIONS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[allow(missing_docs)]
pub enum ActivityAction {
    #[serde(rename = "person.added")]
    PersonAdded,
    #[serde(rename = "person.blocked")]
    PersonBlocked,
    #[serde(rename = "person.unblocked")]
    PersonUnblocked,
    #[serde(rename = "person.mailcow_blocked")]
    MailcowBlocked,
    #[serde(rename = "person.mailcow_block_failed")]
    MailcowBlockFailed,
    #[serde(rename = "person.mailcow_block_unknown")]
    MailcowBlockUnknown,
    #[serde(rename = "person.mailcow_allowed")]
    MailcowAllowed,
    #[serde(rename = "person.mailcow_allow_failed")]
    MailcowAllowFailed,
    #[serde(rename = "person.mailcow_allow_unknown")]
    MailcowAllowUnknown,
    #[serde(rename = "device.linked")]
    DeviceLinked,
    #[serde(rename = "device.signed_in_again")]
    DeviceSignedInAgain,
    #[serde(rename = "device.link_approved")]
    DeviceLinkApproved,
    #[serde(rename = "device.link_cancelled")]
    DeviceLinkCancelled,
    #[serde(rename = "device.link_cancelled_wrong_codes")]
    DeviceLinkCancelledWrongCodes,
    #[serde(rename = "device.locked")]
    DeviceLocked,
    #[serde(rename = "device.unlocked")]
    DeviceUnlocked,
    #[serde(rename = "device.unlinked")]
    DeviceUnlinked,
    #[serde(rename = "device.unlink_delivered")]
    DeviceUnlinkDelivered,
    #[serde(rename = "device.checked_in_after_lock")]
    DeviceCheckedInAfterLock,
    #[serde(rename = "auth.signed_in")]
    SignedIn,
    #[serde(rename = "two_step.turned_on")]
    TwoStepTurnedOn,
    #[serde(rename = "two_step.turned_off")]
    TwoStepTurnedOff,
    #[serde(rename = "two_step.reset")]
    TwoStepReset,
}

impl ActivityAction {
    /// The variant for an audit action, or None for one the panel does not show.
    #[must_use]
    pub fn parse(action: &str) -> Option<Self> {
        Some(match action {
            "person.added" => Self::PersonAdded,
            "person.blocked" => Self::PersonBlocked,
            "person.unblocked" => Self::PersonUnblocked,
            "person.mailcow_blocked" => Self::MailcowBlocked,
            "person.mailcow_block_failed" => Self::MailcowBlockFailed,
            "person.mailcow_block_unknown" => Self::MailcowBlockUnknown,
            "person.mailcow_allowed" => Self::MailcowAllowed,
            "person.mailcow_allow_failed" => Self::MailcowAllowFailed,
            "person.mailcow_allow_unknown" => Self::MailcowAllowUnknown,
            "device.linked" => Self::DeviceLinked,
            "device.signed_in_again" => Self::DeviceSignedInAgain,
            "device.link_approved" => Self::DeviceLinkApproved,
            "device.link_cancelled" => Self::DeviceLinkCancelled,
            "device.link_cancelled_wrong_codes" => Self::DeviceLinkCancelledWrongCodes,
            "device.locked" => Self::DeviceLocked,
            "device.unlocked" => Self::DeviceUnlocked,
            "device.unlinked" => Self::DeviceUnlinked,
            "device.unlink_delivered" => Self::DeviceUnlinkDelivered,
            "device.checked_in_after_lock" => Self::DeviceCheckedInAfterLock,
            "auth.signed_in" => Self::SignedIn,
            "two_step.turned_on" => Self::TwoStepTurnedOn,
            "two_step.turned_off" => Self::TwoStepTurnedOff,
            "two_step.reset" => Self::TwoStepReset,
            _ => return None,
        })
    }
}

/// Whether the panel's person did it or had it done to them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActivityRole {
    /// They did it.
    ByThem,
    /// Someone else (or the system) did it to them.
    ToThem,
}

/// What WeMailIt last did to the mailbox sign-in in Mailcow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailcowSignInView {
    /// Nothing (or allowed again).
    Unchanged,
    /// Blocked.
    Blocked,
    /// Blocking failed.
    BlockFailed,
    /// Allowing again failed: it may still be blocked.
    AllowFailed,
    /// Blocking was asked; whether Mailcow did it is not known (the request
    /// was cut off, or Mailcow did not answer in time). Check and try again.
    BlockPending,
    /// Allowing again was asked; whether Mailcow did it is not known.
    AllowPending,
}

impl From<MailcowSignIn> for MailcowSignInView {
    fn from(s: MailcowSignIn) -> Self {
        match s {
            MailcowSignIn::Unchanged => Self::Unchanged,
            MailcowSignIn::Blocked => Self::Blocked,
            MailcowSignIn::BlockFailed => Self::BlockFailed,
            MailcowSignIn::AllowFailed => Self::AllowFailed,
            MailcowSignIn::BlockPending => Self::BlockPending,
            MailcowSignIn::AllowPending => Self::AllowPending,
        }
    }
}

/// Why a Mailcow change did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailcowFailureView {
    /// Mailcow control is not set up.
    NotSetUp,
    /// Mailcow is set up read-only.
    ReadOnly,
    /// Mailcow did not answer.
    NotAnswering,
    /// Mailcow refused the change.
    Refused,
    /// Mailcow has no such mailbox.
    NoSuchMailbox,
}

impl From<MailcowFailure> for MailcowFailureView {
    fn from(f: MailcowFailure) -> Self {
        match f {
            MailcowFailure::NotSetUp => Self::NotSetUp,
            MailcowFailure::ReadOnly => Self::ReadOnly,
            MailcowFailure::NotAnswering => Self::NotAnswering,
            MailcowFailure::Refused => Self::Refused,
            MailcowFailure::NoSuchMailbox => Self::NoSuchMailbox,
        }
    }
}

fn failure_from_str(s: &str) -> Option<MailcowFailureView> {
    Some(match s {
        "not_set_up" => MailcowFailureView::NotSetUp,
        "read_only" => MailcowFailureView::ReadOnly,
        "not_answering" => MailcowFailureView::NotAnswering,
        "refused" => MailcowFailureView::Refused,
        "no_such_mailbox" => MailcowFailureView::NoSuchMailbox,
        _ => return None,
    })
}

/// One person's panel.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonDetail {
    /// The row.
    pub person: PersonSummary,
    /// This is the signed-in administrator.
    pub is_you: bool,
    /// A mail password is stored for them.
    pub mail_password_saved: bool,
    /// When WeMailIt sign-in was blocked, if it is.
    pub blocked_at: Option<i64>,
    /// Who blocked it.
    pub blocked_by: Option<String>,
    /// What WeMailIt last did in Mailcow.
    pub mailcow_sign_in: MailcowSignInView,
    /// Why the last Mailcow change failed.
    pub mailcow_failure: Option<MailcowFailureView>,
    /// When it last changed.
    pub mailcow_changed_at: Option<i64>,
    /// Live web sessions.
    pub sessions: Vec<PersonSessionView>,
    /// Linked desktop apps.
    pub devices: Vec<DeviceView>,
    /// Recent Activity (newest first).
    pub activity: Vec<ActivityView>,
    /// Why Block Person is not offered, if it is not (yourself, the last
    /// administrator).
    pub block_refusal: Option<String>,
}

/// `GET /admin/people/{userId}` and the answers of the changes.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonResponse {
    /// The Mailcow status card.
    pub mailcow: MailcowStatusView,
    /// The panel.
    pub detail: PersonDetail,
}

/// Where a linked desktop app stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeviceStatus {
    /// Checks in and works.
    Active,
    /// Has not checked in for a day or more (see `lastCheckInAt`).
    NotSeen,
    /// Locked by an administrator; locks at its next check-in.
    LockPending,
    /// Locked by an administrator and told so.
    Locked,
    /// Its person is blocked: it locks (or has locked) at its next check-in.
    PersonBlocked,
    /// Its person was blocked and allowed again: it opens after they sign in
    /// again in the app.
    SignInRequired,
    /// Unlinked by an administrator; returns to standalone use at its next
    /// check-in.
    UnlinkPending,
}

/// A device's person.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DevicePerson {
    /// Person id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Address.
    pub email: String,
    /// Their WeMailIt sign-in is blocked.
    pub blocked: bool,
}

/// A linked desktop app.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    /// Device id.
    pub id: String,
    /// Computer name.
    pub name: String,
    /// Operating system.
    pub platform: String,
    /// App version.
    pub app_version: String,
    /// When it was linked.
    pub linked_at: i64,
    /// Last check-in.
    pub last_check_in_at: Option<i64>,
    /// How many mail accounts it has (never which).
    pub mail_accounts: i64,
    /// Where it stands.
    pub status: DeviceStatus,
    /// Its person.
    pub person: DevicePerson,
}

/// Where a device stands now.
pub fn device_status(d: &DeviceRow, now: i64) -> DeviceStatus {
    if d.unlink_requested_at.is_some() {
        DeviceStatus::UnlinkPending
    } else if d.person_blocked {
        DeviceStatus::PersonBlocked
    } else if d.locked_at.is_some() && d.lock_seen_at.is_some() {
        DeviceStatus::Locked
    } else if d.locked_at.is_some() {
        DeviceStatus::LockPending
    } else if d.sign_in_required {
        DeviceStatus::SignInRequired
    } else if d
        .last_check_in_at
        .is_none_or(|t| now - t >= NOT_SEEN_AFTER_SECONDS)
    {
        DeviceStatus::NotSeen
    } else {
        DeviceStatus::Active
    }
}

/// The API view of a device.
pub fn device_view(d: &DeviceRow, now: i64) -> DeviceView {
    DeviceView {
        id: d.public_id.clone(),
        name: d.name.clone(),
        platform: d.platform.clone(),
        app_version: d.app_version.clone(),
        linked_at: d.linked_at,
        last_check_in_at: d.last_check_in_at,
        mail_accounts: d.mail_accounts,
        status: device_status(d, now),
        person: DevicePerson {
            id: d.person_id.clone(),
            name: d.person_name.clone(),
            email: d.person_email.clone(),
            blocked: d.person_blocked,
        },
    }
}

/// `GET /admin/devices` and the answers of Lock, Unlock and Unlink.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DevicesResponse {
    /// Every linked desktop app.
    pub devices: Vec<DeviceView>,
    /// How often apps check in (seconds).
    pub check_in_seconds: i64,
    /// How long an app works without reaching the server (seconds).
    pub offline_limit_seconds: i64,
}

// ---------------------------------------------------------------------------
// Building the views
// ---------------------------------------------------------------------------

/// What the page knows of Mailcow for one request.
struct MailcowView {
    status: MailcowStatusView,
    /// Lower-case addresses Mailcow has, and which are blocked there, when read.
    mailboxes: Option<mc::MailcowMailboxes>,
}

async fn mailcow_view(state: &AppState, read: bool) -> MailcowView {
    let status = mc::status(state.mailcow()).await;
    let mailboxes = if read && status.state.can_read() {
        mc::mailboxes(state.mailcow()).await.ok()
    } else {
        None
    };
    MailcowView {
        status: status_view(status),
        mailboxes,
    }
}

fn status_view(s: mc::MailcowStatus) -> MailcowStatusView {
    MailcowStatusView {
        state: s.state.into(),
        checked_at: s.checked_at,
        can_block: can_block(s.state),
    }
}

fn can_block(s: MailcowState) -> bool {
    matches!(s, MailcowState::ChangesAllowed | MailcowState::NotAnswering)
}

fn summary(p: &PersonRow, mailboxes: Option<&mc::MailcowMailboxes>) -> PersonSummary {
    let mut how = Vec::new();
    if p.has_password {
        how.push(SignInMethodView::WemailitPassword);
    }
    if p.origin.as_deref() == Some(store::ORIGIN_MAILBOX_LOGIN) || p.mail_password_saved {
        how.push(SignInMethodView::MailAccount);
    }
    if !p.sso_providers.is_empty() {
        how.push(SignInMethodView::SingleSignOn);
    }
    let mailbox = match p.mailcow_sign_in {
        MailcowSignIn::BlockFailed => MailboxView::BlockFailed,
        MailcowSignIn::AllowFailed => MailboxView::AllowFailed,
        _ => match mailboxes {
            Some(list) => match list.mailboxes.iter().find(|m| m.address == p.user.email) {
                None => MailboxView::NoSuchMailbox,
                Some(m) if m.sign_in_blocked => MailboxView::SignInBlocked,
                Some(_) if p.mail_password_saved => MailboxView::Linked,
                Some(_) => MailboxView::NotLinked,
            },
            // What WeMailIt asked may be in force, and Mailcow cannot be read.
            None if matches!(
                p.mailcow_sign_in,
                MailcowSignIn::Blocked | MailcowSignIn::BlockPending | MailcowSignIn::AllowPending
            ) =>
            {
                MailboxView::Unknown
            }
            None if p.mail_password_saved => MailboxView::Linked,
            None => MailboxView::NotLinked,
        },
    };
    PersonSummary {
        id: p.user.public_id.clone(),
        name: p.user.name.clone(),
        email: p.user.email.clone(),
        role: p.user.role,
        signs_in_with: how,
        two_step_enabled: p.user.two_step_enabled,
        mailbox,
        devices: p.devices,
        last_active_at: p.last_active_at,
        status: if p.user.disabled {
            PersonStatus::Blocked
        } else {
            PersonStatus::Active
        },
    }
}

/// Why `target` cannot be blocked by `actor`, if they cannot.
fn block_refusal(
    conn: &Conn,
    actor_id: i64,
    target: &store::User,
) -> anyhow::Result<Option<String>> {
    if target.id == actor_id {
        return Ok(Some(
            "You cannot block yourself. Another administrator can.".to_owned(),
        ));
    }
    if pp::is_active_administrator(target) && pp::other_active_administrators(conn, target.id)? == 0
    {
        return Ok(Some(
            "This is the only administrator who can sign in, so they cannot be blocked.".to_owned(),
        ));
    }
    Ok(None)
}

fn person_detail(
    conn: &Conn,
    p: &PersonRow,
    you: i64,
    mailboxes: Option<&mc::MailcowMailboxes>,
    now: i64,
) -> anyhow::Result<PersonDetail> {
    let sessions = pp::web_sessions(conn, p.user.id, now)?
        .into_iter()
        .map(|s| PersonSessionView {
            label: s.label,
            method: super::auth::SessionMethod::of(&s.method),
            last_seen_at: s.last_seen_at,
        })
        .collect();
    let devices = pp::person_devices(conn, p.user.id)?
        .iter()
        .map(|d| device_view(d, now))
        .collect();
    let activity = pp::activity(conn, &p.user.email, 10)?
        .into_iter()
        .filter_map(|a| {
            let action = ActivityAction::parse(&a.action)?;
            let by_them = a.actor == p.user.email;
            let target = a.target.filter(|t| by_them && *t != p.user.email);
            Some(ActivityView {
                at: a.at,
                actor: a.actor,
                action,
                role: if by_them {
                    ActivityRole::ByThem
                } else {
                    ActivityRole::ToThem
                },
                target,
            })
        })
        .collect();
    let block_refusal = if p.user.disabled {
        None
    } else {
        block_refusal(conn, you, &p.user)?
    };
    Ok(PersonDetail {
        person: summary(p, mailboxes),
        is_you: p.user.id == you,
        mail_password_saved: p.mail_password_saved,
        blocked_at: p.blocked_at,
        blocked_by: p.blocked_by.clone(),
        mailcow_sign_in: p.mailcow_sign_in.into(),
        mailcow_failure: p.mailcow_failure.as_deref().and_then(failure_from_str),
        mailcow_changed_at: p.mailcow_changed_at,
        sessions,
        devices,
        activity,
        block_refusal,
    })
}

fn not_found(what: &str) -> AppError {
    AppError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        format!("No such {what}."),
    )
}

fn conflict(message: &str) -> AppError {
    AppError::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
}

/// Refuses the recovery sign-in, which is for getting back in, not for
/// administering people.
fn refuse_recovery(current: &CurrentSession) -> ApiResult<()> {
    if current.session.kind == SessionKind::Recovery {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "Sign in normally to do this. The recovery sign-in cannot see or change people or devices.",
        ));
    }
    Ok(())
}

/// Decision 9: a fresh "Confirm It Is You" when the administrator has
/// two-step verification on.
fn require_proof_if_two_step(current: &CurrentSession, now: i64) -> ApiResult<()> {
    if current.session.user.two_step_enabled {
        super::account::require_proof(current, now)?;
    }
    Ok(())
}

/// The actor, read again inside the write transaction: still an
/// administrator who can sign in (another administrator may have blocked or
/// demoted them a moment ago).
fn actor_still_administrator(conn: &Conn, current: &CurrentSession) -> anyhow::Result<bool> {
    Ok(pp::usable_person(conn, current.session.user.id)?
        .is_some_and(|u| pp::is_active_administrator(&u)))
}

fn no_longer_administrator() -> AppError {
    AppError::new(
        StatusCode::FORBIDDEN,
        ErrorCode::Forbidden,
        "Only administrators can do this.",
    )
}

async fn person_response(state: &AppState, you: i64, user_id: String) -> ApiResult<PersonResponse> {
    let view = mailcow_view(state, true).await;
    let now = state.clock().now();
    let mailboxes = view.mailboxes.clone();
    let detail = state
        .db()
        .call(move |c| {
            let Some(p) = pp::person(c, &user_id)? else {
                return Ok(None);
            };
            Ok(Some(person_detail(c, &p, you, mailboxes.as_ref(), now)?))
        })
        .await?
        .ok_or_else(|| not_found("person"))?;
    Ok(PersonResponse {
        mailcow: view.status,
        detail,
    })
}

// ---------------------------------------------------------------------------
// People
// ---------------------------------------------------------------------------

/// Everyone who has a WeMailIt account, how they sign in, their Mailcow
/// mailbox, their linked desktop apps and whether they are blocked. With
/// Mailcow set up (read-only or changes allowed), also the mailboxes in
/// Mailcow without a WeMailIt account. Reading Mailcow never changes it.
#[utoipa::path(
    get,
    path = "/admin/people",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "The People page", body = PeopleResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in)", body = ApiError),
    )
)]
pub async fn people(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<PeopleResponse>> {
    refuse_recovery(&current)?;
    let view = mailcow_view(&state, true).await;
    let rows = state.db().call(|c| pp::people(c)).await?;
    let sync = view.mailboxes.as_ref().map(|list| {
        let known: std::collections::HashSet<&str> =
            rows.iter().map(|p| p.user.email.as_str()).collect();
        MailcowSync {
            read_at: list.read_at,
            mailboxes: list.mailboxes.len(),
            without_account: list
                .mailboxes
                .iter()
                .filter(|m| !known.contains(m.address.as_str()))
                .map(|m| OrphanMailbox {
                    address: m.address.clone(),
                    name: m.name.clone(),
                    created_at: m.created_at,
                })
                .collect(),
        }
    });
    let people = rows
        .iter()
        .map(|p| summary(p, view.mailboxes.as_ref()))
        .collect();
    Ok(Json(PeopleResponse {
        mailcow: view.status,
        people,
        sync,
        you: current.session.user.public_id.clone(),
    }))
}

/// One person's panel: sign-in methods, linked mailbox, web sessions, linked
/// desktop apps and recent activity from the audit log.
#[utoipa::path(
    get,
    path = "/admin/people/{userId}",
    tag = "admin",
    security(("session" = [])),
    params(("userId" = String, Path, description = "Person id from `GET /admin/people`")),
    responses(
        (status = 200, description = "The panel", body = PersonResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in)", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
    )
)]
pub async fn person(
    State(state): State<AppState>,
    current: CurrentSession,
    Path(user_id): Path<String>,
) -> ApiResult<Json<PersonResponse>> {
    refuse_recovery(&current)?;
    Ok(Json(
        person_response(&state, current.session.user.id, user_id).await?,
    ))
}

/// A person to add from a Mailcow mailbox.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddFromMailboxInput {
    /// The mailbox address (must exist in Mailcow).
    pub email: String,
    /// Their name. 1–100 characters.
    pub name: String,
}

fn field(field: &str, code: &str, message: &str) -> FieldError {
    FieldError {
        field: field.to_owned(),
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

/// Add Person from a Mailcow mailbox (decision 6): creates only the WeMailIt
/// account, role User, with no password. Nothing is sent to the person and
/// nothing changes in Mailcow; they link the mailbox by signing in with Mail
/// Account the first time. Needs Mailcow set up and a mailbox with that
/// address. Recorded as `person.added`.
#[utoipa::path(
    post,
    path = "/admin/people",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    request_body = AddFromMailboxInput,
    responses(
        (status = 201, description = "Added; their panel", body = PersonResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 409, description = "`conflict`: Mailcow cannot be read, it has no such mailbox, or someone already has this address", body = ApiError),
        (status = 422, description = "`validation_failed`", body = ApiError),
    )
)]
pub async fn add_person(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    ApiJson(body): ApiJson<AddFromMailboxInput>,
) -> ApiResult<(StatusCode, Json<PersonResponse>)> {
    refuse_recovery(&current)?;
    let mut fields = Vec::new();
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        fields.push(field("name", "required", "Enter a name."));
    } else if name.chars().count() > 100 {
        fields.push(field("name", "too_long", "Use at most 100 characters."));
    } else if name.chars().any(char::is_control) {
        fields.push(field("name", "invalid", "Remove control characters."));
    }
    let email = normalize_email(&body.email).filter(|e| is_ascii_email(e));
    if email.is_none() {
        fields.push(field(
            "email",
            "invalid",
            "Enter an email address like name@example.com.",
        ));
    }
    let (Some(email), true) = (email, fields.is_empty()) else {
        return Err(AppError::validation(fields));
    };
    let status = mc::status(state.mailcow()).await;
    if !status.state.can_read() {
        return Err(conflict(
            "Mailcow is not set up or not answering, so its mailboxes cannot be read.",
        ));
    }
    let list = mc::mailboxes(state.mailcow())
        .await
        .map_err(|_| conflict("Mailcow did not answer. Try again in a moment."))?;
    if !list.mailboxes.iter().any(|m| m.address == email) {
        return Err(conflict("Mailcow has no mailbox with this address."));
    }
    let now = state.clock().now();
    let public_id = new_public_id()?;
    let ip = ip.to_string();
    let added = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !actor_still_administrator(&tx, &current)? {
                return Ok(Err(no_longer_administrator()));
            }
            if pp::add_person_from_mailbox(&tx, &public_id, &email, &name, now)?.is_none() {
                return Ok(Err(conflict("Someone already has this address.")));
            }
            audit_admin(
                &tx,
                &current,
                &ip,
                "person.added",
                serde_json::json!({ "target": email, "targetId": public_id, "from": "mailcow" }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok((public_id, current.session.user.id)))
        })
        .await??;
    let res = person_response(&state, added.1, added.0).await?;
    Ok((StatusCode::CREATED, Json(res)))
}

/// Block Person.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BlockInput {
    /// Block WeMailIt sign-in: end every session now, refuse every sign-in
    /// method, lock linked desktop apps at their next check-in, stop
    /// background sync and remove the stored mail password.
    pub block_sign_in: bool,
    /// Also block sign-in to the mailbox in Mailcow (mail still arrives).
    /// Only when Mailcow allows changes (`canBlock`).
    pub block_mailcow: bool,
}

/// What a Mailcow change did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailcowOutcome {
    /// Not asked.
    NotAsked,
    /// Done.
    Done,
    /// Asked and not done (see `mailcowFailure`).
    Failed,
    /// Asked, and Mailcow did not answer in time: whether it was done is not
    /// known. Check the mailbox in Mailcow and try again.
    Unknown,
}

/// What Block Person did, for the Blocked toast and the Partly Done panel.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BlockOutcome {
    /// WeMailIt sign-in was blocked now (false: not asked, or already).
    pub signed_in_blocked: bool,
    /// Sessions ended.
    pub sessions_ended: i64,
    /// Linked desktop apps that lock at their next check-in.
    pub devices_locked: i64,
    /// Stored mail passwords removed.
    pub mail_passwords_deleted: i64,
    /// The Mailcow part.
    pub mailcow: MailcowOutcome,
    /// Why the Mailcow part failed.
    pub mailcow_failure: Option<MailcowFailureView>,
}

/// The answer of Block Person and of the Mailcow changes.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BlockResponse {
    /// What was done.
    pub outcome: BlockOutcome,
    /// The person afterwards.
    #[serde(flatten)]
    pub person: PersonResponse,
}

/// Checks done before anything changes: the person exists, is not you, and
/// (blocking sign-in) is not the last administrator who can sign in.
struct Target {
    id: i64,
    public_id: String,
    email: String,
}

/// The state to write, in the same transaction that decides to ask Mailcow,
/// before asking: if the request is cut off (the connection drops and the
/// handler is dropped) or the second write fails, "asked, outcome not known"
/// is what stays.
fn mailcow_pending(block: bool) -> MailcowSignIn {
    if block {
        MailcowSignIn::BlockPending
    } else {
        MailcowSignIn::AllowPending
    }
}

/// Asks Mailcow, then records what happened. The caller has already written
/// [`mailcow_pending`] for the person. Too slow ([`MailcowFailure::NotAnswering`])
/// is recorded as not known, never as failed: Mailcow may have done it.
async fn mailcow_change(
    state: &AppState,
    current: &CurrentSession,
    ip: &str,
    target: &Target,
    block: bool,
) -> ApiResult<(MailcowOutcome, Option<MailcowFailure>)> {
    let result = mc::set_sign_in_blocked(state.mailcow(), &target.email, block).await;
    let now = state.clock().now();
    let (stored, action, failure) = match (block, result) {
        (true, Ok(())) => (MailcowSignIn::Blocked, "person.mailcow_blocked", None),
        (true, Err(f @ MailcowFailure::NotAnswering)) => (
            MailcowSignIn::BlockPending,
            "person.mailcow_block_unknown",
            Some(f),
        ),
        (true, Err(f)) => (
            MailcowSignIn::BlockFailed,
            "person.mailcow_block_failed",
            Some(f),
        ),
        (false, Ok(())) => (MailcowSignIn::Unchanged, "person.mailcow_allowed", None),
        (false, Err(f @ MailcowFailure::NotAnswering)) => (
            MailcowSignIn::AllowPending,
            "person.mailcow_allow_unknown",
            Some(f),
        ),
        (false, Err(f)) => (
            MailcowSignIn::AllowFailed,
            "person.mailcow_allow_failed",
            Some(f),
        ),
    };
    let outcome = match stored {
        MailcowSignIn::BlockPending | MailcowSignIn::AllowPending => MailcowOutcome::Unknown,
        _ if failure.is_some() => MailcowOutcome::Failed,
        _ => MailcowOutcome::Done,
    };
    let (id, public_id, email) = (target.id, target.public_id.clone(), target.email.clone());
    let current = current.clone();
    let ip = ip.to_owned();
    state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            pp::set_mailcow_sign_in(&tx, id, stored, failure.map(MailcowFailure::as_str), now)?;
            audit_admin(
                &tx,
                &current,
                &ip,
                action,
                serde_json::json!({
                    "target": email,
                    "targetId": public_id,
                    "failure": failure.map(MailcowFailure::as_str),
                }),
                now,
            )?;
            Ok(tx.commit()?)
        })
        .await?;
    Ok((outcome, failure))
}

/// Refuses a Mailcow change Mailcow does not allow.
async fn require_mailcow_changes(state: &AppState) -> ApiResult<()> {
    let status = mc::status(state.mailcow()).await;
    match status.state {
        MailcowState::ChangesAllowed | MailcowState::NotAnswering => Ok(()),
        MailcowState::ReadOnly => Err(conflict(
            "Mailcow is set up read-only. An administrator can allow changes on Administration · Mailcow.",
        )),
        MailcowState::NotSetUp => Err(conflict("Mailcow is not set up.")),
    }
}

/// Block Person (decisions 7 to 12). Blocking WeMailIt sign-in ends every
/// session of the person now (web, Mailbox Login, single sign-on), refuses
/// every sign-in method from the next request on (the same answer as a wrong
/// password), stops background sync, removes the stored mail password, and
/// makes every linked desktop app lock at its next check-in. The person is
/// kept with all their data; nothing is deleted in Mailcow. With
/// `blockMailcow`, sign-in to the mailbox is then blocked in Mailcow too
/// (`active: 2`: mail still arrives; it is not instant, open sessions and
/// about five minutes of cached sign-in remain). Refused for yourself and for
/// the last administrator who can sign in. Needs a fresh "Confirm It Is You"
/// when you have two-step verification on. Recorded as `person.blocked`, and
/// the Mailcow outcome as `person.mailcow_blocked`,
/// `person.mailcow_block_failed`, or `person.mailcow_block_unknown` when
/// Mailcow did not answer in time (outcome `unknown`: it may have done it).
#[utoipa::path(
    post,
    path = "/admin/people/{userId}/block",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("userId" = String, Path, description = "Person id from `GET /admin/people`")),
    request_body = BlockInput,
    responses(
        (status = 200, description = "Blocked (see `outcome`: the Mailcow part may have failed)", body = BlockResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: yourself, the last administrator, Mailcow does not allow changes, or neither part asked", body = ApiError),
    )
)]
pub async fn block(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(user_id): Path<String>,
    ApiJson(body): ApiJson<BlockInput>,
) -> ApiResult<Json<BlockResponse>> {
    refuse_recovery(&current)?;
    let now = state.clock().now();
    require_proof_if_two_step(&current, now)?;
    if !body.block_sign_in && !body.block_mailcow {
        return Err(conflict("Choose what to block."));
    }
    if body.block_mailcow {
        require_mailcow_changes(&state).await?;
    }
    let ip = ip.to_string();
    let (cur, ip2) = (current.clone(), ip.clone());
    let (target, counts) = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !actor_still_administrator(&tx, &cur)? {
                return Ok(Err(no_longer_administrator()));
            }
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(not_found("person")));
            };
            if target.id == cur.session.user.id {
                return Ok(Err(conflict(
                    "You cannot block yourself. Another administrator can.",
                )));
            }
            let mut counts = pp::BlockCounts::default();
            if body.block_sign_in {
                if let Some(why) = block_refusal(&tx, cur.session.user.id, &target)? {
                    return Ok(Err(conflict(&why)));
                }
                counts = pp::block_sign_in(&tx, target.id, &cur.session.user.email, now)?;
            }
            if body.block_mailcow {
                pp::set_mailcow_sign_in(&tx, target.id, mailcow_pending(true), None, now)?;
            }
            audit_admin(
                &tx,
                &cur,
                &ip2,
                "person.blocked",
                serde_json::json!({
                    "target": target.email,
                    "targetId": target.public_id,
                    "wemailit": if !body.block_sign_in { "not_asked" }
                                else if counts.already { "already_blocked" }
                                else { "blocked" },
                    "sessionsEnded": counts.sessions_ended,
                    "devicesLocked": counts.devices_locked,
                    "mailPasswordsDeleted": counts.mail_passwords_deleted,
                    "mailcow": if body.block_mailcow { "asked" } else { "not_asked" },
                }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok((
                Target {
                    id: target.id,
                    public_id: target.public_id,
                    email: target.email,
                },
                counts,
            )))
        })
        .await??;
    if body.block_sign_in && !counts.already {
        // The trigger ended the person's pending sign-ins: drop the mailbox
        // passwords waiting in memory for them now, not at the next sweep.
        super::admin::drop_orphaned_mailbox_passwords(&state).await;
    }
    if counts.sessions_ended > 0 || counts.mail_passwords_deleted > 0 {
        tracing::info!(
            sessions_ended = counts.sessions_ended,
            devices_locked = counts.devices_locked,
            "a person was blocked"
        );
    }
    let (mailcow, failure) = if body.block_mailcow {
        mailcow_change(&state, &current, &ip, &target, true).await?
    } else {
        (MailcowOutcome::NotAsked, None)
    };
    let person = person_response(&state, current.session.user.id, target.public_id).await?;
    Ok(Json(BlockResponse {
        outcome: BlockOutcome {
            signed_in_blocked: body.block_sign_in && !counts.already,
            sessions_ended: counts.sessions_ended,
            devices_locked: counts.devices_locked,
            mail_passwords_deleted: counts.mail_passwords_deleted,
            mailcow,
            mailcow_failure: failure.map(Into::into),
        },
        person,
    }))
}

/// Unblock: the person can sign in to WeMailIt again by every method they had.
/// Their linked desktop apps open after they sign in again in the app; the
/// stored mail password is not restored; sign-in to the mailbox stays blocked
/// in Mailcow (Allow Sign-In In Mailcow Again does that). Needs a fresh
/// "Confirm It Is You" when you have two-step verification on. Recorded as
/// `person.unblocked`.
#[utoipa::path(
    post,
    path = "/admin/people/{userId}/unblock",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("userId" = String, Path, description = "Person id from `GET /admin/people`")),
    responses(
        (status = 200, description = "Unblocked; their panel", body = PersonResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: not blocked", body = ApiError),
    )
)]
pub async fn unblock(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(user_id): Path<String>,
) -> ApiResult<Json<PersonResponse>> {
    refuse_recovery(&current)?;
    let now = state.clock().now();
    require_proof_if_two_step(&current, now)?;
    let ip = ip.to_string();
    let cur = current.clone();
    let public_id = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !actor_still_administrator(&tx, &cur)? {
                return Ok(Err(no_longer_administrator()));
            }
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(not_found("person")));
            };
            if !pp::unblock_sign_in(&tx, target.id, now)? {
                return Ok(Err(conflict("This person is not blocked.")));
            }
            audit_admin(
                &tx,
                &cur,
                &ip,
                "person.unblocked",
                serde_json::json!({ "target": target.email, "targetId": target.public_id }),
                now,
            )?;
            tx.commit()?;
            Ok(Ok(target.public_id))
        })
        .await??;
    Ok(Json(
        person_response(&state, current.session.user.id, public_id).await?,
    ))
}

async fn mailcow_route(
    state: AppState,
    ip: std::net::IpAddr,
    current: CurrentSession,
    user_id: String,
    block: bool,
) -> ApiResult<Json<BlockResponse>> {
    refuse_recovery(&current)?;
    let now = state.clock().now();
    require_proof_if_two_step(&current, now)?;
    require_mailcow_changes(&state).await?;
    let cur = current.clone();
    let target = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !actor_still_administrator(&tx, &cur)? {
                return Ok(Err(no_longer_administrator()));
            }
            let Some(target) = store::user_by_public_id(&tx, &user_id)? else {
                return Ok(Err(not_found("person")));
            };
            if block && target.id == cur.session.user.id {
                return Ok(Err(conflict(
                    "You cannot block yourself. Another administrator can.",
                )));
            }
            pp::set_mailcow_sign_in(&tx, target.id, mailcow_pending(block), None, now)?;
            tx.commit()?;
            Ok(Ok(Target {
                id: target.id,
                public_id: target.public_id,
                email: target.email,
            }))
        })
        .await??;
    let (mailcow, failure) =
        mailcow_change(&state, &current, &ip.to_string(), &target, block).await?;
    let person = person_response(&state, current.session.user.id, target.public_id).await?;
    Ok(Json(BlockResponse {
        outcome: BlockOutcome {
            signed_in_blocked: false,
            sessions_ended: 0,
            devices_locked: 0,
            mail_passwords_deleted: 0,
            mailcow,
            mailcow_failure: failure.map(Into::into),
        },
        person,
    }))
}

/// Try Again: Block In Mailcow. Blocks sign-in to the person's mailbox in
/// Mailcow (`active: 2`; mail still arrives). Only when Mailcow allows
/// changes. Recorded as `person.mailcow_blocked`,
/// `person.mailcow_block_failed` or `person.mailcow_block_unknown`.
#[utoipa::path(
    post,
    path = "/admin/people/{userId}/mailcow/block",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("userId" = String, Path, description = "Person id from `GET /admin/people`")),
    responses(
        (status = 200, description = "Asked (see `outcome`)", body = BlockResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: yourself, or Mailcow does not allow changes", body = ApiError),
    )
)]
pub async fn mailcow_block(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(user_id): Path<String>,
) -> ApiResult<Json<BlockResponse>> {
    mailcow_route(state, ip, current, user_id, true).await
}

/// Allow Sign-In In Mailcow Again (`active: 1`). Only when Mailcow allows
/// changes. Recorded as `person.mailcow_allowed`,
/// `person.mailcow_allow_failed` or `person.mailcow_allow_unknown`.
#[utoipa::path(
    post,
    path = "/admin/people/{userId}/mailcow/allow",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("userId" = String, Path, description = "Person id from `GET /admin/people`")),
    responses(
        (status = 200, description = "Asked (see `outcome`)", body = BlockResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in), `csrf_rejected` or `confirm_required`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: Mailcow does not allow changes", body = ApiError),
    )
)]
pub async fn mailcow_allow(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(user_id): Path<String>,
) -> ApiResult<Json<BlockResponse>> {
    mailcow_route(state, ip, current, user_id, false).await
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

fn devices_response(conn: &Conn, now: i64) -> anyhow::Result<DevicesResponse> {
    Ok(DevicesResponse {
        devices: pp::devices(conn)?
            .iter()
            .map(|d| device_view(d, now))
            .collect(),
        check_in_seconds: CHECK_IN_SECONDS,
        offline_limit_seconds: OFFLINE_LIMIT_SECONDS,
    })
}

/// Every linked desktop app: its person, platform, app version, when it was
/// linked, its last check-in, how many mail accounts it has (never which) and
/// where it stands.
#[utoipa::path(
    get,
    path = "/admin/devices",
    tag = "admin",
    security(("session" = [])),
    responses(
        (status = 200, description = "Linked desktop apps", body = DevicesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in)", body = ApiError),
    )
)]
pub async fn devices(
    State(state): State<AppState>,
    current: CurrentSession,
) -> ApiResult<Json<DevicesResponse>> {
    refuse_recovery(&current)?;
    let now = state.clock().now();
    Ok(Json(
        state.db().call(move |c| devices_response(c, now)).await?,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeviceChange {
    Lock,
    Unlock,
    Unlink,
}

async fn change_device(
    state: AppState,
    ip: std::net::IpAddr,
    current: CurrentSession,
    device_id: String,
    change: DeviceChange,
) -> ApiResult<Json<DevicesResponse>> {
    refuse_recovery(&current)?;
    let now = state.clock().now();
    let ip = ip.to_string();
    let view = state
        .db()
        .call(move |c| {
            let tx = store::write_tx(c)?;
            if !actor_still_administrator(&tx, &current)? {
                return Ok(Err(no_longer_administrator()));
            }
            let Some(d) = pp::device(&tx, &device_id)? else {
                return Ok(Err(not_found("device")));
            };
            let by = &current.session.user.email;
            let (changed, action, refusal) = match change {
                DeviceChange::Lock => (
                    pp::lock_device(&tx, d.id, by, now)?,
                    "device.locked",
                    "This device is already locked.",
                ),
                DeviceChange::Unlock => {
                    if d.person_blocked {
                        return Ok(Err(conflict("Unblock the person first.")));
                    }
                    (
                        pp::unlock_device(&tx, d.id)?,
                        "device.unlocked",
                        "This device is not locked.",
                    )
                }
                DeviceChange::Unlink => (
                    pp::request_unlink(&tx, d.id, by, now)?,
                    "device.unlinked",
                    "This device already unlinks at its next check-in.",
                ),
            };
            if !changed {
                return Ok(Err(conflict(refusal)));
            }
            audit_admin(
                &tx,
                &current,
                &ip,
                action,
                serde_json::json!({
                    "device": d.name,
                    "deviceId": d.public_id,
                    "target": d.person_email,
                    "targetId": d.person_id,
                    "atNextCheckIn": change != DeviceChange::Unlock,
                }),
                now,
            )?;
            let view = devices_response(&tx, now)?;
            tx.commit()?;
            Ok(Ok(view))
        })
        .await??;
    Ok(Json(view))
}

/// Lock Device: the app locks at its next check-in (within 5 minutes while it
/// is online; when it reaches the server, or after 7 days without it, if it is
/// offline). The mail on that computer is locked, not deleted; Unlock Device
/// opens it again. Recorded as `device.locked`.
#[utoipa::path(
    post,
    path = "/admin/devices/{deviceId}/lock",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("deviceId" = String, Path, description = "Device id from `GET /admin/devices`")),
    responses(
        (status = 200, description = "Locks at its next check-in; the list afterwards", body = DevicesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: already locked", body = ApiError),
    )
)]
pub async fn lock_device(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(device_id): Path<String>,
) -> ApiResult<Json<DevicesResponse>> {
    change_device(state, ip, current, device_id, DeviceChange::Lock).await
}

/// Unlock Device. Refused while the person is blocked (unblock them first).
/// Recorded as `device.unlocked`.
#[utoipa::path(
    post,
    path = "/admin/devices/{deviceId}/unlock",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("deviceId" = String, Path, description = "Device id from `GET /admin/devices`")),
    responses(
        (status = 200, description = "Unlocked; the list afterwards", body = DevicesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: not locked, or the person is blocked", body = ApiError),
    )
)]
pub async fn unlock_device(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(device_id): Path<String>,
) -> ApiResult<Json<DevicesResponse>> {
    change_device(state, ip, current, device_id, DeviceChange::Unlock).await
}

/// Unlink Device: at its next check-in the app stops being administered by
/// this server and works on its own, with its mail and mail accounts. It
/// leaves the list then. Nothing is deleted on the server. Recorded as
/// `device.unlinked`, and as `device.unlink_delivered` when the app is told.
#[utoipa::path(
    post,
    path = "/admin/devices/{deviceId}/unlink",
    tag = "admin",
    security(("session" = [], "csrf" = [])),
    params(("deviceId" = String, Path, description = "Device id from `GET /admin/devices`")),
    responses(
        (status = 200, description = "Unlinks at its next check-in; the list afterwards", body = DevicesResponse),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (also from the recovery sign-in) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`", body = ApiError),
        (status = 409, description = "`conflict`: already unlinking", body = ApiError),
    )
)]
pub async fn unlink_device(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    current: CurrentSession,
    Path(device_id): Path<String>,
) -> ApiResult<Json<DevicesResponse>> {
    change_device(state, ip, current, device_id, DeviceChange::Unlink).await
}
