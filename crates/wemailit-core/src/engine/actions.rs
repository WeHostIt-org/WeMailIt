//! Mail actions: changing flags and moving messages on the server.
//!
//! Every action follows the same order:
//!
//! 1. Check the request (size cap, ids) against the local store. Ids are looked
//!    up within the owner **and the named folder**: anything else is "not found".
//! 2. Take the account's sync lock (waiting at most
//!    [`EngineLimits::action_lock_wait`](super::EngineLimits::action_lock_wait)),
//!    so an action never interleaves with a sync of the same account.
//! 3. From here everything runs in its own task, which the caller only awaits:
//!    a caller that goes away (a closed browser tab, a request time-out) cannot
//!    stop the action half-way. The task holds the sync lock to the end.
//! 4. Change the server. Commands name messages by UID sets built from stored
//!    integers (at most [`MAX_UID_SET_LEN`] bytes per command; longer selections
//!    are split) and folders through the IMAP string encoder, never from caller
//!    text.
//! 5. Check what the server reports, per message.
//! 6. Only then change the local store, to exactly what the server confirmed,
//!    still under the sync lock (so no sync interleaves and removing the account
//!    waits for it).
//!
//! Concurrency with other clients: flags are changed with `+FLAGS`/`-FLAGS`, which
//! touch only the named flag, so another client's change of a different flag is
//! never undone; for the same flag the last change wins (no `UNCHANGEDSINCE`:
//! there is nothing to merge for a single on/off flag). A message another client
//! moved or deleted meanwhile is reported as gone and removed locally.
//!
//! Moves that are cut off: a move can end at any command (connection failure,
//! the time limit). Without `MOVE` it is `UID COPY`, `UID STORE +FLAGS.SILENT
//! (\Deleted)`, `UID EXPUNGE`; cut after the copy, the engine reconnects once and
//! clears `\Deleted` on exactly those UIDs, so no other client's expunge removes
//! originals whose move did not finish, and reports per message what is known
//! ([`ActionOutcome::CopiedNotRemoved`], [`ActionOutcome::CopiedMarkedDeleted`]
//! when clearing failed). With `MOVE`, a cut (or a refusal after part of the
//! messages moved) leaves the outcome unknown ([`ActionOutcome::Unknown`]). Both
//! folders are then marked so that their next sync compares every stored
//! message with the server.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::time::Duration;

use tokio::sync::oneshot;

use super::{folder_not_found, Access, AccountAccess, Scope};
use crate::error::{Error, Result};
use crate::imap::conn::{CopyUid, Tagged, TaggedStatus};
use crate::imap::session::{
    uid_batches, uid_set, Changed, Selected, Session, StoreFlag, MAX_UID_SET_LEN,
};
use crate::model::{
    Account, AccountId, ActionOutcome, ActionReport, ActionResult, ActionSelection, ConversationId,
    FlagChange, FlagState, Folder, FolderId, FolderRole, MessageFlags, MessageId, MoveTarget,
};
use crate::store::{ActionTarget, Moved};

/// How long the engine tries to undo a move that was cut off (reconnect, clear
/// `\Deleted`, check what is left), on top of the action's time limit.
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// The checked source of an action.
pub(super) struct Source {
    pub(super) folder: Folder,
    pub(super) path: String,
    uidvalidity: Option<u32>,
}

/// Turns a refused completion into the error to report.
fn refusal(command: &'static str, done: &Tagged) -> Error {
    match done.code.as_deref() {
        Some("READ-ONLY") => Error::Refused("This folder is read-only on the mail server.".into()),
        Some("NOPERM") => {
            Error::Refused("The mail server does not allow this change for your mailbox.".into())
        }
        Some("CANNOT") => Error::Refused("The mail server cannot carry out this change.".into()),
        Some("TRYCREATE" | "NONEXISTENT") => Error::Refused(
            "The folder no longer exists on the mail server. Sync the account and try again."
                .into(),
        ),
        _ => Error::CommandFailed {
            command,
            code: done.code.clone(),
            reason: done.text.clone(),
        },
    }
}

pub(super) fn check(command: &'static str, done: &Tagged) -> Result<()> {
    match done.status {
        TaggedStatus::Ok => Ok(()),
        TaggedStatus::No | TaggedStatus::Bad => Err(refusal(command, done)),
    }
}

fn invalid(field: &'static str, reason: &str) -> Error {
    Error::InvalidAction {
        field,
        reason: reason.to_owned(),
    }
}

pub(super) fn timed_out() -> Error {
    Error::Timeout("changing mail (time limit reached)")
}

/// Whether a folder can be a move target or source: virtual folders (All Mail,
/// Flagged) only show messages that live elsewhere.
fn is_virtual(role: Option<FolderRole>) -> bool {
    matches!(role, Some(FolderRole::All | FolderRole::Flagged))
}

fn role_name(role: FolderRole) -> &'static str {
    match role {
        FolderRole::Inbox => "Inbox",
        FolderRole::Archive => "Archive",
        FolderRole::Trash => "Trash",
        FolderRole::Junk => "Junk",
        FolderRole::Sent => "Sent",
        FolderRole::Drafts => "Drafts",
        FolderRole::All => "All Mail",
        FolderRole::Flagged => "Flagged",
    }
}

/// The flags after applying `change` to `flags`.
fn changed_flags(mut flags: MessageFlags, change: FlagChange) -> MessageFlags {
    if let Some(seen) = change.seen {
        flags.seen = seen;
    }
    if let Some(flagged) = change.flagged {
        flags.flagged = flagged;
    }
    flags
}

// ------------------------------------------------------------------ moves

/// How far one batch of a move got on the server. Set **before** each command
/// is sent, so that after a cut the batch says which command may or may not
/// have been carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Nothing sent for this batch.
    NotStarted,
    /// Refused before anything changed.
    Refused,
    /// `UID MOVE` sent, no completion.
    MoveSent,
    /// `UID MOVE` completed `OK`.
    Moved,
    /// `UID MOVE` refused, and some of the messages are gone from the source.
    MoveRefused,
    /// `UID COPY` sent, no completion.
    CopySent,
    /// `UID STORE +FLAGS.SILENT (\Deleted)` sent after a successful copy, no
    /// completion: the mark may be set.
    DeleteSent,
    /// Marking `\Deleted` was refused: copied, the originals untouched.
    DeleteRefused,
    /// `UID EXPUNGE` sent, no completion: originals marked `\Deleted`, some may
    /// be gone.
    ExpungeSent,
    /// `UID EXPUNGE` completed `OK`.
    Expunged,
    /// Originals marked `\Deleted` are still there (the expunge was refused, or
    /// left some): the mark must be cleared.
    MarkedLeft,
    /// The `\Deleted` mark was cleared again.
    Undeleted,
    /// Clearing the `\Deleted` mark failed or could not be tried.
    UndeleteFailed,
}

impl Phase {
    /// Whether originals may carry a `\Deleted` mark the engine set.
    fn may_be_marked(self) -> bool {
        matches!(
            self,
            Self::DeleteSent | Self::ExpungeSent | Self::MarkedLeft
        )
    }
}

#[derive(Debug)]
struct Batch {
    uids: Vec<u32>,
    phase: Phase,
    copy_uid: Option<CopyUid>,
    /// Which of `uids` are still in the source, once checked.
    present: Option<BTreeSet<u32>>,
}

impl Batch {
    /// The outcome for `uid` of this batch.
    fn outcome(&self, uid: u32) -> ActionOutcome {
        let present = self.present.as_ref().map(|p| p.contains(&uid));
        // Whether COPYUID names it (`None`: no COPYUID at all).
        let copied = self
            .copy_uid
            .as_ref()
            .map(|c| c.pairs.iter().any(|(old, _)| *old == uid));
        // Gone from the source after a move or an expunge: moved, unless the
        // server's COPYUID leaves it out (then another client removed it first).
        let gone = || {
            if copied == Some(false) {
                ActionOutcome::Gone
            } else {
                ActionOutcome::Done
            }
        };
        match self.phase {
            Phase::NotStarted | Phase::Refused => ActionOutcome::Failed,
            Phase::MoveSent | Phase::CopySent => ActionOutcome::Unknown,
            Phase::Moved | Phase::Expunged => match present {
                Some(true) => ActionOutcome::Failed,
                Some(false) => gone(),
                None if copied == Some(true) => ActionOutcome::Done,
                None => ActionOutcome::Unknown,
            },
            Phase::MoveRefused => match present {
                Some(true) => ActionOutcome::Failed,
                _ => ActionOutcome::Unknown,
            },
            Phase::DeleteRefused => ActionOutcome::CopiedNotRemoved,
            Phase::Undeleted => match present {
                Some(true) => ActionOutcome::CopiedNotRemoved,
                Some(false) => gone(),
                None => ActionOutcome::Unknown,
            },
            Phase::UndeleteFailed | Phase::DeleteSent | Phase::ExpungeSent | Phase::MarkedLeft => {
                match present {
                    Some(false) => gone(),
                    _ => ActionOutcome::CopiedMarkedDeleted,
                }
            }
        }
    }
}

/// A move to Trash, checked ([`Scope::trash_plan`]).
pub(super) struct TrashPlan(MovePlan);

impl TrashPlan {
    /// The messages to move, with the UID the store has for each.
    pub(super) fn targets(&self) -> Vec<(MessageId, u32)> {
        self.0.targets.iter().map(|t| (t.id, t.uid)).collect()
    }

    /// The Trash folder.
    pub(super) fn trash(&self) -> FolderId {
        self.0.target_folder.id
    }
}

/// A move, checked: where from, what, where to.
struct MovePlan {
    source: Source,
    targets: Vec<ActionTarget>,
    target_folder: Folder,
    target_path: String,
}

impl MovePlan {
    fn is_into_junk(&self) -> bool {
        self.target_folder.role == Some(FolderRole::Junk)
    }

    fn is_out_of_junk(&self) -> bool {
        self.source.folder.role == Some(FolderRole::Junk)
            && self.target_folder.role != Some(FolderRole::Trash)
    }
}

impl Scope {
    /// Checks the selection's size and folder, and finds its messages.
    pub(super) async fn action_source(
        &self,
        selection: &ActionSelection,
    ) -> Result<(Source, Vec<ActionTarget>)> {
        let cap = self.inner().limits.max_action_messages;
        let named = selection.messages.len() + selection.conversations.len();
        if named == 0 {
            return Err(invalid("messages", "Choose at least one message."));
        }
        let too_many = || Error::InvalidAction {
            field: "messages",
            reason: format!("At most {cap} messages can be changed at once."),
        };
        if named > cap {
            return Err(too_many());
        }
        let owner = self.owner.clone();
        let folder_id = selection.folder;
        let (info, path, state) = self
            .db()
            .read(move |s| {
                let info = s.folder(&owner, folder_id)?;
                let path = s.folder_path(&owner, folder_id)?;
                let state = match &info {
                    Some(_) => Some(s.sync_state(folder_id)?),
                    None => None,
                };
                Ok((info, path, state))
            })
            .await?;
        let (Some(info), Some(path), Some(state)) = (info, path, state) else {
            return Err(folder_not_found(folder_id));
        };
        self.check_visible(info.account_id, folder_not_found(folder_id))
            .await?;
        if !info.selectable {
            return Err(invalid("folder", "This folder cannot hold messages."));
        }
        let owner = self.owner.clone();
        let messages = selection.messages.clone();
        let conversations = selection.conversations.clone();
        let targets = self
            .db()
            .read(move |s| s.action_targets(&owner, folder_id, &messages, &conversations))
            .await?;
        if targets.len() > cap {
            return Err(too_many());
        }
        Ok((
            Source {
                folder: info,
                path,
                uidvalidity: state.uidvalidity,
            },
            targets,
        ))
    }

    /// Logs in and selects the source folder read-write, refusing a folder the
    /// server opens read-only or that changed since the last sync.
    pub(super) async fn open_source(
        &self,
        account: &Account,
        source: &Source,
    ) -> Result<(Session, Selected)> {
        let mut session = self.login(account).await?;
        session.enable_qresync().await?;
        let selected = session.select(&source.path).await?;
        if selected.uidvalidity.is_none() || selected.uidvalidity != source.uidvalidity {
            session.logout().await;
            return Err(Error::CommandFailed {
                command: "SELECT",
                code: None,
                reason: "the folder changed on the server; sync it first".into(),
            });
        }
        if selected.read_only {
            // Remembered, so the tag menu shows the folder's Read-Only Folder
            // state from now on.
            self.inner()
                .keyword_rules
                .note_read_only(source.folder.id, session.keyword_rules());
            session.logout().await;
            return Err(Error::Refused(
                "This folder is read-only on the mail server.".into(),
            ));
        }
        Ok((session, selected))
    }

    /// Takes the account's sync lock (waiting at most
    /// [`EngineLimits::action_lock_wait`](super::EngineLimits::action_lock_wait)),
    /// then runs `work` in a task of its own and waits for its result. Dropping
    /// this future does not stop the task: an action, once started on the
    /// server, runs to its end (bounded by its time limits), and its store
    /// update with it.
    pub(super) async fn run_detached<T, F, Fut>(&self, account: AccountId, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(Scope, AccountAccess) -> Fut,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let wait = self.inner().limits.action_lock_wait;
        let access = self.access(account, Access::SyncWaitFor(wait)).await?;
        let task = work(self.clone(), access);
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = tx.send(task.await);
        });
        rx.await
            .map_err(|_| Error::Internal("the mail action task stopped".into()))?
    }

    pub(crate) async fn set_flags(
        &self,
        selection: ActionSelection,
        change: FlagChange,
    ) -> Result<ActionReport> {
        if change.seen.is_none() && change.flagged.is_none() {
            return Err(invalid("change", "Choose a flag to change."));
        }
        let (source, targets) = self.action_source(&selection).await?;
        self.store_flags(source, targets, change).await
    }

    pub(crate) async fn mark_read_on_open(
        &self,
        folder: FolderId,
        conversation: ConversationId,
    ) -> Result<ActionReport> {
        let selection = ActionSelection {
            folder,
            messages: Vec::new(),
            conversations: vec![conversation],
        };
        let (source, targets) = self.action_source(&selection).await?;
        // Only what is unread here; nothing to do means no connection at all.
        let unread: Vec<ActionTarget> = targets.into_iter().filter(|t| !t.flags.seen).collect();
        if unread.is_empty() {
            return Ok(ActionReport {
                folder,
                target: None,
                results: Vec::new(),
            });
        }
        let change = FlagChange {
            seen: Some(true),
            flagged: None,
        };
        self.store_flags(source, unread, change).await
    }

    async fn store_flags(
        &self,
        source: Source,
        targets: Vec<ActionTarget>,
        change: FlagChange,
    ) -> Result<ActionReport> {
        let account = source.folder.account_id;
        self.run_detached(account, move |scope, access| async move {
            // A flag change cut short by the account's removal leaves nothing to
            // repair: the server has the flag or not, and the account's data goes.
            access
                .interruptible(scope.store_flags_locked(&access.account, &source, &targets, change))
                .await
        })
        .await
    }

    /// The flag change, under the sync lock: the server first, then the store.
    #[allow(clippy::too_many_lines)] // one server conversation, then its outcomes
    async fn store_flags_locked(
        &self,
        account: &Account,
        source: &Source,
        targets: &[ActionTarget],
        change: FlagChange,
    ) -> Result<ActionReport> {
        let folder = source.folder.id;
        let uids: Vec<u32> = targets.iter().map(|t| t.uid).collect();
        let mut stores: Vec<(bool, Vec<StoreFlag>)> = Vec::new();
        for (value, flag) in [
            (change.seen, StoreFlag::Seen),
            (change.flagged, StoreFlag::Flagged),
        ] {
            let Some(add) = value else { continue };
            match stores.iter_mut().find(|(a, _)| *a == add) {
                Some((_, flags)) => flags.push(flag),
                None => stores.push((add, vec![flag])),
            }
        }
        let timeout = self.inner().limits.flag_action_timeout;
        // Flags the server reported, kept whatever happens next.
        let mut reported: HashMap<u32, (MessageFlags, Option<u64>)> = HashMap::new();
        // What the server had just before the change, for Undo: read in the same
        // session right before each batch's STORE, never from the local copy, which
        // may not have seen a change made in another program yet. A message the
        // server sent no flags for has no earlier state, and Undo leaves it alone.
        let mut before: HashMap<u32, FlagState> = HashMap::new();
        let server = tokio::time::timeout(timeout, async {
            let (mut session, _) = self.open_source(account, source).await?;
            let mut failure = None;
            'batches: for batch in uid_batches(&uids, MAX_UID_SET_LEN) {
                for f in session
                    .uid_fetch(&uid_set(batch), "UID FLAGS", None)
                    .await?
                {
                    if let Some(list) = &f.flags {
                        let flags = MessageFlags::from_imap(list.iter().map(String::as_str));
                        before.insert(
                            f.uid,
                            FlagState {
                                seen: flags.seen,
                                flagged: flags.flagged,
                                keyword: None,
                            },
                        );
                    }
                }
                for (add, flags) in &stores {
                    let Changed { done, fetched, .. } =
                        session.uid_store(batch, *add, flags, false).await?;
                    if let Err(e) = check("UID STORE", &done) {
                        failure = Some(e);
                        break 'batches;
                    }
                    for f in fetched {
                        if let Some(list) = &f.flags {
                            reported.insert(
                                f.uid,
                                (
                                    MessageFlags::from_imap(list.iter().map(String::as_str)),
                                    f.modseq,
                                ),
                            );
                        }
                    }
                }
            }
            // Messages the server sent no flags for: still there, or gone?
            let silent: Vec<u32> = uids
                .iter()
                .copied()
                .filter(|u| !reported.contains_key(u))
                .collect();
            let present = if silent.is_empty() || failure.is_some() {
                BTreeSet::new()
            } else {
                session.present(&silent).await?
            };
            session.logout().await;
            Ok::<_, Error>((present, failure))
        })
        .await;
        let failure = match server {
            Ok(Ok((present, None))) => Ok(present),
            Ok(Ok((_, Some(e))) | Err(e)) => Err(e),
            Err(_) => Err(timed_out()),
        };
        let present = match failure {
            Ok(present) => present,
            Err(e) => {
                // Refused or cut off part-way. Flags the server did report (from an
                // earlier store of this action) are the server's state: keep them.
                let updates: Vec<(u32, MessageFlags, Option<u64>)> = reported
                    .into_iter()
                    .map(|(uid, (flags, modseq))| (uid, flags, modseq))
                    .collect();
                self.db()
                    .call(move |s| s.update_flags(folder, &updates))
                    .await?;
                return Err(e);
            }
        };
        let mut updates = Vec::new();
        let mut gone = Vec::new();
        let mut results = Vec::with_capacity(targets.len());
        for t in targets {
            let outcome = if let Some((flags, modseq)) = reported.get(&t.uid) {
                updates.push((t.uid, flags.clone(), *modseq));
                ActionOutcome::Done
            } else if present.contains(&t.uid) {
                // Confirmed by the completion: the server keeps every other flag.
                updates.push((t.uid, changed_flags(t.flags.clone(), change), None));
                ActionOutcome::Done
            } else {
                gone.push(t.uid);
                ActionOutcome::Gone
            };
            results.push(ActionResult {
                message: t.id,
                outcome,
                moved_to: None,
                before: before.get(&t.uid).copied(),
            });
        }
        self.db()
            .call(move |s| {
                s.update_flags(folder, &updates)?;
                s.remove_uids(folder, &gone)?;
                Ok(())
            })
            .await?;
        Ok(ActionReport {
            folder,
            target: None,
            results,
        })
    }

    pub(crate) async fn archive(&self, selection: ActionSelection) -> Result<ActionReport> {
        self.move_messages(selection, MoveTarget::Archive).await
    }

    pub(crate) async fn move_to_trash(&self, selection: ActionSelection) -> Result<ActionReport> {
        self.move_messages(selection, MoveTarget::Trash).await
    }

    pub(crate) async fn mark_junk(&self, selection: ActionSelection) -> Result<ActionReport> {
        self.move_messages(selection, MoveTarget::Junk).await
    }

    pub(crate) async fn mark_not_junk(&self, selection: ActionSelection) -> Result<ActionReport> {
        let owner = self.owner.clone();
        let folder = selection.folder;
        let info = self.db().read(move |s| s.folder(&owner, folder)).await?;
        let Some(info) = info else {
            return Err(folder_not_found(folder));
        };
        // A folder this scope does not see is not found, before its role says
        // anything about it.
        self.check_visible(info.account_id, folder_not_found(folder))
            .await?;
        if info.role != Some(FolderRole::Junk) {
            return Err(invalid(
                "folder",
                "Only messages in the Junk folder can be marked as not junk.",
            ));
        }
        self.move_messages(selection, MoveTarget::Inbox).await
    }

    /// The target folder of a move, checked: same account, can hold messages, not
    /// the source.
    async fn move_target(&self, source: &Source, target: MoveTarget) -> Result<(Folder, String)> {
        let owner = self.owner.clone();
        let account = source.folder.account_id;
        let folders = self.db().read(move |s| s.folders(&owner, account)).await?;
        let folder = match target {
            MoveTarget::Folder(id) => {
                let owner = self.owner.clone();
                let found = self.db().read(move |s| s.folder(&owner, id)).await?;
                let Some(found) = found else {
                    return Err(folder_not_found(id));
                };
                self.check_visible(found.account_id, folder_not_found(id))
                    .await?;
                if found.account_id != account {
                    return Err(invalid(
                        "target",
                        "Messages can only be moved within the same account.",
                    ));
                }
                found
            }
            MoveTarget::Inbox | MoveTarget::Archive | MoveTarget::Trash | MoveTarget::Junk => {
                let role = match target {
                    MoveTarget::Inbox => FolderRole::Inbox,
                    MoveTarget::Archive => FolderRole::Archive,
                    MoveTarget::Trash => FolderRole::Trash,
                    _ => FolderRole::Junk,
                };
                folders
                    .into_iter()
                    .find(|f| f.role == Some(role) && f.selectable)
                    .ok_or_else(|| {
                        invalid(
                            "target",
                            &format!("This account has no {} folder.", role_name(role)),
                        )
                    })?
            }
        };
        if !folder.selectable || is_virtual(folder.role) {
            return Err(invalid("target", "That folder cannot hold messages."));
        }
        if folder.id == source.folder.id {
            return Err(invalid(
                "target",
                if folder.role == Some(FolderRole::Trash) {
                    "These messages are already in Trash. WeMailIt does not delete mail permanently."
                } else {
                    "These messages are already in that folder."
                },
            ));
        }
        let owner = self.owner.clone();
        let id = folder.id;
        let path = self
            .db()
            .read(move |s| s.folder_path(&owner, id))
            .await?
            .ok_or_else(|| folder_not_found(id))?;
        Ok((folder, path))
    }

    pub(crate) async fn move_messages(
        &self,
        selection: ActionSelection,
        target: MoveTarget,
    ) -> Result<ActionReport> {
        let (source, targets) = self.action_source(&selection).await?;
        if is_virtual(source.folder.role) {
            return Err(invalid(
                "folder",
                "Messages cannot be moved out of this folder; open the folder they are in.",
            ));
        }
        // Not moved (Discard is a move to Trash) while its scheduled send is
        // going out (E4).
        self.refuse_while_scheduled_sending(None, targets.iter().map(|t| t.id.0).collect())
            .await?;
        let (target_folder, target_path) = self.move_target(&source, target).await?;
        let account = source.folder.account_id;
        let plan = MovePlan {
            source,
            targets,
            target_folder,
            target_path,
        };
        // Not cut short by the account's removal either: removal waits for the
        // move (bounded by its time limits), so a half-done move is always
        // repaired or reported.
        self.run_detached(account, move |scope, access| async move {
            scope.move_locked(&access.account, &plan).await
        })
        .await
    }

    /// Checks and prepares a move of the stored messages `messages` of
    /// `folder` to the account's Trash, with the checks of
    /// [`Self::move_to_trash`] (this owner's, in that folder, a Trash folder
    /// to move to). For a caller that checks more in the same IMAP session
    /// right before the move ([`Self::trash_in`]).
    pub(super) async fn trash_plan(
        &self,
        folder: FolderId,
        messages: Vec<MessageId>,
    ) -> Result<TrashPlan> {
        let selection = ActionSelection {
            folder,
            messages,
            conversations: Vec::new(),
        };
        let (source, targets) = self.action_source(&selection).await?;
        // No Trash to move to (or none that can hold these): nothing can be
        // moved safely, which the caller answers as a refusal, not as a
        // problem with its request.
        let (target_folder, target_path) = self
            .move_target(&source, MoveTarget::Trash)
            .await
            .map_err(|err| match err {
                Error::InvalidAction {
                    field: "target",
                    reason,
                } => Error::Refused(reason),
                other => other,
            })?;
        Ok(TrashPlan(MovePlan {
            source,
            targets,
            target_folder,
            target_path,
        }))
    }

    /// The move of `plan`, under the sync lock the caller holds, in `session`
    /// (logged in, the source folder selected read-write with the stored
    /// UIDVALIDITY checked by the caller; logged out at the end): exactly a
    /// move to Trash, repaired once if it was cut off, then the store.
    pub(super) async fn trash_in(
        &self,
        account: &Account,
        plan: &TrashPlan,
        session: Session,
    ) -> Result<ActionReport> {
        self.move_locked_with(account, &plan.0, Some(session)).await
    }

    /// The move, under the sync lock: the server conversation (repaired once if
    /// it was cut off), then the store.
    async fn move_locked(&self, account: &Account, plan: &MovePlan) -> Result<ActionReport> {
        self.move_locked_with(account, plan, None).await
    }

    /// [`Self::move_locked`], in `session` when given (logged in, the source
    /// selected).
    async fn move_locked_with(
        &self,
        account: &Account,
        plan: &MovePlan,
        session: Option<Session>,
    ) -> Result<ActionReport> {
        let mut uids: Vec<u32> = plan.targets.iter().map(|t| t.uid).collect();
        uids.sort_unstable();
        let mut batches: Vec<Batch> = uid_batches(&uids, MAX_UID_SET_LEN)
            .into_iter()
            .map(|b| Batch {
                uids: b.to_vec(),
                phase: Phase::NotStarted,
                copy_uid: None,
                present: None,
            })
            .collect();
        let timeout = self.inner().limits.action_timeout;
        let result = tokio::time::timeout(
            timeout,
            self.move_on_server(account, plan, &mut batches, session),
        )
        .await;
        let cut = match result {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(_) => Some(timed_out()),
        };
        if let Some(err) = cut {
            if batches
                .iter()
                .all(|b| matches!(b.phase, Phase::NotStarted | Phase::Refused))
            {
                // Nothing changed on the server: a plain failure.
                return Err(err);
            }
            // The error code only, never the internal error's `Display`: that
            // can carry the mail server's own words (`Error::Protocol`,
            // `Error::AuthenticationFailed`, `Error::SmtpRejected`…; the test
            // `display_of_internal_errors_can_carry_server_text` in `error.rs`
            // shows it), which may name a mailbox or other mail data.
            tracing::warn!(
                owner = %self.owner,
                folder = %plan.source.folder.id,
                code = self.client_error(&err).code.as_str(),
                "a move was cut off part-way"
            );
            if batches.iter().any(|b| b.phase.may_be_marked()) {
                let repaired = tokio::time::timeout(
                    RECOVERY_TIMEOUT,
                    self.clear_deleted(account, &plan.source, &mut batches),
                )
                .await;
                let failure = match repaired {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(e),
                    Err(_) => Some(timed_out()),
                };
                if let Some(e) = failure {
                    tracing::warn!(
                        owner = %self.owner,
                        folder = %plan.source.folder.id,
                        code = self.client_error(&e).code.as_str(),
                        "clearing \\Deleted after a cut-off move failed"
                    );
                }
                for b in batches.iter_mut().filter(|b| b.phase.may_be_marked()) {
                    b.phase = Phase::UndeleteFailed;
                }
            }
        }
        self.record_move(plan, &batches).await
    }

    /// The server side of a move, recording each batch's progress in `batches`
    /// as it goes. Returns an error only for a refusal before anything changed,
    /// or for a failure that cut the conversation off (the batches say where).
    #[allow(clippy::too_many_lines)] // one server conversation
    async fn move_on_server(
        &self,
        account: &Account,
        plan: &MovePlan,
        batches: &mut [Batch],
        session: Option<Session>,
    ) -> Result<()> {
        let mut session = match session {
            Some(session) => session,
            None => self.open_source(account, &plan.source).await?.0,
        };
        // Decided before anything is changed: without MOVE and UIDPLUS a move
        // would need a plain EXPUNGE, which could also remove messages another
        // client marked \Deleted. Refuse instead.
        let use_move = session.has("MOVE");
        if !use_move && !session.has("UIDPLUS") {
            session.logout().await;
            return Err(Error::Refused(
                "The mail server cannot move messages safely (it supports neither \
                 MOVE nor UIDPLUS)."
                    .into(),
            ));
        }
        for (index, batch) in batches.iter_mut().enumerate() {
            let uids = batch.uids.clone();
            if use_move {
                batch.phase = Phase::MoveSent;
                let changed = session.uid_move(&uids, &plan.target_path).await?;
                if let Err(refused) = check("UID MOVE", &changed.done) {
                    // A server may refuse after moving some of the messages: what
                    // is still here?
                    batch.phase = Phase::MoveRefused;
                    batch.copy_uid = changed.copy_uid;
                    let present = session.present(&uids).await?;
                    let all_here = present.len() == uids.len();
                    batch.present = Some(present);
                    if all_here {
                        batch.phase = Phase::Refused;
                        if index == 0 {
                            session.logout().await;
                            return Err(refused);
                        }
                    }
                    break;
                }
                batch.copy_uid = changed.copy_uid;
                batch.phase = Phase::Moved;
            } else {
                batch.phase = Phase::CopySent;
                let copied = session.uid_copy(&uids, &plan.target_path).await?;
                if let Err(refused) = check("UID COPY", &copied.done) {
                    batch.phase = Phase::Refused;
                    if index == 0 {
                        session.logout().await;
                        return Err(refused);
                    }
                    break;
                }
                batch.copy_uid = copied.copy_uid;
                batch.phase = Phase::DeleteSent;
                let marked = session
                    .uid_store(&uids, true, &[StoreFlag::Deleted], true)
                    .await?;
                if marked.done.status != TaggedStatus::Ok {
                    batch.phase = Phase::DeleteRefused;
                    break;
                }
                batch.phase = Phase::ExpungeSent;
                let expunged = session.uid_expunge(&uids).await?;
                if expunged.done.status != TaggedStatus::Ok {
                    batch.phase = Phase::MarkedLeft;
                    let present = session.present(&uids).await?;
                    batch.present = Some(present);
                    self.undelete(&mut session, batch).await?;
                    break;
                }
                batch.phase = Phase::Expunged;
            }
        }
        // What the server should have moved: is it gone from here?
        for batch in batches
            .iter_mut()
            .filter(|b| matches!(b.phase, Phase::Moved | Phase::Expunged))
        {
            let present = session.present(&batch.uids).await?;
            let left = !present.is_empty();
            batch.present = Some(present);
            if left && batch.phase == Phase::Expunged {
                // Originals the expunge left behind still carry our \Deleted.
                batch.phase = Phase::MarkedLeft;
                self.undelete(&mut session, batch).await?;
            }
        }
        if plan.is_into_junk() || plan.is_out_of_junk() {
            // Best effort, for the server's spam filter, on the copies in the
            // target (only after the move: a refused move must not leave $Junk on
            // a message still in the Inbox). Without COPYUID the copies cannot be
            // named and keep the keywords they had.
            let copies: Vec<u32> = moved_copies(batches);
            if !copies.is_empty() {
                let _ = self.junk_keywords(&mut session, plan, &copies).await;
            }
        }
        session.logout().await;
        Ok(())
    }

    /// Clears `\Deleted` on the batch's originals that are still there (their
    /// move did not finish), on the open connection.
    async fn undelete(&self, session: &mut Session, batch: &mut Batch) -> Result<()> {
        let left: Vec<u32> = match &batch.present {
            Some(present) => present.iter().copied().collect(),
            None => batch.uids.clone(),
        };
        if left.is_empty() {
            batch.phase = Phase::Undeleted;
            return Ok(());
        }
        let cleared = session
            .uid_store(&left, false, &[StoreFlag::Deleted], true)
            .await?;
        batch.phase = if cleared.done.status == TaggedStatus::Ok {
            Phase::Undeleted
        } else {
            Phase::UndeleteFailed
        };
        Ok(())
    }

    /// After a cut-off move: reconnects once, clears `\Deleted` on the originals
    /// of every batch that may carry it, and checks which are still there.
    async fn clear_deleted(
        &self,
        account: &Account,
        source: &Source,
        batches: &mut [Batch],
    ) -> Result<()> {
        let (mut session, _) = self.open_source(account, source).await?;
        for batch in batches.iter_mut().filter(|b| b.phase.may_be_marked()) {
            let present = session.present(&batch.uids).await?;
            batch.present = Some(present);
            self.undelete(&mut session, batch).await?;
        }
        session.logout().await;
        Ok(())
    }

    /// Sets `$Junk` (or `$NotJunk`) on the moved copies in the target, if the
    /// target allows keywords.
    async fn junk_keywords(
        &self,
        session: &mut Session,
        plan: &MovePlan,
        copies: &[u32],
    ) -> Result<()> {
        let selected = session.select(&plan.target_path).await?;
        if !selected.junk_keywords || selected.read_only {
            return Ok(());
        }
        let (add, remove) = if plan.is_into_junk() {
            (StoreFlag::Junk, StoreFlag::NotJunk)
        } else {
            (StoreFlag::NotJunk, StoreFlag::Junk)
        };
        for batch in uid_batches(copies, MAX_UID_SET_LEN) {
            session.uid_store(batch, true, &[add], true).await?;
            session.uid_store(batch, false, &[remove], true).await?;
        }
        Ok(())
    }

    /// Applies the outcome of a move to the store and builds the report.
    async fn record_move(&self, plan: &MovePlan, batches: &[Batch]) -> Result<ActionReport> {
        let batch_of: HashMap<u32, &Batch> = batches
            .iter()
            .flat_map(|b| b.uids.iter().map(move |u| (*u, b)))
            .collect();
        // One UIDVALIDITY for the stored copies: every batch's COPYUID must agree.
        let validities: BTreeSet<u32> = batches
            .iter()
            .filter_map(|b| b.copy_uid.as_ref().map(|c| c.uidvalidity))
            .collect();
        let validity = (validities.len() == 1)
            .then(|| validities.first().copied())
            .flatten();
        let mut moved = Vec::new();
        let mut gone = Vec::new();
        let mut unsure = false;
        let mut outcomes = Vec::with_capacity(plan.targets.len());
        for t in &plan.targets {
            let batch = batch_of.get(&t.uid);
            let outcome = batch.map_or(ActionOutcome::Failed, |b| b.outcome(t.uid));
            match outcome {
                ActionOutcome::Done => moved.push(Moved {
                    uid: t.uid,
                    new_uid: validity.and_then(|_| {
                        batch
                            .and_then(|b| b.copy_uid.as_ref())
                            .and_then(|c| c.pairs.iter().find(|(old, _)| *old == t.uid))
                            .map(|(_, new)| *new)
                    }),
                }),
                ActionOutcome::Gone => gone.push(t.uid),
                ActionOutcome::Failed => {}
                ActionOutcome::CopiedNotRemoved
                | ActionOutcome::CopiedMarkedDeleted
                | ActionOutcome::Unknown => unsure = true,
            }
            outcomes.push((t.id, t.uid, outcome));
        }
        let source_id = plan.source.folder.id;
        let target_id = plan.target_folder.id;
        let moved_for_store = moved.clone();
        let stored = self
            .db()
            .call(move |s| {
                s.remove_uids(source_id, &gone)?;
                let stored = s.apply_move(source_id, target_id, validity, &moved_for_store)?;
                if unsure {
                    s.mark_for_resync(&[source_id, target_id])?;
                }
                Ok(stored)
            })
            .await?;
        let stored_ids: HashMap<u32, Option<MessageId>> =
            moved.iter().map(|m| m.uid).zip(stored).collect();
        // Messages left this folder: drop remembered display outcomes, as a sync
        // does when messages go.
        self.inner().html_cache.forget_owner(&self.owner);
        let results = outcomes
            .into_iter()
            .map(|(message, uid, outcome)| ActionResult {
                message,
                outcome,
                moved_to: stored_ids.get(&uid).copied().flatten(),
                before: None,
            })
            .collect();
        Ok(ActionReport {
            folder: source_id,
            target: Some(target_id),
            results,
        })
    }
}

/// The target UIDs (from `COPYUID`) of the messages the batches moved, ascending.
fn moved_copies(batches: &[Batch]) -> Vec<u32> {
    let mut out: Vec<u32> = batches
        .iter()
        .filter(|b| matches!(b.phase, Phase::Moved | Phase::Expunged))
        .flat_map(|b| {
            b.copy_uid.iter().flat_map(move |c| {
                c.pairs
                    .iter()
                    .filter(move |(old, _)| b.outcome(*old) == ActionOutcome::Done)
                    .map(|(_, new)| *new)
            })
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}
