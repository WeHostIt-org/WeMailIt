//! Mailcow control: what the People page and Block Person ask of Mailcow.
//!
//! WeMailIt talks to Mailcow only through [`MailcowControl`]. This build has no
//! Mailcow API client: the server uses [`NotSetUp`], which answers "Mailcow
//! control is not set up" to everything, and the tests use a fake. A real client
//! is a later piece of work and plugs in through [`crate::ServerOptions::mailcow`].
//!
//! What a real client must do:
//!
//! - [`MailcowControl::set_sign_in_blocked`] with `true` sets the mailbox to
//!   `active: 2` ("sign-in blocked, mail still delivered"); `false` sets it back
//!   to `active: 1`. Mail keeps arriving either way.
//! - The block is not instant on Mailcow's side: sessions already open stay open
//!   until they end, and sign-in can be cached for about five minutes. The
//!   screens say so; the client does not need to.
//! - It never returns Mailcow's own error text (it can hold addresses or keys):
//!   only a [`MailcowFailure`] class. [`MailcowFailure::Unreachable`] when
//!   nothing was sent (the change certainly did not happen),
//!   [`MailcowFailure::NotAnswering`] when the change was sent and the answer
//!   was lost (it may have happened), [`MailcowFailure::TurnedOff`] for a
//!   mailbox turned off in Mailcow (`active: 0`), which it leaves alone.
//! - [`MailcowControl::status`] answers [`MailcowState::KeyRefused`] when
//!   Mailcow refused the saved key, never [`MailcowState::NotAnswering`]
//!   (which would make Block Person try).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

/// A boxed future, so the trait stays object safe without `async_trait`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How long Mailcow may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailcowLimits {
    /// One call, before it counts as "not answering".
    pub call: Duration,
    /// Every Mailcow call of one request together (status, the change, the
    /// mailbox list for the answer). A Block that asks Mailcow answers within
    /// this (plus the database work), so the administrator sees "not known
    /// yet" rather than a proxy's timeout for a block that happened.
    pub request: Duration,
}

impl Default for MailcowLimits {
    fn default() -> Self {
        Self {
            call: Duration::from_secs(15),
            request: Duration::from_secs(20),
        }
    }
}

/// The time one request has left for Mailcow (see [`MailcowLimits`]).
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    deadline: Instant,
    call: Duration,
}

impl Budget {
    /// Starts the budget of one request now.
    pub fn start(limits: MailcowLimits) -> Self {
        Self {
            deadline: Instant::now() + limits.request,
            call: limits.call,
        }
    }

    /// When the request's time for Mailcow ends.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// When the next call must have answered: one call's limit, or the end of
    /// the request's budget if that comes first.
    fn next_call(&self) -> Instant {
        self.deadline.min(Instant::now() + self.call)
    }
}

/// What WeMailIt can do in Mailcow (the Mailcow Status card).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailcowState {
    /// No Mailcow address or API key: nothing in Mailcow can be read or changed.
    NotSetUp,
    /// A read-only key, or changes switched off: mailboxes can be read, sign-in
    /// cannot be blocked.
    ReadOnly,
    /// A read-write key: mailboxes can be read and sign-in blocked or allowed.
    ChangesAllowed,
    /// Set up, but Mailcow did not answer the last check.
    NotAnswering,
    /// Mailcow refused the saved API key: nothing can be read or changed until
    /// the key is tested or replaced on Administration · Mailcow.
    KeyRefused,
}

impl MailcowState {
    /// The API value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSetUp => "not_set_up",
            Self::ReadOnly => "read_only",
            Self::ChangesAllowed => "changes_allowed",
            Self::NotAnswering => "not_answering",
            Self::KeyRefused => "key_refused",
        }
    }

    /// Mailboxes can be read.
    pub fn can_read(self) -> bool {
        matches!(self, Self::ReadOnly | Self::ChangesAllowed)
    }
}

/// Why a Mailcow call did not happen. A class only, never Mailcow's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailcowFailure {
    /// Mailcow control is not set up.
    NotSetUp,
    /// The key can only read, or changes are switched off.
    ReadOnly,
    /// Mailcow did not answer in time after the change was sent: whether it
    /// was done is not known (stored as `*_pending`).
    NotAnswering,
    /// Mailcow could not be reached, so nothing was sent: the change
    /// certainly did not happen.
    Unreachable,
    /// Mailcow answered and refused the change (or the saved key).
    Refused,
    /// Mailcow has no such mailbox.
    NoSuchMailbox,
    /// The mailbox is turned off in Mailcow (`active: 0`): WeMailIt changes
    /// nothing about it.
    TurnedOff,
}

impl MailcowFailure {
    /// Every class, in the order of the `CHECK` list of
    /// [`crate::store_pg_schema::PEOPLE_AND_DEVICES`].
    pub const ALL: [Self; 7] = [
        Self::NotSetUp,
        Self::ReadOnly,
        Self::NotAnswering,
        Self::Unreachable,
        Self::Refused,
        Self::NoSuchMailbox,
        Self::TurnedOff,
    ];

    /// The stored and API value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSetUp => "not_set_up",
            Self::ReadOnly => "read_only",
            Self::NotAnswering => "not_answering",
            Self::Unreachable => "unreachable",
            Self::Refused => "refused",
            Self::NoSuchMailbox => "no_such_mailbox",
            Self::TurnedOff => "turned_off",
        }
    }

    /// The class for a stored value, or None for an unknown one.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.as_str() == s)
    }
}

/// One lock per person for the Mailcow changes, so two administrators
/// changing one person's Mailcow sign-in at once are asked and recorded one
/// after the other (the stored state is then Mailcow's last answer, not the
/// last write). Keyed by the person's public id; an entry is kept per person
/// who had a Mailcow change, so the map is bounded by the number of people.
#[derive(Debug, Default)]
pub struct PersonLocks(Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>);

impl PersonLocks {
    /// Waits for `person`'s lock until `deadline`. `None` when another change
    /// for the person still runs then.
    pub async fn lock(
        &self,
        person: &str,
        deadline: Instant,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let m = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(person.to_owned())
            .or_default()
            .clone();
        tokio::time::timeout_at(deadline, m.lock_owned()).await.ok()
    }
}

/// The last status check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailcowStatus {
    /// What WeMailIt can do.
    pub state: MailcowState,
    /// When Mailcow was last checked (Unix seconds), if ever.
    pub checked_at: Option<i64>,
}

/// One mailbox in Mailcow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailcowMailbox {
    /// Its address (lower case).
    pub address: String,
    /// Its display name in Mailcow.
    pub name: String,
    /// When it was made in Mailcow (Unix seconds), if known.
    pub created_at: Option<i64>,
    /// Sign-in is blocked in Mailcow (`active: 2`).
    pub sign_in_blocked: bool,
}

/// The mailboxes Mailcow has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailcowMailboxes {
    /// When they were read (Unix seconds).
    pub read_at: i64,
    /// The mailboxes.
    pub mailboxes: Vec<MailcowMailbox>,
}

/// What WeMailIt asks of Mailcow. Implementations must not log addresses with
/// keys, and must not put Mailcow's own error text in a [`MailcowFailure`].
pub trait MailcowControl: Send + Sync + 'static {
    /// What WeMailIt can do in Mailcow now.
    fn status(&self) -> BoxFuture<'_, MailcowStatus>;

    /// The mailboxes Mailcow has (needs at least read-only access).
    fn mailboxes(&self) -> BoxFuture<'_, Result<MailcowMailboxes, MailcowFailure>>;

    /// Blocks (`true`, `active: 2`) or allows again (`false`, `active: 1`)
    /// sign-in to the mailbox `address`. Mail is still delivered either way.
    fn set_sign_in_blocked<'a>(
        &'a self,
        address: &'a str,
        blocked: bool,
    ) -> BoxFuture<'a, Result<(), MailcowFailure>>;
}

/// "Mailcow control is not set up": the only implementation this build has
/// (until the Mailcow client branch is merged; see the module text).
#[derive(Debug, Clone, Copy, Default)]
pub struct NotSetUp;

impl MailcowControl for NotSetUp {
    fn status(&self) -> BoxFuture<'_, MailcowStatus> {
        Box::pin(async {
            MailcowStatus {
                state: MailcowState::NotSetUp,
                checked_at: None,
            }
        })
    }

    fn mailboxes(&self) -> BoxFuture<'_, Result<MailcowMailboxes, MailcowFailure>> {
        Box::pin(async { Err(MailcowFailure::NotSetUp) })
    }

    fn set_sign_in_blocked<'a>(
        &'a self,
        _address: &'a str,
        _blocked: bool,
    ) -> BoxFuture<'a, Result<(), MailcowFailure>> {
        Box::pin(async { Err(MailcowFailure::NotSetUp) })
    }
}

/// [`MailcowControl::status`] within `budget`: too slow is "not answering".
pub async fn status(c: &dyn MailcowControl, budget: &Budget) -> MailcowStatus {
    match tokio::time::timeout_at(budget.next_call(), c.status()).await {
        Ok(s) => s,
        Err(_) => MailcowStatus {
            state: MailcowState::NotAnswering,
            checked_at: None,
        },
    }
}

/// [`MailcowControl::mailboxes`] within `budget`.
///
/// # Errors
///
/// The failure class, [`MailcowFailure::NotAnswering`] when too slow.
pub async fn mailboxes(
    c: &dyn MailcowControl,
    budget: &Budget,
) -> Result<MailcowMailboxes, MailcowFailure> {
    tokio::time::timeout_at(budget.next_call(), c.mailboxes())
        .await
        .unwrap_or(Err(MailcowFailure::NotAnswering))
}

/// [`MailcowControl::set_sign_in_blocked`] within `budget`.
///
/// # Errors
///
/// The failure class, [`MailcowFailure::NotAnswering`] when too slow (the
/// change may have been made).
pub async fn set_sign_in_blocked(
    c: &dyn MailcowControl,
    budget: &Budget,
    address: &str,
    blocked: bool,
) -> Result<(), MailcowFailure> {
    tokio::time::timeout_at(budget.next_call(), c.set_sign_in_blocked(address, blocked))
        .await
        .unwrap_or(Err(MailcowFailure::NotAnswering))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every class parses back and is allowed by the migration's `CHECK` list.
    #[test]
    fn failure_classes_parse_back_and_are_allowed_by_the_schema() {
        let schema = crate::store_pg_schema::PEOPLE_AND_DEVICES;
        let list: Vec<String> = MailcowFailure::ALL
            .iter()
            .map(|f| format!("'{}'", f.as_str()))
            .collect();
        assert!(
            schema.contains(&format!("mailcow_failure IN ({})", list.join(", "))),
            "the CHECK list differs from MailcowFailure::ALL"
        );
        for f in MailcowFailure::ALL {
            assert_eq!(MailcowFailure::parse(f.as_str()), Some(f));
        }
        assert_eq!(MailcowFailure::parse("nope"), None);
    }
}
