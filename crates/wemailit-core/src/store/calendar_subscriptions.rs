//! Calendars subscribed by address (SQLite migration 28, PostgreSQL 7,
//! [`crate::calendar::subscribe`]): WeMailIt's own calendars, kept as a
//! read-only, shared `dav_collections` row with `subscribed` set, never
//! listed with the mail server's collections and never asked of it.
//!
//! As everywhere in the calendar store, a query takes the owner, and the
//! accounts the caller's scope sees with their current host ([`Visible`]).
//! The address itself never leaves the store but for the fetcher: lists
//! carry its host only.

use wemailit_sql::{params, params_from_iter, OptionalExt, Value};

use super::contacts::visible_clause;
use super::{now, SqlResult, Store, Visible};
use crate::calendar::subscribe::{
    address_host, FeedProblem, Refresh, RemovedSubscription, SubscriptionInfo,
    MAX_SUBSCRIPTIONS_PER_ACCOUNT, REMOVED_KEEP_SECS,
};
use crate::contacts::book_name;
use crate::error::Result;
use crate::model::{AccountId, DavCollectionId};
use crate::owner::OwnerId;

/// `subscribed` of a subscription shown in the calendar list.
const ACTIVE: i64 = 1;
/// `subscribed` of a subscription removed (under Recently Deleted).
const REMOVED: i64 = 2;
/// How soon a failed refresh is tried again: the shortest refresh there is,
/// so a site that fails is never asked more often than one that works.
pub(crate) const RETRY_SECS: i64 = 6 * 3_600;
/// The prefix of a subscription's made-up `href` (never a server path).
const HREF_PREFIX: &str = "wemailit-subscription:";

/// What a calendar list says of a subscription, from its stored row (the
/// columns are `NULL` for a mail-server calendar).
pub(super) fn subscription_info(
    address: Option<String>,
    refresh_secs: Option<i64>,
    fetched_at: Option<i64>,
    failing_since: Option<i64>,
    problem: Option<&str>,
    left_out: Option<i64>,
) -> Option<SubscriptionInfo> {
    let address = address?;
    let host = url::Url::parse(&address).map_or_else(|_| String::new(), |u| address_host(&u));
    Some(SubscriptionInfo {
        host,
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
    pub address: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Items stored now.
    pub items: i64,
    /// Removed (under Recently Deleted).
    pub removed: bool,
}

/// What a fetch of a subscription ended with ([`Store::record_subscription_fetch`]).
#[derive(Debug, Clone)]
pub(crate) enum FetchRecord<'a> {
    /// Read cleanly (or unchanged): its validators, and the events left out.
    Fetched {
        etag: Option<&'a str>,
        last_modified: Option<&'a str>,
        left_out: u32,
    },
    /// The site said the calendar has not changed since the last fetch.
    Unchanged,
    /// Failed: nothing stored changed.
    Failed(FeedProblem),
}

/// A new subscription ([`Store::create_subscription`]).
#[derive(Debug, Clone)]
pub(crate) struct NewSubscription<'a> {
    pub account: AccountId,
    pub host: &'a str,
    pub name: &'a str,
    pub address: &'a str,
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
    /// Subscriptions of account `account` of `owner` (removed ones too).
    pub(crate) fn subscription_count(&self, owner: &OwnerId, account: AccountId) -> Result<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
             WHERE c.account_id = ?1 AND a.owner = ?2 AND c.subscribed <> 0",
            params![account.0, owner.as_str()],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }

    /// Makes a subscription (its calendar shown, read only, empty; due now)
    /// for account `new.account` of `owner`, still on `new.host`, if it has
    /// fewer than [`MAX_SUBSCRIPTIONS_PER_ACCOUNT`].
    pub(crate) fn create_subscription(
        &mut self,
        owner: &OwnerId,
        new: &NewSubscription<'_>,
    ) -> Result<std::result::Result<DavCollectionId, CreateRefused>> {
        let tx = super::sql::write_tx(&self.conn)?;
        if super::dav::account_host(&tx, owner, new.account)?.as_deref() != Some(new.host) {
            return Ok(Err(CreateRefused::AccountGone));
        }
        let n: i64 = tx.query_row(
            "SELECT COUNT(*) FROM dav_collections WHERE account_id = ?1 AND subscribed <> 0",
            [new.account.0],
            |r| r.get(0),
        )?;
        if usize::try_from(n).unwrap_or(usize::MAX) >= MAX_SUBSCRIPTIONS_PER_ACCOUNT {
            return Ok(Err(CreateRefused::TooMany));
        }
        let at = now();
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
        tx.execute(
            "INSERT INTO calendar_subscriptions (collection_id, account_id, address, \
                 refresh_secs, created_at, next_due_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![id, new.account.0, new.address, new.refresh.seconds(), at],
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
                     c.item_count, c.subscribed \
                 FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
                 JOIN calendar_subscriptions s ON s.collection_id = c.id \
                 WHERE c.id = ? AND a.owner = ? AND c.subscribed <> 0 AND {clause}"
            ))?
            .query_row(params_from_iter(values), |r| {
                Ok(SubscriptionRow {
                    id: DavCollectionId(r.get(0)?),
                    account: AccountId(r.get(1)?),
                    host: r.get(2)?,
                    address: r.get(3)?,
                    etag: r.get(4)?,
                    last_modified: r.get(5)?,
                    items: r.get(6)?,
                    removed: r.get::<i64>(7)? == REMOVED,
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

    /// Records how a fetch of subscription `id` ended and when it is due
    /// next: after its refresh when it worked, after [`RETRY_SECS`] when not
    /// (the events stored stay as they are either way).
    pub(crate) fn record_subscription_fetch(
        &mut self,
        id: DavCollectionId,
        record: &FetchRecord<'_>,
    ) -> Result<()> {
        let at = now();
        match record {
            FetchRecord::Fetched {
                etag,
                last_modified,
                left_out,
            } => {
                self.conn.execute(
                    "UPDATE calendar_subscriptions SET last_attempt_at = ?2, fetched_at = ?2, \
                         failing_since = NULL, problem = NULL, etag = ?3, last_modified = ?4, \
                         left_out = ?5, next_due_at = ?2 + refresh_secs \
                     WHERE collection_id = ?1",
                    params![id.0, at, etag, last_modified, i64::from(*left_out)],
                )?;
                self.conn.execute(
                    "UPDATE dav_collections SET last_synced_at = ?2 WHERE id = ?1",
                    params![id.0, at],
                )?;
            }
            FetchRecord::Unchanged => {
                self.conn.execute(
                    "UPDATE calendar_subscriptions SET last_attempt_at = ?2, fetched_at = ?2, \
                         failing_since = NULL, problem = NULL, next_due_at = ?2 + refresh_secs \
                     WHERE collection_id = ?1",
                    params![id.0, at],
                )?;
                self.conn.execute(
                    "UPDATE dav_collections SET last_synced_at = ?2 WHERE id = ?1",
                    params![id.0, at],
                )?;
            }
            FetchRecord::Failed(problem) => {
                self.conn.execute(
                    "UPDATE calendar_subscriptions SET last_attempt_at = ?2, \
                         failing_since = COALESCE(failing_since, ?2), problem = ?3, \
                         next_due_at = ?2 + ?4 \
                     WHERE collection_id = ?1",
                    params![id.0, at, problem.as_str(), RETRY_SECS],
                )?;
            }
        }
        Ok(())
    }

    /// Renames subscription `id` and changes how often it is refreshed
    /// (due again counted from its last clean fetch).
    pub(crate) fn update_subscription(
        &mut self,
        id: DavCollectionId,
        name: Option<&str>,
        refresh: Option<Refresh>,
    ) -> Result<()> {
        let tx = super::sql::write_tx(&self.conn)?;
        if let Some(name) = name {
            tx.execute(
                "UPDATE dav_collections SET display_name = ?2 WHERE id = ?1 AND subscribed <> 0",
                params![id.0, name],
            )?;
        }
        if let Some(refresh) = refresh {
            tx.execute(
                "UPDATE calendar_subscriptions SET refresh_secs = ?2, \
                     next_due_at = CASE WHEN failing_since IS NULL \
                         THEN COALESCE(fetched_at, created_at) + ?2 ELSE next_due_at END \
                 WHERE collection_id = ?1",
                params![id.0, refresh.seconds()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Removes subscription `id`: it leaves the calendar list, with its
    /// events, and is kept under Recently Deleted for
    /// [`REMOVED_KEEP_SECS`]. Nothing is deleted.
    pub(crate) fn remove_subscription(&mut self, id: DavCollectionId) -> Result<bool> {
        let tx = super::sql::write_tx(&self.conn)?;
        let n = tx.execute(
            "UPDATE dav_collections SET subscribed = ?2 WHERE id = ?1 AND subscribed = ?3",
            params![id.0, REMOVED, ACTIVE],
        )?;
        tx.execute(
            "UPDATE calendar_subscriptions SET removed_at = ?2 WHERE collection_id = ?1",
            params![id.0, now()],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// Puts removed subscription `id` back as it was (due for a refresh
    /// now).
    pub(crate) fn restore_subscription(&mut self, id: DavCollectionId) -> Result<bool> {
        let tx = super::sql::write_tx(&self.conn)?;
        let n = tx.execute(
            "UPDATE dav_collections SET subscribed = ?2 WHERE id = ?1 AND subscribed = ?3",
            params![id.0, ACTIVE, REMOVED],
        )?;
        tx.execute(
            "UPDATE calendar_subscriptions SET removed_at = NULL, next_due_at = ?2 \
             WHERE collection_id = ?1",
            params![id.0, now()],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// The removed subscriptions of `owner` on the `visible` accounts, the
    /// latest first; those removed more than [`REMOVED_KEEP_SECS`] before
    /// `at` are forgotten first, with their events (as everything under
    /// Recently Deleted).
    pub(crate) fn removed_subscriptions(
        &mut self,
        owner: &OwnerId,
        visible: &[Visible],
        at: i64,
    ) -> Result<Vec<RemovedSubscription>> {
        self.forget_old_subscriptions(at)?;
        let mut values = vec![Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT c.id, c.account_id, c.display_name, c.href, s.address, \
                 (SELECT COUNT(DISTINCT e.item_id) FROM calendar_events e \
                   WHERE e.collection_id = c.id), \
                 s.removed_at \
             FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
             JOIN calendar_subscriptions s ON s.collection_id = c.id \
             WHERE a.owner = ? AND c.subscribed = 2 AND {clause} \
             ORDER BY s.removed_at DESC, c.id DESC"
        ))?;
        let rows = stmt.query_map(params_from_iter(values), |r| {
            let name: Option<String> = r.get(2)?;
            let href: String = r.get(3)?;
            let address: String = r.get(4)?;
            let events: i64 = r.get(5)?;
            Ok(RemovedSubscription {
                id: DavCollectionId(r.get(0)?),
                account: AccountId(r.get(1)?),
                name: book_name(name.as_deref(), &href),
                host: url::Url::parse(&address)
                    .map_or_else(|_| String::new(), |u| address_host(&u)),
                events: u32::try_from(events).unwrap_or(u32::MAX),
                removed_at: r.get::<Option<i64>>(6)?.unwrap_or(0),
            })
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// Forgets the subscriptions removed more than [`REMOVED_KEEP_SECS`]
    /// before `at`, with their events: the end of their time under Recently
    /// Deleted (the person removed them; the site still has them).
    pub(crate) fn forget_old_subscriptions(&mut self, at: i64) -> Result<u32> {
        let tx = super::sql::write_tx(&self.conn)?;
        let old: Vec<i64> = {
            let mut stmt = tx.prepare(
                "SELECT c.id FROM dav_collections c \
                 JOIN calendar_subscriptions s ON s.collection_id = c.id \
                 WHERE c.subscribed = 2 AND s.removed_at < ?1",
            )?;
            let rows = stmt.query_map([at - REMOVED_KEEP_SECS], |r| r.get(0))?;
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

    /// The event keys (`UID` and `RECURRENCE-ID`, [`crate::calendar::event`])
    /// stored in calendar `id`, for an import's duplicate check.
    pub(crate) fn calendar_event_keys(
        &self,
        id: DavCollectionId,
    ) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT event_key FROM calendar_events WHERE collection_id = ?1")?;
        let rows = stmt.query_map([id.0], |r| r.get::<String>(0))?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }
}
