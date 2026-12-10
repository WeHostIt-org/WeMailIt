//! What differs between the store's two back ends, in one place: the SQL
//! fragments that SQLite and PostgreSQL spell differently, the write
//! transaction, and keeping PostgreSQL's search index current.
//!
//! Everything else the store runs is one SQL text for both. The portable
//! forms it uses instead of SQLite-only ones: `SUM(CASE WHEN … THEN 1 ELSE
//! 0 END)` instead of a sum of truth values, `MAX(CASE WHEN EXISTS … THEN 1
//! ELSE 0 END)` instead of `MAX` over a truth value, `NULLS LAST` written out
//! (SQLite sorts NULL first ascending, PostgreSQL last), `IS NOT DISTINCT
//! FROM` instead of `IS` with a value, a window (`ROW_NUMBER`) instead of
//! bare columns beside an aggregate, `(1 = 0)` instead of a bare `0` as a
//! condition, and `CAST(? AS BIGINT) IS NULL` where a parameter's type would
//! otherwise be unknown to PostgreSQL.

use wemailit_sql::{params, Conn, Dialect, Tx};

use crate::error::{Error, Result};
use crate::model::EmailAddress;
use crate::search::MAX_INDEXED_COLUMN_BYTES;

/// The SQLite or PostgreSQL text of a fragment for `conn`.
pub(super) fn pick(conn: &Conn, sqlite: &'static str, postgres: &'static str) -> &'static str {
    conn.dialect().pick(sqlite, postgres)
}

/// The column that orders a table's rows by when they were written
/// (SQLite's `rowid`; the `seq` identity column on PostgreSQL, see
/// `pg_schema.rs`). Only for the tables that have one there.
pub(super) fn row_order(conn: &Conn) -> &'static str {
    pick(conn, "rowid", "seq")
}

/// `LIMIT` with no limit, before an `OFFSET` (SQLite needs a `LIMIT`).
pub(super) fn no_limit(conn: &Conn) -> &'static str {
    pick(conn, "LIMIT -1", "LIMIT ALL")
}

/// `expr` sorted without regard to ASCII case (SQLite's `NOCASE`, which
/// folds ASCII letters only; on PostgreSQL `lower` of a `COLLATE "C"` text
/// folds ASCII letters only too).
pub(super) fn nocase(conn: &Conn, expr: &str) -> String {
    match conn.dialect() {
        Dialect::Sqlite => format!("{expr} COLLATE NOCASE"),
        Dialect::Postgres => format!("lower({expr})"),
    }
}

/// Text `needle` (a parameter) occurs in text `haystack`.
pub(super) fn text_contains(conn: &Conn, haystack: &str, needle: &str) -> String {
    match conn.dialect() {
        Dialect::Sqlite => format!("instr({haystack}, {needle}) > 0"),
        Dialect::Postgres => format!("strpos({haystack}, {needle}) > 0"),
    }
}

/// Bytes `needle` (a parameter) occur in bytes `haystack`.
pub(super) fn bytes_contain(conn: &Conn, haystack: &str, needle: &str) -> String {
    match conn.dialect() {
        Dialect::Sqlite => format!("instr({haystack}, {needle}) > 0"),
        Dialect::Postgres => format!("position({needle} IN {haystack}) > 0"),
    }
}

/// The JSON object in text column `column` has the key `key` (any value,
/// JSON `null` included). `key` is a constant of the store.
pub(super) fn json_has_key(conn: &Conn, column: &str, key: &'static str) -> String {
    match conn.dialect() {
        Dialect::Sqlite => format!("json_type({column}, '$.{key}') IS NOT NULL"),
        Dialect::Postgres => format!("(({column})::jsonb -> '{key}') IS NOT NULL"),
    }
}

/// SQL: 1 when the message aliased `m` has the `$Forwarded` keyword, else 0
/// (keywords compare without case; `keywords_json` is a JSON array of
/// strings).
pub(super) fn forwarded(conn: &Conn) -> &'static str {
    pick(
        conn,
        "(CASE WHEN EXISTS (SELECT 1 FROM json_each(m.keywords_json) \
             WHERE lower(json_each.value) = '$forwarded') THEN 1 ELSE 0 END)",
        "(CASE WHEN EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.keywords_json::jsonb) \
             AS k(value) WHERE lower(k.value) = '$forwarded') THEN 1 ELSE 0 END)",
    )
}

/// PostgreSQL: the most bytes of a text kept in a B-tree indexed column that
/// comes from a message (the normalised subject, `Message-ID`, the ids of
/// `In-Reply-To` and `References`). PostgreSQL refuses an index entry over
/// 2,704 bytes (54000, "index row size exceeds btree maximum"), so one
/// message with a subject or id of kilobytes would fail its whole batch on
/// every sync; SQLite has no such limit and keeps everything.
pub(super) const PG_MAX_KEY_BYTES: usize = 2_000;

/// `key` as `conn` keeps it in an indexed column: all of it on SQLite, at
/// most [`PG_MAX_KEY_BYTES`] (cut at a character boundary) on PostgreSQL.
/// Two keys that agree on their first 2,000 bytes are the same key there:
/// no real `Message-ID` (at most a 998-byte line) or subject comes near.
pub(super) fn index_key<'a>(conn: &Conn, key: &'a str) -> &'a str {
    match conn.dialect() {
        Dialect::Sqlite => key,
        Dialect::Postgres => crate::search::cut_at(key, PG_MAX_KEY_BYTES),
    }
}

/// PostgreSQL: inserts list members from one JSON array `?1` of
/// `{"i": list id, "p": position, "u": uid_key, "a": address, "f": file_key,
/// "n": name}` (one statement and one parameter for many lists; SQLite
/// inserts the same rows with multi-row `VALUES` in
/// `contacts::insert_members`).
pub(super) const PG_INSERT_MEMBERS: &str =
    "INSERT INTO contact_members (item_id, position, uid_key, address, file_key, name) \
     SELECT x.i, x.p, x.u, x.a, x.f, x.n \
     FROM json_to_recordset(CAST(CAST(?1 AS TEXT) AS JSON)) \
         AS x(i BIGINT, p BIGINT, u TEXT, a TEXT, f TEXT, n TEXT)";

/// Starts a write transaction.
///
/// SQLite: `BEGIN` (deferred; SQLite's own write lock is taken at the first
/// write, and one engine has one writer connection).
///
/// PostgreSQL: `BEGIN`, READ COMMITTED whatever the role's or database's
/// `default_transaction_isolation` says (under REPEATABLE READ the snapshot
/// would be taken before the lock is granted, and a writer that waited would
/// decide on what was there before the other one committed), then this
/// schema's write lock (a transaction advisory lock, released at commit or
/// rollback), so every write transaction on the schema runs alone, as on
/// SQLite. The key comes from the schema's name inside PostgreSQL, so stores
/// in other schemas never wait for each other; `pg_advisory_xact_lock(NULL)`
/// takes no lock and raises no error, which is what a `search_path` naming
/// no existing schema would give, so that fails here instead.
///
/// # Errors
///
/// Database errors (the lock timeout passing among them), or no current
/// schema.
pub(super) fn write_tx(conn: &Conn) -> Result<Tx<'_>> {
    let tx = conn.write()?;
    if conn.dialect() == Dialect::Postgres {
        tx.execute("SET TRANSACTION ISOLATION LEVEL READ COMMITTED", [])?;
        let locked: bool = tx.query_row(
            "SELECT current_schema() IS NOT NULL
                    AND pg_advisory_xact_lock(
                            hashtextextended('wemailit.mail.write/' || current_schema(), 0)
                        ) IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        if !locked {
            return Err(Error::Store(
                "the mail store's database schema does not exist on this connection, so its \
                 write lock cannot be taken"
                    .into(),
            ));
        }
    }
    Ok(tx)
}

/// The people text of a message for its search document: each sender's
/// and recipient's name and address (as SQLite's `message_search_source`
/// view joins them), at most [`MAX_INDEXED_COLUMN_BYTES`] (more is never
/// indexed): the lists are read one address at a time, the addresses past
/// the cap are skipped without being kept, and JSON that stops early (cut
/// by the query, see [`SEARCH_SOURCE_SQL`]) or does not parse gives the
/// people read before that point.
fn people_text(lists: [&str; 3]) -> String {
    use serde::de::{Deserializer as _, IgnoredAny, SeqAccess, Visitor};
    struct People<'a>(&'a mut String);
    impl<'de> Visitor<'de> for People<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a list of addresses")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
            while self.0.len() < MAX_INDEXED_COLUMN_BYTES {
                let Some(p) = seq.next_element::<EmailAddress>()? else {
                    return Ok(());
                };
                if !self.0.is_empty() {
                    self.0.push(' ');
                }
                self.0.push_str(p.name.as_deref().unwrap_or(""));
                self.0.push(' ');
                self.0.push_str(&p.address);
            }
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(())
        }
    }
    let mut out = String::new();
    for json in lists {
        if out.len() >= MAX_INDEXED_COLUMN_BYTES {
            break;
        }
        let mut de = serde_json::Deserializer::from_str(json);
        let _ = de.deserialize_seq(People(&mut out));
    }
    out
}

/// How many messages [`refresh_search`] reads and writes per statement.
/// Few, as each row may carry long headers (cut to a bound in the query).
const SEARCH_ROWS: usize = 25;

/// What one message's search document is made from, its texts cut in the
/// query (characters; cut again to bytes in Rust): the subject to
/// [`MAX_INDEXED_COLUMN_BYTES`] characters, each address list's JSON to four
/// times that, so a message with headers of megabytes is never read whole
/// into memory here.
const SEARCH_SOURCE_SQL: &str = "SELECT m.id, m.account_id, left(m.subject, 131072), \
         left(m.from_json, 524288), left(m.to_json, 524288), left(m.cc_json, 524288), \
         m.snippet, b.search_text, left(m.attachment_names, 131072) \
     FROM messages m LEFT JOIN message_bodies b ON b.message_id = m.id \
     WHERE m.id = ANY(?1)";

const _: () = assert!(MAX_INDEXED_COLUMN_BYTES == 131_072);

/// Writes PostgreSQL's search document of each message of `ids` again from
/// what is stored now (subject; people; preview and cached body text), in
/// the caller's transaction: what SQLite's six `message_search` triggers do.
/// Call it after every write that changes a message's subject, people or
/// preview, adds one, or adds, changes or removes its cached body or that
/// body's text. A message that no longer exists is skipped (its document
/// went with it by the foreign key). Nothing on SQLite.
///
/// A few statements per [`SEARCH_ROWS`] messages, not two per message.
/// Writing the index never fails the write it follows: a document is
/// always within PostgreSQL's limits ([`crate::search::tsvector_text`]),
/// and should PostgreSQL refuse one all the same, the documents are written
/// inside a savepoint, and a document it refuses is replaced by the
/// message's account lexeme alone ([`crate::search::account_only_tsvector`]:
/// the message is stored and listed, its words not found), with a warning.
///
/// # Errors
///
/// Database errors other than a refused document (the connection lost,
/// the transaction cancelled).
pub(super) fn refresh_search(tx: &Tx<'_>, ids: &[i64]) -> Result<()> {
    if tx.dialect() != Dialect::Postgres || ids.is_empty() {
        return Ok(());
    }
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let mut refused = 0usize;
    for chunk in ids.chunks(SEARCH_ROWS) {
        let docs = search_documents(tx, chunk)?;
        if docs.is_empty() {
            continue;
        }
        if tx.savepoint(|sp| write_documents(sp, &docs)).is_ok() {
            continue;
        }
        // One by one: only a document PostgreSQL refuses is replaced; any
        // other failure (connection, cancel) fails the write as before.
        for (id, account, doc) in &docs {
            let one = [(*id, *account, doc.clone())];
            match tx.savepoint(|sp| write_documents(sp, &one)) {
                Ok(()) => {}
                Err(e) if document_refused(&e) => {
                    refused += 1;
                    let bare = [(
                        *id,
                        *account,
                        crate::search::account_only_tsvector(*account),
                    )];
                    write_documents(tx, &bare)?;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    if refused > 0 {
        tracing::warn!(
            messages = refused,
            "PostgreSQL refused the search document of new or changed mail; it is stored \
             without its words in the search index"
        );
    }
    Ok(())
}

/// Whether PostgreSQL refused a `tsvector` text for what it holds: a data
/// exception (class 22), a program limit (class 54: "string is too long for
/// tsvector", "word is too long") or a `tsvector` syntax error (42601).
fn document_refused(e: &wemailit_sql::Error) -> bool {
    e.sqlstate()
        .is_some_and(|s| s.starts_with("22") || s.starts_with("54") || s == "42601")
}

/// Writes `docs` (message id, account, `tsvector` text) into
/// `message_search` in one statement.
fn write_documents(conn: &Conn, docs: &[(i64, i64, String)]) -> wemailit_sql::Result<()> {
    let mut sql = String::from("INSERT INTO message_search (message_id, doc) VALUES ");
    let mut values: Vec<wemailit_sql::Value> = Vec::with_capacity(docs.len() * 2);
    for (n, (id, _, doc)) in docs.iter().enumerate() {
        sql.push_str(if n == 0 {
            "(?, CAST(CAST(? AS TEXT) AS TSVECTOR))"
        } else {
            ", (?, CAST(CAST(? AS TEXT) AS TSVECTOR))"
        });
        values.push(wemailit_sql::Value::Integer(*id));
        #[cfg(test)]
        let doc = &refused_document(doc);
        values.push(wemailit_sql::Value::Text(doc.clone()));
    }
    sql.push_str(" ON CONFLICT (message_id) DO UPDATE SET doc = excluded.doc");
    let mut stmt = if docs.len() == SEARCH_ROWS || docs.len() == 1 {
        conn.prepare_cached(&sql)?
    } else {
        conn.prepare(&sql)?
    };
    stmt.execute(wemailit_sql::params_from_iter(values.iter()))?;
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Tests: documents holding this lexeme are made unreadable for
    /// PostgreSQL (as a document it refuses), so the fallback runs.
    pub(super) static REFUSE_DOCUMENTS_WITH: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Tests: `doc`, or a `tsvector` text PostgreSQL refuses when it holds the
/// lexeme set in [`REFUSE_DOCUMENTS_WITH`].
#[cfg(test)]
fn refused_document(doc: &str) -> String {
    REFUSE_DOCUMENTS_WITH.with(|r| match r.borrow().as_deref() {
        Some(lexeme) if doc.contains(&format!("'{lexeme}'")) => format!("{doc} 'unclosed"),
        _ => doc.to_owned(),
    })
}

/// The search documents (message id, account, `tsvector` text) of the
/// messages of `ids` that exist, from what is stored now, in one query.
fn search_documents(conn: &Conn, ids: &[i64]) -> Result<Vec<(i64, i64, String)>> {
    Ok(conn
        .prepare_cached(SEARCH_SOURCE_SQL)?
        .query_map(params![ids.to_vec()], |r| {
            let subject: Option<String> = r.get(2)?;
            let (from, to, cc): (String, String, String) = (r.get(3)?, r.get(4)?, r.get(5)?);
            let snippet: Option<String> = r.get(6)?;
            let text: Option<String> = r.get(7)?;
            let account: i64 = r.get(1)?;
            let people = people_text([&from, &to, &cc]);
            let names: Option<String> = r.get(8)?;
            let mut body = snippet.unwrap_or_default();
            // As SQLite's `message_search_source`: the preview, the cached
            // body's text, then the attachment file names (migration 34).
            for more in [text, names].into_iter().flatten() {
                body.push(' ');
                body.push_str(&more);
            }
            Ok((
                r.get::<i64>(0)?,
                account,
                crate::search::tsvector_text(
                    &[subject.as_deref().unwrap_or(""), &people, &body],
                    account,
                ),
            ))
        })?
        .collect::<wemailit_sql::Result<Vec<_>>>()?)
}

/// The search document (`tsvector` text) of message `id` from what is
/// stored now, or `None` when there is no such message (PostgreSQL).
#[cfg(test)]
pub(super) fn search_document(conn: &Conn, id: i64) -> Result<Option<String>> {
    Ok(search_documents(conn, &[id])?.pop().map(|(_, _, doc)| doc))
}
