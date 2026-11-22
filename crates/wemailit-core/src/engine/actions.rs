//! Mail actions: changing flags and moving messages on the server.
//!
//! Every action follows the same order:
//!
//! 1. Check the request (size cap, ids) against the local store. Ids are looked
//!    up within the owner **and the named folder**: anything else is "not found".
//! 2. Take the account's sync lock (waiting at most
//!    [`EngineLimits::action_lock_wait`](super::EngineLimits::action_lock_wait)),
//!    so an action never interleaves with a sync of the same account.
//! 3. Change the server. Commands name messages by UID sets built from stored
//!    integers and folders through the IMAP string encoder, never from caller
//!    text.
//! 4. Check what the server reports, per message.
//! 5. Only then change the local store, to exactly what the server confirmed.
//!
//! Concurrency with other clients: flags are changed with `+FLAGS`/`-FLAGS`, which
//! touch only the named flag, so another client's change of a different flag is
//! never undone; for the same flag the last change wins (no `UNCHANGEDSINCE`:
//! there is nothing to merge for a single on/off flag). A message another client
//! moved or deleted meanwhile is reported as gone and removed locally.

use std::collections::{BTreeSet, HashMap};

use super::{folder_not_found, Access, Scope};
use crate::error::{Error, Result};
use crate::imap::conn::{Tagged, TaggedStatus};
use crate::imap::session::{uid_set, Changed, Selected, Session, StoreFlag};
use crate::model::{
    ActionOutcome, ActionReport, ActionResult, ActionSelection, ConversationId, FlagChange, Folder,
    FolderId, FolderRole, MessageFlags, MessageId, MoveTarget,
};
use crate::store::{ActionTarget, Moved};

/// The checked source of an action.
struct Source {
    folder: Folder,
    path: String,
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
            reason: done.text.clone(),
        },
    }
}

fn check(command: &'static str, done: &Tagged) -> Result<()> {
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

impl Scope {
    /// Checks the selection's size and folder, and finds its messages.
    async fn action_source(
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
    async fn open_source(
        &self,
        account: &crate::model::Account,
        source: &Source,
    ) -> Result<(Session, Selected)> {
        let mut session = self.login(account).await?;
        session.enable_qresync().await?;
        let selected = session.select(&source.path).await?;
        if selected.uidvalidity.is_none() || selected.uidvalidity != source.uidvalidity {
            session.logout().await;
            return Err(Error::CommandFailed {
                command: "SELECT",
                reason: "the folder changed on the server; sync it first".into(),
            });
        }
        if selected.read_only {
            session.logout().await;
            return Err(Error::Refused(
                "This folder is read-only on the mail server.".into(),
            ));
        }
        Ok((session, selected))
    }

    /// Runs `work` under the account's sync lock, the removal watch and the
    /// action time limit.
    async fn run_action<T, F, Fut>(&self, source: &Source, work: F) -> Result<T>
    where
        F: FnOnce(crate::model::Account) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        let limits = &self.inner().limits;
        let access = self
            .access(
                source.folder.account_id,
                Access::SyncWaitFor(limits.action_lock_wait),
            )
            .await?;
        let timeout = limits.action_timeout;
        let account = access.account.clone();
        access
            .interruptible(async move {
                tokio::time::timeout(timeout, work(account))
                    .await
                    .map_err(|_| Error::Timeout("changing mail (time limit reached)"))?
            })
            .await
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

    #[allow(clippy::too_many_lines)] // one server conversation, then its outcomes
    async fn store_flags(
        &self,
        source: Source,
        targets: Vec<ActionTarget>,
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
        let (source_ref, uids_ref, stores_ref) = (&source, &uids, &stores);
        let outcome = self
            .run_action(&source, |account| async move {
                let (mut session, _) = self.open_source(&account, source_ref).await?;
                let mut reported: HashMap<u32, (MessageFlags, Option<u64>)> = HashMap::new();
                let mut failure = None;
                for (add, flags) in stores_ref {
                    let Changed { done, fetched, .. } =
                        session.uid_store(uids_ref, *add, flags, false).await?;
                    if let Err(e) = check("UID STORE", &done) {
                        failure = Some(e);
                        break;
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
                // Messages the server sent no flags for: still there, or gone?
                let silent: Vec<u32> = uids_ref
                    .iter()
                    .copied()
                    .filter(|u| !reported.contains_key(u))
                    .collect();
                let present: BTreeSet<u32> = if silent.is_empty() || failure.is_some() {
                    BTreeSet::new()
                } else {
                    session
                        .uid_search(&format!("UID {}", uid_set(&silent)))
                        .await?
                        .into_iter()
                        .collect()
                };
                session.logout().await;
                Ok((reported, present, failure))
            })
            .await;
        let (reported, present, failure) = outcome?;
        if let Some(e) = failure {
            // The server refused (part of) the change. Flags it did report (from an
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
        let mut updates = Vec::new();
        let mut gone = Vec::new();
        let mut results = Vec::with_capacity(targets.len());
        for t in &targets {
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

    #[allow(clippy::too_many_lines)] // one server conversation, then its outcomes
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
        let (target_folder, target_path) = self.move_target(&source, target).await?;
        let uids: Vec<u32> = targets.iter().map(|t| t.uid).collect();
        let into_junk = target_folder.role == Some(FolderRole::Junk);
        let out_of_junk = source.folder.role == Some(FolderRole::Junk)
            && target_folder.role != Some(FolderRole::Trash);
        let (source_ref, uids, target_path) = (&source, &uids, &target_path);
        let server = self
            .run_action(&source, |account| async move {
                let (mut session, selected) = self.open_source(&account, source_ref).await?;
                // Decided before anything is changed: without MOVE and UIDPLUS a
                // move would need a plain EXPUNGE, which could also remove messages
                // another client marked \Deleted. Refuse instead.
                let use_move = session.has("MOVE");
                if !use_move && !session.has("UIDPLUS") {
                    session.logout().await;
                    return Err(Error::Refused(
                        "The mail server cannot move messages safely (it supports neither \
                         MOVE nor UIDPLUS)."
                            .into(),
                    ));
                }
                if selected.junk_keywords && (into_junk || out_of_junk) {
                    // Best effort, for the server's spam filter: a refusal does not
                    // stop the move.
                    let (add, remove) = if into_junk {
                        (StoreFlag::Junk, StoreFlag::NotJunk)
                    } else {
                        (StoreFlag::NotJunk, StoreFlag::Junk)
                    };
                    let _ = session.uid_store(uids, true, &[add], true).await?;
                    let _ = session.uid_store(uids, false, &[remove], true).await?;
                }
                let mut copied_not_removed = false;
                let copy_uid = if use_move {
                    let changed = session.uid_move(uids, target_path).await?;
                    check("UID MOVE", &changed.done)?;
                    changed.copy_uid
                } else {
                    let changed = session.uid_copy(uids, target_path).await?;
                    check("UID COPY", &changed.done)?;
                    let copy_uid = changed.copy_uid;
                    let deleted = session
                        .uid_store(uids, true, &[StoreFlag::Deleted], true)
                        .await?;
                    if deleted.done.status == TaggedStatus::Ok {
                        let expunged = session.uid_expunge(uids).await?;
                        if expunged.done.status != TaggedStatus::Ok {
                            copied_not_removed = true;
                            // Do not leave the originals marked for deletion.
                            let _ = session
                                .uid_store(uids, false, &[StoreFlag::Deleted], true)
                                .await?;
                        }
                    } else {
                        copied_not_removed = true;
                    }
                    copy_uid
                };
                let present: BTreeSet<u32> = session
                    .uid_search(&format!("UID {}", uid_set(uids)))
                    .await?
                    .into_iter()
                    .collect();
                session.logout().await;
                Ok((copy_uid, present, copied_not_removed))
            })
            .await;
        let (copy_uid, present, copied_not_removed) = server?;
        let new_uids: HashMap<u32, u32> = copy_uid
            .as_ref()
            .map_or_default(|c| c.pairs.iter().copied().collect());
        let mut moved = Vec::new();
        let mut gone = Vec::new();
        let mut outcomes = Vec::with_capacity(targets.len());
        for t in &targets {
            let outcome = if present.contains(&t.uid) {
                if copied_not_removed {
                    ActionOutcome::CopiedNotRemoved
                } else {
                    ActionOutcome::Failed
                }
            } else if copy_uid.is_some() && !new_uids.contains_key(&t.uid) {
                // Not copied, yet not there: another client removed it first.
                gone.push(t.uid);
                ActionOutcome::Gone
            } else {
                moved.push(Moved {
                    uid: t.uid,
                    new_uid: new_uids.get(&t.uid).copied(),
                });
                ActionOutcome::Done
            };
            outcomes.push((t.id, t.uid, outcome));
        }
        let source_id = source.folder.id;
        let target_id = target_folder.id;
        let validity = copy_uid.as_ref().map(|c| c.uidvalidity);
        let moved_for_store = moved.clone();
        let stored = self
            .db()
            .call(move |s| {
                s.remove_uids(source_id, &gone)?;
                s.apply_move(source_id, target_id, validity, &moved_for_store)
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
            })
            .collect();
        Ok(ActionReport {
            folder: source_id,
            target: Some(target_id),
            results,
        })
    }
}
