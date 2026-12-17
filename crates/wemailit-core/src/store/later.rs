//! Send Later and Snooze (SQLite migration 36, PostgreSQL 15; design/
//! mockups/send-later-snooze.html D4 and D20): the app's own record of
//! scheduled drafts and snoozed conversations.
//!
//! Every function of one owner names `owner` in every statement. The
//! listings of due items (`later_due`, `snooze_due` and the stale claims)
//! read across owners: they are for the host's worker, which then acts
//! through the owner's own handle, where every check is made again.
//!
//! A send is claimed with one conditional `UPDATE` in a write transaction
//! (`later_claim`): only a row in an allowed state (and, for the worker,
//! due) moves to `sending`, with a fresh random token; a second claimer
//! finds the row changed and gets nothing. The outcome is written only by
//! the holder of the token (`later_finish`). Nothing here removes mail: the
//! rows are bookkeeping, and they are only marked.

use wemailit_sql::{params, Conn, OptionalExt};

use super::{sql, Store};
use crate::error::Result;
use crate::later::{
    ScheduleProblem, ScheduleState, ScheduledSend, SnoozeState, WakeReason, MAX_SNOOZED,
    MAX_WAITING, STALE_CLAIM_SECS, WOKEN_SHOWN_SECS,
};
use crate::model::{AccountId, ConversationId, EmailAddress, FolderId, MessageId};
use crate::owner::OwnerId;

/// Why a change to the record was not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaterRefusal {
    /// No such item of this owner (or one in a state the change does not
    /// apply to).
    NotFound,
    /// It is being sent (or woken) right now.
    Busy,
    /// Over [`MAX_WAITING`] or [`MAX_SNOOZED`].
    TooMany,
    /// It May Have Been Sent: sent (or scheduled) again only when the person
    /// confirms it may go out twice.
    NeedsConfirm,
}

/// The states of an open item (one per draft; the store's unique index).
const OPEN_STATES: &str = "'waiting', 'paused', 'sending', 'not_sent', 'maybe_sent', 'held'";

/// The stored row of a scheduled message, as the engine needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScheduleRow {
    pub id: i64,
    pub account: AccountId,
    pub message: MessageId,
    pub draft_id: String,
    pub revision: u32,
    pub send_at: i64,
    pub time_zone: String,
    pub state: ScheduleState,
    pub problem: Option<ScheduleProblem>,
    pub attempts: u32,
    pub next_try_at: i64,
    pub claim: Option<String>,
    pub sent_at: Option<i64>,
    pub refused: Vec<String>,
    pub host_scope: String,
    pub handed_at: Option<i64>,
}

/// A due item for the host's worker: whose, which, and the scope it was
/// made under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueItem {
    /// The owner.
    pub owner: OwnerId,
    /// The item's id.
    pub id: i64,
    /// Its account.
    pub account: AccountId,
    /// What the host stored when it was made (opaque to the engine).
    pub host_scope: String,
}

/// The stored row of a snooze.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SnoozeRow {
    pub id: i64,
    pub account: AccountId,
    pub origin_path: String,
    /// The Snoozed folder its mail went to (empty: written before this was
    /// kept; the account's current Snoozed folder is used).
    pub snoozed_path: String,
    pub wake_at: i64,
    pub time_zone: String,
    pub state: SnoozeState,
    pub woke_because: Option<WakeReason>,
    pub woke_at: Option<i64>,
    pub back_path: Option<String>,
    pub claim: Option<String>,
    pub created_at: i64,
    pub headers: Vec<String>,
}

/// A stored message found for a snooze.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SnoozedMessage {
    pub id: MessageId,
    pub folder: FolderId,
    pub conversation: ConversationId,
    pub subject: Option<String>,
    pub from: Vec<EmailAddress>,
    pub date: i64,
    /// Its `Message-ID`.
    pub header: String,
}

fn to_u32(n: i64) -> u32 {
    u32::try_from(n).unwrap_or(0)
}

const SCHEDULE_COLUMNS: &str = "id, account_id, message_id, draft_id, revision, send_at, \
     time_zone, state, problem, attempts, next_try_at, claim, sent_at, refused, host_scope, \
     handed_at";

fn schedule_row(r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<ScheduleRow> {
    let state: String = r.get(7)?;
    let problem: Option<String> = r.get(8)?;
    let refused: String = r.get(13)?;
    Ok(ScheduleRow {
        id: r.get(0)?,
        account: AccountId(r.get(1)?),
        message: MessageId(r.get(2)?),
        draft_id: r.get(3)?,
        revision: to_u32(r.get(4)?),
        send_at: r.get(5)?,
        time_zone: r.get(6)?,
        // Only the listed words are ever written (and the CHECK holds them).
        state: ScheduleState::parse(&state).unwrap_or(ScheduleState::NotSent),
        problem: problem.as_deref().and_then(ScheduleProblem::parse),
        attempts: to_u32(r.get(9)?),
        next_try_at: r.get(10)?,
        claim: r.get(11)?,
        sent_at: r.get(12)?,
        refused: serde_json::from_str(&refused).unwrap_or_default(),
        host_scope: r.get(14)?,
        handed_at: r.get(15)?,
    })
}

fn schedule_of(conn: &Conn, owner: &OwnerId, id: i64) -> Result<Option<ScheduleRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {SCHEDULE_COLUMNS} FROM scheduled_sends WHERE owner = ?1 AND id = ?2"),
            params![owner.as_str(), id],
            schedule_row,
        )
        .optional()?)
}

fn count_waiting(conn: &Conn, owner: &OwnerId) -> Result<usize> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM scheduled_sends
          WHERE owner = ?1 AND state NOT IN ('sent', 'kept')",
        params![owner.as_str()],
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

fn account_is_owners(conn: &Conn, owner: &OwnerId, account: AccountId) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT id FROM accounts WHERE owner = ?1 AND id = ?2",
            params![owner.as_str(), account.0],
            |r| r.get::<i64>(0),
        )
        .optional()?
        .is_some())
}

/// What a schedule writes.
#[derive(Debug, Clone)]
pub(crate) struct ScheduleWrite {
    pub account: AccountId,
    pub message: MessageId,
    pub draft_id: String,
    pub revision: u32,
    pub send_at: i64,
    pub time_zone: String,
    pub host_scope: String,
}

/// What a snooze writes.
#[derive(Debug, Clone)]
pub(crate) struct SnoozeWrite {
    pub account: AccountId,
    pub origin_path: String,
    pub snoozed_path: String,
    pub wake_at: i64,
    pub time_zone: String,
    pub host_scope: String,
}

const SNOOZE_COLUMNS: &str = "id, account_id, origin_path, wake_at, time_zone, state, \
     woke_because, woke_at, back_path, claim, created_at, snoozed_path";

fn snooze_row(conn: &Conn, r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<SnoozeRow> {
    let _ = conn;
    let state: String = r.get(5)?;
    let because: Option<String> = r.get(6)?;
    Ok(SnoozeRow {
        id: r.get(0)?,
        account: AccountId(r.get(1)?),
        origin_path: r.get(2)?,
        snoozed_path: r.get(11)?,
        wake_at: r.get(3)?,
        time_zone: r.get(4)?,
        state: SnoozeState::parse(&state).unwrap_or(SnoozeState::Ended),
        woke_because: because.as_deref().and_then(WakeReason::parse),
        woke_at: r.get(7)?,
        back_path: r.get(8)?,
        claim: r.get(9)?,
        created_at: r.get(10)?,
        headers: Vec::new(),
    })
}

fn snooze_headers(conn: &Conn, id: i64) -> Result<Vec<String>> {
    Ok(conn.query_map(
        "SELECT message_id_header FROM snoozed_messages WHERE snooze_id = ?1
          ORDER BY message_id_header",
        params![id],
        |r| r.get(0),
    )?)
}

fn snooze_of(conn: &Conn, owner: &OwnerId, id: i64) -> Result<Option<SnoozeRow>> {
    let row = conn
        .query_row(
            &format!("SELECT {SNOOZE_COLUMNS} FROM snoozes WHERE owner = ?1 AND id = ?2"),
            params![owner.as_str(), id],
            |r| snooze_row(conn, r),
        )
        .optional()?;
    match row {
        Some(mut row) => {
            row.headers = snooze_headers(conn, row.id)?;
            Ok(Some(row))
        }
        None => Ok(None),
    }
}

fn new_claim() -> Result<String> {
    use ring::rand::SecureRandom as _;
    let mut bytes = [0u8; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| crate::error::Error::Internal("the random source failed".into()))?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

impl Store {
    // ---------------------------------------------------------- Send Later

    /// Schedules (or schedules again) the draft `w.draft_id` of `owner`:
    /// one item per draft while it is not sent or kept. A new one counts
    /// against [`MAX_WAITING`]. One being sent is not changed; one that May
    /// Have Been Sent only with `may_send_twice` (L1).
    pub(crate) fn later_schedule(
        &mut self,
        owner: &OwnerId,
        w: &ScheduleWrite,
        may_send_twice: bool,
        now: i64,
    ) -> Result<std::result::Result<ScheduleRow, LaterRefusal>> {
        let tx = sql::write_tx(&self.conn)?;
        if !account_is_owners(&tx, owner, w.account)? {
            return Ok(Err(LaterRefusal::NotFound));
        }
        let open: Option<(i64, String)> = tx
            .query_row(
                &format!(
                    "SELECT id, state FROM scheduled_sends
                      WHERE owner = ?1 AND draft_id = ?2 AND state IN ({OPEN_STATES})"
                ),
                params![owner.as_str(), w.draft_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let id = match open {
            Some((_, state)) if state == "sending" => return Ok(Err(LaterRefusal::Busy)),
            Some((_, state)) if state == "maybe_sent" && !may_send_twice => {
                return Ok(Err(LaterRefusal::NeedsConfirm));
            }
            // Already counted: an open item.
            Some((id, _)) => {
                write_schedule(&tx, owner, id, w, now)?;
                id
            }
            None => {
                if count_waiting(&tx, owner)? >= MAX_WAITING {
                    return Ok(Err(LaterRefusal::TooMany));
                }
                tx.query_row(
                    "INSERT INTO scheduled_sends (owner, account_id, message_id, draft_id,
                         revision, send_at, time_zone, state, attempts, next_try_at,
                         host_scope, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'waiting', 0, ?6, ?8, ?9, ?9)
                     RETURNING id",
                    params![
                        owner.as_str(),
                        w.account.0,
                        w.message.0,
                        w.draft_id,
                        i64::from(w.revision),
                        w.send_at,
                        w.time_zone,
                        w.host_scope,
                        now
                    ],
                    |r| r.get(0),
                )?
            }
        };
        let row = schedule_of(&tx, owner, id)?;
        tx.commit()?;
        Ok(row.ok_or(LaterRefusal::NotFound))
    }

    /// Puts the item `id` (any state but `sending` and `sent`) back on the
    /// schedule with the copy `w` (Change Time, Undo of Keep As Draft). One
    /// that May Have Been Sent was paused first by the caller (which checked
    /// the person's confirmation), so it is never seen here as such.
    pub(crate) fn later_reschedule(
        &mut self,
        owner: &OwnerId,
        id: i64,
        w: &ScheduleWrite,
        now: i64,
    ) -> Result<std::result::Result<ScheduleRow, LaterRefusal>> {
        let tx = sql::write_tx(&self.conn)?;
        let Some(row) = schedule_of(&tx, owner, id)? else {
            return Ok(Err(LaterRefusal::NotFound));
        };
        match row.state {
            ScheduleState::Sending => return Ok(Err(LaterRefusal::Busy)),
            ScheduleState::Sent => return Ok(Err(LaterRefusal::NotFound)),
            ScheduleState::MaybeSent => return Ok(Err(LaterRefusal::NeedsConfirm)),
            _ => {}
        }
        if !row.state.counts() && count_waiting(&tx, owner)? >= MAX_WAITING {
            return Ok(Err(LaterRefusal::TooMany));
        }
        // Another open item of the same draft (made after this one was
        // kept) would break "one per draft": this one is not brought back.
        let other: Option<i64> = tx
            .query_row(
                &format!(
                    "SELECT id FROM scheduled_sends
                      WHERE owner = ?1 AND draft_id = ?2 AND id <> ?3
                        AND state IN ({OPEN_STATES})"
                ),
                params![owner.as_str(), w.draft_id, id],
                |r| r.get(0),
            )
            .optional()?;
        if other.is_some() {
            return Ok(Err(LaterRefusal::Busy));
        }
        write_schedule(&tx, owner, id, w, now)?;
        let row = schedule_of(&tx, owner, id)?;
        tx.commit()?;
        Ok(row.ok_or(LaterRefusal::NotFound))
    }

    /// Records the copy in Drafts a kept item now names (saved again without
    /// its time, Keep As Draft): only while it is still kept.
    pub(crate) fn later_set_copy(
        &mut self,
        owner: &OwnerId,
        id: i64,
        message: MessageId,
        revision: u32,
        now: i64,
    ) -> Result<Option<ScheduleRow>> {
        let tx = sql::write_tx(&self.conn)?;
        tx.execute(
            "UPDATE scheduled_sends SET message_id = ?3, revision = ?4, updated_at = ?5
              WHERE owner = ?1 AND id = ?2 AND state = 'kept'",
            params![owner.as_str(), id, message.0, i64::from(revision), now],
        )?;
        let row = schedule_of(&tx, owner, id)?;
        tx.commit()?;
        Ok(row)
    }

    /// The item `id` of `owner`.
    pub(crate) fn later_item(&self, owner: &OwnerId, id: i64) -> Result<Option<ScheduleRow>> {
        schedule_of(&self.conn, owner, id)
    }

    /// The owner's items for the Scheduled view (not sent, not kept), with
    /// what the store holds about their copies, the soonest first.
    pub(crate) fn later_list(&self, owner: &OwnerId) -> Result<Vec<ScheduledSend>> {
        let rows = self.conn.query_map(
            &format!(
                "SELECT {SCHEDULE_COLUMNS} FROM scheduled_sends
                  WHERE owner = ?1 AND state NOT IN ('sent', 'kept')
                  ORDER BY send_at, id"
            ),
            params![owner.as_str()],
            schedule_row,
        )?;
        rows.into_iter().map(|r| self.later_view(r)).collect()
    }

    /// The Scheduled view's form of `row`.
    pub(crate) fn later_view(&self, row: ScheduleRow) -> Result<ScheduledSend> {
        let copy: Option<(Option<String>, String)> = self
            .conn
            .query_row(
                "SELECT subject, to_json FROM messages WHERE id = ?1 AND account_id = ?2",
                params![row.message.0, row.account.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let message_stored = copy.is_some();
        let (subject, to) = copy.unwrap_or_default();
        let to: Vec<EmailAddress> = serde_json::from_str(&to).unwrap_or_default();
        Ok(ScheduledSend {
            id: row.id,
            account_id: row.account,
            message: row.message,
            message_stored,
            draft_id: row.draft_id,
            revision: row.revision,
            send_at: row.send_at,
            time_zone: row.time_zone,
            state: row.state,
            problem: row.problem,
            attempts: row.attempts,
            next_try_at: row.next_try_at,
            sent_at: row.sent_at,
            refused: row.refused,
            subject: subject.unwrap_or_default(),
            to: to.into_iter().take(5).collect(),
            host_scope: row.host_scope,
        })
    }

    /// Moves item `id` from one of `from` to `to` (not `sending`: claims
    /// and their outcomes go through [`Self::later_claim`] and
    /// [`Self::later_finish`]).
    pub(crate) fn later_mark(
        &mut self,
        owner: &OwnerId,
        id: i64,
        from: &[ScheduleState],
        to: ScheduleState,
        problem: Option<ScheduleProblem>,
        now: i64,
    ) -> Result<std::result::Result<ScheduleRow, LaterRefusal>> {
        let tx = sql::write_tx(&self.conn)?;
        let Some(row) = schedule_of(&tx, owner, id)? else {
            return Ok(Err(LaterRefusal::NotFound));
        };
        if row.state == ScheduleState::Sending {
            return Ok(Err(LaterRefusal::Busy));
        }
        if !from.contains(&row.state) {
            return Ok(Err(LaterRefusal::NotFound));
        }
        tx.execute(
            "UPDATE scheduled_sends SET state = ?3, problem = ?4, updated_at = ?5
              WHERE owner = ?1 AND id = ?2 AND state <> 'sending'",
            params![
                owner.as_str(),
                id,
                to.as_str(),
                problem.map(ScheduleProblem::as_str),
                now
            ],
        )?;
        let row = schedule_of(&tx, owner, id)?;
        tx.commit()?;
        Ok(row.ok_or(LaterRefusal::NotFound))
    }

    /// Claims item `id` for sending: moves it to `sending` with a fresh
    /// token, only from one of `from` and, with `due_at`, only when its next
    /// try is at or before then. `None`: not claimed (another sender has
    /// it, it is not due, or it is not this owner's). The one place a send
    /// is decided: one conditional write.
    pub(crate) fn later_claim(
        &mut self,
        owner: &OwnerId,
        id: i64,
        from: &[ScheduleState],
        due_at: Option<i64>,
        now: i64,
    ) -> Result<Option<ScheduleRow>> {
        let claim = new_claim()?;
        let tx = sql::write_tx(&self.conn)?;
        let states: Vec<&str> = from.iter().map(|s| s.as_str()).collect();
        let in_list = states
            .iter()
            .map(|s| format!("'{s}'"))
            .collect::<Vec<_>>()
            .join(", ");
        if in_list.is_empty() {
            return Ok(None);
        }
        let changed = tx.execute(
            &format!(
                "UPDATE scheduled_sends
                    SET state = 'sending', claim = ?3, claimed_at = ?4,
                        attempts = attempts + 1, updated_at = ?4
                  WHERE owner = ?1 AND id = ?2 AND state IN ({in_list})
                    AND next_try_at <= ?5"
            ),
            params![owner.as_str(), id, claim, now, due_at.unwrap_or(i64::MAX)],
        )?;
        let row = if changed == 1 {
            schedule_of(&tx, owner, id)?
        } else {
            None
        };
        tx.commit()?;
        Ok(row.filter(|r| r.claim.as_deref() == Some(claim.as_str())))
    }

    /// Writes the outcome of the send claimed with `claim`. `false`: the
    /// claim is no longer held (nothing written).
    #[allow(clippy::too_many_arguments)] // the outcome's parts, written together
    pub(crate) fn later_finish(
        &mut self,
        owner: &OwnerId,
        id: i64,
        claim: &str,
        state: ScheduleState,
        problem: Option<ScheduleProblem>,
        next_try_at: Option<i64>,
        sent_at: Option<i64>,
        refused: &[String],
        now: i64,
    ) -> Result<bool> {
        let refused = serde_json::to_string(refused).unwrap_or_else(|_| "[]".to_owned());
        let tx = sql::write_tx(&self.conn)?;
        let changed = tx.execute(
            "UPDATE scheduled_sends
                SET state = ?4, problem = ?5, next_try_at = COALESCE(?6, next_try_at),
                    sent_at = COALESCE(?7, sent_at), refused = ?8, claim = NULL,
                    claimed_at = NULL, handed_at = NULL, updated_at = ?9
              WHERE owner = ?1 AND id = ?2 AND claim = ?3 AND state = 'sending'",
            params![
                owner.as_str(),
                id,
                claim,
                state.as_str(),
                problem.map(ScheduleProblem::as_str),
                next_try_at,
                sent_at,
                refused,
                now
            ],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Records, right before the message of the send claimed with `claim`
    /// is handed to the mail server, that it may be handed over from now on
    /// (L2): a claim found stale afterwards is May Have Been Sent, however
    /// long ago it was. `false`: the claim is no longer held (not sent).
    pub(crate) fn later_handed(
        &mut self,
        owner: &OwnerId,
        id: i64,
        claim: &str,
        now: i64,
    ) -> Result<bool> {
        let tx = sql::write_tx(&self.conn)?;
        let changed = tx.execute(
            "UPDATE scheduled_sends SET handed_at = ?4, updated_at = ?4
              WHERE owner = ?1 AND id = ?2 AND claim = ?3 AND state = 'sending'",
            params![owner.as_str(), id, claim, now],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Waiting items of every owner whose next try is due at `now`, at most
    /// `limit`, fairly across owners (M4): every owner's oldest due item
    /// first, then every owner's second, and so on.
    pub fn later_due(&self, now: i64, limit: usize) -> Result<Vec<DueItem>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        Ok(self.conn.query_map(
            "SELECT owner, id, account_id, host_scope FROM (
                 SELECT owner, id, account_id, host_scope, next_try_at,
                        ROW_NUMBER() OVER (PARTITION BY owner ORDER BY next_try_at, id) AS turn
                   FROM scheduled_sends
                  WHERE state = 'waiting' AND next_try_at <= ?1
             ) due
             ORDER BY turn, next_try_at, id LIMIT ?2",
            params![now, limit],
            due_row,
        )?)
    }

    /// Holds For Your Check every waiting (or paused) item of `owner` (M5):
    /// never sent by itself until the person looks at it. How many.
    pub(crate) fn later_hold_all(&mut self, owner: &OwnerId, now: i64) -> Result<usize> {
        let tx = sql::write_tx(&self.conn)?;
        let n = tx.execute(
            "UPDATE scheduled_sends
                SET state = 'held', problem = 'credentials_changed', updated_at = ?2
              WHERE owner = ?1 AND state IN ('waiting', 'paused')",
            params![owner.as_str(), now],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// Resume All: puts the held items of `owner` on `accounts` back on the
    /// schedule at their times, kept with `host_scope` (the session that
    /// resumed them). The ids resumed.
    pub(crate) fn later_resume_held(
        &mut self,
        owner: &OwnerId,
        accounts: &[AccountId],
        host_scope: &str,
        now: i64,
    ) -> Result<Vec<i64>> {
        let tx = sql::write_tx(&self.conn)?;
        let held: Vec<(i64, i64)> = tx.query_map(
            "SELECT id, account_id FROM scheduled_sends WHERE owner = ?1 AND state = 'held'
              ORDER BY id",
            params![owner.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut resumed = Vec::new();
        for (id, account) in held {
            if !accounts.iter().any(|a| a.0 == account) {
                continue;
            }
            tx.execute(
                "UPDATE scheduled_sends
                    SET state = 'waiting', problem = NULL, attempts = 0,
                        next_try_at = send_at, host_scope = ?3, updated_at = ?4
                  WHERE owner = ?1 AND id = ?2 AND state = 'held'",
                params![owner.as_str(), id, host_scope, now],
            )?;
            resumed.push(id);
        }
        tx.commit()?;
        Ok(resumed)
    }

    /// Whether a scheduled message of `owner` is being sent right now for
    /// draft `draft_id` or with one of `messages` as its copy (re-review E4).
    pub(crate) fn later_sending_for(
        &self,
        owner: &OwnerId,
        draft_id: Option<&str>,
        messages: &[i64],
    ) -> Result<bool> {
        let sending: Vec<(String, i64)> = self.conn.query_map(
            "SELECT draft_id, message_id FROM scheduled_sends
              WHERE owner = ?1 AND state = 'sending'",
            params![owner.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(sending
            .iter()
            .any(|(d, m)| draft_id == Some(d.as_str()) || messages.contains(m)))
    }

    /// Pauses item `id` before its copy is saved again for Change Time (L7):
    /// from then on no sender can claim it, so the copy is never sent at the
    /// old time while the new one is being saved. Refused while it is being
    /// sent, once sent, for one that May Have Been Sent without
    /// `may_send_twice`, and over [`MAX_WAITING`] for one kept as a draft.
    /// The row as it was before.
    pub(crate) fn later_pause_for_change(
        &mut self,
        owner: &OwnerId,
        id: i64,
        may_send_twice: bool,
        now: i64,
    ) -> Result<std::result::Result<ScheduleRow, LaterRefusal>> {
        let tx = sql::write_tx(&self.conn)?;
        let Some(row) = schedule_of(&tx, owner, id)? else {
            return Ok(Err(LaterRefusal::NotFound));
        };
        match row.state {
            ScheduleState::Sending => return Ok(Err(LaterRefusal::Busy)),
            ScheduleState::Sent => return Ok(Err(LaterRefusal::NotFound)),
            ScheduleState::MaybeSent if !may_send_twice => {
                return Ok(Err(LaterRefusal::NeedsConfirm));
            }
            ScheduleState::Kept if count_waiting(&tx, owner)? >= MAX_WAITING => {
                return Ok(Err(LaterRefusal::TooMany));
            }
            _ => {}
        }
        if row.state == ScheduleState::Kept {
            // Brought back: one open item per draft.
            let other: Option<i64> = tx
                .query_row(
                    &format!(
                        "SELECT id FROM scheduled_sends
                          WHERE owner = ?1 AND draft_id = ?2 AND id <> ?3
                            AND state IN ({OPEN_STATES})"
                    ),
                    params![owner.as_str(), row.draft_id, id],
                    |r| r.get(0),
                )
                .optional()?;
            if other.is_some() {
                return Ok(Err(LaterRefusal::Busy));
            }
        }
        tx.execute(
            "UPDATE scheduled_sends SET state = 'paused', updated_at = ?3
              WHERE owner = ?1 AND id = ?2 AND state NOT IN ('sending', 'sent')",
            params![owner.as_str(), id, now],
        )?;
        tx.commit()?;
        Ok(Ok(row))
    }

    /// Puts item `id`, paused by [`Self::later_pause_for_change`], back as
    /// it was (`before`) when its copy could not be saved again.
    pub(crate) fn later_unpause(
        &mut self,
        owner: &OwnerId,
        before: &ScheduleRow,
        now: i64,
    ) -> Result<()> {
        let tx = sql::write_tx(&self.conn)?;
        tx.execute(
            "UPDATE scheduled_sends SET state = ?3, problem = ?4, updated_at = ?5
              WHERE owner = ?1 AND id = ?2 AND state = 'paused'",
            params![
                owner.as_str(),
                before.id,
                before.state.as_str(),
                before.problem.map(ScheduleProblem::as_str),
                now
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Items of every owner claimed more than [`STALE_CLAIM_SECS`] before
    /// `now` and never finished (the sender stopped).
    pub fn later_stale(&self, now: i64) -> Result<Vec<DueItem>> {
        Ok(self.conn.query_map(
            "SELECT owner, id, account_id, host_scope FROM scheduled_sends
              WHERE state = 'sending' AND claimed_at < ?1
              ORDER BY id LIMIT 100",
            params![now - STALE_CLAIM_SECS],
            due_row,
        )?)
    }

    /// Ends the stale claim of item `id` (see [`Self::later_stale`]):
    /// `waiting` again when nothing was handed over (`handed_over` false),
    /// otherwise May Have Been Sent, never tried again by itself.
    pub(crate) fn later_release_stale(
        &mut self,
        owner: &OwnerId,
        id: i64,
        handed_over: bool,
        now: i64,
    ) -> Result<bool> {
        let tx = sql::write_tx(&self.conn)?;
        let (state, problem) = if handed_over {
            ("maybe_sent", None)
        } else {
            ("waiting", None::<&str>)
        };
        let changed = tx.execute(
            "UPDATE scheduled_sends
                SET state = CASE WHEN handed_at IS NULL THEN ?3 ELSE 'maybe_sent' END,
                    problem = ?4, claim = NULL, claimed_at = NULL, handed_at = NULL,
                    updated_at = ?5
              WHERE owner = ?1 AND id = ?2 AND state = 'sending' AND claimed_at < ?6",
            params![
                owner.as_str(),
                id,
                state,
                problem,
                now,
                now - STALE_CLAIM_SECS
            ],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Paused items of every owner more than `late` past their time: Not
    /// Sent, Time Passed While Editing (D6), so the person is asked.
    pub fn later_expire_paused(&mut self, now: i64, late: i64) -> Result<usize> {
        let tx = sql::write_tx(&self.conn)?;
        let n = tx.execute(
            "UPDATE scheduled_sends
                SET state = 'not_sent', problem = 'time_passed_while_editing', updated_at = ?1
              WHERE state = 'paused' AND send_at < ?2",
            params![now, now - late],
        )?;
        tx.commit()?;
        Ok(n)
    }

    // -------------------------------------------------------------- Snooze

    /// The server paths of `account`'s folders, by folder id.
    pub(crate) fn later_folder_paths(
        &self,
        owner: &OwnerId,
        account: AccountId,
    ) -> Result<Vec<(i64, String)>> {
        Ok(self.conn.query_map(
            "SELECT f.id, f.path FROM folders f JOIN accounts a ON a.id = f.account_id
              WHERE a.owner = ?1 AND f.account_id = ?2",
            params![owner.as_str(), account.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    /// The path of `account`'s Snoozed folder, when one was made or chosen.
    pub(crate) fn snoozed_folder_path(
        &self,
        owner: &OwnerId,
        account: AccountId,
    ) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT s.path FROM snoozed_folders s JOIN accounts a ON a.id = s.account_id
                  WHERE a.owner = ?1 AND s.account_id = ?2",
                params![owner.as_str(), account.0],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Remembers `path` as `account`'s Snoozed folder.
    pub(crate) fn set_snoozed_folder_path(
        &mut self,
        owner: &OwnerId,
        account: AccountId,
        path: &str,
    ) -> Result<bool> {
        let tx = sql::write_tx(&self.conn)?;
        if !account_is_owners(&tx, owner, account)? {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO snoozed_folders (account_id, path) VALUES (?1, ?2)
             ON CONFLICT (account_id) DO UPDATE SET path = excluded.path",
            params![account.0, path],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Records the snoozes of `groups` (one per conversation: the
    /// `Message-ID`s of its messages), which come from `w.origin_path` and
    /// go to `w.snoozed_path`, in one write and **before** anything moves
    /// (M2): all of them fit in [`MAX_SNOOZED`] or none is written. A
    /// `Message-ID` already in another open snooze of the account, or longer
    /// than an index key can hold, is left out (L10): its message is not
    /// moved. Each row with the headers it kept (none: nothing to move).
    pub(crate) fn snooze_insert_many(
        &mut self,
        owner: &OwnerId,
        w: &SnoozeWrite,
        groups: &[Vec<String>],
        now: i64,
    ) -> Result<std::result::Result<Vec<SnoozeRow>, LaterRefusal>> {
        let tx = sql::write_tx(&self.conn)?;
        if !account_is_owners(&tx, owner, w.account)? {
            return Ok(Err(LaterRefusal::NotFound));
        }
        let n: i64 = tx.query_row(
            "SELECT COUNT(*) FROM snoozes WHERE owner = ?1 AND state IN ('snoozed', 'waking')",
            params![owner.as_str()],
            |r| r.get(0),
        )?;
        let open = usize::try_from(n).unwrap_or(usize::MAX);
        if open.saturating_add(groups.len()) > MAX_SNOOZED {
            return Ok(Err(LaterRefusal::TooMany));
        }
        let mut rows = Vec::new();
        for headers in groups {
            let id: i64 = tx.query_row(
                "INSERT INTO snoozes (owner, account_id, origin_path, snoozed_path, wake_at,
                     time_zone, state, host_scope, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'snoozed', ?7, ?8, ?8) RETURNING id",
                params![
                    owner.as_str(),
                    w.account.0,
                    w.origin_path,
                    w.snoozed_path,
                    w.wake_at,
                    w.time_zone,
                    w.host_scope,
                    now
                ],
                |r| r.get(0),
            )?;
            for h in headers
                .iter()
                .filter(|h| h.len() <= super::MAX_INDEXED_TEXT_BYTES)
            {
                let taken: Option<i64> = tx
                    .query_row(
                        "SELECT s.id FROM snoozed_messages m JOIN snoozes s ON s.id = m.snooze_id
                          WHERE s.owner = ?1 AND s.account_id = ?2 AND s.id <> ?3
                            AND s.state IN ('snoozed', 'waking') AND m.message_id_header = ?4",
                        params![owner.as_str(), w.account.0, id, h],
                        |r| r.get(0),
                    )
                    .optional()?;
                if taken.is_some() {
                    continue;
                }
                tx.execute(
                    "INSERT INTO snoozed_messages (snooze_id, message_id_header) VALUES (?1, ?2)
                     ON CONFLICT (snooze_id, message_id_header) DO NOTHING",
                    params![id, h],
                )?;
            }
            if let Some(row) = snooze_of(&tx, owner, id)? {
                rows.push(row);
            }
        }
        tx.commit()?;
        Ok(Ok(rows))
    }

    /// Ends snooze `id` while it is snoozed: none of its mail moved.
    pub(crate) fn snooze_end(&mut self, owner: &OwnerId, id: i64, now: i64) -> Result<()> {
        let tx = sql::write_tx(&self.conn)?;
        tx.execute(
            "UPDATE snoozes SET state = 'ended', updated_at = ?3
              WHERE owner = ?1 AND id = ?2 AND state = 'snoozed'",
            params![owner.as_str(), id, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The owner's snoozed items to look at for new replies (D25), the ones
    /// looked at longest ago first, at most `limit`; marked as looked at
    /// `now` (M4: every snooze gets its turn).
    pub(crate) fn snooze_reply_turn(
        &mut self,
        owner: &OwnerId,
        limit: usize,
        now: i64,
    ) -> Result<Vec<SnoozeRow>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let tx = sql::write_tx(&self.conn)?;
        let rows = tx.query_map(
            &format!(
                "SELECT {SNOOZE_COLUMNS} FROM snoozes WHERE owner = ?1 AND state = 'snoozed'
                  ORDER BY reply_checked_at, id LIMIT ?2"
            ),
            params![owner.as_str(), limit],
            |r| snooze_row(&tx, r),
        )?;
        let mut out = Vec::with_capacity(rows.len());
        for mut row in rows {
            tx.execute(
                "UPDATE snoozes SET reply_checked_at = ?3 WHERE owner = ?1 AND id = ?2",
                params![owner.as_str(), row.id, now],
            )?;
            row.headers = snooze_headers(&tx, row.id)?;
            out.push(row);
        }
        tx.commit()?;
        Ok(out)
    }

    /// The snooze `id` of `owner`.
    pub(crate) fn snooze_item(&self, owner: &OwnerId, id: i64) -> Result<Option<SnoozeRow>> {
        snooze_of(&self.conn, owner, id)
    }

    /// The owner's snoozes for the Snoozed view: snoozed ones, and those
    /// woken in the last [`WOKEN_SHOWN_SECS`] (Back From Snooze).
    pub(crate) fn snooze_list(&self, owner: &OwnerId, now: i64) -> Result<Vec<SnoozeRow>> {
        let rows = self.conn.query_map(
            &format!(
                "SELECT {SNOOZE_COLUMNS} FROM snoozes
                  WHERE owner = ?1
                    AND (state IN ('snoozed', 'waking')
                         OR (state = 'woken' AND woke_at > ?2))
                  ORDER BY wake_at, id LIMIT 2000"
            ),
            params![owner.as_str(), now - WOKEN_SHOWN_SECS],
            |r| snooze_row(&self.conn, r),
        )?;
        rows.into_iter()
            .map(|mut r| {
                r.headers = snooze_headers(&self.conn, r.id)?;
                Ok(r)
            })
            .collect()
    }

    /// The stored messages of `account` in the folder at `path` with one of
    /// `headers` as their `Message-ID`, the newest first.
    pub(crate) fn snooze_messages_in(
        &self,
        owner: &OwnerId,
        account: AccountId,
        path: &str,
        headers: &[String],
    ) -> Result<Vec<SnoozedMessage>> {
        if headers.is_empty() {
            return Ok(Vec::new());
        }
        let list = serde_json::to_string(headers).unwrap_or_else(|_| "[]".to_owned());
        let sql = format!(
            "SELECT m.id, m.folder_id, m.conversation_id, m.subject, m.from_json,
                    COALESCE(m.internal_date, m.date, 0), m.message_id_header
               FROM messages m
               JOIN folders f ON f.id = m.folder_id
               JOIN accounts a ON a.id = f.account_id
              WHERE a.owner = ?1 AND f.account_id = ?2 AND f.path = ?3
                AND m.message_id_header IN ({})
              ORDER BY COALESCE(m.internal_date, m.date, 0) DESC, m.id DESC",
            sql::pick(
                &self.conn,
                "SELECT value FROM json_each(?4)",
                "SELECT json_array_elements_text(CAST(CAST(?4 AS TEXT) AS JSON))"
            )
        );
        let found: Vec<SnoozedMessage> =
            self.conn
                .query_map(&sql, params![owner.as_str(), account.0, path, list], |r| {
                    let from: String = r.get(4)?;
                    Ok(SnoozedMessage {
                        id: MessageId(r.get(0)?),
                        folder: FolderId(r.get(1)?),
                        conversation: ConversationId(r.get(2)?),
                        subject: r.get(3)?,
                        from: serde_json::from_str(&from).unwrap_or_default(),
                        date: r.get(5)?,
                        header: r.get::<Option<String>>(6)?.unwrap_or_default(),
                    })
                })?;
        // One message per Message-ID (L10): the one stored last in the
        // folder, which is the copy that was moved there. An older copy of
        // the same message kept in that folder stays where it is.
        let mut out: Vec<SnoozedMessage> = Vec::with_capacity(found.len());
        for m in found {
            match out.iter_mut().find(|k| k.header == m.header) {
                Some(kept) if kept.id.0 < m.id.0 => *kept = m,
                Some(_) => {}
                None => out.push(m),
            }
        }
        Ok(out)
    }

    /// Messages of `account` that arrived after `since` in one of
    /// `conversations`, outside the folder at `snoozed_path` and outside
    /// Sent, Drafts, Trash and Junk: the replies that bring a snooze back
    /// early (D25). Their senders, for the caller to leave out the
    /// account's own.
    pub(crate) fn snooze_replies(
        &self,
        owner: &OwnerId,
        account: AccountId,
        snoozed_path: &str,
        conversations: &[ConversationId],
        headers: &[String],
        since: i64,
    ) -> Result<Vec<Vec<EmailAddress>>> {
        if conversations.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<i64> = conversations.iter().map(|c| c.0).collect();
        let ids = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_owned());
        let known = serde_json::to_string(headers).unwrap_or_else(|_| "[]".to_owned());
        let sql = format!(
            "SELECT m.from_json FROM messages m
               JOIN folders f ON f.id = m.folder_id
               JOIN accounts a ON a.id = f.account_id
              WHERE a.owner = ?1 AND f.account_id = ?2 AND f.path <> ?3
                AND (f.role IS NULL OR f.role NOT IN ('sent', 'drafts', 'trash', 'junk'))
                AND m.conversation_id IN ({})
                AND {greatest}(COALESCE(m.internal_date, 0), COALESCE(m.date, 0)) > ?5
                AND (m.message_id_header IS NULL OR m.message_id_header NOT IN ({}))
              LIMIT 50",
            sql::pick(
                &self.conn,
                "SELECT value FROM json_each(?4)",
                "SELECT CAST(json_array_elements_text(CAST(CAST(?4 AS TEXT) AS JSON)) AS BIGINT)"
            ),
            sql::pick(
                &self.conn,
                "SELECT value FROM json_each(?6)",
                "SELECT json_array_elements_text(CAST(CAST(?6 AS TEXT) AS JSON))"
            ),
            // The later of the arrival and the Date header (a server that
            // keeps no arrival time still counts a new reply).
            greatest = sql::pick(&self.conn, "MAX", "GREATEST"),
        );
        Ok(self.conn.query_map(
            &sql,
            params![owner.as_str(), account.0, snoozed_path, ids, since, known],
            |r| {
                let from: String = r.get(0)?;
                Ok(serde_json::from_str(&from).unwrap_or_default())
            },
        )?)
    }

    /// Claims snooze `id` for waking (from `snoozed`; with `due_at`, only
    /// when its time is at or before then).
    pub(crate) fn snooze_claim(
        &mut self,
        owner: &OwnerId,
        id: i64,
        due_at: Option<i64>,
        now: i64,
    ) -> Result<Option<SnoozeRow>> {
        let claim = new_claim()?;
        let tx = sql::write_tx(&self.conn)?;
        let changed = tx.execute(
            "UPDATE snoozes SET state = 'waking', claim = ?3, claimed_at = ?4, updated_at = ?4
              WHERE owner = ?1 AND id = ?2 AND state = 'snoozed'
                AND wake_at <= ?5",
            params![owner.as_str(), id, claim, now, due_at.unwrap_or(i64::MAX)],
        )?;
        let row = if changed == 1 {
            snooze_of(&tx, owner, id)?
        } else {
            None
        };
        tx.commit()?;
        Ok(row.filter(|r| r.claim.as_deref() == Some(claim.as_str())))
    }

    /// Writes the outcome of the wake claimed with `claim`: `woken` (with
    /// why, and the folder it went to), `ended`, or `snoozed` again (the
    /// move failed; tried again later).
    #[allow(clippy::too_many_arguments)] // the outcome's parts, written together
    pub(crate) fn snooze_finish(
        &mut self,
        owner: &OwnerId,
        id: i64,
        claim: &str,
        state: SnoozeState,
        because: Option<WakeReason>,
        back_path: Option<&str>,
        retry_at: Option<i64>,
        now: i64,
    ) -> Result<bool> {
        let tx = sql::write_tx(&self.conn)?;
        let woke_at = (state == SnoozeState::Woken).then_some(now);
        let changed = tx.execute(
            "UPDATE snoozes
                SET state = ?4, woke_because = ?5, woke_at = COALESCE(?6, woke_at),
                    back_path = COALESCE(?7, back_path), wake_at = COALESCE(?8, wake_at),
                    claim = NULL, claimed_at = NULL, updated_at = ?9
              WHERE owner = ?1 AND id = ?2 AND claim = ?3 AND state = 'waking'",
            params![
                owner.as_str(),
                id,
                claim,
                state.as_str(),
                because.map(WakeReason::as_str),
                woke_at,
                back_path,
                retry_at,
                now
            ],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// Sets a snoozed (not waking) item's time.
    pub(crate) fn snooze_set_time(
        &mut self,
        owner: &OwnerId,
        id: i64,
        wake_at: i64,
        time_zone: &str,
        now: i64,
    ) -> Result<std::result::Result<SnoozeRow, LaterRefusal>> {
        let tx = sql::write_tx(&self.conn)?;
        let Some(row) = snooze_of(&tx, owner, id)? else {
            return Ok(Err(LaterRefusal::NotFound));
        };
        match row.state {
            SnoozeState::Snoozed => {}
            SnoozeState::Waking => return Ok(Err(LaterRefusal::Busy)),
            SnoozeState::Woken | SnoozeState::Ended => return Ok(Err(LaterRefusal::NotFound)),
        }
        tx.execute(
            "UPDATE snoozes SET wake_at = ?3, time_zone = ?4, updated_at = ?5
              WHERE owner = ?1 AND id = ?2 AND state = 'snoozed'",
            params![owner.as_str(), id, wake_at, time_zone, now],
        )?;
        let row = snooze_of(&tx, owner, id)?;
        tx.commit()?;
        Ok(row.ok_or(LaterRefusal::NotFound))
    }

    /// Snoozes of every owner whose time came at `now`, at most `limit`,
    /// fairly across owners (as [`Self::later_due`]).
    pub fn snooze_due(&self, now: i64, limit: usize) -> Result<Vec<DueItem>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        Ok(self.conn.query_map(
            "SELECT owner, id, account_id, host_scope FROM (
                 SELECT owner, id, account_id, host_scope, wake_at,
                        ROW_NUMBER() OVER (PARTITION BY owner ORDER BY wake_at, id) AS turn
                   FROM snoozes
                  WHERE state = 'snoozed' AND wake_at <= ?1
             ) due
             ORDER BY turn, wake_at, id LIMIT ?2",
            params![now, limit],
            due_row,
        )?)
    }

    /// One snoozed item of each owner with snoozed mail (for the new-reply
    /// check, D25: the owner's checks are then made through it), owners
    /// after `after` in order, at most `limit` (M4: the host pages through
    /// every owner, not the lowest ids).
    pub fn snooze_owners(&self, after: &str, limit: usize) -> Result<Vec<DueItem>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        Ok(self.conn.query_map(
            "SELECT owner, id, account_id, host_scope FROM snoozes
              WHERE id IN (SELECT MIN(id) FROM snoozes WHERE state = 'snoozed' GROUP BY owner)
                AND owner > ?1
              ORDER BY owner LIMIT ?2",
            params![after, limit],
            due_row,
        )?)
    }

    /// Wakes left half-done by a stopped waker: snoozed again, so the next
    /// round wakes them (the move looks for the messages where they are).
    pub fn snooze_release_stale(&mut self, now: i64) -> Result<usize> {
        let tx = sql::write_tx(&self.conn)?;
        let n = tx.execute(
            "UPDATE snoozes SET state = 'snoozed', claim = NULL, claimed_at = NULL,
                    updated_at = ?1
              WHERE state = 'waking' AND claimed_at < ?2",
            params![now, now - STALE_CLAIM_SECS],
        )?;
        tx.commit()?;
        Ok(n)
    }
}

/// Tests: times set by hand (the engine never takes a time in the past).
#[cfg(test)]
impl Store {
    pub(crate) fn later_times_for_tests(
        &mut self,
        id: i64,
        send_at: i64,
        claimed_at: Option<i64>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE scheduled_sends SET send_at = ?2, next_try_at = ?2,
                    claimed_at = COALESCE(?3, claimed_at) WHERE id = ?1",
            params![id, send_at, claimed_at],
        )?;
        Ok(())
    }

    pub(crate) fn later_state_for_tests(&mut self, id: i64, state: ScheduleState) -> Result<()> {
        self.conn.execute(
            "UPDATE scheduled_sends SET state = ?2 WHERE id = ?1",
            params![id, state.as_str()],
        )?;
        Ok(())
    }

    pub(crate) fn snooze_time_for_tests(&mut self, id: i64, wake_at: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE snoozes SET wake_at = ?2 WHERE id = ?1",
            params![id, wake_at],
        )?;
        Ok(())
    }
}

fn due_row(r: &wemailit_sql::Row<'_>) -> wemailit_sql::Result<DueItem> {
    let owner: String = r.get(0)?;
    Ok(DueItem {
        // Only ids the engine checked were ever written.
        owner: OwnerId::new(&owner).unwrap_or_else(|_| OwnerId::local()),
        id: r.get(1)?,
        account: AccountId(r.get(2)?),
        host_scope: r.get(3)?,
    })
}

fn write_schedule(tx: &Conn, owner: &OwnerId, id: i64, w: &ScheduleWrite, now: i64) -> Result<()> {
    tx.execute(
        "UPDATE scheduled_sends
            SET account_id = ?3, message_id = ?4, draft_id = ?5, revision = ?6, send_at = ?7,
                time_zone = ?8, state = 'waiting', problem = NULL, attempts = 0,
                next_try_at = ?7, claim = NULL, claimed_at = NULL, handed_at = NULL, sent_at = NULL,
                refused = '[]', host_scope = ?9, updated_at = ?10
          WHERE owner = ?1 AND id = ?2 AND state <> 'sending'",
        params![
            owner.as_str(),
            id,
            w.account.0,
            w.message.0,
            w.draft_id,
            i64::from(w.revision),
            w.send_at,
            w.time_zone,
            w.host_scope,
            now
        ],
    )?;
    Ok(())
}
