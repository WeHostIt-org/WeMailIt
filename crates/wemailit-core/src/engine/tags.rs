//! Tags on mail (design/mockups/tags.html): putting a tag's keyword on
//! messages and taking it off, and reading where keywords are.
//!
//! A tag change runs like a flag change ([`super::actions`]): checked against
//! the store (the owner **and the named folder**), under the account's sync
//! lock, in a task of its own, the server first and the store only with what
//! the server confirmed. Differences:
//!
//! - The keyword is a checked [`Keyword`] (D2, D22): the host looked it up
//!   in the person's own list by tag id; the engine never takes keyword text
//!   from a client, and the IMAP command checks the atom once more.
//! - **D8.** Before putting a keyword on, the engine reads the folder's
//!   `PERMANENTFLAGS` in the same session: when it has no `\*` and does not
//!   list the keyword, the folder keeps no new keywords and the change is
//!   refused before anything is sent ([`Error::Refused`]). Taking a keyword
//!   off is always tried. What each folder said is remembered (in memory,
//!   per engine) so the tag list can grey tags a folder will not take
//!   ([`Scope::keyword_rules`]).
//! - **Read-Only Folder.** A folder the server opens read-only
//!   (`[READ-ONLY]` on `SELECT`) is refused before anything is sent (as
//!   every change, [`Scope::open_source`]), and remembered as read-only, so
//!   the tag menu shows the folder's Read-Only Folder state instead of
//!   failing after the click. A sync opens each folder with `SELECT` too:
//!   what it saw is remembered when the folder limits tags (read-only, or
//!   keeping no new keywords) and forgotten when it does not.
//! - **D15.** Each message's earlier state (whether it had the keyword just
//!   before, read with `UID FETCH (FLAGS)` right before the `UID STORE`) is
//!   returned in [`crate::model::FlagState::keyword`], so Undo puts every
//!   message back exactly as it was.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Mutex;

use super::actions::{check, timed_out};
use super::{folder_not_found, Scope};
use crate::error::{Error, Result};
use crate::imap::session::{uid_batches, uid_set, Changed, MAX_UID_SET_LEN};
use crate::model::{
    Account, ActionOutcome, ActionReport, ActionResult, ActionSelection, FlagState, FolderId,
    MessageFlags, Paging, SearchPage,
};
use crate::store::ActionTarget;
use crate::tags::{Keyword, KeywordChange, KeywordCount, KeywordPlaces, KeywordRules};

/// The refusal for a folder that keeps no new keywords (D8).
pub(crate) const NOT_ACCEPTED: &str = "This folder does not accept new tags: the mail server \
     keeps a limited number of different tags in each folder, and this one is full. Tags \
     already used here still work.";

/// What each folder's `PERMANENTFLAGS` said about keywords when WeMailIt last
/// opened it to change tags (D8). Folder ids are never reused, so an entry
/// can only be stale, never another folder's.
///
/// Bounded (security review L4): only keywords that could be tags are kept
/// (each passes [`Keyword::new`], so at most 50 bytes, and the session keeps
/// at most 200 a folder), and past [`Self::MAX_FOLDERS`] the folder
/// remembered longest ago is forgotten, one at a time, so one person's
/// folders never wipe what is known about everyone else's.
#[derive(Debug, Default)]
pub(crate) struct KeywordRulesMemory(Mutex<RulesMap>);

#[derive(Debug, Default)]
struct RulesMap {
    rules: HashMap<FolderId, KeywordRules>,
    /// Folders in the order they were first remembered.
    order: VecDeque<FolderId>,
}

impl KeywordRulesMemory {
    /// The most folders remembered (at most about 10 KB each).
    const MAX_FOLDERS: usize = 2_000;

    fn get(&self, folder: FolderId) -> Option<KeywordRules> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .rules
            .get(&folder)
            .cloned()
    }

    fn put(&self, folder: FolderId, mut rules: KeywordRules) {
        rules.keywords.retain(|k| Keyword::new(k).is_ok());
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !map.rules.contains_key(&folder) {
            while map.order.len() >= Self::MAX_FOLDERS {
                match map.order.pop_front() {
                    Some(oldest) => {
                        map.rules.remove(&oldest);
                    }
                    None => break,
                }
            }
            map.order.push_back(folder);
        }
        map.rules.insert(folder, rules);
    }

    fn forget(&self, folder: FolderId) {
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.rules.remove(&folder).is_some() {
            map.order.retain(|f| *f != folder);
        }
    }

    /// What a sync's read-write open of `folder` said (the Read-Only Folder
    /// state and D8). Only a folder that limits tags is remembered; one that
    /// allows every tag is forgotten, so a folder that became writable again
    /// is no longer shown read-only, and folders without limits take no room.
    pub(crate) fn note_synced(&self, folder: FolderId, rules: Option<&KeywordRules>) {
        match rules {
            Some(rules) if rules.limits_tags() => self.put(folder, rules.clone()),
            Some(_) => self.forget(folder),
            None => {}
        }
    }

    /// A folder the server opened read-only when WeMailIt meant to change
    /// mail in it.
    pub(crate) fn note_read_only(&self, folder: FolderId, rules: Option<&KeywordRules>) {
        let mut rules = rules.cloned().unwrap_or(KeywordRules {
            read_only: true,
            any_new: true,
            keywords: Vec::new(),
        });
        rules.read_only = true;
        self.put(folder, rules);
    }
}

fn has_keyword(flags: &MessageFlags, keyword: &Keyword) -> bool {
    flags
        .keywords
        .iter()
        .any(|k| k.eq_ignore_ascii_case(keyword.as_str()))
}

impl Scope {
    /// Puts a tag's keyword on the selected messages, or takes it off.
    pub(crate) async fn set_keyword(
        &self,
        selection: ActionSelection,
        change: KeywordChange,
    ) -> Result<ActionReport> {
        let (source, targets) = self.action_source(&selection).await?;
        let account = source.folder.account_id;
        self.run_detached(account, move |scope, access| async move {
            access
                .interruptible(scope.set_keyword_locked(
                    &access.account,
                    &source,
                    &targets,
                    &change,
                ))
                .await
        })
        .await
    }

    /// The tag change, under the sync lock: the server first, then the store.
    #[allow(clippy::too_many_lines)] // one server conversation, then its outcomes
    async fn set_keyword_locked(
        &self,
        account: &Account,
        source: &super::actions::Source,
        targets: &[ActionTarget],
        change: &KeywordChange,
    ) -> Result<ActionReport> {
        let folder = source.folder.id;
        let uids: Vec<u32> = targets.iter().map(|t| t.uid).collect();
        let keyword = &change.keyword;
        let timeout = self.inner().limits.flag_action_timeout;
        let mut reported: HashMap<u32, (MessageFlags, Option<u64>)> = HashMap::new();
        let mut before: HashMap<u32, FlagState> = HashMap::new();
        let server = tokio::time::timeout(timeout, async {
            let (mut session, _) = self.open_source(account, source).await?;
            if let Some(rules) = session.keyword_rules().cloned() {
                let accepted = rules.accepts(keyword.as_str());
                self.inner().keyword_rules.put(folder, rules);
                if change.add && !accepted {
                    session.logout().await;
                    return Err(Error::Refused(NOT_ACCEPTED.into()));
                }
            }
            let mut failure = None;
            for batch in uid_batches(&uids, MAX_UID_SET_LEN) {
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
                                keyword: Some(has_keyword(&flags, keyword)),
                            },
                        );
                    }
                }
                let Changed { done, fetched, .. } = session
                    .uid_store_keyword(batch, change.add, keyword, false)
                    .await?;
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
            // Messages the STORE answered without their flags: read the
            // flags again and judge from what the server has now (security
            // review L3), never from what was asked for.
            let silent: Vec<u32> = uids
                .iter()
                .copied()
                .filter(|u| !reported.contains_key(u))
                .collect();
            let mut present = BTreeSet::new();
            if failure.is_none() {
                for batch in uid_batches(&silent, MAX_UID_SET_LEN) {
                    for f in session
                        .uid_fetch(&uid_set(batch), "UID FLAGS", None)
                        .await?
                    {
                        present.insert(f.uid);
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
            session.logout().await;
            Ok::<_, Error>((present, failure))
        })
        .await;
        let present = match server {
            Ok(Ok((present, None))) => present,
            Ok(Ok((_, Some(e))) | Err(e)) => {
                self.keep_reported(folder, reported).await?;
                return Err(e);
            }
            Err(_) => {
                self.keep_reported(folder, reported).await?;
                return Err(timed_out());
            }
        };
        let mut updates = Vec::new();
        let mut gone = Vec::new();
        let mut results = Vec::with_capacity(targets.len());
        for t in targets {
            let outcome = if let Some((flags, modseq)) = reported.get(&t.uid) {
                updates.push((t.uid, flags.clone(), *modseq));
                // The server reported the message's flags: done only when
                // they show the change (a server that did not keep the
                // keyword reports it missing).
                if has_keyword(flags, keyword) == change.add {
                    ActionOutcome::Done
                } else {
                    ActionOutcome::Failed
                }
            } else if present.contains(&t.uid) {
                // There, but its flags were not given even when asked:
                // nothing is recorded as changed.
                ActionOutcome::Failed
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
        self.note_change(source.folder.account_id);
        Ok(ActionReport {
            folder,
            target: None,
            results,
        })
    }

    /// After a refusal or a cut: the flags the server did report are its
    /// state; keep them.
    async fn keep_reported(
        &self,
        folder: FolderId,
        reported: HashMap<u32, (MessageFlags, Option<u64>)>,
    ) -> Result<()> {
        let updates: Vec<(u32, MessageFlags, Option<u64>)> = reported
            .into_iter()
            .map(|(uid, (flags, modseq))| (uid, flags, modseq))
            .collect();
        self.db()
            .call(move |s| s.update_flags(folder, &updates))
            .await
            .map(drop)
    }

    /// What `folder`'s mail server said about keeping keywords the last time
    /// WeMailIt opened it read-write (D8, Read-Only Folder; see the module
    /// docs); `None` when not known, or when the last sync found no limit.
    pub(crate) async fn keyword_rules(&self, folder: FolderId) -> Result<Option<KeywordRules>> {
        let owner = self.owner.clone();
        let info = self
            .db()
            .read(move |s| s.folder(&owner, folder))
            .await?
            .ok_or_else(|| folder_not_found(folder))?;
        self.check_visible(info.account_id, folder_not_found(folder))
            .await?;
        Ok(self.inner().keyword_rules.get(folder))
    }

    /// Every keyword on the owner's messages in the accounts this scope sees,
    /// in folders other than Junk and Trash, with counts (system flags and
    /// marks left out).
    pub(crate) async fn keyword_counts(&self) -> Result<Vec<KeywordCount>> {
        let accounts: Vec<_> = self.accounts().await?.into_iter().map(|a| a.id).collect();
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.keyword_counts(&owner, &accounts))
            .await
    }

    /// The counts of `keywords` only (the listed tags), by name.
    pub(crate) async fn keyword_counts_of(
        &self,
        keywords: Vec<Keyword>,
    ) -> Result<Vec<KeywordCount>> {
        let accounts: Vec<_> = self.accounts().await?.into_iter().map(|a| a.id).collect();
        let owner = self.owner.clone();
        let names: Vec<String> = keywords
            .iter()
            .map(|k| k.as_str().to_ascii_lowercase())
            .collect();
        self.db()
            .read(move |s| s.keyword_counts_of(&owner, &accounts, &names))
            .await
    }

    /// A tag's own list (D9): conversations with a message carrying
    /// `keyword`, in every account this scope sees and every folder except
    /// Junk and Trash, newest first.
    pub(crate) async fn keyword_conversations(
        &self,
        keyword: Keyword,
        paging: Paging,
    ) -> Result<SearchPage> {
        let limit = self.inner().limits.max_search_results;
        let paging = Paging {
            offset: paging.offset,
            limit: paging.limit.clamp(1, limit),
        };
        let accounts: Vec<_> = self.accounts().await?.into_iter().map(|a| a.id).collect();
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.keyword_conversations(&owner, &accounts, keyword.as_str(), paging))
            .await
    }

    /// Where `keyword` is, folder by folder, in every folder except Trash
    /// (for taking a tag off all mail, D16).
    pub(crate) async fn keyword_places(&self, keyword: Keyword) -> Result<KeywordPlaces> {
        let accounts: Vec<_> = self.accounts().await?.into_iter().map(|a| a.id).collect();
        let owner = self.owner.clone();
        self.db()
            .read(move |s| s.keyword_places(&owner, &accounts, keyword.as_str()))
            .await
    }
}
