//! Watching an account's Inbox with IMAP IDLE ([`crate::watch`]): the
//! engine's side, [`super::OwnerHandle::watch_inbox`].
//!
//! One call is one watcher connection, from the sign-in to `LOGOUT`. It holds
//! the account's gate shared (so removing the account signals it and waits
//! for it to end) and one of the engine's watcher connection slots
//! ([`super::EngineLimits::max_watchers`], never waited for), never the sync
//! lock: it changes nothing and syncs nothing, it only reports changes.

use std::sync::atomic::{AtomicBool, Ordering};

use tokio::time::Instant;

use super::{account_not_found, removal, Access, Scope};
use crate::background::Attempt;
use crate::error::{Error, Result};
use crate::imap::session::{IdleEnd, IdleTimes, Selected, Session};
use crate::model::{AccountId, FolderRole};
use crate::secret::SecretKind;
use crate::store::FolderSyncState;
use crate::watch::{
    WatchControl, WatchEnd, IDLE_QUICK_END, IDLE_QUICK_ENDS, IDLE_REARM, IDLE_SILENCE,
    WATCH_IDLE_START, WATCH_SETUP_TIMEOUT, WATCH_STOP_WAIT,
};

/// Why an IDLE was ended from our side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// The loop asked.
    Stopped,
    /// The password or servers changed.
    Settings,
    /// The account is being removed.
    Removed,
}

/// Ends a session politely, waiting at most [`WATCH_STOP_WAIT`].
async fn logout_within(session: Session) {
    let _ = tokio::time::timeout(WATCH_STOP_WAIT, session.logout()).await;
}

/// What the store knows of the account's Inbox: its sync state and how many
/// of its messages it holds.
type KnownInbox = Option<(FolderSyncState, u32)>;

/// Whether what `EXAMINE` reported differs from what the store knows of the
/// Inbox, so that mail came (or changed) since the last sync: another
/// `UIDVALIDITY` or `UIDNEXT`, another `HIGHESTMODSEQ` when both have one,
/// else another message count. Unknown counts as behind.
pub(super) fn inbox_behind(selected: &Selected, known: KnownInbox) -> bool {
    let Some((state, count)) = known else {
        return true;
    };
    if state.uidvalidity.is_none()
        || state.uidvalidity != selected.uidvalidity
        || state.uidnext.is_none()
        || state.uidnext != selected.uidnext
    {
        return true;
    }
    match (state.highestmodseq, selected.highestmodseq) {
        (Some(stored), Some(now)) => stored != now,
        _ => count != selected.exists,
    }
}

impl Scope {
    /// Remembers whether the account's server offers `IDLE` (seen by a sync).
    pub(super) fn note_idle(&self, account: AccountId, offered: bool) {
        self.inner()
            .idle_offered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(account, offered);
    }

    /// Forgets it (the account was removed, or its servers changed).
    pub(super) fn forget_idle(&self, account: AccountId) {
        self.inner()
            .idle_offered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&account);
    }

    /// Pretends a sync saw `IDLE` (tests of a server that stopped offering it).
    #[cfg(test)]
    pub(crate) fn note_idle_for_tests(&self, account: AccountId) {
        self.note_idle(account, true);
    }

    fn idle_offered(&self, account: AccountId) -> bool {
        self.inner()
            .idle_offered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&account)
            .copied()
            .unwrap_or(false)
    }

    /// What the store knows of the account's Inbox ([`inbox_behind`]).
    async fn known_inbox(&self, account: AccountId) -> Result<KnownInbox> {
        let owner = self.owner.clone();
        self.db()
            .read(move |s| {
                let Some(inbox) = s
                    .folders(&owner, account)?
                    .into_iter()
                    .find(|f| f.role == Some(FolderRole::Inbox))
                else {
                    return Ok(None);
                };
                Ok(Some((s.sync_state(inbox.id)?, inbox.total_count)))
            })
            .await
    }

    /// See [`super::OwnerHandle::watch_inbox`].
    #[allow(clippy::too_many_lines)] // one watcher, from the checks to LOGOUT, in order
    pub(crate) async fn watch_inbox(
        &self,
        id: AccountId,
        mut control: WatchControl,
    ) -> Result<WatchEnd> {
        // Another owner's account is not found, before anything else.
        self.account(id).await?;
        if control.is_stopped() {
            return Ok(WatchEnd::Stopped);
        }
        if !self.idle_offered(id) {
            return Ok(WatchEnd::NotOffered);
        }
        // Listening for a password or server change before the account is
        // read: a change saved meanwhile is never missed.
        // The gate is held from here, so the counter listened to is the one
        // the account's changes move.
        let gate = self.engine.gate(id)?;
        let mut settings = gate.gate.settings.subscribe();
        settings.mark_unchanged();
        let access = self.access(id, Access::Shared).await?;
        let removing = access.removing.clone();
        let activity = access.gate.gate.activity.clone();
        // From here the password may reach the server.
        let sent = AtomicBool::new(false);
        let setup = async {
            let permit = self.inner().watch_connections.acquire(&self.owner).await?;
            let password = self
                .secret_get(id, SecretKind::ImapPassword)
                .await?
                .ok_or(Error::MissingSecret(id.0))?;
            let mut session = self
                .inner()
                .connector
                .connect(&access.account.config.imap)
                .await
                .map_err(Error::connect("IMAP"))?;
            session.hold(permit);
            session.limit_for_watching();
            sent.store(true, Ordering::SeqCst);
            session
                .login(access.account.config.login_name(), &password)
                .await?;
            drop(password);
            if !session.has("IDLE") {
                logout_within(session).await;
                return Ok(None);
            }
            // Read-only: nothing this connection sends can change the Inbox.
            let selected = session.examine("INBOX").await?;
            Ok::<_, Error>(Some((session, selected)))
        };
        let setup = async {
            tokio::time::timeout(WATCH_SETUP_TIMEOUT, setup)
                .await
                .map_err(|_| Error::Timeout("opening the Inbox to watch it"))?
        };
        // Asked to stop (or the account changed) while connecting: nothing to
        // end politely yet.
        let opened = tokio::select! {
            opened = setup => opened,
            () = control.stopped() => return Ok(WatchEnd::Stopped),
            () = removal(removing.clone()) => return Err(account_not_found(id)),
            _ = settings.changed() => return Ok(WatchEnd::Restart),
        };
        let opened = match opened {
            Ok(opened) => opened,
            Err(e) => return self.not_reached(id, e, sent.load(Ordering::SeqCst)),
        };
        let Some((mut session, selected)) = opened else {
            // The server no longer offers IDLE: not watched until a sync
            // finds it again.
            self.note_idle(id, false);
            return Ok(WatchEnd::NotOffered);
        };
        tracing::debug!(owner = %self.owner, account = %id, "watching the Inbox");
        let notify = control.notifier();
        let mut changed = move || notify(activity.last());
        // Mail that came while no watcher was connected (since the last sync,
        // or during a reconnect): one report.
        if inbox_behind(&selected, self.known_inbox(id).await.ok().flatten()) {
            changed();
        }
        let mut quick_ends = 0u32;
        let ending = loop {
            let stop = async {
                tokio::select! {
                    () = control.stopped() => Ending::Stopped,
                    () = removal(removing.clone()) => Ending::Removed,
                    _ = settings.changed() => Ending::Settings,
                }
            };
            let begun = Instant::now();
            let times = IdleTimes {
                until: begun + IDLE_REARM,
                silence: IDLE_SILENCE,
                start_wait: WATCH_IDLE_START,
                done_wait: WATCH_STOP_WAIT,
            };
            let end = match session.idle(times, stop, &mut changed).await {
                Ok(end) => end,
                Err(e) if !session.has_idled() => {
                    return self.not_reached(id, e, true);
                }
                Err(e) => return Err(e),
            };
            match end {
                IdleEnd::Rearm => quick_ends = 0,
                IdleEnd::ServerEnded => {
                    if begun.elapsed() < IDLE_QUICK_END {
                        quick_ends += 1;
                        if quick_ends > IDLE_QUICK_ENDS {
                            return Err(Error::protocol("the server keeps ending IDLE at once"));
                        }
                    } else {
                        quick_ends = 0;
                    }
                }
                IdleEnd::Stopped(ending) => break ending,
            }
        };
        if ending == Ending::Removed {
            // The removal waits for this: the connection is dropped at once,
            // without waiting on the server.
            drop(session);
            return Err(account_not_found(id));
        }
        if session
            .end_idle(WATCH_STOP_WAIT, &mut changed)
            .await
            .is_ok()
        {
            logout_within(session).await;
        }
        tracing::debug!(owner = %self.owner, account = %id, "stopped watching the Inbox");
        match ending {
            Ending::Stopped | Ending::Removed => Ok(WatchEnd::Stopped),
            Ending::Settings => Ok(WatchEnd::Restart),
        }
    }

    /// A watcher that failed with `e` before it reached IDLE. A refused
    /// password, a network failure before the password was `sent`, no free
    /// slot and the like are the error; anything after the password was sent
    /// (an answer to the sign-in that is neither OK nor a refusal, a
    /// time-out, `EXAMINE` or `IDLE` refused) waits for the account's next
    /// sync that works, so the watcher signs in no more often than syncs do.
    fn not_reached(&self, id: AccountId, e: Error, sent: bool) -> Result<WatchEnd> {
        let mail = self.client_error(&e);
        if !sent || Attempt::of_error(&mail) == Attempt::PasswordRefused {
            return Err(e);
        }
        let code = mail.code;
        tracing::debug!(
            owner = %self.owner,
            account = %id,
            code = ?code,
            "the Inbox watcher did not reach IDLE; waiting for a sync"
        );
        Ok(WatchEnd::AwaitSync)
    }
}
