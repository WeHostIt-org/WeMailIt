//! The contacts operations of an owner's scope ([`crate::contacts`]).
//!
//! - Every operation keeps to the accounts the scope sees, each with the
//!   mail host it points at now ([`Visible`]); ids are looked up within
//!   them, so another owner's (or a hidden account's) address book or
//!   contact is "not found", exactly like a missing one.
//! - A contacts sync of an account (discovery, then a sync of each address
//!   book found, through the DAV base) asked for by the person runs in a
//!   task of its own, so it goes on when the caller stops waiting; one per
//!   owner and account at a time (a second request joins the running one),
//!   and one per owner at a time (`Inner::contacts_turns`): the accounts of
//!   a person sync one after another, never at once. Its state is kept in
//!   memory ([`ContactsRun`]): a restart forgets it, the stored contacts
//!   stay.
//! - Background sync runs an account's contacts sync after its mail sync,
//!   in the same slot ([`Scope::sync_contacts_in_background`]): only when
//!   due (see [`crate::contacts::CONTACTS_BACKGROUND_INTERVAL`] and
//!   [`crate::contacts::CONTACTS_BACKGROUND_RETRY`]), never waiting for the
//!   owner's turn, and dropped when it gives way. A request that joined it
//!   then carries it on in a task of its own.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;

use super::{account_not_found, Scope};
use crate::contacts::edit::NotEditable;
use crate::contacts::vcard::{read_card, ReadCard};
use crate::contacts::{
    AccountBooks, Completion, ContactCard, ContactPage, ContactQuery, ContactsBackground,
    ContactsOutcome, ContactsSync, ContactsSyncState, Recipients, SenderMatch, SenderQuery,
    CONTACTS_BACKGROUND_INTERVAL, CONTACTS_BACKGROUND_RETRY, MAX_CONTACTS_PAGE, MAX_QUERY_CHARS,
    MAX_QUERY_WORDS, MAX_RECIPIENTS, MAX_RECIPIENT_IDS, MAX_SENDERS, MAX_SENDER_CHARS,
};
use crate::dav::{host_key, DavDiscovery, DavKind, DavSync};
use crate::error::{Error, Result};
use crate::model::{Account, AccountId, DavItemId};
use crate::store::Visible;

/// A contacts sync of one account, as [`super::Inner`] keeps it.
#[derive(Debug)]
pub(crate) struct ContactsRun {
    state: ContactsSyncState,
    /// The mail host the state is about.
    host: String,
    /// Becomes `true` when the sync ends.
    done: watch::Sender<bool>,
    /// The running sync is background sync's.
    background: bool,
    /// A request joined the running background sync: if it gives way, the
    /// sync goes on in a task of its own.
    asked: bool,
    /// The state before the running background sync started, restored when
    /// it gives way and nobody asked for it.
    before: Option<ContactsSyncState>,
}

pub(super) fn contact_not_found(id: DavItemId) -> Error {
    Error::NotFound {
        what: "contact",
        id: id.0,
    }
}

fn runs_poisoned() -> Error {
    Error::Internal("contacts sync lock poisoned".into())
}

pub(super) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Refuses search or completion text over the limits.
fn check_text(field: &'static str, text: &str) -> Result<()> {
    if text.chars().count() > MAX_QUERY_CHARS {
        return Err(Error::invalid_config(
            field,
            format!("must be at most {MAX_QUERY_CHARS} characters"),
        ));
    }
    if text.split_whitespace().count() > MAX_QUERY_WORDS {
        return Err(Error::invalid_config(
            field,
            format!("must be at most {MAX_QUERY_WORDS} words"),
        ));
    }
    Ok(())
}

/// Whether a background contacts sync is due after `state` at `now` (Unix
/// seconds): never while one runs; after one that synced, once
/// [`CONTACTS_BACKGROUND_INTERVAL`] has passed; after any other end, once
/// [`CONTACTS_BACKGROUND_RETRY`] has.
fn background_due(state: &ContactsSyncState, now: i64) -> bool {
    match state {
        ContactsSyncState::Idle => true,
        ContactsSyncState::Running { .. } => false,
        ContactsSyncState::Finished { at, outcome } => {
            let wait = match outcome {
                ContactsOutcome::Synced { .. } => CONTACTS_BACKGROUND_INTERVAL,
                _ => CONTACTS_BACKGROUND_RETRY,
            };
            let wait = i64::try_from(wait.as_secs()).unwrap_or(i64::MAX);
            now >= at.saturating_add(wait)
        }
    }
}

/// A background contacts sync in progress: dropped before [`Self::end`]
/// (it gave way), it either hands the sync on to a task of its own (a
/// request joined it) or puts the state back as it was.
struct BackgroundRun {
    scope: Scope,
    id: AccountId,
    host: String,
    ended: bool,
}

impl BackgroundRun {
    fn end(mut self, outcome: ContactsOutcome) {
        self.ended = true;
        self.scope.set_contacts_state(
            self.id,
            &self.host,
            ContactsSyncState::Finished {
                at: unix_now(),
                outcome,
            },
            true,
        );
    }
}

impl Drop for BackgroundRun {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let Ok(mut runs) = self.scope.inner().contacts_runs.lock() else {
            return;
        };
        let key = (self.scope.owner.clone(), self.id);
        let Some(run) = runs.get_mut(&key).filter(|r| r.host == self.host) else {
            return;
        };
        let carry_on = run.asked && tokio::runtime::Handle::try_current().is_ok();
        if carry_on {
            // Asked for meanwhile: it goes on as if asked for.
            run.background = false;
            run.asked = false;
            run.before = None;
            drop(runs);
            let scope = self.scope.clone();
            let (id, host) = (self.id, self.host.clone());
            tokio::spawn(async move { scope.contacts_task(id, host).await });
        } else {
            run.state = run.before.take().unwrap_or(ContactsSyncState::Idle);
            run.background = false;
            run.asked = false;
            run.done.send_replace(true);
        }
    }
}

impl Scope {
    /// The accounts this scope sees, with their current mail hosts.
    pub(super) async fn visible(&self) -> Result<Vec<Visible>> {
        Ok(self
            .accounts()
            .await?
            .into_iter()
            .map(|a| Visible {
                account: a.id,
                host: host_key(&a.config.imap.host),
            })
            .collect())
    }

    /// The contacts sync state of `account` (this owner's, on its current
    /// host), its contacts stored now and when they were last synced.
    async fn contacts_sync_of(&self, account: &Account) -> Result<ContactsSync> {
        let host = host_key(&account.config.imap.host);
        let (state, background) = {
            let runs = self
                .inner()
                .contacts_runs
                .lock()
                .map_err(|_| runs_poisoned())?;
            runs.get(&(self.owner.clone(), account.id))
                .filter(|r| r.host == host)
                .map_or((ContactsSyncState::Idle, false), |r| {
                    let running = matches!(r.state, ContactsSyncState::Running { .. });
                    (r.state.clone(), running && r.background)
                })
        };
        let owner = self.owner.clone();
        let id = account.id;
        let (contacts, last_synced_at) = self
            .db()
            .read(move |s| s.account_contacts(&owner, id, &host))
            .await?;
        Ok(ContactsSync {
            state,
            contacts,
            last_synced_at,
            background,
        })
    }

    /// The owner's turn for contacts syncs (one at a time per owner).
    pub(super) fn contacts_turn(&self) -> Arc<tokio::sync::Mutex<()>> {
        let mut turns = self
            .inner()
            .contacts_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Turns nobody holds or waits for are dropped (bounded by owners
        // with a contacts sync now).
        turns.retain(|_, t| Arc::strong_count(t) > 1);
        turns
            .entry(self.owner.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Whether a contacts sync state of account `id` is kept (tests).
    #[cfg(test)]
    pub(crate) fn has_contacts_run(&self, id: AccountId) -> bool {
        self.inner()
            .contacts_runs
            .lock()
            .is_ok_and(|runs| runs.contains_key(&(self.owner.clone(), id)))
    }

    /// Forgets the contacts sync state of account `id` (it was removed).
    pub(super) fn forget_contacts_run(&self, id: AccountId) {
        if let Ok(mut runs) = self.inner().contacts_runs.lock() {
            runs.remove(&(self.owner.clone(), id));
        }
    }

    /// [`OwnerHandle::address_books`](crate::OwnerHandle::address_books).
    pub(crate) async fn address_books(&self) -> Result<Vec<AccountBooks>> {
        let mut out = Vec::new();
        for account in self.accounts().await? {
            let owner = self.owner.clone();
            let id = account.id;
            let host = host_key(&account.config.imap.host);
            let books = self
                .db()
                .read(move |s| s.address_books(&owner, id, &host))
                .await?;
            let sync = self.contacts_sync_of(&account).await?;
            out.push(AccountBooks {
                account: id,
                books,
                sync,
            });
        }
        Ok(out)
    }

    /// [`OwnerHandle::contacts_sync`](crate::OwnerHandle::contacts_sync).
    pub(crate) async fn contacts_sync(&self, id: AccountId) -> Result<ContactsSync> {
        let account = self.account(id).await?;
        self.contacts_sync_of(&account).await
    }

    /// [`OwnerHandle::sync_contacts`](crate::OwnerHandle::sync_contacts).
    pub(crate) async fn sync_contacts(
        &self,
        id: AccountId,
        wait: Duration,
    ) -> Result<ContactsSync> {
        let account = self.account(id).await?;
        let host = host_key(&account.config.imap.host);
        let key = (self.owner.clone(), id);
        let mut done = {
            let mut runs = self
                .inner()
                .contacts_runs
                .lock()
                .map_err(|_| runs_poisoned())?;
            let running = runs
                .get_mut(&key)
                .filter(|r| r.host == host && matches!(r.state, ContactsSyncState::Running { .. }));
            if let Some(run) = running {
                // A background sync joined goes on by itself if it gives way.
                if run.background {
                    run.asked = true;
                }
                run.done.subscribe()
            } else {
                let (tx, rx) = watch::channel(false);
                runs.insert(
                    key.clone(),
                    ContactsRun {
                        state: ContactsSyncState::Running {
                            started_at: unix_now(),
                            finding: true,
                            books_done: 0,
                            books_total: 0,
                        },
                        host: host.clone(),
                        done: tx,
                        background: false,
                        asked: false,
                        before: None,
                    },
                );
                let scope = self.clone();
                tokio::spawn(async move { scope.contacts_task(id, host).await });
                rx
            }
        };
        let _ = tokio::time::timeout(wait, done.wait_for(|d| *d)).await;
        self.contacts_sync_of(&account).await
    }

    /// A contacts sync asked for, in a task of its own: waits for the
    /// owner's turn, runs, and records how it ended.
    async fn contacts_task(self, id: AccountId, host: String) {
        let turn = self.contacts_turn();
        let _turn = turn.lock().await;
        let outcome = self.run_contacts_sync(id).await;
        self.set_contacts_state(
            id,
            &host,
            ContactsSyncState::Finished {
                at: unix_now(),
                outcome,
            },
            true,
        );
    }

    /// [`OwnerHandle::sync_contacts_in_background`](crate::OwnerHandle::sync_contacts_in_background).
    pub(crate) async fn sync_contacts_in_background(
        &self,
        id: AccountId,
    ) -> Result<ContactsBackground> {
        let account = self.account(id).await?;
        let host = host_key(&account.config.imap.host);
        let key = (self.owner.clone(), id);
        let turn = self.contacts_turn();
        // Never waits for the owner's turn: the caller holds the sync slot.
        let Ok(_turn) = turn.try_lock() else {
            return Ok(ContactsBackground::Busy);
        };
        {
            let mut runs = self
                .inner()
                .contacts_runs
                .lock()
                .map_err(|_| runs_poisoned())?;
            let before = runs.get(&key).filter(|r| r.host == host).map(|r| &r.state);
            if let Some(state) = before {
                if matches!(state, ContactsSyncState::Running { .. }) {
                    return Ok(ContactsBackground::Busy);
                }
                if !background_due(state, unix_now()) {
                    return Ok(ContactsBackground::NotDue);
                }
            }
            let before = before.cloned();
            let (tx, _) = watch::channel(false);
            runs.insert(
                key,
                ContactsRun {
                    state: ContactsSyncState::Running {
                        started_at: unix_now(),
                        finding: true,
                        books_done: 0,
                        books_total: 0,
                    },
                    host: host.clone(),
                    done: tx,
                    background: true,
                    asked: false,
                    before,
                },
            );
        }
        let run = BackgroundRun {
            scope: self.clone(),
            id,
            host,
            ended: false,
        };
        let outcome = self.run_contacts_sync(id).await;
        run.end(outcome.clone());
        Ok(ContactsBackground::Ran(outcome))
    }

    /// Sets the state of the contacts sync of `id` (on `host`); `end`
    /// tells waiters it ended.
    fn set_contacts_state(&self, id: AccountId, host: &str, state: ContactsSyncState, end: bool) {
        let Ok(mut runs) = self.inner().contacts_runs.lock() else {
            return;
        };
        if let Some(run) = runs.get_mut(&(self.owner.clone(), id)) {
            if run.host == host {
                run.state = state;
                if end {
                    run.background = false;
                    run.asked = false;
                    run.before = None;
                    run.done.send_replace(true);
                }
            }
        }
    }

    /// Finds the account's address books and syncs each of them.
    async fn run_contacts_sync(&self, id: AccountId) -> ContactsOutcome {
        let failed = |scope: &Scope, err: &Error| {
            tracing::info!(
                owner = %scope.owner,
                account = %id,
                error = %err,
                "contacts sync failed"
            );
            ContactsOutcome::Failed {
                error: scope.client_error(err),
            }
        };
        // Upkeep: Recently Deleted copies past 30 days go now, not only
        // when someone lists them.
        let now = unix_now();
        if let Err(e) = self.db().call(move |s| s.purge_expired_deleted(now)).await {
            tracing::info!(owner = %self.owner, error = %e, "Recently Deleted upkeep failed");
        }
        // Upkeep: this owner's address books gone from the server more than
        // 30 days ago are forgotten now, even when discovery then fails.
        let owner = self.owner.clone();
        match self
            .db()
            .call(move |s| s.forget_gone_collections(&owner, DavKind::Contacts, now))
            .await
        {
            Ok(0) => {}
            Ok(n) => tracing::info!(owner = %self.owner, books = n, "forgot gone address books"),
            Err(e) => tracing::info!(owner = %self.owner, error = %e, "gone books upkeep failed"),
        }
        let host = match self.account(id).await {
            Ok(a) => host_key(&a.config.imap.host),
            Err(e) => return failed(self, &e),
        };
        let collections = match self.discover_dav(id, DavKind::Contacts).await {
            Ok(DavDiscovery::Found { collections, .. }) => collections,
            Ok(DavDiscovery::NoneFound { tried }) => return ContactsOutcome::NoneFound { tried },
            Ok(DavDiscovery::SignInRefused) => return ContactsOutcome::SignInRefused,
            Ok(DavDiscovery::Unavailable { reason }) => {
                return ContactsOutcome::Unavailable { reason }
            }
            Err(e) => return failed(self, &e),
        };
        let books: Vec<_> = collections.into_iter().filter(|c| c.shown).collect();
        let total = u32::try_from(books.len()).unwrap_or(u32::MAX);
        let started_at = unix_now();
        let mut complete = true;
        for (done, book) in books.iter().enumerate() {
            self.set_contacts_state(
                id,
                &host,
                ContactsSyncState::Running {
                    started_at,
                    finding: false,
                    books_done: u32::try_from(done).unwrap_or(u32::MAX),
                    books_total: total,
                },
                false,
            );
            match self.sync_dav_collection(book.id).await {
                Ok(DavSync::Synced(report)) => complete &= report.complete,
                Ok(DavSync::TooLargeToKeep { limit, .. }) => {
                    return ContactsOutcome::TooLargeToKeep { limit }
                }
                Ok(DavSync::SignInRefused) => return ContactsOutcome::SignInRefused,
                Ok(DavSync::Unavailable { reason }) => {
                    return ContactsOutcome::Unavailable { reason }
                }
                // A book dropped by the discovery meanwhile: the others go on.
                Err(Error::NotFound { .. }) => {}
                Err(e) => return failed(self, &e),
            }
        }
        ContactsOutcome::Synced {
            books: total,
            complete,
        }
    }

    /// [`OwnerHandle::contacts`](crate::OwnerHandle::contacts).
    pub(crate) async fn contacts(&self, query: ContactQuery) -> Result<ContactPage> {
        check_text("contacts.text", &query.text)?;
        if query.limit == 0 || query.limit > MAX_CONTACTS_PAGE {
            return Err(Error::invalid_config(
                "contacts.limit",
                format!("must be 1 to {MAX_CONTACTS_PAGE}"),
            ));
        }
        let mut visible = self.visible().await?;
        if let Some(account) = query.account {
            visible.retain(|v| v.account == account);
            if visible.is_empty() {
                return Err(account_not_found(account));
            }
        }
        if let Some(book) = query.book {
            let owner = self.owner.clone();
            let stored = self
                .db()
                .read(move |s| s.dav_collection(&owner, book))
                .await?;
            let ok = stored.as_ref().is_some_and(|c| {
                c.public.kind == DavKind::Contacts
                    && c.public.shown
                    && visible
                        .iter()
                        .any(|v| v.account == c.public.account && v.host == c.host)
            });
            if !ok {
                return Err(Error::NotFound {
                    what: "address book",
                    id: book.0,
                });
            }
        }
        let owner = self.owner.clone();
        self.db()
            .read(move |s| {
                s.contacts(
                    &owner,
                    &visible,
                    query.book,
                    query.show,
                    &query.text,
                    query.sort,
                    query.offset,
                    query.limit,
                )
            })
            .await
    }

    /// [`OwnerHandle::contact`](crate::OwnerHandle::contact).
    pub(crate) async fn contact(&self, id: DavItemId) -> Result<ContactCard> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let stored = self
            .db()
            .read(move |s| s.contact(&owner, &visible, id))
            .await?
            .ok_or_else(|| contact_not_found(id))?;
        // Reading the card (photo included) is bounded work on its bytes.
        let raw = stored.raw;
        let list = stored.summary.list;
        let (card, edit, list_edit) = tokio::task::spawn_blocking(move || {
            let card = read_card(&raw, true);
            if list {
                let list_edit = crate::contacts::lists::list_editable(&raw);
                (card, Err(NotEditable::List), list_edit)
            } else {
                let edit = crate::contacts::edit::editor_fields(&raw);
                (card, edit, Err(NotEditable::List))
            }
        })
        .await
        .map_err(|_| Error::Internal("reading a contact stopped".into()))?;
        let (editable, fields) = if stored.summary.list {
            // A list is changed with Edit List, never the contact editor.
            if stored.summary.read_only {
                (Err(NotEditable::ReadOnlyBook), None)
            } else if stored.etag.is_none() {
                (Err(NotEditable::NoVersion), None)
            } else {
                (list_edit, None)
            }
        } else if stored.summary.read_only {
            (Err(NotEditable::ReadOnlyBook), None)
        } else {
            match edit {
                Ok(_) if stored.etag.is_none() => (Err(NotEditable::NoVersion), None),
                Ok(fields) => (Ok(()), Some(fields)),
                Err(why) => (Err(why), None),
            }
        };
        Ok(ContactCard {
            summary: stored.summary,
            book_name: stored.book_name,
            card: match card {
                ReadCard::Card(card) => Ok(card),
                ReadCard::Unreadable(why) => Err(why),
            },
            revision: stored.etag,
            editable,
            fields,
            list: stored.list,
        })
    }

    /// [`OwnerHandle::contact_recipients`](crate::OwnerHandle::contact_recipients).
    pub(crate) async fn contact_recipients(&self, ids: Vec<DavItemId>) -> Result<Recipients> {
        if ids.is_empty() || ids.len() > MAX_RECIPIENT_IDS {
            return Err(Error::invalid_config(
                "contacts",
                format!("must be 1 to {MAX_RECIPIENT_IDS} contacts"),
            ));
        }
        let mut unique: Vec<DavItemId> = Vec::with_capacity(ids.len());
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            if seen.insert(id) {
                unique.push(id);
            }
        }
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.recipients(&owner, &visible, &unique, MAX_RECIPIENTS))
            .await?
            .map_err(contact_not_found)
    }

    /// [`OwnerHandle::complete_addresses`](crate::OwnerHandle::complete_addresses).
    pub(crate) async fn complete_addresses(&self, text: String, limit: u32) -> Result<Completion> {
        check_text("complete.text", &text)?;
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        self.db()
            .read(move |s| s.complete(&owner, &visible, &text, limit))
            .await
    }

    /// [`OwnerHandle::check_senders`](crate::OwnerHandle::check_senders).
    pub(crate) async fn check_senders(
        &self,
        senders: Vec<SenderQuery>,
    ) -> Result<Vec<SenderMatch>> {
        if senders.len() > MAX_SENDERS {
            return Err(Error::invalid_config(
                "senders",
                format!("must be at most {MAX_SENDERS}"),
            ));
        }
        let too_long = senders.iter().any(|s| {
            s.address.chars().count() > MAX_SENDER_CHARS
                || s.name
                    .as_ref()
                    .is_some_and(|n| n.chars().count() > MAX_SENDER_CHARS)
        });
        if too_long {
            return Err(Error::invalid_config(
                "senders",
                format!("addresses and names must be at most {MAX_SENDER_CHARS} characters"),
            ));
        }
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.check_senders(&owner, &visible, &senders))
            .await
    }

    /// [`OwnerHandle::forget_recent`](crate::OwnerHandle::forget_recent).
    pub(crate) async fn forget_recent(&self, address: Option<String>) -> Result<u32> {
        if let Some(a) = &address {
            if a.trim().is_empty() || a.chars().count() > MAX_SENDER_CHARS {
                return Err(Error::invalid_config("address", "must be an email address"));
            }
        }
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        self.db()
            .call(move |s| s.forget_recent(&owner, &visible, address.as_deref()))
            .await
    }

    /// Records Recently Written To after a message from `account` was
    /// accepted for `recipients`; a failure is logged, never the send's.
    pub(super) async fn record_recent(
        &self,
        account: AccountId,
        recipients: Vec<(String, Option<String>)>,
    ) {
        if recipients.is_empty() {
            return;
        }
        let owner = self.owner.clone();
        let at = unix_now();
        let result = self
            .db()
            .call(move |s| s.record_recent(&owner, account, &recipients, at))
            .await;
        if let Err(err) = result {
            tracing::warn!(
                owner = %self.owner,
                account = %account,
                error = %err,
                "recording recent addresses failed"
            );
        }
    }
}
