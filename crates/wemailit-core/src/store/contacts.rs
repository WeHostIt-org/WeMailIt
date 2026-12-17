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

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::ops::ControlFlow;

use wemailit_sql::{params, params_from_iter, Conn, OptionalExt, Row, Value};

use super::{SqlResult, Store};
use crate::contacts::lists::{LIST_UNDO_SECS, MAX_LIST_UNDO_PER_ACCOUNT};
use crate::contacts::vcard::MAX_MEMBERS;
use crate::contacts::vcard::{file_key, is_vlist, CardMember, Label, LabelKind};
use crate::contacts::{
    address_key, book_name, letter_of, query_words, words_start, AddressBook, Completion,
    CompletionContact, CompletionList, ContactList, ContactPage, ContactShow, ContactSort,
    ContactSummary, IndexRow, ListMember, ListMembership, NameClash, RecentAddress, Recipient,
    Recipients, SavedSender, SenderMatch, SenderQuery, MAX_CLASH_ADDRESSES, MAX_COMPLETIONS,
    MAX_RECENT, MAX_RECIPIENT_MEMBER_ROWS, RECIPIENTS_TIMEOUT,
};
use crate::error::{Error, Result};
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
    /// A list's members (`None` for a person).
    pub list: Option<ContactList>,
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
    /// A list: changed with the list operations only (never as a contact).
    pub list: bool,
}

/// A stored card being indexed again.
struct StoredCard {
    id: i64,
    collection: i64,
    account: i64,
    key: String,
    raw: Vec<u8>,
}

/// A card a list member names, as the index has it.
struct Found {
    id: DavItemId,
    list: bool,
    readable: bool,
    name: String,
    email: Option<String>,
}

/// A stored list member (`contact_members`): a `UID`, a plain address, or
/// a file name with the address and name its list saved (`saved_name` is
/// set for SOGo members only).
struct MemberRow {
    uid: Option<String>,
    address: Option<String>,
    file: Option<String>,
    saved_name: Option<String>,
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

/// A list as it was before a change, kept for Undo.
#[derive(Debug, Clone)]
pub(crate) struct ListUndo {
    pub id: i64,
    pub account: AccountId,
    pub host: String,
    pub book: DavCollectionId,
    pub href: String,
    pub raw: Vec<u8>,
    /// The version the change made: Undo writes only over it.
    pub etag: String,
}

/// Most lists of one address book offered for a contact
/// (`Store::contact_lists`).
pub(crate) const MAX_BOOK_LISTS: i64 = 1_000;

/// Most member rows looked at to find a contact's lists.
const MAX_MEMBERSHIP_ROWS: i64 = 200_000;

/// How many keys one statement looks up at most (one bound parameter each,
/// far under SQLite's 32,766 and PostgreSQL's 65,535): lookups of many keys
/// go a few statements at a time rather than one per key, since on
/// PostgreSQL every statement is a round trip.
pub(super) const KEYS_PER_STATEMENT: usize = 500;

/// `?, ?, …` (`n` placeholders) for an `IN` list.
pub(super) fn placeholders(n: usize) -> String {
    let mut out = String::with_capacity(n * 3);
    for i in 0..n {
        out.push_str(if i == 0 { "?" } else { ", ?" });
    }
    out
}

/// `(t.account_id = ? AND t.host = ?) OR …` for `visible`, with `t` the
/// table alias `alias` (`FALSE` when none), its values appended to
/// `values`.
pub(super) fn visible_clause(alias: &str, visible: &[Visible], values: &mut Vec<Value>) -> String {
    if visible.is_empty() {
        // A condition on both back ends (PostgreSQL takes no bare integer).
        return "(1 = 0)".to_owned();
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
        return "(1 = 0)".to_owned();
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
     i.first_email, i.company, c.read_only, i.letter_first, i.letter_last, i.is_group, \
     i.member_count";

/// The columns after [`SUMMARY`] start here.
const AFTER_SUMMARY: usize = 12;

fn summary_row(r: &Row<'_>, sort: ContactSort) -> SqlResult<ContactSummary> {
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
        list: r.get(10)?,
        members: r.get(11)?,
    })
}

/// A list member's `uid_key`, `address`, `file_key` and `name` columns.
fn member_columns(member: &CardMember) -> (Option<&str>, Option<&str>, Option<&str>, Option<&str>) {
    match member {
        CardMember::Card(k) => (Some(k.as_str()), None, None, None),
        CardMember::Address(a) => (None, Some(a.as_str()), None, None),
        CardMember::Reference {
            file,
            address,
            name,
        } => (
            None,
            address.as_deref(),
            file.as_deref(),
            Some(name.as_str()),
        ),
        CardMember::Unusable => (None, None, None, None),
    }
}

/// A list member as far as its card tells, in list order; a plain address
/// (with its member key) still to be matched to a person of the book
/// (`Store::list_members`).
enum Entry {
    Member(ListMember),
    Address(String, Option<String>),
}

/// The member key ([`CardMember::key`]) of a stored member row: the same the
/// card's line has, so a list change can name it.
fn row_key(m: &MemberRow) -> Option<String> {
    let member = match (&m.uid, &m.saved_name) {
        (Some(uid), _) => CardMember::Card(uid.clone()),
        (None, Some(name)) => CardMember::Reference {
            file: m.file.clone(),
            address: m.address.clone(),
            name: name.clone(),
        },
        (None, None) => match &m.address {
            Some(a) => CardMember::Address(a.clone()),
            None => CardMember::Unusable,
        },
    };
    member.key()
}

/// A contact or list named as recipients: its book, whether it is a list,
/// its name, first address and member count (`Store::recipients`).
type RecipientCard = (DavCollectionId, bool, String, Option<String>, u32);

/// One member row as JSON ([`insert_members`] on PostgreSQL).
#[derive(serde::Serialize)]
struct MemberJson<'a> {
    i: i64,
    p: i64,
    u: Option<&'a str>,
    a: Option<&'a str>,
    f: Option<&'a str>,
    n: Option<&'a str>,
}

/// SQLite: most member rows per statement (3,000 bound parameters at most,
/// under SQLite's 32,766).
const MEMBER_ROWS: usize = 500;

/// PostgreSQL: most member rows per statement (a sync stores fifty lists of
/// up to a thousand members at a time).
const PG_MEMBER_ROWS: usize = 20_000;

/// Inserts the member rows of each list of `lists` (list id, members; their
/// old ones are gone).
fn insert_members(tx: &Conn, lists: &[(i64, &[CardMember])]) -> Result<()> {
    let members: Vec<(i64, usize, &CardMember)> = lists
        .iter()
        .flat_map(|(item, members)| {
            members
                .iter()
                .enumerate()
                .map(move |(position, member)| (*item, position, member))
        })
        .collect();
    if members.is_empty() {
        return Ok(());
    }
    if tx.dialect() == wemailit_sql::Dialect::Postgres {
        // Many lists' members in one statement, as one JSON parameter: on
        // PostgreSQL every statement is a round trip (and a statement of
        // thousands of parameters is slow to bind).
        for chunk in members.chunks(PG_MEMBER_ROWS) {
            let rows: Vec<MemberJson<'_>> = chunk
                .iter()
                .map(|(item, position, member)| {
                    let (u, a, f, n) = member_columns(member);
                    MemberJson {
                        i: *item,
                        p: i64::try_from(*position).unwrap_or(i64::MAX),
                        u,
                        a,
                        f,
                        n,
                    }
                })
                .collect();
            let json = serde_json::to_string(&rows)
                .map_err(|e| Error::Internal(format!("list members as JSON: {e}")))?;
            tx.prepare_cached(super::sql::PG_INSERT_MEMBERS)?
                .execute([json])?;
        }
        return Ok(());
    }
    let text = |rows: usize| {
        let mut sql = String::from(
            "INSERT INTO contact_members (item_id, position, uid_key, address, file_key, \
             name) VALUES ",
        );
        for n in 0..rows {
            sql.push_str(if n == 0 {
                "(?, ?, ?, ?, ?, ?)"
            } else {
                ", (?, ?, ?, ?, ?, ?)"
            });
        }
        sql
    };
    let text_of = |v: Option<&str>| v.map_or(Value::Null, |s| Value::Text(s.to_owned()));
    let mut values: Vec<Value> = Vec::with_capacity(MEMBER_ROWS * 6);
    for chunk in members.chunks(MEMBER_ROWS) {
        values.clear();
        for (item, position, member) in chunk {
            let (uid, address, file, name) = member_columns(member);
            values.push(Value::Integer(*item));
            values.push(Value::Integer(i64::try_from(*position).unwrap_or(i64::MAX)));
            values.extend([text_of(uid), text_of(address), text_of(file), text_of(name)]);
        }
        let sql = text(chunk.len());
        let mut insert = if chunk.len() == MEMBER_ROWS {
            tx.prepare_cached(&sql)?
        } else {
            tx.prepare(&sql)?
        };
        insert.execute(params_from_iter(values.iter()))?;
    }
    Ok(())
}

/// The index of one stored card ([`index_items`]): item `item` of
/// collection `collection`, account `account`, stored at `href_key`.
pub(super) struct CardIndex<'a> {
    pub item: i64,
    pub collection: i64,
    pub account: i64,
    pub href_key: &'a str,
    pub row: &'a IndexRow,
}

/// Most cards one `contact_index` statement writes (20 bound parameters
/// each: 2,000 at most).
const INDEX_ROWS: usize = 100;

/// Most addresses one `contact_emails` statement writes (8 bound
/// parameters each).
const EMAIL_ROWS: usize = 500;

/// `(?, …), (?, …)`: `rows` groups of `columns` placeholders.
fn value_groups(rows: usize, columns: usize) -> String {
    let group = format!("({})", placeholders(columns));
    let mut out = String::with_capacity(rows * (group.len() + 2));
    for n in 0..rows {
        if n > 0 {
            out.push_str(", ");
        }
        out.push_str(&group);
    }
    out
}

/// Writes the index of each of `cards` inside the caller's transaction: the
/// same rows as one card at a time (a card named twice: its last index), in
/// a few statements for all of them (on PostgreSQL every statement is a
/// round trip, and a sync stores fifty cards at a time).
pub(super) fn index_items(tx: &Conn, cards: &[CardIndex<'_>]) -> Result<()> {
    if cards.is_empty() {
        return Ok(());
    }
    // The last index of each card, in the order first named.
    let mut last: HashMap<i64, usize> = HashMap::with_capacity(cards.len());
    let mut order: Vec<i64> = Vec::with_capacity(cards.len());
    for (n, c) in cards.iter().enumerate() {
        if last.insert(c.item, n).is_none() {
            order.push(c.item);
        }
    }
    let cards: Vec<&CardIndex<'_>> = order.iter().map(|item| &cards[last[item]]).collect();
    write_index_rows(tx, &cards)?;
    // Their old members and addresses go, then the new ones are written.
    for chunk in order.chunks(KEYS_PER_STATEMENT) {
        let in_ids = placeholders(chunk.len());
        for table in ["contact_members", "contact_emails"] {
            let sql = format!("DELETE FROM {table} WHERE item_id IN ({in_ids})");
            let mut stmt = if chunk.len() == KEYS_PER_STATEMENT {
                tx.prepare_cached(&sql)?
            } else {
                tx.prepare(&sql)?
            };
            stmt.execute(params_from_iter(chunk.iter()))?;
        }
    }
    let lists: Vec<(i64, &[CardMember])> = cards
        .iter()
        .map(|c| (c.item, c.row.members.as_slice()))
        .collect();
    insert_members(tx, &lists)?;
    insert_emails(tx, &cards)
}

/// What a `contact_index` row needs beyond the card's own fields.
struct IndexExtra {
    letter_first: String,
    letter_last: String,
    email_count: i64,
    file_key: Option<String>,
    dup_name: Option<String>,
    dup_phones: Option<String>,
    dup_changed: Option<String>,
}

/// Writes (adds or replaces) the `contact_index` rows of `cards` (each card
/// once).
fn write_index_rows(tx: &Conn, cards: &[&CardIndex<'_>]) -> Result<()> {
    let extras: Vec<IndexExtra> = cards
        .iter()
        .map(|c| IndexExtra {
            letter_first: letter_of(&c.row.sort_first),
            letter_last: letter_of(&c.row.sort_last),
            email_count: i64::try_from(c.row.email_count).unwrap_or(i64::MAX),
            file_key: file_key(c.href_key),
            dup_name: c.row.dup.as_ref().map(|d| d.name.clone()),
            dup_phones: c.row.dup.as_ref().map(|d| d.phones.clone()),
            dup_changed: c.row.dup.as_ref().and_then(|d| d.changed.clone()),
        })
        .collect();
    let pairs: Vec<(&CardIndex<'_>, &IndexExtra)> = cards.iter().copied().zip(&extras).collect();
    for chunk in pairs.chunks(INDEX_ROWS) {
        let sql = format!(
            "INSERT INTO contact_index (item_id, collection_id, account_id, is_group, name, \
                 name_last_first, first_email, company, sort_first, sort_last, letter_first, \
                 letter_last, name_key, name_text, search_text, email_count, uid_key, \
                 member_count, file_key, readable, dup_name, dup_phones, dup_changed) \
             VALUES {} {INDEX_UPSERT}",
            value_groups(chunk.len(), 23)
        );
        let mut values: Vec<&dyn wemailit_sql::Param> = Vec::with_capacity(chunk.len() * 23);
        for (c, x) in chunk {
            let r = c.row;
            values.extend([
                &c.item as &dyn wemailit_sql::Param,
                &c.collection,
                &c.account,
                &r.is_group,
                &r.name,
                &r.name_last_first,
                &r.first_email,
                &r.company,
                &r.sort_first,
                &r.sort_last,
                &x.letter_first,
                &x.letter_last,
                &r.name_key,
                &r.name_text,
                &r.search_text,
                &x.email_count,
                &r.uid_key,
                &r.member_count,
                &x.file_key,
                &r.readable,
                &x.dup_name,
                &x.dup_phones,
                &x.dup_changed,
            ]);
        }
        let mut stmt = if chunk.len() == INDEX_ROWS {
            tx.prepare_cached(&sql)?
        } else {
            tx.prepare(&sql)?
        };
        stmt.execute(params_from_iter(values))?;
    }
    Ok(())
}

/// One address row: its card, position, label kind and address.
type EmailRow<'e> = (
    &'e CardIndex<'e>,
    i64,
    &'static str,
    &'e crate::contacts::IndexedEmail,
);

/// Inserts the `contact_emails` rows of `cards` (their old ones are gone):
/// each card's addresses in its order; an address named twice in one card
/// keeps its first place (`DO NOTHING`, row by row in order). An address
/// whose key is longer than [`super::MAX_INDEXED_TEXT_BYTES`] (no real one
/// comes near) is left out of the index; the card keeps it.
fn insert_emails(tx: &Conn, cards: &[&CardIndex<'_>]) -> Result<()> {
    let emails: Vec<EmailRow<'_>> = cards
        .iter()
        .flat_map(|c| {
            c.row
                .emails
                .iter()
                .enumerate()
                .filter(|(_, e)| e.key.len() <= super::MAX_INDEXED_TEXT_BYTES)
                .map(move |(p, e)| {
                    (
                        *c,
                        i64::try_from(p).unwrap_or(i64::MAX),
                        e.label.kind.as_str(),
                        e,
                    )
                })
        })
        .collect();
    for chunk in emails.chunks(EMAIL_ROWS) {
        let sql = format!(
            "INSERT INTO contact_emails (item_id, account_id, address_key, address, \
                 position, label_kind, label_custom, search) \
             VALUES {} ON CONFLICT (item_id, address_key) DO NOTHING",
            value_groups(chunk.len(), 8)
        );
        let mut values: Vec<&dyn wemailit_sql::Param> = Vec::with_capacity(chunk.len() * 8);
        for (c, position, kind, e) in chunk {
            values.extend([
                &c.item as &dyn wemailit_sql::Param,
                &c.account,
                &e.key,
                &e.address,
                position,
                kind,
                &e.label.custom,
                &e.search,
            ]);
        }
        let mut stmt = if chunk.len() == EMAIL_ROWS {
            tx.prepare_cached(&sql)?
        } else {
            tx.prepare(&sql)?
        };
        stmt.execute(params_from_iter(values))?;
    }
    Ok(())
}

/// The `ON CONFLICT` part of writing a card's `contact_index` row.
const INDEX_UPSERT: &str = "ON CONFLICT (item_id) DO UPDATE SET \
             collection_id = excluded.collection_id, account_id = excluded.account_id, \
             is_group = excluded.is_group, name = excluded.name, \
             name_last_first = excluded.name_last_first, first_email = excluded.first_email, \
             company = excluded.company, sort_first = excluded.sort_first, \
             sort_last = excluded.sort_last, letter_first = excluded.letter_first, \
             letter_last = excluded.letter_last, name_key = excluded.name_key, \
             name_text = excluded.name_text, search_text = excluded.search_text, \
             email_count = excluded.email_count, uid_key = excluded.uid_key, \
             member_count = excluded.member_count, file_key = excluded.file_key, \
             readable = excluded.readable, dup_name = excluded.dup_name, \
             dup_phones = excluded.dup_phones, dup_changed = excluded.dup_changed";

/// Drops copies of account `account` older than 30 days before `now`, then
/// the oldest beyond [`crate::contacts::MAX_DELETED_PER_ACCOUNT`] and
/// [`crate::contacts::MAX_DELETED_BYTES_PER_ACCOUNT`] (inside the caller's
/// transaction). Copies with an id from `protect` on (those of the request
/// running) are counted first, so they are never the ones dropped (the
/// caller keeps them within the caps).
pub(super) fn purge_deleted(tx: &Conn, account: AccountId, now: i64, protect: i64) -> Result<()> {
    use crate::contacts::{
        DELETED_KEEP_SECS, MAX_DELETED_BYTES_PER_ACCOUNT, MAX_DELETED_PER_ACCOUNT,
    };
    tx.execute(
        "DELETE FROM contact_deleted WHERE account_id = ?1 AND deleted_at < ?2 AND id < ?3",
        params![account.0, now - DELETED_KEEP_SECS, protect],
    )?;
    tx.execute(
        &format!(
            "DELETE FROM contact_deleted WHERE id IN ( \
                 SELECT id FROM contact_deleted WHERE account_id = ?1 \
                 ORDER BY id >= ?3 DESC, deleted_at DESC, id DESC {} OFFSET ?2)",
            super::sql::no_limit(tx)
        ),
        params![account.0, MAX_DELETED_PER_ACCOUNT, protect],
    )?;
    // The newest first, until the bytes are used up: the rest go.
    tx.execute(
        "DELETE FROM contact_deleted WHERE id IN ( \
             SELECT id FROM ( \
                 SELECT id, SUM(size) OVER ( \
                     ORDER BY id >= ?3 DESC, deleted_at DESC, id DESC) AS running \
                 FROM contact_deleted WHERE account_id = ?1) totals \
             WHERE running > CAST(?2 AS BIGINT))",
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
    /// Cards left out: not UTF-8 text, or SOGo lists (`BEGIN:VLIST`, not
    /// a vCard: a `.vcf` file holds vCards only).
    pub skipped: u32,
}

impl ExportText {
    /// Adds the card `raw`; false when the file would pass `max_bytes`.
    fn push(&mut self, raw: &[u8], max_bytes: usize) -> bool {
        if is_vlist(raw) {
            self.skipped = self.skipped.saturating_add(1);
            return true;
        }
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

/// Contacts (lists included) in collection `id`.
fn count_in(conn: &Conn, id: DavCollectionId) -> Result<u32> {
    let n: i64 = conn
        .prepare_cached("SELECT COUNT(*) FROM contact_index WHERE collection_id = ?1")?
        .query_row([id.0], |r| r.get(0))?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

/// `AND (instr(name, ?) > 0 OR …)` for each of `words` (each must start a
/// word of one of `columns`), with its values appended to `values`.
fn words_filter(
    conn: &Conn,
    columns: &[&str],
    words: &[String],
    values: &mut Vec<Value>,
) -> String {
    let mut sql = String::new();
    for word in words {
        sql.push_str(" AND (");
        for (i, column) in columns.iter().enumerate() {
            if i > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str(&super::sql::text_contains(conn, column, "?"));
            values.push(Value::Text(format!(" {word}")));
        }
        sql.push(')');
    }
    sql
}

/// The `meta` key set by a migration that changed the contacts index: the
/// stored cards are indexed again when the store opens
/// ([`Store::reindex_contacts`]).
pub(super) const REINDEX_KEY: &str = "contacts_reindex";
/// How long indexing the stored cards again may take when the store opens;
/// the cards not reached by then are dropped and fetched again.
pub(super) const REINDEX_TIME: std::time::Duration = std::time::Duration::from_secs(120);
/// Most stored cards read for one step of indexing again.
const REINDEX_BATCH: i64 = 200;
/// Most bytes of stored cards read for one step (cards are at most
/// [`crate::dav::MAX_ITEM_BYTES`] each).
const REINDEX_BATCH_BYTES: usize = 8 * 1024 * 1024;

impl Store {
    /// Indexes every stored card again from its stored text, once, after a
    /// migration asked for it ([`REINDEX_KEY`]): so contacts, completion,
    /// lists and the sender checks keep working across the upgrade, and
    /// nothing is downloaded again. In steps (at most [`REINDEX_BATCH`]
    /// cards and [`REINDEX_BATCH_BYTES`]): each step's cards are read
    /// ([`crate::contacts::index_row_guarded`]: capped, a panic makes a card
    /// unreadable) before its write transaction opens. Each card's size is
    /// counted again with its new index. Past `budget`, the cards not
    /// reached are dropped and their books' sync state reset, so they are
    /// fetched (and indexed) again by the next sync. Stopped half way (the
    /// app quit), it goes on at the next open.
    pub(super) fn reindex_contacts(&mut self, budget: std::time::Duration) -> Result<()> {
        let pending: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1)",
            [REINDEX_KEY],
            |r| r.get(0),
        )?;
        if !pending {
            return Ok(());
        }
        let started = std::time::Instant::now();
        let mut after = 0i64;
        let mut done = 0u64;
        loop {
            if started.elapsed() >= budget {
                let tx = super::sql::write_tx(&self.conn)?;
                tx.execute(
                    "UPDATE dav_collections \
                        SET sync_token = NULL, ctag = NULL, full_pending = 0, \
                            last_synced_at = NULL \
                      WHERE id IN (SELECT DISTINCT d.collection_id FROM dav_items d \
                          JOIN dav_collections c ON c.id = d.collection_id \
                          WHERE c.kind = 'contacts' AND d.id > ?1)",
                    [after],
                )?;
                let dropped = tx.execute(
                    "DELETE FROM dav_items WHERE id > ?1 AND collection_id IN \
                         (SELECT id FROM dav_collections WHERE kind = 'contacts')",
                    [after],
                )?;
                tx.commit()?;
                tracing::warn!(
                    indexed = done,
                    dropped,
                    "indexing the stored contacts again took too long; the rest are fetched again"
                );
                break;
            }
            let batch = self.reindex_batch(after)?;
            let Some(last) = batch.last().map(|b| b.id) else {
                break;
            };
            // Read outside the write transaction.
            let rows: Vec<IndexRow> = batch
                .iter()
                .map(|b| crate::contacts::index_row_guarded(&b.raw))
                .collect();
            let tx = super::sql::write_tx(&self.conn)?;
            let cards: Vec<CardIndex<'_>> = batch
                .iter()
                .zip(&rows)
                .map(|(b, row)| CardIndex {
                    item: b.id,
                    collection: b.collection,
                    account: b.account,
                    href_key: &b.key,
                    row,
                })
                .collect();
            index_items(&tx, &cards)?;
            for (b, row) in batch.iter().zip(&rows) {
                let size =
                    b.raw.len() + row.stored_bytes() + file_key(&b.key).map_or(0, |k| k.len());
                tx.prepare_cached("UPDATE dav_items SET size = ?2 WHERE id = ?1")?
                    .execute(params![b.id, i64::try_from(size).unwrap_or(i64::MAX)])?;
            }
            tx.commit()?;
            done += u64::try_from(batch.len()).unwrap_or(0);
            after = last;
        }
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", [REINDEX_KEY])?;
        if done > 0 {
            tracing::info!(cards = done, "indexed the stored contacts again");
        }
        Ok(())
    }

    /// The next stored cards after item `after`, in id order, within
    /// [`REINDEX_BATCH`] and [`REINDEX_BATCH_BYTES`] (always at least one).
    fn reindex_batch(&self, after: i64) -> Result<Vec<StoredCard>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT d.id, d.collection_id, d.account_id, d.href_key, d.raw FROM dav_items d \
             JOIN dav_collections c ON c.id = d.collection_id \
             WHERE c.kind = 'contacts' AND d.id > ?1 ORDER BY d.id LIMIT ?2",
        )?;
        let mut out: Vec<StoredCard> = Vec::new();
        let mut bytes = 0usize;
        stmt.query_until(params![after, REINDEX_BATCH], |r| {
            let card = StoredCard {
                id: r.get(0)?,
                collection: r.get(1)?,
                account: r.get(2)?,
                key: r.get(3)?,
                raw: r.get(4)?,
            };
            bytes = bytes.saturating_add(card.raw.len());
            out.push(card);
            Ok(if bytes >= REINDEX_BATCH_BYTES {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            })
        })?;
        Ok(out)
    }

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
                 AND c.host = ?3 AND c.shown = 1 AND c.gone_at IS NULL \
             ORDER BY c.id",
        )?;
        let rows = stmt.query_map(params![id.0, owner.as_str(), host], |r| {
            Ok((
                DavCollectionId(r.get(0)?),
                r.get::<Option<String>>(1)?,
                r.get::<bool>(2)?,
                r.get::<Option<i64>>(3)?,
                r.get::<String>(4)?,
                r.get::<String>(5)?,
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

    /// Contacts (lists included) of account `id` of `owner` on `host`, and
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
                     AND c.gone_at IS NULL",
            )?
            .query_row(params![id.0, owner.as_str(), host], |r| r.get(0))?;
        let last: Option<i64> = self
            .conn
            .prepare_cached(
                "SELECT MAX(c.last_synced_at) FROM dav_collections c \
                 JOIN accounts a ON a.id = c.account_id \
                 WHERE c.account_id = ?1 AND a.owner = ?2 AND c.kind = 'contacts' \
                     AND c.host = ?3 AND c.shown = 1 AND c.gone_at IS NULL",
            )?
            .query_row(params![id.0, owner.as_str(), host], |r| r.get(0))?;
        Ok((u32::try_from(n).unwrap_or(u32::MAX), last))
    }

    /// A page of contacts of `owner` in the `visible` accounts (or `book`),
    /// people, lists or both (`show`), matching every word of `text`, in
    /// `sort` order (letter `#` last).
    #[allow(clippy::too_many_arguments)] // the query's parts, all needed
    pub(crate) fn contacts(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        book: Option<DavCollectionId>,
        show: ContactShow,
        text: &str,
        sort: ContactSort,
        offset: u32,
        limit: u32,
    ) -> Result<ContactPage> {
        let mut values: Vec<Value> = vec![Value::Text(owner.as_str().to_owned())];
        let kind = match show {
            ContactShow::All => "",
            ContactShow::People => " AND i.is_group = 0",
            ContactShow::Lists => " AND i.is_group = 1",
        };
        let mut filter = format!(
            "a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 AND c.gone_at IS NULL{kind} \
             AND {}",
            visible_clause("c", visible, &mut values)
        );
        if let Some(book) = book {
            filter.push_str(" AND i.collection_id = ?");
            values.push(Value::Integer(book.0));
        }
        filter.push_str(&words_filter(
            &self.conn,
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
            .collect::<SqlResult<Vec<_>>>()?;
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
                 AND c.gone_at IS NULL AND {clause}"
        );
        let stored = self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), |r| {
                let summary = summary_row(r, ContactSort::FirstName)?;
                let name: Option<String> = r.get(AFTER_SUMMARY)?;
                let href: String = r.get(AFTER_SUMMARY + 1)?;
                Ok(StoredContact {
                    summary,
                    book_name: book_name(name.as_deref(), &href),
                    raw: r.get(AFTER_SUMMARY + 2)?,
                    etag: r.get(AFTER_SUMMARY + 3)?,
                    list: None,
                })
            })
            .optional()?;
        let Some(mut stored) = stored else {
            return Ok(None);
        };
        if stored.summary.list {
            let (list, _) = self.list_members(
                stored.summary.id,
                stored.summary.book,
                stored.summary.members,
                u32::try_from(MAX_MEMBERS).unwrap_or(u32::MAX),
            )?;
            stored.list = Some(list);
        }
        Ok(Some(stored))
    }

    /// The summaries and address book names of contacts `ids` of `owner` in
    /// the `visible` accounts, without their cards (Find Duplicates, review
    /// M6); an id not found is not in the map.
    pub(crate) fn contact_summaries(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        ids: &[DavItemId],
    ) -> Result<HashMap<DavItemId, (ContactSummary, String)>> {
        let mut out = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(KEYS_PER_STATEMENT) {
            let mut values: Vec<Value> = chunk.iter().map(|i| Value::Integer(i.0)).collect();
            values.push(Value::Text(owner.as_str().to_owned()));
            let clause = visible_clause("c", visible, &mut values);
            let sql = format!(
                "SELECT {SUMMARY}, c.display_name, c.href FROM contact_index i \
                 JOIN dav_collections c ON c.id = i.collection_id \
                 JOIN accounts a ON a.id = i.account_id \
                 WHERE i.item_id IN ({}) AND a.owner = ? AND c.kind = 'contacts' \
                     AND c.shown = 1 AND c.gone_at IS NULL AND {clause}",
                placeholders(chunk.len())
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(values.iter()), |r| {
                let summary = summary_row(r, ContactSort::FirstName)?;
                let name: Option<String> = r.get(AFTER_SUMMARY)?;
                let href: String = r.get(AFTER_SUMMARY + 1)?;
                Ok((summary, book_name(name.as_deref(), &href)))
            })?;
            for row in rows {
                let (summary, book) = row?;
                out.insert(summary.id, (summary, book));
            }
        }
        Ok(out)
    }

    /// For each of `keys`, the one card of book `book` whose `column`
    /// (`uid_key` or `file_key`, a fixed column name) is that key; a key
    /// with no card, or more than one, is not in the map (a member named by
    /// two cards is found nowhere, so no second card can take a member's
    /// place). A few statements for any number of keys
    /// ([`KEYS_PER_STATEMENT`] each), not one per key: on PostgreSQL each
    /// statement is a round trip.
    fn cards_by(
        &self,
        book: DavCollectionId,
        column: &'static str,
        keys: &[&str],
    ) -> Result<HashMap<String, Found>> {
        let mut unique: Vec<&str> = keys.to_vec();
        unique.sort_unstable();
        unique.dedup();
        let mut out = HashMap::with_capacity(unique.len());
        for chunk in unique.chunks(KEYS_PER_STATEMENT) {
            let sql = format!(
                "SELECT x.k, x.item_id, x.is_group, x.readable, x.name, x.first_email FROM ( \
                     SELECT {column} AS k, item_id, is_group, readable, name, first_email, \
                         COUNT(*) OVER (PARTITION BY {column}) AS n \
                     FROM contact_index WHERE collection_id = ? AND {column} IN ({}) \
                 ) x WHERE x.n = 1",
                placeholders(chunk.len())
            );
            let mut values = Vec::with_capacity(chunk.len() + 1);
            values.push(Value::Integer(book.0));
            values.extend(chunk.iter().map(|k| Value::Text((*k).to_owned())));
            let rows: Vec<(String, Found)> = self
                .conn
                .prepare(&sql)?
                .query_map(params_from_iter(values.iter()), |r| {
                    Ok((
                        r.get(0)?,
                        Found {
                            id: DavItemId(r.get(1)?),
                            list: r.get(2)?,
                            readable: r.get(3)?,
                            name: r.get(4)?,
                            email: r.get(5)?,
                        },
                    ))
                })?
                .collect::<SqlResult<_>>()?;
            out.extend(rows);
        }
        Ok(out)
    }

    /// For each of `addresses` (by [`address_key`]: case and display forms
    /// ignored), the one person of book `book` with it; an address of no
    /// person, or of more than one, is not in the map. As [`Self::cards_by`],
    /// a few statements for any number.
    fn people_with_addresses(
        &self,
        book: DavCollectionId,
        addresses: &[String],
    ) -> Result<HashMap<String, (DavItemId, String)>> {
        let mut keys: Vec<String> = addresses.iter().map(|a| address_key(a)).collect();
        keys.sort_unstable();
        keys.dedup();
        let mut out = HashMap::with_capacity(keys.len());
        for chunk in keys.chunks(KEYS_PER_STATEMENT) {
            let sql = format!(
                "SELECT x.k, x.item_id, x.name FROM ( \
                     SELECT d.k, d.item_id, d.name, COUNT(*) OVER (PARTITION BY d.k) AS n \
                     FROM (SELECT DISTINCT e.address_key AS k, p.item_id, p.name \
                           FROM contact_emails e JOIN contact_index p ON p.item_id = e.item_id \
                           WHERE p.collection_id = ? AND p.is_group = 0 \
                               AND e.address_key IN ({})) d \
                 ) x WHERE x.n = 1",
                placeholders(chunk.len())
            );
            let mut values = Vec::with_capacity(chunk.len() + 1);
            values.push(Value::Integer(book.0));
            values.extend(chunk.iter().map(|k| Value::Text(k.clone())));
            let rows: Vec<(String, (DavItemId, String))> = self
                .conn
                .prepare(&sql)?
                .query_map(params_from_iter(values.iter()), |r| {
                    Ok((r.get(0)?, (DavItemId(r.get(1)?), r.get(2)?)))
                })?
                .collect::<SqlResult<_>>()?;
            out.extend(rows);
        }
        Ok(out)
    }

    /// The members of list `list` (already found the owner's, visible) of
    /// book `book`, with `count` members in all, reading at most `budget`
    /// member rows; with the rows read. Each is looked up in the same book
    /// only, among exactly one card there:
    ///
    /// - by `UID` (vCard lists): a person, or a list ([`ContactList::nested`]);
    /// - by file name (SOGo lists): a readable person, or a list; when the
    ///   card is gone, cannot be read or is named twice, the address and
    ///   name the list saved stand in (a plain address);
    /// - a `mailto:` address: the one person of the book with it, else a
    ///   plain address.
    ///
    /// Anything else is not found.
    fn list_members(
        &self,
        list: DavItemId,
        book: DavCollectionId,
        count: u32,
        budget: u32,
    ) -> Result<(ContactList, u32)> {
        let rows: Vec<MemberRow> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT uid_key, address, file_key, name FROM contact_members \
                 WHERE item_id = ?1 ORDER BY position LIMIT ?2",
            )?;
            stmt.query_map(params![list.0, budget], |r| {
                Ok(MemberRow {
                    uid: r.get(0)?,
                    address: r.get(1)?,
                    file: r.get(2)?,
                    saved_name: r.get(3)?,
                })
            })?
            .collect::<SqlResult<_>>()?
        };
        let read = u32::try_from(rows.len()).unwrap_or(u32::MAX);
        // The cards the members name, looked up together.
        let uids: Vec<&str> = rows.iter().filter_map(|m| m.uid.as_deref()).collect();
        let files: Vec<&str> = rows
            .iter()
            .filter(|m| m.uid.is_none())
            .filter_map(|m| m.file.as_deref())
            .collect();
        let by_uid = self.cards_by(book, "uid_key", &uids)?;
        let by_file = self.cards_by(book, "file_key", &files)?;
        let mut out = ContactList::default();
        let mut entries: Vec<Entry> = Vec::with_capacity(rows.len());
        for m in rows {
            let card = match (&m.uid, &m.file) {
                (Some(uid), _) => by_uid.get(uid.as_str()),
                (None, Some(file)) => by_file.get(file.as_str()),
                (None, None) => None,
            };
            let key = row_key(&m);
            match card {
                Some(c) if c.list => out.nested = out.nested.saturating_add(1),
                Some(c) if c.readable || m.uid.is_some() => {
                    entries.push(Entry::Member(ListMember {
                        contact: Some(c.id),
                        name: c.name.clone(),
                        address: c.email.clone(),
                        key,
                    }));
                }
                // A SOGo member whose card is gone or unreadable: what the
                // list saved, as a plain address.
                _ if m.saved_name.is_some() => match m.address {
                    Some(address) => entries.push(Entry::Member(ListMember {
                        contact: None,
                        name: m.saved_name.unwrap_or_default(),
                        address: Some(address),
                        key,
                    })),
                    None => out.not_found = out.not_found.saturating_add(1),
                },
                _ => match (&m.uid, m.address) {
                    (None, Some(address)) => entries.push(Entry::Address(address, key)),
                    _ => out.not_found = out.not_found.saturating_add(1),
                },
            }
        }
        let addresses: Vec<String> = entries
            .iter()
            .filter_map(|e| match e {
                Entry::Address(a, _) => Some(a.clone()),
                Entry::Member(_) => None,
            })
            .collect();
        let people = self.people_with_addresses(book, &addresses)?;
        out.members = entries
            .into_iter()
            .map(|e| match e {
                Entry::Member(member) => member,
                Entry::Address(address, key) => match people.get(&address_key(&address)) {
                    Some((id, name)) => ListMember {
                        contact: Some(*id),
                        name: name.clone(),
                        address: Some(address),
                        key,
                    },
                    None => ListMember {
                        contact: None,
                        name: String::new(),
                        address: Some(address),
                        key,
                    },
                },
            })
            .collect();
        // Members never stored (past the read cap); not those left unread
        // by `budget`.
        let stored: i64 = self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM contact_members WHERE item_id = ?1")?
            .query_row([list.0], |r| r.get(0))?;
        out.more = count.saturating_sub(u32::try_from(stored).unwrap_or(u32::MAX));
        Ok((out, read))
    }

    /// Contacts and lists `ids` of `owner` in the `visible` accounts as
    /// recipients ([`Recipients`]): a person's first address, every member
    /// of a list (looked up in its own book), each address once, at most
    /// `max`, looking at most [`MAX_RECIPIENT_MEMBER_ROWS`] list members in
    /// all, within [`RECIPIENTS_TIMEOUT`] (else [`Error::Timeout`]).
    /// `Err(id)` names the first id that is not the owner's (or not
    /// visible): nothing is answered then.
    pub(crate) fn recipients(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        ids: &[DavItemId],
        max: usize,
    ) -> Result<std::result::Result<Recipients, DavItemId>> {
        let watch = self.conn.watch(RECIPIENTS_TIMEOUT, None)?;
        let result = self.recipients_now(owner, visible, ids, max);
        let expired = watch.expired();
        drop(watch);
        match result {
            Err(_) if expired => Err(Error::Timeout("looking up the recipients")),
            other => other,
        }
    }

    fn recipients_now(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        ids: &[DavItemId],
        max: usize,
    ) -> Result<std::result::Result<Recipients, DavItemId>> {
        let found = match self.recipient_cards(owner, visible, ids)? {
            Ok(found) => found,
            Err(id) => return Ok(Err(id)),
        };
        let mut out = Recipients::default();
        let mut seen: HashSet<String> = HashSet::new();
        // Adds an address (once); false when `max` is reached (stop).
        let mut add = |out: &mut Recipients, name: String, address: String| -> bool {
            if seen.contains(&address_key(&address)) {
                return true;
            }
            if out.recipients.len() >= max {
                out.truncated = true;
                return false;
            }
            seen.insert(address_key(&address));
            out.recipients.push(Recipient { name, address });
            true
        };
        let mut budget = MAX_RECIPIENT_MEMBER_ROWS;
        'ids: for (id, (book, list, name, email, count)) in found {
            if self.conn.watch_expired() {
                return Err(Error::Timeout("looking up the recipients"));
            }
            if !list {
                match email {
                    Some(address) => {
                        if !add(&mut out, name, address) {
                            break;
                        }
                    }
                    None => out.without_address = out.without_address.saturating_add(1),
                }
                continue;
            }
            // The work is bounded, not only the answer: members looked at
            // count whether they give an address or not.
            let stored = count.min(u32::try_from(MAX_MEMBERS).unwrap_or(u32::MAX));
            if budget == 0 && stored > 0 {
                out.truncated = true;
                break;
            }
            let (members, read) = self.list_members(id, book, count, budget)?;
            budget = budget.saturating_sub(read);
            out.not_found = out.not_found.saturating_add(members.not_found);
            out.nested = out.nested.saturating_add(members.nested);
            out.more = out.more.saturating_add(members.more);
            for m in members.members {
                match m.address {
                    Some(address) => {
                        if !add(&mut out, m.name, address) {
                            break 'ids;
                        }
                    }
                    None => out.without_address = out.without_address.saturating_add(1),
                }
            }
            if read < stored {
                // The bound was reached inside this list.
                out.truncated = true;
                break;
            }
        }
        Ok(Ok(out))
    }

    /// The cards `ids` name, in order, if all are the owner's and visible;
    /// else the first id that is not.
    fn recipient_cards(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        ids: &[DavItemId],
    ) -> Result<std::result::Result<Vec<(DavItemId, RecipientCard)>, DavItemId>> {
        type Card = RecipientCard;
        let mut values: Vec<Value> = vec![Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        // Every id first, a few statements for all of them (on PostgreSQL
        // each is a round trip): one not the owner's answers nothing.
        let mut unique: Vec<i64> = ids.iter().map(|id| id.0).collect();
        unique.sort_unstable();
        unique.dedup();
        let mut cards: HashMap<i64, Card> = HashMap::with_capacity(unique.len());
        for chunk in unique.chunks(KEYS_PER_STATEMENT) {
            let sql = format!(
                "SELECT i.item_id, i.collection_id, i.is_group, i.name, i.first_email, \
                     i.member_count \
                 FROM contact_index i \
                 JOIN dav_collections c ON c.id = i.collection_id \
                 JOIN accounts a ON a.id = i.account_id \
                 WHERE i.item_id IN ({}) AND a.owner = ? AND c.kind = 'contacts' \
                     AND c.shown = 1 AND c.gone_at IS NULL AND {clause}",
                placeholders(chunk.len())
            );
            let mut chunk_values: Vec<Value> = Vec::with_capacity(chunk.len() + values.len());
            chunk_values.extend(chunk.iter().map(|id| Value::Integer(*id)));
            chunk_values.extend(values.iter().cloned());
            let rows: Vec<(i64, Card)> = self
                .conn
                .prepare(&sql)?
                .query_map(params_from_iter(chunk_values.iter()), |r| {
                    Ok((
                        r.get(0)?,
                        (
                            DavCollectionId(r.get(1)?),
                            r.get::<bool>(2)?,
                            r.get::<String>(3)?,
                            r.get::<Option<String>>(4)?,
                            r.get::<u32>(5)?,
                        ),
                    ))
                })?
                .collect::<SqlResult<_>>()?;
            cards.extend(rows);
        }
        let mut found = Vec::with_capacity(ids.len());
        for id in ids {
            match cards.get(&id.0) {
                Some(card) => found.push((*id, card.clone())),
                None => return Ok(Err(*id)),
            }
        }
        Ok(Ok(found))
    }

    /// Contact `id` of `owner` in the `visible` accounts (lists included:
    /// [`WritableContact::list`]), with what changing it on the server needs.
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
                 c.read_only, d.href, d.href_key, d.etag, d.raw, i.name, i.first_email, \
                 i.is_group \
             FROM contact_index i \
             JOIN dav_collections c ON c.id = i.collection_id \
             JOIN accounts a ON a.id = i.account_id \
             JOIN dav_items d ON d.id = i.item_id \
             WHERE i.item_id = ? AND a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 \
                 AND c.gone_at IS NULL AND {clause}"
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
                    list: r.get(13)?,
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
                 JOIN dav_collections c ON c.id = i.collection_id \
                 WHERE i.collection_id = ?1 AND i.href_key = ?2 AND a.owner = ?3 \
                     AND c.gone_at IS NULL",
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
        let tx = super::sql::write_tx(&self.conn)?;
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
        let tx = super::sql::write_tx(&self.conn)?;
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
        let copy: i64 = tx.query_row(
            "INSERT INTO contact_deleted (account_id, host, collection_id, book_name, href, name, \
                 email, raw, size, deleted_at, is_list) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) RETURNING id",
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
                c.list
            ],
            |r| r.get(0),
        )?;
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
        // A merge's copies: a merged-away contact once deleted; the kept
        // one always (as Undo Merge, and Try Again while a step of the
        // merge is not done, review L1); its lists' copies never.
        let sql = format!(
            "SELECT d.id, d.name, d.email, d.collection_id, d.book_name, d.account_id, \
                 d.deleted_at, d.is_list, d.merge_of, d.merge_role, \
                 CASE WHEN EXISTS (SELECT 1 FROM contact_deleted x \
                         WHERE x.merge_of = d.merge_of AND x.merge_done = 0) \
                     THEN 1 ELSE 0 END \
             FROM contact_deleted d \
             JOIN accounts a ON a.id = d.account_id \
             WHERE a.owner = ? AND {clause} \
                 AND (d.merge_role IN (0, 2) OR (d.merge_role = 1 AND d.merge_done = 1)) \
             ORDER BY d.deleted_at DESC, d.id DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values.iter()), |r| {
            let merge_of: Option<i64> = r.get(8)?;
            let role: i64 = r.get(9)?;
            let unfinished = r.get::<i64>(10)? != 0;
            Ok(crate::contacts::DeletedContact {
                id: r.get(0)?,
                name: r.get(1)?,
                email: r.get(2)?,
                book: DavCollectionId(r.get(3)?),
                book_name: r.get(4)?,
                account: AccountId(r.get(5)?),
                deleted_at: r.get(6)?,
                list: r.get(7)?,
                merge: merge_of
                    .filter(|_| role != 0)
                    .map(|merge| crate::contacts::MergeMark {
                        merge,
                        kept: role == 2,
                        unfinished,
                    }),
            })
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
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
             WHERE d.id = ? AND a.owner = ? AND d.deleted_at >= ? AND {clause} \
                 AND (d.merge_role = 0 OR (d.merge_role = 1 AND d.merge_done = 1))"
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

    /// Keeps list `c`'s card as stored now (before a change that made
    /// version `etag` on the server) for Undo, at `at`. Rows older than
    /// [`LIST_UNDO_SECS`] go first, and the account keeps at most
    /// [`MAX_LIST_UNDO_PER_ACCOUNT`]. `None` when the list's book is no
    /// longer current here.
    pub(crate) fn keep_list_undo(
        &mut self,
        owner: &OwnerId,
        c: &WritableContact,
        etag: &str,
        at: i64,
    ) -> Result<Option<i64>> {
        let tx = super::sql::write_tx(&self.conn)?;
        if !super::dav::collection_is_current(&tx, owner, c.account, c.book, &c.host)? {
            return Ok(None);
        }
        tx.execute(
            "DELETE FROM contact_list_undo WHERE made_at < ?1",
            [at - LIST_UNDO_SECS],
        )?;
        let id: i64 = tx.query_row(
            "INSERT INTO contact_list_undo (account_id, host, collection_id, href, raw, etag, \
                 made_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) RETURNING id",
            params![c.account.0, c.host, c.book.0, c.href, c.raw, etag, at],
            |r| r.get(0),
        )?;
        tx.execute(
            "DELETE FROM contact_list_undo WHERE account_id = ?1 AND id NOT IN ( \
                 SELECT id FROM contact_list_undo WHERE account_id = ?1 \
                 ORDER BY id DESC LIMIT ?2)",
            params![c.account.0, MAX_LIST_UNDO_PER_ACCOUNT],
        )?;
        tx.commit()?;
        Ok(Some(id))
    }

    /// Undo `id` of `owner` in the `visible` accounts, if it is still kept
    /// at `now`.
    pub(crate) fn list_undo(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: i64,
        now: i64,
    ) -> Result<Option<ListUndo>> {
        let mut values: Vec<Value> = vec![
            Value::Integer(id),
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(now - LIST_UNDO_SECS),
        ];
        let clause = visible_clause("u", visible, &mut values);
        let sql = format!(
            "SELECT u.id, u.account_id, u.host, u.collection_id, u.href, u.raw, u.etag \
             FROM contact_list_undo u JOIN accounts a ON a.id = u.account_id \
             WHERE u.id = ? AND a.owner = ? AND u.made_at >= ? AND {clause}"
        );
        Ok(self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), |r| {
                Ok(ListUndo {
                    id: r.get(0)?,
                    account: AccountId(r.get(1)?),
                    host: r.get(2)?,
                    book: DavCollectionId(r.get(3)?),
                    href: r.get(4)?,
                    raw: r.get(5)?,
                    etag: r.get(6)?,
                })
            })
            .optional()?)
    }

    /// Drops Undo `id` of account `account` (used, or no longer possible),
    /// and every row past its time at `now`.
    pub(crate) fn remove_list_undo(&mut self, account: AccountId, id: i64, now: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM contact_list_undo WHERE (id = ?1 AND account_id = ?2) OR made_at < ?3",
            params![id, account.0, now - LIST_UNDO_SECS],
        )?;
        Ok(())
    }

    /// Drops every Undo of the list at `href` of account `account` (the
    /// list was deleted), and every row past its time at `now`.
    pub(crate) fn forget_list_undo(
        &mut self,
        account: AccountId,
        href: &str,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "DELETE FROM contact_list_undo WHERE (account_id = ?1 AND href = ?2) OR made_at < ?3",
            params![account.0, href, now - LIST_UNDO_SECS],
        )?;
        Ok(())
    }

    /// The lists of the address book of contact `id` (of `owner`, in the
    /// `visible` accounts), in name order (at most [`MAX_BOOK_LISTS`]), each
    /// with the contact's member key when the contact is in it: by its `UID`
    /// (vCard lists), its file name (SOGo lists), or an address of its that
    /// no other person of the book has (a plain address member). `None`
    /// when the contact is not the owner's; empty for a list.
    pub(crate) fn contact_lists(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: DavItemId,
    ) -> Result<Option<Vec<ListMembership>>> {
        type Me = (i64, Option<String>, Option<String>, bool);
        let mut values: Vec<Value> =
            vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        let sql = format!(
            "SELECT i.collection_id, i.uid_key, i.file_key, i.is_group FROM contact_index i \
             JOIN dav_collections c ON c.id = i.collection_id \
             JOIN accounts a ON a.id = i.account_id \
             WHERE i.item_id = ? AND a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 \
                 AND c.gone_at IS NULL AND {clause}"
        );
        let me: Option<Me> = self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        let Some((book, uid, file, is_list)) = me else {
            return Ok(None);
        };
        if is_list {
            return Ok(Some(Vec::new()));
        }
        let book = DavCollectionId(book);
        let mut lists: Vec<ListMembership> = {
            let sql = format!(
                "SELECT {SUMMARY} FROM contact_index i \
                 JOIN dav_collections c ON c.id = i.collection_id \
                 WHERE i.collection_id = ?1 AND i.is_group = 1 \
                 ORDER BY i.sort_first, i.item_id LIMIT ?2"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![book.0, MAX_BOOK_LISTS], |r| {
                Ok(ListMembership {
                    list: summary_row(r, ContactSort::FirstName)?,
                    key: None,
                })
            })?;
            rows.collect::<SqlResult<_>>()?
        };
        if lists.is_empty() {
            return Ok(Some(lists));
        }
        // The member rows that may name it: by UID, by file name, or a
        // plain address (matched below).
        let rows: Vec<(i64, MemberRow)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT m.item_id, m.uid_key, m.address, m.file_key, m.name \
                 FROM contact_members m JOIN contact_index l ON l.item_id = m.item_id \
                 WHERE l.collection_id = ?1 AND l.is_group = 1 \
                     AND (m.uid_key = ?2 OR (m.uid_key IS NULL AND m.file_key = ?3) \
                          OR (m.uid_key IS NULL AND m.file_key IS NULL AND m.address IS NOT NULL)) \
                 ORDER BY m.item_id, m.position LIMIT ?4",
            )?;
            stmt.query_map(params![book.0, uid, file, MAX_MEMBERSHIP_ROWS], |r| {
                Ok((
                    r.get(0)?,
                    MemberRow {
                        uid: r.get(1)?,
                        address: r.get(2)?,
                        file: r.get(3)?,
                        saved_name: r.get(4)?,
                    },
                ))
            })?
            .collect::<SqlResult<_>>()?
        };
        // Its addresses that no other person of the book has.
        let mine: HashSet<String> = {
            let addresses: Vec<String> = self
                .conn
                .prepare_cached("SELECT address_key FROM contact_emails WHERE item_id = ?1")?
                .query_map([id.0], |r| r.get(0))?
                .collect::<SqlResult<_>>()?;
            let people = self.people_with_addresses(book, &addresses)?;
            addresses
                .into_iter()
                .filter(|a| people.get(a).is_some_and(|(who, _)| *who == id))
                .collect()
        };
        for (list, m) in rows {
            // A plain address member, a vCard `mailto:` or a SOGo line with
            // an address and no file (with or without a saved name), is the
            // contact's when the address is its alone in the book.
            let named = match (&m.uid, &m.file) {
                (Some(u), _) => uid.as_deref() == Some(u.as_str()),
                (None, Some(f)) => file.as_deref() == Some(f.as_str()),
                (None, None) => m
                    .address
                    .as_deref()
                    .is_some_and(|a| mine.contains(&address_key(a))),
            };
            if !named {
                continue;
            }
            if let Some(entry) = lists.iter_mut().find(|l| l.list.id.0 == list) {
                if entry.key.is_none() {
                    entry.key = row_key(&m);
                }
            }
        }
        Ok(Some(lists))
    }

    /// The export of `ids` (contacts and lists of `owner` in the `visible`
    /// accounts), in the order given, with the first one's name; at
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

    /// The export of every contact (lists included) of book `book`, in name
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
             JOIN dav_collections c ON c.id = i.collection_id \
             WHERE i.collection_id = ?1 AND a.owner = ?2 AND c.gone_at IS NULL \
             ORDER BY i.sort_first, i.item_id",
        )?;
        let mut out = ExportText::default();
        let mut whole = true;
        stmt.query_until(params![book.0, owner.as_str()], |r| {
            let raw: Vec<u8> = r.get(0)?;
            whole = out.push(&raw, max_bytes);
            Ok(if whole {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            })
        })?;
        Ok(whole.then_some(out))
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
        let matching = words_filter(
            &self.conn,
            &["i.name_text", "e.search"],
            &words,
            &mut values,
        );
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
                     AND c.gone_at IS NULL AND {book_visible}{matching} \
             ) \
             SELECT item_id, name, address, label_kind, label_custom, email_count, \
                 display_name, href, last \
             FROM m WHERE dup = 1 \
             ORDER BY last DESC NULLS LAST, sort_first, item_id, position LIMIT {limit}"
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
            .collect::<SqlResult<Vec<_>>>()?;
        let recent = self.recent_not_contacts(owner, visible, &words, limit)?;
        let lists = self.complete_lists(owner, visible, &words, limit)?;
        Ok(Completion {
            contacts,
            lists,
            recent,
        })
    }

    /// Lists in `visible` whose name words start with each of `words`, by
    /// name; at most `limit`.
    fn complete_lists(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        words: &[String],
        limit: usize,
    ) -> Result<Vec<CompletionList>> {
        let mut values: Vec<Value> = vec![Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        let matching = words_filter(&self.conn, &["i.name_text"], words, &mut values);
        let sql = format!(
            "SELECT i.item_id, i.name, i.member_count, c.display_name, c.href \
             FROM contact_index i \
             JOIN dav_collections c ON c.id = i.collection_id \
             JOIN accounts a ON a.id = i.account_id \
             WHERE a.owner = ? AND c.kind = 'contacts' AND c.shown = 1 AND i.is_group = 1 \
                 AND c.gone_at IS NULL AND {clause}{matching} \
             ORDER BY i.sort_first, i.item_id LIMIT {limit}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values.iter()), |r| {
            let title: Option<String> = r.get(3)?;
            let href: String = r.get(4)?;
            Ok(CompletionList {
                contact: DavItemId(r.get(0)?),
                name: r.get(1)?,
                members: r.get(2)?,
                book_name: book_name(title.as_deref(), &href),
            })
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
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
                     AND c.shown = 1 AND c.gone_at IS NULL AND i.is_group = 0 \
                     AND {book_visible}) \
             ORDER BY r.last_sent_at DESC, r.{row} DESC",
            row = super::sql::row_order(&self.conn),
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        stmt.query_until(params_from_iter(values.iter()), |r| {
            if out.len() >= limit {
                return Ok(ControlFlow::Break(()));
            }
            let key: String = r.get(0)?;
            if !seen.insert(key) {
                return Ok(ControlFlow::Continue(()));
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
            Ok(ControlFlow::Continue(()))
        })?;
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
                 AND c.gone_at IS NULL AND i.is_group = 0 AND {clause} \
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
                 AND c.gone_at IS NULL AND i.is_group = 0 AND {clause} \
             ORDER BY c.read_only, i.item_id LIMIT 1"
        );
        let found = self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), |r| {
                Ok((DavItemId(r.get(0)?), r.get::<String>(1)?))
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
            .query_map(params![contact.0, keep], |r| r.get::<String>(0))?
            .collect::<SqlResult<Vec<_>>>()?;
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
        let tx = super::sql::write_tx(&self.conn)?;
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
                let key = address_key(address);
                // Longer than an index entry holds (no real address comes
                // near): not remembered.
                if key.len() > super::MAX_INDEXED_TEXT_BYTES {
                    continue;
                }
                upsert.execute(params![id.0, host, key, address, name, at])?;
            }
        }
        let keep = i64::try_from(MAX_RECENT).unwrap_or(i64::MAX);
        let row = super::sql::row_order(&tx);
        tx.execute(
            &format!(
                "DELETE FROM recent_recipients WHERE {row} IN ( \
                     SELECT {row} FROM recent_recipients WHERE account_id = ?1 \
                     ORDER BY last_sent_at DESC, {row} DESC {} OFFSET ?2)",
                super::sql::no_limit(&tx)
            ),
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
            "UPDATE dav_items SET raw = ?2 WHERE account_id = ?1",
            params![id.0, &[0u8][..]],
        )?;
        Ok(())
    }
}
