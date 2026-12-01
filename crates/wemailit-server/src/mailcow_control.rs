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
//!   only a [`MailcowFailure`] class.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// A boxed future, so the trait stays object safe without `async_trait`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How long one Mailcow call may take before it counts as "not answering".
pub const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// What WeMailIt can do in Mailcow (the Mailcow Status card).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailcowState {
    /// No Mailcow address or API key: nothing in Mailcow can be read or changed.
    NotSetUp,
    /// A read-only key: mailboxes can be read, sign-in cannot be blocked.
    ReadOnly,
    /// A read-write key: mailboxes can be read and sign-in blocked or allowed.
    ChangesAllowed,
    /// Set up, but Mailcow did not answer the last check.
    NotAnswering,
}

impl MailcowState {
    /// The API value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSetUp => "not_set_up",
            Self::ReadOnly => "read_only",
            Self::ChangesAllowed => "changes_allowed",
            Self::NotAnswering => "not_answering",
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
    /// The key can only read.
    ReadOnly,
    /// Mailcow did not answer in time.
    NotAnswering,
    /// Mailcow answered and refused the change.
    Refused,
    /// Mailcow has no such mailbox.
    NoSuchMailbox,
}

impl MailcowFailure {
    /// The stored and API value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSetUp => "not_set_up",
            Self::ReadOnly => "read_only",
            Self::NotAnswering => "not_answering",
            Self::Refused => "refused",
            Self::NoSuchMailbox => "no_such_mailbox",
        }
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

/// "Mailcow control is not set up": the only implementation this build has.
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

/// [`MailcowControl::status`] with [`CALL_TIMEOUT`]: too slow is "not answering".
pub async fn status(c: &dyn MailcowControl) -> MailcowStatus {
    match tokio::time::timeout(CALL_TIMEOUT, c.status()).await {
        Ok(s) => s,
        Err(_) => MailcowStatus {
            state: MailcowState::NotAnswering,
            checked_at: None,
        },
    }
}

/// [`MailcowControl::mailboxes`] with [`CALL_TIMEOUT`].
///
/// # Errors
///
/// The failure class, [`MailcowFailure::NotAnswering`] when too slow.
pub async fn mailboxes(c: &dyn MailcowControl) -> Result<MailcowMailboxes, MailcowFailure> {
    tokio::time::timeout(CALL_TIMEOUT, c.mailboxes())
        .await
        .unwrap_or(Err(MailcowFailure::NotAnswering))
}

/// [`MailcowControl::set_sign_in_blocked`] with [`CALL_TIMEOUT`].
///
/// # Errors
///
/// The failure class, [`MailcowFailure::NotAnswering`] when too slow.
pub async fn set_sign_in_blocked(
    c: &dyn MailcowControl,
    address: &str,
    blocked: bool,
) -> Result<(), MailcowFailure> {
    tokio::time::timeout(CALL_TIMEOUT, c.set_sign_in_blocked(address, blocked))
        .await
        .unwrap_or(Err(MailcowFailure::NotAnswering))
}
