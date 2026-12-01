//! What the People pages call: whether Mailcow control is available, the
//! mailboxes, and Block Sign-In / Allow Sign-In of a person's mailbox.
//!
//! People reaches these through one adapter, [`PeopleMailcow`], which
//! implements [`crate::mailcow_control::MailcowControl`] (the trait the People
//! code and its test fakes use) over this client:
//!
//! - **States.** [`Availability`] maps to
//!   [`MailcowState`]: `Available` → `ChangesAllowed`; `ReadOnlyKey` and
//!   `ChangesOff` → `ReadOnly` (mailboxes are read, nothing is changed);
//!   `KeyRefused` → `KeyRefused` (nothing is read or changed, and Block Person
//!   does not offer the Mailcow block); `NotSetUp` → `NotSetUp`. The adapter
//!   never answers `NotAnswering` from its status (the status never contacts
//!   Mailcow); People still gets it when a read is cut off.
//! - **Failures.** Only a change that was sent and whose answer was lost
//!   ([`MailcowError::OutcomeUnknown`]) is "not known"
//!   ([`MailcowFailure::NotAnswering`]). Unreachable and paused requests sent
//!   nothing ([`MailcowFailure::Unreachable`]); a refused key is
//!   [`MailcowFailure::KeyRefused`]; a turned-off mailbox is
//!   [`MailcowFailure::TurnedOff`] (nothing is sent); no such mailbox is
//!   [`MailcowFailure::NoSuchMailbox`]. WeMailIt's own database failing before
//!   anything is sent is logged and answered as `Unreachable` (nothing was
//!   sent).
//! - **Time.** The mailbox's lock is waited for at most
//!   [`crate::mailcow_control::MAILBOX_LOCK_WAIT`] (then
//!   [`MailcowFailure::Busy`], nothing sent), and the client's own limits bound
//!   every request (20 seconds at most each), so the adapter's change is never
//!   cut off from outside
//!   ([`crate::mailcow_control::MailcowControl::bounds_itself`]); People runs
//!   it in a task that outlives its request.
//! - **The gate.** [`crate::mailcow_control::MailcowControl::gate_change`] is
//!   `api::mailcow::require_change`: not the recovery sign-in, a key not
//!   refused, read-write, Allow Changes From WeMailIt on, and Confirm It Is
//!   You for Mailcow in this session. Its refusals come back as
//!   [`Gate::Refused`] with People's class (`confirm_required`, `not_set_up`,
//!   `read_only`, `key_refused`, `unreachable` while paused).
//! - **Addresses.** A person is matched to a mailbox with
//!   [`client::same_mailbox`] (without case, the local part too), and the
//!   change names the mailbox as Mailcow wrote it.
//! - **The audit trail.** People records the change once
//!   (`person.mailcow_blocked`, `person.mailcow_block_failed`, ...): this
//!   module writes no row for the sign-in change itself. It writes
//!   `mailcow.mailbox.password_link_withdrawn` when a block withdraws open
//!   Reset Password links, a different fact.
//!
//! **What Block Sign-In does.** It sets the mailbox's `active` to `2`: the
//! mailbox keeps receiving mail but refuses new sign-ins (IMAP, POP3, SMTP,
//! SOGo). It is **not instant**: open IMAP/SOGo sessions stay until they end,
//! and Mailcow may accept a cached sign-in for about 5 minutes. Say so where it
//! is offered. A mailbox that is turned off (`active: 0`) is left alone: block
//! answers [`SignInChange::TurnedOff`] without a request, and so does allow
//! (turning a mailbox on is done on the Mailcow page, on purpose). A block
//! first withdraws the mailbox's open Reset Password links, whatever Mailcow
//! answers, so a link made earlier cannot undo it.
//!
//! [`is_mailcow_control_available`] never contacts Mailcow.

use std::net::IpAddr;

use super::client::{self, Mailbox, MailboxState, Read, Write};
use super::store::KeyAccess;
use super::{Actor, MailcowError};
use crate::api::auth::CurrentSession;
use crate::api::error::ApiResult;
use crate::mailcow_control::{
    BoxFuture, Gate, MailcowControl, MailcowFailure, MailcowMailbox, MailcowMailboxes,
    MailcowState, MailcowStatus,
};
use crate::AppState;

/// Whether People can offer Block Sign-In.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    /// Changes can be sent.
    Available,
    /// No Mailcow connection is saved.
    NotSetUp,
    /// The saved key is read-only.
    ReadOnlyKey,
    /// Allow Changes From WeMailIt is off.
    ChangesOff,
    /// Mailcow refused the saved key; an administrator must test or replace it.
    KeyRefused,
}

impl Availability {
    /// People's state for it.
    pub fn state(self) -> MailcowState {
        match self {
            Self::Available => MailcowState::ChangesAllowed,
            Self::NotSetUp => MailcowState::NotSetUp,
            Self::ReadOnlyKey | Self::ChangesOff => MailcowState::ReadOnly,
            Self::KeyRefused => MailcowState::KeyRefused,
        }
    }
}

/// What Block Sign-In / Allow Sign-In did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SignInChange {
    /// Sign-in is now blocked (open sessions and cached sign-ins may last up to
    /// about 5 minutes).
    Blocked,
    /// Sign-in is now allowed.
    Allowed,
    /// It already was blocked; nothing was sent.
    AlreadyBlocked,
    /// It already was allowed; nothing was sent.
    AlreadyAllowed,
    /// The mailbox is turned off in Mailcow; nothing was sent.
    TurnedOff,
}

fn availability_of(control: Option<&super::store::Control>) -> Availability {
    match control {
        None => Availability::NotSetUp,
        Some(c) if c.key_refused.is_some() => Availability::KeyRefused,
        Some(c) if c.key_access != KeyAccess::ReadWrite => Availability::ReadOnlyKey,
        Some(c) if !c.changes_allowed => Availability::ChangesOff,
        Some(_) => Availability::Available,
    }
}

/// Whether Mailcow control is available. Never contacts Mailcow.
///
/// # Errors
///
/// Database errors.
pub async fn is_mailcow_control_available(state: &AppState) -> anyhow::Result<Availability> {
    let control = state.db().call(|c| super::store::control(c)).await?;
    Ok(availability_of(control.as_ref()))
}

/// People's status card: the availability and the last answer from Mailcow.
/// Never contacts Mailcow.
///
/// # Errors
///
/// Database errors.
pub async fn status(state: &AppState) -> anyhow::Result<MailcowStatus> {
    let control = state.db().call(|c| super::store::control(c)).await?;
    Ok(MailcowStatus {
        state: availability_of(control.as_ref()).state(),
        checked_at: control.and_then(|c| c.last_contact_at),
    })
}

/// The mailboxes Mailcow has (one `get/mailbox/all`), for People. Rows that
/// are not mailboxes WeMailIt can read are left out.
///
/// # Errors
///
/// See [`MailcowError`].
pub async fn mailboxes(state: &AppState) -> Result<MailcowMailboxes, MailcowError> {
    let loaded = super::load(state, false).await?;
    let value = super::read(state, &loaded.target, &Read::Mailboxes).await?;
    let mailboxes = client::elements(&value)
        .into_iter()
        .filter_map(Mailbox::of)
        .map(|m| MailcowMailbox {
            sign_in_blocked: m.state == MailboxState::SignInBlocked,
            turned_off: m.state == MailboxState::TurnedOff,
            address: m.address,
            name: m.name,
            created_at: None,
        })
        .collect();
    Ok(MailcowMailboxes {
        read_at: state.clock().now(),
        mailboxes,
    })
}

/// Why [`set_mailbox_sign_in_blocked`] did not change anything.
#[derive(Debug)]
pub enum ChangeError {
    /// Another change of the mailbox held its lock for
    /// [`crate::mailcow_control::MAILBOX_LOCK_WAIT`]: nothing was sent.
    Busy,
    /// The client's error.
    Mailcow(MailcowError),
}

impl From<MailcowError> for ChangeError {
    fn from(e: MailcowError) -> Self {
        Self::Mailcow(e)
    }
}

/// Blocks (`true`) or allows (`false`) sign-in of `mailbox`: reads the mailbox
/// first and sends one `edit/mailbox` only when it changes something. The
/// caller is an administrator route that passed `api::mailcow::require_change`
/// and records the outcome (this function records no row for the change; see
/// the module text). Waits at most
/// [`crate::mailcow_control::MAILBOX_LOCK_WAIT`] for the mailbox's lock, so
/// the whole call has a known worst case
/// ([`crate::mailcow_control::CHANGE_WORST_CASE`]).
///
/// # Errors
///
/// [`ChangeError::Busy`], or see [`MailcowError`].
pub async fn set_mailbox_sign_in_blocked(
    state: &AppState,
    actor: &Actor,
    mailbox: &str,
    blocked: bool,
) -> Result<SignInChange, ChangeError> {
    let mailbox = client::normalise_address(mailbox);
    // In order with a password being set through a link for this mailbox.
    let wait = tokio::time::Instant::now() + crate::mailcow_control::MAILBOX_LOCK_WAIT;
    let Some(_lock) = state.mailcow().lock_mailbox_until(&mailbox, wait).await else {
        return Err(ChangeError::Busy);
    };
    if blocked && client::valid_mailbox(&mailbox) {
        // A block takes every open Reset Password link away first, whatever
        // Mailcow answers, so a link made earlier cannot undo it.
        let now = state.clock().now();
        let who = actor.clone();
        let target = mailbox.clone();
        state
            .db()
            .call(move |c| {
                let tx = crate::store::write_tx(c)?;
                // Usually none left: People's block withdrew them in its own
                // transaction already.
                let n = super::store::withdraw_links(
                    &tx,
                    &target,
                    super::store::Withdrawal::SignInBlocked,
                    now,
                )?;
                if n > 0 {
                    crate::store::audit(
                        &tx,
                        &crate::store::NewAudit {
                            actor_user_id: Some(who.user_id),
                            actor: &who.email,
                            action: "mailcow.mailbox.password_link_withdrawn",
                            client_ip: Some(&who.client_ip),
                            details: serde_json::json!({
                                "target": target, "via": "people", "result": "done",
                                "count": n, "why": "sign_in_blocked"
                            }),
                        },
                        now,
                    )?;
                }
                tx.commit()?;
                Ok(())
            })
            .await
            .map_err(MailcowError::Database)?;
    } else if client::valid_mailbox(&mailbox) {
        // Allowing sign-in is the administrator's decision: a later block is
        // never taken for one a link made.
        let target = mailbox.clone();
        state
            .db()
            .call(move |c| super::store::clear_link_block(c, &target))
            .await
            .map_err(MailcowError::Database)?;
    }
    Ok(change_sign_in(state, &mailbox, blocked).await?)
}

async fn change_sign_in(
    state: &AppState,
    mailbox: &str,
    blocked: bool,
) -> Result<SignInChange, MailcowError> {
    if !client::valid_mailbox(mailbox) {
        return Err(MailcowError::NotFound);
    }
    let loaded = super::load(state, false).await?;
    if loaded.control.key_access != KeyAccess::ReadWrite {
        return Err(MailcowError::ReadOnlyKey);
    }
    if !loaded.control.changes_allowed {
        return Err(MailcowError::ChangesOff);
    }
    let value = super::read(state, &loaded.target, &Read::Mailbox(mailbox.to_owned())).await?;
    let current = client::elements(&value)
        .into_iter()
        .chain(value.is_object().then_some(&value))
        .find_map(Mailbox::of)
        .filter(|m| client::same_mailbox(&m.address, mailbox))
        .ok_or(MailcowError::NotFound)?;
    // The change names the mailbox as Mailcow writes it.
    let mailbox = current.address.as_str();
    match (current.state, blocked) {
        (MailboxState::TurnedOff, _) => Ok(SignInChange::TurnedOff),
        (MailboxState::SignInBlocked, true) => Ok(SignInChange::AlreadyBlocked),
        (MailboxState::Allowed, false) => Ok(SignInChange::AlreadyAllowed),
        (_, true) => {
            super::write(
                state,
                &loaded,
                Write::EditMailbox,
                &client::mailbox_active(mailbox, MailboxState::SignInBlocked.active()),
            )
            .await?;
            Ok(SignInChange::Blocked)
        }
        (_, false) => {
            super::write(
                state,
                &loaded,
                Write::EditMailbox,
                &client::mailbox_active(mailbox, MailboxState::Allowed.active()),
            )
            .await?;
            Ok(SignInChange::Allowed)
        }
    }
}

/// People's failure class for a client error (see the module text).
pub fn failure_of(e: &MailcowError) -> MailcowFailure {
    match e {
        MailcowError::NotSetUp => MailcowFailure::NotSetUp,
        MailcowError::ChangesOff | MailcowError::ReadOnlyKey => MailcowFailure::ReadOnly,
        MailcowError::KeyRefused(_) => MailcowFailure::KeyRefused,
        MailcowError::OutcomeUnknown => MailcowFailure::NotAnswering,
        MailcowError::Paused { .. } | MailcowError::Unreachable(_) => MailcowFailure::Unreachable,
        MailcowError::Refused(_) => MailcowFailure::Refused,
        MailcowError::NotFound => MailcowFailure::NoSuchMailbox,
        MailcowError::Database(err) => {
            tracing::error!(error = %err, "the database failed around a Mailcow sign-in change");
            MailcowFailure::Unreachable
        }
    }
}

/// People's result for what Block Sign-In / Allow Sign-In did.
///
/// # Errors
///
/// [`MailcowFailure::TurnedOff`] for a turned-off mailbox (left alone),
/// [`MailcowFailure::Busy`] when the mailbox's lock stayed taken, and
/// [`failure_of`] for every client error.
pub fn result_of(r: Result<SignInChange, ChangeError>) -> Result<(), MailcowFailure> {
    match r {
        Ok(SignInChange::TurnedOff) => Err(MailcowFailure::TurnedOff),
        Ok(_) => Ok(()),
        Err(ChangeError::Busy) => Err(MailcowFailure::Busy),
        Err(ChangeError::Mailcow(e)) => Err(failure_of(&e)),
    }
}

/// The gate's refusal as People's failure class (what Block Person reports
/// for its Mailcow half), from the API error `require_change` answered.
fn gate_failure(e: &crate::api::error::AppError) -> Option<MailcowFailure> {
    use crate::api::error::{AppError, ErrorCode};
    let AppError::Api { body, .. } = e else {
        return None;
    };
    Some(match body.code {
        ErrorCode::ConfirmRequired => MailcowFailure::ConfirmRequired,
        ErrorCode::MailcowNotSetUp => MailcowFailure::NotSetUp,
        ErrorCode::MailcowReadOnlyKey | ErrorCode::MailcowChangesOff => MailcowFailure::ReadOnly,
        ErrorCode::MailcowKeyRefused => MailcowFailure::KeyRefused,
        ErrorCode::MailcowPaused | ErrorCode::MailcowUnreachable => MailcowFailure::Unreachable,
        _ => return None,
    })
}

/// The adapter People uses (see the module text): one per request, holding the
/// administrator who acts (for the link withdrawal's audit row).
#[derive(Debug, Clone)]
pub struct PeopleMailcow {
    state: AppState,
    actor: Option<Actor>,
}

impl PeopleMailcow {
    /// The adapter for `actor` (`None` when the request only reads).
    pub fn new(state: AppState, actor: Option<Actor>) -> Self {
        Self { state, actor }
    }
}

impl MailcowControl for PeopleMailcow {
    fn status(&self) -> BoxFuture<'_, MailcowStatus> {
        Box::pin(async move {
            status(&self.state).await.unwrap_or_else(|e| {
                // "Cannot tell": People never offers the Mailcow block for it
                // (`canBlock` is only for changes allowed), and the gate fails
                // on the same database before anything is sent.
                tracing::error!(error = %e, "Mailcow control could not be read from the database");
                MailcowStatus {
                    state: MailcowState::NotAnswering,
                    checked_at: None,
                }
            })
        })
    }

    fn mailboxes(&self) -> BoxFuture<'_, Result<MailcowMailboxes, MailcowFailure>> {
        Box::pin(async move { mailboxes(&self.state).await.map_err(|e| failure_of(&e)) })
    }

    fn set_sign_in_blocked<'a>(
        &'a self,
        address: &'a str,
        blocked: bool,
    ) -> BoxFuture<'a, Result<(), MailcowFailure>> {
        Box::pin(async move {
            let Some(actor) = &self.actor else {
                tracing::error!("a Mailcow sign-in change was asked without an actor");
                return Err(MailcowFailure::Unreachable);
            };
            result_of(set_mailbox_sign_in_blocked(&self.state, actor, address, blocked).await)
        })
    }

    fn gate_change<'a>(
        &'a self,
        current: &'a CurrentSession,
        ip: IpAddr,
        _now: i64,
    ) -> BoxFuture<'a, ApiResult<Gate>> {
        Box::pin(async move {
            match crate::api::mailcow::require_change(&self.state, current, ip).await {
                Ok(_) => Ok(Gate::Open),
                Err(error) => match gate_failure(&error) {
                    Some(failure) => Ok(Gate::Refused { failure, error }),
                    None => Err(error),
                },
            }
        })
    }

    fn bounds_itself(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailcow::client::KeyRefusal;
    use crate::mailcow::Unreachable;

    #[test]
    fn availability_maps_to_people_states_and_a_refused_key_never_offers_a_block() {
        assert_eq!(
            Availability::Available.state(),
            MailcowState::ChangesAllowed
        );
        assert_eq!(Availability::ReadOnlyKey.state(), MailcowState::ReadOnly);
        assert_eq!(Availability::ChangesOff.state(), MailcowState::ReadOnly);
        assert_eq!(Availability::NotSetUp.state(), MailcowState::NotSetUp);
        assert_eq!(Availability::KeyRefused.state(), MailcowState::KeyRefused);
        assert!(!Availability::KeyRefused.state().can_read());
    }

    #[test]
    fn only_a_lost_answer_is_not_known() {
        assert_eq!(
            failure_of(&MailcowError::OutcomeUnknown),
            MailcowFailure::NotAnswering
        );
        for nothing_sent in [
            MailcowError::Unreachable(Unreachable::Network),
            MailcowError::Unreachable(Unreachable::Timeout),
            MailcowError::Paused { retry_after: 30 },
            MailcowError::Database(anyhow::anyhow!("x")),
        ] {
            assert_eq!(failure_of(&nothing_sent), MailcowFailure::Unreachable);
        }
        assert_eq!(
            failure_of(&MailcowError::KeyRefused(KeyRefusal::WrongKey)),
            MailcowFailure::KeyRefused
        );
        assert_eq!(
            failure_of(&MailcowError::ChangesOff),
            MailcowFailure::ReadOnly
        );
        assert_eq!(
            failure_of(&MailcowError::ReadOnlyKey),
            MailcowFailure::ReadOnly
        );
        assert_eq!(
            failure_of(&MailcowError::NotSetUp),
            MailcowFailure::NotSetUp
        );
        assert_eq!(
            failure_of(&MailcowError::NotFound),
            MailcowFailure::NoSuchMailbox
        );
        assert_eq!(
            result_of(Ok(SignInChange::TurnedOff)),
            Err(MailcowFailure::TurnedOff)
        );
        for done in [
            SignInChange::Blocked,
            SignInChange::AlreadyBlocked,
            SignInChange::Allowed,
            SignInChange::AlreadyAllowed,
        ] {
            assert_eq!(result_of(Ok(done)), Ok(()));
        }
    }
}
