//! Local bookkeeping for mail actions (flags, moves): which stored messages an
//! action names, and applying what the server confirmed.
//!
//! Nothing here talks to the server. The engine changes the server first and
//! calls these afterwards with what the server reported, so the store never runs
//! ahead of the server.

use std::collections::BTreeSet;

use wemailit_sql::{params, Conn, OptionalExt, Row};

use super::{
    assign_conversation, delete_empty_conversations, from_json, keywords_json, own_address,
    to_json, u32_col, update_flags_tx, NewMessage, SqlResult, Store,
};
use crate::error::{Error, Result};
use crate::model::{
    AccountId, ConversationId, EmailAddress, FolderId, FolderRole, MessageFlags, MessageId,
};
use crate::owner::OwnerId;
use crate::thread::ThreadScope;

/// A stored message an action applies to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionTarget {
    pub id: MessageId,
    pub uid: u32,
    pub flags: MessageFlags,
}

/// Where a moved message went on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Moved {
    /// UID in the source folder.
    pub uid: u32,
    /// UID in the target folder, from `COPYUID`, if the server reported it.
    pub new_uid: Option<u32>,
}

/// What identifies a stored message well enough to tell a server's claim about
/// it apart from another message: its `Message-ID` header, size and internal date
/// (all of which a copy on the server keeps).
type Identity = (Option<String>, u32, Option<i64>);

/// As stored: U+0000 replaced ([`crate::nul_text`]).
fn identity(m: &NewMessage) -> Identity {
    (
        m.message_id_header
            .as_deref()
            .map(|id| crate::nul_text::clean_str(id).into_owned()),
        m.size,
        m.internal_date,
    )
}

fn flags_from_row(row: &Row<'_>, first: usize) -> SqlResult<MessageFlags> {
    let keywords: String = row.get(first + 5)?;
    Ok(MessageFlags {
        seen: row.get(first)?,
        answered: row.get(first + 1)?,
        flagged: row.get(first + 2)?,
        deleted: row.get(first + 3)?,
        draft: row.get(first + 4)?,
        keywords: from_json(&keywords)?,
    })
}

impl Store {
    /// The stored messages an action names, **in `folder` only**: each message id
    /// must be a message of `owner` in `folder`, and each conversation id a
    /// conversation of `owner` with at least one message in `folder` (only those
    /// messages are taken; its copies in other folders are left alone). Anything
    /// else is "not found", whether it does not exist, belongs to another owner or
    /// lies in another folder. Duplicates are merged; the result is in UID order.
    pub fn action_targets(
        &self,
        owner: &OwnerId,
        folder: FolderId,
        messages: &[MessageId],
        conversations: &[ConversationId],
    ) -> Result<Vec<ActionTarget>> {
        let mut out: Vec<ActionTarget> = Vec::new();
        let mut seen = BTreeSet::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT m.id, m.uid, m.seen, m.answered, m.flagged, m.deleted, m.draft, \
                   m.keywords_json \
                 FROM messages m JOIN accounts a ON a.id = m.account_id \
                 WHERE m.id = ?1 AND a.owner = ?2 AND m.folder_id = ?3",
            )?;
            for id in messages {
                let found = stmt
                    .query_row(params![id.0, owner.as_str(), folder.0], |r| {
                        Ok(ActionTarget {
                            id: MessageId(r.get(0)?),
                            uid: u32_col(r, 1)?,
                            flags: flags_from_row(r, 2)?,
                        })
                    })
                    .optional()?
                    .ok_or(Error::NotFound {
                        what: "message",
                        id: id.0,
                    })?;
                if seen.insert(found.id) {
                    out.push(found);
                }
            }
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.id, m.uid, m.seen, m.answered, m.flagged, m.deleted, m.draft, \
               m.keywords_json \
             FROM messages m JOIN conversations c ON c.id = m.conversation_id \
               JOIN accounts a ON a.id = c.account_id \
             WHERE c.id = ?1 AND a.owner = ?2 AND m.folder_id = ?3",
        )?;
        for id in conversations {
            let rows = stmt.query_map(params![id.0, owner.as_str(), folder.0], |r| {
                Ok(ActionTarget {
                    id: MessageId(r.get(0)?),
                    uid: u32_col(r, 1)?,
                    flags: flags_from_row(r, 2)?,
                })
            })?;
            let found: Vec<ActionTarget> = rows.collect::<SqlResult<_>>()?;
            if found.is_empty() {
                return Err(Error::NotFound {
                    what: "conversation",
                    id: id.0,
                });
            }
            for t in found {
                if seen.insert(t.id) {
                    out.push(t);
                }
            }
        }
        out.sort_by_key(|t| t.uid);
        Ok(out)
    }

    /// Records a move the server confirmed: the messages leave `source`, and when
    /// the server reported their new UIDs (`COPYUID`) and `target` was synced
    /// under the same `UIDVALIDITY`, they are stored in `target` under those UIDs
    /// at once (with their cached body, so search keeps finding them). Otherwise
    /// the target's next sync fetches them.
    ///
    /// Stored copies are threaded like newly synced mail of the target, so a
    /// message moved to Junk or Trash leaves the regular conversation and the
    /// other way round. Returns, per entry of `moved`, the id of the stored copy.
    #[allow(clippy::too_many_lines)] // one transaction: read, check, insert or reuse, delete
    pub fn apply_move(
        &mut self,
        source: FolderId,
        target: FolderId,
        target_uidvalidity: Option<u32>,
        moved: &[Moved],
    ) -> Result<Vec<Option<MessageId>>> {
        let tx = super::sql::write_tx(&self.conn)?;
        let (account, role, stored_validity): (i64, Option<String>, Option<i64>) = tx.query_row(
            "SELECT account_id, role, uidvalidity FROM folders WHERE id = ?1",
            [target.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let source_account: i64 = tx.query_row(
            "SELECT account_id FROM folders WHERE id = ?1",
            [source.0],
            |r| r.get(0),
        )?;
        if source_account != account {
            return Err(Error::Internal(
                "a move must stay within one account".into(),
            ));
        }
        let account = AccountId(account);
        let can_store = target_uidvalidity.is_some()
            && stored_validity.and_then(|v| u32::try_from(v).ok()) == target_uidvalidity;
        let scope = ThreadScope::of(role.as_deref().and_then(FolderRole::parse));
        let own = own_address(&tx, account)?;
        let mut out = Vec::with_capacity(moved.len());
        for m in moved {
            let row: Option<(i64, NewMessage)> = tx
                .query_row(
                    "SELECT id, seen, answered, flagged, deleted, draft, keywords_json, date, \
                       internal_date, subject, from_json, to_json, cc_json, message_id_header, \
                       in_reply_to_json, references_json, size, has_attachments, snippet, \
                       has_invitation, attachment_names \
                     FROM messages WHERE folder_id = ?1 AND uid = ?2",
                    params![source.0, m.uid],
                    |r| {
                        let json = |i: usize| -> SqlResult<Vec<EmailAddress>> {
                            from_json(&r.get::<String>(i)?)
                        };
                        let strings = |i: usize| -> SqlResult<Vec<String>> {
                            from_json(&r.get::<String>(i)?)
                        };
                        Ok((
                            r.get(0)?,
                            NewMessage {
                                uid: 0,
                                modseq: None,
                                flags: flags_from_row(r, 1)?,
                                date: r.get(7)?,
                                internal_date: r.get(8)?,
                                subject: r.get(9)?,
                                from: json(10)?,
                                to: json(11)?,
                                cc: json(12)?,
                                message_id_header: r.get(13)?,
                                in_reply_to: strings(14)?,
                                references: strings(15)?,
                                size: u32_col(r, 16)?,
                                has_attachments: r.get(17)?,
                                snippet: r.get(18)?,
                                has_invitation: r.get(19)?,
                                // Kept with the moved copy (one per line).
                                attachment_names: r.get::<Option<String>>(20)?.map(|t| {
                                    t.lines()
                                        .filter(|l| !l.is_empty())
                                        .map(str::to_owned)
                                        .collect()
                                }),
                            },
                        ))
                    },
                )
                .optional()?;
            let Some((old_id, mut message)) = row else {
                // Already gone locally (a sync removed it): nothing to move.
                out.push(None);
                continue;
            };
            // A draft copy leaving its Drafts folder: what was kept for its
            // Save To Sent goes (moving it back does not bring that back).
            super::drafts::forget_sent_copies_of(&tx, source, m.uid)?;
            let mut new_id = None;
            if let (true, Some(uid)) = (can_store, m.new_uid) {
                message.uid = uid;
                // `\Deleted` set by the copy-and-expunge fallback never reaches the
                // copy (the server copies before the flag is set).
                message.flags.deleted = false;
                let exists: Option<(i64, Identity)> = tx
                    .query_row(
                        "SELECT id, message_id_header, size, internal_date FROM messages \
                         WHERE folder_id = ?1 AND uid = ?2",
                        params![target.0, uid],
                        |r| Ok((r.get(0)?, (r.get(1)?, u32_col(r, 2)?, r.get(3)?))),
                    )
                    .optional()?;
                let id = match exists {
                    // The sync stored it first: the same message, if it looks the
                    // same. COPYUID is the server's word only; a row that differs
                    // is left alone (and the moved message to the next sync).
                    Some((id, found)) if found == identity(&message) => {
                        update_flags_tx(&tx, target, uid, &message.flags, None)?;
                        id
                    }
                    Some(_) => {
                        tx.execute("DELETE FROM messages WHERE id = ?1", [old_id])?;
                        out.push(None);
                        continue;
                    }
                    None => insert_copy(&tx, account, target, scope, &own, &message)?,
                };
                tx.execute(
                    "INSERT INTO message_bodies (message_id, account_id, raw, size, \
                       fetched_at, used_at, search_text) \
                     SELECT ?2, account_id, raw, size, fetched_at, used_at, search_text \
                     FROM message_bodies WHERE message_id = ?1 \
                     ON CONFLICT DO NOTHING",
                    params![old_id, id],
                )?;
                // The copy with its body text in the search index (SQLite:
                // the triggers).
                super::sql::refresh_search(&tx, &[id])?;
                new_id = Some(MessageId(id));
            }
            tx.execute("DELETE FROM messages WHERE id = ?1", [old_id])?;
            out.push(new_id);
        }
        delete_empty_conversations(&tx, account)?;
        tx.commit()?;
        Ok(out)
    }

    /// Makes the next sync of each folder compare every stored message with the
    /// server again (all flags, and which messages still exist) instead of only
    /// the changes since the last mod-sequence: after an action whose outcome on
    /// the server is not known.
    pub fn mark_for_resync(&mut self, folders: &[FolderId]) -> Result<()> {
        let tx = super::sql::write_tx(&self.conn)?;
        for folder in folders {
            tx.execute(
                "UPDATE folders SET highestmodseq = NULL WHERE id = ?1",
                [folder.0],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The UIDs among `fetched` (new-message data the server just sent for UIDs
    /// already stored in `folder`) whose stored row is a different message: its
    /// `Message-ID`, size or internal date differ. Those rows were stored from a
    /// `COPYUID` claim that the server's own description contradicts.
    pub fn mismatched_copies(&self, folder: FolderId, fetched: &[NewMessage]) -> Result<Vec<u32>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT message_id_header, size, internal_date FROM messages \
             WHERE folder_id = ?1 AND uid = ?2",
        )?;
        let mut out = Vec::new();
        for m in fetched {
            let stored: Option<Identity> = stmt
                .query_row(params![folder.0, m.uid], |r| {
                    Ok((r.get(0)?, u32_col(r, 1)?, r.get(2)?))
                })
                .optional()?;
            if stored.is_some_and(|s| s != identity(m)) {
                out.push(m.uid);
            }
        }
        Ok(out)
    }
}

/// Inserts a moved message into `target` and threads it there.
fn insert_copy(
    tx: &Conn,
    account: AccountId,
    target: FolderId,
    scope: ThreadScope,
    own: &str,
    m: &NewMessage,
) -> Result<i64> {
    // A row stored before U+0000 was refused may still hold one.
    let storable = m.storable(tx);
    let m: &NewMessage = &storable;
    let conversation = assign_conversation(tx, account, scope, own, m)?;
    let id: i64 = tx.query_row(
        "INSERT INTO messages (account_id, folder_id, conversation_id, uid, modseq, \
           seen, answered, flagged, deleted, draft, keywords_json, date, internal_date, \
           subject, from_json, to_json, cc_json, message_id_header, in_reply_to_json, \
           references_json, size, has_attachments, snippet, has_invitation) \
         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, \
           ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23) RETURNING id",
        params![
            account.0,
            target.0,
            conversation.0,
            m.uid,
            m.flags.seen,
            m.flags.answered,
            m.flags.flagged,
            m.flags.deleted,
            m.flags.draft,
            keywords_json(&m.flags.keywords)?,
            m.date,
            m.internal_date,
            m.subject,
            to_json(&m.from)?,
            to_json(&m.to)?,
            to_json(&m.cc)?,
            m.message_id_header,
            to_json(&m.in_reply_to)?,
            to_json(&m.references)?,
            m.size,
            m.has_attachments,
            m.snippet,
            m.has_invitation,
        ],
        |r| r.get(0),
    )?;
    let refs: BTreeSet<&str> = m
        .references
        .iter()
        .chain(&m.in_reply_to)
        .map(String::as_str)
        .collect();
    for r in refs {
        tx.execute(
            "INSERT INTO message_refs (message_id, account_id, ref) VALUES (?1, ?2, ?3)",
            params![id, account.0, r],
        )?;
    }
    Ok(id)
}
