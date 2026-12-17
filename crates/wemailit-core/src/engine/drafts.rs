//! Drafts saved on the server: a draft is a message in the account's Drafts
//! folder, written with IMAP `APPEND` (`\Draft \Seen`) and carrying its own id
//! (`X-WeMailIt-Draft-Id`) and revision (`X-WeMailIt-Draft-Rev`).
//!
//! ## The Drafts folder
//!
//! [`Scope::find_drafts_folder`]: the folder the person chose for the account
//! (remembered by path), else the folder the server marks `\Drafts` (or, on a
//! server without SPECIAL-USE, the folder the name guess gives the Drafts role),
//! else a folder named exactly "Drafts" (top level or directly below INBOX).
//! A folder with another special use (Inbox, Sent, Trash, Junk, Archive, All,
//! Flagged) is never the Drafts folder, also not when chosen. Without one,
//! saving fails with [`Error::DraftsFolderMissing`]; a folder is only made when
//! the person asks ([`DraftsFolderChoice::Create`]).
//!
//! ## Saving
//!
//! A save names the copy it continues, its **direct predecessor**
//! ([`Draft::saved_copy`]). The new copy is always stored first, and its local
//! id found (by reading the folder again, else by its UID from `APPENDUID` or
//! its headers); only then does the predecessor go, and nothing else. Any other
//! copy of the same draft id in the folder (another tab, browser or device, or
//! another program) means the draft was changed elsewhere: it is kept, this
//! save becomes a new draft (a new draft id) and the result says so
//! ([`DraftNote::NewerCopyElsewhere`]). A predecessor that is gone, or not
//! found, is not removed; the save is stored all the same
//! ([`DraftNote::RemovedElsewhere`]). Copies this engine superseded but could
//! not remove (no UIDPLUS and no MOVE) stay in the folder, recorded as
//! superseded: they are not listed and are never a conflict.
//!
//! ## Permanent removal
//!
//! There are exactly two permanent removals: the predecessor of a draft after
//! the newer copy was saved (by `UID REPLACE`, or by `UID STORE` and `UID
//! EXPUNGE`), and a draft after its message was sent and the Sent copy saved.
//! Both pass [`Scope::check_fence`] **right before the removing command**, in
//! the same IMAP session:
//!
//! - the store lists the copy as one this engine wrote (`draft_copies`:
//!   account, folder path, draft id and the copy's own random `Message-ID`),
//!   and it is the copy being removed (the save's named predecessor, or the
//!   sent draft);
//! - the server reports, for that UID, exactly one `X-WeMailIt-Draft-Id` with
//!   the same id and exactly one `Message-ID` with the same value, and an
//!   `RFC822.SIZE` equal to the size the server reported for that copy right
//!   after it was saved (read in the same session as the save, not the bytes
//!   sent: a server may store a message with other line endings or rewritten
//!   headers). Another size means the copy was rewritten elsewhere: it is
//!   kept, and no longer ours. **No size** (none reported after the save, or
//!   none reported now) means the copy is never removed permanently: it is
//!   kept on the server, recorded as superseded (not listed, never a
//!   conflict), as on a server without UIDPLUS and MOVE. The stored UID
//!   and UIDVALIDITY are only where to look: a copy is found again by its draft
//!   id when they no longer lead to it, and is never trusted by them alone;
//! - `UID REPLACE` needs the server's REPLACE; `UID STORE +FLAGS.SILENT
//!   (\Deleted)` and `UID EXPUNGE` of that one UID need UIDPLUS. A plain
//!   `EXPUNGE` is never sent (it would also remove messages another program
//!   marked `\Deleted`). Without UIDPLUS the copy is moved to Trash (`UID
//!   MOVE`), or kept.
//!
//! A removal that fails takes `\Deleted` off again, is remembered
//! (`draft_copies.remove`) and tried again, checked again, at the next sync of
//! the account. A removal cut off between `\Deleted` and `UID EXPUNGE` (a
//! dropped connection, the time limit) leaves the mark on the verified copy;
//! the next sync passes the fence again and either finishes the removal or,
//! when the copy is now to be kept, takes the mark off. A draft of another
//! program that WeMailIt replaced or sent goes to Trash, never further.
//!
//! ## Copies being written
//!
//! A copy is recorded as "being written" before its `APPEND`. A later save of
//! the draft that finds such a copy on the server (by its own `Message-ID`)
//! treats it as a real copy: it is recorded as live, kept, listed, and the
//! save says the draft was changed elsewhere. One not found on the server
//! (the `APPEND` never happened) is forgotten.
//!
//! ## Round two
//!
//! Choosing which copy to keep after a change elsewhere (the copy not kept
//! goes to Trash) and Save To Sent are in [`round_two`]; neither adds a
//! permanent removal: Save To Sent retires the draft through
//! [`Scope::retire_after_send`], once its copy is in Sent.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::time::Instant;

use super::{
    blocking, check, check_draft, draft_size, folder_not_found, message_not_found, timed_out,
    Inner, Loaded, Scope,
};
use crate::compose::{
    compose_draft, ComposeEnv, Composed, Draft, DraftHeaders, DraftLink, ForwardProblem,
};
use crate::error::{Error, Result};
use crate::imap::conn::TaggedStatus;
use crate::imap::session::{is_draft_id, Session, StoreFlag};
use crate::mime::parse_message;
use crate::model::{
    Account, AccountId, Attachment, DraftSentState, EmailAddress, Folder, FolderId, FolderRole,
    MessageId,
};
use crate::owner::OwnerId;
use crate::store::{CopyState, DraftCopy, NewDraftCopy};

mod round_two;
pub use round_two::{ChoiceOutcome, DraftChoice, DraftChosen, DraftKeep, SavedToSent, TrashedCopy};

/// Drafts larger than this (bytes, as [`draft_size`] counts, with kept and
/// forwarded files) are saved automatically at most once every
/// [`LARGE_DRAFT_INTERVAL`] each.
pub const LARGE_DRAFT: usize = 5 * 1024 * 1024;
/// See [`LARGE_DRAFT`].
pub const LARGE_DRAFT_INTERVAL: Duration = Duration::from_secs(120);
/// Saves the person asked for (`manual`) of a draft over [`LARGE_DRAFT`] are
/// never held back by [`LARGE_DRAFT_INTERVAL`], but come at most once every
/// this long each, so a client cannot upload a large draft continuously.
pub const MANUAL_LARGE_DRAFT_INTERVAL: Duration = Duration::from_secs(10);
/// Removals still to be done that one sync of an account tries.
const REMOVALS_PER_SYNC: u32 = 20;
/// The most large-draft save times remembered engine-wide.
const MAX_LARGE_ENTRIES: usize = 10_000;
/// The name of a Drafts folder made on request.
const DRAFTS_NAME: &str = "Drafts";

/// The account's Drafts folder ([`OwnerHandle::drafts_folder`](crate::OwnerHandle::drafts_folder)).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DraftsFolder {
    /// The account.
    pub account_id: AccountId,
    /// The folder drafts are saved in; `None`: the account has none.
    pub folder: Option<Folder>,
    /// Whether the person chose it (rather than WeMailIt finding it).
    pub chosen: bool,
}

/// What to do about a missing Drafts folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DraftsFolderChoice {
    /// Make a folder "Drafts" on the mail server (marked `\Drafts` where the
    /// server allows it) and save drafts there.
    Create,
    /// Save drafts in this folder of the account.
    Choose(FolderId),
}

/// Something the person should know about a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DraftNote {
    /// The draft was changed elsewhere (another tab, browser, device or
    /// program) since this save's predecessor. Both copies are kept; this one
    /// was saved as a new draft ([`DraftSaved::draft_id`] is new), except
    /// after a From change, where the draft keeps its id in the new account.
    NewerCopyElsewhere,
    /// The saved copy this continued is gone from the server (sent or
    /// deleted elsewhere), or was not found. Nothing was removed; the draft
    /// was saved again.
    RemovedElsewhere,
}

/// What became of the copy a save replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OldCopy {
    /// There was none (a first save), or it was not there any more.
    None,
    /// Replaced in one step (`REPLACE`).
    Replaced,
    /// Removed after the new copy was saved.
    Removed,
    /// Moved to Trash: a draft of another program, or a server that cannot
    /// remove one message safely.
    MovedToTrash,
    /// Still there (the server could not remove it safely, it changed, or it
    /// is not this draft's): the Drafts folder keeps it.
    Kept,
    /// Being removed: tried again at the next sync.
    Pending,
}

/// What became of the draft a sent message was written in
/// ([`SentCopyHandle`](crate::SentCopyHandle)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DraftRemoval {
    /// It left the Drafts folder (removed, moved to Trash, or already gone).
    Removed,
    /// The copy in Sent was not saved: the draft stays as the person's copy.
    KeptHere,
    /// Not removed yet; tried again at the next sync.
    Removing,
    /// Another program's draft that could not be moved to Trash, or a server
    /// that can neither remove nor move it: it stays.
    NotRemoved,
}

/// The outcome of [`OwnerHandle::save_draft`](crate::OwnerHandle::save_draft).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DraftSaved {
    /// The draft's id: keep it for the next save (it changes when the draft
    /// was changed elsewhere, see [`DraftNote::NewerCopyElsewhere`]).
    pub draft_id: String,
    /// The saved revision, from 1.
    pub revision: u32,
    /// The Drafts folder it was saved in.
    pub folder_id: FolderId,
    /// The saved copy. Pass it as [`Draft::saved_copy`] next time.
    pub message_id: MessageId,
    /// When it was saved (Unix time).
    pub saved_at: i64,
    /// Something to tell the person, if anything.
    pub note: Option<DraftNote>,
    /// With [`DraftNote::NewerCopyElsewhere`]: the other copy, kept, when it
    /// is stored locally.
    pub other_copy: Option<MessageId>,
    /// What became of the copy this one replaced.
    pub old_copy: OldCopy,
    /// The saved copy's attachments, by their index in it: keep them next time
    /// with [`Draft::kept_attachments`] instead of sending them again.
    pub attachments: Vec<Attachment>,
}

/// How a reopened draft relates to another message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenedLinkKind {
    /// A reply (`In-Reply-To`).
    Reply,
    /// A forward (`X-Forwarded-Message-Id`).
    Forward,
}

/// The message a reopened draft replies to or forwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenedLink {
    /// Reply or forward.
    pub kind: OpenedLinkKind,
    /// The original's `Message-ID`, without angle brackets.
    pub message_id_header: String,
    /// The original, when it is stored in the draft's account.
    pub message: Option<MessageId>,
}

/// A saved draft, read back for the composer
/// ([`OwnerHandle::open_draft`](crate::OwnerHandle::open_draft)).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenedDraft {
    /// The draft message.
    pub message: MessageId,
    /// Its account (the From of the composer).
    pub account_id: AccountId,
    /// Its WeMailIt draft id; `None` for a draft of another program (saving
    /// it gives it one, and moves the old copy to Trash).
    pub draft_id: Option<String>,
    /// Its revision, with the id.
    pub revision: Option<u32>,
    /// The sender it was written as.
    pub from: Option<EmailAddress>,
    /// Recipients.
    pub to: Vec<EmailAddress>,
    /// Copies.
    pub cc: Vec<EmailAddress>,
    /// Blind copies.
    pub bcc: Vec<EmailAddress>,
    /// Subject.
    pub subject: String,
    /// The text.
    pub text: String,
    /// The HTML as stored: **not sanitised**. A host shows it only through
    /// its editor's own allow-list (the web composer's paste filter), never
    /// as a page.
    pub html: Option<String>,
    /// Its files, by index (keep them with [`Draft::kept_attachments`]).
    pub attachments: Vec<Attachment>,
    /// The original it replies to or forwards.
    pub link: Option<OpenedLink>,
    /// `false` for an encrypted or signed draft WeMailIt cannot rebuild: it
    /// opens to read only.
    pub editable: bool,
    /// When it was saved (Unix time: its `Date` header, else when the server
    /// received it), for comparing two copies.
    pub saved_at: Option<i64>,
}

/// One save per draft at a time, and the times of large saves.
#[derive(Debug, Default)]
pub(super) struct DraftState {
    saving: Mutex<HashSet<(OwnerId, String)>>,
    large: Mutex<HashMap<(OwnerId, String), Instant>>,
}

/// Holds the claim on a draft while it is saved; released when dropped.
struct SaveClaim {
    inner: Arc<Inner>,
    key: (OwnerId, String),
}

impl SaveClaim {
    fn take(inner: &Arc<Inner>, owner: &OwnerId, draft_id: &str) -> Result<Self> {
        let key = (owner.clone(), draft_id.to_owned());
        let mut saving = inner
            .drafts
            .saving
            .lock()
            .map_err(|_| Error::Internal("draft claims poisoned".into()))?;
        if !saving.insert(key.clone()) {
            return Err(Error::Busy(
                "This draft is being saved; try again in a moment".into(),
            ));
        }
        Ok(Self {
            inner: inner.clone(),
            key,
        })
    }
}

impl Drop for SaveClaim {
    fn drop(&mut self) {
        if let Ok(mut saving) = self.inner.drafts.saving.lock() {
            saving.remove(&self.key);
        }
    }
}

/// The resolved Drafts folder of an account.
#[derive(Debug, Clone)]
pub(super) struct DraftsPlace {
    pub folder: Folder,
    pub path: String,
    pub chosen: bool,
}

/// A draft, checked and ready to write.
struct SavePlan {
    draft_id: String,
    draft: Draft,
    identity: EmailAddress,
    threading: crate::compose::Threading,
    forwarded: Option<String>,
    place: DraftsPlace,
    /// The copy this continues (its direct predecessor), when found.
    base: Option<Base>,
    /// A predecessor was named but not found.
    base_gone: bool,
    revision: u32,
    /// Composed before anything is asked of the server (so a draft that
    /// cannot be written is refused first); again only on a conflict.
    composed: Composed,
    /// The Send Later time written into the copy, if any.
    send_at: Option<i64>,
}

/// Composes the copy to store, off the async threads.
async fn compose_copy(
    draft: &Draft,
    identity: &EmailAddress,
    threading: &crate::compose::Threading,
    headers: DraftHeaders,
) -> Result<Composed> {
    let (draft, identity, threading) = (draft.clone(), identity.clone(), threading.clone());
    let env = ComposeEnv::now()?;
    blocking(move || compose_draft(&draft, &identity, &threading, &env, &headers))
        .await
        .map_err(for_saving)
}

/// The copy a save continues.
#[derive(Debug, Clone)]
struct Base {
    /// The message it was found by.
    message: MessageId,
    account: AccountId,
    folder: FolderId,
    uidvalidity: Option<u32>,
    uid: u32,
    message_id_header: Option<String>,
    /// The store's record of it, when this engine wrote it **as this draft**.
    ours: Option<DraftCopy>,
}

/// What the fence found at a UID ([`Scope::check_fence`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fence {
    /// The copy the row describes: same draft id, same `Message-ID`, and the
    /// same size as the server reported right after it was saved.
    Ours,
    /// Same headers but another size: rewritten by another program.
    Changed,
    /// Same headers, but no size to compare (none was reported after the
    /// save, or none is reported now): never removed permanently; kept.
    Unsized,
    /// Not there, or another message.
    NotThere,
    /// The server did not answer usefully: nothing is decided.
    Unsure,
}

/// Turns a draft check's error into one worded for saving.
fn for_saving(err: Error) -> Error {
    match err {
        Error::InvalidDraft { field, reason } => Error::DraftNotSaved { field, reason },
        Error::ForwardRefused(_) => Error::DraftNotSaved {
            field: "forward_attachments",
            reason: "files of the original cannot be added".into(),
        },
        other => other,
    }
}

/// Every kept file by place, as not found (the saved copy is gone).
fn all_kept_missing(kept: &[u32]) -> Error {
    Error::KeptFilesRefused {
        problems: (0..kept.len())
            .map(|place| (place, ForwardProblem::NotFound))
            .collect(),
        copy_missing: true,
    }
}

/// The saved copy a draft keeps files or pictures from is gone: every kept
/// file as missing, or, when it keeps only pictures, its first picture.
fn copy_missing(draft: &Draft) -> Error {
    if draft.kept_attachments.is_empty() {
        Error::PictureRefused {
            kept: true,
            place: 0,
            problem: crate::compose::pictures::PictureProblem::NotFound,
        }
    } else {
        all_kept_missing(&draft.kept_attachments)
    }
}

/// The pictures in the text of a draft whose kept files and pictures are
/// gathered: the kept ones (taken from the copy) first, then the new ones,
/// each checked and cleaned off the async threads.
async fn ready_pictures(
    kept: Vec<crate::compose::pictures::OutgoingPicture>,
    new: Vec<crate::compose::pictures::OutgoingPicture>,
    html: Option<String>,
) -> Result<Vec<crate::compose::pictures::OutgoingPicture>> {
    if kept.is_empty() && new.is_empty() {
        // No bytes to walk: only the check that the text shows none of its own.
        return crate::compose::pictures::prepare_pictures(kept, new, html.as_deref());
    }
    blocking(move || crate::compose::pictures::prepare_pictures(kept, new, html.as_deref())).await
}

/// A kept-files refusal of [`crate::mime::kept_parts`], relabelled.
fn kept_refusal(err: Error) -> Error {
    match err {
        Error::ForwardRefused(problems) => Error::KeptFilesRefused {
            problems,
            copy_missing: false,
        },
        other => other,
    }
}

/// A new random draft id.
fn new_draft_id() -> Result<String> {
    Ok(ComposeEnv::now()?.unique)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Whether a folder named `name` (decoded) is "Drafts" at the top level or
/// directly below INBOX.
fn named_drafts(name: &str, delimiter: Option<&str>) -> bool {
    if name == DRAFTS_NAME {
        return true;
    }
    match delimiter.filter(|d| !d.is_empty()) {
        Some(d) => name
            .split_once(d)
            .is_some_and(|(top, rest)| top.eq_ignore_ascii_case("INBOX") && rest == DRAFTS_NAME),
        None => false,
    }
}

/// Whether a folder of this role may hold drafts: no special use, or Drafts.
fn may_hold_drafts(role: Option<FolderRole>) -> bool {
    matches!(role, None | Some(FolderRole::Drafts))
}

impl Scope {
    /// The account's Drafts folder (see the module docs), from the stored
    /// folder list.
    pub(super) async fn find_drafts_folder(
        &self,
        account: AccountId,
    ) -> Result<Option<DraftsPlace>> {
        let owner = self.owner.clone();
        self.db()
            .read(move |s| {
                let folders = s.folders(&owner, account)?;
                let choice = s.draft_folder_choice(account)?;
                let mut usable = Vec::with_capacity(folders.len());
                for f in folders {
                    // Never a folder with another special use, also not a
                    // chosen one that became one later.
                    if !f.selectable || !may_hold_drafts(f.role) {
                        continue;
                    }
                    if let Some(path) = s.folder_path(&owner, f.id)? {
                        usable.push((f, path));
                    }
                }
                let pick = |found: Option<&(Folder, String)>, chosen: bool| {
                    found.map(|(folder, path)| DraftsPlace {
                        folder: folder.clone(),
                        path: path.clone(),
                        chosen,
                    })
                };
                if let Some(choice) = choice {
                    if let Some(place) = pick(usable.iter().find(|(_, p)| *p == choice), true) {
                        return Ok(Some(place));
                    }
                }
                if let Some(place) = pick(
                    usable
                        .iter()
                        .find(|(f, _)| f.role == Some(FolderRole::Drafts)),
                    false,
                ) {
                    return Ok(Some(place));
                }
                Ok(pick(
                    usable.iter().find(|(f, _)| {
                        f.role.is_none() && named_drafts(&f.name, f.delimiter.as_deref())
                    }),
                    false,
                ))
            })
            .await
    }

    pub(crate) async fn drafts_folder(&self, account: AccountId) -> Result<DraftsFolder> {
        self.account(account).await?;
        let place = self.find_drafts_folder(account).await?;
        Ok(DraftsFolder {
            account_id: account,
            chosen: place.as_ref().is_some_and(|p| p.chosen),
            folder: place.map(|p| p.folder),
        })
    }

    pub(crate) async fn set_drafts_folder(
        &self,
        account: AccountId,
        choice: DraftsFolderChoice,
    ) -> Result<DraftsFolder> {
        self.account(account).await?;
        match choice {
            DraftsFolderChoice::Choose(id) => {
                let owner = self.owner.clone();
                let (folder, path) = self
                    .db()
                    .read(move |s| Ok((s.folder(&owner, id)?, s.folder_path(&owner, id)?)))
                    .await?;
                let (Some(folder), Some(path)) = (folder, path) else {
                    return Err(folder_not_found(id));
                };
                // Another account's folder reads like a missing one.
                if folder.account_id != account {
                    return Err(folder_not_found(id));
                }
                // Inbox, Sent, Trash, Junk, Archive, All, Flagged: real mail
                // (or none) is there, never drafts.
                if !folder.selectable || !may_hold_drafts(folder.role) {
                    return Err(Error::InvalidAction {
                        field: "folder",
                        reason: "Drafts cannot be saved in that folder.".into(),
                    });
                }
                self.db()
                    .call(move |s| s.set_draft_folder_choice(account, &path))
                    .await?;
            }
            DraftsFolderChoice::Create => {
                if self.find_drafts_folder(account).await?.is_none() {
                    self.run_detached(account, move |scope, access| async move {
                        let limit = scope.inner().limits.action_timeout;
                        tokio::time::timeout(limit, scope.create_drafts_folder(&access.account))
                            .await
                            .map_err(|_| timed_out())?
                    })
                    .await?;
                }
            }
        }
        self.note_change(account);
        self.drafts_folder(account).await
    }

    /// Makes the Drafts folder on the server, reads the folder list again and
    /// remembers the new folder as the account's choice. A folder of that
    /// name that is there already is used only when it has no other special
    /// use.
    async fn create_drafts_folder(&self, account: &Account) -> Result<()> {
        let account_id = account.id;
        let owner = self.owner.clone();
        // A server that keeps every folder below INBOX (Courier style) gets
        // the new one there too.
        let prefix = self
            .db()
            .read(move |s| {
                let folders = s.folders(&owner, account_id)?;
                Ok(folders.into_iter().find_map(|f| {
                    let d = f.delimiter.clone().filter(|d| !d.is_empty())?;
                    let below = format!("INBOX{d}");
                    (f.role.is_some_and(|r| r != FolderRole::Inbox)
                        && f.name.len() > below.len()
                        && f.name[..below.len()].eq_ignore_ascii_case(&below))
                    .then_some(below)
                }))
            })
            .await?;
        let path = format!("{}{DRAFTS_NAME}", prefix.unwrap_or_default());
        let mut session = self.login(account).await?;
        let done = session.create_mailbox(&path, true).await?;
        if done.status != TaggedStatus::Ok && done.code.as_deref() != Some("ALREADYEXISTS") {
            session.logout().await;
            return Err(Error::Refused(
                "The mail server did not make the Drafts folder.".into(),
            ));
        }
        let remote = session.list().await;
        session.logout().await;
        let remote = remote?;
        super::check_folder_list(&remote)?;
        let Some(made) = remote.iter().find(|f| f.path == path && f.selectable) else {
            return Err(Error::Refused(
                "The mail server did not make the Drafts folder.".into(),
            ));
        };
        if !may_hold_drafts(made.role) {
            return Err(Error::Refused(
                "A folder named Drafts is there, but the mail server uses it as another special \
                 folder."
                    .into(),
            ));
        }
        self.db()
            .call(move |s| {
                s.replace_folders(account_id, &remote)?;
                s.set_draft_folder_choice(account_id, &path)
            })
            .await
    }

    // ------------------------------------------------------------- opening

    pub(crate) async fn open_draft(&self, message: MessageId) -> Result<OpenedDraft> {
        let summary = self.message(message).await?;
        let place = self.find_drafts_folder(summary.account_id).await?;
        // Only a message in the account's Drafts folder opens as a draft: any
        // other id reads like a missing one.
        if place.as_ref().map(|p| p.folder.id) != Some(summary.folder_id) {
            return Err(message_not_found(message));
        }
        let raw = match self.load_message(message).await? {
            Loaded::Cached(raw) | Loaded::Downloaded(raw, _) => raw,
        };
        let content = blocking(move || crate::mime::parse_draft(&raw)).await?;
        let max_html = self.inner().limits.max_draft_size;
        let link = match (&content.in_reply_to, &content.forwarded) {
            (Some(id), _) => Some((OpenedLinkKind::Reply, id.clone())),
            (None, Some(id)) => Some((OpenedLinkKind::Forward, id.clone())),
            (None, None) => None,
        };
        let link = match link {
            Some((kind, header)) => {
                let (account, folder, h) = (summary.account_id, summary.folder_id, header.clone());
                let found = self
                    .db()
                    .read(move |s| s.linked_message(account, &h, folder))
                    .await?;
                Some(OpenedLink {
                    kind,
                    message_id_header: header,
                    message: found,
                })
            }
            None => None,
        };
        let marks = content.marks;
        Ok(OpenedDraft {
            message,
            account_id: summary.account_id,
            revision: marks.draft_id.as_ref().and(marks.revision),
            draft_id: marks.draft_id,
            from: content.from,
            to: content.to,
            cc: content.cc,
            bcc: content.bcc,
            subject: content.subject,
            text: content.text,
            html: content.html.filter(|h| h.len() <= max_html),
            attachments: content.attachments,
            link,
            editable: !content.sealed,
            saved_at: summary.date,
        })
    }

    // -------------------------------------------------------------- saving

    pub(crate) async fn save_draft(
        &self,
        account: AccountId,
        draft_id: Option<String>,
        draft: Draft,
        manual: bool,
    ) -> Result<DraftSaved> {
        // Not saved over while its scheduled send is going out (E4); the
        // Send Later paths refuse that on their own.
        self.refuse_while_scheduled_sending(draft_id.clone(), Vec::new())
            .await?;
        self.save_draft_at(account, draft_id, draft, manual, None)
            .await
    }

    /// [`Self::save_draft`], writing the Send Later time `send_at` into the
    /// copy ([`crate::later::SEND_AT_HEADER`]) when given.
    pub(crate) async fn save_draft_at(
        &self,
        account: AccountId,
        draft_id: Option<String>,
        mut draft: Draft,
        manual: bool,
        send_at: Option<i64>,
    ) -> Result<DraftSaved> {
        if draft_id.as_deref().is_some_and(|id| !is_draft_id(id)) {
            return Err(Error::DraftNotSaved {
                field: "draft_id",
                reason: "the draft id is not one WeMailIt gave".into(),
            });
        }
        let limits = self.inner().limits.clone();
        check_draft(&draft, &limits).map_err(for_saving)?;
        let account_info = self.account(account).await?;
        let place = self
            .find_drafts_folder(account)
            .await?
            .ok_or(Error::DraftsFolderMissing)?;
        let (base, base_gone) = self.predecessor(&mut draft, draft_id.as_deref()).await?;
        let draft_id = match (draft_id, base.as_ref().and_then(|b| b.ours.as_ref())) {
            (Some(id), _) => id,
            (None, Some(ours)) => ours.draft_id.clone(),
            (None, None) => new_draft_id()?,
        };
        let rows = {
            let id = draft_id.clone();
            self.db()
                .read(move |s| s.draft_copies(account, &id))
                .await?
        };
        let _claim = SaveClaim::take(&self.engine.inner, &self.owner, &draft_id)?;
        // The same-account rule of sending: a reply or forward links only to
        // a message of the account it is saved in.
        let threading = self.threading_for(account, draft.link).await?;
        let forwarded = match draft.link {
            Some(DraftLink::Forward(id)) => self.message(id).await?.message_id_header,
            _ => None,
        };
        let draft = self.gather_files(draft, base.as_ref(), &limits).await?;
        // Large with every file counted (kept and forwarded ones too). A
        // draft not known here yet is paced by its account, so a client that
        // leaves the id out (or makes one up) is paced all the same.
        let large = draft_size(&draft) > LARGE_DRAFT;
        let pace_key = if rows.is_empty() {
            format!("account:{}", account.0)
        } else {
            draft_id.clone()
        };
        // Automatic saves: every two minutes. Saves the person asked for are
        // never held back by that, but have a short pace of their own.
        let manual_key = format!("manual:{pace_key}");
        match (large, manual) {
            (true, true) => self.check_large(&manual_key, MANUAL_LARGE_DRAFT_INTERVAL, true)?,
            (true, false) => self.check_large(&pace_key, LARGE_DRAFT_INTERVAL, false)?,
            (false, _) => {}
        }
        let revision = rows
            .iter()
            .map(|r| r.revision)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let identity = EmailAddress {
            name: Some(account_info.config.display_name.clone()),
            address: account_info.config.email.clone(),
        };
        let composed = compose_copy(
            &draft,
            &identity,
            &threading,
            DraftHeaders {
                draft_id: draft_id.clone(),
                revision,
                forwarded: forwarded.clone(),
                send_at,
            },
        )
        .await?;
        let plan = SavePlan {
            draft_id,
            draft,
            identity,
            threading,
            forwarded,
            place,
            base,
            base_gone,
            revision,
            composed,
            send_at,
        };
        let saved = self
            .run_detached(account, move |scope, access| async move {
                let limit = scope.inner().limits.action_timeout;
                let saved = tokio::time::timeout(limit, scope.save_locked(&access.account, plan))
                    .await
                    .map_err(|_| timed_out())??;
                drop(access);
                Ok(saved)
            })
            .await?;
        if large {
            let mut keys = vec![pace_key, saved.draft_id.clone()];
            if manual {
                keys.extend([manual_key, format!("manual:{}", saved.draft_id)]);
            }
            self.note_large(&keys);
        }
        Ok(saved)
    }

    /// The copy a save continues. One that is gone (or not found, or not
    /// this person's) is no predecessor: nothing is removed, the draft is
    /// saved all the same (the `bool`: it was named but not found). Its files
    /// cannot be kept, though.
    async fn predecessor(
        &self,
        draft: &mut Draft,
        draft_id: Option<&str>,
    ) -> Result<(Option<Base>, bool)> {
        let Some(id) = draft.saved_copy else {
            return Ok((None, false));
        };
        let found = self.find_base(id, draft_id).await?;
        if found.is_some() {
            return Ok((found, false));
        }
        if !draft.kept_attachments.is_empty() || !draft.kept_pictures.is_empty() {
            return Err(copy_missing(draft));
        }
        draft.saved_copy = None;
        Ok((None, true))
    }

    /// Refuses a large draft saved again within `interval` of the last save
    /// noted under `key`, with the time left.
    fn check_large(&self, key: &str, interval: Duration, manual: bool) -> Result<()> {
        let large = self
            .inner()
            .drafts
            .large
            .lock()
            .map_err(|_| Error::Internal("large draft times poisoned".into()))?;
        if let Some(at) = large.get(&(self.owner.clone(), key.to_owned())) {
            let elapsed = at.elapsed();
            if elapsed < interval {
                return Err(Error::DraftPaced {
                    retry_after: interval.saturating_sub(elapsed),
                    manual,
                });
            }
        }
        Ok(())
    }

    fn note_large(&self, keys: &[String]) {
        let Ok(mut large) = self.inner().drafts.large.lock() else {
            return;
        };
        if large.len() >= MAX_LARGE_ENTRIES {
            large.retain(|_, at| at.elapsed() < LARGE_DRAFT_INTERVAL);
        }
        let now = Instant::now();
        for key in keys {
            if large.len() < MAX_LARGE_ENTRIES {
                large.insert((self.owner.clone(), key.clone()), now);
            }
        }
    }

    /// The copy a save continues: a message of this owner in its account's
    /// Drafts folder. `None` for any other id (also another owner's), and for
    /// a copy this engine wrote as **another** draft (it is never a
    /// predecessor of this one).
    async fn find_base(&self, id: MessageId, draft_id: Option<&str>) -> Result<Option<Base>> {
        let summary = match self.message(id).await {
            Ok(summary) => summary,
            Err(Error::NotFound { .. }) => return Ok(None),
            Err(e) => return Err(e),
        };
        let place = self.find_drafts_folder(summary.account_id).await?;
        if place.map(|p| p.folder.id) != Some(summary.folder_id) {
            return Ok(None);
        }
        let owner = self.owner.clone();
        let Some(location) = self
            .db()
            .read(move |s| s.message_location(&owner, id))
            .await?
        else {
            return Ok(None);
        };
        let row = match summary.message_id_header.clone() {
            Some(header) => {
                let account = summary.account_id;
                self.db()
                    .read(move |s| s.draft_copy_by_message_id(account, &header))
                    .await?
            }
            None => None,
        };
        if row
            .as_ref()
            .is_some_and(|r| draft_id.is_some_and(|d| r.draft_id != d))
        {
            return Ok(None);
        }
        let ours = row.filter(|r| r.folder_path == location.folder_path);
        Ok(Some(Base {
            message: id,
            account: summary.account_id,
            folder: summary.folder_id,
            uidvalidity: location.uidvalidity,
            uid: location.uid,
            message_id_header: summary.message_id_header,
            ours,
        }))
    }

    /// [`Self::find_base`] for a send or a retirement: not found is an error.
    async fn draft_base(&self, id: MessageId) -> Result<Base> {
        self.find_base(id, None)
            .await?
            .ok_or_else(|| message_not_found(id))
    }

    /// The draft with all its files as attachments, in this order: kept from
    /// the saved copy, the original's (a forward's first save), uploaded.
    async fn gather_files(
        &self,
        mut draft: Draft,
        base: Option<&Base>,
        limits: &super::EngineLimits,
    ) -> Result<Draft> {
        let each = limits.max_attachment_size;
        let mut files = Vec::new();
        let mut kept_pictures = Vec::new();
        if !draft.kept_attachments.is_empty() || !draft.kept_pictures.is_empty() {
            let (Some(id), Some(_)) = (draft.saved_copy, base) else {
                return Err(copy_missing(&draft));
            };
            let raw = match self.load_message(id).await {
                Ok(Loaded::Cached(raw) | Loaded::Downloaded(raw, _)) => raw,
                Err(Error::BodyTooLarge { limit, .. }) => {
                    return Err(Error::DraftNotSaved {
                        field: "draft",
                        reason: format!(
                            "the saved draft is larger than WeMailIt downloads ({limit} bytes)"
                        ),
                    })
                }
                Err(Error::NotFound { .. }) => return Err(copy_missing(&draft)),
                Err(e) => return Err(e),
            };
            let raw = std::sync::Arc::new(raw);
            if !draft.kept_attachments.is_empty() {
                let indices = std::mem::take(&mut draft.kept_attachments);
                let room = limits.max_draft_size.saturating_sub(draft_size(&draft));
                let raw = raw.clone();
                let kept = blocking(move || crate::mime::kept_parts(&raw, &indices, each, room))
                    .await
                    .map_err(|err| for_saving(kept_refusal(err)))?;
                files.extend(kept);
            }
            if !draft.kept_pictures.is_empty() {
                let wanted = std::mem::take(&mut draft.kept_pictures);
                let used = files
                    .iter()
                    .fold(draft_size(&draft), |n, a| n.saturating_add(a.data.len()));
                let room = limits.max_draft_size.saturating_sub(used);
                kept_pictures = blocking(move || crate::mime::kept_pictures(&raw, &wanted, room))
                    .await
                    .map_err(for_saving)?;
            }
        }
        if !draft.forward_attachments.is_empty() {
            let Some(DraftLink::Forward(original)) = draft.link else {
                return Err(Error::Internal("forwarded files without a forward".into()));
            };
            let indices = std::mem::take(&mut draft.forward_attachments);
            let used = files
                .iter()
                .fold(draft_size(&draft), |n, a| n.saturating_add(a.data.len()));
            let room = limits.max_draft_size.saturating_sub(used);
            let forwarded = self
                .forwarded_attachments(original, indices, room)
                .await
                .map_err(for_saving)?;
            files.extend(forwarded);
        }
        files.append(&mut draft.attachments);
        draft.attachments = files;
        let new_pictures = std::mem::take(&mut draft.pictures);
        draft.pictures = ready_pictures(kept_pictures, new_pictures, draft.html.clone()).await?;
        // The real sizes, now that every file is here.
        check_draft(
            &Draft {
                saved_copy: None,
                ..draft.clone()
            },
            limits,
        )
        .map_err(for_saving)?;
        Ok(draft)
    }

    /// For a send that continues the saved draft `copy` of the draft
    /// `draft_id`: checks it is a message of this owner in a Drafts folder
    /// and, when this engine wrote it, that it was written as **that** draft
    /// (`None` never matches a copy this engine wrote), before anything is
    /// sent. Then takes the files `kept` from it, within `room` bytes. A copy
    /// that is gone, or does not match, fails like a missing one (with every
    /// kept file as missing).
    pub(super) async fn sent_draft_files(
        &self,
        copy: MessageId,
        draft_id: Option<&str>,
        kept: Vec<u32>,
        kept_pictures: Vec<crate::compose::pictures::KeptPicture>,
        room: usize,
    ) -> Result<(
        Vec<crate::compose::OutgoingAttachment>,
        Vec<crate::compose::pictures::OutgoingPicture>,
    )> {
        let base = if draft_id.is_some_and(|d| !is_draft_id(d)) {
            None
        } else {
            self.find_base(copy, draft_id).await?
        };
        // Without a draft id, only a draft of another program (no row here)
        // may be named: every copy this engine wrote has one.
        let base = base.filter(|b| draft_id.is_some() || b.ours.is_none());
        let missing = |kept: &[u32]| {
            if kept.is_empty() {
                Error::PictureRefused {
                    kept: true,
                    place: 0,
                    problem: crate::compose::pictures::PictureProblem::NotFound,
                }
            } else {
                all_kept_missing(kept)
            }
        };
        if base.is_none() {
            return Err(if kept.is_empty() && kept_pictures.is_empty() {
                message_not_found(copy)
            } else {
                missing(&kept)
            });
        }
        if kept.is_empty() && kept_pictures.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let raw = match self.load_message(copy).await {
            Ok(Loaded::Cached(raw) | Loaded::Downloaded(raw, _)) => raw,
            Err(Error::BodyTooLarge { limit, .. }) => {
                return Err(Error::InvalidDraft {
                    field: "draft",
                    reason: format!(
                        "the saved draft is larger than WeMailIt downloads ({limit} bytes)"
                    ),
                })
            }
            Err(Error::NotFound { .. }) => return Err(missing(&kept)),
            Err(e) => return Err(e),
        };
        let each = self.inner().limits.max_attachment_size;
        blocking(move || {
            let files = if kept.is_empty() {
                Vec::new()
            } else {
                crate::mime::kept_parts(&raw, &kept, each, room).map_err(kept_refusal)?
            };
            let used = files
                .iter()
                .fold(0usize, |n, a| n.saturating_add(a.data.len()));
            let pictures = if kept_pictures.is_empty() {
                Vec::new()
            } else {
                crate::mime::kept_pictures(&raw, &kept_pictures, room.saturating_sub(used))?
            };
            Ok((files, pictures))
        })
        .await
    }

    /// The save, under the account's sync lock (see the module docs).
    async fn save_locked(&self, account: &Account, plan: SavePlan) -> Result<DraftSaved> {
        let base = plan.base.clone();
        let account_id = account.id;
        let folder = plan.place.folder.id;
        let mut session = self.login(account).await?;
        let saved = self.save_steps(&mut session, account_id, plan).await;
        session.logout().await;
        let mut saved = saved?;

        // The predecessor in another account or folder (the From changed):
        // retired there after this save, unless the draft changed there.
        if let Some(b) = base
            .as_ref()
            .filter(|b| b.account != account_id || b.folder != folder)
        {
            if saved.note != Some(DraftNote::NewerCopyElsewhere) {
                let (outcome, others) = self.retire_elsewhere(b).await;
                saved.old_copy = outcome;
                if others {
                    saved.note = Some(DraftNote::NewerCopyElsewhere);
                }
            }
        }
        self.note_change(account_id);
        self.inner().html_cache.forget_owner(&self.owner);
        self.inner().kept_loads.forget_owner(&self.owner);
        Ok(saved)
    }

    /// The server conversation of a save, in `session` of `account_id`.
    #[allow(clippy::too_many_lines)] // one server conversation, step by step
    async fn save_steps(
        &self,
        session: &mut Session,
        account_id: AccountId,
        plan: SavePlan,
    ) -> Result<DraftSaved> {
        let SavePlan {
            mut draft_id,
            draft,
            identity,
            threading,
            forwarded,
            place,
            base,
            base_gone,
            mut revision,
            mut composed,
            send_at,
        } = plan;
        session.enable_qresync().await?;
        let selected = session.select(&place.path).await?;
        if selected.read_only {
            return Err(Error::Refused(
                "The Drafts folder is read-only on the mail server.".into(),
            ));
        }
        let Some(validity) = selected.uidvalidity else {
            return Err(Error::protocol("the Drafts folder has no UIDVALIDITY"));
        };

        // Every copy of this draft on the server: the predecessor, copies
        // this engine superseded, and anything else (changed elsewhere).
        let rows = {
            let id = draft_id.clone();
            self.db()
                .read(move |s| s.draft_copies(account_id, &id))
                .await?
        };
        let found = session.search_draft_id(&draft_id).await?;
        let marks = if found.is_empty() {
            Vec::new()
        } else {
            session.draft_marks(&found).await?
        };
        // The copy this continues, when it lives here.
        let base_here = base
            .as_ref()
            .filter(|b| b.account == account_id && b.folder == place.folder.id);
        let pred_row = base_here.and_then(|b| b.ours.as_ref());
        let mut pred: Option<(u32, DraftCopy)> = None;
        let mut other_header: Option<String> = None;
        let mut elsewhere = false;
        // Copies recorded as being written that are on the server: (row,
        // UID, size reported now).
        let mut written: Vec<(i64, u32, Option<u64>)> = Vec::new();
        for (uid, m) in &marks {
            if m.draft_id.as_deref() != Some(draft_id.as_str()) {
                // `HEADER` search matches part of a value: not this draft.
                continue;
            }
            // The very copy this save continues, written by WeMailIt on
            // another device (no record here: a draft opened from there, or
            // the other copy chosen after a conflict): the predecessor, not a
            // change elsewhere. It goes to Trash below, never further.
            if base_here.is_some_and(|b| {
                b.ours.is_none()
                    && b.uidvalidity == Some(validity)
                    && b.uid == *uid
                    && b.message_id_header.is_some()
                    && b.message_id_header == m.message_id
            }) {
                continue;
            }
            let row = rows.iter().find(|r| {
                r.folder_path == place.path
                    && m.message_id.as_deref() == Some(r.message_id.as_str())
            });
            match row {
                Some(r) if pred_row.is_some_and(|p| p.row == r.row) => {
                    pred = Some((*uid, r.clone()));
                }
                // A save cut off after its APPEND (or whose answer was lost):
                // its copy is there and may hold what no other copy does. A
                // real copy: kept, listed, and the draft changed elsewhere.
                Some(r) if r.state == CopyState::Writing => {
                    written.push((r.row, *uid, m.size));
                    elsewhere = true;
                    if other_header.is_none() {
                        other_header.clone_from(&m.message_id);
                    }
                }
                // Ours, and already replaced: superseded or being removed.
                // Not a conflict.
                Some(r) if r.remove || r.state != CopyState::Live => {}
                // Another live copy of this draft: another tab, browser or
                // device, or another program.
                _ => {
                    elsewhere = true;
                    if other_header.is_none() {
                        other_header.clone_from(&m.message_id);
                    }
                }
            }
        }
        // Copies being written: found ones are live copies from now on;
        // ones not on the server (the APPEND never happened) are forgotten.
        let lost: Vec<i64> = rows
            .iter()
            .filter(|r| {
                r.state == CopyState::Writing
                    && r.folder_path == place.path
                    && !written.iter().any(|(row, _, _)| *row == r.row)
            })
            .map(|r| r.row)
            .collect();
        if !written.is_empty() || !lost.is_empty() {
            self.db()
                .call(move |s| {
                    for (row, uid, size) in written {
                        s.set_draft_copy_uid(row, validity, uid)?;
                        s.set_draft_copy_size(row, size)?;
                        s.set_draft_copy_state(row, CopyState::Live)?;
                    }
                    for row in lost {
                        s.forget_draft_copy(row)?;
                    }
                    Ok(())
                })
                .await?;
        }
        let mut note = None;
        if elsewhere {
            // Changed elsewhere: keep everything, save this as a new draft.
            note = Some(DraftNote::NewerCopyElsewhere);
            draft_id = new_draft_id()?;
            revision = 1;
            pred = None;
            composed = compose_copy(
                &draft,
                &identity,
                &threading,
                DraftHeaders {
                    draft_id: draft_id.clone(),
                    revision,
                    forwarded,
                    send_at,
                },
            )
            .await?;
        } else if base_gone || (pred_row.is_some() && pred.is_none()) {
            note = Some(DraftNote::RemovedElsewhere);
        }
        drop(draft);

        // The new copy, recorded first (as being written), so a save cut off
        // after the APPEND does not leave a copy that reads as another
        // device's. Its size is the one the server reports, read below.
        let new_row = {
            let (id, mid, path) = (
                draft_id.clone(),
                composed.message_id.clone(),
                place.path.clone(),
            );
            self.db()
                .call(move |s| {
                    s.record_draft_copy(&NewDraftCopy {
                        account_id,
                        draft_id: &id,
                        message_id: &mid,
                        folder_path: &path,
                        uidvalidity: None,
                        uid: None,
                        revision,
                        state: CopyState::Writing,
                        size: None,
                    })
                })
                .await?
        };
        // `UID REPLACE` only for the predecessor, checked by the fence right
        // before it.
        let replace = match &pred {
            Some((uid, row)) if session.has("REPLACE") => {
                (self.check_fence(session, *uid, row).await.0 == Fence::Ours).then_some(*uid)
            }
            _ => None,
        };
        let done = match replace {
            Some(uid) => {
                session
                    .uid_replace(uid, &place.path, &composed.sent_copy)
                    .await?
            }
            None => {
                session
                    .append_draft(&place.path, &composed.sent_copy)
                    .await?
            }
        };
        if done.status != TaggedStatus::Ok {
            // Nothing was stored.
            self.db()
                .call(move |s| s.forget_draft_copy(new_row))
                .await?;
            return Err(match done.code.as_deref() {
                Some("OVERQUOTA") => Error::MailboxFull,
                _ => check(
                    if replace.is_some() {
                        "UID REPLACE"
                    } else {
                        "APPEND"
                    },
                    &done,
                )
                .err()
                .unwrap_or_else(|| Error::Internal("a refused save".into())),
            });
        }
        let new_uid = done
            .append_uid
            .filter(|(v, _)| *v == validity)
            .map(|(_, uid)| uid);

        // The new copy's local id. Without it the predecessor stays: the
        // client could not name this copy next time.
        let (message_id, uid) = self
            .stored_copy(session, &place, validity, new_uid, &draft_id, &composed)
            .await?;
        // The size the server reports for the copy, in this session: the
        // fence compares later reads with this, not with the bytes sent.
        let size = self.reported_size(session, uid, &composed.message_id).await;
        self.db()
            .call(move |s| {
                s.set_draft_copy_uid(new_row, validity, uid)?;
                s.set_draft_copy_size(new_row, size)?;
                s.set_draft_copy_state(new_row, CopyState::Live)
            })
            .await?;

        // The predecessor, and nothing else.
        let mut old_copy = OldCopy::None;
        let folder = place.folder.id;
        if let Some((uid, row)) = &pred {
            if replace == Some(*uid) {
                let r = row.row;
                let gone = *uid;
                self.db()
                    .call(move |s| {
                        s.forget_draft_copy(r)?;
                        s.remove_uids(folder, &[gone])?;
                        Ok(())
                    })
                    .await?;
                old_copy = OldCopy::Replaced;
            } else {
                let r = row.row;
                self.db()
                    .call(move |s| s.set_draft_copy_remove(r, true))
                    .await?;
                let (outcome, changed) = self.remove_verified(session, account_id, *uid, row).await;
                old_copy = outcome;
                if changed {
                    // Rewritten by another program: kept, and it is not ours.
                    note = Some(DraftNote::NewerCopyElsewhere);
                } else if outcome == OldCopy::Kept {
                    // No UIDPLUS and no MOVE: it stays, recorded as
                    // superseded, so it is neither listed nor a conflict.
                    self.db().call(move |s| s.supersede_draft_copy(r)).await?;
                }
                if matches!(
                    outcome,
                    OldCopy::Removed | OldCopy::MovedToTrash | OldCopy::None
                ) {
                    let gone = *uid;
                    self.db()
                        .call(move |s| s.remove_uids(folder, &[gone]).map(drop))
                        .await?;
                }
            }
        } else if !elsewhere {
            if let Some(b) = base_here.filter(|b| b.ours.is_none()) {
                // A draft of another program: it goes to Trash, never
                // further, and only the very message opened.
                old_copy = self.trash_foreign(session, account_id, b, validity).await;
                if old_copy == OldCopy::MovedToTrash {
                    let gone = b.uid;
                    self.db()
                        .call(move |s| s.remove_uids(folder, &[gone]).map(drop))
                        .await?;
                }
            }
        }
        let other_copy = match other_header {
            Some(header) => {
                self.db()
                    .read(move |s| s.message_by_header(folder, &header))
                    .await?
            }
            None => None,
        };
        let raw = std::mem::take(&mut composed.sent_copy);
        drop(composed);
        let attachments = blocking(move || parse_message(MessageId(0), &raw))
            .await
            .map_or_default(|p| p.body.attachments);
        Ok(DraftSaved {
            draft_id,
            revision,
            folder_id: folder,
            message_id,
            saved_at: now(),
            note,
            other_copy,
            old_copy,
            attachments,
        })
    }

    /// The local id and UID of the copy just appended: by reading the folder
    /// again; else by its UID (`APPENDUID`, or found by its headers in this
    /// session) read alone. An error when it cannot be known.
    async fn stored_copy(
        &self,
        session: &mut Session,
        place: &DraftsPlace,
        validity: u32,
        new_uid: Option<u32>,
        draft_id: &str,
        composed: &Composed,
    ) -> Result<(MessageId, u32)> {
        let folder = place.folder.id;
        let refreshed = self
            .refresh_sent(session, folder, &place.path, composed)
            .await;
        if let Err(err) = &refreshed {
            tracing::warn!(
                owner = %self.owner,
                folder = %folder,
                code = self.client_error(err).code.as_str(),
                "reading the Drafts folder after a save failed; reading the new copy alone"
            );
        }
        let header = composed.message_id.clone();
        let lookup = |header: String| async move {
            let owner = self.owner.clone();
            let Some(id) = self
                .db()
                .read(move |s| s.message_by_header(folder, &header))
                .await?
            else {
                return Ok(None);
            };
            Ok::<_, Error>(
                self.db()
                    .read(move |s| s.message_location(&owner, id))
                    .await?
                    .filter(|l| l.uidvalidity == Some(validity))
                    .map(|l| (id, l.uid)),
            )
        };
        if let Some(found) = lookup(header.clone()).await? {
            return Ok(found);
        }
        // Read the new copy alone, in a freshly selected Drafts folder.
        let selected = session.select(&place.path).await?;
        if selected.uidvalidity != Some(validity) {
            return Err(Error::protocol("the Drafts folder changed while saving"));
        }
        let uid = if let Some(uid) = new_uid {
            uid
        } else {
            let found = session.search_draft_id(draft_id).await?;
            let marks = if found.is_empty() {
                Vec::new()
            } else {
                session.draft_marks(&found).await?
            };
            marks
                .into_iter()
                .find(|(_, m)| {
                    m.draft_id.as_deref() == Some(draft_id)
                        && m.message_id.as_deref() == Some(header.as_str())
                })
                .map(|(uid, _)| uid)
                .ok_or_else(|| Error::protocol("the saved draft was not found again"))?
        };
        let stored_validity = self
            .db()
            .read(move |s| s.sync_state(folder))
            .await?
            .uidvalidity;
        if stored_validity != Some(validity) {
            return Err(Error::protocol("the Drafts folder is not synced yet"));
        }
        let items = crate::sync::new_message_items(session.condstore(), false);
        let fetched = session.uid_fetch(&uid.to_string(), &items, None).await?;
        let messages: Vec<crate::store::NewMessage> = fetched
            .iter()
            .filter(|f| f.uid == uid && f.envelope.is_some())
            .map(crate::sync::to_new_message)
            .collect();
        let max = self.inner().limits.max_messages_per_account;
        self.db()
            .call(move |s| s.insert_messages_capped(folder, &messages, max).map(drop))
            .await?;
        lookup(header)
            .await?
            .ok_or_else(|| Error::protocol("the saved draft could not be read back"))
    }

    /// The `RFC822.SIZE` the server reports for `uid` of the selected folder,
    /// when it is the copy with this `Message-ID`; `None` when it reports
    /// none (or cannot be asked): that copy is then never removed for good.
    async fn reported_size(&self, session: &mut Session, uid: u32, header: &str) -> Option<u64> {
        match session.draft_marks(&[uid]).await {
            Ok(marks) => marks
                .into_iter()
                .find(|(u, m)| *u == uid && m.message_id.as_deref() == Some(header))
                .and_then(|(_, m)| m.size),
            Err(err) => {
                tracing::warn!(
                    owner = %self.owner,
                    code = self.client_error(&err).code.as_str(),
                    "reading the size of a saved draft failed; it is kept when replaced"
                );
                None
            }
        }
    }

    /// Moves the message `base` (in the selected folder) to Trash, after
    /// checking it is still the message that was opened.
    async fn trash_foreign(
        &self,
        session: &mut Session,
        account: AccountId,
        base: &Base,
        validity: u32,
    ) -> OldCopy {
        if base.uidvalidity != Some(validity) {
            return OldCopy::Kept;
        }
        let same = match session.draft_marks(&[base.uid]).await {
            Ok(marks) => marks.into_iter().any(|(uid, m)| {
                uid == base.uid && m.message_id.is_some() && m.message_id == base.message_id_header
            }),
            Err(_) => false,
        };
        if !same {
            return OldCopy::Kept;
        }
        self.to_trash(session, account, base.uid).await
    }

    /// Moves `uid` of the selected folder to the account's Trash (`UID MOVE`);
    /// keeps it without MOVE or Trash.
    async fn to_trash(&self, session: &mut Session, account: AccountId, uid: u32) -> OldCopy {
        if !session.has("MOVE") {
            return OldCopy::Kept;
        }
        let owner = self.owner.clone();
        let trash = self
            .db()
            .read(move |s| {
                let found = s
                    .folders(&owner, account)?
                    .into_iter()
                    .find(|f| f.role == Some(FolderRole::Trash) && f.selectable);
                match found {
                    Some(f) => s.folder_path(&owner, f.id),
                    None => Ok(None),
                }
            })
            .await;
        let Ok(Some(trash)) = trash else {
            return OldCopy::Kept;
        };
        match session.uid_move(&[uid], &trash).await {
            Ok(moved) if moved.done.status == TaggedStatus::Ok => OldCopy::MovedToTrash,
            _ => OldCopy::Kept,
        }
    }

    /// **The fence** (see the module docs): whether `uid` in the selected
    /// folder is, right now, the copy `row`. Asked right before every
    /// permanent removal. The `bool`: the copy carries `\Deleted` (only told
    /// when its headers are the row's).
    async fn check_fence(&self, session: &mut Session, uid: u32, row: &DraftCopy) -> (Fence, bool) {
        let Ok(marks) = session.draft_marks(&[uid]).await else {
            return (Fence::Unsure, false);
        };
        let Some((_, m)) = marks.into_iter().find(|(u, _)| *u == uid) else {
            return (Fence::NotThere, false);
        };
        if m.draft_id.as_deref() != Some(row.draft_id.as_str())
            || m.message_id.as_deref() != Some(row.message_id.as_str())
        {
            return (Fence::NotThere, false);
        }
        let fence = match (row.size, m.size) {
            (Some(recorded), Some(now)) if recorded == now => Fence::Ours,
            (Some(_), Some(_)) => Fence::Changed,
            // Fails safe: without a size to compare, nothing is removed.
            _ => Fence::Unsized,
        };
        (fence, m.deleted)
    }

    /// Takes `\Deleted` off `uid` (a copy the fence just checked by its
    /// headers) when it carries it: a removal cut off earlier left it, and
    /// the copy is now kept. Failures are only logged.
    async fn unmark(&self, session: &mut Session, uid: u32, deleted: bool) {
        if !deleted {
            return;
        }
        let taken = session
            .uid_store(&[uid], false, &[StoreFlag::Deleted], true)
            .await;
        if !matches!(&taken, Ok(t) if t.done.status == TaggedStatus::Ok) {
            tracing::warn!(owner = %self.owner, "taking \\Deleted off a kept draft failed");
        }
    }

    /// **The** permanent removal (see the module docs): `uid` in the selected
    /// folder, once [`Self::check_fence`] finds it to be `row`. Forgets the row
    /// once the copy is gone; leaves it marked for removal when that could not
    /// be finished. Also says whether the copy was rewritten elsewhere (then
    /// it is kept and its row forgotten: it is no longer ours).
    pub(super) async fn remove_verified(
        &self,
        session: &mut Session,
        account: AccountId,
        uid: u32,
        row: &DraftCopy,
    ) -> (OldCopy, bool) {
        let r = row.row;
        let forget = || async move {
            if let Err(err) = self.db().call(move |s| s.forget_draft_copy(r)).await {
                tracing::warn!(owner = %self.owner, error = %err, "forgetting a draft copy failed");
            }
        };
        let keep = || async move {
            if let Err(err) = self
                .db()
                .call(move |s| s.set_draft_copy_remove(r, false))
                .await
            {
                tracing::warn!(owner = %self.owner, error = %err, "keeping a draft copy failed");
            }
        };
        let (fence, deleted) = self.check_fence(session, uid, row).await;
        match fence {
            Fence::Ours => {}
            Fence::NotThere => {
                forget().await;
                return (OldCopy::None, false);
            }
            Fence::Changed => {
                self.unmark(session, uid, deleted).await;
                forget().await;
                return (OldCopy::Kept, true);
            }
            Fence::Unsized => {
                // Never removed for good without the size: kept (the caller
                // records it as superseded, so it is no conflict).
                self.unmark(session, uid, deleted).await;
                keep().await;
                return (OldCopy::Kept, false);
            }
            Fence::Unsure => return (OldCopy::Pending, false),
        }
        if !session.has("UIDPLUS") {
            // Never a plain EXPUNGE: to Trash, or kept.
            let outcome = self.to_trash(session, account, uid).await;
            if outcome == OldCopy::MovedToTrash {
                forget().await;
            } else {
                self.unmark(session, uid, deleted).await;
                keep().await;
            }
            return (outcome, false);
        }
        let marked = session
            .uid_store(&[uid], true, &[StoreFlag::Deleted], true)
            .await;
        if !matches!(&marked, Ok(m) if m.done.status == TaggedStatus::Ok) {
            return (OldCopy::Pending, false);
        }
        let expunged = session.uid_expunge(&[uid]).await;
        let gone = match expunged {
            Ok(e) if e.done.status == TaggedStatus::Ok => session
                .present(&[uid])
                .await
                .is_ok_and(|p| !p.contains(&uid)),
            _ => false,
        };
        if gone {
            forget().await;
            return (OldCopy::Removed, false);
        }
        // Not removed: take the mark off again, so no other program's
        // expunge removes it unseen.
        let _ = session
            .uid_store(&[uid], false, &[StoreFlag::Deleted], true)
            .await;
        (OldCopy::Pending, false)
    }

    /// Retires the copy `row` in a session of its account: finds it in its
    /// folder (by its stored UID when that still leads to it, else by its
    /// draft id), checks it is that copy, and removes it. A copy no longer
    /// there is forgotten. With `alone`, a copy that is not the only live
    /// copy of its draft there is kept (the draft changed there), and the
    /// second value says so.
    pub(super) async fn retire_copy(
        &self,
        session: &mut Session,
        account: AccountId,
        row: &DraftCopy,
        alone: bool,
    ) -> Result<(OldCopy, bool)> {
        let selected = session.select(&row.folder_path).await?;
        let Some(validity) = selected.uidvalidity else {
            return Ok((OldCopy::Pending, false));
        };
        if selected.read_only {
            return Ok((OldCopy::Pending, false));
        }
        let matches = |m: &crate::imap::session::DraftMarks| {
            m.draft_id.as_deref() == Some(row.draft_id.as_str())
                && m.message_id.as_deref() == Some(row.message_id.as_str())
        };
        let mut found = None;
        if let (Some(uid), Some(v)) = (row.uid, row.uidvalidity) {
            if v == validity {
                found = session
                    .draft_marks(&[uid])
                    .await?
                    .into_iter()
                    .find(|(u, m)| *u == uid && matches(m))
                    .map(|(u, _)| u);
            }
        }
        if found.is_none() || alone {
            // The stored UID does not lead to it (any more): look for it by
            // its draft id, so a wrong UID never strands it.
            let candidates = session.search_draft_id(&row.draft_id).await?;
            let marks = if candidates.is_empty() {
                Vec::new()
            } else {
                session.draft_marks(&candidates).await?
            };
            if found.is_none() {
                found = marks.iter().find(|(_, m)| matches(m)).map(|(u, _)| *u);
            }
            if alone {
                let (id, acct) = (row.draft_id.clone(), row.account_id);
                let rows = self.db().read(move |s| s.draft_copies(acct, &id)).await?;
                let others = marks.iter().any(|(_, m)| {
                    m.draft_id.as_deref() == Some(row.draft_id.as_str())
                        && !matches(m)
                        && !rows.iter().any(|r| {
                            m.message_id.as_deref() == Some(r.message_id.as_str())
                                && (r.remove || r.state != CopyState::Live)
                        })
                });
                if others {
                    // Kept. A mark left by an earlier try that was cut off
                    // comes off, once the fence finds it to be this copy.
                    if let Some(uid) = found {
                        let (fence, deleted) = self.check_fence(session, uid, row).await;
                        if matches!(fence, Fence::Ours | Fence::Changed | Fence::Unsized) {
                            self.unmark(session, uid, deleted).await;
                        }
                    }
                    let r = row.row;
                    self.db()
                        .call(move |s| s.set_draft_copy_remove(r, false))
                        .await?;
                    return Ok((OldCopy::Kept, true));
                }
            }
        }
        let Some(uid) = found else {
            let r = row.row;
            self.db().call(move |s| s.forget_draft_copy(r)).await?;
            return Ok((OldCopy::None, false));
        };
        let (outcome, changed) = self.remove_verified(session, account, uid, row).await;
        Ok((outcome, changed))
    }

    /// Retires a predecessor in another account or folder after a save (the
    /// From changed): its own copy is removed (marked first, so a failure is
    /// retried at the next sync) when it is still the only live copy of the
    /// draft there; another program's goes to Trash. The second value says
    /// the draft changed there (both kept).
    async fn retire_elsewhere(&self, base: &Base) -> (OldCopy, bool) {
        let account = base.account;
        if let Some(row) = &base.ours {
            // Marked with `alone`, so the retry at the next sync makes the
            // same "only live copy there" check.
            let r = row.row;
            if self
                .db()
                .call(move |s| s.set_draft_copy_remove_alone(r))
                .await
                .is_err()
            {
                return (OldCopy::Kept, false);
            }
        }
        let retried = base.ours.is_some();
        let base = base.clone();
        let outcome = self
            .run_detached(account, move |scope, access| async move {
                let limit = scope.inner().limits.action_timeout;
                tokio::time::timeout(limit, async {
                    let mut session = scope.login(&access.account).await?;
                    let outcome = if let Some(row) = &base.ours {
                        scope.retire_copy(&mut session, account, row, true).await
                    } else {
                        let owner = scope.owner.clone();
                        let folder = base.folder;
                        let path = scope
                            .db()
                            .read(move |s| s.folder_path(&owner, folder))
                            .await?
                            .ok_or_else(|| folder_not_found(folder))?;
                        let selected = session.select(&path).await?;
                        if let (Some(v), false) = (selected.uidvalidity, selected.read_only) {
                            Ok((
                                scope.trash_foreign(&mut session, account, &base, v).await,
                                false,
                            ))
                        } else {
                            Ok((OldCopy::Kept, false))
                        }
                    };
                    session.logout().await;
                    if let Ok((OldCopy::Removed | OldCopy::MovedToTrash | OldCopy::None, _)) =
                        &outcome
                    {
                        let (folder, uid) = (base.folder, base.uid);
                        scope
                            .db()
                            .call(move |s| s.remove_uids(folder, &[uid]).map(drop))
                            .await?;
                    }
                    scope.note_change(account);
                    outcome
                })
                .await
                .map_err(|_| timed_out())?
            })
            .await;
        outcome.unwrap_or_else(|err| {
            tracing::warn!(
                owner = %self.owner,
                account = %account,
                code = self.client_error(&err).code.as_str(),
                "retiring a draft in another account failed"
            );
            // WeMailIt's own copy is tried again at that account's next sync;
            // another program's stays.
            if retried {
                (OldCopy::Pending, false)
            } else {
                (OldCopy::Kept, false)
            }
        })
    }

    /// After a send whose Sent copy was saved: retires the draft it came
    /// from, in the session of the sending account (`account`), and says
    /// what became of it. The draft `copy` was checked to be this owner's
    /// before the send. A draft that stays (`not_removed`) is listed as kept
    /// here.
    pub(super) async fn retire_after_send(
        &self,
        session: &mut Session,
        account: AccountId,
        copy: MessageId,
    ) -> DraftRemoval {
        self.retire_sent_as(session, account, copy, DraftSentState::KeptHere)
            .await
    }

    /// [`Self::retire_after_send`], with a draft that stays marked `stays`:
    /// [`DraftSentState::KeptHere`] after a send, [`DraftSentState::InSent`]
    /// after Save To Sent (the message is in Sent now).
    pub(super) async fn retire_sent_as(
        &self,
        session: &mut Session,
        account: AccountId,
        copy: MessageId,
        stays: DraftSentState,
    ) -> DraftRemoval {
        let outcome = self.retire_sent_draft(session, account, copy).await;
        let removal = match outcome {
            Ok(OldCopy::Removed | OldCopy::MovedToTrash | OldCopy::None) => DraftRemoval::Removed,
            Ok(OldCopy::Pending) => DraftRemoval::Removing,
            // Kept, or the draft was replaced (another tab or device saved
            // over it while the message was sent) or is gone: nothing is
            // removed, and the newer copy stays.
            Ok(_) | Err(Error::NotFound { .. }) => DraftRemoval::NotRemoved,
            Err(ref err) => {
                tracing::warn!(
                    owner = %self.owner,
                    account = %account,
                    code = self.client_error(err).code.as_str(),
                    "retiring the sent message's draft failed"
                );
                // "Removing" only when the next sync really removes it.
                if self.removal_marked(copy).await {
                    DraftRemoval::Removing
                } else {
                    DraftRemoval::NotRemoved
                }
            }
        };
        tracing::debug!(
            owner = %self.owner,
            account = %account,
            outcome = ?removal,
            "the sent message's draft was retired"
        );
        match removal {
            DraftRemoval::Removing => {
                self.mark_sent_draft(copy, DraftSentState::Removing).await;
            }
            // WeMailIt's own copy that stays (no size to check, or a server
            // that can neither remove nor move it): listed as kept here.
            // After Save To Sent: listed as in Sent instead.
            DraftRemoval::NotRemoved => {
                self.mark_sent_draft(copy, stays).await;
            }
            DraftRemoval::Removed | DraftRemoval::KeptHere => {}
        }
        removal
    }

    /// Whether the draft `copy` is WeMailIt's own and marked to be removed
    /// (so the next sync of its account removes it).
    pub(super) async fn removal_marked(&self, copy: MessageId) -> bool {
        matches!(
            self.find_base(copy, None).await,
            Ok(Some(Base { ours: Some(row), .. })) if row.remove
        )
    }

    /// Records on the draft `copy` (WeMailIt's own) why it is still in the
    /// Drafts folder after its message was sent. Only logged when it fails.
    pub(super) async fn mark_sent_draft(&self, copy: MessageId, state: DraftSentState) {
        let row = match self.find_base(copy, None).await {
            Ok(Some(base)) => base.ours.map(|r| r.row),
            _ => None,
        };
        let Some(r) = row else { return };
        let account = match self.message(copy).await {
            Ok(m) => m.account_id,
            Err(_) => return,
        };
        if let Err(err) = self
            .db()
            .call(move |s| s.set_draft_copy_sent(r, Some(state)))
            .await
        {
            tracing::warn!(owner = %self.owner, error = %err, "marking a sent draft failed");
            return;
        }
        self.note_change(account);
    }

    async fn retire_sent_draft(
        &self,
        session: &mut Session,
        account: AccountId,
        copy: MessageId,
    ) -> Result<OldCopy> {
        let base = self.draft_base(copy).await?;
        if let Some(row) = &base.ours {
            let r = row.row;
            self.db()
                .call(move |s| s.set_draft_copy_remove(r, true))
                .await?;
            if base.account != account {
                // Sent from another account: that account's next sync, or
                // its next save, retires it.
                return Ok(OldCopy::Pending);
            }
            let (outcome, _) = self.retire_copy(session, account, row, false).await?;
            self.forget_local(&base, outcome).await;
            self.note_change(account);
            return Ok(outcome);
        }
        if base.account != account {
            return Ok(OldCopy::Kept);
        }
        let owner = self.owner.clone();
        let folder = base.folder;
        let path = self
            .db()
            .read(move |s| s.folder_path(&owner, folder))
            .await?
            .ok_or_else(|| folder_not_found(folder))?;
        let selected = session.select(&path).await?;
        let outcome = if let (Some(v), false) = (selected.uidvalidity, selected.read_only) {
            self.trash_foreign(session, account, &base, v).await
        } else {
            OldCopy::Kept
        };
        self.forget_local(&base, outcome).await;
        self.note_change(account);
        Ok(outcome)
    }

    /// After a sent draft left the server (removed, moved to Trash, or found
    /// gone): drops its stored row at once, so the same saved copy cannot be
    /// named again before the next sync. Only the local store changes.
    async fn forget_local(&self, base: &Base, outcome: OldCopy) {
        if !matches!(
            outcome,
            OldCopy::Removed | OldCopy::MovedToTrash | OldCopy::None
        ) {
            return;
        }
        let (folder, uid) = (base.folder, base.uid);
        if let Err(err) = self.db().call(move |s| s.remove_uids(folder, &[uid])).await {
            tracing::warn!(owner = %self.owner, error = %err, "forgetting a sent draft locally failed");
        }
    }

    /// Records a wrong UID for every copy of `draft_id` (as if the stored
    /// place were stale).
    #[cfg(test)]
    pub(crate) async fn misplace_draft_copy_for_tests(
        &self,
        account: AccountId,
        draft_id: &str,
        uid: u32,
    ) {
        let id = draft_id.to_owned();
        self.db()
            .call(move |s| {
                for row in s.draft_copies(account, &id)? {
                    let validity = row.uidvalidity.unwrap_or(1);
                    s.set_draft_copy_uid(row.row, validity, uid)?;
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    /// Drops the stored message `id` (as a sync would once it left the
    /// server).
    #[cfg(test)]
    pub(crate) async fn forget_message_for_tests(&self, id: MessageId) {
        let owner = self.owner.clone();
        let summary = self.message(id).await.unwrap();
        let folder = summary.folder_id;
        self.db()
            .call(move |s| {
                let uid = s.message_location(&owner, id)?.unwrap().uid;
                s.remove_uids(folder, &[uid]).map(drop)
            })
            .await
            .unwrap();
    }

    /// At a sync: the removals still to be done for `account` (at most
    /// [`REMOVALS_PER_SYNC`]), each checked again. Failures are only logged.
    pub(super) async fn retire_pending(&self, session: &mut Session, account: AccountId) {
        // Sent messages kept for Save To Sent past their time, or beyond the
        // limits, go (their drafts stay, without Save To Sent).
        if let Err(err) = self
            .db()
            .call(move |s| s.sweep_sent_copies_now(account))
            .await
        {
            tracing::warn!(owner = %self.owner, error = %err, "dropping old kept sent messages failed");
        }
        let rows = match self
            .db()
            .read(move |s| s.pending_draft_removals(account, REMOVALS_PER_SYNC))
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(owner = %self.owner, error = %err, "reading draft removals failed");
                return;
            }
        };
        for row in rows {
            // A From change's copy: kept when the draft changed there since
            // (the same check as the first try).
            match self.retire_copy(session, account, &row, row.alone).await {
                Ok((OldCopy::Kept, false)) => self.kept_at_sync(&row).await,
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(
                        owner = %self.owner,
                        account = %account,
                        code = self.client_error(&err).code.as_str(),
                        "a draft removal failed; tried again at the next sync"
                    );
                    if err.breaks_connection() {
                        return;
                    }
                }
            }
        }
    }

    /// A copy the sync was to remove but keeps (no size to check, or a
    /// server that can neither remove nor move it): a replaced copy is
    /// recorded as superseded (not listed, never a conflict); a sent draft
    /// stays listed as kept here. A From change's copy stays as it is.
    async fn kept_at_sync(&self, row: &DraftCopy) {
        if row.alone {
            return;
        }
        let (r, sent) = (row.row, row.sent);
        let done = self
            .db()
            .call(move |s| {
                if sent {
                    // Already in Sent (Save To Sent): it stays so marked.
                    s.mark_draft_copy_kept(r)
                } else {
                    s.supersede_draft_copy(r)
                }
            })
            .await;
        if let Err(err) = done {
            tracing::warn!(owner = %self.owner, error = %err, "keeping a draft copy failed");
        }
    }
}
