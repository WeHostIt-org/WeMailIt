//! Merging contacts in the store (migration 26, [`crate::contacts::merge`]):
//! the people compared for duplicates, the pairs marked Not The Same
//! Person, and a merge's copies under Recently Deleted (`contact_deleted`
//! rows with `merge_of`), which are also its journal: what each step writes,
//! over which version, and whether it happened.

use std::collections::HashSet;

use wemailit_sql::{params, params_from_iter, OptionalExt, Value};

use super::contacts::{purge_deleted, visible_clause, Visible, WritableContact};
use super::{SqlResult, Store};
use crate::contacts::merge::MAX_HIDDEN_PAIRS;
use crate::contacts::{DELETED_KEEP_SECS, MAX_DELETED_BYTES_PER_ACCOUNT, MAX_DELETED_PER_ACCOUNT};
use crate::error::Result;
use crate::model::{AccountId, DavCollectionId, DavItemId};
use crate::owner::OwnerId;

/// What a merge's copy is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MergeRole {
    /// A contact merged away (deleted last).
    MergedAway,
    /// The kept contact as it was.
    Kept,
    /// A list as it was before it named the kept contact.
    List,
}

impl MergeRole {
    fn code(self) -> i64 {
        match self {
            MergeRole::MergedAway => 1,
            MergeRole::Kept => 2,
            MergeRole::List => 3,
        }
    }

    fn of(code: i64) -> Option<Self> {
        match code {
            1 => Some(MergeRole::MergedAway),
            2 => Some(MergeRole::Kept),
            3 => Some(MergeRole::List),
            _ => None,
        }
    }
}

/// A copy to keep for a merge.
#[derive(Debug, Clone)]
pub(crate) struct MergeCopy<'a> {
    pub contact: &'a WritableContact,
    pub role: MergeRole,
    /// What the merge writes in its place (kept contact, list).
    pub body: Option<Vec<u8>>,
}

/// What keeping a merge's copies ended with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MergeKept {
    /// Kept: the merge's id.
    Kept(i64),
    /// The copies do not fit Recently Deleted's limits.
    NoRoom,
    /// A card is no longer the version read (or no longer here).
    Changed,
}

/// A merge's copy, with what its step needs.
#[derive(Debug, Clone)]
pub(crate) struct MergeRow {
    pub id: i64,
    pub role: MergeRole,
    pub account: AccountId,
    pub host: String,
    pub book: DavCollectionId,
    pub href: String,
    pub name: String,
    pub raw: Vec<u8>,
    /// The version copied.
    pub copy_etag: Option<String>,
    /// The version the step made.
    pub merge_etag: Option<String>,
    pub body: Option<Vec<u8>>,
    pub done: bool,
    /// The step's write was sent (or about to be): when not `done`, it may
    /// have happened, its answer lost.
    pub tried: bool,
    /// Undo started on the merge (the kept contact's row says).
    pub undoing: bool,
}

/// How long an operation on a merge holds it without a sign of life before
/// another may take it (it renews its claim before each step; a step's
/// write is bounded well below this).
pub(crate) const MERGE_BUSY_SECS: i64 = 300;

/// A person of an account compared for duplicates: id, item key, card.
pub(crate) type PersonCard = (DavItemId, String, Vec<u8>);

impl Store {
    /// The people (not lists) of account `account` of `owner` on `host`, in
    /// shown address books, by id, at most `limit`; with how many there are
    /// in all, how many books, and when they were last synced.
    pub(crate) fn duplicate_people(
        &self,
        owner: &OwnerId,
        account: AccountId,
        host: &str,
        limit: usize,
    ) -> Result<(Vec<PersonCard>, u32, u32, Option<i64>)> {
        let from = "FROM contact_index i \
                    JOIN dav_collections c ON c.id = i.collection_id \
                    JOIN accounts a ON a.id = i.account_id \
                    JOIN dav_items d ON d.id = i.item_id \
                    WHERE i.account_id = ?1 AND a.owner = ?2 AND c.host = ?3 \
                        AND c.kind = 'contacts' AND c.shown = 1 AND i.is_group = 0";
        let total: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) {from}"),
            params![account.0, owner.as_str(), host],
            |r| r.get(0),
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT i.item_id, d.href_key, d.raw {from} ORDER BY i.item_id LIMIT ?4"
        ))?;
        let people = stmt
            .query_map(params![account.0, owner.as_str(), host, limit], |r| {
                Ok((DavItemId(r.get(0)?), r.get(1)?, r.get(2)?))
            })?
            .collect::<SqlResult<Vec<PersonCard>>>()?;
        let (books, synced): (i64, Option<i64>) = self.conn.query_row(
            "SELECT COUNT(*), MAX(c.last_synced_at) FROM dav_collections c \
             JOIN accounts a ON a.id = c.account_id \
             WHERE c.account_id = ?1 AND a.owner = ?2 AND c.kind = 'contacts' \
                 AND c.host = ?3 AND c.shown = 1",
            params![account.0, owner.as_str(), host],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((
            people,
            u32::try_from(total).unwrap_or(u32::MAX),
            u32::try_from(books).unwrap_or(u32::MAX),
            synced,
        ))
    }

    /// The pairs of item keys of account `account` of `owner` (on `host`)
    /// marked Not The Same Person.
    pub(crate) fn not_same_pairs(
        &self,
        owner: &OwnerId,
        account: AccountId,
        host: &str,
    ) -> Result<HashSet<(String, String)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT n.key_a, n.key_b FROM contact_not_same n \
             JOIN accounts a ON a.id = n.account_id \
             WHERE n.account_id = ?1 AND a.owner = ?2 AND n.host = ?3",
        )?;
        let rows = stmt.query_map(params![account.0, owner.as_str(), host], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        Ok(rows.collect::<SqlResult<HashSet<_>>>()?)
    }

    /// Marks (`hide`) or unmarks the `pairs` (each in [`crate::contacts::merge::pair`]
    /// order) of account `account` of `owner` (on `host`) as Not The Same
    /// Person, at `at`; rows of an earlier host go, and at most
    /// [`MAX_HIDDEN_PAIRS`] are kept (the oldest dropped). Returns how many
    /// pairs changed.
    pub(crate) fn set_not_same(
        &mut self,
        owner: &OwnerId,
        account: AccountId,
        host: &str,
        pairs: &[(String, String)],
        hide: bool,
        at: i64,
    ) -> Result<u32> {
        let tx = super::sql::write_tx(&self.conn)?;
        let mine: bool = tx
            .query_row(
                "SELECT 1 FROM accounts WHERE id = ?1 AND owner = ?2",
                params![account.0, owner.as_str()],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !mine {
            return Ok(0);
        }
        tx.execute(
            "DELETE FROM contact_not_same WHERE account_id = ?1 AND host <> ?2",
            params![account.0, host],
        )?;
        let mut changed = 0u32;
        for (a, b) in pairs {
            let n = if hide {
                tx.execute(
                    "INSERT INTO contact_not_same (account_id, host, key_a, key_b, made_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
                    params![account.0, host, a, b, at],
                )?
            } else {
                tx.execute(
                    "DELETE FROM contact_not_same \
                     WHERE account_id = ?1 AND key_a = ?2 AND key_b = ?3",
                    params![account.0, a, b],
                )?
            };
            changed = changed.saturating_add(u32::try_from(n).unwrap_or(0));
        }
        tx.execute(
            "DELETE FROM contact_not_same WHERE account_id = ?1 AND id NOT IN ( \
                 SELECT id FROM contact_not_same WHERE account_id = ?1 \
                 ORDER BY made_at DESC, id DESC LIMIT ?2)",
            params![account.0, MAX_HIDDEN_PAIRS],
        )?;
        tx.commit()?;
        Ok(changed)
    }

    /// Keeps the copies of a merge under Recently Deleted at `at`, all or
    /// none: every card must still be the version read and its book
    /// current, and they must fit the limits together (older copies are
    /// dropped for room as usual, never these). `copies[0]` is the kept
    /// contact: the merge's id is its copy's, and the merge is claimed for
    /// the operation `claim` ([`Store::claim_merge`]).
    pub(crate) fn keep_merge_copies(
        &mut self,
        owner: &OwnerId,
        copies: &[MergeCopy<'_>],
        claim: &str,
        at: i64,
    ) -> Result<MergeKept> {
        let Some(first) = copies.first() else {
            return Ok(MergeKept::Changed);
        };
        let account = first.contact.account;
        let tx = super::sql::write_tx(&self.conn)?;
        let mut rows: Vec<(&MergeCopy<'_>, Vec<u8>, i64)> = Vec::with_capacity(copies.len());
        let mut bytes: i64 = 0;
        for copy in copies {
            let c = copy.contact;
            if c.account != account
                || !super::dav::collection_is_current(&tx, owner, c.account, c.book, &c.host)?
            {
                return Ok(MergeKept::Changed);
            }
            let stored: Option<(Vec<u8>, Option<String>)> = tx
                .prepare_cached(
                    "SELECT raw, etag FROM dav_items WHERE id = ?1 AND collection_id = ?2",
                )?
                .query_row(params![c.id.0, c.book.0], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((raw, etag)) = stored else {
                return Ok(MergeKept::Changed);
            };
            if etag.is_none() || etag != c.etag {
                return Ok(MergeKept::Changed);
            }
            let size = i64::try_from(raw.len() + copy.body.as_ref().map_or(0, Vec::len))
                .unwrap_or(i64::MAX);
            bytes = bytes.saturating_add(size);
            rows.push((copy, raw, size));
        }
        let n = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        if n > MAX_DELETED_PER_ACCOUNT || bytes > MAX_DELETED_BYTES_PER_ACCOUNT {
            return Ok(MergeKept::NoRoom);
        }
        let mut merge: Option<i64> = None;
        for (copy, raw, size) in rows {
            let c = copy.contact;
            let id: i64 = tx.query_row(
                "INSERT INTO contact_deleted (account_id, host, collection_id, book_name, href, \
                     name, email, raw, size, deleted_at, is_list, merge_of, merge_role, \
                     copy_etag, merge_body) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15) \
                 RETURNING id",
                params![
                    c.account.0,
                    c.host,
                    c.book.0,
                    c.book_name,
                    c.href,
                    c.name,
                    c.email,
                    raw,
                    size,
                    at,
                    c.list,
                    merge,
                    copy.role.code(),
                    c.etag,
                    copy.body
                ],
                |r| r.get(0),
            )?;
            if merge.is_none() {
                tx.execute(
                    "UPDATE contact_deleted SET merge_of = ?1, merge_busy = ?2, \
                         merge_busy_at = ?3 WHERE id = ?1",
                    params![id, claim, at],
                )?;
                merge = Some(id);
            }
        }
        let Some(merge) = merge else {
            return Ok(MergeKept::Changed);
        };
        purge_deleted(&tx, account, at, merge)?;
        tx.commit()?;
        Ok(MergeKept::Kept(merge))
    }

    /// The copies of merge `merge` of `owner` in the `visible` accounts that
    /// are still kept at `now`, by id (the kept contact's first).
    pub(crate) fn merge_rows(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        merge: i64,
        now: i64,
    ) -> Result<Vec<MergeRow>> {
        let mut values: Vec<Value> = vec![
            Value::Integer(merge),
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(now - DELETED_KEEP_SECS),
        ];
        let clause = visible_clause("d", visible, &mut values);
        let sql = format!(
            "SELECT d.id, d.merge_of, d.merge_role, d.account_id, d.host, d.collection_id, \
                 d.href, d.name, d.raw, d.copy_etag, d.merge_etag, d.merge_body, d.merge_done, \
                 d.merge_tried, d.merge_undo \
             FROM contact_deleted d JOIN accounts a ON a.id = d.account_id \
             WHERE d.merge_of = ? AND a.owner = ? AND d.deleted_at >= ? AND d.merge_role > 0 \
                 AND {clause} ORDER BY d.id"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values.iter()), |r| {
            let role: i64 = r.get(2)?;
            Ok((
                role,
                MergeRow {
                    id: r.get(0)?,
                    role: MergeRole::Kept,
                    account: AccountId(r.get(3)?),
                    host: r.get(4)?,
                    book: DavCollectionId(r.get(5)?),
                    href: r.get(6)?,
                    name: r.get(7)?,
                    raw: r.get(8)?,
                    copy_etag: r.get(9)?,
                    merge_etag: r.get(10)?,
                    body: r.get(11)?,
                    done: r.get(12)?,
                    tried: r.get(13)?,
                    undoing: r.get(14)?,
                },
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (code, mut row) = row?;
            if let Some(role) = MergeRole::of(code) {
                row.role = role;
                out.push(row);
            }
        }
        Ok(out)
    }

    /// Marks step `row` of a merge of account `account` done at `at`, with
    /// the version it made (for a write). A merged-away contact's delete
    /// starts the 30 days of every copy of its merge again (review L9): a
    /// contact deleted by Try Again late stays in Recently Deleted for the
    /// whole time, and the merge's copies stay together.
    pub(crate) fn merge_step_done(
        &mut self,
        account: AccountId,
        row: i64,
        made: Option<&str>,
        at: i64,
    ) -> Result<()> {
        let tx = super::sql::write_tx(&self.conn)?;
        let deleted: Option<(i64, Option<i64>)> = tx
            .query_row(
                "UPDATE contact_deleted SET merge_done = 1, merge_etag = ?3 \
                 WHERE id = ?1 AND account_id = ?2 RETURNING merge_role, merge_of",
                params![row, account.0, made],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((role, Some(merge))) = deleted {
            if role == MergeRole::MergedAway.code() {
                tx.execute(
                    "UPDATE contact_deleted SET deleted_at = ?3 \
                     WHERE merge_of = ?1 AND account_id = ?2",
                    params![merge, account.0, at],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Marks step `row` of a merge of account `account` tried: set before
    /// its write is sent, so a lost answer is never taken for "not done".
    pub(crate) fn merge_step_tried(&mut self, account: AccountId, row: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE contact_deleted SET merge_tried = 1 WHERE id = ?1 AND account_id = ?2",
            params![row, account.0],
        )?;
        Ok(())
    }

    /// Claims merge `merge` of account `account` for the operation `claim`
    /// at `now` (or renews its claim): `false` when another operation holds
    /// it (seen alive within [`MERGE_BUSY_SECS`]). One statement, so two
    /// windows, sessions or server processes never both get it, on either
    /// back end.
    pub(crate) fn claim_merge(
        &mut self,
        account: AccountId,
        merge: i64,
        claim: &str,
        now: i64,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE contact_deleted SET merge_busy = ?3, merge_busy_at = ?4 \
             WHERE id = ?1 AND merge_of = ?1 AND account_id = ?2 AND merge_role = 2 \
                 AND (merge_busy IS NULL OR merge_busy = ?3 OR merge_busy_at < ?5)",
            params![merge, account.0, claim, now, now - MERGE_BUSY_SECS],
        )?;
        Ok(n == 1)
    }

    /// Gives up the claim `claim` on merge `merge` (nothing if another holds
    /// it, or the merge is gone).
    pub(crate) fn release_merge_claim(
        &mut self,
        account: AccountId,
        merge: i64,
        claim: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE contact_deleted SET merge_busy = NULL, merge_busy_at = NULL \
             WHERE id = ?1 AND account_id = ?2 AND merge_busy = ?3",
            params![merge, account.0, claim],
        )?;
        Ok(())
    }

    /// Marks merge `merge` of account `account` as being undone: Try Again
    /// is refused from then on.
    pub(crate) fn merge_undo_started(&mut self, account: AccountId, merge: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE contact_deleted SET merge_undo = 1 WHERE merge_of = ?1 AND account_id = ?2",
            params![merge, account.0],
        )?;
        Ok(())
    }

    /// Drops every copy of merge `merge` of account `account` (nothing was
    /// written, or everything was put back).
    pub(crate) fn drop_merge(&mut self, account: AccountId, merge: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM contact_deleted WHERE merge_of = ?1 AND account_id = ?2",
            params![merge, account.0],
        )?;
        Ok(())
    }

    /// Makes copy `row` of a merge an ordinary copy under Recently Deleted
    /// (its part could not be put back: the copy stays, with Restore).
    pub(crate) fn release_merge_row(&mut self, account: AccountId, row: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE contact_deleted SET merge_of = NULL, merge_role = 0, merge_body = NULL, \
                 merge_done = 0, merge_etag = NULL, size = LENGTH(raw) \
             WHERE id = ?1 AND account_id = ?2",
            params![row, account.0],
        )?;
        Ok(())
    }
}
