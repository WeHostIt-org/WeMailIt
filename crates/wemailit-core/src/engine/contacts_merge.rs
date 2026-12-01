//! Finding and merging duplicate contacts (Contacts round five,
//! `design/mockups/contact-lists-and-merge.html` decisions 8 to 17).
//!
//! - **Finding** reads the stored cards of one account only (decision 9):
//!   nothing is asked of a server. Not The Same Person is remembered here
//!   (decision 11).
//! - **What can be merged** (decision 12): two to five people of writable
//!   address books of one account. Copy Details Into (read-only contacts,
//!   other accounts) changes only the kept contact.
//! - **Order of writing** (decision 16), each write only over the version
//!   read: (1) copies of every card the merge changes go under Recently
//!   Deleted, all or none, with what each step writes (the merge's
//!   journal); (2) the kept contact is saved (`If-Match`); (3) each list
//!   that named a merged-away contact is pointed to the kept one
//!   (`If-Match`); (4) the merged-away contacts are deleted (`If-Match`).
//!   A step that fails stops the merge: the steps before it stay, the answer
//!   says which, and [`Scope::finish_merge`] tries the rest again. When the
//!   kept contact changed before anything was written, the copies go again
//!   and nothing is merged.
//! - **Undo** (decision 17, [`Scope::undo_merge`]): every part put back as
//!   it was, each only over the version the merge made (a merged-away
//!   contact where nothing is); a part changed since stays as it is and its
//!   copy stays under Recently Deleted.

use std::collections::{BTreeMap, HashSet};

use super::contacts::unix_now;
use super::contacts_write::{blocking, fetch_one, refused, Put};
use super::Scope;
use crate::contacts::edit::{FieldProblem, NotEditable, MAX_CARD_BYTES};
use crate::contacts::lists::{self, ListChange, MemberLine};
use crate::contacts::merge::{
    self, candidate, find_groups, merged_card, pair, revised, Built, DuplicateContact,
    DuplicateGroup, Duplicates, MergeBlock, MergePreview, MergeRequest, MergeResult, MergeRun,
    MergeSide, MergeStep, MergeUndo, Source, StepKind, StepState, UndoPart, UndoState,
    MAX_DUPLICATE_CONTACTS, MAX_GROUPS, MAX_GROUP_CONTACTS, MAX_HIDE_CONTACTS, MAX_MERGE,
    MIN_MERGE,
};
use crate::contacts::ContactCard;
use crate::dav::client::{Condition, DavSession, WriteOutcome};
use crate::dav::path_key;
use crate::error::{Error, Result};
use crate::model::{AccountId, DavCollectionId, DavItemId};
use crate::store::{MergeCopy, MergeKept, MergeRole, MergeRow, WritableContact};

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

/// How one write of a merge ended.
enum Wrote {
    Done(Option<String>),
    Changed,
    Gone,
    Unavailable,
}

impl Scope {
    /// [`OwnerHandle::contact_duplicates`](crate::OwnerHandle::contact_duplicates).
    pub(crate) async fn contact_duplicates(
        &self,
        account: AccountId,
        hidden: bool,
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
            .read(move |s| s.duplicate_people(&owner, account, &host, MAX_DUPLICATE_CONTACTS))
            .await?;
        let owner = self.owner.clone();
        let host = seen.host.clone();
        let pairs = self
            .db()
            .read(move |s| s.not_same_pairs(&owner, account, &host))
            .await?;
        // Comparing is bounded work on the stored cards.
        let found = blocking(move || {
            let people: Vec<merge::Candidate> = people
                .iter()
                .filter_map(|(id, key, raw)| candidate(*id, key, raw))
                .collect();
            find_groups(&people, &pairs)
                .into_iter()
                .map(|g| {
                    let members: Vec<(DavItemId, Option<String>)> = g
                        .members
                        .iter()
                        .filter_map(|i| people.get(*i))
                        .map(|p| (p.id, p.phones.first().map(|(_, text)| text.clone())))
                        .collect();
                    (g.reason, g.value, g.hidden, members)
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
                let mut out = Vec::with_capacity(wanted.len());
                for (reason, value, is_hidden, members) in wanted {
                    let more = u32::try_from(members.len().saturating_sub(MAX_GROUP_CONTACTS))
                        .unwrap_or(u32::MAX);
                    let mut contacts = Vec::new();
                    for (id, phone) in members.into_iter().take(MAX_GROUP_CONTACTS) {
                        if let Some(stored) = s.contact(&owner, &seen_all, id)? {
                            contacts.push(DuplicateContact {
                                changed: revised(&stored.raw).map(|(date, _)| date),
                                summary: stored.summary,
                                book_name: stored.book_name,
                                phone,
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
            compared: u32::try_from(
                total.min(u32::try_from(MAX_DUPLICATE_CONTACTS).unwrap_or(u32::MAX)),
            )
            .unwrap_or(u32::MAX),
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
                    .map(|(_, digits)| digits.clone())
                    .unwrap_or_default(),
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

        // The lists that name a merged-away contact (decision 15): pointed
        // to the kept contact (a list of another address book of the
        // account names it by address).
        let mut list_copies: Vec<(WritableContact, Vec<u8>)> = Vec::new();
        let mut skipped: Vec<MergeStep> = Vec::new();
        if !request.copy_only {
            let mut plan: BTreeMap<i64, Vec<String>> = BTreeMap::new();
            for o in others {
                for m in self.contact_lists(o.id).await? {
                    let Some(key) = m.key else { continue };
                    // A plain-address member names the kept contact anyway:
                    // its addresses are joined.
                    if key.starts_with("c:") || key.starts_with("f:") {
                        plan.entry(m.list.id.0).or_default().push(key);
                    }
                }
            }
            let merged_raw = kept_body.clone().unwrap_or_else(|| kept.raw.clone());
            let (kept_href, kept_book) = (kept.href.clone(), kept.book);
            let kept_line = blocking(move || {
                let card = crate::contacts::vcard::read_card(&merged_raw, false);
                let (email, name) = match card {
                    crate::contacts::vcard::ReadCard::Card(c) => (
                        c.emails.first().map(|e| e.address.clone()),
                        crate::contacts::display_name(&c),
                    ),
                    crate::contacts::vcard::ReadCard::Unreadable(_) => (None, String::new()),
                };
                (
                    lists::card_uid(&merged_raw),
                    lists::file_name(&kept_href),
                    email,
                    name,
                )
            })
            .await?;
            for (list_id, remove) in plan {
                let Ok(list) = self.writable(DavItemId(list_id)).await else {
                    continue;
                };
                let (uid, file, email, name) = kept_line.clone();
                let add = if list.book == kept_book {
                    vec![MemberLine::Card {
                        uid,
                        file,
                        email,
                        name,
                    }]
                } else if let Some(address) = email {
                    vec![MemberLine::Address { address, name }]
                } else {
                    Vec::new()
                };
                let change = ListChange {
                    name: None,
                    add,
                    remove,
                };
                let raw = list.raw.clone();
                let applied = blocking(move || lists::apply_change(&raw, &change, now)).await?;
                match applied {
                    Ok(crate::contacts::edit::Applied::Changed(body))
                        if body.len() <= MAX_CARD_BYTES
                            && list.etag.is_some()
                            && !list.read_only =>
                    {
                        list_copies.push((list, body));
                    }
                    Ok(crate::contacts::edit::Applied::Unchanged) => {}
                    _ => skipped.push(MergeStep {
                        kind: StepKind::List,
                        name: list.name.clone(),
                        state: StepState::Skipped,
                    }),
                }
            }
        }

        // (1) Copies first: all or none (the kept contact's first).
        let owner = self.owner.clone();
        let owned: Vec<(WritableContact, MergeRole, Option<Vec<u8>>)> = {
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
        let kept_copies = self
            .db()
            .call(move |s| {
                let copies: Vec<MergeCopy<'_>> = owned
                    .iter()
                    .map(|(contact, role, body)| MergeCopy {
                        contact,
                        role: *role,
                        body: body.clone(),
                    })
                    .collect();
                s.keep_merge_copies(&owner, &copies, now)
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
        if kept_body.is_none() {
            // Nothing to save on the kept card: that step is done.
            let account = kept.account;
            self.db()
                .call(move |s| s.merge_step_done(account, merge, None))
                .await?;
        }
        let mut result = self.run_merge(merge, skipped, Some(&ids)).await?;
        if let MergeResult::Run(run) = &mut result {
            run.unknown_added = unknown_added;
        }
        Ok(result)
    }

    /// [`OwnerHandle::finish_merge`](crate::OwnerHandle::finish_merge).
    pub(crate) async fn finish_merge(&self, merge: i64) -> Result<MergeResult> {
        self.run_merge(merge, Vec::new(), None).await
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
    /// the first that fails. `skipped` are lists left as they are (the first
    /// run only); `fresh` the contacts of a merge that wrote nothing yet:
    /// when its kept contact changed meanwhile, the merge is dropped and the
    /// contacts as they are now answered.
    async fn run_merge(
        &self,
        merge: i64,
        skipped: Vec<MergeStep>,
        fresh: Option<&[DavItemId]>,
    ) -> Result<MergeResult> {
        let rows = self.merge_rows(merge).await?;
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
        }];
        let mut stopped = false;
        let mut wrote_any = rows.iter().any(|r| r.done && r.body.is_some());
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
                let wrote = match row.role {
                    MergeRole::Kept | MergeRole::List => self.write_step(row).await,
                    MergeRole::MergedAway => self.delete_step(row).await,
                };
                match wrote {
                    Wrote::Done(made) => {
                        let (account, id) = (row.account, row.id);
                        self.db()
                            .call(move |s| s.merge_step_done(account, id, made.as_deref()))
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
                    // Nothing was written: the copies go again.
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
    /// server keeps.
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
            Put::Done { etag, fetched } => etag
                .clone()
                .or_else(|| fetched.as_ref().and_then(|f| f.etag.clone())),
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
            Ok((WriteOutcome::Done { .. }, _)) => {
                self.forget_at(row).await;
                Wrote::Done(None)
            }
            // Gone already: the copy is kept, so the step is done.
            Ok((WriteOutcome::Gone, _)) => {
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
        let rows = self.merge_rows(merge).await?;
        let account = rows.first().map_or(AccountId(0), |r| r.account);
        let rank = |r: &MergeRow| match r.role {
            MergeRole::MergedAway => 0,
            MergeRole::List => 1,
            MergeRole::Kept => 2,
        };
        let mut ordered: Vec<&MergeRow> = rows.iter().collect();
        ordered.sort_by_key(|r| (rank(r), r.id));
        let mut parts = Vec::with_capacity(ordered.len());
        let mut drop_rows: Vec<i64> = Vec::new();
        let mut release: Vec<i64> = Vec::new();
        for row in ordered {
            let (kind, state) = match row.role {
                MergeRole::MergedAway => {
                    let state = if row.done {
                        // Put back where nothing is.
                        match self
                            .put_over(row, row.raw.clone(), Condition::IfNoneMatchAny)
                            .await
                        {
                            Wrote::Done(_) => UndoState::Restored,
                            Wrote::Changed => UndoState::Exists,
                            Wrote::Gone => UndoState::Gone,
                            Wrote::Unavailable => UndoState::Unavailable,
                        }
                    } else {
                        UndoState::Untouched
                    };
                    (StepKind::Delete, state)
                }
                MergeRole::List | MergeRole::Kept => {
                    let state = match (&row.body, row.done, &row.merge_etag) {
                        (None, _, _) | (_, false, _) => UndoState::Untouched,
                        (Some(_), true, None) => UndoState::Changed,
                        (Some(_), true, Some(made)) => {
                            match self
                                .put_over(row, row.raw.clone(), Condition::IfMatch(made.clone()))
                                .await
                            {
                                Wrote::Done(_) => UndoState::Restored,
                                Wrote::Changed => UndoState::Changed,
                                Wrote::Gone => UndoState::Gone,
                                Wrote::Unavailable => UndoState::Unavailable,
                            }
                        }
                    };
                    let kind = if row.role == MergeRole::Kept {
                        StepKind::Save
                    } else {
                        StepKind::List
                    };
                    (kind, state)
                }
            };
            match state {
                UndoState::Restored | UndoState::Untouched => drop_rows.push(row.id),
                // Tried again later with Undo Merge.
                UndoState::Unavailable => {}
                UndoState::Changed | UndoState::Gone | UndoState::Exists => release.push(row.id),
            }
            parts.push(UndoPart {
                kind,
                name: row.name.clone(),
                state,
            });
        }
        let gone: HashSet<i64> = drop_rows.iter().copied().collect();
        self.db()
            .call(move |s| {
                for id in &gone {
                    s.remove_deleted(account, *id)?;
                }
                for id in &release {
                    s.release_merge_row(account, *id)?;
                }
                Ok(())
            })
            .await?;
        Ok(MergeUndo { parts, account })
    }
}
