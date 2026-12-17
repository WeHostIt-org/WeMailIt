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
//!    idempotent). The stored `UIDNEXT` is the server's own `UIDNEXT`, lowered to
//!    the first new UID that was searched for but not received, so no message is
//!    skipped and a server cannot push it beyond what it announced.
//!
//! Untrusted responses: a failed or unparseable `SEARCH`/`FETCH` fails the folder
//! sync without changing the sync state. A new message whose `BODYSTRUCTURE` is
//! nested too deeply to parse is fetched again without it (it is stored without
//! attachment information), so one such message cannot block a folder. An empty
//! `UID SEARCH` result while the server reports messages never deletes the local
//! copy. A batch of new messages for which the server returns none of the
//! requested UIDs ends step 3 (the next sync tries again from the first missing
//! UID), so a server cannot keep the sync busy with empty batches. When
//! unsolicited flag data had to be dropped (over its budget), the server's
//! `HIGHESTMODSEQ` is not recorded, so the next sync fetches all flags.
//!
//! Time budget: the sync of an account has a soft [`SyncBudget`]. Once it is used
//! up, step 3 stops between batches (the folder report says `partial`, and the
//! stored `UIDNEXT` stays at the first message not fetched) and the remaining
//! folders are deferred. Messages already stored are kept, so the next sync
//! continues where this one stopped. The engine also puts a hard timeout around the
//! whole sync.
//!
//! Message cap: an account stores at most
//! [`EngineLimits::max_messages_per_account`](crate::EngineLimits::max_messages_per_account)
//! messages. Step 3 stores new messages in UID order while there is room; the
//! rest are left for later exactly like a used-up time budget (`partial`, plus
//! `quota_reached`, and `UIDNEXT` stays at the first message not stored), so the
//! cap never breaks the expunge check or the flag ranges. Room freed by messages
//! removed on the server may only be used by the next sync (removals found by the
//! step-4 expunge check come after step 3).
//!
//! Converting fetched messages (`ENVELOPE` and header parsing) runs on the blocking
//! thread pool, not on the async workers.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::time::Duration;

use tokio::time::Instant;

use crate::engine::blocking;
use crate::error::{Error, Result};
use crate::imap::session::{uid_set, Fetched, Session};
use crate::mime::{parse_internal_date, parse_partial, parse_rfc822_date};
use crate::model::{FolderId, FolderSyncReport, MessageFlags, SyncStrategy};
use crate::store::{FolderSyncState, NewMessage};
use crate::thread::{cap_references, parse_message_ids, MAX_IN_REPLY_TO};
use crate::Db;

/// The soft time budget of one sync: checked between fetch batches and between
/// folders. At least one batch of one folder always runs, so every sync makes
/// progress.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SyncBudget {
    deadline: Instant,
}

impl SyncBudget {
    /// A budget of `duration` from now.
    pub fn new(duration: Duration) -> Self {
        let now = Instant::now();
        Self {
            deadline: now
                .checked_add(duration)
                .unwrap_or_else(|| now + Duration::from_hours(24 * 365)),
        }
    }

    /// Whether the budget is used up.
    pub fn exhausted(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

/// Number of new messages fetched per `UID FETCH`.
pub(crate) const FETCH_BATCH: usize = 200;

/// Bytes of body text fetched with each new message, for the snippet.
const SNIPPET_FETCH: u32 = 2048;

/// Bytes of the fetched header fields (`References`, `Content-Type`, …) that are
/// parsed. Longer headers are cut at a line boundary.
pub(crate) const MAX_HEADER_FIELDS_BYTES: usize = 256 * 1024;

pub(crate) fn new_message_items(condstore: bool, bodystructure: bool) -> String {
    format!(
        "UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE{}{} \
         BODY.PEEK[HEADER.FIELDS (REFERENCES CONTENT-TYPE CONTENT-TRANSFER-ENCODING)] \
         BODY.PEEK[TEXT]<0.{SNIPPET_FETCH}>",
        if bodystructure { " BODYSTRUCTURE" } else { "" },
        if condstore { " MODSEQ" } else { "" }
    )
}

/// The first [`MAX_HEADER_FIELDS_BYTES`] of `header`, cut after a line break.
fn capped_header(header: &[u8]) -> &[u8] {
    if header.len() <= MAX_HEADER_FIELDS_BYTES {
        return header;
    }
    let head = &header[..MAX_HEADER_FIELDS_BYTES];
    head.iter()
        .rposition(|&b| b == b'\n')
        .map_or(head, |end| &head[..=end])
}

/// Converts a fetched new message into the store's input type.
pub(crate) fn to_new_message(f: &Fetched) -> NewMessage {
    let env = f.envelope.clone().unwrap_or_default();
    let partial = parse_partial(
        capped_header(f.header.as_deref().unwrap_or_default()),
        f.text.as_deref().unwrap_or_default(),
    );
    let mut m = NewMessage {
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
            .and_then(|m| parse_message_ids(m, 1).into_iter().next()),
        in_reply_to: env
            .in_reply_to
            .as_deref()
            .map_or_default(|v| parse_message_ids(v, MAX_IN_REPLY_TO)),
        references: cap_references(partial.references),
        size: f.size.unwrap_or(0),
        has_attachments: f.has_attachments.unwrap_or(false),
        snippet: partial.snippet,
        has_invitation: f.has_calendar,
        attachment_names: f.attachment_names.clone(),
    };
    // U+0000 cannot be stored ([`crate::nul_text`]); cleaned here, so the store's
    // comparisons (a copy's `Message-ID`) see the text as it is stored.
    m.clean_nul();
    m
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

/// Synchronises one folder over an authenticated session. At most
/// `max_messages` messages are stored for the folder's account.
///
/// The future is boxed: it is large, and callers hold it across other awaits.
pub(crate) fn sync_folder<'a>(
    session: &'a mut Session,
    db: &'a Db,
    folder: FolderId,
    path: &'a str,
    budget: SyncBudget,
    max_messages: u64,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<FolderSyncReport>> + Send + 'a>> {
    Box::pin(sync_folder_steps(
        session,
        db,
        folder,
        path,
        budget,
        max_messages,
    ))
}

fn empty_report(folder: FolderId, strategy: SyncStrategy) -> FolderSyncReport {
    FolderSyncReport {
        folder_id: folder,
        new_messages: 0,
        flag_updates: 0,
        removed: 0,
        uidvalidity_reset: false,
        strategy,
        partial: false,
        quota_reached: false,
    }
}

async fn sync_folder_steps(
    session: &mut Session,
    db: &Db,
    folder: FolderId,
    path: &str,
    budget: SyncBudget,
    max_messages: u64,
) -> Result<FolderSyncReport> {
    let mut local = db.call(move |s| s.sync_state(folder)).await?;
    let selected = session.select(path).await?;
    let uidvalidity = selected
        .uidvalidity
        .ok_or_else(|| Error::protocol("SELECT did not report UIDVALIDITY"))?;
    // How much there is to list, for the search's "of about N" (D20).
    let exists = selected.exists;
    db.call(move |s| s.set_server_messages(folder, exists))
        .await?;

    let use_modseq = session.condstore() && selected.highestmodseq.is_some();
    let strategy = if use_modseq && session.qresync_enabled() {
        SyncStrategy::Qresync
    } else if use_modseq {
        SyncStrategy::Condstore
    } else {
        SyncStrategy::Full
    };
    let mut report = empty_report(folder, strategy);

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
            (local.highestmodseq, selected.highestmodseq),
            selected.exists,
            &mut report,
        )
        .await?;
    }

    // 3. New messages.
    let first_new = local.uidnext.unwrap_or(1).max(1);
    let mut progress = NewProgress {
        max_stored: first_new.saturating_sub(1),
        first_missing: None,
    };
    if selected.exists > 0 && selected.uidnext.is_none_or(|next| next > first_new) {
        let fetched = fetch_new(
            session,
            db,
            folder,
            first_new,
            (budget, max_messages),
            &mut report,
        )
        .await?;
        progress.max_stored = progress.max_stored.max(fetched.max_stored);
        progress.first_missing = fetched.first_missing;
    }

    // 3b. File names of messages stored before they were kept (D29), a
    //     bounded batch per sync while there is time.
    if !budget.exhausted() {
        fill_attachment_names(session, db, folder).await?;
    }

    // 4. Unsolicited changes and the expunge check.
    let flags_dropped = check_expunges(session, db, folder, selected.exists, &mut report).await?;

    // 5. Commit the new sync state. The server's UIDNEXT is authoritative; never
    //    move past a new message that was not received.
    let mut uidnext = selected
        .uidnext
        .unwrap_or_else(|| progress.max_stored.saturating_add(1));
    if let Some(missing) = progress.first_missing {
        uidnext = uidnext.min(missing);
    }
    let state = FolderSyncState {
        uidvalidity: Some(uidvalidity),
        uidnext: Some(uidnext),
        // Without all of the server's flag changes, the next sync must fetch all
        // flags instead of only the changes since this mod-sequence.
        highestmodseq: if use_modseq && !flags_dropped {
            selected.highestmodseq
        } else {
            None
        },
    };
    if flags_dropped {
        tracing::warn!(folder = %folder, "unsolicited flag data dropped; flags resync next time");
    }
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

/// Messages whose attachment file names one sync of a folder fills in.
pub(crate) const ATTACHMENT_NAMES_PER_SYNC: u32 = 200;

/// Step 3b (search.html D29): the file names of up to
/// [`ATTACHMENT_NAMES_PER_SYNC`] stored messages that have attachments but no
/// names yet (stored before the names were kept), newest first, from their
/// `BODYSTRUCTURE` only (never the files). A structure that cannot be read is
/// recorded as no names, so it is not asked for again.
async fn fill_attachment_names(session: &mut Session, db: &Db, folder: FolderId) -> Result<()> {
    let uids = db
        .call(move |s| s.uids_missing_attachment_names(folder, ATTACHMENT_NAMES_PER_SYNC))
        .await?;
    if uids.is_empty() {
        return Ok(());
    }
    let mut sorted = uids.clone();
    sorted.sort_unstable();
    let (fetched, too_deep) = session
        .uid_fetch_partial(&uid_set(&sorted), "UID BODYSTRUCTURE", None)
        .await?;
    let mut found: Vec<(u32, Vec<String>)> = fetched
        .into_iter()
        .filter(|f| sorted.binary_search(&f.uid).is_ok())
        .filter_map(|f| f.attachment_names.map(|names| (f.uid, names)))
        .collect();
    found.extend(
        too_deep
            .into_iter()
            .filter(|u| sorted.binary_search(u).is_ok())
            .map(|u| (u, Vec::new())),
    );
    found.sort_unstable_by_key(|(uid, _)| *uid);
    found.dedup_by_key(|(uid, _)| *uid);
    let filled = db
        .call(move |s| s.fill_attachment_names_by_uid(folder, &found))
        .await?;
    if filled > 0 {
        tracing::debug!(folder = %folder, filled, "attachment names filled in");
    }
    Ok(())
}

/// Step 2: flag changes (and, without mod-sequences, expunges) of messages with UIDs
/// up to `max_known`.
async fn sync_known(
    session: &mut Session,
    db: &Db,
    folder: FolderId,
    max_known: u32,
    (local_modseq, server_modseq): (Option<u64>, Option<u64>),
    server_exists: u32,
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
    if server.is_empty() && server_exists > 0 {
        // Possibly a broken answer: leave removals to the expunge check (step 4),
        // which compares UID lists after the new messages are known.
        return Ok(());
    }
    let gone: Vec<u32> = db
        .call(move |s| s.uids(folder))
        .await?
        .into_iter()
        .filter(|u| *u <= max_known && !server.contains(u))
        .collect();
    report.removed += db.call(move |s| s.remove_uids(folder, &gone)).await?;
    Ok(())
}

/// What step 3 stored.
struct NewProgress {
    /// Highest UID stored (0 if none).
    max_stored: u32,
    /// Lowest new UID the search found but that was not stored (not returned by
    /// the fetch, not fetched for lack of time, or over the message limit).
    first_missing: Option<u32>,
}

impl NewProgress {
    fn missing(&mut self, uid: u32) {
        self.first_missing = Some(self.first_missing.map_or(uid, |m| m.min(uid)));
    }
}

/// Step 3: fetches and stores messages with UIDs from `first_new`, while the
/// account has room for them (`max_messages`).
#[allow(clippy::too_many_lines)] // one pass: known copies refreshed, then new messages
async fn fetch_new(
    session: &mut Session,
    db: &Db,
    folder: FolderId,
    first_new: u32,
    (budget, max_messages): (SyncBudget, u64),
    report: &mut FolderSyncReport,
) -> Result<NewProgress> {
    let known: BTreeSet<u32> = db
        .call(move |s| s.uids(folder))
        .await?
        .into_iter()
        .collect();
    // `n:*` always matches the highest UID, even below n: filter.
    let found: Vec<u32> = session
        .uid_search(&format!("UID {first_new}:*"))
        .await?
        .into_iter()
        .filter(|u| *u >= first_new)
        .collect();
    // Stored at or above the last sync's UIDNEXT but not on the server: a copy a
    // mail action stored under a UID the server reported, which is not there (or
    // no longer). An empty answer is not trusted (`n:*` always matches the
    // highest UID of a non-empty mailbox).
    if !found.is_empty() {
        let on_server: BTreeSet<u32> = found.iter().copied().collect();
        let ghosts: Vec<u32> = known
            .range(first_new..)
            .copied()
            .filter(|u| !on_server.contains(u))
            .collect();
        if !ghosts.is_empty() {
            report.removed += db.call(move |s| s.remove_uids(folder, &ghosts)).await?;
        }
    }
    let (refresh, mut new_uids): (Vec<u32>, Vec<u32>) =
        found.into_iter().partition(|u| known.contains(u));
    // Already stored above the last sync's UIDNEXT: messages a mail action moved
    // here (stored under the UIDs the server reported). Their envelope is fetched
    // again: one that does not match the stored row (another message, despite
    // the server's COPYUID) is replaced by the server's message; otherwise only
    // its flags may have changed.
    let check_items = if session.condstore() {
        "UID FLAGS MODSEQ INTERNALDATE RFC822.SIZE ENVELOPE"
    } else {
        "UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE"
    };
    let mut verified = 0u32;
    for chunk in refresh.chunks(FETCH_BATCH) {
        let fetched = session
            .uid_fetch(&uid_set(chunk), check_items, None)
            .await?;
        let updates = flag_updates(&fetched);
        let described: Vec<NewMessage> = fetched
            .iter()
            .filter(|f| f.envelope.is_some())
            .map(to_new_message)
            .collect();
        let (changed, replace) = db
            .call(move |s| {
                let replace = s.mismatched_copies(folder, &described)?;
                s.remove_uids_to_fetch_again(folder, &replace)?;
                Ok((s.update_flags(folder, &updates)?, replace))
            })
            .await?;
        report.flag_updates += changed;
        if !replace.is_empty() {
            tracing::warn!(
                folder = %folder,
                count = replace.len(),
                "stored copies did not match the server's messages; fetching them again"
            );
        }
        verified = chunk
            .iter()
            .rev()
            .copied()
            .find(|u| !replace.contains(u))
            .map_or(verified, |u| verified.max(u));
        new_uids.extend(replace);
    }
    new_uids.sort_unstable();
    let items = new_message_items(session.condstore(), true);
    let mut progress = NewProgress {
        max_stored: verified,
        first_missing: None,
    };
    for (batch, chunk) in new_uids.chunks(FETCH_BATCH).enumerate() {
        if batch > 0 && budget.exhausted() {
            // Out of time: the next sync continues from here.
            progress.missing(chunk[0]);
            report.partial = true;
            break;
        }
        // Do not download what cannot be stored.
        let room = db
            .call(move |s| s.message_room(folder, max_messages))
            .await?;
        let take = usize::try_from(room).unwrap_or(usize::MAX).min(chunk.len());
        let (chunk, over) = chunk.split_at(take);
        if let Some(&first_over) = over.first() {
            progress.missing(first_over);
            report.partial = true;
            report.quota_reached = true;
        }
        if chunk.is_empty() {
            break;
        }
        let (mut fetched, mut too_deep) = session
            .uid_fetch_partial(&uid_set(chunk), &items, None)
            .await?;
        if !too_deep.is_empty() {
            tracing::warn!(
                folder = %folder,
                count = too_deep.len(),
                "message structure nested too deeply; fetching without BODYSTRUCTURE"
            );
            too_deep.sort_unstable();
            too_deep.dedup();
            let fallback = new_message_items(session.condstore(), false);
            fetched.extend(
                session
                    .uid_fetch(&uid_set(&too_deep), &fallback, None)
                    .await?,
            );
        }
        // Responses without an envelope are unsolicited flag updates.
        let (complete, other): (Vec<Fetched>, Vec<Fetched>) =
            fetched.into_iter().partition(|f| f.envelope.is_some());
        let updates = flag_updates(&other);
        if !updates.is_empty() {
            report.flag_updates += db.call(move |s| s.update_flags(folder, &updates)).await?;
        }
        // Parsing envelopes and headers is CPU work: keep it off the async workers.
        let messages: Vec<NewMessage> =
            blocking(move || Ok(complete.iter().map(to_new_message).collect())).await?;
        let received: BTreeSet<u32> = messages.iter().map(|m| m.uid).collect();
        if let Some(&max) = received.last() {
            progress.max_stored = progress.max_stored.max(max);
        }
        if let Some(gap) = chunk.iter().copied().find(|u| !received.contains(u)) {
            progress.missing(gap);
        }
        let none_received = received.is_empty();
        let (stored, unstored) = db
            .call(move |s| s.insert_messages_capped(folder, &messages, max_messages))
            .await?;
        report.new_messages += stored;
        if let Some(uid) = unstored {
            // Another folder's sync filled the account meanwhile.
            progress.missing(uid);
            report.partial = true;
            report.quota_reached = true;
        }
        if report.quota_reached {
            tracing::info!(folder = %folder, "message limit of the account reached");
            break;
        }
        if none_received {
            // The server answered a batch with none of the requested messages:
            // do not keep asking for more batches in this sync.
            tracing::warn!(
                folder = %folder,
                "the server returned none of the requested new messages; stopping"
            );
            report.partial = true;
            break;
        }
    }
    Ok(progress)
}

/// The UIDs of `uids` (ascending) that lie in one of `ranges`.
fn uids_in_ranges(uids: &[u32], ranges: &[RangeInclusive<u32>]) -> Vec<u32> {
    let mut sorted: Vec<(u32, u32)> = ranges.iter().map(|r| (*r.start(), *r.end())).collect();
    sorted.sort_unstable();
    // Merge overlapping ranges so a binary search on the start finds the only
    // candidate.
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(sorted.len());
    for (start, end) in sorted {
        match merged.last_mut() {
            Some(last) if start <= last.1.saturating_add(1) => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    uids.iter()
        .copied()
        .filter(|&uid| {
            let i = merged.partition_point(|&(start, _)| start <= uid);
            i > 0 && uid <= merged[i - 1].1
        })
        .collect()
}

/// Step 4: applies unsolicited changes, then compares UID lists if the message count
/// does not match or a sequence-number `EXPUNGE` arrived. Returns whether
/// unsolicited flag data was dropped (see [`crate::imap::session::Unsolicited`]).
async fn check_expunges(
    session: &mut Session,
    db: &Db,
    folder: FolderId,
    selected_exists: u32,
    report: &mut FolderSyncReport,
) -> Result<bool> {
    let unsolicited = session.take_unsolicited();
    let flags_dropped = unsolicited.flags_dropped;
    if !unsolicited.vanished.is_empty() {
        let local_uids = db.call(move |s| s.uids(folder)).await?;
        let vanished = uids_in_ranges(&local_uids, &unsolicited.vanished);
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
        return Ok(flags_dropped);
    }
    let Some(&max_local) = local_uids.last() else {
        return Ok(flags_dropped);
    };
    let server: BTreeSet<u32> = session
        .uid_search(&format!("UID 1:{max_local}"))
        .await?
        .into_iter()
        .collect();
    if server.is_empty() && server_count > 0 {
        // An empty answer for a non-empty mailbox is not trusted to wipe the folder.
        return Err(Error::protocol(format!(
            "the server reports {server_count} message(s) but UID SEARCH found none; \
             local messages were kept"
        )));
    }
    let late = session.take_unsolicited();
    let later = uids_in_ranges(&local_uids, &late.vanished);
    let mut gone: Vec<u32> = local_uids
        .into_iter()
        .filter(|u| !server.contains(u))
        .collect();
    gone.extend(later);
    report.removed += db.call(move |s| s.remove_uids(folder, &gone)).await?;
    if !late.flag_updates.is_empty() {
        let updates = flag_updates(&late.flag_updates);
        report.flag_updates += db.call(move |s| s.update_flags(folder, &updates)).await?;
    }
    Ok(flags_dropped || late.flags_dropped)
}
