//! Mailcow control as the People page and Block Person see it.
//!
//! People talks to Mailcow only through [`MailcowControl`]. The server's one
//! implementation is the adapter [`crate::mailcow::people::PeopleMailcow`] over
//! the Mailcow client of Administration · Mailcow ([`crate::mailcow`]): the
//! connection saved there (address, key, Allow Changes From WeMailIt) is the
//! only one. [`crate::AppState::people_mailcow`] hands it out; tests can put a
//! fake (or [`NotSetUp`]) in its place through
//! [`crate::ServerOptions::people_mailcow`].
//!
//! What an implementation does:
//!
//! - [`MailcowControl::set_sign_in_blocked`] with `true` sets the mailbox to
//!   `active: 2` ("sign-in blocked, mail still delivered"); `false` sets it back
//!   to `active: 1`. Mail keeps arriving either way.
//! - The block is not instant on Mailcow's side: sessions already open stay open
//!   until they end, and sign-in can be cached for about five minutes. The
//!   screens say so; the implementation does not need to.
//! - It never returns Mailcow's own error text (it can hold addresses or keys):
//!   only a [`MailcowFailure`] class. [`MailcowFailure::Unreachable`] when
//!   nothing was sent (the change certainly did not happen),
//!   [`MailcowFailure::NotAnswering`] when the change was sent and the answer
//!   was lost (it may have happened), [`MailcowFailure::TurnedOff`] for a
//!   mailbox turned off in Mailcow (`active: 0`), which it leaves alone.
//! - [`MailcowControl::status`] answers [`MailcowState::KeyRefused`] when
//!   Mailcow refused the saved key, never [`MailcowState::NotAnswering`]
//!   (which would make Block Person try).
//! - [`MailcowControl::gate_change`] is the check before a change. The adapter
//!   uses Administration · Mailcow's gate (`api::mailcow::require_change`:
//!   not the recovery sign-in, a key not refused, read-write, the switch on,
//!   Confirm It Is You for Mailcow in this session); the default (for fakes)
//!   asks for a fresh confirmation when the administrator has two-step
//!   verification on. A refusal is a [`Gate::Refused`] with its failure class,
//!   so Block Person can still block in WeMailIt and report the Mailcow half
//!   as not done.
//! - [`MailcowControl::bounds_itself`]: the adapter's calls have their own
//!   time limits (a bounded wait for the mailbox's lock, then the client's
//!   per-request limits), so a change is never cut off from outside after it
//!   may have been sent; other implementations are cut off at
//!   [`MailcowLimits::call`].
//!
//! **Changes outlive their request.** People runs "ask Mailcow, then record
//! the outcome" as its own task ([`ChangeTasks`]): the server's 30-second
//! request limit, or a client that goes away, drops the handler but never the
//! task, so a change Mailcow made is always recorded (and a refused key is
//! always counted). The handler waits for the task within the request's
//! budget and otherwise answers "not known yet". The worst case of one task is
//! [`CHANGE_WORST_CASE`]; shutdown waits that long for running tasks.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::api::auth::CurrentSession;
use crate::api::error::ApiResult;

/// A boxed future, so the trait stays object safe without `async_trait`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How long Mailcow may take. The defaults keep every People request under
/// the server's 30-second request limit (`serve::REQUEST_TIMEOUT`): the
/// request's own budget (20 s), then at most [`ANSWER_READS`] for the panel of
/// the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailcowLimits {
    /// One read (status, the mailbox list), before it counts as "not
    /// answering"; also one change of an implementation that does not bound
    /// itself. One request of the Mailcow client takes at most 20 seconds
    /// (5 s waiting for its turn, 5 s for a free slot, 10 s for the request).
    pub call: Duration,
    /// How long one People request waits for Mailcow in all (status, the
    /// person's lock, the change). A change still running then goes on in
    /// its task and the answer says "not known yet; the result will appear
    /// shortly".
    pub request: Duration,
}

impl Default for MailcowLimits {
    fn default() -> Self {
        Self {
            call: Duration::from_secs(10),
            request: Duration::from_secs(20),
        }
    }
}

/// The panel in the answer of a Mailcow change is read within this (one call
/// and the request together), after the change's own budget.
pub const ANSWER_READS: Duration = Duration::from_secs(5);

/// How long a Try Again or Allow waits for another Mailcow change of the same
/// person (Block Person does not wait: it blocks in WeMailIt and reports the
/// Mailcow half as busy).
pub const PERSON_LOCK_WAIT: Duration = Duration::from_secs(5);

/// How long the adapter waits for a mailbox's lock (held by Administration ·
/// Mailcow's changes and by a password being set through a link, each bounded
/// by the client's limits) before it gives up with nothing sent
/// ([`MailcowFailure::Busy`]).
pub const MAILBOX_LOCK_WAIT: Duration = Duration::from_secs(15);

/// The longest one People change task can take: the mailbox's lock
/// ([`MAILBOX_LOCK_WAIT`]), a read and a write of at most 20 seconds each, and
/// the database writes around them.
pub const CHANGE_WORST_CASE: Duration = Duration::from_secs(60);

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
    /// Mailcow answered and refused the change.
    Refused,
    /// Mailcow refused the saved API key: nothing was changed; test or replace
    /// the key on Administration · Mailcow.
    KeyRefused,
    /// Mailcow has no such mailbox.
    NoSuchMailbox,
    /// The mailbox is turned off in Mailcow (`active: 0`): WeMailIt changes
    /// nothing about it.
    TurnedOff,
    /// Another Mailcow change for this person or mailbox was still running:
    /// nothing was sent; Try Again.
    Busy,
    /// Mailcow changes need Confirm It Is You in this session first: nothing
    /// was sent; confirm, then Try Again.
    ConfirmRequired,
}

impl MailcowFailure {
    /// Every class, in the order of the `CHECK` list of
    /// [`crate::store_pg_schema::PEOPLE_AND_DEVICES`].
    pub const ALL: [Self; 10] = [
        Self::NotSetUp,
        Self::ReadOnly,
        Self::NotAnswering,
        Self::Unreachable,
        Self::Refused,
        Self::KeyRefused,
        Self::NoSuchMailbox,
        Self::TurnedOff,
        Self::Busy,
        Self::ConfirmRequired,
    ];

    /// The stored and API value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSetUp => "not_set_up",
            Self::ReadOnly => "read_only",
            Self::NotAnswering => "not_answering",
            Self::Unreachable => "unreachable",
            Self::Refused => "refused",
            Self::KeyRefused => "key_refused",
            Self::NoSuchMailbox => "no_such_mailbox",
            Self::TurnedOff => "turned_off",
            Self::Busy => "busy",
            Self::ConfirmRequired => "confirm_required",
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

    /// `person`'s lock if nobody holds it now (no waiting).
    pub fn try_lock(&self, person: &str) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let m = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(person.to_owned())
            .or_default()
            .clone();
        m.try_lock_owned().ok()
    }
}

/// More permits than tasks can ever run at once; [`ChangeTasks::finish`]
/// takes them all.
const TASK_PERMITS: u32 = 1 << 20;

/// People's Mailcow change tasks (see the module text), so shutdown can wait
/// for them.
#[derive(Debug)]
pub struct ChangeTasks(Arc<tokio::sync::Semaphore>);

impl Default for ChangeTasks {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::Semaphore::new(TASK_PERMITS as usize)))
    }
}

impl ChangeTasks {
    /// Runs `task` on its own: dropping the returned handle (the request was
    /// cut off) does not stop it.
    pub fn spawn<F>(&self, task: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let permit = self.0.clone().try_acquire_owned().ok();
        tokio::spawn(async move {
            let _running = permit;
            task.await
        })
    }

    /// Waits up to `within` until no task runs. `false` when some still ran.
    pub async fn finish(&self, within: Duration) -> bool {
        matches!(
            tokio::time::timeout(within, self.0.acquire_many(TASK_PERMITS)).await,
            Ok(Ok(_))
        )
    }
}

/// What the change gate decided.
#[derive(Debug)]
pub enum Gate {
    /// The change may be asked.
    Open,
    /// Refused: nothing may be sent. `failure` is the class Block Person
    /// reports for its Mailcow half; `error` is the answer of a route that
    /// only changes Mailcow (`403 confirm_required`, `409 mailcow_*`).
    Refused {
        /// The class.
        failure: MailcowFailure,
        /// The API error.
        error: crate::api::error::AppError,
    },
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
    /// Its address (as [`crate::mailcow::client::normalise_address`] writes
    /// it: the domain in lower case).
    pub address: String,
    /// Its display name in Mailcow.
    pub name: String,
    /// When it was made in Mailcow (Unix seconds), if known.
    pub created_at: Option<i64>,
    /// Sign-in is blocked in Mailcow (`active: 2`).
    pub sign_in_blocked: bool,
    /// The mailbox is turned off in Mailcow (`active: 0`).
    pub turned_off: bool,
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

    /// The check before a change, for the administrator `current` (a route
    /// already refused the recovery sign-in). The default asks for a fresh
    /// Confirm It Is You when they have two-step verification on.
    ///
    /// # Errors
    ///
    /// An unexpected failure (the database); a refusal is [`Gate::Refused`].
    fn gate_change<'a>(
        &'a self,
        current: &'a CurrentSession,
        _ip: IpAddr,
        now: i64,
    ) -> BoxFuture<'a, ApiResult<Gate>> {
        Box::pin(async move {
            if current.session.user.two_step_enabled {
                if let Err(error) = crate::api::account::require_proof(current, now) {
                    return Ok(Gate::Refused {
                        failure: MailcowFailure::ConfirmRequired,
                        error,
                    });
                }
            }
            Ok(Gate::Open)
        })
    }

    /// The calls have their own time limits: a change is then never cut off
    /// from outside (it may have been sent), only reads are.
    fn bounds_itself(&self) -> bool {
        false
    }
}

/// "Mailcow control is not set up" to everything: a stand-in for tests (the
/// server uses the adapter, which says the same while no connection is saved).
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

/// [`MailcowControl::set_sign_in_blocked`] within `budget`, unless the
/// implementation [bounds itself](MailcowControl::bounds_itself): then it is
/// never cut off, since cutting it after the change was sent would lose what
/// Mailcow did.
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
    if c.bounds_itself() {
        return c.set_sign_in_blocked(address, blocked).await;
    }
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
