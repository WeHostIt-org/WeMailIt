//! Drafts, round two (`design/mockups/drafts.html`, views 3 and 7): choosing
//! which copy to keep when a draft changed elsewhere, and Save To Sent for a
//! draft kept as the person's copy of a sent message.
//!
//! ## Choosing a copy ([`Scope::choose_draft_copy`])
//!
//! A save that finds the draft changed elsewhere keeps both copies and saves
//! this one as a separate draft (round one, [`DraftNote::NewerCopyElsewhere`]).
//! The person then keeps both, or keeps one: **the copy not kept goes to
//! Trash** (`UID MOVE`, or the move of the mail actions without `MOVE`), never
//! removed for good; Undo moves it back like any message in Trash. The copies
//! of the other draft that this composer saved before the conflict (older than
//! the other copy, recorded here as WeMailIt's own) go to Trash with it, so
//! one draft is left.
//!
//! The choice names this composer's copy (its last save, with its draft id)
//! and the other copy, as the person compared them. Under the account's sync
//! lock, in one IMAP session and **right before the move**, the fence
//! ([`Scope::choice_fence`]) checks on the server that both are still those
//! messages (same UID, `Message-ID`, draft id and `RFC822.SIZE` as stored), and
//! that neither draft has a newer copy (a higher UID with the same draft id).
//! Otherwise nothing is moved: the answer is [`ChoiceOutcome::ChangedAgain`],
//! with the other draft's newest copy (after reading the folder again) to
//! compare anew.
//!
//! ## Save To Sent ([`Scope::save_draft_to_sent`])
//!
//! When the copy in Sent of a sent message could not be saved, its draft stays
//! ("Sent · Kept Here") and the message as it was sent is kept in the store
//! (`draft_sent_copies`). Save To Sent appends exactly those bytes to Sent
//! (`\Seen`), unless Sent already holds a message with that `Message-ID` (a
//! retry after an answer that was lost); only once the copy is in Sent does
//! the draft leave Drafts, through the same retirement as after a send (the
//! second of the two permanent removals, fenced as there). A save that fails
//! leaves the draft and the kept message as they are. Each Save To Sent
//! carries an idempotency key, recorded like a send's: a repeat answers the
//! first outcome and never appends again.
//!
//! A draft copy sent twice without a Sent copy keeps both messages, and Save
//! To Sent saves each (oldest first) before the draft goes. Kept messages are
//! dropped when their draft copy leaves its Drafts folder by any path (moved,
//! removed elsewhere, replaced, forgotten), after 30 days, and beyond 20 or
//! 64 MiB per account (`store/drafts.rs`): the draft then stays, without
//! Save To Sent. A message in Sent marked `\Deleted` does not count as saved
//! there.

use serde::{Deserialize, Serialize};

use super::{DraftRemoval, SaveClaim};
use crate::compose::Composed;
use crate::engine::{message_not_found, timed_out, IdempotencyKey, InFlight, Scope};
use crate::error::{Error, Result};
use crate::imap::conn::TaggedStatus;
use crate::imap::session::{is_draft_id, DraftMarks, Session};
use crate::model::{ActionOutcome, DraftSentState, FolderId, FolderRole, MessageId};
use crate::store::{CopyState, SendKeyState};
use crate::sync::{sync_folder, SyncBudget};

/// Which copy the person keeps ([`DraftChoice::keep`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftKeep {
    /// Keep My Copy: the other copy goes to Trash.
    Mine,
    /// Use The Other Copy: this composer's copy goes to Trash.
    Other,
}

/// A choice between two copies of a draft changed elsewhere
/// ([`OwnerHandle::choose_draft_copy`](crate::OwnerHandle::choose_draft_copy)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftChoice {
    /// This composer's copy: its last save ([`DraftSaved::message_id`](super::DraftSaved::message_id)).
    pub mine: MessageId,
    /// Its draft id ([`DraftSaved::draft_id`](super::DraftSaved::draft_id)).
    pub draft_id: String,
    /// The other copy, as compared ([`DraftSaved::other_copy`](super::DraftSaved::other_copy)).
    pub other: MessageId,
    /// Which one to keep.
    pub keep: DraftKeep,
}

/// What became of a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ChoiceOutcome {
    /// Done: the copy not kept is in Trash.
    Done,
    /// A copy changed again (or is gone) while the person chose: nothing was
    /// moved. Compare again with [`DraftChosen::other_copy`].
    ChangedAgain,
}

/// A copy moved to Trash by a choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrashedCopy {
    /// The copy, as it was in Drafts.
    pub message: MessageId,
    /// The copy in Trash, when the server named it: move it back for Undo.
    pub in_trash: Option<MessageId>,
}

/// The outcome of [`OwnerHandle::choose_draft_copy`](crate::OwnerHandle::choose_draft_copy).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DraftChosen {
    /// Done, or changed again.
    pub outcome: ChoiceOutcome,
    /// With [`ChoiceOutcome::Done`]: the copy kept, in Drafts.
    pub kept: Option<MessageId>,
    /// The Drafts folder.
    pub drafts_folder: FolderId,
    /// With [`ChoiceOutcome::Done`]: the Trash folder.
    pub trash_folder: Option<FolderId>,
    /// With [`ChoiceOutcome::Done`]: what was moved to Trash, the copy not
    /// kept first.
    pub trashed: Vec<TrashedCopy>,
    /// With [`ChoiceOutcome::ChangedAgain`]: the other draft's newest copy now
    /// (`None`: it is no longer in Drafts).
    pub other_copy: Option<MessageId>,
}

/// The outcome of [`OwnerHandle::save_draft_to_sent`](crate::OwnerHandle::save_draft_to_sent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedToSent {
    /// The Sent folder.
    pub sent_folder: FolderId,
    /// The copy in Sent, when it is stored here.
    pub sent_message: Option<MessageId>,
    /// Sent already held it (an earlier try got there): nothing was appended.
    pub already_saved: bool,
    /// What became of the draft.
    pub draft: DraftRemoval,
    /// A repeat with the same idempotency key: this is the first answer.
    #[serde(default)]
    pub replayed: bool,
}

/// The copies a choice moves to Trash, checked by the fence.
struct Fenced {
    /// `(message, UID)`: the copy not kept first.
    trash: Vec<(MessageId, u32)>,
}

/// What the fence found.
enum FenceAnswer {
    Ok(Fenced),
    /// Changed again: the other draft's id when it has one.
    Changed(Option<String>),
}

/// The exact copies of draft `id` among `marks`.
fn of_draft<'a>(
    marks: &'a [(u32, DraftMarks)],
    id: &'a str,
) -> impl Iterator<Item = &'a (u32, DraftMarks)> + 'a {
    marks
        .iter()
        .filter(move |(_, m)| m.draft_id.as_deref() == Some(id))
}

impl DraftChosen {
    /// Nothing was moved: a copy changed again (or is gone); `other_copy` to
    /// compare anew.
    fn changed_again(drafts_folder: FolderId, other_copy: Option<MessageId>) -> Self {
        Self {
            outcome: ChoiceOutcome::ChangedAgain,
            kept: None,
            drafts_folder,
            trash_folder: None,
            trashed: Vec::new(),
            other_copy,
        }
    }
}

/// Whether the copy with `m` is one this engine already replaced or set to go.
fn replaced(m: &DraftMarks, rows: &[crate::store::DraftCopy]) -> bool {
    rows.iter().any(|r| {
        m.message_id.as_deref() == Some(r.message_id.as_str())
            && (r.remove || r.state == CopyState::Superseded)
    })
}

/// What the move of a choice did with each copy (`ids`, the copy not kept
/// first): moved ones are listed; the copy not kept must have moved.
fn trashed_copies(
    results: &[crate::model::ActionResult],
    ids: &[MessageId],
) -> Result<Vec<TrashedCopy>> {
    let not_moved = || {
        Error::Refused(
            "The copy could not be moved to Trash. Both copies are kept; \
             sync the account and try again."
                .into(),
        )
    };
    let mut trashed = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let Some(result) = results.iter().find(|r| r.message == *id) else {
            // The copy not kept must have an outcome: never a "done" that
            // names nothing.
            if i == 0 {
                return Err(not_moved());
            }
            continue;
        };
        match result.outcome {
            ActionOutcome::Done => trashed.push(TrashedCopy {
                message: *id,
                in_trash: result.moved_to,
            }),
            // Gone meanwhile: no longer in Drafts either.
            ActionOutcome::Gone => {}
            _ if i == 0 => return Err(not_moved()),
            // An older copy of the other draft that stays: listed.
            _ => {}
        }
    }
    Ok(trashed)
}

/// The key a Save To Sent of the draft `copy` is recorded under: `/` never
/// appears in a client's key, so it never meets a send's.
fn sent_copy_key(copy: MessageId, key: &IdempotencyKey) -> String {
    format!("save-to-sent/{}/{}", copy.0, key.as_str())
}

/// Save To Sent of a draft with no kept sent message.
fn nothing_waiting() -> Error {
    Error::Refused(
        "This draft has no copy waiting to be saved to Sent. It was saved there already, \
         or it was not sent from here."
            .into(),
    )
}

/// A recorded Save To Sent, answered again.
fn replayed(report_json: &str) -> Result<SavedToSent> {
    let mut saved: SavedToSent = serde_json::from_str(report_json)
        .map_err(|e| Error::Internal(format!("stored Save To Sent: {e}")))?;
    saved.replayed = true;
    Ok(saved)
}

impl Scope {
    // ------------------------------------------------------- choosing a copy

    /// The two copies a choice is between, checked in the store; `Err` of the
    /// inner result: nothing to choose against (answered as is).
    async fn choice_bases(
        &self,
        choice: &DraftChoice,
    ) -> Result<std::result::Result<(super::Base, super::Base), DraftChosen>> {
        if !is_draft_id(&choice.draft_id) {
            return Err(Error::InvalidAction {
                field: "draft_id",
                reason: "This is not a WeMailIt draft id.".into(),
            });
        }
        if choice.mine == choice.other {
            return Err(Error::InvalidAction {
                field: "other_copy",
                reason: "The other copy must be another message.".into(),
            });
        }
        // Both this owner's, in the same Drafts folder; this composer's copy
        // written here as that draft.
        let mine = self
            .find_base(choice.mine, Some(&choice.draft_id))
            .await?
            .filter(|b| b.ours.is_some())
            .ok_or_else(|| message_not_found(choice.mine))?;
        // The other copy no longer stored in this Drafts folder (removed
        // there meanwhile, or never one of this owner's: the same answer
        // either way): nothing to choose against, nothing moved.
        let Some(other) = self
            .find_base(choice.other, None)
            .await?
            .filter(|b| b.account == mine.account && b.folder == mine.folder)
        else {
            return Ok(Err(DraftChosen::changed_again(mine.folder, None)));
        };
        let (Some(_), Some(_)) = (&mine.message_id_header, &other.message_id_header) else {
            return Err(Error::Refused(
                "These copies cannot be told apart on the mail server; both are kept.".into(),
            ));
        };
        Ok(Ok((mine, other)))
    }

    pub(crate) async fn choose_draft_copy(&self, choice: DraftChoice) -> Result<DraftChosen> {
        let (mine, other) = match self.choice_bases(&choice).await? {
            Ok(bases) => bases,
            Err(answer) => return Ok(answer),
        };
        let place = self
            .find_drafts_folder(mine.account)
            .await?
            .ok_or(Error::DraftsFolderMissing)?;
        // The fence selects the folder the copies were checked in, or none:
        // the Drafts folder choice changed meanwhile.
        if place.folder.id != mine.folder {
            return Ok(DraftChosen::changed_again(mine.folder, None));
        }
        // No save of this composer's draft meanwhile. Held by the detached
        // work itself, so it lasts as long as the move whatever the caller
        // does with this future.
        let claim = SaveClaim::take(&self.engine.inner, &self.owner, &choice.draft_id)?;
        let (mine_size, other_size) = (
            self.message(choice.mine).await?.size,
            self.message(choice.other).await?.size,
        );
        let account = mine.account;
        let drafts_folder = mine.folder;
        let keep = choice.keep;
        let draft_id = choice.draft_id.clone();
        self.run_detached(account, move |scope, access| async move {
            let _claim = claim;
            let limit = scope.inner().limits.action_timeout;
            let checked = tokio::time::timeout(limit, async {
                let mut session = scope.login(&access.account).await?;
                let fenced = scope
                    .choice_fence(
                        &mut session,
                        &place.path,
                        [(&mine, mine_size), (&other, other_size)],
                        &draft_id,
                        keep,
                    )
                    .await;
                match fenced {
                    Ok(answer) => Ok((session, answer)),
                    Err(err) => {
                        session.logout().await;
                        Err(err)
                    }
                }
            })
            .await
            .map_err(|_| timed_out())?;
            let (mut session, answer) = checked?;
            let fenced = match answer {
                FenceAnswer::Ok(fenced) => fenced,
                FenceAnswer::Changed(other_id) => {
                    // Under the action's time limit too: out of time, the
                    // answer names no copy (the client reads Drafts again).
                    let newest = tokio::time::timeout(
                        limit,
                        scope.newest_copy(&mut session, drafts_folder, &place.path, other_id),
                    )
                    .await
                    .ok()
                    .flatten();
                    session.logout().await;
                    return Ok(DraftChosen::changed_again(drafts_folder, newest));
                }
            };
            let ids: Vec<MessageId> = fenced.trash.iter().map(|(id, _)| *id).collect();
            let plan = match scope.trash_plan(drafts_folder, ids.clone()).await {
                Ok(plan) => plan,
                Err(err) => {
                    session.logout().await;
                    return Err(err);
                }
            };
            // The store must name exactly the copies the fence checked.
            let mut planned = plan.targets();
            planned.sort_unstable();
            let mut checked_uids = fenced.trash.clone();
            checked_uids.sort_unstable();
            if planned != checked_uids {
                session.logout().await;
                return Ok(DraftChosen::changed_again(
                    drafts_folder,
                    Some(other.message),
                ));
            }
            let report = scope.trash_in(&access.account, &plan, session).await?;
            drop(access);
            let trashed = trashed_copies(&report.results, &ids)?;
            scope.note_change(account);
            Ok(DraftChosen {
                outcome: ChoiceOutcome::Done,
                kept: Some(match keep {
                    DraftKeep::Mine => choice.mine,
                    DraftKeep::Other => choice.other,
                }),
                drafts_folder,
                trash_folder: Some(plan.trash()),
                trashed,
                other_copy: None,
            })
        })
        .await
    }

    /// **The fence of a choice**: in `session`, with the Drafts folder
    /// `path` selected afresh, whether this composer's copy and the other copy
    /// (`[mine, other]` with their stored sizes) are still those messages and
    /// neither draft has a newer copy. Returns the copies to move: the one not
    /// kept first, then the other draft's older copies this engine wrote.
    async fn choice_fence(
        &self,
        session: &mut Session,
        path: &str,
        copies: [(&super::Base, u32); 2],
        draft_id: &str,
        keep: DraftKeep,
    ) -> Result<FenceAnswer> {
        let [(mine, mine_size), (other, other_size)] = copies;
        session.enable_qresync().await?;
        let selected = session.select(path).await?;
        if selected.read_only {
            return Err(Error::Refused(
                "The Drafts folder is read-only on the mail server.".into(),
            ));
        }
        if selected.uidvalidity.is_none()
            || selected.uidvalidity != mine.uidvalidity
            || selected.uidvalidity != other.uidvalidity
        {
            return Ok(FenceAnswer::Changed(None));
        }
        let mut uids = [mine.uid, other.uid];
        uids.sort_unstable();
        let marks = session.draft_marks(&uids).await?;
        let at = |uid: u32| marks.iter().find(|(u, _)| *u == uid).map(|(_, m)| m);
        let same = |m: Option<&DraftMarks>, base: &super::Base, size: u32| {
            m.is_some_and(|m| {
                m.message_id.is_some()
                    && m.message_id == base.message_id_header
                    && m.size.is_none_or(|s| s == u64::from(size))
            })
        };
        // The other draft's id: from the server, else (the copy is gone) as
        // recorded when this engine wrote it.
        let other_id = at(other.uid)
            .and_then(|m| m.draft_id.clone())
            .or_else(|| other.ours.as_ref().map(|r| r.draft_id.clone()));
        if !same(at(mine.uid), mine, mine_size)
            || at(mine.uid).and_then(|m| m.draft_id.as_deref()) != Some(draft_id)
            || !same(at(other.uid), other, other_size)
        {
            return Ok(FenceAnswer::Changed(other_id));
        }
        // A newer copy of this composer's draft (another tab went on from it).
        let (found, rows) = self
            .copies_of_draft(session, mine.account, draft_id)
            .await?;
        if of_draft(&found, draft_id)
            .any(|(uid, m)| *uid > mine.uid && *uid != other.uid && !replaced(m, &rows))
        {
            return Ok(FenceAnswer::Changed(other_id));
        }
        let discarded = match keep {
            DraftKeep::Mine => (other.message, other.uid),
            DraftKeep::Other => (mine.message, mine.uid),
        };
        let mut trash = vec![discarded];
        // The other draft: no newer copy than the one compared; its older
        // copies this engine wrote (this composer's saves before the conflict)
        // go too.
        if let Some(other_draft) = other_id.clone().filter(|id| id != draft_id) {
            let other_draft = other_draft.as_str();
            let (found, rows) = self
                .copies_of_draft(session, mine.account, other_draft)
                .await?;
            for (uid, m) in of_draft(&found, other_draft) {
                if *uid == other.uid || replaced(m, &rows) {
                    continue;
                }
                if *uid > other.uid {
                    return Ok(FenceAnswer::Changed(other_id));
                }
                let ours = rows.iter().any(|r| {
                    m.message_id.as_deref() == Some(r.message_id.as_str())
                        && r.state == CopyState::Live
                        && r.folder_path == path
                });
                if !ours {
                    // Another program's or device's older copy: left alone.
                    continue;
                }
                let Some(header) = m.message_id.clone() else {
                    continue;
                };
                let folder = mine.folder;
                let id = self
                    .db()
                    .read(move |s| s.message_by_header(folder, &header))
                    .await?;
                match id {
                    Some(id) => trash.push((id, *uid)),
                    // Not stored here yet: the store is behind the server.
                    None => return Ok(FenceAnswer::Changed(other_id)),
                }
            }
        }
        Ok(FenceAnswer::Ok(Fenced { trash }))
    }

    /// The copies of the draft `draft_id` in the selected folder, with their
    /// marks, and the copies of it this engine recorded.
    async fn copies_of_draft(
        &self,
        session: &mut Session,
        account: crate::model::AccountId,
        draft_id: &str,
    ) -> Result<(Vec<(u32, DraftMarks)>, Vec<crate::store::DraftCopy>)> {
        let found = session.search_draft_id(draft_id).await?;
        let found = if found.is_empty() {
            Vec::new()
        } else {
            session.draft_marks(&found).await?
        };
        let id = draft_id.to_owned();
        let rows = self
            .db()
            .read(move |s| s.draft_copies(account, &id))
            .await?;
        Ok((found, rows))
    }

    /// After a choice found a copy changed again: reads the Drafts folder
    /// again and names the newest copy of the other draft `draft_id`
    /// (`None`: none is there, or it has no draft id).
    async fn newest_copy(
        &self,
        session: &mut Session,
        folder: FolderId,
        path: &str,
        draft_id: Option<String>,
    ) -> Option<MessageId> {
        let limits = &self.inner().limits;
        let synced = sync_folder(
            session,
            self.db(),
            folder,
            path,
            SyncBudget::new(limits.sync_budget),
            limits.max_messages_per_account,
        )
        .await;
        if let Err(err) = synced {
            tracing::warn!(
                owner = %self.owner,
                folder = %folder,
                code = self.client_error(&err).code.as_str(),
                "reading the Drafts folder again after a choice failed"
            );
        }
        let draft_id = draft_id?;
        let found = session.search_draft_id(&draft_id).await.ok()?;
        if found.is_empty() {
            return None;
        }
        let marks = session.draft_marks(&found).await.ok()?;
        let header = of_draft(&marks, &draft_id)
            .filter(|(_, m)| !m.deleted)
            .max_by_key(|(uid, _)| *uid)
            .and_then(|(_, m)| m.message_id.clone())?;
        self.db()
            .read(move |s| s.message_by_header(folder, &header))
            .await
            .ok()
            .flatten()
    }

    // ----------------------------------------------------------- Save To Sent

    pub(crate) async fn save_draft_to_sent(
        &self,
        copy: MessageId,
        key: IdempotencyKey,
    ) -> Result<SavedToSent> {
        let stored_key = sent_copy_key(copy, &key);
        let base = match self.draft_base(copy).await {
            Ok(base) => base,
            // The draft left Drafts: a repeat of a Save To Sent that removed
            // it answers its first outcome.
            Err(err @ Error::NotFound { .. }) => {
                return match self.recorded_save_to_sent(&stored_key).await? {
                    Some(saved) => Ok(saved),
                    None => Err(err),
                };
            }
            Err(err) => return Err(err),
        };
        let account = base.account;
        // A repeat, or one still running: the recorded answer, never a second
        // copy.
        let claim = {
            let entry = (account, stored_key.clone());
            let mut set = self
                .inner()
                .sends_in_flight
                .lock()
                .map_err(|_| Error::Internal("send key set poisoned".into()))?;
            if !set.insert(entry.clone()) {
                return Err(Error::Busy(
                    "This draft is being saved to Sent; try again in a moment".into(),
                ));
            }
            InFlight {
                inner: self.engine.inner.clone(),
                entry,
            }
        };
        let limits = &self.inner().limits;
        let retention = i64::try_from(limits.send_key_retention.as_secs()).unwrap_or(i64::MAX);
        let max_keys = limits.max_send_keys_per_account;
        let k = stored_key.clone();
        let state = self
            .db()
            .call(move |s| s.send_key_begin(account, &k, retention, max_keys))
            .await?;
        match state {
            SendKeyState::New => {}
            SendKeyState::Sent { report_json, .. } => return replayed(&report_json),
            SendKeyState::Pending | SendKeyState::Unknown => {
                // An earlier try was stopped part-way: start afresh. Sent is
                // searched for the message first, so it is never there twice.
                tracing::info!(owner = %self.owner, "an earlier Save To Sent was interrupted");
            }
        }
        let result = self.save_to_sent_once(copy, &base).await;
        let k = stored_key.clone();
        let recorded = match &result {
            Ok(saved) => match serde_json::to_string(saved) {
                Ok(json) => {
                    self.db()
                        .call(move |s| s.send_key_finish(account, &k, Some(&json)))
                        .await
                }
                Err(e) => Err(Error::Internal(format!("encoding Save To Sent: {e}"))),
            },
            // Nothing done that a retry would repeat: a retry tries again.
            Err(_) => {
                self.db()
                    .call(move |s| s.send_key_forget(account, &k))
                    .await
            }
        };
        if let Err(err) = recorded {
            tracing::warn!(owner = %self.owner, error = %err, "recording a Save To Sent failed");
        }
        drop(claim);
        result
    }

    /// The first outcome of a completed Save To Sent recorded under
    /// `stored_key` in any of this owner's accounts.
    async fn recorded_save_to_sent(&self, stored_key: &str) -> Result<Option<SavedToSent>> {
        let retention =
            i64::try_from(self.inner().limits.send_key_retention.as_secs()).unwrap_or(i64::MAX);
        for account in self.accounts().await? {
            let (id, k) = (account.id, stored_key.to_owned());
            let report = self
                .db()
                .read(move |s| s.send_key_report(id, &k, retention))
                .await?;
            if let Some(json) = report {
                return replayed(&json).map(Some);
            }
        }
        Ok(None)
    }

    /// One Save To Sent of the draft `copy` (see the module docs).
    async fn save_to_sent_once(&self, copy: MessageId, base: &super::Base) -> Result<SavedToSent> {
        let Some(row) = base.ours.clone() else {
            return Err(nothing_waiting());
        };
        if !row.sent {
            return Err(nothing_waiting());
        }
        let account = base.account;
        let draft_header = row.message_id.clone();
        // Usually one; a draft copy sent twice without a Sent copy has two.
        let waiting = {
            let h = draft_header.clone();
            self.db()
                .read(move |s| s.sent_copies_waiting(account, &h))
                .await?
        };
        if waiting.is_empty() {
            return Err(nothing_waiting());
        }
        // One at a time per draft, also against a save of it; held by the
        // detached work itself, so it lasts as long as that work.
        let claim = SaveClaim::take(&self.engine.inner, &self.owner, &row.draft_id)?;
        self.run_detached(account, move |scope, access| async move {
            let _claim = claim;
            let limit = scope.inner().limits.action_timeout;
            let mut session = tokio::time::timeout(limit, scope.login(&access.account))
                .await
                .map_err(|_| timed_out())??;
            // Each kept message in Sent, oldest first; each one's bytes go
            // as soon as it is there (a retry after a failure part-way does
            // not save it again).
            let saved = tokio::time::timeout(
                limit,
                scope.sent_copies_now(&mut session, account, &draft_header, waiting),
            )
            .await
            .map_err(|_| timed_out());
            let (sent_folder, sent_message, already) = match saved {
                Ok(Ok(Some(found))) => found,
                Ok(Ok(None)) => {
                    session.logout().await;
                    return Err(nothing_waiting());
                }
                Ok(Err(err)) | Err(err) => {
                    session.logout().await;
                    return Err(err);
                }
            };
            // Every copy is in Sent: now the draft.
            let flag_limit = scope.inner().limits.flag_action_timeout;
            let retired = tokio::time::timeout(
                flag_limit,
                // A draft that stays is listed as in Sent, not kept here.
                scope.retire_sent_as(&mut session, account, copy, DraftSentState::InSent),
            )
            .await;
            session.logout().await;
            let draft = if let Ok(removal) = retired {
                removal
            } else if scope.removal_marked(copy).await {
                scope.mark_sent_draft(copy, DraftSentState::Removing).await;
                DraftRemoval::Removing
            } else {
                scope.mark_sent_draft(copy, DraftSentState::InSent).await;
                DraftRemoval::NotRemoved
            };
            drop(access);
            scope.note_change(account);
            Ok(SavedToSent {
                sent_folder,
                sent_message,
                already_saved: already,
                draft,
                replayed: false,
            })
        })
        .await
    }

    /// Puts each kept message of the draft copy `draft_header` (`waiting`, by
    /// `Message-ID`, oldest first) in Sent with [`Self::sent_copy_now`], and
    /// drops each one's kept bytes once it is there. Answers the Sent folder
    /// and the last copy, and whether Sent held every one already; `None`:
    /// none was still kept.
    async fn sent_copies_now(
        &self,
        session: &mut Session,
        account: crate::model::AccountId,
        draft_header: &str,
        waiting: Vec<String>,
    ) -> Result<Option<(FolderId, Option<MessageId>, bool)>> {
        let mut last = None;
        let mut all_there = true;
        for sent_id in waiting {
            let raw = {
                let (h, id) = (draft_header.to_owned(), sent_id.clone());
                self.db()
                    .read(move |s| s.sent_copy_raw(account, &h, &id))
                    .await?
            };
            // Dropped meanwhile (an age or size limit): nothing to save.
            let Some(raw) = raw else { continue };
            let composed = Composed {
                message_id: sent_id.clone(),
                envelope_from: String::new(),
                recipients: Vec::new(),
                raw: Vec::new(),
                sent_copy: raw,
                smtputf8: false,
            };
            let (folder, message, there) = self.sent_copy_now(session, account, &composed).await?;
            // This one is in Sent: its kept bytes go.
            let h = draft_header.to_owned();
            if let Err(err) = self
                .db()
                .call(move |s| s.drop_sent_copy(account, &h, &sent_id))
                .await
            {
                tracing::warn!(owner = %self.owner, error = %err, "dropping a kept sent message failed");
            }
            all_there &= there;
            last = Some((folder, message));
        }
        Ok(last.map(|(folder, message)| (folder, message, all_there)))
    }

    /// Puts `composed` in the Sent folder of `account` now, unless a message
    /// with its `Message-ID` is there (and not marked `\Deleted`, which
    /// another client may expunge at any time): the Sent folder, the copy
    /// (when stored here) and whether it was there already.
    async fn sent_copy_now(
        &self,
        session: &mut Session,
        account: crate::model::AccountId,
        composed: &Composed,
    ) -> Result<(FolderId, Option<MessageId>, bool)> {
        let mut sent = self.sent_folder(account).await?;
        if sent.is_none() {
            let remote = session.list().await?;
            crate::engine::check_folder_list(&remote)?;
            self.db()
                .call(move |s| s.replace_folders(account, &remote))
                .await?;
            sent = self.sent_folder(account).await?;
        }
        let Some(folder) = sent.filter(|f| f.role == Some(FolderRole::Sent)) else {
            return Err(Error::Refused(
                "This account has no Sent folder, so the copy cannot be saved there.".into(),
            ));
        };
        let path = self.folder_path(folder.id).await?;
        let selected = session.select(&path).await?;
        if selected.read_only {
            return Err(Error::Refused(
                "The Sent folder is read-only on the mail server.".into(),
            ));
        }
        let found = session.search_message_id(&composed.message_id).await?;
        let there = if found.is_empty() {
            false
        } else {
            session.draft_marks(&found).await?.iter().any(|(_, m)| {
                !m.deleted && m.message_id.as_deref() == Some(composed.message_id.as_str())
            })
        };
        if !there {
            let done = session.append_sent(&path, &composed.sent_copy).await?;
            if done.status != TaggedStatus::Ok {
                return Err(match done.code.as_deref() {
                    Some("OVERQUOTA") => Error::MailboxFull,
                    _ => crate::engine::check("APPEND", &done)
                        .err()
                        .unwrap_or_else(|| Error::Internal("a refused append".into())),
                });
            }
        }
        // Stored here too (problems are only logged: the next sync has it).
        let message = match self.refresh_sent(session, folder.id, &path, composed).await {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!(
                    owner = %self.owner,
                    folder = %folder.id,
                    code = self.client_error(&err).code.as_str(),
                    "reading Sent after Save To Sent failed"
                );
                None
            }
        };
        Ok((folder.id, message, there))
    }

    /// How many sent messages `account` keeps for Save To Sent (tests).
    #[cfg(test)]
    pub(crate) async fn sent_messages_kept_for_tests(
        &self,
        account: crate::model::AccountId,
    ) -> i64 {
        self.db()
            .read(move |s| s.sent_copies_kept_for_tests(account))
            .await
            .unwrap()
    }

    /// Keeps the message as it was sent for the Save To Sent of the draft
    /// `copy` (WeMailIt's own), whose copy in Sent could not be saved. Only
    /// logged when it fails (the draft stays all the same).
    pub(crate) async fn keep_sent_message(&self, copy: MessageId, composed: &Composed) {
        let row = match self.find_base(copy, None).await {
            Ok(Some(base)) => base.ours.map(|r| (r.account_id, r.message_id)),
            _ => None,
        };
        let Some((account, draft_header)) = row else {
            return;
        };
        let (sent_id, raw) = (composed.message_id.clone(), composed.sent_copy.clone());
        if let Err(err) = self
            .db()
            .call(move |s| s.keep_sent_copy(account, &draft_header, &sent_id, &raw))
            .await
        {
            tracing::warn!(owner = %self.owner, error = %err, "keeping a sent message failed");
        }
    }
}
