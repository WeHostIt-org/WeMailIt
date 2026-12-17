//! Moves of events between calendars in progress (migration 25 / PostgreSQL
//! 4, `engine::calendar_transfer`): a row is written before anything is
//! sent, so a move that ends half done, whose outcome is not known, or that
//! the program stopped between its steps is found again and shown to the
//! person with its choices. Every query takes the owner and the accounts
//! the scope sees ([`Visible`]), as everywhere in the calendar store.

use wemailit_sql::{params, params_from_iter, OptionalExt, Row, Value};

use super::contacts::visible_clause;
use super::{SqlResult, Store, Visible};
use crate::error::{Error, Result};
use crate::model::{AccountId, DavCollectionId};
use crate::owner::OwnerId;

/// A move or split of an event that has one open (running or half done).
pub(crate) const TRANSFER_OPEN: &str = "A move or split of this event is not finished yet. Finish \
                                        it or keep it as it is under Half Done first. Nothing was \
                                        changed";

/// The unique partial index that allows one open (running or half done)
/// row per item an account moves or splits from (SQLite migration 27,
/// PostgreSQL 6).
const ONE_OPEN_INDEX: &str = "calendar_transfers_one_open";

/// SQLite's message for a row that breaks [`ONE_OPEN_INDEX`] (it names the
/// index's columns, not the index).
const ONE_OPEN_SQLITE_MESSAGE: &str = "UNIQUE constraint failed: calendar_transfers.account_id, \
                                       calendar_transfers.from_calendar, \
                                       calendar_transfers.from_href";

/// Whether `e` is a row breaking [`ONE_OPEN_INDEX`], and nothing else: on
/// PostgreSQL a unique violation (23505) of that index by name, on SQLite a
/// unique-constraint failure on exactly its columns. Every other error,
/// constraint failures included, is not.
pub(crate) fn is_one_open_violation(e: &wemailit_sql::Error) -> bool {
    use wemailit_sql::rusqlite::{ffi, Error as E};
    if e.sqlstate() == Some("23505") && e.constraint() == Some(ONE_OPEN_INDEX) {
        return true;
    }
    match e {
        wemailit_sql::Error::Sqlite(s) => matches!(
            s.as_rusqlite(),
            E::SqliteFailure(f, Some(msg))
                if f.extended_code == ffi::SQLITE_CONSTRAINT_UNIQUE
                    && msg == ONE_OPEN_SQLITE_MESSAGE
        ),
        _ => false,
    }
}

/// The open rows that share their item with another open row (at most 10),
/// which [`ONE_OPEN_INDEX`] cannot be made over: the same query on both back
/// ends.
pub(crate) const OPEN_TRANSFER_DUPLICATES: &str = "SELECT t.id FROM calendar_transfers t \
     WHERE t.state IN ('running', 'half') AND EXISTS (SELECT 1 FROM calendar_transfers o \
         WHERE o.id <> t.id AND o.state IN ('running', 'half') \
           AND o.account_id = t.account_id AND o.from_calendar = t.from_calendar \
           AND o.from_href = t.from_href) \
     ORDER BY t.id LIMIT 10";

/// Why migration 27 (PostgreSQL 6) cannot run while the rows `ids` (from
/// [`OPEN_TRANSFER_DUPLICATES`]) are open for one item, and what to do.
pub(crate) fn open_transfer_duplicates_message(ids: &[i64]) -> String {
    let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
    format!(
        "this mail store has two or more unfinished moves or splits of the same calendar \
         event (calendar_transfers rows {}), and this version of WeMailIt allows only one per \
         event. Nothing was changed. Start the previous version, settle them under Half Done \
         (Finish, or Leave It As It Is, for all but one of each event), then start this \
         version again",
        ids.join(", ")
    )
}

/// Before migration 27 (PostgreSQL 6) makes [`ONE_OPEN_INDEX`]: refuses,
/// with [`open_transfer_duplicates_message`], a store that already holds two
/// open rows for one item (only a development build between the table and
/// the store's one-open check could have written them). Changes nothing.
pub(super) fn check_no_open_duplicates(conn: &wemailit_sql::Conn) -> Result<()> {
    let ids: Vec<i64> = conn.query_map(OPEN_TRANSFER_DUPLICATES, [], |r| r.get(0))?;
    if ids.is_empty() {
        Ok(())
    } else {
        Err(Error::Store(open_transfer_duplicates_message(&ids)))
    }
}

/// How long a row is kept (as Recently Deleted copies).
const TRANSFER_KEEP_SECS: i64 = 30 * 86_400;
/// Most rows kept per account (the oldest finished ones go first).
pub(crate) const MAX_TRANSFERS_PER_ACCOUNT: i64 = 50;

/// A move about to start.
#[derive(Debug, Clone)]
pub(crate) struct NewTransfer<'a> {
    pub account: AccountId,
    pub host: &'a str,
    pub from_calendar: DavCollectionId,
    pub from_href: &'a str,
    pub from_etag: &'a str,
    pub event_key: &'a str,
    pub summary: &'a str,
    pub to_account: AccountId,
    pub to_host: &'a str,
    pub to_calendar: DavCollectionId,
    pub to_href: &'a str,
    /// The item written to the new calendar (the copy check compares the
    /// copy read back with it).
    pub sent: &'a [u8],
    pub way: &'a str,
    pub boot: &'a str,
}

/// A recorded move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferRow {
    pub id: i64,
    pub account: AccountId,
    pub host: String,
    pub from_calendar: DavCollectionId,
    pub from_href: String,
    pub from_etag: String,
    pub event_key: String,
    pub summary: String,
    pub to_account: AccountId,
    pub to_host: String,
    pub to_calendar: DavCollectionId,
    pub to_href: String,
    pub sent: Vec<u8>,
    pub way: String,
    /// `running` or `half`.
    pub state: String,
    pub reason: String,
    pub deleted_copy: Option<i64>,
    pub boot: String,
    pub started_at: i64,
}

const COLUMNS: &str = "t.id, t.account_id, t.host, t.from_calendar, t.from_href, t.from_etag, \
     t.event_key, t.summary, t.to_account_id, t.to_host, t.to_calendar, t.to_href, t.sent, t.way, \
     t.state, t.reason, t.deleted_copy, t.boot, t.started_at";

fn row(r: &Row<'_>) -> SqlResult<TransferRow> {
    Ok(TransferRow {
        id: r.get(0)?,
        account: AccountId(r.get(1)?),
        host: r.get(2)?,
        from_calendar: DavCollectionId(r.get(3)?),
        from_href: r.get(4)?,
        from_etag: r.get(5)?,
        event_key: r.get(6)?,
        summary: r.get(7)?,
        to_account: AccountId(r.get(8)?),
        to_host: r.get(9)?,
        to_calendar: DavCollectionId(r.get(10)?),
        to_href: r.get(11)?,
        sent: r.get(12)?,
        way: r.get(13)?,
        state: r.get(14)?,
        reason: r.get(15)?,
        deleted_copy: r.get(16)?,
        boot: r.get(17)?,
        started_at: r.get(18)?,
    })
}

impl Store {
    /// Records a move of `owner`'s event before anything is sent (its
    /// account must be the owner's); its id. Rows older than 30 days go
    /// first, and the oldest beyond [`MAX_TRANSFERS_PER_ACCOUNT`].
    pub(crate) fn start_transfer(
        &mut self,
        owner: &OwnerId,
        t: &NewTransfer<'_>,
        at: i64,
    ) -> Result<Option<i64>> {
        let tx = super::sql::write_tx(&self.conn)?;
        let ours: Option<i64> = tx
            .query_row(
                "SELECT id FROM accounts WHERE id = ?1 AND owner = ?2",
                params![t.account.0, owner.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if ours.is_none() {
            return Ok(None);
        }
        tx.execute(
            "DELETE FROM calendar_transfers WHERE account_id = ?1 AND started_at < ?2",
            params![t.account.0, at - TRANSFER_KEEP_SECS],
        )?;
        // One open move or split per event (running, or half done): a
        // second one would work from a version the first may change, and
        // the first's Half Done would read the second's work as its own. The
        // item may be the start of an open move or split of this account,
        // or the target of one, which may come from another account (a move
        // between accounts records the target under `to_account_id`).
        let open: Option<i64> = tx
            .query_row(
                "SELECT id FROM calendar_transfers WHERE state IN ('running', 'half') \
                     AND ((account_id = ?1 AND from_calendar = ?2 AND from_href = ?3) \
                       OR (to_account_id = ?1 AND to_calendar = ?2 AND to_href = ?3)) \
                 LIMIT 1",
                params![t.account.0, t.from_calendar.0, t.from_href],
                |r| r.get(0),
            )
            .optional()?;
        if open.is_some() {
            return Err(Error::Refused(TRANSFER_OPEN.into()));
        }
        // Only rows done with (kept copies) make room: an open one is
        // still the person's to finish.
        tx.execute(
            "DELETE FROM calendar_transfers WHERE account_id = ?1 \
                 AND state NOT IN ('running', 'half') AND id NOT IN \
                 (SELECT id FROM calendar_transfers WHERE account_id = ?1 \
                  ORDER BY started_at DESC, id DESC LIMIT ?2)",
            params![t.account.0, MAX_TRANSFERS_PER_ACCOUNT - 1],
        )?;
        // The unique index `calendar_transfers_one_open` (migration 27,
        // PostgreSQL 6) holds the same rule in the database: should another
        // writer's open row for the item commit between the check above and
        // this insert, the insert fails on it and is refused the same way.
        let inserted = tx.query_row(
            "INSERT INTO calendar_transfers (account_id, host, from_calendar, from_href, \
                 from_etag, event_key, summary, to_account_id, to_host, to_calendar, to_href, \
                 sent, way, state, reason, boot, started_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'running', '', \
                 ?14, ?15) RETURNING id",
            params![
                t.account.0,
                t.host,
                t.from_calendar.0,
                t.from_href,
                t.from_etag,
                t.event_key,
                t.summary,
                t.to_account.0,
                t.to_host,
                t.to_calendar.0,
                t.to_href,
                t.sent,
                t.way,
                t.boot,
                at
            ],
            |r| r.get::<i64>(0),
        );
        let id = match inserted {
            Ok(id) => id,
            Err(e) if is_one_open_violation(&e) => {
                return Err(Error::Refused(TRANSFER_OPEN.into()));
            }
            Err(e) => return Err(e.into()),
        };
        tx.commit()?;
        Ok(Some(id))
    }

    /// Notes the copy kept under Recently Deleted for move `id` of
    /// account `account` (hidden there while the move runs).
    pub(crate) fn set_transfer_copy(
        &mut self,
        account: AccountId,
        id: i64,
        copy: Option<i64>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar_transfers SET deleted_copy = ?3 WHERE id = ?1 AND account_id = ?2",
            params![id, account.0, copy],
        )?;
        Ok(())
    }

    /// Move `id` ended half done (or its outcome is not known): `reason`.
    pub(crate) fn set_transfer_half(
        &mut self,
        account: AccountId,
        id: i64,
        reason: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar_transfers SET state = 'half', reason = ?3 \
             WHERE id = ?1 AND account_id = ?2",
            params![id, account.0, reason],
        )?;
        Ok(())
    }

    /// Move `id` is closed by the person while its copy under Recently
    /// Deleted stays: no longer shown, still known to Put Back.
    pub(crate) fn set_transfer_kept(&mut self, account: AccountId, id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar_transfers SET state = 'kept' WHERE id = ?1 AND account_id = ?2",
            params![id, account.0],
        )?;
        Ok(())
    }

    /// Move `id` is over: its row goes.
    pub(crate) fn end_transfer(&mut self, account: AccountId, id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM calendar_transfers WHERE id = ?1 AND account_id = ?2",
            params![id, account.0],
        )?;
        Ok(())
    }

    /// The moves of `owner` in the `visible` accounts (each on its current
    /// host) to show: half done, or running in another run of the program
    /// than `boot` (it stopped between the steps); oldest first, rows older
    /// than 30 days dropped.
    pub(crate) fn open_transfers(
        &mut self,
        owner: &OwnerId,
        visible: &[Visible],
        boot: &str,
        now: i64,
    ) -> Result<Vec<TransferRow>> {
        self.conn.execute(
            "DELETE FROM calendar_transfers WHERE started_at < ?1",
            [now - TRANSFER_KEEP_SECS],
        )?;
        let mut values: Vec<Value> = vec![
            Value::Text(owner.as_str().to_owned()),
            Value::Text(boot.to_owned()),
        ];
        let clause = visible_clause("t", visible, &mut values);
        let sql = format!(
            "SELECT {COLUMNS} FROM calendar_transfers t JOIN accounts a ON a.id = t.account_id \
             WHERE a.owner = ? AND (t.state = 'half' OR (t.state = 'running' AND t.boot <> ?)) \
                 AND {clause} \
             ORDER BY t.started_at, t.id LIMIT 100"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values.iter()), row)?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// Move `id` of `owner` in the `visible` accounts (any state).
    pub(crate) fn transfer_row(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: i64,
    ) -> Result<Option<TransferRow>> {
        let mut values: Vec<Value> =
            vec![Value::Integer(id), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("t", visible, &mut values);
        let sql = format!(
            "SELECT {COLUMNS} FROM calendar_transfers t JOIN accounts a ON a.id = t.account_id \
             WHERE t.id = ? AND a.owner = ? AND {clause}"
        );
        Ok(self
            .conn
            .query_row(&sql, params_from_iter(values.iter()), row)
            .optional()?)
    }

    /// The move (of account `account`) whose Recently Deleted copy is
    /// `copy`, if any.
    pub(crate) fn transfer_of_copy(
        &self,
        account: AccountId,
        copy: i64,
    ) -> Result<Option<TransferRow>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM calendar_transfers t \
             WHERE t.account_id = ?1 AND t.deleted_copy = ?2 ORDER BY t.id DESC LIMIT 1"
        );
        Ok(self
            .conn
            .query_row(&sql, params![account.0, copy], row)
            .optional()?)
    }
}
