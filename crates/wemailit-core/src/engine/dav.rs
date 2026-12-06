//! The calendar and contacts operations of an owner's scope ([`crate::dav`]).
//!
//! - Every operation starts from an id the caller gave and looks it up
//!   within the owner (and the scope's visible accounts): another owner's
//!   account or collection is "not found", exactly like a missing one.
//! - Discovery and sync run under the account's gate ([`Access::Shared`]):
//!   removing the account ends them with "not found". One of them per
//!   account at a time ([`DavClaim`]); pointing the account at another mail
//!   host ([`Scope::update_servers`]) ends the running one, waits for it to
//!   end, and holds the claim until the change is saved.
//! - The session goes to the account's IMAP host as stored when the
//!   operation started, with the password read for it; the host is read
//!   again after the password, and every write to the store checks, in its
//!   transaction, that the account still points at the host the data came
//!   from. So nothing found on an old host is stored under a new one, and
//!   the password saved for a new host never goes to the old one.
//! - A refused sign-in and an unusable service are outcomes
//!   ([`DavDiscovery`], [`DavSync`]), not errors, and never mark the
//!   account as needing its password: its mail may work with it. So is a
//!   storage cap ([`DavSync::TooLargeToKeep`]).

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use super::{account_not_found, Access, Inner, Scope};
use crate::dav::client::DavSession;
use crate::dav::discover::{self, Discovered};
use crate::dav::sync::{self, Round};
use crate::dav::{
    host_key, unavailable, DavCollection, DavDiscovery, DavItem, DavKind, DavStorageLimit, DavSync,
    DavSyncMethod, DavSyncReport, DavUnavailable, MAX_SYNC_ROUNDS, MULTIGET_BATCH,
};
use crate::error::{Error, Result};
use crate::model::{Account, AccountId, DavCollectionId, Paging};
use crate::secret::SecretKind;
use crate::store::{Cap, DavCaps, ItemIndex, NewItem, StoredCollection, SyncEnd, SyncState};

/// Most items in one page of [`Scope::dav_items`].
pub(crate) const MAX_ITEMS_PAGE: u32 = 100;

/// The running DAV operation of an account, as [`Inner::dav_busy`] holds it.
#[derive(Debug)]
pub(crate) struct DavRun {
    /// Set to ask the operation to end.
    cancel: watch::Sender<bool>,
    /// Closed when the operation's claim is dropped.
    ended: watch::Receiver<()>,
}

/// One discovery or sync per account at a time (or a change of the
/// account's mail host); released when dropped.
pub(super) struct DavClaim {
    inner: Arc<Inner>,
    id: AccountId,
    cancelled: watch::Receiver<bool>,
    /// Dropped with the claim, after it left the map: tells a waiting
    /// [`DavClaim::take_over`] that the operation ended.
    _ended: watch::Sender<()>,
}

fn dav_lock_poisoned() -> Error {
    Error::Internal("DAV claim lock poisoned".into())
}

fn repointed() -> Error {
    Error::Busy(
        "The mail server of this account was changed while its calendars and contacts were \
         being updated; try again"
            .into(),
    )
}

impl DavClaim {
    /// Inserts a claim for `id` into `busy` (which has none).
    fn insert(inner: &Arc<Inner>, busy: &mut HashMap<AccountId, DavRun>, id: AccountId) -> Self {
        let (cancel, cancelled) = watch::channel(false);
        let (ended_tx, ended) = watch::channel(());
        busy.insert(id, DavRun { cancel, ended });
        Self {
            inner: inner.clone(),
            id,
            cancelled,
            _ended: ended_tx,
        }
    }

    /// The claim for a discovery or sync of `id`; busy while another runs.
    pub(super) fn take(inner: &Arc<Inner>, id: AccountId) -> Result<Self> {
        let mut busy = inner.dav_busy.lock().map_err(|_| dav_lock_poisoned())?;
        if busy.contains_key(&id) {
            return Err(Error::Busy(
                "The calendars and contacts of this account are being updated; try again in a \
                 moment"
                    .into(),
            ));
        }
        Ok(Self::insert(inner, &mut busy, id))
    }

    /// The claim for a change of `id`'s mail host: a running discovery or
    /// sync is asked to end and waited for (at most `limit`, then busy), so
    /// none runs, and none starts, until the claim is dropped.
    pub(super) async fn take_over(
        inner: &Arc<Inner>,
        id: AccountId,
        limit: Duration,
    ) -> Result<Self> {
        let deadline = Instant::now() + limit;
        loop {
            let mut ended = {
                let mut busy = inner.dav_busy.lock().map_err(|_| dav_lock_poisoned())?;
                match busy.get(&id) {
                    None => return Ok(Self::insert(inner, &mut busy, id)),
                    Some(run) => {
                        run.cancel.send_replace(true);
                        run.ended.clone()
                    }
                }
            };
            // Ends with an error once the claim's sender is dropped.
            let wait = async { while ended.changed().await.is_ok() {} };
            if tokio::time::timeout_at(deadline, wait).await.is_err() {
                return Err(Error::Busy(
                    "The calendars and contacts of this account are being updated; try again \
                     in a moment"
                        .into(),
                ));
            }
        }
    }

    /// Runs `work` until it ends or the claim is cancelled (the account's
    /// mail host is being changed).
    pub(super) async fn until_cancelled<T>(
        &self,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut cancelled = self.cancelled.clone();
        tokio::select! {
            biased;
            _ = cancelled.wait_for(|c| *c) => Err(repointed()),
            result = work => result,
        }
    }
}

impl Drop for DavClaim {
    fn drop(&mut self) {
        if let Ok(mut busy) = self.inner.dav_busy.lock() {
            busy.remove(&self.id);
        }
    }
}

/// A session with the account's DAV service, or why there is none.
pub(super) enum DavOpen {
    Unavailable(DavUnavailable),
    SignInRefused,
    /// Signed in (as far as Basic tells before the first answer); the host
    /// ([`host_key`]) it talks to.
    Ready(Box<DavSession>, String),
}

/// How an error of a DAV exchange ends the operation: a state, or an error
/// worded for the service.
pub(super) enum Ended {
    Unavailable(DavUnavailable),
    SignInRefused,
    Failed(Error),
}

pub(super) fn ended(err: Error) -> Ended {
    if let Some(reason) = unavailable(&err) {
        return Ended::Unavailable(reason);
    }
    match err {
        Error::AuthenticationFailed(_) => Ended::SignInRefused,
        // Not the service's: the account went away, a limit, the store.
        e @ (Error::NotFound { .. }
        | Error::Busy(_)
        | Error::MissingSecret(_)
        | Error::Store(_)
        | Error::Internal(_)) => Ended::Failed(e),
        other => Ended::Failed(Error::dav(other)),
    }
}

pub(super) fn collection_not_found(id: DavCollectionId) -> Error {
    Error::NotFound {
        what: "calendar or address book",
        id: id.0,
    }
}

/// What a sync has done so far.
#[derive(Debug, Default)]
struct Tally {
    changed: u32,
    removed: u32,
    too_large: u32,
    /// Members the server left out (the round is not complete).
    missing: u32,
    limit: Option<DavStorageLimit>,
}

/// The collection a sync works on, and where it stores.
struct Target<'a> {
    stored: &'a StoredCollection,
    host: &'a str,
    caps: DavCaps,
}

impl Scope {
    /// Opens a session with the DAV service of `account`'s mail host under
    /// the owner's connection limits, signing in with the saved mail user
    /// name and password, for an operation ending by `deadline`.
    pub(super) async fn open_dav(&self, account: &Account, deadline: Instant) -> Result<DavOpen> {
        let connector = self.inner().dav.clone();
        // The policy first: a refused address is a state, and no password
        // is read for it.
        if let Err(e) = connector.check_account(&account.config) {
            let e = Error::connect("DAV")(e);
            return Ok(match unavailable(&e) {
                Some(reason) => DavOpen::Unavailable(reason),
                None => DavOpen::Unavailable(DavUnavailable::NotAllowed),
            });
        }
        let password = self
            .secret_get(account.id, SecretKind::ImapPassword)
            .await?
            .ok_or(Error::MissingSecret(account.id.0))?;
        // The password read is for the host stored now: never send it to
        // the one this operation started with if that changed meanwhile.
        let current = self.account(account.id).await?;
        let host = host_key(&account.config.imap.host);
        if host_key(&current.config.imap.host) != host {
            return Err(account_not_found(account.id));
        }
        let permit = self.inner().connections.acquire(&self.owner).await?;
        match connector
            .open(
                &account.config,
                account.config.login_name(),
                &password,
                Some(permit),
                deadline,
            )
            .await
        {
            Ok(session) => Ok(DavOpen::Ready(Box::new(session), host)),
            Err(e) => match ended(e) {
                Ended::Unavailable(reason) => Ok(DavOpen::Unavailable(reason)),
                Ended::SignInRefused => Ok(DavOpen::SignInRefused),
                Ended::Failed(e) => Err(e),
            },
        }
    }

    /// The storage caps of this engine.
    pub(super) fn dav_caps(&self) -> DavCaps {
        let limits = &self.inner().limits;
        DavCaps::new(
            Cap {
                items: limits.max_dav_items_per_account,
                bytes: limits.max_dav_bytes_per_account,
            },
            Cap {
                items: limits.max_dav_items_per_owner,
                bytes: limits.max_dav_bytes_per_owner,
            },
        )
    }

    /// [`OwnerHandle::discover_dav`](crate::OwnerHandle::discover_dav).
    pub(crate) async fn discover_dav(&self, id: AccountId, kind: DavKind) -> Result<DavDiscovery> {
        let access = self.access(id, Access::Shared).await?;
        let claim = DavClaim::take(&self.engine.inner, id)?;
        let account = access.account.clone();
        let times = self.inner().dav.times();
        let deadline = Instant::now() + times.discovery;
        let work = async {
            let (mut session, host) = match self.open_dav(&account, deadline).await? {
                DavOpen::Unavailable(reason) => return Ok(Err(Ended::Unavailable(reason))),
                DavOpen::SignInRefused => return Ok(Err(Ended::SignInRefused)),
                DavOpen::Ready(session, host) => (session, host),
            };
            Ok(match discover::discover(&mut session, kind).await {
                Ok(found) => Ok((found, host)),
                Err(e) => Err(ended(e)),
            })
        };
        let outcome = Box::pin(access.interruptible(claim.until_cancelled(async {
            tokio::time::timeout_at(deadline, Box::pin(work))
                .await
                .map_err(|_| {
                    Error::dav(Error::Timeout(
                        "the calendar and contacts service took too long",
                    ))
                })?
        })))
        .await?;
        let discovery = match outcome {
            Err(Ended::Unavailable(reason)) => DavDiscovery::Unavailable { reason },
            Err(Ended::SignInRefused) => DavDiscovery::SignInRefused,
            Err(Ended::Failed(e)) => return Err(e),
            Ok((Discovered::NoneFound(tried), _)) => DavDiscovery::NoneFound { tried },
            Ok((
                Discovered::Found {
                    collections,
                    skipped,
                },
                host,
            )) => {
                let owner = self.owner.clone();
                // Gone address books or calendars are kept within the
                // account's caps (each kind on its own), apart from (never
                // counted with) the ones still listed.
                let gone_cap = self.dav_caps().account;
                let stored = access
                    .interruptible(claim.until_cancelled(self.db().call(move |s| {
                        s.replace_dav_collections(&owner, id, kind, &host, &collections, gone_cap)
                    })))
                    .await?
                    .ok_or_else(|| account_not_found(id))?;
                DavDiscovery::Found {
                    collections: stored,
                    skipped,
                }
            }
        };
        tracing::info!(
            owner = %self.owner,
            account = %id,
            kind = kind.as_str(),
            outcome = discovery_name(&discovery),
            "DAV discovery"
        );
        Ok(discovery)
    }

    /// [`OwnerHandle::dav_collections`](crate::OwnerHandle::dav_collections).
    pub(crate) async fn dav_collections(
        &self,
        id: AccountId,
        kind: DavKind,
    ) -> Result<Vec<DavCollection>> {
        self.account(id).await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.dav_collections(&owner, id, kind))
            .await
    }

    /// The stored collection `id` of this owner, on an account this scope
    /// sees and on that account's current host.
    pub(super) async fn stored_collection(&self, id: DavCollectionId) -> Result<StoredCollection> {
        let owner = self.owner.clone();
        let stored = self
            .db()
            .read(move |s| s.dav_collection(&owner, id))
            .await?
            .ok_or_else(|| collection_not_found(id))?;
        let account = self
            .account(stored.public.account)
            .await
            .map_err(|_| collection_not_found(id))?;
        if host_key(&account.config.imap.host) != stored.host {
            return Err(collection_not_found(id));
        }
        Ok(stored)
    }

    /// [`OwnerHandle::set_dav_collection_shown`](crate::OwnerHandle::set_dav_collection_shown).
    pub(crate) async fn set_dav_collection_shown(
        &self,
        id: DavCollectionId,
        shown: bool,
    ) -> Result<DavCollection> {
        self.stored_collection(id).await?;
        let owner = self.owner.clone();
        let updated = self
            .db()
            .call(move |s| {
                if !s.set_dav_collection_shown(&owner, id, shown)? {
                    return Ok(None);
                }
                s.dav_collection(&owner, id)
            })
            .await?;
        updated
            .map(|c| c.public)
            .ok_or_else(|| collection_not_found(id))
    }

    /// [`OwnerHandle::dav_items`](crate::OwnerHandle::dav_items).
    pub(crate) async fn dav_items(
        &self,
        id: DavCollectionId,
        paging: Paging,
    ) -> Result<Vec<DavItem>> {
        self.stored_collection(id).await?;
        let paging = Paging {
            offset: paging.offset,
            limit: paging.limit.clamp(1, MAX_ITEMS_PAGE),
        };
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.dav_items(&owner, id, paging))
            .await
    }

    /// [`OwnerHandle::sync_dav_collection`](crate::OwnerHandle::sync_dav_collection).
    pub(crate) async fn sync_dav_collection(&self, id: DavCollectionId) -> Result<DavSync> {
        let first = self.stored_collection(id).await?;
        let account_id = first.public.account;
        let access = self.access(account_id, Access::Shared).await?;
        let claim = DavClaim::take(&self.engine.inner, account_id)?;
        // Again under the gate and the claim: a discovery may have dropped it.
        let stored = self.stored_collection(id).await?;
        let account = access.account.clone();
        let times = self.inner().dav.times();
        let deadline = Instant::now() + times.sync;
        let work = async {
            let (mut session, host) = match self.open_dav(&account, deadline).await? {
                DavOpen::Unavailable(reason) => return Ok(Err(Ended::Unavailable(reason))),
                DavOpen::SignInRefused => return Ok(Err(Ended::SignInRefused)),
                DavOpen::Ready(session, host) => (session, host),
            };
            if host != stored.host {
                return Err(collection_not_found(id));
            }
            let target = Target {
                stored: &stored,
                host: &host,
                caps: self.dav_caps(),
            };
            match self.run_sync(&mut session, &target).await {
                Ok(done) => Ok(Ok(done)),
                Err(e) => Ok(Err(ended(e))),
            }
        };
        let outcome = Box::pin(access.interruptible(claim.until_cancelled(async {
            tokio::time::timeout_at(deadline, Box::pin(work))
                .await
                .map_err(|_| {
                    Error::dav(Error::Timeout(
                        "the calendar and contacts service took too long",
                    ))
                })?
        })))
        .await?;
        let sync = match outcome {
            Ok((report, None)) => DavSync::Synced(report),
            Ok((report, Some(limit))) => DavSync::TooLargeToKeep { limit, report },
            Err(Ended::Unavailable(reason)) => DavSync::Unavailable { reason },
            Err(Ended::SignInRefused) => DavSync::SignInRefused,
            Err(Ended::Failed(e)) => return Err(e),
        };
        tracing::info!(
            owner = %self.owner,
            account = %account_id,
            collection = id.0,
            outcome = sync_name(&sync),
            "DAV sync"
        );
        Ok(sync)
    }

    /// Fetches the members at `paths` in batches of [`MULTIGET_BATCH`] and
    /// stores each batch, stopping at a storage cap (also before fetching,
    /// when the cap is already full); `known` follows what was stored.
    /// Returns the keys of known members the server said are gone.
    async fn fetch_and_store(
        &self,
        session: &mut DavSession,
        target: &Target<'_>,
        paths: &[String],
        known: &mut HashMap<String, Option<String>>,
        tally: &mut Tally,
    ) -> Result<Vec<String>> {
        let id = target.stored.public.id;
        let account = target.stored.public.account;
        let caps = target.caps;
        let mut gone = Vec::new();
        for paths in paths.chunks(MULTIGET_BATCH) {
            let owner = self.owner.clone();
            let full = self
                .db()
                .read(move |s| s.dav_cap_full(&owner, account, id, caps))
                .await?;
            if let Some(limit) = full {
                tally.limit = Some(limit);
                break;
            }
            let batch = sync::fetch(
                session,
                target.stored.public.kind,
                &target.stored.public.href,
                paths,
            )
            .await?;
            tally.too_large += batch.too_large;
            tally.missing += batch.missing;
            gone.extend(
                batch
                    .gone
                    .iter()
                    .filter(|k| known.contains_key(*k))
                    .cloned(),
            );
            if batch.items.is_empty() {
                continue;
            }
            let owner = self.owner.clone();
            let host = target.host.to_owned();
            let items = batch.items;
            // Read the cards or events first, on the blocking pool and
            // without the store's writer (S1: never parse under the lock).
            let kind = target.stored.public.kind;
            let (items, indexes) = tokio::task::spawn_blocking(move || {
                let indexes: Vec<ItemIndex> =
                    items.iter().map(|i| ItemIndex::of(kind, &i.body)).collect();
                (items, indexes)
            })
            .await
            .map_err(|_| Error::Internal("reading the fetched items stopped".into()))?;
            let (done, items) = self
                .db()
                .call(move |s| {
                    let new: Vec<NewItem<'_>> = items
                        .iter()
                        .zip(&indexes)
                        .map(|(i, index)| NewItem {
                            href: &i.href,
                            key: &i.key,
                            etag: i.etag.as_deref(),
                            raw: &i.body,
                            index,
                        })
                        .collect();
                    let done = s.store_dav_items(&owner, account, id, &host, &new, caps)?;
                    // Only what `known` needs comes back, not the bytes.
                    let keys: Vec<(String, Option<String>)> =
                        items.into_iter().map(|i| (i.key, i.etag)).collect();
                    Ok(done.map(|d| (d, keys)))
                })
                .await?
                .ok_or_else(|| collection_not_found(id))?;
            tally.changed += done.stored;
            if done.limit.is_none() {
                known.extend(items);
            }
            if let Some(limit) = done.limit {
                tally.limit = Some(limit);
                break;
            }
        }
        Ok(gone)
    }

    /// Ends a round in the store; counts what it removed.
    async fn end_round(
        &self,
        target: &Target<'_>,
        removed: Vec<String>,
        seen: Vec<String>,
        full_gen: Option<i64>,
        state: SyncState<'_>,
        tally: &mut Tally,
    ) -> Result<()> {
        let id = target.stored.public.id;
        let account = target.stored.public.account;
        let owner = self.owner.clone();
        let host = target.host.to_owned();
        let state = match state {
            SyncState::Keep => OwnedState::Keep,
            SyncState::Resume(t) => OwnedState::Resume(t.to_owned()),
            SyncState::Complete { token, ctag } => {
                OwnedState::Complete(token.map(str::to_owned), ctag.map(str::to_owned))
            }
        };
        let n = self
            .db()
            .call(move |s| {
                let state = match &state {
                    OwnedState::Keep => SyncState::Keep,
                    OwnedState::Resume(t) => SyncState::Resume(t),
                    OwnedState::Complete(token, ctag) => SyncState::Complete {
                        token: token.as_deref(),
                        ctag: ctag.as_deref(),
                    },
                };
                let end = SyncEnd {
                    removed: &removed,
                    seen: &seen,
                    full_gen,
                    state,
                };
                s.end_dav_round(&owner, account, id, &host, &end)
            })
            .await?
            .ok_or_else(|| collection_not_found(id))?;
        tally.removed = tally.removed.saturating_add(n);
        Ok(())
    }

    /// The `sync-collection` rounds of [`Self::run_sync`]. `None` when the
    /// server offers no sync report (or refused the token before anything
    /// was listed), so the ctag and `ETag` listing takes over.
    async fn sync_rounds(
        &self,
        session: &mut DavSession,
        target: &Target<'_>,
        url: &url::Url,
        known: &mut HashMap<String, Option<String>>,
        tally: &mut Tally,
        token_refused: &mut bool,
    ) -> Result<Option<(DavSyncReport, Option<DavStorageLimit>)>> {
        let stored = target.stored;
        let id = stored.public.id;
        let mut token = stored.sync_token.clone().unwrap_or_default();
        // A full listing (empty token) marks what it lists; one left
        // unfinished by an earlier sync continues with its mark.
        let mut full_gen = (stored.full_pending && !token.is_empty()).then_some(stored.sync_gen);
        let mut method = if token.is_empty() || full_gen.is_some() {
            DavSyncMethod::FullSync
        } else {
            DavSyncMethod::SyncToken
        };
        let mut listed_any = false;
        let mut rounds = 0;
        loop {
            if rounds == MAX_SYNC_ROUNDS {
                tracing::debug!("DAV: more sync rounds than one sync reads; continued later");
                return Ok(Some((report(method, tally, *token_refused, false), None)));
            }
            rounds += 1;
            let round = match sync::sync_round(session, url, &token).await? {
                Round::TokenRefused if !token.is_empty() && !*token_refused => {
                    tracing::debug!("DAV: the sync token was refused; listing everything");
                    *token_refused = true;
                    token.clear();
                    full_gen = None;
                    method = DavSyncMethod::FullSync;
                    continue;
                }
                Round::TokenRefused | Round::NotOffered if !listed_any => return Ok(None),
                Round::TokenRefused | Round::NotOffered => {
                    return Err(Error::protocol(
                        "the DAV server stopped answering its sync report part-way",
                    ))
                }
                Round::Listed(round) => round,
            };
            listed_any = true;
            if token.is_empty() && full_gen.is_none() {
                let (owner, account, host) = (
                    self.owner.clone(),
                    stored.public.account,
                    target.host.to_owned(),
                );
                full_gen = Some(
                    self.db()
                        .call(move |s| s.begin_dav_full_sync(&owner, account, id, &host))
                        .await?
                        .ok_or_else(|| collection_not_found(id))?,
                );
            }
            let (changed, mut removed) = sync::round_changes(&round, known);
            let missing_before = tally.missing;
            let gone = self
                .fetch_and_store(session, target, &changed, known, tally)
                .await?;
            removed.extend(gone);
            removed.sort();
            removed.dedup();
            let round_ok = tally.missing == missing_before && tally.limit.is_none();
            let state = match (round_ok, round.truncated) {
                (false, _) => SyncState::Keep,
                (true, true) => SyncState::Resume(&round.token),
                (true, false) => SyncState::Complete {
                    token: Some(&round.token),
                    ctag: None,
                },
            };
            let seen: Vec<String> = if full_gen.is_some() {
                round.listed.keys().cloned().collect()
            } else {
                Vec::new()
            };
            for key in &removed {
                known.remove(key);
            }
            self.end_round(target, removed, seen, full_gen, state, tally)
                .await?;
            if !round_ok {
                return Ok(Some((
                    report(method, tally, *token_refused, false),
                    tally.limit,
                )));
            }
            if !round.truncated {
                return Ok(Some((report(method, tally, *token_refused, true), None)));
            }
            token = round.token;
        }
    }

    /// Brings the stored copy of `target` up to date. With `sync-collection`
    /// one round at a time (at most [`MAX_SYNC_ROUNDS`]): each round's
    /// changes are fetched and stored, then its token, so progress is kept
    /// whatever ends the sync. Without it, the ctag and `ETag` listing. The
    /// storage cap reached, if any, comes back with the report.
    async fn run_sync(
        &self,
        session: &mut DavSession,
        target: &Target<'_>,
    ) -> Result<(DavSyncReport, Option<DavStorageLimit>)> {
        let stored = target.stored;
        let id = stored.public.id;
        let owner = self.owner.clone();
        let mut known = self
            .db()
            .read(move |s| s.dav_item_etags(&owner, id))
            .await?;
        let url = session.endpoint().url(&stored.public.href)?;
        let mut tally = Tally::default();
        let mut token_refused = false;
        if stored.sync_supported {
            if let Some(done) = self
                .sync_rounds(
                    session,
                    target,
                    &url,
                    &mut known,
                    &mut tally,
                    &mut token_refused,
                )
                .await?
            {
                return Ok(done);
            }
        }

        // The ctag, then every member's ETag.
        let changes =
            sync::etag_changes(session, &url, stored.ctag.as_deref(), &known, token_refused)
                .await?;
        let mut removed = changes.removed;
        let gone = self
            .fetch_and_store(session, target, &changes.changed, &mut known, &mut tally)
            .await?;
        removed.extend(gone);
        removed.sort();
        removed.dedup();
        let complete = tally.missing == 0 && tally.limit.is_none();
        let state = if complete {
            SyncState::Complete {
                token: None,
                ctag: changes.ctag.as_deref(),
            }
        } else {
            SyncState::Keep
        };
        self.end_round(target, removed, Vec::new(), None, state, &mut tally)
            .await?;
        Ok((
            report(changes.method, &tally, token_refused, complete),
            tally.limit,
        ))
    }
}

/// [`SyncState`] with owned strings, to move into the store's thread.
enum OwnedState {
    Keep,
    Resume(String),
    Complete(Option<String>, Option<String>),
}

fn report(
    method: DavSyncMethod,
    tally: &Tally,
    token_refused: bool,
    complete: bool,
) -> DavSyncReport {
    DavSyncReport {
        method,
        changed: tally.changed,
        removed: tally.removed,
        too_large: tally.too_large,
        token_refused,
        complete,
    }
}

fn discovery_name(discovery: &DavDiscovery) -> &'static str {
    match discovery {
        DavDiscovery::Found { .. } => "found",
        DavDiscovery::NoneFound { .. } => "none_found",
        DavDiscovery::SignInRefused => "sign_in_refused",
        DavDiscovery::Unavailable { .. } => "unavailable",
    }
}

fn sync_name(sync: &DavSync) -> &'static str {
    match sync {
        DavSync::Synced(_) => "synced",
        DavSync::TooLargeToKeep { .. } => "too_large_to_keep",
        DavSync::SignInRefused => "sign_in_refused",
        DavSync::Unavailable { .. } => "unavailable",
    }
}
