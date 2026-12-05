//! Local bookkeeping for drafts saved on the server (`crate::engine::drafts`):
//! the Drafts folder a person chose for an account, and the copies of drafts
//! this engine wrote.
//!
//! The account ids passed in come from owner-checked lookups (the engine reads
//! the account under its gate first); nothing here is reachable with an id of
//! another owner.

use wemailit_sql::{params, Conn, OptionalExt, Row};

use super::{from_json, now, opt_u32_col, u32_col, SqlResult, Store};
use crate::error::Result;
use crate::model::{
    AccountId, ConversationId, ConversationPage, ConversationSummary, DraftEntry, DraftSentState,
    EmailAddress, FolderId, MessageId, Paging,
};

/// The most copies remembered per account. The oldest live copies that are
/// not waiting to be removed go first; a forgotten copy is never removed
/// permanently (it reads as written elsewhere: both are kept). Superseded and
/// half-written copies are never forgotten this way (they would then read as
/// written elsewhere).
pub(crate) const MAX_DRAFT_COPIES: i64 = 2000;

/// The most sent messages kept per account for Save To Sent
/// ([`Store::keep_sent_copy`]); each may be as large as a message.
pub(crate) const MAX_SENT_COPIES: i64 = 20;

/// The most bytes of sent messages kept per account for Save To Sent: the
/// newest are kept up to this total (one message of the largest draft the
/// engine saves, encoded, always fits).
pub(crate) const MAX_SENT_COPY_BYTES: i64 = 64 * 1024 * 1024;

/// How long a sent message is kept for Save To Sent (seconds): after 30 days
/// its draft stays, without Save To Sent.
pub(crate) const MAX_SENT_COPY_AGE: i64 = 30 * 24 * 60 * 60;

/// Drops the kept sent messages of `account` that are no longer wanted
/// ([`Store::sweep_sent_copies`]). Returns how many went.
fn sweep_sent_copies_in(conn: &Conn, account: i64, at: i64) -> Result<usize> {
    // Too old, or its draft copy is no longer remembered (forgotten, or
    // pushed out by `MAX_DRAFT_COPIES`).
    let mut gone = conn.execute(
        "DELETE FROM draft_sent_copies WHERE account_id = ?1 AND (created_at < ?2 \
           OR NOT EXISTS (SELECT 1 FROM draft_copies d \
             WHERE d.account_id = draft_sent_copies.account_id \
               AND d.message_id = draft_sent_copies.draft_message_id))",
        params![account, at.saturating_sub(MAX_SENT_COPY_AGE)],
    )?;
    // At most `MAX_SENT_COPIES` and `MAX_SENT_COPY_BYTES`: the newest stay.
    let row = super::sql::row_order(conn);
    gone += conn.execute(
        &format!(
            "DELETE FROM draft_sent_copies WHERE {row} IN ( \
               SELECT {row} FROM ( \
                 SELECT {row}, ROW_NUMBER() OVER w AS n, SUM(length(raw)) OVER w AS total \
                 FROM draft_sent_copies WHERE account_id = ?1 \
                 WINDOW w AS (ORDER BY created_at DESC, {row} DESC \
                              ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)) kept \
               WHERE n > ?2 OR total > CAST(?3 AS BIGINT))"
        ),
        params![account, MAX_SENT_COPIES, MAX_SENT_COPY_BYTES],
    )?;
    Ok(gone)
}

/// Drops the sent messages kept for the draft copy stored at `uid` in
/// `folder` when that is its draft's folder: the draft copy leaves it
/// (removed there, or moved away), so Save To Sent can no longer be offered
/// for it. Called before the message row goes.
pub(super) fn forget_sent_copies_of(conn: &Conn, folder: FolderId, uid: u32) -> Result<()> {
    conn.execute(
        "DELETE FROM draft_sent_copies WHERE (account_id, draft_message_id) IN ( \
           SELECT d.account_id, d.message_id FROM messages m \
           JOIN folders f ON f.id = m.folder_id \
           JOIN draft_copies d ON d.account_id = m.account_id \
             AND d.message_id = m.message_id_header AND d.folder_path = f.path \
           WHERE m.folder_id = ?1 AND m.uid = ?2)",
        params![folder.0, uid],
    )?;
    Ok(())
}

/// What a remembered copy is now ([`DraftCopy::state`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyState {
    /// The live copy of its draft.
    Live,
    /// Replaced by a newer save but kept on the server (it could not be
    /// removed or moved): still this engine's, not listed in the Drafts
    /// folder, never a conflict.
    Superseded,
    /// Recorded before its APPEND; a save cut off leaves it so. Not a
    /// conflict.
    Writing,
}

impl CopyState {
    fn sql(self) -> i64 {
        match self {
            Self::Live => 0,
            Self::Superseded => 1,
            Self::Writing => 2,
        }
    }

    fn of(value: i64) -> Self {
        match value {
            0 => Self::Live,
            1 => Self::Superseded,
            _ => Self::Writing,
        }
    }
}

/// A copy of a draft this engine wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DraftCopy {
    /// Row id (local only).
    pub row: i64,
    pub account_id: AccountId,
    /// `X-WeMailIt-Draft-Id`.
    pub draft_id: String,
    /// The copy's own `Message-ID`, without angle brackets.
    pub message_id: String,
    pub folder_path: String,
    /// The folder's `UIDVALIDITY` and the copy's UID, once known. Only a hint
    /// where to look: a copy is always checked by its headers before it is
    /// removed.
    pub uidvalidity: Option<u32>,
    pub uid: Option<u32>,
    /// `X-WeMailIt-Draft-Rev`.
    pub revision: u32,
    /// The copy is to be removed (retried at the next sync).
    pub remove: bool,
    pub state: CopyState,
    /// The `RFC822.SIZE` the server reported for the copy right after it was
    /// saved; it must match again before a removal. `None`: none was
    /// reported, and the copy is never removed permanently.
    pub size: Option<u64>,
    /// Its message was sent (`sent` is set): kept as the person's copy, or
    /// still being removed.
    pub sent: bool,
    /// A From change left it: the retry at the next sync keeps it when it is
    /// no longer the only live copy of its draft there.
    pub alone: bool,
}

/// A new copy to remember.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NewDraftCopy<'a> {
    pub account_id: AccountId,
    pub draft_id: &'a str,
    pub message_id: &'a str,
    pub folder_path: &'a str,
    pub uidvalidity: Option<u32>,
    pub uid: Option<u32>,
    pub revision: u32,
    pub state: CopyState,
    pub size: Option<u64>,
}

const COPY_COLUMNS: &str = "id, account_id, draft_id, message_id, folder_path, uidvalidity, uid, \
     revision, remove, state, size, sent IS NOT NULL, alone";

fn copy_row(r: &Row<'_>) -> SqlResult<DraftCopy> {
    Ok(DraftCopy {
        row: r.get(0)?,
        account_id: AccountId(r.get(1)?),
        draft_id: r.get(2)?,
        message_id: r.get(3)?,
        folder_path: r.get(4)?,
        uidvalidity: opt_u32_col(r, 5)?,
        uid: opt_u32_col(r, 6)?,
        revision: u32_col(r, 7)?,
        remove: r.get(8)?,
        state: CopyState::of(r.get(9)?),
        size: r
            .get::<Option<i64>>(10)?
            .and_then(|s| u64::try_from(s).ok()),
        sent: r.get(11)?,
        alone: r.get(12)?,
    })
}

impl Store {
    /// The path of the folder chosen for the drafts of `account`, if any.
    pub fn draft_folder_choice(&self, account: AccountId) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT folder_path FROM draft_folders WHERE account_id = ?1",
                [account.0],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Remembers the folder chosen for the drafts of `account`.
    pub fn set_draft_folder_choice(&mut self, account: AccountId, path: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO draft_folders (account_id, folder_path) VALUES (?1, ?2) \
             ON CONFLICT (account_id) DO UPDATE SET folder_path = excluded.folder_path",
            params![account.0, path],
        )?;
        Ok(())
    }

    /// Remembers a copy this engine wrote, keeping at most
    /// [`MAX_DRAFT_COPIES`] live ones per account. Returns its row id.
    pub(crate) fn record_draft_copy(&mut self, copy: &NewDraftCopy<'_>) -> Result<i64> {
        let tx = super::sql::write_tx(&self.conn)?;
        tx.execute(
            "INSERT INTO draft_copies (account_id, draft_id, message_id, folder_path, \
               uidvalidity, uid, revision, remove, created_at, state, size) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9, ?10) \
             ON CONFLICT (account_id, message_id) DO UPDATE SET \
               uidvalidity = excluded.uidvalidity, uid = excluded.uid, state = excluded.state",
            params![
                copy.account_id.0,
                copy.draft_id,
                copy.message_id,
                copy.folder_path,
                copy.uidvalidity,
                copy.uid,
                copy.revision,
                now(),
                copy.state.sql(),
                copy.size.and_then(|s| i64::try_from(s).ok()),
            ],
        )?;
        let row: i64 = tx.query_row(
            "SELECT id FROM draft_copies WHERE account_id = ?1 AND message_id = ?2",
            params![copy.account_id.0, copy.message_id],
            |r| r.get(0),
        )?;
        tx.execute(
            &format!(
                "DELETE FROM draft_copies WHERE id IN ( \
                   SELECT id FROM draft_copies \
                   WHERE account_id = ?1 AND remove = 0 AND state = 0 AND id <> ?2 \
                   ORDER BY id DESC {} OFFSET ?3)",
                super::sql::no_limit(&tx)
            ),
            params![copy.account_id.0, row, MAX_DRAFT_COPIES - 1],
        )?;
        // The messages kept for a forgotten copy's Save To Sent go with it.
        sweep_sent_copies_in(&tx, copy.account_id.0, now())?;
        tx.commit()?;
        Ok(row)
    }

    /// The remembered copies of the draft `draft_id` in `account`.
    pub(crate) fn draft_copies(
        &self,
        account: AccountId,
        draft_id: &str,
    ) -> Result<Vec<DraftCopy>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COPY_COLUMNS} FROM draft_copies WHERE account_id = ?1 AND draft_id = ?2 \
             ORDER BY id"
        ))?;
        let rows = stmt.query_map(params![account.0, draft_id], copy_row)?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// The remembered copy of `account` with this `Message-ID`, if any.
    pub(crate) fn draft_copy_by_message_id(
        &self,
        account: AccountId,
        message_id: &str,
    ) -> Result<Option<DraftCopy>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {COPY_COLUMNS} FROM draft_copies \
                     WHERE account_id = ?1 AND message_id = ?2"
                ),
                params![account.0, message_id],
                copy_row,
            )
            .optional()?)
    }

    /// Marks a copy as to be removed (or no longer).
    pub fn set_draft_copy_remove(&mut self, row: i64, remove: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE draft_copies SET remove = ?2 WHERE id = ?1",
            params![row, remove],
        )?;
        Ok(())
    }

    /// Sets what a copy is now.
    pub(crate) fn set_draft_copy_state(&mut self, row: i64, state: CopyState) -> Result<()> {
        self.conn.execute(
            "UPDATE draft_copies SET state = ?2 WHERE id = ?1",
            params![row, state.sql()],
        )?;
        Ok(())
    }

    /// Records the `RFC822.SIZE` the server reported for a copy (`None`: it
    /// reported none).
    pub(crate) fn set_draft_copy_size(&mut self, row: i64, size: Option<u64>) -> Result<()> {
        self.conn.execute(
            "UPDATE draft_copies SET size = ?2 WHERE id = ?1",
            params![row, size.and_then(|s| i64::try_from(s).ok())],
        )?;
        Ok(())
    }

    /// Marks a copy left by a From change as to be removed, and only while it
    /// is the only live copy of its draft in its folder.
    pub(crate) fn set_draft_copy_remove_alone(&mut self, row: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE draft_copies SET remove = 1, alone = 1 WHERE id = ?1",
            [row],
        )?;
        Ok(())
    }

    /// Marks a superseded copy: kept on the server, no longer to be removed.
    pub(crate) fn supersede_draft_copy(&mut self, row: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE draft_copies SET state = ?2, remove = 0 WHERE id = ?1",
            params![row, CopyState::Superseded.sql()],
        )?;
        Ok(())
    }

    /// Records why a sent draft is still there (`None`: it is not).
    pub fn set_draft_copy_sent(&mut self, row: i64, sent: Option<DraftSentState>) -> Result<()> {
        self.conn.execute(
            "UPDATE draft_copies SET sent = ?2 WHERE id = ?1",
            params![row, sent.map(DraftSentState::as_str)],
        )?;
        Ok(())
    }

    /// A sent draft the sync could not remove: marked kept here, unless Save
    /// To Sent already put its message in Sent (`in_sent` stays).
    pub fn mark_draft_copy_kept(&mut self, row: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE draft_copies SET sent = 'kept_here' \
             WHERE id = ?1 AND (sent IS NULL OR sent <> 'in_sent')",
            params![row],
        )?;
        Ok(())
    }

    /// Records where a copy was found.
    pub fn set_draft_copy_uid(&mut self, row: i64, uidvalidity: u32, uid: u32) -> Result<()> {
        self.conn.execute(
            "UPDATE draft_copies SET uidvalidity = ?2, uid = ?3 WHERE id = ?1",
            params![row, uidvalidity, uid],
        )?;
        Ok(())
    }

    /// Forgets a copy (it is gone from the server, or was kept for good), and
    /// the message kept for its Save To Sent.
    pub fn forget_draft_copy(&mut self, row: i64) -> Result<()> {
        let tx = super::sql::write_tx(&self.conn)?;
        tx.execute(
            "DELETE FROM draft_sent_copies WHERE (account_id, draft_message_id) IN ( \
               SELECT account_id, message_id FROM draft_copies WHERE id = ?1)",
            [row],
        )?;
        tx.execute("DELETE FROM draft_copies WHERE id = ?1", [row])?;
        tx.commit()?;
        Ok(())
    }

    /// Keeps the message as it was sent (`raw`, its `Message-ID`
    /// `sent_message_id`) for the draft copy `draft_message_id` of `account`,
    /// whose copy in Sent could not be saved. A draft copy sent again without
    /// a Sent copy keeps both messages (Save To Sent saves each). At most
    /// [`MAX_SENT_COPIES`] and [`MAX_SENT_COPY_BYTES`] per account, each for at
    /// most [`MAX_SENT_COPY_AGE`] (the oldest go first: their drafts stay,
    /// without Save To Sent).
    pub(crate) fn keep_sent_copy(
        &mut self,
        account: AccountId,
        draft_message_id: &str,
        sent_message_id: &str,
        raw: &[u8],
    ) -> Result<()> {
        let tx = super::sql::write_tx(&self.conn)?;
        tx.execute(
            "INSERT INTO draft_sent_copies \
               (account_id, draft_message_id, sent_message_id, raw, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (account_id, draft_message_id, sent_message_id) DO UPDATE SET \
               raw = excluded.raw, created_at = excluded.created_at",
            params![account.0, draft_message_id, sent_message_id, raw, now()],
        )?;
        sweep_sent_copies_in(&tx, account.0, now())?;
        tx.commit()?;
        Ok(())
    }

    /// Drops the kept sent messages of `account` that are too old (at `at`,
    /// Unix seconds), whose draft copy is no longer remembered, or beyond
    /// the per-account limits. Returns how many went. Run at each sync of
    /// the account and when the store opens.
    pub(crate) fn sweep_sent_copies(&mut self, account: AccountId, at: i64) -> Result<usize> {
        let tx = super::sql::write_tx(&self.conn)?;
        let gone = sweep_sent_copies_in(&tx, account.0, at)?;
        tx.commit()?;
        Ok(gone)
    }

    /// [`Self::sweep_sent_copies`] now.
    pub(crate) fn sweep_sent_copies_now(&mut self, account: AccountId) -> Result<usize> {
        self.sweep_sent_copies(account, now())
    }

    /// [`Self::sweep_sent_copies`] for every account (when the store opens).
    pub(crate) fn sweep_all_sent_copies(&mut self, at: i64) -> Result<usize> {
        let tx = super::sql::write_tx(&self.conn)?;
        let accounts: Vec<i64> = {
            let mut stmt = tx.prepare("SELECT DISTINCT account_id FROM draft_sent_copies")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<SqlResult<_>>()?
        };
        let mut gone = 0;
        for account in accounts {
            gone += sweep_sent_copies_in(&tx, account, at)?;
        }
        tx.commit()?;
        Ok(gone)
    }

    /// The `Message-ID`s of the messages kept for the Save To Sent of the
    /// draft copy `draft_message_id` of `account`, oldest first.
    pub(crate) fn sent_copies_waiting(
        &self,
        account: AccountId,
        draft_message_id: &str,
    ) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT sent_message_id FROM draft_sent_copies \
             WHERE account_id = ?1 AND draft_message_id = ?2 ORDER BY created_at, {}",
            super::sql::row_order(&self.conn)
        ))?;
        let rows = stmt.query_map(params![account.0, draft_message_id], |r| r.get(0))?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// The bytes of one message kept for a Save To Sent, if it is still kept.
    pub(crate) fn sent_copy_raw(
        &self,
        account: AccountId,
        draft_message_id: &str,
        sent_message_id: &str,
    ) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row(
                "SELECT raw FROM draft_sent_copies \
                 WHERE account_id = ?1 AND draft_message_id = ?2 AND sent_message_id = ?3",
                params![account.0, draft_message_id, sent_message_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// How many sent messages `account` keeps for Save To Sent (tests).
    #[cfg(test)]
    pub(crate) fn sent_copies_kept_for_tests(&self, account: AccountId) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM draft_sent_copies WHERE account_id = ?1",
            [account.0],
            |r| r.get(0),
        )?)
    }

    /// Drops one message kept for a Save To Sent (its copy in Sent is saved).
    pub(crate) fn drop_sent_copy(
        &mut self,
        account: AccountId,
        draft_message_id: &str,
        sent_message_id: &str,
    ) -> Result<()> {
        self.conn.execute(
            "DELETE FROM draft_sent_copies \
             WHERE account_id = ?1 AND draft_message_id = ?2 AND sent_message_id = ?3",
            params![account.0, draft_message_id, sent_message_id],
        )?;
        Ok(())
    }

    /// The newest stored message of `account` outside the folder `not_in` with
    /// this `Message-ID`: the original a reopened draft replies to or forwards.
    pub fn linked_message(
        &self,
        account: AccountId,
        message_id_header: &str,
        not_in: FolderId,
    ) -> Result<Option<MessageId>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM messages \
                 WHERE account_id = ?1 AND message_id_header = ?2 AND folder_id <> ?3 \
                 ORDER BY id DESC LIMIT 1",
                params![account.0, message_id_header, not_in.0],
                |r| Ok(MessageId(r.get(0)?)),
            )
            .optional()?)
    }

    /// Copies of `account` still to be removed, oldest first, at most `limit`.
    pub(crate) fn pending_draft_removals(
        &self,
        account: AccountId,
        limit: u32,
    ) -> Result<Vec<DraftCopy>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COPY_COLUMNS} FROM draft_copies WHERE account_id = ?1 AND remove = 1 \
             ORDER BY id LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![account.0, limit], copy_row)?;
        Ok(rows.collect::<SqlResult<_>>()?)
    }

    /// The Drafts folder `folder` as a list: **one row per draft message**
    /// (not per conversation), newest first, so every kept copy can be opened.
    /// A copy this engine superseded but could not remove from the server,
    /// and a replaced copy whose removal is still to be done, are left out
    /// (a sent draft still being removed is listed, with its `sent` mark). Each row's counts are those of its one message. The caller
    /// checked the folder is the owner's and is the account's Drafts folder.
    pub(crate) fn drafts_listing(
        &self,
        folder: FolderId,
        paging: Paging,
    ) -> Result<ConversationPage> {
        const LISTED: &str = "FROM messages m \
             WHERE m.folder_id = ?1 AND NOT EXISTS ( \
               SELECT 1 FROM draft_copies d \
               WHERE d.account_id = m.account_id AND d.message_id = m.message_id_header \
                 AND (d.state = 1 OR (d.remove = 1 AND d.sent IS NULL)))";
        let paging = Paging {
            offset: paging.offset,
            limit: paging.limit.min(Paging::MAX_LIMIT),
        };
        let total: i64 =
            self.conn
                .query_row(&format!("SELECT COUNT(*) {LISTED}"), [folder.0], |r| {
                    r.get(0)
                })?;
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT m.id, m.conversation_id, m.subject, m.from_json, m.to_json, m.seen, \
               m.flagged, m.answered, {forwarded}, m.has_attachments, \
               COALESCE(m.date, m.internal_date) AS latest, m.snippet, \
               (SELECT d.sent FROM draft_copies d \
                WHERE d.account_id = m.account_id AND d.message_id = m.message_id_header), \
               EXISTS (SELECT 1 FROM draft_sent_copies c JOIN draft_copies d \
                 ON d.account_id = c.account_id AND d.message_id = c.draft_message_id \
                WHERE c.account_id = m.account_id AND c.draft_message_id = m.message_id_header \
                  AND d.sent = 'kept_here') \
             {LISTED} \
             ORDER BY latest DESC NULLS LAST, m.id DESC \
             LIMIT ?2 OFFSET ?3",
            forwarded = super::sql::forwarded(&self.conn),
        ))?;
        let rows = stmt.query_map(params![folder.0, paging.limit, paging.offset], |r| {
            Ok((
                (MessageId(r.get(0)?), ConversationId(r.get(1)?)),
                r.get::<Option<String>>(2)?,
                (r.get::<String>(3)?, r.get::<String>(4)?),
                (
                    r.get::<bool>(5)?,
                    r.get::<bool>(6)?,
                    r.get::<bool>(7)?,
                    r.get::<bool>(8)?,
                    r.get::<bool>(9)?,
                ),
                r.get::<Option<i64>>(10)?,
                r.get::<Option<String>>(11)?,
                r.get::<Option<String>>(12)?,
                r.get::<bool>(13)?,
            ))
        })?;
        let mut items = Vec::new();
        for row in rows {
            let (
                (message, conversation),
                subject,
                (from, to),
                (seen, flagged, answered, forwarded, has_attachments),
                latest_date,
                snippet,
                sent,
                sent_copy_missing,
            ) = row?;
            let participants: Vec<EmailAddress> = from_json(&from).unwrap_or_default();
            let mut to: Vec<EmailAddress> = from_json(&to).unwrap_or_default();
            to.truncate(5);
            items.push(ConversationSummary {
                id: conversation,
                subject: subject.clone(),
                participants: participants.into_iter().take(5).collect(),
                message_count: 1,
                unread_count: u32::from(!seen),
                flagged,
                answered,
                forwarded,
                has_attachments,
                latest_date,
                snippet,
                keywords: Vec::new(),
                draft: Some(DraftEntry {
                    message,
                    subject,
                    to,
                    sent: sent.as_deref().and_then(DraftSentState::parse),
                    sent_copy_missing,
                }),
            });
        }
        Ok(ConversationPage {
            items,
            total: u32::try_from(total).unwrap_or(u32::MAX),
            paging,
        })
    }
}
