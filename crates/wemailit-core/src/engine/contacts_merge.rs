//! Finding and merging duplicate contacts (Contacts round five,
//! `design/mockups/contact-lists-and-merge.html` decisions 8 to 17).
//!
//! - **Finding** reads the stored index of one account only (decision 9,
//!   review M6: names, addresses and numbers, never whole cards): nothing
//!   is asked of a server. Not The Same Person is remembered here (decision
//!   11). With `of`, `contact_duplicates` answers for one contact (the
//!   card's Possible Duplicate line) from the people who share an address,
//!   a name or a number with it, without comparing the whole account.
//! - **What can be merged** (decision 12): two to five people of writable
//!   address books of one account. Copy Details Into (read-only contacts,
//!   other accounts) changes only the kept contact.
//! - **Order of writing** (decision 16), each write only over the version
//!   read: (1) copies of every card the merge changes go under Recently
//!   Deleted, all or none, with what each step writes (the merge's
//!   journal); (2) the kept contact is saved (`If-Match`); (3) each list
//!   that named a merged-away contact is pointed to the kept one
//!   (`If-Match`), with the address it used; (4) the merged-away contacts are
//!   deleted (`If-Match`). A step that fails stops the merge: the steps
//!   before it stay, the answer says which, and [`Scope::finish_merge`]
//!   tries the rest again. When the kept contact changed before anything was
//!   written, the copies go again and nothing is merged.
//! - **Uncertain steps** (review H1): a step is marked tried before its
//!   write is sent. A tried step that is not done may have happened (a
//!   timeout, a lost answer): before Try Again or Undo acts on it, the card
//!   is read back from the server and the step decided from what is there.
//! - **One operation at a time** (review M1): the merge, Try Again and Undo
//!   each claim the merge in the store first ([`crate::store`]'s
//!   `claim_merge`, one statement on either back end); a second one is told
//!   it is in progress.
//! - **Undo** (decision 17, [`Scope::undo_merge`]): every part read back
//!   from the server first; put back as it was, each only over the version
//!   read (a merged-away contact where nothing is). A copy under Recently
//!   Deleted is removed only once the server was just seen to hold that very
//!   contact as it was; a part changed since stays as it is and its copy
//!   stays under Recently Deleted.

use std::collections::{BTreeMap, HashMap};

use super::contacts::unix_now;
use super::contacts_write::{blocking, fetch_one, refused, Put};
use super::Scope;
use crate::contacts::edit::{Applied, FieldProblem, NotEditable, MAX_CARD_BYTES};
use crate::contacts::lists::{self, ListChange, ListRefused, MemberLine};
use crate::contacts::merge::{
    self, find_groups, indexed_candidate, merged_card, pair, revised, Built, DuplicateContact,
    DuplicateGroup, Duplicates, MergeBlock, MergePreview, MergeRequest, MergeResult, MergeRun,
    MergeSide, MergeStep, MergeUndo, Source, StepKind, StepReason, StepState, UndoPart, UndoState,
    MAX_DUPLICATE_CONTACTS, MAX_GROUPS, MAX_GROUP_CONTACTS, MAX_HIDE_CONTACTS, MAX_MERGE,
    MIN_MERGE,
};
use crate::contacts::vcard::{read_card, ReadCard};
use crate::contacts::ContactCard;
use crate::dav::client::{Condition, DavSession, WriteOutcome};
use crate::dav::sync::{self, Fetched};
use crate::dav::{path_key, DavKind};
use crate::error::{Error, Result};
use crate::model::{AccountId, DavCollectionId, DavItemId};
use crate::store::{MergeCopy, MergeKept, MergeRole, MergeRow, WritableContact};

/// The answer to an operation on a merge another one is running on.
const MERGE_BUSY: &str = "This merge is already being finished or undone, perhaps in another \
                          window. Wait a moment, then look under Recently Deleted again";

/// The answer to Try Again on a merge whose Undo started.
const MERGE_UNDOING: &str = "This merge is being undone, so it is not finished now. Use Undo \
                             Merge under Recently Deleted to put the rest back";

fn problem(field: &str, code: &'static str, message: &str) -> FieldProblem {
    FieldProblem {
        field: field.to_owned(),
        code,
        message: message.to_owned(),
    }
}

fn merge_not_found(id: i64) -> Error {
    Error::NotFound { what: "merge", id }
}

/// The ids of `ids`, each once, in order.
fn unique(ids: &[DavItemId]) -> Vec<DavItemId> {
    let mut out: Vec<DavItemId> = Vec::with_capacity(ids.len());
    for id in ids {
        if !out.contains(id) {
            out.push(*id);
        }
    }
    out
}

/// The lists a merge left as they are (`skipped` steps), as kept with its
/// copies: one `reason<TAB>name` a line (`None` when there are none).
fn skipped_text(skipped: &[MergeStep]) -> Option<String> {
    let lines: Vec<String> = skipped
        .iter()
        .filter_map(|s| {
            let reason = s.reason?.as_str();
            let name: String = s
                .name
                .chars()
                .map(|c| {
                    if c == '\t' || c == '\n' || c == '\r' {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            Some(format!("{reason}\t{name}"))
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The steps of [`skipped_text`] again.
fn skipped_steps(text: &str) -> Vec<MergeStep> {
    text.lines()
        .filter_map(|line| {
            let (reason, name) = line.split_once('\t')?;
            Some(MergeStep {
                kind: StepKind::List,
                name: name.to_owned(),
                state: StepState::Skipped,
                reason: Some(StepReason::of(reason)?),
            })
        })
        .collect()
}

/// A random claim for one operation on a merge.
fn claim_token() -> String {
    crate::contacts::edit::new_uid().unwrap_or_else(|_| format!("op-{}", unix_now()))
}

/// Whether two card texts are the same card: byte for byte, or the same
/// lines once line ends and spaces at line ends are set aside (a server may
/// write its own line ends).
pub(crate) fn same_card(a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return true;
    }
    let lines = |x: &[u8]| -> Vec<Vec<u8>> {
        x.split(|c| *c == b'\n')
            .map(|l| l.trim_ascii_end().to_vec())
            .filter(|l| !l.is_empty())
            .collect()
    };
    lines(a) == lines(b)
}

/// How one write of a merge ended.
enum Wrote {
    Done(Option<String>),
    Changed,
    Gone,
    Unavailable,
}

/// What the server holds at a merge row's place, read back.
enum Probe {
    /// The card there now.
    Present(Fetched),
    /// The server answered that nothing is there.
    Missing,
    /// Not known (no answer, or an answer that did not say).
    Unknown,
}

/// What becomes of a merge row's copy after Undo looked at its part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Settle {
    /// The server was just seen to hold the contact as it was: the copy
    /// goes.
    Remove,
    /// The part stays as it is now: the copy becomes an ordinary one under
    /// Recently Deleted (with Restore).
    Release,
    /// Not known yet: the copy stays with the merge for Undo Merge again.
    Keep,
}

impl Scope {
    /// [`OwnerHandle::contact_duplicates`](crate::OwnerHandle::contact_duplicates).
    #[allow(clippy::too_many_lines)] // read, compare, then name the shown ones, in order
    pub(crate) async fn contact_duplicates(
        &self,
        account: AccountId,
        hidden: bool,
        of: Option<DavItemId>,
    ) -> Result<Duplicates> {
        let visible = self.visible().await?;
        let Some(seen) = visible.iter().find(|v| v.account == account).cloned() else {
            return Err(Error::NotFound {
                what: "account",
                id: account.0,
            });
        };
        let owner = self.owner.clone();
        let host = seen.host.clone();
        let (people, total, books, synced_at) = self
            .db()
            .read(move |s| match of {
                // One contact's (the card's Possible Duplicate line): a few
                // indexed lookups, not the whole account.
                Some(id) => {
                    let near = s.duplicate_people_near(&owner, account, &host, id)?;
                    let n = u32::try_from(near.len()).unwrap_or(u32::MAX);
                    Ok((near, n, 0, None))
                }
                None => s.duplicate_people(&owner, account, &host, MAX_DUPLICATE_CONTACTS),
            })
            .await?;
        let owner = self.owner.clone();
        let host = seen.host.clone();
        let pairs = self
            .db()
            .read(move |s| s.not_same_pairs(&owner, account, &host))
            .await?;
        // Comparing is bounded work on the index (never whole cards).
        let found = blocking(move || {
            let changed: HashMap<DavItemId, Option<String>> = people
                .iter()
                .map(|p| (p.id, p.dup.changed.clone()))
                .collect();
            let people: Vec<merge::Candidate> = people
                .into_iter()
                .map(|p| indexed_candidate(p.id, &p.key, &p.dup, p.emails))
                .collect();
            find_groups(&people, &pairs)
                .into_iter()
                .map(|g| {
                    let members: Vec<(DavItemId, Option<String>, Option<String>)> = g
                        .members
                        .iter()
                        .filter_map(|i| people.get(*i))
                        .map(|p| {
                            (
                                p.id,
                                p.phones.first().map(|(_, text)| text.clone()),
                                changed.get(&p.id).cloned().flatten(),
                            )
                        })
                        .collect();
                    (g.reason, g.value, g.hidden, members)
                })
                .filter(|g| match of {
                    Some(id) => g.3.iter().any(|m| m.0 == id),
                    None => true,
                })
                .collect::<Vec<_>>()
        })
        .await?;
        let hidden_count = u32::try_from(found.iter().filter(|g| g.2).count()).unwrap_or(u32::MAX);
        let wanted: Vec<_> = found
            .into_iter()
            .filter(|g| hidden || !g.2)
            .take(MAX_GROUPS)
            .collect();
        let owner = self.owner.clone();
        let seen_all = visible.clone();
        let groups = self
            .db()
            .read(move |s| {
                let ids: Vec<DavItemId> = wanted
                    .iter()
                    .flat_map(|g| g.3.iter().take(MAX_GROUP_CONTACTS).map(|m| m.0))
                    .collect();
                let found = s.contact_summaries(&owner, &seen_all, &ids)?;
                let mut out = Vec::with_capacity(wanted.len());
                for (reason, value, is_hidden, members) in wanted {
                    let more = u32::try_from(members.len().saturating_sub(MAX_GROUP_CONTACTS))
                        .unwrap_or(u32::MAX);
                    let mut contacts = Vec::new();
                    for (id, phone, changed) in members.into_iter().take(MAX_GROUP_CONTACTS) {
                        if let Some((summary, book_name)) = found.get(&id).cloned() {
                            contacts.push(DuplicateContact {
                                summary,
                                book_name,
                                phone,
                                changed,
                            });
                        }
                    }
                    if contacts.len() >= 2 {
                        out.push(DuplicateGroup {
                            reason,
                            value,
                            contacts,
                            more,
                            hidden: is_hidden,
                        });
                    }
                }
                Ok(out)
            })
            .await?;
        Ok(Duplicates {
            groups,
            hidden: hidden_count,
            compared: total.min(u32::try_from(MAX_DUPLICATE_CONTACTS).unwrap_or(u32::MAX)),
            not_compared: total
                .saturating_sub(u32::try_from(MAX_DUPLICATE_CONTACTS).unwrap_or(u32::MAX)),
            books,
            synced_at,
        })
    }

    /// [`OwnerHandle::hide_duplicates`](crate::OwnerHandle::hide_duplicates).
    pub(crate) async fn hide_duplicates(
        &self,
        contacts: Vec<DavItemId>,
        hide: bool,
    ) -> Result<u32> {
        let ids = unique(&contacts);
        if ids.len() < 2 || ids.len() > MAX_HIDE_CONTACTS {
            return Err(Error::invalid_config(
                "contacts",
                format!("must be 2 to {MAX_HIDE_CONTACTS} contacts"),
            ));
        }
        let mut found: Vec<WritableContact> = Vec::with_capacity(ids.len());
        for id in &ids {
            found.push(self.writable(*id).await?);
        }
        let Some(first) = found.first() else {
            return Ok(0);
        };
        let (account, host) = (first.account, first.host.clone());
        if found.iter().any(|c| c.account != account || c.host != host) {
            return Err(Error::invalid_config(
                "contacts",
                "must be contacts of one account".to_owned(),
            ));
        }
        let mut pairs = Vec::new();
        for (i, a) in found.iter().enumerate() {
            for b in found.iter().skip(i + 1) {
                pairs.push(pair(&a.key, &b.key));
            }
        }
        let owner = self.owner.clone();
        let now = unix_now();
        self.db()
            .call(move |s| s.set_not_same(&owner, account, &host, &pairs, hide, now))
            .await
    }

    /// The people `ids` of a merge (2 to [`MAX_MERGE`], each once), looked up
    /// (another owner's is "not found"); lists are refused.
    async fn merge_contacts_of(&self, ids: &[DavItemId]) -> Result<Vec<WritableContact>> {
        let ids = unique(ids);
        if ids.len() < MIN_MERGE || ids.len() > MAX_MERGE {
            return Err(Error::invalid_config(
                "contacts",
                format!("must be {MIN_MERGE} to {MAX_MERGE} contacts"),
            ));
        }
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.writable(id).await?);
        }
        if out.iter().any(|c| c.list) {
            return Err(refused(NotEditable::List));
        }
        Ok(out)
    }

    /// [`OwnerHandle::merge_preview`](crate::OwnerHandle::merge_preview).
    pub(crate) async fn merge_preview(&self, contacts: Vec<DavItemId>) -> Result<MergePreview> {
        let found = self.merge_contacts_of(&contacts).await?;
        let mut sides = Vec::with_capacity(found.len());
        let mut order: Vec<(bool, bool, String, usize)> = Vec::new();
        for (i, c) in found.iter().enumerate() {
            let contact = self.contact(c.id).await?;
            let lists = self
                .contact_lists(c.id)
                .await?
                .into_iter()
                .filter(|m| m.key.is_some())
                .map(|m| m.list)
                .collect();
            let owner = self.owner.clone();
            let (account, host, book) = (c.account, c.host.clone(), c.book);
            let personal = self
                .db()
                .read(move |s| s.address_books(&owner, account, &host))
                .await?
                .iter()
                .any(|b| b.id == book && b.personal);
            let raw = c.raw.clone();
            let changed = blocking(move || revised(&raw)).await?;
            order.push((
                !c.read_only,
                personal,
                changed
                    .as_ref()
                    .map_or_else(String::new, |(_, digits)| digits.clone()),
                i,
            ));
            sides.push(MergeSide {
                contact,
                lists,
                personal,
                changed: changed.map(|(date, _)| date),
            });
        }
        let blocked = match found.first() {
            Some(first) if found.iter().any(|c| c.account != first.account) => {
                Some(MergeBlock::Accounts)
            }
            _ if found.iter().any(|c| c.read_only) => Some(MergeBlock::ReadOnly),
            _ => None,
        };
        // Writable first, then the account's own book, then the newest
        // change, then the order asked.
        order.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(b.1.cmp(&a.1))
                .then(b.2.cmp(&a.2))
                .then(a.3.cmp(&b.3))
        });
        let keep = order
            .first()
            .and_then(|o| found.get(o.3))
            .map_or(DavItemId(0), |c| c.id);
        Ok(MergePreview {
            sides,
            keep,
            blocked,
        })
    }

    /// The contacts `ids` as stored now (those still there).
    async fn cards_now(&self, ids: &[DavItemId]) -> Vec<ContactCard> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Ok(card) = self.contact(*id).await {
                out.push(card);
            }
        }
        out
    }

    /// [`OwnerHandle::merge_contacts`](crate::OwnerHandle::merge_contacts).
    // One pass on purpose: the checks, then the plan, then the writes.
    #[allow(clippy::too_many_lines)]
    pub(crate) async fn merge_contacts(&self, request: MergeRequest) -> Result<MergeResult> {
        let mut ids = vec![request.keep];
        ids.extend(request.others.iter().copied());
        if request.others.contains(&request.keep) || unique(&ids).len() != ids.len() {
            return Err(Error::invalid_config(
                "contacts",
                "each contact once".to_owned(),
            ));
        }
        let found = self.merge_contacts_of(&ids).await?;
        let Some((kept, others)) = found.split_first() else {
            return Err(Error::invalid_config("contacts", "none given".to_owned()));
        };
        if kept.read_only {
            return Err(refused(NotEditable::ReadOnlyBook));
        }
        if !request.copy_only {
            if others.iter().any(|c| c.account != kept.account) {
                return Err(Error::Refused(
                    "These contacts are in different mail accounts, so WeMailIt does not merge \
                     them. Nothing was changed"
                        .into(),
                ));
            }
            if others.iter().any(|c| c.read_only) {
                return Err(refused(NotEditable::ReadOnlyBook));
            }
        }
        // Every choice names one of them.
        let c = &request.choices;
        if [c.name, c.nickname, c.company, c.birthday, c.note, c.photo]
            .iter()
            .flatten()
            .any(|id| !ids.contains(id))
        {
            return Ok(MergeResult::Invalid(vec![problem(
                "choices",
                "invalid",
                "Choose among the contacts being merged.",
            )]));
        }
        // Never over a newer version than the one shown.
        let mut stale = false;
        for c in &found {
            let given = request
                .revisions
                .iter()
                .find(|(id, _)| *id == c.id)
                .map(|(_, r)| r.as_str());
            match (&c.etag, given) {
                (None, _) if c.id == kept.id || !request.copy_only => {
                    return Err(refused(NotEditable::NoVersion));
                }
                (_, None) => {
                    return Ok(MergeResult::Invalid(vec![problem(
                        "revisions",
                        "required",
                        "Open the contacts again, then merge.",
                    )]));
                }
                (Some(etag), Some(given)) if etag != given => stale = true,
                _ => {}
            }
        }
        if stale {
            return Ok(MergeResult::Changed(self.cards_now(&ids).await));
        }

        // The kept card.
        let now = unix_now();
        let kept_raw = kept.raw.clone();
        let other_cards: Vec<(DavItemId, Vec<u8>)> =
            others.iter().map(|c| (c.id, c.raw.clone())).collect();
        let (kept_id, choices) = (kept.id, request.choices.clone());
        let built = blocking(move || {
            let sources: Vec<Source<'_>> = other_cards
                .iter()
                .map(|(id, raw)| Source { id: *id, raw })
                .collect();
            merged_card(
                Source {
                    id: kept_id,
                    raw: &kept_raw,
                },
                &sources,
                &choices,
                now,
            )
        })
        .await?;
        let (kept_body, unknown_added) = match built {
            Built::Card {
                body,
                unknown_added,
            } => (Some(body), unknown_added),
            Built::Unchanged if request.copy_only => {
                return Ok(MergeResult::Invalid(vec![problem(
                    "contacts",
                    "unchanged",
                    "This contact already has these details. Nothing was changed.",
                )]));
            }
            Built::Unchanged => (None, 0),
            Built::Invalid(problems) => return Ok(MergeResult::Invalid(problems)),
            Built::Refused(why) => return Err(refused(why)),
        };

        let (list_copies, skipped) = if request.copy_only {
            (Vec::new(), Vec::new())
        } else {
            let merged_raw = kept_body.clone().unwrap_or_else(|| kept.raw.clone());
            self.plan_lists(kept, others, merged_raw, now).await?
        };

        // (1) Copies first: all or none (the kept contact's first), the
        // merge claimed for this operation at once.
        let owner = self.owner.clone();
        let to_copy: Vec<(WritableContact, MergeRole, Option<Vec<u8>>)> = {
            let mut v = vec![(kept.clone(), MergeRole::Kept, kept_body.clone())];
            for (list, body) in &list_copies {
                v.push((list.clone(), MergeRole::List, Some(body.clone())));
            }
            if !request.copy_only {
                for o in others {
                    v.push((o.clone(), MergeRole::MergedAway, None));
                }
            }
            v
        };
        let token = claim_token();
        let claim = token.clone();
        let skipped = skipped_text(&skipped);
        let kept_copies = self
            .db()
            .call(move |s| {
                let copies: Vec<MergeCopy<'_>> = to_copy
                    .iter()
                    .map(|(contact, role, body)| MergeCopy {
                        contact,
                        role: *role,
                        body: body.clone(),
                    })
                    .collect();
                s.keep_merge_copies(&owner, &copies, skipped.as_deref(), &claim, now)
            })
            .await?;
        let merge = match kept_copies {
            MergeKept::Kept(merge) => merge,
            MergeKept::NoRoom => {
                return Err(Error::Refused(
                    "There is no room under Recently Deleted for copies of these contacts, so \
                     nothing was merged"
                        .into(),
                ));
            }
            MergeKept::Changed => return Ok(MergeResult::Changed(self.cards_now(&ids).await)),
        };
        let account = kept.account;
        let mut result = if kept_body.is_none() {
            // Nothing to save on the kept card: that step is done.
            match self
                .db()
                .call(move |s| s.merge_step_done(account, merge, None, now))
                .await
            {
                Ok(()) => self.run_merge(merge, Some(&ids), &token).await,
                Err(e) => Err(e),
            }
        } else {
            self.run_merge(merge, Some(&ids), &token).await
        };
        self.unclaim(account, merge, token).await;
        if let Ok(MergeResult::Run(run)) = &mut result {
            run.unknown_added = unknown_added;
        }
        result
    }

    /// The lists that name a merged-away contact (decision 15) and what
    /// each becomes: pointed to the kept contact with the address it used
    /// (review M5); the lists that cannot be changed, said with the reason
    /// (review M4). A member of a list of another address book is named by
    /// address; when the merged card has none for it, that member stays as
    /// it was (never removed with nothing in its place).
    #[allow(clippy::too_many_lines)] // one list at a time, in order
    async fn plan_lists(
        &self,
        kept: &WritableContact,
        others: &[WritableContact],
        merged_raw: Vec<u8>,
        now: i64,
    ) -> Result<(Vec<(WritableContact, Vec<u8>)>, Vec<MergeStep>)> {
        // List id → its name, and each member to point elsewhere with the
        // merged-away contact's first address (what a list naming the card
        // by UID sends to).
        // Each member: its key, and the address the list used for it.
        type Members = Vec<(String, Option<String>)>;
        let mut plan: BTreeMap<i64, (String, Members)> = BTreeMap::new();
        for o in others {
            for m in self.contact_lists(o.id).await? {
                let Some(key) = m.key else { continue };
                // A plain-address member names the kept contact anyway: its
                // addresses are joined.
                if key.starts_with("c:") || key.starts_with("f:") {
                    plan.entry(m.list.id.0)
                        .or_insert_with(|| (m.list.name.clone(), Vec::new()))
                        .1
                        .push((key, o.email.clone()));
                }
            }
        }
        let kept_href = kept.href.clone();
        let (uid, file, emails, name) = blocking(move || {
            let (emails, name) = match read_card(&merged_raw, false) {
                ReadCard::Card(c) => (
                    c.emails
                        .iter()
                        .map(|e| e.address.clone())
                        .collect::<Vec<_>>(),
                    crate::contacts::display_name(&c),
                ),
                ReadCard::Unreadable(_) => (Vec::new(), String::new()),
            };
            (
                lists::card_uid(&merged_raw),
                lists::file_name(&kept_href),
                emails,
                name,
            )
        })
        .await?;
        // The merged card's own writing of an address, when it has it.
        let has = |a: &str| {
            emails
                .iter()
                .find(|e| e.trim().eq_ignore_ascii_case(a.trim()))
                .cloned()
        };
        let first = emails.first().cloned();
        let mut copies: Vec<(WritableContact, Vec<u8>)> = Vec::new();
        let mut skipped: Vec<MergeStep> = Vec::new();
        for (list_id, (list_name, members)) in plan {
            let skip = |reason: StepReason| MergeStep {
                kind: StepKind::List,
                name: list_name.clone(),
                state: StepState::Skipped,
                reason: Some(reason),
            };
            let Ok(list) = self.writable(DavItemId(list_id)).await else {
                skipped.push(skip(StepReason::NotEditable));
                continue;
            };
            if list.read_only {
                skipped.push(skip(StepReason::ReadOnly));
                continue;
            }
            if list.etag.is_none() {
                skipped.push(skip(StepReason::NoVersion));
                continue;
            }
            let raw = list.raw.clone();
            let (used, by_uid) =
                blocking(move || (lists::member_addresses(&raw), lists::names_by_uid(&raw)))
                    .await?;
            let same_book = list.book == kept.book;
            let mut add: Vec<MemberLine> = Vec::new();
            let mut remove: Vec<String> = Vec::new();
            let mut stuck = false;
            for (key, their_first) in members {
                // The address the list used: its line's own (SOGo), else
                // the merged-away contact's first.
                let line_address = used
                    .iter()
                    .find(|(k, _)| *k == key)
                    .and_then(|(_, a)| a.clone());
                // The merged card's writing of it when it has it (it is
                // joined), else as the list wrote it: the list keeps sending
                // to the same address either way.
                let wanted = line_address.or(their_first);
                let address = wanted.as_deref().and_then(has).or(wanted);
                let same_as_first = match (&address, &first) {
                    (Some(a), Some(f)) => a.eq_ignore_ascii_case(f),
                    (None, _) => true,
                    _ => false,
                };
                let line = if same_book && (!by_uid || same_as_first) {
                    // The kept card itself (a SOGo line with the address
                    // used; a UID line sends to its first address, the same).
                    MemberLine::Card {
                        uid: uid.clone(),
                        file: file.clone(),
                        email: address.clone().or_else(|| first.clone()),
                        name: name.clone(),
                    }
                } else if let Some(address) = address {
                    // By address: the same address the list sent to.
                    MemberLine::Address {
                        address,
                        name: name.clone(),
                    }
                } else {
                    stuck = true;
                    continue;
                };
                remove.push(key);
                add.push(line);
            }
            if !remove.is_empty() {
                let change = ListChange {
                    name: None,
                    add,
                    remove,
                };
                let raw = list.raw.clone();
                let applied = blocking(move || lists::apply_change(&raw, &change, now)).await?;
                match applied {
                    Ok(Applied::Changed(body)) if body.len() <= MAX_CARD_BYTES => {
                        copies.push((list, body));
                    }
                    Ok(Applied::Unchanged) => {}
                    Ok(Applied::Changed(_))
                    | Err(ListRefused::NotEditable(NotEditable::TooLarge)) => {
                        skipped.push(skip(StepReason::TooLarge));
                        continue;
                    }
                    Err(ListRefused::Invalid(problems))
                        if problems.iter().any(|p| p.code == "too_many") =>
                    {
                        skipped.push(skip(StepReason::TooLarge));
                        continue;
                    }
                    Err(_) => {
                        skipped.push(skip(StepReason::NotEditable));
                        continue;
                    }
                }
            }
            if stuck {
                skipped.push(skip(StepReason::NoAddress));
            }
        }
        Ok((copies, skipped))
    }

    /// [`OwnerHandle::finish_merge`](crate::OwnerHandle::finish_merge).
    pub(crate) async fn finish_merge(&self, merge: i64) -> Result<MergeResult> {
        let rows = self.merge_rows(merge).await?;
        if rows.iter().any(|r| r.undoing) {
            return Err(Error::Refused(MERGE_UNDOING.into()));
        }
        let account = rows.first().map_or(AccountId(0), |r| r.account);
        let token = self.claim(account, merge).await?;
        let result = self.run_merge(merge, None, &token).await;
        self.unclaim(account, merge, token).await;
        result
    }

    /// Claims merge `merge` of `account` for one operation (review M1);
    /// "busy" when another holds it.
    async fn claim(&self, account: AccountId, merge: i64) -> Result<String> {
        let token = claim_token();
        let claim = token.clone();
        let now = unix_now();
        let mine = self
            .db()
            .call(move |s| s.claim_merge(account, merge, &claim, now))
            .await?;
        if mine {
            Ok(token)
        } else {
            Err(Error::Busy(MERGE_BUSY.into()))
        }
    }

    /// Renews the claim `token` before a step (another operation could take
    /// a claim not renewed for a while). When it cannot be renewed (another
    /// operation took it, or the store failed) the operation stops here
    /// (recheck L-a): it never writes without holding the merge.
    async fn renew(&self, account: AccountId, merge: i64, token: &str) -> Result<()> {
        let claim = token.to_owned();
        let now = unix_now();
        let mine = self
            .db()
            .call(move |s| s.claim_merge(account, merge, &claim, now))
            .await?;
        if mine {
            Ok(())
        } else {
            Err(Error::Busy(MERGE_BUSY.into()))
        }
    }

    /// Gives the claim `token` up.
    async fn unclaim(&self, account: AccountId, merge: i64, token: String) {
        let _ = self
            .db()
            .call(move |s| s.release_merge_claim(account, merge, &token))
            .await;
    }

    /// The rows of merge `merge` (the owner's, still kept); "not found" when
    /// there are none.
    async fn merge_rows(&self, merge: i64) -> Result<Vec<MergeRow>> {
        let visible = self.visible().await?;
        let owner = self.owner.clone();
        let now = unix_now();
        let rows = self
            .db()
            .read(move |s| s.merge_rows(&owner, &visible, merge, now))
            .await?;
        if rows.iter().any(|r| r.role == MergeRole::Kept) {
            Ok(rows)
        } else {
            Err(merge_not_found(merge))
        }
    }

    /// Runs the steps of merge `merge` not done yet, in order, stopping at
    /// the first that fails, under the claim `token`. The lists the merge
    /// left as they are are listed every time (recheck L-c); `fresh` the
    /// contacts of a merge that wrote nothing yet: when its kept contact
    /// changed meanwhile, the merge is dropped and the contacts as they are
    /// now answered.
    async fn run_merge(
        &self,
        merge: i64,
        fresh: Option<&[DavItemId]>,
        token: &str,
    ) -> Result<MergeResult> {
        let rows = self.merge_rows(merge).await?;
        // Read again under the claim: an Undo that started (and perhaps
        // ended) since Try Again looked is never carried forward (recheck
        // L-b).
        if rows.iter().any(|r| r.undoing) {
            return Err(Error::Refused(MERGE_UNDOING.into()));
        }
        let skipped = rows
            .iter()
            .find(|r| r.role == MergeRole::Kept)
            .and_then(|r| r.skipped.as_deref())
            .map(skipped_steps)
            .unwrap_or_default();
        let rank = |r: &MergeRow| match r.role {
            MergeRole::Kept => 0,
            MergeRole::List => 1,
            MergeRole::MergedAway => 2,
        };
        let mut ordered: Vec<&MergeRow> = rows.iter().collect();
        ordered.sort_by_key(|r| (rank(r), r.id));
        let mut steps = vec![MergeStep {
            kind: StepKind::Copies,
            name: String::new(),
            state: StepState::Done,
            reason: None,
        }];
        let mut stopped = false;
        let mut wrote_any = rows.iter().any(|r| (r.done || r.tried) && r.body.is_some());
        for row in &ordered {
            let kind = match row.role {
                MergeRole::Kept => StepKind::Save,
                MergeRole::List => StepKind::List,
                MergeRole::MergedAway => StepKind::Delete,
            };
            let state = if stopped {
                StepState::NotTried
            } else if row.done {
                StepState::Done
            } else {
                self.renew(row.account, merge, token).await?;
                let wrote = self.step(row).await?;
                match wrote {
                    Wrote::Done(made) => {
                        let (account, id, now) = (row.account, row.id, unix_now());
                        self.db()
                            .call(move |s| s.merge_step_done(account, id, made.as_deref(), now))
                            .await?;
                        wrote_any = true;
                        StepState::Done
                    }
                    Wrote::Changed => StepState::Changed,
                    Wrote::Gone => StepState::Gone,
                    Wrote::Unavailable => StepState::Unavailable,
                }
            };
            if row.role == MergeRole::Kept
                && matches!(state, StepState::Changed | StepState::Gone)
                && !wrote_any
            {
                if let Some(ids) = fresh {
                    // Nothing was written (a refused write, never an
                    // uncertain one): the copies go again.
                    let account = row.account;
                    self.db()
                        .call(move |s| s.drop_merge(account, merge))
                        .await?;
                    return Ok(MergeResult::Changed(self.cards_now(ids).await));
                }
            }
            if !matches!(state, StepState::Done) {
                stopped = true;
            }
            steps.push(MergeStep {
                kind,
                name: row.name.clone(),
                state,
                reason: None,
            });
        }
        // Lists left as they are show with the lists, before the deletes.
        let at = steps
            .iter()
            .position(|s| s.kind == StepKind::Delete)
            .unwrap_or(steps.len());
        for (k, s) in skipped.into_iter().enumerate() {
            steps.insert(at + k, s);
        }
        let finished = !stopped;
        let kept = ordered.iter().find(|r| r.role == MergeRole::Kept);
        let contact = match kept {
            Some(kept) => self.card_at(kept).await,
            None => None,
        };
        Ok(MergeResult::Run(MergeRun {
            merge,
            contact,
            steps,
            finished,
            unknown_added: 0,
            account: kept.map_or(AccountId(0), |r| r.account),
            book: kept.map_or(DavCollectionId(0), |r| r.book),
        }))
    }

    /// One step not done: a step tried before is first read back from the
    /// server (it may have happened); otherwise it is marked tried, then
    /// written.
    async fn step(&self, row: &MergeRow) -> Result<Wrote> {
        if row.tried {
            if let Some(known) = self.settle_step(row).await {
                return Ok(known);
            }
        }
        let (account, id) = (row.account, row.id);
        self.db()
            .call(move |s| s.merge_step_tried(account, id))
            .await?;
        Ok(match row.role {
            MergeRole::Kept | MergeRole::List => self.write_step(row).await,
            MergeRole::MergedAway => self.delete_step(row).await,
        })
    }

    /// What became of a step tried before whose outcome is not known, from
    /// what the server holds now; `None` when it did not happen (it is sent
    /// again, over the version copied).
    async fn settle_step(&self, row: &MergeRow) -> Option<Wrote> {
        let Some(copied) = row.copy_etag.as_deref() else {
            return Some(Wrote::Changed);
        };
        match (row.role, self.probe(row).await) {
            (_, Probe::Unknown) => Some(Wrote::Unavailable),
            (MergeRole::MergedAway, Probe::Missing) => {
                // The delete happened.
                self.forget_at(row).await;
                Some(Wrote::Done(None))
            }
            (MergeRole::Kept | MergeRole::List, Probe::Missing) => {
                self.forget_at(row).await;
                Some(Wrote::Gone)
            }
            (role, Probe::Present(item)) => {
                if item.etag.as_deref() == Some(copied) {
                    // Still the version copied: the write did not happen.
                    return None;
                }
                let written = row.body.as_deref();
                let applied = role != MergeRole::MergedAway
                    && written.is_some_and(|b| same_card(&item.body, b));
                let made = item.etag.clone();
                self.store_fetched(row, item).await;
                if applied {
                    // The write happened; its answer was lost.
                    Some(Wrote::Done(made))
                } else {
                    Some(Wrote::Changed)
                }
            }
        }
    }

    /// Reads the card at `row`'s place back from the server.
    async fn probe(&self, row: &MergeRow) -> Probe {
        let book = match self.contacts_book(row.book).await {
            Ok(book) if book.host == row.host => book,
            _ => return Probe::Unknown,
        };
        let href = row.href.clone();
        let key = path_key(&href);
        let book_href = book.public.href.clone();
        let read = self
            .in_session(row.account, &row.host, async |session: &mut DavSession| {
                sync::fetch(
                    session,
                    DavKind::Contacts,
                    &book_href,
                    std::slice::from_ref(&href),
                )
                .await
            })
            .await;
        match read {
            Ok(batch) => {
                if let Some(item) = batch.items.into_iter().find(|i| path_key(&i.href) == key) {
                    Probe::Present(item)
                } else if batch.gone.contains(&key) {
                    Probe::Missing
                } else {
                    Probe::Unknown
                }
            }
            Err(e) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %row.account,
                    error = %e,
                    "a merged card could not be read back"
                );
                Probe::Unknown
            }
        }
    }

    /// Stores a card read back at `row`'s place (what the server keeps).
    async fn store_fetched(&self, row: &MergeRow, item: Fetched) {
        if let Ok(book) = self.contacts_book(row.book).await {
            let _ = self.store_card(&book, item).await;
        }
    }

    /// The contact stored at `row`'s place now, if any.
    async fn card_at(&self, row: &MergeRow) -> Option<ContactCard> {
        let owner = self.owner.clone();
        let (book, key) = (row.book, path_key(&row.href));
        let id = self
            .db()
            .read(move |s| s.dav_item_id(&owner, book, &key))
            .await
            .ok()
            .flatten()?;
        self.contact(id).await.ok()
    }

    /// Writes `row.body` at `row`'s place, only over the version copied.
    async fn write_step(&self, row: &MergeRow) -> Wrote {
        let Some(body) = row.body.clone() else {
            return Wrote::Done(None);
        };
        let Some(etag) = row.copy_etag.clone() else {
            return Wrote::Changed;
        };
        self.put_over(row, body, Condition::IfMatch(etag)).await
    }

    /// `PUT`s `body` at `row`'s place under `condition`, storing what the
    /// server keeps. The version made is the `PUT`'s own `ETag`, or the one
    /// read back only when that card is what was written (review L3: never
    /// someone else's version in between).
    async fn put_over(&self, row: &MergeRow, body: Vec<u8>, condition: Condition) -> Wrote {
        let book = match self.contacts_book(row.book).await {
            Ok(book) if !book.public.read_only && book.host == row.host => book,
            _ => return Wrote::Gone,
        };
        let put = match self
            .put_card(&book, &row.href, body.clone(), condition)
            .await
        {
            Ok(put) => put,
            Err(e) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %row.account,
                    error = %e,
                    "a step of a merge got no answer"
                );
                return Wrote::Unavailable;
            }
        };
        let made = match &put {
            Put::Done { etag, fetched } => etag.clone().or_else(|| {
                fetched
                    .as_ref()
                    .filter(|f| same_card(&f.body, &body))
                    .and_then(|f| f.etag.clone())
            }),
            _ => None,
        };
        let gone = matches!(put, Put::Gone);
        let changed = matches!(put, Put::Changed(_));
        if gone {
            self.forget_at(row).await;
            return Wrote::Gone;
        }
        // The card as the server keeps it now (the newer one on a 412).
        if let Err(e) = self.saved(&book, &row.href, None, put, body).await {
            tracing::info!(
                owner = %self.owner,
                account = %row.account,
                error = %e,
                "a merged card could not be stored here"
            );
        }
        if changed {
            Wrote::Changed
        } else {
            Wrote::Done(made)
        }
    }

    /// Removes the stored card at `row`'s place (gone from the server).
    async fn forget_at(&self, row: &MergeRow) {
        let owner = self.owner.clone();
        let (account, book, host, key) =
            (row.account, row.book, row.host.clone(), path_key(&row.href));
        let _ = self
            .db()
            .call(move |s| s.remove_dav_item(&owner, account, book, &host, &key))
            .await;
    }

    /// Deletes the merged-away contact of `row` on the server, only if it is
    /// still the version copied (its copy is kept already).
    async fn delete_step(&self, row: &MergeRow) -> Wrote {
        let Some(etag) = row.copy_etag.clone() else {
            return Wrote::Changed;
        };
        let book = match self.contacts_book(row.book).await {
            Ok(book) if !book.public.read_only && book.host == row.host => book,
            _ => return Wrote::Gone,
        };
        let href = row.href.clone();
        let book_href = book.public.href.clone();
        let answer = self
            .in_session(row.account, &row.host, async |session: &mut DavSession| {
                let url = session.endpoint().url(&href)?;
                Ok(match session.delete(url, etag).await? {
                    WriteOutcome::Changed => (
                        WriteOutcome::Changed,
                        fetch_one(session, &book_href, &href).await,
                    ),
                    other => (other, None),
                })
            })
            .await;
        match answer {
            // Gone already counts as done: the copy is kept.
            Ok((WriteOutcome::Done { .. } | WriteOutcome::Gone, _)) => {
                self.forget_at(row).await;
                Wrote::Done(None)
            }
            Ok((WriteOutcome::Changed, fetched)) => {
                if let Some(item) = fetched {
                    let _ = self.store_card(&book, item).await;
                }
                Wrote::Changed
            }
            Err(e) => {
                tracing::info!(
                    owner = %self.owner,
                    account = %row.account,
                    error = %e,
                    "deleting a merged contact got no answer"
                );
                Wrote::Unavailable
            }
        }
    }

    /// [`OwnerHandle::undo_merge`](crate::OwnerHandle::undo_merge).
    pub(crate) async fn undo_merge(&self, merge: i64) -> Result<MergeUndo> {
        let first = self.merge_rows(merge).await?;
        let account = first.first().map_or(AccountId(0), |r| r.account);
        let token = self.claim(account, merge).await?;
        let result = self.undo_claimed(merge, account, &token).await;
        self.unclaim(account, merge, token).await;
        result
    }

    /// Undo, under the claim `token`.
    async fn undo_claimed(&self, merge: i64, account: AccountId, token: &str) -> Result<MergeUndo> {
        self.db()
            .call(move |s| s.merge_undo_started(account, merge))
            .await?;
        // Read again under the claim: what an operation before did counts.
        let rows = self.merge_rows(merge).await?;
        let rank = |r: &MergeRow| match r.role {
            MergeRole::MergedAway => 0,
            MergeRole::List => 1,
            MergeRole::Kept => 2,
        };
        let mut ordered: Vec<&MergeRow> = rows.iter().collect();
        ordered.sort_by_key(|r| (rank(r), r.id));
        let mut parts = Vec::with_capacity(ordered.len());
        let mut settled: Vec<(i64, Settle)> = Vec::new();
        for row in ordered {
            // Not held any more: stop before writing (recheck L-a). Nothing
            // is settled yet, so the next Undo Merge reads every part again.
            self.renew(account, merge, token).await?;
            let (state, mut settle) = self.undo_part(row).await;
            // The kept contact's row holds the merge together: it stays
            // until every other part is settled (review L2), and is looked
            // at again by the next Undo Merge.
            if row.role == MergeRole::Kept && settled.iter().any(|(_, s)| *s == Settle::Keep) {
                settle = Settle::Keep;
            }
            settled.push((row.id, settle));
            let kind = match row.role {
                MergeRole::MergedAway => StepKind::Delete,
                MergeRole::List => StepKind::List,
                MergeRole::Kept => StepKind::Save,
            };
            parts.push(UndoPart {
                kind,
                name: row.name.clone(),
                state,
            });
        }
        // Settled together, in one transaction, releases first (recheck
        // L-e): a store error leaves every row as it was for the next Undo,
        // never a released copy hidden behind a merge that is gone.
        let gone: Vec<i64> = settled
            .iter()
            .filter(|(_, s)| *s == Settle::Remove)
            .map(|(id, _)| *id)
            .collect();
        let release: Vec<i64> = settled
            .iter()
            .filter(|(_, s)| *s == Settle::Release)
            .map(|(id, _)| *id)
            .collect();
        self.db()
            .call(move |s| s.settle_merge_undo(account, &release, &gone))
            .await?;
        Ok(MergeUndo { parts, account })
    }

    /// Undoes one part of a merge from what the server holds now (read back
    /// first, review H1): its state, and what becomes of its copy.
    async fn undo_part(&self, row: &MergeRow) -> (UndoState, Settle) {
        let probe = self.probe(row).await;
        let as_it_was = |item: &Fetched| {
            same_card(&item.body, &row.raw)
                || (item.etag.is_some() && item.etag.as_deref() == row.copy_etag.as_deref())
        };
        match (row.role, probe) {
            (_, Probe::Unknown) => (UndoState::Unavailable, Settle::Keep),
            (MergeRole::MergedAway, Probe::Present(item)) => {
                if as_it_was(&item) {
                    // There as it was: never deleted, or put back by an
                    // Undo whose answer was lost.
                    let state = if row.done || row.tried {
                        UndoState::Restored
                    } else {
                        UndoState::Untouched
                    };
                    (state, Settle::Remove)
                } else {
                    self.store_fetched(row, item).await;
                    (UndoState::Exists, Settle::Release)
                }
            }
            (MergeRole::MergedAway, Probe::Missing) => {
                if !row.done && !row.tried {
                    // Never deleted by the merge: someone else did.
                    return (UndoState::Gone, Settle::Release);
                }
                // Deleted (perhaps by a write whose answer was lost): put
                // back where nothing is.
                let wrote = self
                    .put_over(row, row.raw.clone(), Condition::IfNoneMatchAny)
                    .await;
                self.after_restore(row, wrote, UndoState::Exists).await
            }
            (MergeRole::Kept | MergeRole::List, Probe::Missing) => {
                (UndoState::Gone, Settle::Release)
            }
            (MergeRole::Kept | MergeRole::List, Probe::Present(item)) => {
                if as_it_was(&item) {
                    let state = if row.body.is_some() && (row.done || row.tried) {
                        UndoState::Restored
                    } else {
                        UndoState::Untouched
                    };
                    return (state, Settle::Remove);
                }
                let merged = row
                    .body
                    .as_deref()
                    .is_some_and(|b| same_card(&item.body, b))
                    || (item.etag.is_some() && item.etag == row.merge_etag);
                match item.etag.clone() {
                    Some(etag) if merged => {
                        // What the merge wrote: put back over this very
                        // version.
                        let wrote = self
                            .put_over(row, row.raw.clone(), Condition::IfMatch(etag))
                            .await;
                        self.after_restore(row, wrote, UndoState::Changed).await
                    }
                    _ => {
                        self.store_fetched(row, item).await;
                        (UndoState::Changed, Settle::Release)
                    }
                }
            }
        }
    }

    /// The outcome of putting `row`'s copy back: restored (its copy removed
    /// only once the server is seen to hold it as it was), `refused` on a
    /// `412`, gone, or not known (the copy stays with the merge).
    async fn after_restore(
        &self,
        row: &MergeRow,
        wrote: Wrote,
        refused: UndoState,
    ) -> (UndoState, Settle) {
        match wrote {
            Wrote::Done(_) => {
                let verified = matches!(
                    self.probe(row).await,
                    Probe::Present(item) if same_card(&item.body, &row.raw)
                );
                (
                    UndoState::Restored,
                    if verified {
                        Settle::Remove
                    } else {
                        Settle::Release
                    },
                )
            }
            Wrote::Changed => (refused, Settle::Release),
            Wrote::Gone => (UndoState::Gone, Settle::Release),
            Wrote::Unavailable => (UndoState::Unavailable, Settle::Keep),
        }
    }
}
