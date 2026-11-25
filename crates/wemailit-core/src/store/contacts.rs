//! The contacts index and Recently Written To (migration 9,
//! [`crate::contacts`]).
//!
//! Every query takes the owner and the accounts the caller's scope sees,
//! each with the mail host it points at now ([`Visible`]): a row is used
//! only when its account belongs to the owner, is one of those accounts,
//! and (for an address book, or a Recently Written To address) it belongs
//! to that host. So another owner's contact, one of an account the scope
//! does not see, and one left from an earlier host are all "not found".
//!
//! Completion and the sender check answer from the index only
//! (`contact_index`, `contact_emails`): neither ever reads a stored card.

use std::collections::HashSet;
use std::fmt::Write as _;

use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, Transaction};

use super::Store;
use crate::contacts::vcard::{Label, LabelKind};
use crate::contacts::{
    address_key, book_name, letter_of, query_words, words_start, AddressBook, Completion,
    CompletionContact, ContactPage, ContactSort, ContactSummary, IndexRow, NameClash,
    RecentAddress, SavedSender, SenderMatch, SenderQuery, MAX_CLASH_ADDRESSES, MAX_COMPLETIONS,
    MAX_RECENT,
};
use crate::error::Result;
use crate::model::{AccountId, DavCollectionId, DavItemId};
use crate::owner::OwnerId;

/// An account the caller sees, with its current mail host
/// ([`crate::dav::host_key`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Visible {
    pub account: AccountId,
    pub host: String,
}

/// A stored card with what is needed to show it.
#[derive(Debug, Clone)]
pub(crate) struct StoredContact {
    pub summary: ContactSummary,
    pub book_name: String,
    pub raw: Vec<u8>,
    /// Its `ETag` as stored.
    pub etag: Option<String>,
}

/// A stored card with what is needed to change it on the server.
#[derive(Debug, Clone)]
pub(crate) struct WritableContact {
    pub id: DavItemId,
    pub account: AccountId,
    pub book: DavCollectionId,
    /// The host the book was found on.
    pub host: String,
    pub book_name: String,
    pub read_only: bool,
    /// The card's path.
    pub href: String,
    pub key: String,
    pub etag: Option<String>,
    pub raw: Vec<u8>,
    /// As listed (for Recently Deleted).
    pub name: String,
    pub email: Option<String>,
}

/// A copy under Recently Deleted, with what Restore needs.
#[derive(Debug, Clone)]
pub(crate) struct DeletedCopy {
    pub id: i64,
    pub account: AccountId,
    pub host: String,
    pub book: DavCollectionId,
    pub href: String,
    pub raw: Vec<u8>,
}

/// `(t.account_id = ? AND t.host = ?) OR …` for `visible`, with `t` the
/// table alias `alias` (`FALSE` when none), its values appended to
/// `values`.
pub(super) fn visible_clause(alias: &str, visible: &[Visible], values: &mut Vec<Value>) -> String {
    if visible.is_empty() {
        return "0".to_owned();
    }
    let mut sql = String::from("(");
    for (i, v) in visible.iter().enumerate() {
        if i > 0 {
            sql.push_str(" OR ");
        }
        let _ = write!(sql, "({alias}.account_id = ? AND {alias}.host = ?)");
        values.push(Value::Integer(v.account.0));
        values.push(Value::Text(v.host.clone()));
    }
    sql.push(')');
    sql
}

/// `a.id IN (?, …)` for the accounts of `visible`.
fn account_clause(visible: &[Visible], column: &str, values: &mut Vec<Value>) -> String {
    if visible.is_empty() {
        return "0".to_owned();
    }
    let mut sql = format!("{column} IN (");
    for (i, v) in visible.iter().enumerate() {
        if i > 0 {
            sql.push_str(", ");
        }
        sql.push('?');
        values.push(Value::Integer(v.account.0));
    }
    sql.push(')');
    sql
}

/// The columns of a [`ContactSummary`] (with `ORDER`'s letter and name).
const SUMMARY: &str = "i.item_id, i.collection_id, i.account_id, i.name, i.name_last_first, \
     i.first_email, i.company, c.read_only, i.letter_first, i.letter_last";

fn summary_row(r: &Row<'_>, sort: ContactSort) -> rusqlite::Result<ContactSummary> {
    let name: String = r.get(3)?;
    let last_first: String = r.get(4)?;
    Ok(ContactSummary {
        id: DavItemId(r.get(0)?),
        book: DavCollectionId(r.get(1)?),
        account: AccountId(r.get(2)?),
        listed_name: match sort {
            ContactSort::FirstName => name.clone(),
            ContactSort::LastName => last_first,
        },
        name,
        email: r.get(5)?,
        company: r.get(6)?,
        read_only: r.get(7)?,
        letter: match sort {
            ContactSort::FirstName => r.get(8)?,
            ContactSort::LastName => r.get(9)?,
        },
    })
}

/// Writes `row`, the index of item `item` (of collection `collection`,
/// account `account`), inside the caller's transaction.
pub(super) fn index_item(
    tx: &Transaction<'_>,
    item: i64,
    collection: i64,
    account: i64,
    row: &IndexRow,
) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO contact_index (item_id, collection_id, account_id, is_group, name, \
             name_last_first, first_email, company, sort_first, sort_last, letter_first, \
             letter_last, name_key, name_text, search_text, email_count) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
         ON CONFLICT (item_id) DO UPDATE SET \
             collection_id = excluded.collection_id, account_id = excluded.account_id, \
             is_group = excluded.is_group, name = excluded.name, \
             name_last_first = excluded.name_last_first, first_email = excluded.first_email, \
             company = excluded.company, sort_first = excluded.sort_first, \
             sort_last = excluded.sort_last, letter_first = excluded.letter_first, \
             letter_last = excluded.letter_last, name_key = excluded.name_key, \
             name_text = excluded.name_text, search_text = excluded.search_text, \
             email_count = excluded.email_count",
    )?
    .execute(params![
        item,
        collection,
        account,
        row.is_group,
        row.name,
        row.name_last_first,
        row.first_email,
        row.company,
        row.sort_first,
        row.sort_last,
        letter_of(&row.sort_first),
        letter_of(&row.sort_last),
        row.name_key,
        row.name_text,
        row.search_text,
        i64::try_from(row.email_count).unwrap_or(i64::MAX),
    ])?;
    tx.prepare_cached("DELETE FROM contact_emails WHERE item_id = ?1")?
        .execute([item])?;
    let mut insert = tx.prepare_cached(
        "INSERT OR IGNORE INTO contact_emails (item_id, account_id, address_key, address, \
             position, label_kind, label_custom, search) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for (position, email) in row.emails.iter().enumerate() {
        insert.execute(params![
            item,
            account,
            email.key,
            email.address,
            i64::try_from(position).unwrap_or(i64::MAX),
            email.label.kind.as_str(),
            email.label.custom,
            email.search,
        ])?;
    }
    Ok(())
}

/// Drops copies of account `account` older than 30 days before `now`, then
/// the oldest beyond [`crate::contacts::MAX_DELETED_PER_ACCOUNT`] and
/// [`crate::contacts::MAX_DELETED_BYTES_PER_ACCOUNT`] (inside the caller's
/// transaction). Copies with an id from `protect` on (those of the request
/// running) are counted first, so they are never the ones dropped (the
/// caller keeps them within the caps).
fn purge_deleted(tx: &Transaction<'_>, account: AccountId, now: i64, protect: i64) -> Result<()> {
    use crate::contacts::{
        DELETED_KEEP_SECS, MAX_DELETED_BYTES_PER_ACCOUNT, MAX_DELETED_PER_ACCOUNT,
    };
    tx.execute(
        "DELETE FROM contact_deleted WHERE account_id = ?1 AND deleted_at < ?2 AND id < ?3",
        params![account.0, now - DELETED_KEEP_SECS, protect],
    )?;
    tx.execute(
        "DELETE FROM contact_deleted WHERE id IN ( \
             SELECT id FROM contact_deleted WHERE account_id = ?1 \
             ORDER BY id >= ?3 DESC, deleted_at DESC, id DESC LIMIT -1 OFFSET ?2)",
        params![account.0, MAX_DELETED_PER_ACCOUNT, protect],
    )?;
    // The newest first, until the bytes are used up: the rest go.
    tx.execute(
        "DELETE FROM contact_deleted WHERE id IN ( \
             SELECT id FROM ( \
                 SELECT id, SUM(size) OVER ( \
                     ORDER BY id >= ?3 DESC, deleted_at DESC, id DESC) AS running \
                 FROM contact_deleted WHERE account_id = ?1) \
             WHERE running > ?2)",
        params![account.0, MAX_DELETED_BYTES_PER_ACCOUNT, protect],
    )?;
    Ok(())
}

/// A vCard file being built for export: the stored cards one after
/// another, byte for byte (a line end added after a card without one).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ExportText {
    pub text: String,
    /// Cards in it.
    pub count: u32,
    /// Cards left out: not UTF-8 text.
    pub skipped: u32,
}

impl ExportText {
    /// Adds the card `raw`; false when the file would pass `max_bytes`.
    fn push(&mut self, raw: &[u8], max_bytes: usize) -> bool {
        let Ok(card) = std::str::from_utf8(raw) else {
            self.skipped = self.skipped.saturating_add(1);
            return true;
        };
        if self.text.len().saturating_add(card.len() + 2) > max_bytes {
            return false;
        }
        self.text.push_str(card);
        if !card.ends_with('\n') {
            self.text.push_str("\r\n");
        }
        self.count = self.count.saturating_add(1);
        true
    }
}

/// What keeping a copy of a contact about to be deleted ended with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeptCopy {
    /// Kept: the copy's id.
    Kept(i64),
    /// No room: the copies of the same request already fill the caps.
    NoRoom,
    /// The contact or its book is gone here, or the account points
    /// elsewhere now.
    NotHere,
}

/// Contacts (lists left out) in collection `id`.
fn count_in(conn: &Connection, id: DavCollectionId) -> Result<u32> {
    let n: i64 = conn
        .prepare_cached(
            "SELECT COUNT(*) FROM contact_index WHERE collection_id = ?1 AND is_group = 0",
        )?
        .query_row([id.0], |r| r.get(0))?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

/// `AND (instr(name, ?) > 0 OR …)` for each of `words` (each must start a
/// word of one of `columns`), with its values appended to `values`.
fn words_filter(columns: &[&str], words: &[String], values: &mut Vec<Value>) -> String {
    let mut sql = String::new();
    for word in words {
        sql.push_str(" AND (");
        for (i, column) in columns.iter().enumerate() {
            if i > 0 {
                sql.push_str(" OR ");
            }
            let _ = write!(sql, "instr({column}, ?) > 0");
            values.push(Value::Text(format!(" {word}")));
        }
        sql.push(')');
    }
    sql
}

impl Store {
    /// The address books of account `id` of `owner` on host `host`.
    pub(crate) fn address_books(
        &self,
        owner: &OwnerId,
        id: AccountId,
        host: &str,
    ) -> Result<Vec<AddressBook>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT c.id, c.display_name, c.read_only, c.last_synced_at, c.href, c.home \
             FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
             WHERE c.account_id = ?1 AND a.owner = ?2 AND c.kind = 'contacts' \
                 AND c.host = ?3 AND c.shown = 1 \
             ORDER BY c.id",
        )?;
        let rows = stmt.query_map(params![id.0, owner.as_str(), host], |r| {
            Ok((
                DavCollectionId(r.get(0)?),
                r.get::<_, Option<String>>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        let mut books = Vec::new();
        let mut personal_seen = false;
        for row in rows {
            let (book, name, read_only, last_synced_at, href, home) = row?;
            // At most one per account: the first found (lowest id).
            let personal = !personal_seen && crate::contacts::is_personal_href(&href, &home);
            personal_seen |= personal;
            books.push(AddressBook {
                id: book,
                account: id,
                name: book_name(name.as_deref(), &href),
                read_only,
                personal,
                contacts: count_in(&self.conn, book)?,
                last_synced_at,
            });
        }
        Ok(books)
    }

    /// Contacts (lists left out) of account `id` of `owner` on `host`, and
    /// when its shown address books were last brought up to date (the
    /// latest).
    pub(crate) fn account_contacts(
        &self,
        owner: &OwnerId,
        id: AccountId,
        host: &str,
    ) -> Result<(u32, Option<i64>)> {
        let n: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*) FROM contact_index i \
                 JOIN dav_collections c ON c.id = i.collection_id \
                 JOIN accounts a ON a.id = i.account_id \
                 WHERE i.account_id = ?1 AND a.owner = ?2 AND c.host = ?3 AND c.shown = 1 \
                     AND i.is_group = 0",
            )?
            .query_row(params![id.0, owner.as_str(), host], |r| r.get(0))?;
        let last: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT MAX(c.last_synced_at) FROM dav_collections c \
                 JOIN accounts a ON a.id = c.account_id \
                 WHERE c.account_id = ?1 AND a.owner = ?2 AND c.kind = 'contacts' \
                     AND c.host = ?3 AND c.shown = 1",
            )?
            .query_row(params![id.0, owner.as_str(), host], |r| r.get(0))?;
        Ok((u32::try_from(n).unwrap_or(u32::MAX), last))
    }

    /// A page of contacts of `owner` in the `visible` accounts (or `book`),
    /// matching every word of `text`, in `sort` order (letter `#` last).
    #[allow(clippy::too_many_arguments)] // the query's parts, all needed
    pub(crate) fn contacts(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        book: Option<DavCollectionId>,
        text: &str,
        sort: ContactSort,
        offset: u32,
        limit: u32,
    ) -> Result<ContactPage> {
        let mut values: Vec<Value> = vec![Value::Text(owner.as_str().to_owned())];
        let mut filter = format!(
            "a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 AND i.is_group = 0 AND {}",
            visible_clause("c", visible, &mut values)
        );
        if let Some(book) = book {
            filter.push_str(" AND i.collection_id = ?");
            values.push(Value::Integer(book.0));
        }
        filter.push_str(&words_filter(
            &["i.search_text"],
            &query_words(text),
            &mut values,
        ));
        let from = "FROM contact_index i \
                    JOIN dav_collections c ON c.id = i.collection_id \
                    JOIN accounts a ON a.id = i.account_id";
        let total: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) {from} WHERE {filter}"),
            params_from_iter(values.iter()),
            |r| r.get(0),
        )?;
        let order = match sort {
            ContactSort::FirstName => "i.letter_first = '#', i.sort_first, i.sort_last",
            ContactSort::LastName => "i.letter_last = '#', i.sort_last, i.sort_first",
        };
        let mut sql = format!("SELECT {SUMMARY} {from} WHERE {filter} ORDER BY {order}, i.item_id");
        let _ = write!(sql, " LIMIT {limit} OFFSET {offset}");
        let mut stmt = self.conn.prepare(&sql)?;
        let items = stmt
            .query_map(params_from_iter(values.iter()), |r| summary_row(r, sort))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ContactPage {
            items,
            total: u32::try_from(total).unwrap_or(u32::MAX),
            offset,
        })
    }

    /// Contact `id` of `owner` in the `visible` accounts, with its card.
    pub(crate) fn contact(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: DavItemId,
    ) -> Result<Option<StoredContact>> {
        let mut values: Vec<Value> =
            vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        let sql = format!(
            "SELECT {SUMMARY}, c.display_name, c.href, d.raw, d.etag FROM contact_index i \
             JOIN dav_collections c ON c.id = i.collection_id \
             JOIN accounts a ON a.id = i.account_id \
             JOIN dav_items d ON d.id = i.item_id \
             WHERE i.item_id = ? AND a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 \
                 AND i.is_group = 0 AND {clause}"
        );
        Ok(self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), |r| {
                let summary = summary_row(r, ContactSort::FirstName)?;
                let name: Option<String> = r.get(10)?;
                let href: String = r.get(11)?;
                Ok(StoredContact {
                    summary,
                    book_name: book_name(name.as_deref(), &href),
                    raw: r.get(12)?,
                    etag: r.get(13)?,
                })
            })
            .optional()?)
    }

    /// Contact `id` of `owner` in the `visible` accounts (lists left out),
    /// with what changing it on the server needs.
    pub(crate) fn writable_contact(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: DavItemId,
    ) -> Result<Option<WritableContact>> {
        let mut values: Vec<Value> =
            vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        let sql = format!(
            "SELECT d.id, d.account_id, d.collection_id, c.href, c.host, c.display_name, \
                 c.read_only, d.href, d.href_key, d.etag, d.raw, i.name, i.first_email \
             FROM contact_index i \
             JOIN dav_collections c ON c.id = i.collection_id \
             JOIN accounts a ON a.id = i.account_id \
             JOIN dav_items d ON d.id = i.item_id \
             WHERE i.item_id = ? AND a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 \
                 AND i.is_group = 0 AND {clause}"
        );
        Ok(self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), |r| {
                let book_href: String = r.get(3)?;
                let title: Option<String> = r.get(5)?;
                Ok(WritableContact {
                    id: DavItemId(r.get(0)?),
                    account: AccountId(r.get(1)?),
                    book: DavCollectionId(r.get(2)?),
                    book_name: book_name(title.as_deref(), &book_href),
                    host: r.get(4)?,
                    read_only: r.get(6)?,
                    href: r.get(7)?,
                    key: r.get(8)?,
                    etag: r.get(9)?,
                    raw: r.get(10)?,
                    name: r.get(11)?,
                    email: r.get(12)?,
                })
            })
            .optional()?)
    }

    /// The id of the item at `key` of collection `book` of `owner`.
    pub(crate) fn dav_item_id(
        &self,
        owner: &OwnerId,
        book: DavCollectionId,
        key: &str,
    ) -> Result<Option<DavItemId>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT i.id FROM dav_items i JOIN accounts a ON a.id = i.account_id \
                 WHERE i.collection_id = ?1 AND i.href_key = ?2 AND a.owner = ?3",
            )?
            .query_row(params![book.0, key, owner.as_str()], |r| r.get(0))
            .optional()?
            .map(DavItemId))
    }

    /// Removes the item at `key` of collection `book` of account `account`
    /// of `owner` (found on `host`): gone from the server. Returns whether
    /// one was removed.
    pub(crate) fn remove_dav_item(
        &mut self,
        owner: &OwnerId,
        account: AccountId,
        book: DavCollectionId,
        host: &str,
        key: &str,
    ) -> Result<bool> {
        let tx = self.conn.transaction()?;
        if !super::dav::collection_is_current(&tx, owner, account, book, host)? {
            return Ok(false);
        }
        let n = tx.execute(
            "DELETE FROM dav_items WHERE collection_id = ?1 AND href_key = ?2",
            params![book.0, key],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// Keeps a copy of contact `c` under Recently Deleted at `at`, before it
    /// is deleted on the server (the stored item stays until the server
    /// deleted it). `first` is the first copy of the same request (of this
    /// account), if one was kept: those copies and this one must fit the
    /// caps together, else nothing is kept ([`KeptCopy::NoRoom`]); older
    /// copies are dropped for room as usual.
    pub(crate) fn keep_deleted_copy(
        &mut self,
        owner: &OwnerId,
        c: &WritableContact,
        at: i64,
        first: Option<i64>,
    ) -> Result<KeptCopy> {
        use crate::contacts::{MAX_DELETED_BYTES_PER_ACCOUNT, MAX_DELETED_PER_ACCOUNT};
        let tx = self.conn.transaction()?;
        if !super::dav::collection_is_current(&tx, owner, c.account, c.book, &c.host)? {
            return Ok(KeptCopy::NotHere);
        }
        let raw: Option<Vec<u8>> = tx
            .prepare_cached("SELECT raw FROM dav_items WHERE id = ?1 AND collection_id = ?2")?
            .query_row(params![c.id.0, c.book.0], |r| r.get(0))
            .optional()?;
        let Some(raw) = raw else {
            return Ok(KeptCopy::NotHere);
        };
        let size = i64::try_from(raw.len()).unwrap_or(i64::MAX);
        if let Some(first) = first {
            let (n, bytes): (i64, i64) = tx.query_row(
                "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM contact_deleted \
                 WHERE account_id = ?1 AND id >= ?2",
                params![c.account.0, first],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if n + 1 > MAX_DELETED_PER_ACCOUNT
                || bytes.saturating_add(size) > MAX_DELETED_BYTES_PER_ACCOUNT
            {
                return Ok(KeptCopy::NoRoom);
            }
        } else if size > MAX_DELETED_BYTES_PER_ACCOUNT {
            return Ok(KeptCopy::NoRoom);
        }
        tx.execute(
            "INSERT INTO contact_deleted (account_id, host, collection_id, book_name, href, name, \
                 email, raw, size, deleted_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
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
                at
            ],
        )?;
        let copy = tx.last_insert_rowid();
        purge_deleted(&tx, c.account, at, first.unwrap_or(copy))?;
        tx.commit()?;
        Ok(KeptCopy::Kept(copy))
    }

    /// Drops copies older than 30 days before `now`, of every account
    /// (periodic upkeep). Returns how many went.
    pub(crate) fn purge_expired_deleted(&mut self, now: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM contact_deleted WHERE deleted_at < ?1",
            [now - crate::contacts::DELETED_KEEP_SECS],
        )?)
    }

    /// Moves contact `c` (deleted on the server at `at`) to Recently
    /// Deleted in one step (tests): its copy kept, the item removed.
    #[cfg(test)]
    pub(crate) fn move_to_deleted(
        &mut self,
        owner: &OwnerId,
        c: &WritableContact,
        at: i64,
    ) -> Result<Option<i64>> {
        let KeptCopy::Kept(copy) = self.keep_deleted_copy(owner, c, at, None)? else {
            return Ok(None);
        };
        self.conn
            .execute("DELETE FROM dav_items WHERE id = ?1", [c.id.0])?;
        Ok(Some(copy))
    }

    /// Recently Deleted of `owner` in the `visible` accounts (each on its
    /// current host), newest first; copies older than 30 days are dropped
    /// first.
    pub(crate) fn deleted_contacts(
        &mut self,
        owner: &OwnerId,
        visible: &[Visible],
        now: i64,
    ) -> Result<Vec<crate::contacts::DeletedContact>> {
        self.conn.execute(
            "DELETE FROM contact_deleted WHERE deleted_at < ?1",
            [now - crate::contacts::DELETED_KEEP_SECS],
        )?;
        let mut values: Vec<Value> = vec![Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("d", visible, &mut values);
        let sql = format!(
            "SELECT d.id, d.name, d.email, d.collection_id, d.book_name, d.account_id, \
                 d.deleted_at FROM contact_deleted d JOIN accounts a ON a.id = d.account_id \
             WHERE a.owner = ? AND {clause} ORDER BY d.deleted_at DESC, d.id DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values.iter()), |r| {
            Ok(crate::contacts::DeletedContact {
                id: r.get(0)?,
                name: r.get(1)?,
                email: r.get(2)?,
                book: DavCollectionId(r.get(3)?),
                book_name: r.get(4)?,
                account: AccountId(r.get(5)?),
                deleted_at: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Copy `id` under Recently Deleted of `owner` in the `visible`
    /// accounts (kept 30 days before `now`).
    pub(crate) fn deleted_copy(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: i64,
        now: i64,
    ) -> Result<Option<DeletedCopy>> {
        let mut values: Vec<Value> = vec![
            Value::Integer(id),
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(now - crate::contacts::DELETED_KEEP_SECS),
        ];
        let clause = visible_clause("d", visible, &mut values);
        let sql = format!(
            "SELECT d.id, d.account_id, d.host, d.collection_id, d.href, d.raw \
             FROM contact_deleted d JOIN accounts a ON a.id = d.account_id \
             WHERE d.id = ? AND a.owner = ? AND d.deleted_at >= ? AND {clause}"
        );
        Ok(self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), |r| {
                Ok(DeletedCopy {
                    id: r.get(0)?,
                    account: AccountId(r.get(1)?),
                    host: r.get(2)?,
                    book: DavCollectionId(r.get(3)?),
                    href: r.get(4)?,
                    raw: r.get(5)?,
                })
            })
            .optional()?)
    }

    /// Drops copy `id` of account `account` from Recently Deleted (put back).
    pub(crate) fn remove_deleted(&mut self, account: AccountId, id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM contact_deleted WHERE id = ?1 AND account_id = ?2",
            params![id, account.0],
        )?;
        Ok(())
    }

    /// The export of `ids` (contacts of `owner` in the `visible` accounts,
    /// lists left out), in the order given, with the first one's name; at
    /// most `max_bytes` of card text (else `None`).
    pub(crate) fn contacts_export(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        ids: &[DavItemId],
        max_bytes: usize,
    ) -> Result<Option<(ExportText, String)>> {
        let mut out = ExportText::default();
        let mut name = None;
        for id in ids {
            let Some(c) = self.writable_contact(owner, visible, *id)? else {
                continue;
            };
            if name.is_none() {
                name = Some(c.name);
            }
            if !out.push(&c.raw, max_bytes) {
                return Ok(None);
            }
        }
        Ok(Some((out, name.unwrap_or_default())))
    }

    /// The export of every contact (lists left out) of book `book`, in name
    /// order; at most `max_bytes` of card text (else `None`).
    pub(crate) fn book_export(
        &self,
        owner: &OwnerId,
        book: DavCollectionId,
        max_bytes: usize,
    ) -> Result<Option<ExportText>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT d.raw FROM contact_index i \
             JOIN dav_items d ON d.id = i.item_id \
             JOIN accounts a ON a.id = i.account_id \
             WHERE i.collection_id = ?1 AND a.owner = ?2 AND i.is_group = 0 \
             ORDER BY i.sort_first, i.item_id",
        )?;
        let mut rows = stmt.query(params![book.0, owner.as_str()])?;
        let mut out = ExportText::default();
        while let Some(r) = rows.next()? {
            let raw: Vec<u8> = r.get(0)?;
            if !out.push(&raw, max_bytes) {
                return Ok(None);
            }
        }
        Ok(Some(out))
    }

    /// Copies under Recently Deleted of account `id` (tests).
    #[cfg(test)]
    pub(crate) fn deleted_count(&self, id: AccountId) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM contact_deleted WHERE account_id = ?1",
            [id.0],
            |r| r.get(0),
        )?)
    }

    /// Completion for `text`, from the index only (no card is read):
    /// contacts' addresses where each word typed starts a word of the
    /// contact's name words (name, given, family and middle names,
    /// nickname, company) or of that address, one suggestion per address
    /// (the same address in two contacts once), written to lately first,
    /// then by name; and Recently Written To addresses that are not
    /// contacts', newest first. At most `limit` of each.
    pub(crate) fn complete(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        text: &str,
        limit: usize,
    ) -> Result<Completion> {
        let words = query_words(text);
        if words.is_empty() {
            return Ok(Completion::default());
        }
        let limit = limit.clamp(1, MAX_COMPLETIONS);
        let mut values: Vec<Value> = Vec::new();
        let recent_visible = visible_clause("r", visible, &mut values);
        values.push(Value::Text(owner.as_str().to_owned()));
        let book_visible = visible_clause("c", visible, &mut values);
        let matching = words_filter(&["i.name_text", "e.search"], &words, &mut values);
        // Ranked before the cut: the latest message to each address (in
        // the visible accounts) first, so a short query on a large book
        // keeps the contacts written to lately.
        let sql = format!(
            "WITH rr AS ( \
                 SELECT r.address_key AS k, MAX(r.last_sent_at) AS last \
                 FROM recent_recipients r WHERE {recent_visible} GROUP BY r.address_key \
             ), m AS ( \
                 SELECT e.item_id, i.name, e.address, e.label_kind, e.label_custom, \
                     i.email_count, c.display_name, c.href, rr.last, i.sort_first, e.position, \
                     ROW_NUMBER() OVER (PARTITION BY e.address_key \
                         ORDER BY c.read_only, i.sort_first, i.item_id, e.position) AS dup \
                 FROM contact_emails e \
                 JOIN contact_index i ON i.item_id = e.item_id \
                 JOIN dav_collections c ON c.id = i.collection_id \
                 JOIN accounts a ON a.id = i.account_id \
                 LEFT JOIN rr ON rr.k = e.address_key \
                 WHERE a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 AND i.is_group = 0 \
                     AND {book_visible}{matching} \
             ) \
             SELECT item_id, name, address, label_kind, label_custom, email_count, \
                 display_name, href, last \
             FROM m WHERE dup = 1 \
             ORDER BY last IS NULL, last DESC, sort_first, item_id, position LIMIT {limit}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let contacts = stmt
            .query_map(params_from_iter(values.iter()), |r| {
                let kind: String = r.get(3)?;
                let custom: Option<String> = r.get(4)?;
                let several: i64 = r.get(5)?;
                let book_title: Option<String> = r.get(6)?;
                let href: String = r.get(7)?;
                Ok(CompletionContact {
                    contact: DavItemId(r.get(0)?),
                    name: r.get(1)?,
                    address: r.get(2)?,
                    label: (several > 1).then(|| Label {
                        kind: LabelKind::parse(&kind),
                        custom,
                    }),
                    book_name: book_name(book_title.as_deref(), &href),
                    last_sent_at: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let recent = self.recent_not_contacts(owner, visible, &words, limit)?;
        Ok(Completion { contacts, recent })
    }

    /// Recently Written To in `visible` that is no contact's address there,
    /// newest first (one row per address, the latest), whose name or
    /// address has a word starting with each of `words`; at most `limit`.
    fn recent_not_contacts(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        words: &[String],
        limit: usize,
    ) -> Result<Vec<RecentAddress>> {
        let mut values: Vec<Value> = vec![Value::Text(owner.as_str().to_owned())];
        let recent_visible = visible_clause("r", visible, &mut values);
        let book_visible = visible_clause("c", visible, &mut values);
        // One EXISTS per recent address (at most 500 per account), on the
        // address index: never the whole set of contacts' addresses.
        let sql = format!(
            "SELECT r.address_key, r.address, r.name, r.last_sent_at FROM recent_recipients r \
             JOIN accounts a ON a.id = r.account_id \
             WHERE a.owner = ? AND {recent_visible} AND NOT EXISTS ( \
                 SELECT 1 FROM contact_emails e \
                 JOIN contact_index i ON i.item_id = e.item_id \
                 JOIN dav_collections c ON c.id = i.collection_id \
                 WHERE e.address_key = r.address_key AND c.kind = 'contacts' \
                     AND c.shown = 1 AND i.is_group = 0 AND {book_visible}) \
             ORDER BY r.last_sent_at DESC, r.rowid DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(values.iter()))?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            if out.len() >= limit {
                break;
            }
            let key: String = r.get(0)?;
            if !seen.insert(key) {
                continue;
            }
            let recent = RecentAddress {
                address: r.get(1)?,
                name: r.get(2)?,
                last_sent_at: r.get(3)?,
            };
            let hay = format!(
                "{} {}",
                recent.name.as_deref().unwrap_or(""),
                recent.address
            );
            if words_start(&hay, words) {
                out.push(recent);
            }
        }
        Ok(out)
    }

    /// What the contacts in `visible` say about each sender, from the index
    /// only (no card is read).
    pub(crate) fn check_senders(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        senders: &[SenderQuery],
    ) -> Result<Vec<SenderMatch>> {
        let mut out = Vec::with_capacity(senders.len());
        for sender in senders {
            // An address with a hidden character is never a saved one.
            let hidden = sender
                .address
                .chars()
                .any(crate::contacts::vcard::is_hidden_char);
            let saved = if hidden {
                None
            } else {
                self.saved_sender(owner, visible, &address_key(&sender.address))?
            };
            let name_clash = match (&saved, &sender.name) {
                (None, Some(name)) => {
                    let key = crate::contacts::name_key(name);
                    if key.is_empty() {
                        None
                    } else {
                        self.name_clash(owner, visible, &key)?
                    }
                }
                _ => None,
            };
            out.push(SenderMatch {
                address: sender.address.clone(),
                saved,
                name_clash,
            });
        }
        Ok(out)
    }

    /// The contact saved with address key `key`: the person's own writable
    /// address books first.
    fn saved_sender(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        key: &str,
    ) -> Result<Option<SavedSender>> {
        let mut values: Vec<Value> = vec![
            Value::Text(key.to_owned()),
            Value::Text(owner.as_str().to_owned()),
        ];
        let clause = visible_clause("c", visible, &mut values);
        let sql = format!(
            "SELECT i.item_id, i.name, c.display_name, c.href, c.read_only FROM contact_emails e \
             JOIN contact_index i ON i.item_id = e.item_id \
             JOIN dav_collections c ON c.id = i.collection_id \
             JOIN accounts a ON a.id = i.account_id \
             WHERE e.address_key = ? AND a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 \
                 AND i.is_group = 0 AND {clause} \
             ORDER BY c.read_only, i.item_id LIMIT 1"
        );
        Ok(self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), |r| {
                let name: Option<String> = r.get(2)?;
                let href: String = r.get(3)?;
                Ok(SavedSender {
                    contact: DavItemId(r.get(0)?),
                    name: r.get(1)?,
                    book_name: book_name(name.as_deref(), &href),
                    read_only: r.get(4)?,
                })
            })
            .optional()?)
    }

    /// A contact whose name key is `key` (the person's own writable books
    /// first), with its first saved addresses.
    fn name_clash(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        key: &str,
    ) -> Result<Option<NameClash>> {
        let mut values: Vec<Value> = vec![
            Value::Text(key.to_owned()),
            Value::Text(owner.as_str().to_owned()),
        ];
        let clause = visible_clause("c", visible, &mut values);
        let sql = format!(
            "SELECT i.item_id, i.name FROM contact_index i \
             JOIN dav_collections c ON c.id = i.collection_id \
             JOIN accounts a ON a.id = i.account_id \
             WHERE i.name_key = ? AND a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 \
                 AND i.is_group = 0 AND {clause} ORDER BY c.read_only, i.item_id LIMIT 1"
        );
        let found = self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), |r| {
                Ok((DavItemId(r.get(0)?), r.get::<_, String>(1)?))
            })
            .optional()?;
        let Some((contact, name)) = found else {
            return Ok(None);
        };
        let keep = i64::try_from(MAX_CLASH_ADDRESSES).unwrap_or(i64::MAX);
        let addresses = self
            .conn
            .prepare_cached(
                "SELECT address FROM contact_emails WHERE item_id = ?1 \
                 ORDER BY position LIMIT ?2",
            )?
            .query_map(params![contact.0, keep], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(NameClash {
            contact,
            name,
            addresses,
        }))
    }

    /// Records that a message from account `id` of `owner` was accepted for
    /// `recipients` (address, name) at `at`, tied to the account's current
    /// mail host, keeping at most [`MAX_RECENT`] per account (the oldest
    /// dropped; another account's are never touched). Nothing when the
    /// account is not the owner's.
    pub(crate) fn record_recent(
        &mut self,
        owner: &OwnerId,
        id: AccountId,
        recipients: &[(String, Option<String>)],
        at: i64,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        let Some(host) = super::dav::account_host(&tx, owner, id)? else {
            return Ok(());
        };
        // Left from an earlier host (removed with it already; kept safe).
        tx.execute(
            "DELETE FROM recent_recipients WHERE account_id = ?1 AND host <> ?2",
            params![id.0, host],
        )?;
        {
            let mut upsert = tx.prepare_cached(
                "INSERT INTO recent_recipients (account_id, host, address_key, address, name, \
                     last_sent_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT (account_id, address_key) DO UPDATE SET \
                     host = excluded.host, address = excluded.address, \
                     name = COALESCE(excluded.name, recent_recipients.name), \
                     last_sent_at = excluded.last_sent_at",
            )?;
            for (address, name) in recipients {
                upsert.execute(params![id.0, host, address_key(address), address, name, at])?;
            }
        }
        let keep = i64::try_from(MAX_RECENT).unwrap_or(i64::MAX);
        tx.execute(
            "DELETE FROM recent_recipients WHERE rowid IN ( \
                 SELECT rowid FROM recent_recipients WHERE account_id = ?1 \
                 ORDER BY last_sent_at DESC, rowid DESC LIMIT -1 OFFSET ?2)",
            params![id.0, keep],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Forgets `address` (or, with `None`, every address) from Recently
    /// Written To of the `visible` accounts of `owner`. Returns how many
    /// rows went.
    pub(crate) fn forget_recent(
        &mut self,
        owner: &OwnerId,
        visible: &[Visible],
        address: Option<&str>,
    ) -> Result<u32> {
        let mut values: Vec<Value> = vec![Value::Text(owner.as_str().to_owned())];
        let clause = account_clause(visible, "account_id", &mut values);
        let mut sql = format!(
            "DELETE FROM recent_recipients WHERE account_id IN \
                 (SELECT id FROM accounts WHERE owner = ?) AND {clause}"
        );
        if let Some(address) = address {
            sql.push_str(" AND address_key = ?");
            values.push(Value::Text(address_key(address)));
        }
        let n = self.conn.execute(&sql, params_from_iter(values.iter()))?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    /// Recently Written To rows of account `id` (tests).
    #[cfg(test)]
    pub(crate) fn recent_count(&self, id: AccountId) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM recent_recipients WHERE account_id = ?1",
            [id.0],
            |r| r.get(0),
        )?)
    }

    /// Overwrites every stored card of account `id` with bytes that are no
    /// card (tests: completion and the sender check must not read them).
    #[cfg(test)]
    pub(crate) fn spoil_cards(&mut self, id: AccountId) -> Result<()> {
        self.conn.execute(
            "UPDATE dav_items SET raw = x'00' WHERE account_id = ?1",
            [id.0],
        )?;
        Ok(())
    }
}
