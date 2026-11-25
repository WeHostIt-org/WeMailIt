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
            "SELECT c.id, c.display_name, c.read_only, c.last_synced_at, c.href \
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
            ))
        })?;
        let mut books = Vec::new();
        for row in rows {
            let (book, name, read_only, last_synced_at, href) = row?;
            books.push(AddressBook {
                id: book,
                account: id,
                name: book_name(name.as_deref(), &href),
                read_only,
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
            "SELECT {SUMMARY}, c.display_name, c.href, d.raw FROM contact_index i \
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
                })
            })
            .optional()?)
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
