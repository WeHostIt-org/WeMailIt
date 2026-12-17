//! Calendars subscribed by address (SQLite migration 28, PostgreSQL 7,
//! [`crate::calendar::subscribe`]): WeMailIt's own calendars, kept as a
//! read-only, shared `dav_collections` row with `subscribed` set, never
//! listed with the mail server's collections and never asked of it.
//!
//! As everywhere in the calendar store, a query takes the owner, and the
//! accounts the caller's scope sees with their current host ([`Visible`]);
//! a change to one subscription takes the owner too, so a bare id never
//! reaches another person's row. The address is stored sealed (the engine
//! seals and opens it with the account's calendar feed key, kept beside its
//! mail password) and never leaves the store but for the fetcher: lists
//! carry its host only (`feed_host`).

use wemailit_sql::{params, params_from_iter, OptionalExt, Value};

use super::contacts::visible_clause;
use super::{now, SqlResult, Store, Visible};
use crate::calendar::subscribe::{
    FeedProblem, Refresh, RemovedSubscription, SubscriptionInfo, MAX_SUBSCRIPTIONS_PER_ACCOUNT,
    REMOVED_KEEP_SECS,
};
use crate::contacts::book_name;
use crate::error::Result;
use crate::model::{AccountId, DavCollectionId};
use crate::owner::OwnerId;

/// `subscribed` of a subscription shown in the calendar list.
const ACTIVE: i64 = 1;
/// `subscribed` of a subscription removed (under Recently Deleted).
const REMOVED: i64 = 2;
/// The prefix of a subscription's made-up `href` (never a server path).
const HREF_PREFIX: &str = "wemailit-subscription:";
/// The rows of `c` (a `dav_collections` alias joined to `s`, its
/// `calendar_subscriptions`) that still count: not removed longer ago than
/// [`REMOVED_KEEP_SECS`] before the cut given as the next parameter.
const NOT_EXPIRED: &str = "(c.subscribed = 1 OR s.removed_at >= ?)";
/// Only rows of accounts of the owner given as the next parameter.
const OF_OWNER: &str = "account_id IN (SELECT id FROM accounts WHERE owner = ?)";

/// The cut of [`REMOVED_KEEP_SECS`] at `at`: a subscription removed before
/// it has had its time under Recently Deleted.
fn expiry_cut(at: i64) -> i64 {
    at - REMOVED_KEEP_SECS
}

/// What a calendar list says of a subscription, from its stored row (the
/// columns are `NULL` for a mail-server calendar).
pub(super) fn subscription_info(
    feed_host: Option<String>,
    refresh_secs: Option<i64>,
    fetched_at: Option<i64>,
    failing_since: Option<i64>,
    problem: Option<&str>,
    left_out: Option<i64>,
) -> Option<SubscriptionInfo> {
    Some(SubscriptionInfo {
        host: feed_host?,
        refresh: Refresh::from_seconds(refresh_secs.unwrap_or(0)),
        fetched_at,
        failing_since,
        problem: problem.and_then(FeedProblem::parse),
        left_out: u32::try_from(left_out.unwrap_or(0).max(0)).unwrap_or(u32::MAX),
    })
}

/// A stored subscription with what a refresh needs.
#[derive(Debug, Clone)]
pub(crate) struct SubscriptionRow {
    pub id: DavCollectionId,
    pub account: AccountId,
    /// The host the collection is filed under (the account's mail host).
    pub host: String,
    /// The address, sealed ([`NewSubscription::address`]).
    pub sealed_address: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// When it was last fetched (or tried), Unix seconds.
    pub last_attempt_at: Option<i64>,
    /// Items stored now.
    pub items: i64,
    /// Removed (under Recently Deleted).
    pub removed: bool,
    /// Failed refreshes in a row since the last clean one (SQLite migration
    /// 29, PostgreSQL 8).
    pub failures: u32,
    /// The site asked not to be asked again before this (Unix seconds,
    /// its `Retry-After`), if it did.
    pub not_before: Option<i64>,
    /// Why the last refresh failed, while failing.
    pub problem: Option<FeedProblem>,
}

/// What a fetch of a subscription ended with ([`Store::record_subscription_fetch`]).
#[derive(Debug, Clone)]
pub(crate) enum FetchRecord<'a> {
    /// Read and stored: its validators, the events left out, and a note for
    /// the person when not every event could be kept (a read that worked
    /// all the same: no failure counted, due after its refresh; the note is
    /// shown as the subscription's problem).
    Fetched {
        etag: Option<&'a str>,
        last_modified: Option<&'a str>,
        left_out: u32,
        note: Option<FeedProblem>,
    },
    /// The site said the calendar has not changed since the last fetch (a
    /// note of that read stays).
    Unchanged,
    /// Failed: nothing stored changed but the schedule. One more failure in
    /// a row; due again in `wait_secs` (the engine's back-off), and not
    /// asked by hand before `not_before` when the site said so.
    Failed {
        problem: FeedProblem,
        wait_secs: i64,
        not_before: Option<i64>,
    },
    /// Fetched, but there was no time to read it now (WeMailIt's own
    /// limits): due again in `wait_secs`; neither a failure nor a read.
    Deferred { wait_secs: i64 },
    /// Not fetched: the site's budget was used up. Due again within
    /// `wait_secs` (never later than it was due already); neither a failure
    /// nor a try. Once its last good read (or its making, never read) is
    /// more than `busy_after_periods` of its refresh periods old, `busy` is
    /// shown as its problem, unless it shows one already (security recheck
    /// N4: never postponed in silence for ever).
    Postponed {
        wait_secs: i64,
        busy_after_periods: i64,
    },
}

/// A new subscription ([`Store::create_subscription`]).
#[derive(Debug, Clone)]
pub(crate) struct NewSubscription<'a> {
    pub account: AccountId,
    pub host: &'a str,
    pub name: &'a str,
    /// The address, sealed by the engine (never stored in the clear).
    pub address: &'a str,
    /// The address's host, as shown.
    pub feed_host: &'a str,
    pub refresh: Refresh,
    /// A random token naming it (its made-up `href`).
    pub token: &'a str,
}

/// Why a subscription could not be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CreateRefused {
    /// The account is gone or points at another host now.
    AccountGone,
    /// The account has [`MAX_SUBSCRIPTIONS_PER_ACCOUNT`] already.
    TooMany,
}

impl Store {
    /// Subscriptions of account `account` of `owner` that count toward
    /// [`MAX_SUBSCRIPTIONS_PER_ACCOUNT`] at `at`: shown ones, and removed
    /// ones still under Recently Deleted.
    pub(crate) fn subscription_count(
        &self,
        owner: &OwnerId,
        account: AccountId,
        at: i64,
    ) -> Result<usize> {
        let n: i64 = self.conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
                 JOIN calendar_subscriptions s ON s.collection_id = c.id \
                 WHERE c.account_id = ? AND a.owner = ? AND c.subscribed <> 0 AND {NOT_EXPIRED}"
            ),
            params![account.0, owner.as_str(), expiry_cut(at)],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }

    /// Makes a subscription (its calendar shown, read only, empty; due one
    /// refresh period from now)
    /// for account `new.account` of `owner`, still on `new.host`, if it has
    /// fewer than [`MAX_SUBSCRIPTIONS_PER_ACCOUNT`] that count.
    pub(crate) fn create_subscription(
        &mut self,
        owner: &OwnerId,
        new: &NewSubscription<'_>,
    ) -> Result<std::result::Result<DavCollectionId, CreateRefused>> {
        let tx = super::sql::write_tx(&self.conn)?;
        if super::dav::account_host(&tx, owner, new.account)?.as_deref() != Some(new.host) {
            return Ok(Err(CreateRefused::AccountGone));
        }
        let at = now();
        let n: i64 = tx.query_row(
            &format!(
                "SELECT COUNT(*) FROM dav_collections c \
                 JOIN calendar_subscriptions s ON s.collection_id = c.id \
                 WHERE c.account_id = ? AND c.subscribed <> 0 AND {NOT_EXPIRED}"
            ),
            params![new.account.0, expiry_cut(at)],
            |r| r.get(0),
        )?;
        if usize::try_from(n).unwrap_or(usize::MAX) >= MAX_SUBSCRIPTIONS_PER_ACCOUNT {
            return Ok(Err(CreateRefused::TooMany));
        }
        let href = format!("{HREF_PREFIX}{}", new.token);
        let id: i64 = tx.query_row(
            "INSERT INTO dav_collections (account_id, kind, host, href, href_key, home, \
                 display_name, components, read_only, shown, sync_supported, discovered_at, \
                 shared, subscribed) \
             VALUES (?1, 'calendar', ?2, ?3, ?3, '', ?4, 'VEVENT', 1, 1, 0, ?5, 1, ?6) \
             RETURNING id",
            params![new.account.0, new.host, href, new.name, at, ACTIVE],
            |r| r.get(0),
        )?;
        // Due one refresh period from now, not now: the background pass
        // never picks a row whose Subscribe call is still storing its first
        // read (or undoing it), and that call records the read itself.
        let due = at.saturating_add(new.refresh.seconds());
        tx.execute(
            "INSERT INTO calendar_subscriptions (collection_id, account_id, address, feed_host, \
                 refresh_secs, created_at, next_due_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                new.account.0,
                new.address,
                new.feed_host,
                new.refresh.seconds(),
                at,
                due
            ],
        )?;
        tx.commit()?;
        Ok(Ok(DavCollectionId(id)))
    }

    /// Subscription `id` of `owner`, if it is one of the `visible` accounts
    /// on its current host (removed ones too).
    pub(crate) fn subscription(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: DavCollectionId,
    ) -> Result<Option<SubscriptionRow>> {
        let mut values = vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        Ok(self
            .conn
            .prepare(&format!(
                "SELECT c.id, c.account_id, c.host, s.address, s.etag, s.last_modified, \
                     c.item_count, c.subscribed, s.last_attempt_at, s.failures, s.not_before, \
                     s.problem \
                 FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
                 JOIN calendar_subscriptions s ON s.collection_id = c.id \
                 WHERE c.id = ? AND a.owner = ? AND c.subscribed <> 0 AND {clause}"
            ))?
            .query_row(params_from_iter(values), |r| {
                Ok(SubscriptionRow {
                    id: DavCollectionId(r.get(0)?),
                    account: AccountId(r.get(1)?),
                    host: r.get(2)?,
                    sealed_address: r.get(3)?,
                    etag: r.get(4)?,
                    last_modified: r.get(5)?,
                    items: r.get(6)?,
                    removed: r.get::<i64>(7)? == REMOVED,
                    last_attempt_at: r.get(8)?,
                    failures: u32::try_from(r.get::<i64>(9)?.max(0)).unwrap_or(u32::MAX),
                    not_before: r.get(10)?,
                    problem: r
                        .get::<Option<String>>(11)?
                        .as_deref()
                        .and_then(FeedProblem::parse),
                })
            })
            .optional()?)
    }

    /// The shown subscriptions of `owner` on the `visible` accounts due for
    /// a refresh at `at`, the longest waiting first, at most `limit`.
    pub(crate) fn due_subscriptions(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        at: i64,
        limit: usize,
    ) -> Result<Vec<DavCollectionId>> {
        let mut values = vec![Value::Text(owner.as_str().to_owned()), Value::Integer(at)];
        let clause = visible_clause("c", visible, &mut values);
        values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
        let mut stmt = self.conn.prepare(&format!(
            "SELECT c.id FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
             JOIN calendar_subscriptions s ON s.collection_id = c.id \
             WHERE a.owner = ? AND c.subscribed = 1 AND c.shown = 1 AND s.next_due_at <= ? \
                 AND {clause} \
             ORDER BY s.next_due_at, c.id LIMIT ?"
        ))?;
        let rows = stmt.query_map(params_from_iter(values), |r| Ok(DavCollectionId(r.get(0)?)))?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// Records how a fetch of subscription `id` of `owner` ended and when
    /// it is due next: after its refresh when it worked (the failures in a
    /// row and the site's `Retry-After` forgotten), after the wait the
    /// engine chose when not (the events stored stay as they are either
    /// way).
    #[allow(clippy::too_many_lines)] // one statement per way a fetch ends
    pub(crate) fn record_subscription_fetch(
        &mut self,
        owner: &OwnerId,
        id: DavCollectionId,
        record: &FetchRecord<'_>,
    ) -> Result<()> {
        let at = now();
        let tx = super::sql::write_tx(&self.conn)?;
        let changed = match record {
            FetchRecord::Fetched {
                etag,
                last_modified,
                left_out,
                note,
            } => {
                // A note shows as the problem, since when it first applied;
                // without one the problem is over.
                if let Some(note) = note {
                    tx.execute(
                        &format!(
                            "UPDATE calendar_subscriptions SET \
                                 failing_since = COALESCE(failing_since, ?), problem = ? \
                             WHERE collection_id = ? AND {OF_OWNER}"
                        ),
                        params![at, note.as_str(), id.0, owner.as_str()],
                    )?;
                }
                let clear = if note.is_some() {
                    ""
                } else {
                    "failing_since = NULL, problem = NULL,"
                };
                tx.execute(
                    &format!(
                        "UPDATE calendar_subscriptions SET last_attempt_at = ?, fetched_at = ?, \
                             {clear} failures = 0, not_before = NULL, \
                             etag = ?, last_modified = ?, left_out = ?, \
                             next_due_at = ? + refresh_secs \
                         WHERE collection_id = ? AND {OF_OWNER}"
                    ),
                    params![
                        at,
                        at,
                        etag,
                        last_modified,
                        i64::from(*left_out),
                        at,
                        id.0,
                        owner.as_str()
                    ],
                )?
            }
            // The same answer as the last read: a note of that read (no room
            // to keep every event) still holds; a failure is over.
            FetchRecord::Unchanged => tx.execute(
                &format!(
                    "UPDATE calendar_subscriptions SET last_attempt_at = ?, fetched_at = ?, \
                         failing_since = CASE WHEN failures = 0 AND problem = ? \
                             THEN failing_since ELSE NULL END, \
                         problem = CASE WHEN failures = 0 AND problem = ? \
                             THEN problem ELSE NULL END, \
                         failures = 0, not_before = NULL, \
                         next_due_at = ? + refresh_secs \
                     WHERE collection_id = ? AND {OF_OWNER}"
                ),
                params![
                    at,
                    at,
                    FeedProblem::TooLargeToKeep.as_str(),
                    FeedProblem::TooLargeToKeep.as_str(),
                    at,
                    id.0,
                    owner.as_str()
                ],
            )?,
            FetchRecord::Failed {
                problem,
                wait_secs,
                not_before,
            } => tx.execute(
                &format!(
                    "UPDATE calendar_subscriptions SET last_attempt_at = ?, \
                         failing_since = COALESCE(failing_since, ?), problem = ?, \
                         failures = failures + 1, not_before = ?, next_due_at = ? \
                     WHERE collection_id = ? AND {OF_OWNER}"
                ),
                params![
                    at,
                    at,
                    problem.as_str(),
                    not_before,
                    at.saturating_add((*wait_secs).max(0)),
                    id.0,
                    owner.as_str()
                ],
            )?,
            FetchRecord::Deferred { wait_secs } => tx.execute(
                &format!(
                    "UPDATE calendar_subscriptions SET last_attempt_at = ?, next_due_at = ? \
                     WHERE collection_id = ? AND {OF_OWNER}"
                ),
                params![
                    at,
                    at.saturating_add((*wait_secs).max(0)),
                    id.0,
                    owner.as_str()
                ],
            )?,
            FetchRecord::Postponed {
                wait_secs,
                busy_after_periods,
            } => {
                let until = at.saturating_add((*wait_secs).max(0));
                let periods = (*busy_after_periods).max(1);
                // Silent too long: `busy` shown, since now; a problem shown
                // already stays.
                tx.execute(
                    &format!(
                        "UPDATE calendar_subscriptions SET \
                             failing_since = COALESCE(failing_since, ?), problem = ? \
                         WHERE collection_id = ? AND {OF_OWNER} AND problem IS NULL \
                             AND COALESCE(fetched_at, created_at) + ? * refresh_secs < ?"
                    ),
                    params![
                        at,
                        FeedProblem::Busy.as_str(),
                        id.0,
                        owner.as_str(),
                        periods,
                        at
                    ],
                )?;
                tx.execute(
                    &format!(
                        "UPDATE calendar_subscriptions SET next_due_at = \
                             CASE WHEN next_due_at < ? THEN ? ELSE next_due_at END \
                         WHERE collection_id = ? AND {OF_OWNER}"
                    ),
                    params![until, until, id.0, owner.as_str()],
                )?
            }
        };
        if changed > 0 && matches!(record, FetchRecord::Fetched { .. } | FetchRecord::Unchanged) {
            tx.execute(
                "UPDATE dav_collections SET last_synced_at = ?2 WHERE id = ?1",
                params![id.0, at],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Renames subscription `id` of `owner` and changes how often it is
    /// refreshed (due again counted from its last clean fetch).
    pub(crate) fn update_subscription(
        &mut self,
        owner: &OwnerId,
        id: DavCollectionId,
        name: Option<&str>,
        refresh: Option<Refresh>,
    ) -> Result<()> {
        let tx = super::sql::write_tx(&self.conn)?;
        if let Some(name) = name {
            tx.execute(
                &format!(
                    "UPDATE dav_collections SET display_name = ? \
                     WHERE id = ? AND subscribed <> 0 AND {OF_OWNER}"
                ),
                params![name, id.0, owner.as_str()],
            )?;
        }
        if let Some(refresh) = refresh {
            tx.execute(
                &format!(
                    "UPDATE calendar_subscriptions SET refresh_secs = ?, \
                         next_due_at = CASE WHEN failures = 0 \
                             THEN COALESCE(fetched_at, created_at) + ? ELSE next_due_at END \
                     WHERE collection_id = ? AND {OF_OWNER}"
                ),
                params![refresh.seconds(), refresh.seconds(), id.0, owner.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Removes subscription `id` of `owner`: it leaves the calendar list,
    /// with its events, and is kept under Recently Deleted for
    /// [`REMOVED_KEEP_SECS`]. Nothing is deleted.
    pub(crate) fn remove_subscription(
        &mut self,
        owner: &OwnerId,
        id: DavCollectionId,
    ) -> Result<bool> {
        let tx = super::sql::write_tx(&self.conn)?;
        let n = tx.execute(
            &format!(
                "UPDATE dav_collections SET subscribed = ? \
                 WHERE id = ? AND subscribed = ? AND {OF_OWNER}"
            ),
            params![REMOVED, id.0, ACTIVE, owner.as_str()],
        )?;
        if n > 0 {
            tx.execute(
                "UPDATE calendar_subscriptions SET removed_at = ?2 WHERE collection_id = ?1",
                params![id.0, now()],
            )?;
        }
        tx.commit()?;
        Ok(n > 0)
    }

    /// Puts removed subscription `id` of `owner` back as it was, its
    /// schedule included: when it is next due stays as it was, so Remove
    /// then Put Back never makes a read come sooner, nor cuts the wait after
    /// a failure (security recheck N2).
    pub(crate) fn restore_subscription(
        &mut self,
        owner: &OwnerId,
        id: DavCollectionId,
    ) -> Result<bool> {
        let tx = super::sql::write_tx(&self.conn)?;
        let n = tx.execute(
            &format!(
                "UPDATE dav_collections SET subscribed = ? \
                 WHERE id = ? AND subscribed = ? AND {OF_OWNER}"
            ),
            params![ACTIVE, id.0, REMOVED, owner.as_str()],
        )?;
        if n > 0 {
            tx.execute(
                "UPDATE calendar_subscriptions SET removed_at = NULL WHERE collection_id = ?1",
                params![id.0],
            )?;
        }
        tx.commit()?;
        Ok(n > 0)
    }

    /// The removed subscriptions of `owner` on the `visible` accounts still
    /// under Recently Deleted at `at`, the latest first. Reading changes
    /// nothing: forgetting is the background pass's
    /// ([`Store::forget_expired_removed_subscriptions`]).
    pub(crate) fn removed_subscriptions(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        at: i64,
    ) -> Result<Vec<RemovedSubscription>> {
        let mut values = vec![
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(expiry_cut(at)),
        ];
        let clause = visible_clause("c", visible, &mut values);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT c.id, c.account_id, c.display_name, c.href, s.feed_host, \
                 (SELECT COUNT(DISTINCT e.item_id) FROM calendar_events e \
                   WHERE e.collection_id = c.id), \
                 s.removed_at \
             FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
             JOIN calendar_subscriptions s ON s.collection_id = c.id \
             WHERE a.owner = ? AND c.subscribed = 2 AND s.removed_at >= ? AND {clause} \
             ORDER BY s.removed_at DESC, c.id DESC"
        ))?;
        let rows = stmt.query_map(params_from_iter(values), |r| {
            let name: Option<String> = r.get(2)?;
            let href: String = r.get(3)?;
            let events: i64 = r.get(5)?;
            Ok(RemovedSubscription {
                id: DavCollectionId(r.get(0)?),
                account: AccountId(r.get(1)?),
                name: book_name(name.as_deref(), &href),
                host: r.get(4)?,
                events: u32::try_from(events).unwrap_or(u32::MAX),
                removed_at: r.get::<Option<i64>>(6)?.unwrap_or(0),
            })
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// **The one place a subscription is forgotten** (security review L6;
    /// whether this copy may be forgotten at all is still the owner's
    /// decision, so it stays behind this one function and
    /// [`REMOVED_KEEP_SECS`]): the subscriptions of `owner` removed more
    /// than [`REMOVED_KEEP_SECS`] before `at` are forgotten, with their
    /// events, at the end of their time under Recently Deleted (the person
    /// removed them; the site still has them). Run by the background pass
    /// of that owner only, never by a read.
    pub(crate) fn forget_expired_removed_subscriptions(
        &mut self,
        owner: &OwnerId,
        at: i64,
    ) -> Result<u32> {
        let tx = super::sql::write_tx(&self.conn)?;
        let old: Vec<i64> = {
            let mut stmt = tx.prepare(
                "SELECT c.id FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
                 JOIN calendar_subscriptions s ON s.collection_id = c.id \
                 WHERE a.owner = ?1 AND c.subscribed = 2 AND s.removed_at < ?2",
            )?;
            let rows = stmt.query_map(params![owner.as_str(), expiry_cut(at)], |r| r.get(0))?;
            rows.collect::<SqlResult<_>>()?
        };
        for id in &old {
            tx.execute(
                "DELETE FROM calendar_reminders WHERE event_id IN \
                     (SELECT id FROM calendar_events WHERE collection_id = ?1)",
                [id],
            )?;
            tx.execute("DELETE FROM calendar_events WHERE collection_id = ?1", [id])?;
            tx.execute("DELETE FROM dav_items WHERE collection_id = ?1", [id])?;
            tx.execute(
                "DELETE FROM calendar_subscriptions WHERE collection_id = ?1",
                [id],
            )?;
            tx.execute("DELETE FROM dav_collections WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(u32::try_from(old.len()).unwrap_or(u32::MAX))
    }

    /// Undoes subscription `id` of `owner` made by a Subscribe that then
    /// failed to store its events (security review F2: never an empty
    /// subscription left behind). Only one never read (`fetched_at` empty)
    /// and still shown: nothing the person had is removed, so this is not
    /// a second place where subscriptions are forgotten.
    pub(crate) fn undo_new_subscription(
        &mut self,
        owner: &OwnerId,
        id: DavCollectionId,
    ) -> Result<()> {
        let tx = super::sql::write_tx(&self.conn)?;
        let new: Option<i64> = tx
            .query_row(
                "SELECT c.id FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
                 JOIN calendar_subscriptions s ON s.collection_id = c.id \
                 WHERE c.id = ?1 AND a.owner = ?2 AND c.subscribed = ?3 \
                     AND s.fetched_at IS NULL",
                params![id.0, owner.as_str(), ACTIVE],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = new {
            tx.execute(
                "DELETE FROM calendar_reminders WHERE event_id IN \
                     (SELECT id FROM calendar_events WHERE collection_id = ?1)",
                [id],
            )?;
            tx.execute("DELETE FROM calendar_events WHERE collection_id = ?1", [id])?;
            tx.execute("DELETE FROM dav_items WHERE collection_id = ?1", [id])?;
            tx.execute(
                "DELETE FROM calendar_subscriptions WHERE collection_id = ?1",
                [id],
            )?;
            tx.execute("DELETE FROM dav_collections WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Makes subscription `id` removed `days` days before now (tests: its
    /// time under Recently Deleted runs out without waiting).
    #[cfg(test)]
    pub(crate) fn age_removed_subscription(
        &mut self,
        id: DavCollectionId,
        days: i64,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar_subscriptions SET removed_at = ?2 WHERE collection_id = ?1",
            params![id.0, now() - days * 86_400],
        )?;
        Ok(())
    }

    /// Makes subscription `id` due now (tests: no waiting for its refresh).
    #[cfg(test)]
    pub(crate) fn make_subscription_due(&mut self, id: DavCollectionId) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar_subscriptions SET next_due_at = ?2 WHERE collection_id = ?1",
            params![id.0, now() - 1],
        )?;
        Ok(())
    }

    /// When subscription `id` is next due, its failures in a row and the
    /// site's `not_before`, relative to now (tests).
    #[cfg(test)]
    pub(crate) fn subscription_schedule(
        &self,
        id: DavCollectionId,
    ) -> Result<(i64, u32, Option<i64>)> {
        let at = now();
        let (due, failures, not_before): (i64, i64, Option<i64>) = self.conn.query_row(
            "SELECT next_due_at, failures, not_before FROM calendar_subscriptions \
             WHERE collection_id = ?1",
            [id.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok((
            due - at,
            u32::try_from(failures).unwrap_or(u32::MAX),
            not_before.map(|t| t - at),
        ))
    }

    /// The validators stored for subscription `id`: `ETag`, `Last-Modified`
    /// (tests).
    #[cfg(test)]
    pub(crate) fn subscription_validators(
        &self,
        id: DavCollectionId,
    ) -> Result<(Option<String>, Option<String>)> {
        Ok(self.conn.query_row(
            "SELECT etag, last_modified FROM calendar_subscriptions WHERE collection_id = ?1",
            [id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// Moves the last good read (and the making) of subscription `id`
    /// `secs` into the past (tests).
    #[cfg(test)]
    pub(crate) fn age_subscription_read(&mut self, id: DavCollectionId, secs: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar_subscriptions SET fetched_at = fetched_at - ?2, \
                 created_at = created_at - ?2 WHERE collection_id = ?1",
            params![id.0, secs],
        )?;
        Ok(())
    }

    /// The stored (sealed) address of subscription `id` (tests: it is never
    /// stored in the clear).
    #[cfg(test)]
    pub(crate) fn stored_subscription_address(&self, id: DavCollectionId) -> Result<String> {
        Ok(self.conn.query_row(
            "SELECT address FROM calendar_subscriptions WHERE collection_id = ?1",
            [id.0],
            |r| r.get(0),
        )?)
    }

    /// The event keys (`UID` and `RECURRENCE-ID`, [`crate::calendar::event`])
    /// stored in calendar `id`, for an import's duplicate check.
    pub(crate) fn calendar_event_keys(
        &self,
        id: DavCollectionId,
    ) -> Result<std::collections::HashSet<String>> {
        // A gone calendar ([`crate::dav::GONE_KEEP_SECS`]) holds nothing.
        let mut stmt = self.conn.prepare_cached(
            "SELECT e.event_key FROM calendar_events e \
             JOIN dav_collections c ON c.id = e.collection_id \
             WHERE e.collection_id = ?1 AND c.gone_at IS NULL",
        )?;
        let rows = stmt.query_map([id.0], |r| r.get::<String>(0))?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }
}
