//! Calendars subscribed by address (calendar-next.html, view 5, decisions
//! 12 to 14; the rules are in [`crate::calendar::subscribe`] and the
//! fetcher in [`crate::calendar_feed`]).
//!
//! - **Ids first**: the account and the calendar are looked up within the
//!   owner and the accounts the scope sees; a foreign id is "not found".
//! - **Fetched by WeMailIt**: by this engine (the server for the web client,
//!   the app for the desktop), never by the mail server, one fetch per
//!   person at a time and [`crate::calendar_feed::FETCHES_AT_ONCE`] in all.
//! - **Nothing is lost**: a fetch that fails, an answer that cannot be read,
//!   or an empty calendar where there were events changes nothing stored;
//!   removing keeps the calendar with its events under Recently Deleted.
//! - **Never logged**: the address (it may hold a private key); its host is
//!   logged at debug level by the fetcher only.

use std::collections::HashSet;
use std::sync::Arc;

use super::calendar_write::blocking;
use super::contacts::unix_now;
use super::{Inner, Scope};
use crate::calendar::file::{self, CalendarFile};
use crate::calendar::subscribe::{
    address_host, subscription_name, FeedProblem, Refresh, RefreshOutcome, RemovedSubscription,
    SubscribeOutcome, SubscriptionsRefreshed, MAX_NAME_CHARS, MAX_SUBSCRIPTIONS_PER_ACCOUNT,
};
use crate::calendar::Calendar;
use crate::calendar_feed::{Fetched, Validators};
use crate::dav::{host_key, DavKind};
use crate::error::{Error, Result};
use crate::model::{AccountId, DavCollectionId};
use crate::owner::OwnerId;
use crate::store::{
    CreateRefused, FetchRecord, ItemIndex, NewItem, NewSubscription, SubscriptionRow, SyncEnd,
    SyncState,
};

/// Most subscriptions refreshed by one background pass of a person (the
/// rest wait for the next pass).
pub const DUE_PER_PASS: usize = 4;

/// The account has as many subscriptions as it may.
const TOO_MANY: &str = "This account already has 20 subscribed calendars (removed ones under \
                        Recently Deleted count too). Remove one before adding another";

fn calendar_not_found(id: DavCollectionId) -> Error {
    Error::NotFound {
        what: "calendar",
        id: id.0,
    }
}

/// The one fetch of a person running ([`Inner::feed_turns`]), given back
/// when dropped.
struct FeedTurn {
    inner: Arc<Inner>,
    owner: OwnerId,
}

impl FeedTurn {
    fn take(inner: &Arc<Inner>, owner: &OwnerId) -> Option<Self> {
        let mut turns = inner.feed_turns.lock().ok()?;
        turns.insert(owner.clone()).then(|| Self {
            inner: Arc::clone(inner),
            owner: owner.clone(),
        })
    }
}

impl Drop for FeedTurn {
    fn drop(&mut self) {
        if let Ok(mut turns) = self.inner.feed_turns.lock() {
            turns.remove(&self.owner);
        }
    }
}

/// The stored key (and made-up path) of an event identity of a feed: a
/// digest of its `UID`, so the same event keeps its place at each refresh.
fn item_key(uid: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, uid.as_bytes());
    let mut out = String::with_capacity(36);
    for b in digest.as_ref().iter().take(16) {
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{b:02x}"));
    }
    out.push_str(".ics");
    out
}

/// A name the person typed, as kept (one plain line, `None` when empty).
fn asked_name(name: Option<&str>) -> Option<String> {
    name.map(|n| {
        crate::contacts::vcard::clean_line(n, MAX_NAME_CHARS)
            .trim()
            .to_owned()
    })
    .filter(|n| !n.is_empty())
}

/// How a fetch and read of an address ended.
enum Read {
    File(CalendarFile, Validators),
    Unchanged,
}

impl Scope {
    /// One fetch of `url` for this person: their turn, a slot of the
    /// engine's, the fetch, and the reading of the answer as a calendar file
    /// (on the blocking pool).
    async fn read_feed(
        &self,
        url: &url::Url,
        validators: &Validators,
    ) -> Result<std::result::Result<Read, FeedProblem>> {
        let Some(_turn) = FeedTurn::take(&self.engine.inner, &self.owner) else {
            return Ok(Err(FeedProblem::Busy));
        };
        let feeds = self.feeds();
        let _slot = match feeds.slot().await {
            Ok(slot) => slot,
            Err(p) => return Ok(Err(p)),
        };
        let (bytes, got) = match feeds.fetch(url, validators).await {
            Ok(Fetched::Body(bytes, got)) => (bytes, got),
            Ok(Fetched::NotModified) => return Ok(Ok(Read::Unchanged)),
            Err(p) => return Ok(Err(p)),
        };
        let read = blocking(move || file::split(&bytes)).await?;
        Ok(match read {
            Ok(file) => Ok(Read::File(file, got)),
            Err(p) => Err(FeedProblem::of_file(p)),
        })
    }

    /// Puts the events of `file` in subscription `id` (account `account`,
    /// filed under `host`) as the site has them now: each identity stored
    /// or replaced, those the site no longer has removed. Nothing is
    /// removed when a storage limit left something out. Returns the
    /// problem, if any (what fits is stored).
    async fn mirror(
        &self,
        account: AccountId,
        id: DavCollectionId,
        host: &str,
        file: CalendarFile,
    ) -> Result<Option<FeedProblem>> {
        let caps = self.dav_caps();
        let items = blocking(move || {
            file.items
                .into_iter()
                .map(|item| {
                    let key = item_key(&item.uid);
                    let index = ItemIndex::of(DavKind::Calendar, &item.raw);
                    (key, item.raw, index)
                })
                .collect::<Vec<_>>()
        })
        .await?;
        let owner = self.owner.clone();
        let host = host.to_owned();
        self.db()
            .call(move |s| {
                let Some(generation) = s.begin_dav_full_sync(&owner, account, id, &host)? else {
                    return Ok(Some(FeedProblem::NotFound));
                };
                let new: Vec<NewItem<'_>> = items
                    .iter()
                    .map(|(key, raw, index)| NewItem {
                        href: key,
                        key,
                        etag: None,
                        raw,
                        index,
                    })
                    .collect();
                let Some(stored) = s.store_dav_items(&owner, account, id, &host, &new, caps)?
                else {
                    return Ok(Some(FeedProblem::NotFound));
                };
                let seen: Vec<String> = items.iter().map(|(k, _, _)| k.clone()).collect();
                let full = stored.limit.is_none();
                s.end_dav_round(
                    &owner,
                    account,
                    id,
                    &host,
                    &SyncEnd {
                        removed: &[],
                        seen: &seen,
                        full_gen: Some(generation),
                        state: if full {
                            SyncState::Complete {
                                token: None,
                                ctag: None,
                            }
                        } else {
                            SyncState::Keep
                        },
                    },
                )?;
                Ok((!full).then_some(FeedProblem::TooLargeToKeep))
            })
            .await
    }

    /// Calendar `id` of account `account` on `host`, as the list shows it.
    async fn listed_calendar(
        &self,
        account: AccountId,
        host: String,
        id: DavCollectionId,
    ) -> Result<Calendar> {
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.calendars(&owner, account, &host))
            .await?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| calendar_not_found(id))
    }

    /// Subscription `id` of this person on an account the scope sees.
    async fn subscription_row(&self, id: DavCollectionId) -> Result<SubscriptionRow> {
        let visible = self.calendar_visible().await?;
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.subscription(&owner, &visible, id))
            .await?
            .ok_or_else(|| calendar_not_found(id))
    }

    /// [`OwnerHandle::subscribe_calendar`](crate::OwnerHandle::subscribe_calendar).
    pub(crate) async fn subscribe_calendar(
        &self,
        account: AccountId,
        address: String,
        name: Option<String>,
        refresh: Refresh,
    ) -> Result<SubscribeOutcome> {
        let host = host_key(&self.account(account).await?.config.imap.host);
        let url = match self.feeds().normalize(&address) {
            Ok(url) => url,
            Err(p) => return Ok(SubscribeOutcome::Refused(p)),
        };
        let owner = self.owner.clone();
        let count = self
            .db()
            .read(move |s| s.subscription_count(&owner, account))
            .await?;
        if count >= MAX_SUBSCRIPTIONS_PER_ACCOUNT {
            return Err(Error::Refused(TOO_MANY.into()));
        }
        let (file, got) = match self.read_feed(&url, &Validators::default()).await? {
            Ok(Read::File(file, got)) => (file, got),
            // Nothing was sent, so nothing can be unchanged.
            Ok(Read::Unchanged) => return Ok(SubscribeOutcome::Refused(FeedProblem::NotCalendar)),
            Err(p) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %account,
                    outcome = p.as_str(),
                    "calendar subscription refused"
                );
                return Ok(SubscribeOutcome::Refused(p));
            }
        };
        let name = subscription_name(
            asked_name(name.as_deref()).as_deref(),
            file.name.as_deref(),
            &address_host(&url),
        );
        let token = crate::contacts::edit::new_uid()?;
        let owner = self.owner.clone();
        let (h, n, a, t) = (host.clone(), name, url.to_string(), token);
        let made = self
            .db()
            .call(move |s| {
                s.create_subscription(
                    &owner,
                    &NewSubscription {
                        account,
                        host: &h,
                        name: &n,
                        address: &a,
                        refresh,
                        token: &t,
                    },
                )
            })
            .await?;
        let id = match made {
            Ok(id) => id,
            Err(CreateRefused::TooMany) => return Err(Error::Refused(TOO_MANY.into())),
            Err(CreateRefused::AccountGone) => {
                return Err(Error::NotFound {
                    what: "account",
                    id: account.0,
                })
            }
        };
        let left_out = file.left_out;
        let problem = self.mirror(account, id, &host, file).await?;
        self.record(id, &got, left_out, problem).await?;
        tracing::info!(
            owner = %self.owner,
            account = %account,
            calendar = id.0,
            "calendar subscribed"
        );
        Ok(SubscribeOutcome::Subscribed(
            self.listed_calendar(account, host, id).await?,
        ))
    }

    /// Records how a fetch ended.
    async fn record(
        &self,
        id: DavCollectionId,
        got: &Validators,
        left_out: u32,
        problem: Option<FeedProblem>,
    ) -> Result<()> {
        let got = got.clone();
        self.db()
            .call(move |s| {
                s.record_subscription_fetch(
                    id,
                    &match problem {
                        Some(p) => FetchRecord::Failed(p),
                        None => FetchRecord::Fetched {
                            etag: got.etag.as_deref(),
                            last_modified: got.last_modified.as_deref(),
                            left_out,
                        },
                    },
                )
            })
            .await
    }

    /// Fetches subscription `row` again; the problem, if it failed (what was
    /// stored stays).
    async fn refresh_row(&self, row: &SubscriptionRow) -> Result<Option<FeedProblem>> {
        let url = match self.feeds().normalize(&row.address) {
            Ok(url) => url,
            Err(p) => {
                self.record(row.id, &Validators::default(), 0, Some(p))
                    .await?;
                return Ok(Some(p));
            }
        };
        let sent = Validators {
            etag: row.etag.clone(),
            last_modified: row.last_modified.clone(),
        };
        let problem = match self.read_feed(&url, &sent).await? {
            Ok(Read::Unchanged) => {
                // As before: the same validators, the same events.
                let id = row.id;
                self.db()
                    .call(move |s| s.record_subscription_fetch(id, &FetchRecord::Unchanged))
                    .await?;
                return Ok(None);
            }
            Ok(Read::File(file, got)) => {
                if file.items.is_empty() && row.items > 0 {
                    Some(FeedProblem::Emptied)
                } else {
                    let left_out = file.left_out;
                    let problem = self.mirror(row.account, row.id, &row.host, file).await?;
                    if problem.is_none() {
                        self.record(row.id, &got, left_out, None).await?;
                        return Ok(None);
                    }
                    problem
                }
            }
            Err(p) => Some(p),
        };
        if problem != Some(FeedProblem::Busy) {
            self.record(row.id, &Validators::default(), 0, problem)
                .await?;
        }
        tracing::info!(
            owner = %self.owner,
            account = %row.account,
            calendar = row.id.0,
            outcome = problem.map_or("refreshed", FeedProblem::as_str),
            "calendar subscription refresh"
        );
        Ok(problem)
    }

    /// [`OwnerHandle::refresh_calendar_subscription`](crate::OwnerHandle::refresh_calendar_subscription).
    pub(crate) async fn refresh_calendar_subscription(
        &self,
        id: DavCollectionId,
    ) -> Result<RefreshOutcome> {
        let row = self.subscription_row(id).await?;
        if row.removed {
            return Err(calendar_not_found(id));
        }
        let problem = self.refresh_row(&row).await?;
        Ok(RefreshOutcome {
            calendar: self.listed_calendar(row.account, row.host, id).await?,
            problem,
        })
    }

    /// [`OwnerHandle::update_calendar_subscription`](crate::OwnerHandle::update_calendar_subscription).
    pub(crate) async fn update_calendar_subscription(
        &self,
        id: DavCollectionId,
        name: Option<String>,
        refresh: Option<Refresh>,
    ) -> Result<Calendar> {
        let row = self.subscription_row(id).await?;
        if row.removed {
            return Err(calendar_not_found(id));
        }
        let name = match name {
            Some(n) => Some(asked_name(Some(&n)).ok_or_else(|| {
                Error::invalid_config("name", "a subscribed calendar needs a name")
            })?),
            None => None,
        };
        self.db()
            .call(move |s| s.update_subscription(id, name.as_deref(), refresh))
            .await?;
        self.listed_calendar(row.account, row.host, id).await
    }

    /// [`OwnerHandle::remove_calendar_subscription`](crate::OwnerHandle::remove_calendar_subscription).
    pub(crate) async fn remove_calendar_subscription(&self, id: DavCollectionId) -> Result<()> {
        let row = self.subscription_row(id).await?;
        if row.removed {
            return Err(calendar_not_found(id));
        }
        self.db().call(move |s| s.remove_subscription(id)).await?;
        tracing::info!(
            owner = %self.owner,
            account = %row.account,
            calendar = id.0,
            "calendar subscription removed (kept under Recently Deleted)"
        );
        Ok(())
    }

    /// [`OwnerHandle::restore_calendar_subscription`](crate::OwnerHandle::restore_calendar_subscription).
    pub(crate) async fn restore_calendar_subscription(
        &self,
        id: DavCollectionId,
    ) -> Result<Calendar> {
        let row = self.subscription_row(id).await?;
        if !row.removed {
            return Err(calendar_not_found(id));
        }
        self.db().call(move |s| s.restore_subscription(id)).await?;
        self.listed_calendar(row.account, row.host, id).await
    }

    /// [`OwnerHandle::removed_calendar_subscriptions`](crate::OwnerHandle::removed_calendar_subscriptions).
    pub(crate) async fn removed_calendar_subscriptions(&self) -> Result<Vec<RemovedSubscription>> {
        let visible = self.calendar_visible().await?;
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.removed_subscriptions(&owner, &visible, now))
            .await
    }

    /// [`OwnerHandle::refresh_due_subscriptions`](crate::OwnerHandle::refresh_due_subscriptions).
    pub(crate) async fn refresh_due_subscriptions(&self) -> Result<SubscriptionsRefreshed> {
        let visible = self.calendar_visible().await?;
        let owner = self.owner.clone();
        let now = unix_now();
        let due = self
            .db()
            .read(move |s| s.due_subscriptions(&owner, &visible, now, DUE_PER_PASS))
            .await?;
        let mut done = SubscriptionsRefreshed::default();
        let mut seen: HashSet<DavCollectionId> = HashSet::new();
        for id in due {
            if !seen.insert(id) {
                continue;
            }
            let Ok(row) = self.subscription_row(id).await else {
                continue;
            };
            match self.refresh_row(&row).await {
                Ok(None) => done.refreshed += 1,
                Ok(Some(FeedProblem::Busy)) => break,
                Ok(Some(_)) | Err(_) => done.failed += 1,
            }
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identity_keeps_its_stored_key() {
        assert_eq!(item_key("a@b"), item_key("a@b"));
        assert_ne!(item_key("a@b"), item_key("a@c"));
        assert_eq!(item_key("x").get(32..), Some(".ics"));
        assert_eq!(item_key("x").len(), 36);
    }

    #[test]
    fn a_typed_name_is_one_plain_line() {
        assert_eq!(asked_name(Some("  ")), None);
        assert_eq!(asked_name(None), None);
        assert_eq!(
            asked_name(Some(" UK\nHolidays ")).as_deref(),
            Some("UK Holidays")
        );
    }
}
