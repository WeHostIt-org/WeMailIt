//! Folder synchronisation: brings the local store in line with one IMAP mailbox.
//!
//! For each folder:
//!
//! 1. `SELECT` (with `CONDSTORE` when offered). If `UIDVALIDITY` differs from the
//!    stored value, all local messages of the folder are discarded and it is synced
//!    from scratch.
//! 2. **Known messages** (UIDs below the stored `UIDNEXT`):
//!    - *QRESYNC*: `UID FETCH 1:n (FLAGS) (CHANGEDSINCE m VANISHED)` returns changed
//!      flags and expunged UIDs since the stored `HIGHESTMODSEQ`.
//!    - *CONDSTORE*: `UID FETCH 1:n (FLAGS) (CHANGEDSINCE m)` returns changed flags.
//!    - Both are skipped when `HIGHESTMODSEQ` did not change.
//!    - *Fallback* (no mod-sequences): `UID FETCH 1:n (FLAGS)` returns all flags, and
//!      the UIDs it returns are exactly the messages that still exist.
//! 3. **New messages** (UIDs from the stored `UIDNEXT`): found with `UID SEARCH`, then
//!    fetched in batches of [`FETCH_BATCH`] with `ENVELOPE`, `BODYSTRUCTURE`, a few
//!    header fields and the first bytes of the body for the snippet.
//! 4. **Expunge check**: if the number of local messages differs from the server's
//!    message count, or the server sent a sequence-number `EXPUNGE`, the UID list is
//!    compared with `UID SEARCH` and missing messages are removed.
//! 5. The new `UIDVALIDITY`, `UIDNEXT` and `HIGHESTMODSEQ` are stored only after all
//!    steps succeeded, so an interrupted sync is simply repeated (all steps are
//!    idempotent).

use std::collections::BTreeSet;

use crate::error::{Error, Result};
use crate::imap::session::{uid_set, Fetched, Session};
use crate::mime::{parse_internal_date, parse_partial, parse_rfc822_date};
use crate::model::{FolderId, FolderSyncReport, MessageFlags, SyncStrategy};
use crate::store::{FolderSyncState, NewMessage};
use crate::thread::parse_message_ids;
use crate::Db;

/// Number of new messages fetched per `UID FETCH`.
pub(crate) const FETCH_BATCH: usize = 200;

/// Bytes of body text fetched with each new message, for the snippet.
const SNIPPET_FETCH: u32 = 2048;

fn new_message_items(condstore: bool) -> String {
    format!(
        "UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE BODYSTRUCTURE{} \
         BODY.PEEK[HEADER.FIELDS (REFERENCES CONTENT-TYPE CONTENT-TRANSFER-ENCODING)] \
         BODY.PEEK[TEXT]<0.{SNIPPET_FETCH}>",
        if condstore { " MODSEQ" } else { "" }
    )
}

/// Converts a fetched new message into the store's input type.
pub(crate) fn to_new_message(f: &Fetched) -> NewMessage {
    let env = f.envelope.clone().unwrap_or_default();
    let partial = parse_partial(
        f.header.as_deref().unwrap_or_default(),
        f.text.as_deref().unwrap_or_default(),
    );
    NewMessage {
        uid: f.uid,
        modseq: f.modseq,
        flags: flags_of(f),
        date: env.date.as_deref().and_then(parse_rfc822_date),
        internal_date: f.internal_date.as_deref().and_then(parse_internal_date),
        subject: env.subject.filter(|s| !s.is_empty()),
        from: env.from,
        to: env.to,
        cc: env.cc,
        message_id_header: env
            .message_id
            .as_deref()
            .and_then(|m| parse_message_ids(m).into_iter().next()),
        in_reply_to: env.in_reply_to.as_deref().map_or_default(parse_message_ids),
        references: partial.references,
        size: f.size.unwrap_or(0),
        has_attachments: f.has_attachments.unwrap_or(false),
        snippet: partial.snippet,
    }
}

fn flags_of(f: &Fetched) -> MessageFlags {
    MessageFlags::from_imap(f.flags.iter().flatten().map(String::as_str))
}

fn flag_updates(fetched: &[Fetched]) -> Vec<(u32, MessageFlags, Option<u64>)> {
    fetched
        .iter()
        .filter(|f| f.flags.is_some())
        .map(|f| (f.uid, flags_of(f), f.modseq))
        .collect()
}

/// Synchronises one folder over an authenticated session.
pub(crate) async fn sync_folder(
    session: &mut Session,
    db: &Db,
    folder: FolderId,
    path: &str,
) -> Result<FolderSyncReport> {
    let mut local = db.call(move |s| s.sync_state(folder)).await?;
    let selected = session.select(path).await?;
    let uidvalidity = selected
        .uidvalidity
        .ok_or_else(|| Error::protocol("SELECT did not report UIDVALIDITY"))?;

    let use_modseq = session.condstore() && selected.highestmodseq.is_some();
    let strategy = if use_modseq && session.qresync_enabled() {
        SyncStrategy::Qresync
    } else if use_modseq {
        SyncStrategy::Condstore
    } else {
        SyncStrategy::Full
    };
    let mut report = FolderSyncReport {
        folder_id: folder,
        new_messages: 0,
        flag_updates: 0,
        removed: 0,
        uidvalidity_reset: false,
        strategy,
    };

    // 1. UIDVALIDITY.
    if local.uidvalidity != Some(uidvalidity) {
        if local.uidvalidity.is_some() {
            report.uidvalidity_reset = true;
            tracing::info!(folder = %folder, "UIDVALIDITY changed; resyncing folder");
        }
        report.removed += db
            .call(move |s| s.reset_folder(folder, uidvalidity))
            .await?;
        local = FolderSyncState {
            uidvalidity: Some(uidvalidity),
            uidnext: None,
            highestmodseq: None,
        };
    }

    // 2. Known messages.
    if let Some(max_known) = local
        .uidnext
        .map(|n| n.saturating_sub(1))
        .filter(|&n| n > 0)
    {
        sync_known(
            session,
            db,
            folder,
            max_known,
            local.highestmodseq,
            selected.highestmodseq,
            &mut report,
        )
        .await?;
    }

    // 3. New messages.
    let first_new = local.uidnext.unwrap_or(1).max(1);
    let mut max_uid_seen = first_new.saturating_sub(1);
    if selected.exists > 0 && selected.uidnext.is_none_or(|next| next > first_new) {
        max_uid_seen =
            max_uid_seen.max(fetch_new(session, db, folder, first_new, &mut report).await?);
    }

    // 4. Unsolicited changes and the expunge check.
    check_expunges(session, db, folder, selected.exists, &mut report).await?;

    // 5. Commit the new sync state.
    let uidnext = selected
        .uidnext
        .unwrap_or(0)
        .max(max_uid_seen.saturating_add(1));
    let state = FolderSyncState {
        uidvalidity: Some(uidvalidity),
        uidnext: Some(uidnext),
        highestmodseq: if use_modseq {
            selected.highestmodseq
        } else {
            None
        },
    };
    db.call(move |s| s.set_sync_state(folder, state)).await?;
    tracing::debug!(
        folder = %folder,
        new = report.new_messages,
        flags = report.flag_updates,
        removed = report.removed,
        strategy = ?report.strategy,
        "folder synced"
    );
    Ok(report)
}

/// Step 2: flag changes (and, without mod-sequences, expunges) of messages with UIDs
/// up to `max_known`.
async fn sync_known(
    session: &mut Session,
    db: &Db,
    folder: FolderId,
    max_known: u32,
    local_modseq: Option<u64>,
    server_modseq: Option<u64>,
    report: &mut FolderSyncReport,
) -> Result<()> {
    let range = format!("1:{max_known}");
    let modseq_strategy = matches!(
        report.strategy,
        SyncStrategy::Qresync | SyncStrategy::Condstore
    );
    if let (true, Some(since)) = (modseq_strategy, local_modseq) {
        if server_modseq == Some(since) {
            return Ok(());
        }
        let modifiers = if report.strategy == SyncStrategy::Qresync {
            format!("CHANGEDSINCE {since} VANISHED")
        } else {
            format!("CHANGEDSINCE {since}")
        };
        let fetched = session
            .uid_fetch(&range, "UID FLAGS MODSEQ", Some(&modifiers))
            .await?;
        let updates = flag_updates(&fetched);
        report.flag_updates += db.call(move |s| s.update_flags(folder, &updates)).await?;
        // VANISHED responses are collected as unsolicited data (step 4).
        return Ok(());
    }
    // No usable mod-sequence: all flags; the returned UIDs are the survivors.
    let fetched = session.uid_fetch(&range, "UID FLAGS", None).await?;
    let server: BTreeSet<u32> = fetched.iter().map(|f| f.uid).collect();
    let updates = flag_updates(&fetched);
    report.flag_updates += db.call(move |s| s.update_flags(folder, &updates)).await?;
    let gone: Vec<u32> = db
        .call(move |s| s.uids(folder))
        .await?
        .into_iter()
        .filter(|u| *u <= max_known && !server.contains(u))
        .collect();
    report.removed += db.call(move |s| s.remove_uids(folder, &gone)).await?;
    Ok(())
}

/// Step 3: fetches and stores messages with UIDs from `first_new`. Returns the
/// highest UID stored (0 if none).
async fn fetch_new(
    session: &mut Session,
    db: &Db,
    folder: FolderId,
    first_new: u32,
    report: &mut FolderSyncReport,
) -> Result<u32> {
    let known: BTreeSet<u32> = db
        .call(move |s| s.uids(folder))
        .await?
        .into_iter()
        .collect();
    // `n:*` always matches the highest UID, even below n: filter.
    let new_uids: Vec<u32> = session
        .uid_search(&format!("UID {first_new}:*"))
        .await?
        .into_iter()
        .filter(|u| *u >= first_new && !known.contains(u))
        .collect();
    let items = new_message_items(session.condstore());
    let mut max_uid = 0;
    for chunk in new_uids.chunks(FETCH_BATCH) {
        let fetched = session.uid_fetch(&uid_set(chunk), &items, None).await?;
        // Responses without an envelope are unsolicited flag updates.
        let (complete, other): (Vec<Fetched>, Vec<Fetched>) =
            fetched.into_iter().partition(|f| f.envelope.is_some());
        let updates = flag_updates(&other);
        if !updates.is_empty() {
            report.flag_updates += db.call(move |s| s.update_flags(folder, &updates)).await?;
        }
        let messages: Vec<NewMessage> = complete.iter().map(to_new_message).collect();
        if let Some(max) = messages.iter().map(|m| m.uid).max() {
            max_uid = max_uid.max(max);
        }
        report.new_messages += db
            .call(move |s| s.insert_messages(folder, &messages))
            .await?;
    }
    Ok(max_uid)
}

/// Step 4: applies unsolicited changes, then compares UID lists if the message count
/// does not match or a sequence-number `EXPUNGE` arrived.
async fn check_expunges(
    session: &mut Session,
    db: &Db,
    folder: FolderId,
    selected_exists: u32,
    report: &mut FolderSyncReport,
) -> Result<()> {
    let unsolicited = session.take_unsolicited();
    if !unsolicited.vanished.is_empty() {
        let vanished = unsolicited.vanished;
        report.removed += db.call(move |s| s.remove_uids(folder, &vanished)).await?;
    }
    if !unsolicited.flag_updates.is_empty() {
        let updates = flag_updates(&unsolicited.flag_updates);
        report.flag_updates += db.call(move |s| s.update_flags(folder, &updates)).await?;
    }

    let local_uids = db.call(move |s| s.uids(folder)).await?;
    let server_count = unsolicited.exists.unwrap_or(selected_exists);
    let local_count = u32::try_from(local_uids.len()).unwrap_or(u32::MAX);
    if !unsolicited.expunged && local_count == server_count {
        return Ok(());
    }
    let Some(&max_local) = local_uids.last() else {
        return Ok(());
    };
    let server: BTreeSet<u32> = session
        .uid_search(&format!("UID 1:{max_local}"))
        .await?
        .into_iter()
        .collect();
    let mut gone: Vec<u32> = local_uids
        .into_iter()
        .filter(|u| !server.contains(u))
        .collect();
    gone.extend(session.take_unsolicited().vanished);
    report.removed += db.call(move |s| s.remove_uids(folder, &gone)).await?;
    Ok(())
}
