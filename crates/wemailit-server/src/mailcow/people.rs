//! What the People pages call: whether Mailcow control is available, and Block
//! Sign-In / Allow Sign-In of a person's mailbox.
//!
//! Use the [`MailcowControl`] trait: [`LiveControl`] in the server, [`FakeControl`]
//! in tests (no Mailcow, no network).
//!
//! **The caller's duties.** These functions are for administrator routes. The
//! route must be [`crate::api::Access::Administrator`] and must call
//! `api::mailcow::require_change` (the switch on, a read-write key, not the
//! recovery sign-in, and Confirm It Is You for Mailcow in this session) before
//! [`MailcowControl::set_mailbox_sign_in_blocked`]. The live implementation
//! checks the switch and the key again and records the audit entry itself
//! (`mailcow.mailbox.sign_in_blocked` / `mailcow.mailbox.sign_in_allowed`).
//!
//! **What Block Sign-In does.** It sets the mailbox's `active` to `2`: the
//! mailbox keeps receiving mail but refuses new sign-ins (IMAP, POP3, SMTP,
//! SOGo). It is **not instant**: open IMAP/SOGo sessions stay until they end,
//! and Mailcow may accept a cached sign-in for about 5 minutes. Say so where it
//! is offered. A mailbox that is turned off (`active: 0`) is left alone: block
//! answers [`SignInChange::TurnedOff`] without a request, and so does allow
//! (turning a mailbox on is done on the Mailcow page, on purpose).
//!
//! [`MailcowControl::availability`] never contacts Mailcow.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;

use super::client::{self, Mailbox, MailboxState, Read, Write};
use super::store::KeyAccess;
use super::{Actor, MailcowError};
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

/// Mailcow control as People sees it.
pub trait MailcowControl: Send + Sync {
    /// Whether Block Sign-In can be offered. Never contacts Mailcow.
    fn availability(&self) -> impl Future<Output = anyhow::Result<Availability>> + Send;

    /// Blocks (`true`) or allows (`false`) sign-in of `mailbox`. Reads the
    /// mailbox first; sends one `edit/mailbox` only when it changes something.
    /// See the module documentation for the caller's duties.
    fn set_mailbox_sign_in_blocked(
        &self,
        actor: &Actor,
        mailbox: &str,
        blocked: bool,
    ) -> impl Future<Output = Result<SignInChange, MailcowError>> + Send;
}

/// The real thing.
#[derive(Debug, Clone)]
pub struct LiveControl(pub AppState);

/// Whether Mailcow control is available (free function form of
/// [`MailcowControl::availability`]).
///
/// # Errors
///
/// Database errors.
pub async fn is_mailcow_control_available(state: &AppState) -> anyhow::Result<Availability> {
    let control = state.db().call(|c| super::store::control(c)).await?;
    Ok(match control {
        None => Availability::NotSetUp,
        Some(c) if c.key_refused.is_some() => Availability::KeyRefused,
        Some(c) if c.key_access != KeyAccess::ReadWrite => Availability::ReadOnlyKey,
        Some(c) if !c.changes_allowed => Availability::ChangesOff,
        Some(_) => Availability::Available,
    })
}

/// Free function form of [`MailcowControl::set_mailbox_sign_in_blocked`].
///
/// # Errors
///
/// See [`MailcowError`].
pub async fn set_mailbox_sign_in_blocked(
    state: &AppState,
    actor: &Actor,
    mailbox: &str,
    blocked: bool,
) -> Result<SignInChange, MailcowError> {
    let mailbox = client::normalise_address(mailbox);
    let action = if blocked {
        "mailcow.mailbox.sign_in_blocked"
    } else {
        "mailcow.mailbox.sign_in_allowed"
    };
    // In order with a password being set through a link for this mailbox.
    let _lock = state.mailcow().lock_mailbox(&mailbox).await;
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
            .await?;
    } else if client::valid_mailbox(&mailbox) {
        // Allowing sign-in is the administrator's decision: a later block is
        // never taken for one a link made.
        let target = mailbox.clone();
        state
            .db()
            .call(move |c| super::store::clear_link_block(c, &target))
            .await?;
    }
    let result = change_sign_in(state, &mailbox, blocked).await;
    let now = state.clock().now();
    let actor = actor.clone();
    let target = mailbox.clone();
    // Changes and refused changes are recorded; "already so" sent nothing.
    let outcome: Option<(&'static str, Option<String>)> = match &result {
        Ok(SignInChange::Blocked | SignInChange::Allowed) => Some(("done", None)),
        Ok(_) | Err(MailcowError::Database(_)) => None,
        Err(e) => {
            let (r, reason) = e.audit();
            Some((r, Some(reason)))
        }
    };
    if let Some((result_str, reason)) = outcome {
        state
            .db()
            .call(move |c| {
                let mut details =
                    serde_json::json!({ "target": target, "via": "people", "result": result_str });
                if let Some(reason) = reason {
                    details["reason"] = reason.into();
                }
                crate::store::audit(
                    c,
                    &crate::store::NewAudit {
                        actor_user_id: Some(actor.user_id),
                        actor: &actor.email,
                        action,
                        client_ip: Some(&actor.client_ip),
                        details,
                    },
                    now,
                )
            })
            .await?;
    }
    result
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
        .filter(|m| m.address == mailbox)
        .ok_or(MailcowError::NotFound)?;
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

impl MailcowControl for LiveControl {
    fn availability(&self) -> impl Future<Output = anyhow::Result<Availability>> + Send {
        let state = self.0.clone();
        async move { is_mailcow_control_available(&state).await }
    }

    fn set_mailbox_sign_in_blocked(
        &self,
        actor: &Actor,
        mailbox: &str,
        blocked: bool,
    ) -> impl Future<Output = Result<SignInChange, MailcowError>> + Send {
        let state = self.0.clone();
        let actor = actor.clone();
        let mailbox = mailbox.to_owned();
        async move { set_mailbox_sign_in_blocked(&state, &actor, &mailbox, blocked).await }
    }
}

/// An in-memory stand-in for tests: no Mailcow, no network, no database.
#[derive(Debug)]
pub struct FakeControl {
    /// What [`MailcowControl::availability`] answers.
    pub availability: Mutex<Availability>,
    /// Mailboxes and their state.
    pub mailboxes: Mutex<HashMap<String, MailboxState>>,
    /// Every call: (mailbox, blocked).
    pub calls: Mutex<Vec<(String, bool)>>,
}

impl Default for FakeControl {
    fn default() -> Self {
        Self {
            availability: Mutex::new(Availability::Available),
            mailboxes: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl FakeControl {
    /// A fake with these mailboxes, all allowed.
    pub fn with_mailboxes(addresses: &[&str]) -> Self {
        let fake = Self::default();
        {
            let mut m = fake
                .mailboxes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for a in addresses {
                m.insert((*a).to_owned(), MailboxState::Allowed);
            }
        }
        fake
    }
}

impl MailcowControl for FakeControl {
    fn availability(&self) -> impl Future<Output = anyhow::Result<Availability>> + Send {
        let a = *self
            .availability
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        async move { Ok(a) }
    }

    fn set_mailbox_sign_in_blocked(
        &self,
        _actor: &Actor,
        mailbox: &str,
        blocked: bool,
    ) -> impl Future<Output = Result<SignInChange, MailcowError>> + Send {
        let mailbox = client::normalise_address(mailbox);
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((mailbox.clone(), blocked));
        let availability = *self
            .availability
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = match availability {
            Availability::NotSetUp => Err(MailcowError::NotSetUp),
            Availability::ReadOnlyKey => Err(MailcowError::ReadOnlyKey),
            Availability::ChangesOff => Err(MailcowError::ChangesOff),
            Availability::KeyRefused => Err(MailcowError::KeyRefused(client::KeyRefusal::WrongKey)),
            Availability::Available => {
                let mut boxes = self
                    .mailboxes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match boxes.get_mut(&mailbox) {
                    None => Err(MailcowError::NotFound),
                    Some(MailboxState::TurnedOff) => Ok(SignInChange::TurnedOff),
                    Some(s @ MailboxState::SignInBlocked) if blocked => {
                        *s = MailboxState::SignInBlocked;
                        Ok(SignInChange::AlreadyBlocked)
                    }
                    Some(s @ MailboxState::Allowed) if !blocked => {
                        *s = MailboxState::Allowed;
                        Ok(SignInChange::AlreadyAllowed)
                    }
                    Some(s) => {
                        *s = if blocked {
                            MailboxState::SignInBlocked
                        } else {
                            MailboxState::Allowed
                        };
                        Ok(if blocked {
                            SignInChange::Blocked
                        } else {
                            SignInChange::Allowed
                        })
                    }
                }
            }
        };
        async move { result }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor() -> Actor {
        Actor {
            user_id: 1,
            email: "dana@example.com".into(),
            client_ip: "127.0.0.1".into(),
        }
    }

    #[tokio::test]
    async fn the_fake_behaves_like_the_contract() {
        let fake = FakeControl::with_mailboxes(&["sam@example.com"]);
        assert_eq!(fake.availability().await.unwrap(), Availability::Available);
        let a = actor();
        assert_eq!(
            fake.set_mailbox_sign_in_blocked(&a, "sam@example.com", true)
                .await
                .unwrap(),
            SignInChange::Blocked
        );
        assert_eq!(
            fake.set_mailbox_sign_in_blocked(&a, "sam@example.com", true)
                .await
                .unwrap(),
            SignInChange::AlreadyBlocked
        );
        assert_eq!(
            fake.set_mailbox_sign_in_blocked(&a, "sam@example.com", false)
                .await
                .unwrap(),
            SignInChange::Allowed
        );
        assert!(matches!(
            fake.set_mailbox_sign_in_blocked(&a, "nobody@example.com", true)
                .await,
            Err(MailcowError::NotFound)
        ));
        *fake.availability.lock().unwrap() = Availability::ChangesOff;
        assert!(matches!(
            fake.set_mailbox_sign_in_blocked(&a, "sam@example.com", true)
                .await,
            Err(MailcowError::ChangesOff)
        ));
        assert_eq!(fake.calls.lock().unwrap().len(), 5);
    }
}
