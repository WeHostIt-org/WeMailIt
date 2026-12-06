//! Calendars, round two (migration 13, [`crate::calendar::edit`]): what
//! writing an event needs from the store, Recently Deleted of events, each
//! person's Settings → Calendar and the reminders they dismissed or snoozed.
//!
//! As everywhere in the calendar store, every query takes the owner and the
//! accounts the caller's scope sees, each with its current mail host
//! ([`Visible`]): another owner's event or calendar, one of an account the
//! scope does not see, and one left from an earlier host are "not found".

use std::collections::HashMap;
use std::ops::ControlFlow;

use wemailit_sql::{params, params_from_iter, Conn, OptionalExt, Row, Value};

use super::SqlResult;

use super::contacts::visible_clause;
use super::{DeletedCopy, KeptCopy, Store, Visible};
use crate::contacts::book_name;
use crate::contacts::{DELETED_KEEP_SECS, MAX_DELETED_BYTES_PER_ACCOUNT, MAX_DELETED_PER_ACCOUNT};
use crate::error::Result;
use crate::model::{AccountId, CalendarEventId, DavCollectionId, DavItemId};
use crate::owner::OwnerId;

/// The SQL condition of an event calendar ([`super::calendar`]'s).
use super::calendar::EVENT_CALENDAR;

/// The SQL condition of a Recently Deleted copy `d` that is not the safety
/// copy of a move still running (review H1: never listed, never put back
/// while the move runs; a move that worked drops its copy).
const NOT_MOVING: &str = "NOT EXISTS (SELECT 1 FROM calendar_transfers t \
     WHERE t.deleted_copy = d.id AND t.account_id = d.account_id AND t.state = 'running')";

/// How long a dismissed or snoozed reminder is remembered after its
/// occurrence started.
pub(crate) const REMINDER_STATE_KEEP_SECS: i64 = 30 * 86_400;
/// Most reminder states kept per person.
pub(crate) const MAX_REMINDER_STATES: i64 = 5_000;

/// A calendar events can be written to (or not: `read_only`).
#[derive(Debug, Clone)]
pub(crate) struct WritableCalendar {
    pub id: DavCollectionId,
    pub account: AccountId,
    /// The host it was found on.
    pub host: String,
    /// Its path.
    pub href: String,
    pub name: String,
    pub read_only: bool,
    /// Someone else's calendar shared with the account (its `DAV:owner` is
    /// another principal): never where the account's own copy of a meeting
    /// is looked for or answered.
    pub shared: bool,
}

/// A stored event with what changing it on the server needs.
#[derive(Debug, Clone)]
pub(crate) struct WritableEvent {
    pub id: CalendarEventId,
    pub item: DavItemId,
    pub calendar: WritableCalendar,
    /// The item's path and its key.
    pub href: String,
    pub href_key: String,
    pub etag: Option<String>,
    pub raw: Vec<u8>,
    /// The event's key in the item (`UID` and `RECURRENCE-ID`).
    pub event_key: String,
    /// The index row (`Indexed` JSON).
    pub data: String,
}

/// What Recently Deleted lists of an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeletedEventRow {
    pub id: i64,
    pub account: AccountId,
    pub calendar: DavCollectionId,
    pub calendar_name: String,
    pub summary: String,
    pub start: i64,
    pub all_day: bool,
    pub start_date: Option<String>,
    pub deleted_at: i64,
    /// Who Put Back would invite (Meetings D6), worked out when the copy
    /// was kept (migration 30).
    pub meeting: Option<DeletedMeeting>,
    /// The copy itself, only for a copy kept before migration 30 (its
    /// meeting facts are then read from it).
    pub raw: Option<Vec<u8>>,
}

/// What a deleted event's copy says of itself (kept with it).
#[derive(Debug, Clone)]
pub(crate) struct DeletedEventFacts {
    pub summary: String,
    pub start: i64,
    pub all_day: bool,
    pub start_date: Option<String>,
}

/// Where a kept copy came from when it is one day of a series: the series'
/// item href, the day's event key and its frame time (a day the rule makes).
pub(crate) type CopyOrigin<'a> = Option<(&'a str, &'a str, Option<i64>)>;

/// What a copy under Recently Deleted is as a meeting, worked out once when
/// it is kept (review: never by reading every copy when the list opens).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DeletedMeeting {
    /// How many people putting it back invites again: the account's own
    /// meeting, not cancelled; else 0.
    #[serde(rename = "p", default)]
    pub people: u32,
    /// Someone else's meeting the account was invited to.
    #[serde(rename = "i", default)]
    pub invited: bool,
    /// The account's answer (`invited`), upper case.
    #[serde(rename = "a", default)]
    pub answer: Option<String>,
    /// WeMailIt answered for it (`SCHEDULE-AGENT=CLIENT`).
    #[serde(rename = "c", default)]
    pub client: bool,
}

impl DeletedMeeting {
    /// The facts of item `raw` for the account with the addresses `own`
    /// ([`crate::calendar::edit::item_meeting`]); `None` when it cannot be
    /// read.
    pub(crate) fn of(raw: &[u8], own: &[String]) -> Option<Self> {
        let m = crate::calendar::edit::item_meeting(raw, own)?;
        Some(Self {
            people: if m.organizer && !m.cancelled {
                u32::try_from(m.attendees).unwrap_or(u32::MAX)
            } else {
                0
            },
            invited: m.invited,
            answer: m.answer.filter(|_| m.invited),
            client: m.invited && m.client_replies,
        })
    }
}

/// The addresses that are the account itself: its address, and its user
/// name when that is an address too (no alias data is known, Meetings D4).
pub(crate) fn account_addresses(config: &crate::config::AccountConfig) -> Vec<String> {
    let mut out = vec![config.email.trim().to_lowercase()];
    if let Some(user) = config.username.as_deref().map(|u| u.trim().to_lowercase()) {
        if user.contains('@') && !out.contains(&user) {
            out.push(user);
        }
    }
    out.retain(|a| !a.is_empty());
    out
}

/// A reminder dismissed or snoozed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReminderState {
    pub dismissed: bool,
    pub snoozed_until: Option<i64>,
}

pub(super) fn calendar_of(r: &Row<'_>, at: usize) -> SqlResult<WritableCalendar> {
    let name: Option<String> = r.get(at + 4)?;
    let href: String = r.get(at + 3)?;
    Ok(WritableCalendar {
        id: DavCollectionId(r.get(at)?),
        account: AccountId(r.get(at + 1)?),
        host: r.get(at + 2)?,
        name: book_name(name.as_deref(), &href),
        href,
        read_only: r.get(at + 5)?,
        shared: r.get(at + 6)?,
    })
}

/// Drops copies past the caps of `account` (as Recently Deleted of
/// contacts), never those from `protect` on.
fn purge_deleted_events(tx: &Conn, account: AccountId, now: i64, protect: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM calendar_deleted WHERE account_id = ?1 AND deleted_at < ?2 AND id < ?3",
        params![account.0, now - DELETED_KEEP_SECS, protect],
    )?;
    tx.execute(
        &format!(
            "DELETE FROM calendar_deleted WHERE id IN ( \
                 SELECT id FROM calendar_deleted WHERE account_id = ?1 \
                 ORDER BY id >= ?3 DESC, deleted_at DESC, id DESC {} OFFSET ?2)",
            super::sql::no_limit(tx)
        ),
        params![account.0, MAX_DELETED_PER_ACCOUNT, protect],
    )?;
    tx.execute(
        "DELETE FROM calendar_deleted WHERE id IN ( \
             SELECT id FROM ( \
                 SELECT id, SUM(size) OVER ( \
                     ORDER BY id >= ?3 DESC, deleted_at DESC, id DESC) AS running \
                 FROM calendar_deleted WHERE account_id = ?1) totals \
             WHERE running > CAST(?2 AS BIGINT))",
        params![account.0, MAX_DELETED_BYTES_PER_ACCOUNT, protect],
    )?;
    Ok(())
}

impl Store {
    /// Shown event calendar `id` of `owner` in the `visible` accounts.
    pub(crate) fn writable_calendar(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: DavCollectionId,
    ) -> Result<Option<WritableCalendar>> {
        let mut values = vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        Ok(self
            .conn
            .prepare(&format!(
                "SELECT c.id, c.account_id, c.host, c.href, c.display_name, c.read_only, \
                     c.shared \
                 FROM dav_collections c JOIN accounts a ON a.id = c.account_id \
                 WHERE c.id = ? AND a.owner = ? AND c.shown = 1 AND {EVENT_CALENDAR} \
                     AND {clause}"
            ))?
            .query_row(params_from_iter(values), |r| calendar_of(r, 0))
            .optional()?)
    }

    /// Event `id` of `owner` in a shown event calendar of the `visible`
    /// accounts, with its stored item.
    pub(crate) fn writable_calendar_event(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: CalendarEventId,
    ) -> Result<Option<WritableEvent>> {
        let mut values = vec![Value::Integer(id.0), Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("c", visible, &mut values);
        Ok(self
            .conn
            .prepare(&format!(
                "SELECT c.id, c.account_id, c.host, c.href, c.display_name, c.read_only, \
                     c.shared, e.id, d.id, d.href, d.href_key, d.etag, d.raw, e.event_key, \
                     e.data \
                 FROM calendar_events e \
                 JOIN dav_items d ON d.id = e.item_id \
                 JOIN dav_collections c ON c.id = e.collection_id \
                 JOIN accounts a ON a.id = c.account_id \
                 WHERE e.id = ? AND a.owner = ? AND c.shown = 1 AND d.collection_id = c.id \
                     AND {EVENT_CALENDAR} AND {clause}"
            ))?
            .query_row(params_from_iter(values), |r| {
                Ok(WritableEvent {
                    calendar: calendar_of(r, 0)?,
                    id: CalendarEventId(r.get(7)?),
                    item: DavItemId(r.get(8)?),
                    href: r.get(9)?,
                    href_key: r.get(10)?,
                    etag: r.get(11)?,
                    raw: r.get(12)?,
                    event_key: r.get(13)?,
                    data: r.get(14)?,
                })
            })
            .optional()?)
    }

    /// The event with key `event_key` in the item at `href_key` of calendar
    /// `calendar` of `owner` (after a write, to show the event saved).
    pub(crate) fn calendar_event_by_key(
        &self,
        owner: &OwnerId,
        calendar: DavCollectionId,
        href_key: &str,
        event_key: &str,
    ) -> Result<Option<CalendarEventId>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT e.id FROM calendar_events e \
                 JOIN dav_items d ON d.id = e.item_id \
                 JOIN accounts a ON a.id = d.account_id \
                 JOIN dav_collections c ON c.id = d.collection_id \
                 WHERE d.collection_id = ?1 AND d.href_key = ?2 AND e.event_key = ?3 \
                     AND a.owner = ?4 AND c.gone_at IS NULL",
            )?
            .query_row(
                params![calendar.0, href_key, event_key, owner.as_str()],
                |r| r.get(0),
            )
            .optional()?
            .map(CalendarEventId))
    }

    /// The events stored of the item at `href_key` of calendar `calendar`
    /// of `owner` (id, key, index row): a series and its changed
    /// occurrences.
    pub(crate) fn calendar_events_of_item(
        &self,
        owner: &OwnerId,
        calendar: DavCollectionId,
        href_key: &str,
    ) -> Result<Vec<(CalendarEventId, String, String)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT e.id, e.event_key, e.data FROM calendar_events e \
             JOIN dav_items d ON d.id = e.item_id \
             JOIN accounts a ON a.id = d.account_id \
             JOIN dav_collections c ON c.id = d.collection_id \
             WHERE d.collection_id = ?1 AND d.href_key = ?2 AND a.owner = ?3 \
                 AND c.gone_at IS NULL \
             ORDER BY e.id LIMIT 1000",
        )?;
        let rows = stmt.query_map(params![calendar.0, href_key, owner.as_str()], |r| {
            Ok((CalendarEventId(r.get(0)?), r.get(1)?, r.get(2)?))
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// Keeps a copy of the item of event `e` under Recently Deleted at
    /// `at`, before it is deleted on the server (the stored item stays
    /// until the server deleted it).
    pub(crate) fn keep_deleted_event(
        &mut self,
        owner: &OwnerId,
        e: &WritableEvent,
        facts: &DeletedEventFacts,
        at: i64,
    ) -> Result<KeptCopy> {
        let raw: Option<Vec<u8>> = self
            .conn
            .prepare_cached("SELECT raw FROM dav_items WHERE id = ?1 AND collection_id = ?2")?
            .query_row(params![e.item.0, e.calendar.id.0], |r| r.get(0))
            .optional()?;
        let Some(raw) = raw else {
            return Ok(KeptCopy::NotHere);
        };
        self.keep_deleted_event_copy(owner, &e.calendar, (&e.href, None), &raw, facts, at)
    }

    /// Keeps `raw` under Recently Deleted of calendar `c` at `at`, to be put
    /// back at `href` (an item's copy before it is deleted, or one day of a
    /// series as an event of its own before that day is deleted; then
    /// `origin` is the series' item href and the day: its event key, and
    /// its frame time when it is a day the series' rule makes). What the
    /// copy is as a meeting is worked out now ([`DeletedMeeting`]).
    pub(crate) fn keep_deleted_event_copy(
        &mut self,
        owner: &OwnerId,
        c: &WritableCalendar,
        (href, origin): (&str, CopyOrigin<'_>),
        raw: &[u8],
        facts: &DeletedEventFacts,
        at: i64,
    ) -> Result<KeptCopy> {
        let own = self
            .account(owner, c.account)?
            .map_or_else(Vec::new, |a| account_addresses(&a.config));
        let meeting = DeletedMeeting::of(raw, &own).and_then(|m| serde_json::to_string(&m).ok());
        let tx = super::sql::write_tx(&self.conn)?;
        if !super::dav::collection_is_current(&tx, owner, c.account, c.id, &c.host)? {
            return Ok(KeptCopy::NotHere);
        }
        let size = i64::try_from(raw.len()).unwrap_or(i64::MAX);
        if size > MAX_DELETED_BYTES_PER_ACCOUNT {
            return Ok(KeptCopy::NoRoom);
        }
        let copy: i64 = tx.query_row(
            "INSERT INTO calendar_deleted (account_id, host, collection_id, calendar_name, href, \
                 summary, start, all_day, start_date, raw, size, deleted_at, origin_href, \
                 origin_key, origin_frame, meeting) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
             RETURNING id",
            params![
                c.account.0,
                c.host,
                c.id.0,
                c.name,
                href,
                facts.summary,
                facts.start,
                facts.all_day,
                facts.start_date,
                raw,
                size,
                at,
                origin.map(|o| o.0),
                origin.map(|o| o.1),
                origin.and_then(|o| o.2),
                meeting
            ],
            |r| r.get(0),
        )?;
        purge_deleted_events(&tx, c.account, at, copy)?;
        tx.commit()?;
        Ok(KeptCopy::Kept(copy))
    }

    /// Sets where copy `id` is put back (tests: a copy whose place is not
    /// inside its calendar).
    #[cfg(test)]
    pub(crate) fn set_deleted_event_href(&mut self, id: i64, href: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE calendar_deleted SET href = ?2 WHERE id = ?1",
            params![id, href],
        )?;
        Ok(())
    }

    /// The series item href, the day's event key and (for a day the
    /// series' rule makes) its frame time, of copy `id` of account
    /// `account` when it is one day of a series (`None` for a copy of a
    /// whole item).
    pub(crate) fn deleted_event_origin(
        &self,
        account: AccountId,
        id: i64,
    ) -> Result<Option<(String, String, Option<i64>)>> {
        let origin: Option<(Option<String>, Option<String>, Option<i64>)> = self
            .conn
            .prepare_cached(
                "SELECT origin_href, origin_key, origin_frame FROM calendar_deleted \
                 WHERE id = ?1 AND account_id = ?2",
            )?
            .query_row(params![id, account.0], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        Ok(match origin {
            Some((Some(href), Some(key), frame)) => Some((href, key, frame)),
            _ => None,
        })
    }

    /// What copy `id` of account `account` is as a meeting, as worked out
    /// when it was kept (`None`: kept before migration 30, or unreadable).
    pub(crate) fn deleted_event_meeting(
        &self,
        account: AccountId,
        id: i64,
    ) -> Result<Option<DeletedMeeting>> {
        let json: Option<Option<String>> = self
            .conn
            .prepare_cached(
                "SELECT meeting FROM calendar_deleted WHERE id = ?1 AND account_id = ?2",
            )?
            .query_row(params![id, account.0], |r| r.get(0))
            .optional()?;
        Ok(json.flatten().and_then(|j| serde_json::from_str(&j).ok()))
    }

    /// The item kept as copy `id` of account `account` (`None`: not kept).
    pub(crate) fn deleted_event_raw(&self, account: AccountId, id: i64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .prepare_cached("SELECT raw FROM calendar_deleted WHERE id = ?1 AND account_id = ?2")?
            .query_row(params![id, account.0], |r| r.get(0))
            .optional()?)
    }

    /// Drops copy `id` of account `account` (the delete did not happen, or
    /// the event was put back).
    pub(crate) fn remove_deleted_event(&mut self, account: AccountId, id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM calendar_deleted WHERE id = ?1 AND account_id = ?2",
            params![id, account.0],
        )?;
        Ok(())
    }

    /// Recently Deleted events of `owner` in the `visible` accounts (each on
    /// its current host), newest first; copies older than 30 days are
    /// dropped first.
    pub(crate) fn deleted_events(
        &mut self,
        owner: &OwnerId,
        visible: &[Visible],
        now: i64,
    ) -> Result<Vec<DeletedEventRow>> {
        self.conn.execute(
            "DELETE FROM calendar_deleted WHERE deleted_at < ?1",
            [now - DELETED_KEEP_SECS],
        )?;
        let mut values: Vec<Value> = vec![Value::Text(owner.as_str().to_owned())];
        let clause = visible_clause("d", visible, &mut values);
        let sql = format!(
            "SELECT d.id, d.account_id, d.collection_id, d.calendar_name, d.summary, d.start, \
                 d.all_day, d.start_date, d.deleted_at, d.meeting, \
                 CASE WHEN d.meeting IS NULL THEN d.raw END \
             FROM calendar_deleted d JOIN accounts a ON a.id = d.account_id \
             WHERE a.owner = ? AND {clause} AND {NOT_MOVING} \
             ORDER BY d.deleted_at DESC, d.id DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values.iter()), |r| {
            Ok(DeletedEventRow {
                id: r.get(0)?,
                account: AccountId(r.get(1)?),
                calendar: DavCollectionId(r.get(2)?),
                calendar_name: r.get(3)?,
                summary: r.get(4)?,
                start: r.get(5)?,
                all_day: r.get(6)?,
                start_date: r.get(7)?,
                deleted_at: r.get(8)?,
                meeting: r
                    .get::<Option<String>>(9)?
                    .and_then(|j| serde_json::from_str(&j).ok()),
                raw: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// Copy `id` under Recently Deleted events of `owner` in the `visible`
    /// accounts (kept 30 days before `now`).
    pub(crate) fn deleted_event_copy(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        id: i64,
        now: i64,
    ) -> Result<Option<DeletedCopy>> {
        let mut values: Vec<Value> = vec![
            Value::Integer(id),
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(now - DELETED_KEEP_SECS),
        ];
        let clause = visible_clause("d", visible, &mut values);
        let sql = format!(
            "SELECT d.id, d.account_id, d.host, d.collection_id, d.href, d.raw \
             FROM calendar_deleted d JOIN accounts a ON a.id = d.account_id \
             WHERE d.id = ? AND a.owner = ? AND d.deleted_at >= ? AND {clause} AND {NOT_MOVING}"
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

    /// Settings → Calendar of `owner` (JSON), if saved.
    pub(crate) fn calendar_settings(&self, owner: &OwnerId) -> Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached("SELECT settings FROM calendar_settings WHERE owner = ?1")?
            .query_row([owner.as_str()], |r| r.get(0))
            .optional()?)
    }

    /// Saves Settings → Calendar of `owner`.
    pub(crate) fn set_calendar_settings(
        &mut self,
        owner: &OwnerId,
        json: &str,
        at: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO calendar_settings (owner, settings, updated_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT (owner) DO UPDATE SET settings = excluded.settings, \
                 updated_at = excluded.updated_at",
            params![owner.as_str(), json, at],
        )?;
        Ok(())
    }

    /// Remembers that `owner` dismissed or snoozed the reminder of
    /// occurrence `occurrence` (frame seconds) of event `event`, which
    /// starts at `starts_at`; states of occurrences started more than 30
    /// days before `now` are dropped, and the oldest past
    /// [`MAX_REMINDER_STATES`].
    pub(crate) fn set_reminder_state(
        &mut self,
        owner: &OwnerId,
        event: CalendarEventId,
        occurrence: i64,
        starts_at: i64,
        state: ReminderState,
        now: i64,
    ) -> Result<()> {
        let tx = super::sql::write_tx(&self.conn)?;
        tx.execute(
            "INSERT INTO calendar_reminders (owner, event_id, occurrence, starts_at, dismissed, \
                 snoozed_until) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT (owner, event_id, occurrence) DO UPDATE SET \
                 starts_at = excluded.starts_at, dismissed = excluded.dismissed, \
                 snoozed_until = excluded.snoozed_until",
            params![
                owner.as_str(),
                event.0,
                occurrence,
                starts_at,
                state.dismissed,
                state.snoozed_until
            ],
        )?;
        tx.execute(
            "DELETE FROM calendar_reminders WHERE owner = ?1 AND starts_at < ?2",
            params![owner.as_str(), now - REMINDER_STATE_KEEP_SECS],
        )?;
        let row = super::sql::row_order(&tx);
        tx.execute(
            &format!(
                "DELETE FROM calendar_reminders WHERE {row} IN ( \
                     SELECT {row} FROM calendar_reminders WHERE owner = ?1 \
                     ORDER BY starts_at DESC {} OFFSET ?2)",
                super::sql::no_limit(&tx)
            ),
            params![owner.as_str(), MAX_REMINDER_STATES],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Every reminder state of `owner` (by event and occurrence), in one
    /// query: at most [`MAX_REMINDER_STATES`] are kept per person.
    pub(crate) fn reminder_states(
        &self,
        owner: &OwnerId,
    ) -> Result<HashMap<(i64, i64), ReminderState>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT event_id, occurrence, dismissed, snoozed_until FROM calendar_reminders \
             WHERE owner = ?1 LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![owner.as_str(), MAX_REMINDER_STATES], |r| {
            Ok((
                (r.get::<i64>(0)?, r.get::<i64>(1)?),
                ReminderState {
                    dismissed: r.get(2)?,
                    snoozed_until: r.get(3)?,
                },
            ))
        })?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// The index rows reminders can come from: events of shown, writable
    /// event calendars of the `visible` accounts of `owner` whose span
    /// overlaps `[from, to)` and that have a reminder of their own and have
    /// not ended by `now`, or that `owner` snoozed (a snooze ends at its own
    /// time). Calendars read-only for the account are left out (they are
    /// someone else's). Newest spans first, at most `max_rows` rows and about
    /// `max_bytes` of their `data`; read in the caller's one snapshot.
    #[allow(clippy::too_many_arguments)] // the window, the clock and the two caps
    pub(crate) fn calendar_reminder_rows(
        &self,
        owner: &OwnerId,
        visible: &[Visible],
        (from, to): (i64, i64),
        now: i64,
        max_rows: usize,
        max_bytes: usize,
    ) -> Result<super::RangeRows> {
        let mut values = vec![
            Value::Text(owner.as_str().to_owned()),
            Value::Integer(from),
            Value::Integer(to),
            Value::Integer(now),
            Value::Text(owner.as_str().to_owned()),
        ];
        let clause = visible_clause("c", visible, &mut values);
        values.push(Value::Integer(
            i64::try_from(max_rows.saturating_add(1)).unwrap_or(i64::MAX),
        ));
        let mut stmt = self.conn.prepare(&format!(
            "SELECT e.id, e.collection_id, e.account_id, c.read_only, e.data \
             FROM calendar_events e \
             JOIN dav_collections c ON c.id = e.collection_id \
             JOIN accounts a ON a.id = c.account_id \
             WHERE a.owner = ? AND e.span_end > ? AND e.span_start < ? \
                 AND (({has_alarms} AND e.span_end > ?) \
                      OR EXISTS (SELECT 1 FROM calendar_reminders r \
                                 WHERE r.owner = ? AND r.event_id = e.id \
                                     AND r.snoozed_until IS NOT NULL)) \
                 AND c.shown = 1 AND c.read_only = 0 AND {EVENT_CALENDAR} AND {clause} \
             ORDER BY e.span_start DESC, e.id DESC LIMIT ?",
            has_alarms = super::sql::json_has_key(&self.conn, "e.data", "al"),
        ))?;
        let mut out = Vec::new();
        let mut truncated = false;
        let mut used = 0usize;
        stmt.query_until(params_from_iter(values), |r| {
            let data: String = r.get(4)?;
            if out.len() >= max_rows || used.saturating_add(data.len()) > max_bytes {
                truncated = true;
                return Ok(ControlFlow::Break(()));
            }
            used += data.len();
            out.push(super::calendar::RangeRow {
                id: CalendarEventId(r.get(0)?),
                calendar: DavCollectionId(r.get(1)?),
                account: AccountId(r.get(2)?),
                read_only: r.get(3)?,
                data,
            });
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(super::RangeRows {
            rows: out,
            truncated,
        })
    }
}
