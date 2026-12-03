//! Contacts, round five: finding duplicate contacts and merging them
//! (`design/mockups/contact-lists-and-merge.html`, decisions 8 to 17),
//! under [`Access::Mail`](super::Access::Mail) like every mail route.
//!
//! # Rules
//!
//! The rules of [`super::contacts_write`] hold: each request counts towards
//! `mail_contacts` (finding) or `mail_contacts_write` (everything else)
//! first, then every id in the path is looked up (another person's account,
//! contact or merge, a missing one and a malformed id all give the same
//! `404`), and only then is the body read.
//!
//! - **Finding** reads the cards stored here, never a mail server: grouped
//!   by the same email address or phone number ("likely") or the same full
//!   name ("possible"). Not The Same Person is remembered by WeMailIt, never
//!   written to a card.
//! - **Merging** two to five people of writable address books of one
//!   account: copies of every card the merge changes go under Recently
//!   Deleted first (all or none), then the kept contact is saved, the lists
//!   that named the others are pointed to it, and the others are deleted;
//!   each write only over the version read. A step that fails stops the
//!   merge (`finished: false`); `finish` tries the rest again.
//!   `copyOnly` (Copy Details Into) changes the kept contact only.
//! - **Undo** puts each part back over the version the merge wrote; a part
//!   changed since stays as it is and its copy stays under Recently Deleted.
//! - **Audit.** `mail.contacts_merged` (`count`, `lists`, `copyOnly`,
//!   `finished`, `retried`) and `mail.merge_undone` (`restored`, `left`)
//!   record the person, the account, the address book and counts, never a
//!   name, an address or anything else of a card. Finding and Not The Same
//!   Person are not audited (nothing on a server changes).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Path, RawQuery, Request},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use wemailit_core::contacts::merge::{
    DuplicateGroup, Duplicates, MergeChoices, MergePreview, MergeRequest, MergeResult, MergeRun,
    MergeUndo, StepKind, StepReason, StepState, UndoState, MAX_HIDE_CONTACTS, MAX_MERGE, MIN_MERGE,
};
use wemailit_core::{AccountId, DavItemId};

use super::contacts::{
    contact_view, id_of, summary_view, ContactSummaryView, ContactView, Counted,
};
use super::contacts_write::{invalid, read_json, write_error};
use super::error::{ApiError, ApiResult, AppError};
use super::mail::{mail_error, MailAccess};

/// Largest body of a merge, its preview or Not The Same Person.
const MAX_MERGE_BODY_BYTES: usize = 16 * 1024;

/// Longest `revision` taken.
const MAX_REVISION_CHARS: usize = 1024;

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// Query of `GET /mail/accounts/{accountId}/contact-duplicates`.
#[derive(Debug, IntoParams)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
#[allow(dead_code)] // documentation only; the query is parsed by `query_of`
pub struct DuplicatesParams {
    /// `true`: the groups marked Not The Same Person too (last, `hidden`).
    /// Default `false`.
    hidden: Option<bool>,
    /// Only the groups of this contact (of the account): a few indexed
    /// lookups rather than the whole account, for the card's Possible
    /// Duplicate line; counted as a contacts read. Without it the whole
    /// account is compared, counted against its own smaller limit.
    contact_id: Option<String>,
}

/// Contacts to mark Not The Same Person, or to show again.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HideDuplicatesRequest {
    /// 2 to 20 contacts of one account (every pair of them).
    pub contact_ids: Vec<String>,
    /// `true`: hide them as Not The Same Person; `false`: show them again.
    pub hide: bool,
}

/// Contacts to merge (2 to 5).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergePreviewRequest {
    /// Contact ids, in the order shown.
    pub contact_ids: Vec<String>,
}

/// The version of a contact as shown.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergeRevisionRequest {
    /// Contact id.
    pub contact_id: String,
    /// Its `revision` as read.
    pub revision: String,
}

/// Which contact each single field comes from (a contact id of the merge;
/// `null`: the kept contact's own).
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergeChoicesRequest {
    /// The name (full name and its parts).
    #[serde(default)]
    pub name_id: Option<String>,
    /// The nickname.
    #[serde(default)]
    pub nickname_id: Option<String>,
    /// Company and job title together.
    #[serde(default)]
    pub company_id: Option<String>,
    /// The birthday.
    #[serde(default)]
    pub birthday_id: Option<String>,
    /// The note.
    #[serde(default)]
    pub note_id: Option<String>,
    /// Both notes, one after the other (`noteId` is then ignored).
    #[serde(default)]
    pub both_notes: bool,
    /// The photo.
    #[serde(default)]
    pub photo_id: Option<String>,
}

/// A merge (or, with `copyOnly`, Copy Details Into).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergeContactsRequest {
    /// The contact kept.
    pub keep_id: String,
    /// The others (1 to 4): merged away, or with `copyOnly` only read.
    pub other_ids: Vec<String>,
    /// Every contact's `revision` as shown: nothing is written over a newer
    /// one.
    pub revisions: Vec<MergeRevisionRequest>,
    /// What the kept contact takes from whom.
    #[serde(default)]
    pub choices: MergeChoicesRequest,
    /// Copy Details Into: only the kept contact changes.
    #[serde(default)]
    pub copy_only: bool,
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// Why contacts are grouped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchReasonName {
    /// The same email address ("likely").
    Email,
    /// The same phone number ("likely").
    Phone,
    /// The same full name ("possible").
    Name,
}

/// A contact of a duplicate group. Its text is the mail server's: show it
/// as text only.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateContactView {
    /// As listed.
    pub contact: ContactSummaryView,
    /// Its address book's name.
    pub book_name: String,
    /// Its first phone number, as written.
    pub phone: Option<String>,
    /// Its last change (`YYYY-MM-DD`), when the card says.
    pub changed: Option<String>,
}

/// Contacts that may be the same person.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroupView {
    /// Why (the strongest reason of the group).
    pub reason: MatchReasonName,
    /// `true` ("Likely") for an email address or the same phone number,
    /// `false` ("Possible") for numbers only alike (`phone`) or a name.
    pub likely: bool,
    /// The value they share, as written.
    pub value: String,
    /// The contacts (at most 20).
    pub contacts: Vec<DuplicateContactView>,
    /// Contacts of the group past 20.
    pub more: u32,
    /// Marked Not The Same Person.
    pub hidden: bool,
}

/// The possible duplicates of one account.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DuplicatesView {
    /// Likely groups first (at most 500; hidden ones last when asked for).
    pub groups: Vec<DuplicateGroupView>,
    /// Groups marked Not The Same Person ("Show N Hidden").
    pub hidden: u32,
    /// People compared.
    pub compared: u32,
    /// People past 5,000, not compared.
    pub not_compared: u32,
    /// Address books compared.
    pub books: u32,
    /// When the account's address books were last synced (Unix seconds).
    pub synced_at: Option<i64>,
}

/// Not The Same Person, changed.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HideDuplicatesView {
    /// Pairs marked or shown again.
    pub changed: u32,
}

/// Why contacts cannot be merged (offer Copy Details Into instead).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergeBlockName {
    /// They are of different mail accounts.
    Accounts,
    /// One is in an address book shared read-only.
    ReadOnly,
}

/// One contact of a merge to choose from.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeSideView {
    /// The contact as stored now (`revision` is what the merge sends).
    pub contact: ContactView,
    /// The lists of its address book that name it.
    pub lists: Vec<ContactSummaryView>,
    /// Its address book is the account's own one.
    pub personal: bool,
    /// Its last change (`YYYY-MM-DD`), when the card says.
    pub changed: Option<String>,
}

/// What the merge dialog starts from.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergePreviewView {
    /// The contacts, in the order asked.
    pub sides: Vec<MergeSideView>,
    /// The one kept unless the person picks another.
    pub keep_id: String,
    /// Why they cannot be merged (`null`: they can).
    pub blocked: Option<MergeBlockName>,
}

/// A step of a merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergeStepKind {
    /// Copies of the originals kept under Recently Deleted.
    Copies,
    /// The kept contact saved.
    Save,
    /// A list pointed to the kept contact.
    List,
    /// A merged-away contact moved to Recently Deleted.
    Delete,
}

/// How a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergeStepState {
    /// Done.
    Done,
    /// Changed on the mail server since it was read: not written.
    Changed,
    /// No longer on the mail server.
    Gone,
    /// The mail server could not be reached or did not answer.
    Unavailable,
    /// Not tried: a step before it did not finish.
    NotTried,
    /// A list WeMailIt could not change: left as it is, still naming the
    /// merged-away contact (`reason` says why). Not done: show it as a
    /// warning.
    Skipped,
}

/// Why a merge left a list as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergeStepReason {
    /// The list is in a book shared read only.
    ReadOnly,
    /// The mail server gave the list no version to write over.
    NoVersion,
    /// The list is past what WeMailIt changes.
    TooLarge,
    /// The list is written in a way WeMailIt does not change.
    NotEditable,
    /// The list (of another address book) names the contact by address and
    /// the merged contact has none for it: that member stays as it was.
    NoAddress,
}

/// One step and how it ended. `name` is the mail server's text.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeStepView {
    /// Which step.
    pub kind: MergeStepKind,
    /// The contact or list it is about (empty for the copies).
    pub name: String,
    /// How it ended.
    pub state: MergeStepState,
    /// `skipped`: why the list was left as it is; `null` otherwise.
    pub reason: Option<MergeStepReason>,
}

/// How a merge ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergeOutcomeName {
    /// Copies kept and the steps tried (`finished`, or stopped at one).
    Merged,
    /// A contact changed on the mail server since it was shown (or is
    /// gone): nothing was merged. `changed` holds them as stored now.
    Changed,
}

/// What a merge, or trying its last step again, ended with.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeResultView {
    /// Merged or changed.
    pub outcome: MergeOutcomeName,
    /// `merged`: for `finish` and `undo`.
    pub merge_id: Option<String>,
    /// `merged`: the kept contact as stored now (`null` when it could not
    /// be read).
    pub contact: Option<ContactView>,
    /// `merged`: every step, in order.
    pub steps: Vec<MergeStepView>,
    /// `merged`: every step done.
    pub finished: bool,
    /// `merged`: fields WeMailIt cannot show that the kept contact gained
    /// from the others.
    pub unknown_added: u32,
    /// `changed`: the contacts as stored now.
    pub changed: Vec<ContactView>,
}

/// What Undo did to one part of a merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UndoStateName {
    /// Put back as it was.
    Restored,
    /// Nothing to put back: the merge never changed it.
    Untouched,
    /// Changed on the mail server since the merge: left as it is (its copy
    /// stays under Recently Deleted).
    Changed,
    /// Gone from the mail server, or its address book is (its copy stays).
    Gone,
    /// Something is at its place already (its copy stays).
    Exists,
    /// The mail server could not be reached (Undo Merge again later).
    Unavailable,
}

/// One part of a merge undone. `name` is the mail server's text.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UndoPartView {
    /// The kept contact (`save`), a list, or a merged-away contact
    /// (`delete`).
    pub kind: MergeStepKind,
    /// Its name.
    pub name: String,
    /// How it ended.
    pub state: UndoStateName,
}

/// What undoing a merge did.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MergeUndoView {
    /// Merged-away contacts first, then lists, then the kept contact.
    pub parts: Vec<UndoPartView>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn problem(field: &str, code: &'static str, message: &str) -> AppError {
    let mut e = crate::settings::Errors::default();
    e.add(field, code, message);
    AppError::validation(e.into_vec())
}

/// An engine error of a merge: input the engine refuses (contacts of more
/// than one account, a contact named twice) is a field problem of `field`;
/// everything else as for any contacts change. `most`: how many contacts
/// the operation takes at most (5 to merge, 20 for Not The Same Person,
/// review L8).
fn merge_error(err: &wemailit_core::MailError, field: &str, most: usize) -> AppError {
    match err.code {
        wemailit_core::ErrorCode::InvalidInput => problem(
            field,
            "invalid",
            &format!("Choose 2 to {most} contacts of one account, each once."),
        ),
        _ => write_error(err),
    }
}

/// `hidden` (`true` or `false`, default `false`) and `contactId` of the
/// query (a malformed id is the same `404` as an unknown one).
fn query_of(query: Option<&str>) -> ApiResult<(bool, Option<DavItemId>)> {
    let mut hidden = false;
    let mut contact = None;
    for (k, v) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if k == "hidden" {
            hidden = match v.as_ref() {
                "true" => true,
                "false" => false,
                _ => return Err(problem("hidden", "invalid", "Use true or false.")),
            };
        } else if k == "contactId" {
            contact = Some(DavItemId(id_of(&v)?));
        }
    }
    Ok((hidden, contact))
}

/// Contact ids of a body, `min` to `max` of them, each once (a malformed id
/// is the same `404` as an unknown one).
fn contacts_of(raw: &[String], field: &str, min: usize, max: usize) -> ApiResult<Vec<DavItemId>> {
    if raw.len() < min || raw.len() > max {
        return Err(problem(
            field,
            if raw.len() < min {
                "required"
            } else {
                "too_many"
            },
            &format!("Choose {min} to {max} contacts."),
        ));
    }
    let mut out: Vec<DavItemId> = Vec::with_capacity(raw.len());
    for id in raw {
        let id = DavItemId(id_of(id)?);
        if out.contains(&id) {
            return Err(problem(field, "invalid", "Choose each contact once."));
        }
        out.push(id);
    }
    Ok(out)
}

fn reason_name(r: wemailit_core::contacts::merge::MatchReason) -> MatchReasonName {
    use wemailit_core::contacts::merge::MatchReason;
    match r {
        MatchReason::Email => MatchReasonName::Email,
        // Alike numbers are answered as a phone match that is not likely.
        MatchReason::Phone | MatchReason::PhoneAlike => MatchReasonName::Phone,
        MatchReason::Name => MatchReasonName::Name,
    }
}

fn group_view(g: DuplicateGroup) -> DuplicateGroupView {
    DuplicateGroupView {
        reason: reason_name(g.reason),
        likely: g.reason.likely(),
        value: g.value,
        contacts: g
            .contacts
            .into_iter()
            .map(|c| DuplicateContactView {
                contact: summary_view(c.summary),
                book_name: c.book_name,
                phone: c.phone,
                changed: c.changed,
            })
            .collect(),
        more: g.more,
        hidden: g.hidden,
    }
}

fn duplicates_view(d: Duplicates) -> DuplicatesView {
    DuplicatesView {
        groups: d.groups.into_iter().map(group_view).collect(),
        hidden: d.hidden,
        compared: d.compared,
        not_compared: d.not_compared,
        books: d.books,
        synced_at: d.synced_at,
    }
}

fn preview_view(p: MergePreview) -> MergePreviewView {
    use wemailit_core::contacts::merge::MergeBlock;
    MergePreviewView {
        sides: p
            .sides
            .into_iter()
            .map(|s| MergeSideView {
                contact: contact_view(s.contact),
                lists: s.lists.into_iter().map(summary_view).collect(),
                personal: s.personal,
                changed: s.changed,
            })
            .collect(),
        keep_id: p.keep.0.to_string(),
        blocked: p.blocked.map(|b| match b {
            MergeBlock::Accounts => MergeBlockName::Accounts,
            MergeBlock::ReadOnly => MergeBlockName::ReadOnly,
        }),
    }
}

fn kind_name(k: StepKind) -> MergeStepKind {
    match k {
        StepKind::Copies => MergeStepKind::Copies,
        StepKind::Save => MergeStepKind::Save,
        StepKind::List => MergeStepKind::List,
        StepKind::Delete => MergeStepKind::Delete,
    }
}

fn state_name(s: StepState) -> MergeStepState {
    match s {
        StepState::Done => MergeStepState::Done,
        StepState::Changed => MergeStepState::Changed,
        StepState::Gone => MergeStepState::Gone,
        StepState::Unavailable => MergeStepState::Unavailable,
        StepState::NotTried => MergeStepState::NotTried,
        StepState::Skipped => MergeStepState::Skipped,
    }
}

fn reason_of(r: StepReason) -> MergeStepReason {
    match r {
        StepReason::ReadOnly => MergeStepReason::ReadOnly,
        StepReason::NoVersion => MergeStepReason::NoVersion,
        StepReason::TooLarge => MergeStepReason::TooLarge,
        StepReason::NotEditable => MergeStepReason::NotEditable,
        StepReason::NoAddress => MergeStepReason::NoAddress,
    }
}

fn run_view(run: MergeRun) -> MergeResultView {
    MergeResultView {
        outcome: MergeOutcomeName::Merged,
        merge_id: Some(run.merge.to_string()),
        contact: run.contact.map(contact_view),
        steps: run
            .steps
            .into_iter()
            .map(|s| MergeStepView {
                kind: kind_name(s.kind),
                name: s.name,
                state: state_name(s.state),
                reason: s.reason.map(reason_of),
            })
            .collect(),
        finished: run.finished,
        unknown_added: run.unknown_added,
        changed: Vec::new(),
    }
}

/// A merge result as its view, auditing a run as `mail.contacts_merged`
/// with `extra` and the steps' counts.
async fn result_view(
    mail: &MailAccess,
    result: MergeResult,
    mut extra: serde_json::Value,
) -> ApiResult<Json<MergeResultView>> {
    Ok(Json(match result {
        MergeResult::Run(run) => {
            let lists = run
                .steps
                .iter()
                .filter(|s| s.kind == StepKind::List && s.state == StepState::Done)
                .count();
            let deleted = run
                .steps
                .iter()
                .filter(|s| s.kind == StepKind::Delete && s.state == StepState::Done)
                .count();
            if let Some(map) = extra.as_object_mut() {
                map.insert("lists".into(), lists.into());
                map.insert("count".into(), deleted.into());
                map.insert("finished".into(), run.finished.into());
            }
            // The writes happened: the steps (and the merge's id) are
            // answered even when the audit entry cannot be written
            // (recheck L-h), which is logged.
            if let Err(err) = mail
                .audit_contacts("mail.contacts_merged", run.account, Some(run.book), extra)
                .await
            {
                tracing::error!(
                    code = "contacts_merge_audit_failed",
                    account = %run.account.0,
                    error = ?err,
                    "a merge wrote to the mail server but its audit entry could not be written"
                );
            }
            run_view(run)
        }
        MergeResult::Changed(cards) => MergeResultView {
            outcome: MergeOutcomeName::Changed,
            merge_id: None,
            contact: None,
            steps: Vec::new(),
            finished: false,
            unknown_added: 0,
            changed: cards.into_iter().map(contact_view).collect(),
        },
        MergeResult::Invalid(problems) => return Err(invalid(problems)),
    }))
}

fn undo_view(u: MergeUndo) -> MergeUndoView {
    MergeUndoView {
        parts: u
            .parts
            .into_iter()
            .map(|p| UndoPartView {
                kind: kind_name(p.kind),
                name: p.name,
                state: match p.state {
                    UndoState::Restored => UndoStateName::Restored,
                    UndoState::Untouched => UndoStateName::Untouched,
                    UndoState::Changed => UndoStateName::Changed,
                    UndoState::Gone => UndoStateName::Gone,
                    UndoState::Exists => UndoStateName::Exists,
                    UndoState::Unavailable => UndoStateName::Unavailable,
                },
            })
            .collect(),
    }
}

/// The merge request as the engine takes it.
fn merge_request_of(r: MergeContactsRequest) -> ApiResult<MergeRequest> {
    let keep = DavItemId(id_of(&r.keep_id)?);
    let others = contacts_of(&r.other_ids, "otherIds", MIN_MERGE - 1, MAX_MERGE - 1)?;
    if others.contains(&keep) {
        return Err(problem("otherIds", "invalid", "Choose each contact once."));
    }
    if r.revisions.len() > MAX_MERGE {
        return Err(problem(
            "revisions",
            "too_many",
            "Give one revision per contact.",
        ));
    }
    let mut revisions = Vec::with_capacity(r.revisions.len());
    for v in r.revisions {
        if v.revision.is_empty() || v.revision.chars().count() > MAX_REVISION_CHARS {
            return Err(problem(
                "revisions",
                "invalid",
                "Open the contacts again, then merge.",
            ));
        }
        revisions.push((DavItemId(id_of(&v.contact_id)?), v.revision));
    }
    let choice = |id: Option<String>| -> ApiResult<Option<DavItemId>> {
        id.map(|id| id_of(&id).map(DavItemId)).transpose()
    };
    let c = r.choices;
    Ok(MergeRequest {
        keep,
        others,
        revisions,
        choices: MergeChoices {
            name: choice(c.name_id)?,
            nickname: choice(c.nickname_id)?,
            company: choice(c.company_id)?,
            birthday: choice(c.birthday_id)?,
            note: choice(c.note_id)?,
            both_notes: c.both_notes,
            photo: choice(c.photo_id)?,
        },
        copy_only: r.copy_only,
    })
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// The possible duplicate contacts of one account, from what is stored here
/// (nothing is asked of a mail server; names, addresses and numbers, never
/// whole cards): grouped by the same email address or phone number
/// ("likely"), or numbers that are only alike (the same last nine digits)
/// or the same full name ("possible"). Lists are never grouped. With
/// `contactId`, only that contact's groups.
#[utoipa::path(
    get,
    path = "/mail/accounts/{accountId}/contact-duplicates",
    operation_id = "contact_duplicates",
    tag = "mail",
    security(("session" = [])),
    params(("accountId" = String, Path, description = "Mail account id"), DuplicatesParams),
    responses(
        (status = 200, description = "The groups", body = DuplicatesView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin", body = ApiError),
        (status = 404, description = "`not_found`: no such account of yours (or not one this sign-in opens), or a malformed `contactId`", body = ApiError),
        (status = 422, description = "`validation_failed`: `hidden` (`invalid`)", body = ApiError),
        (status = 429, description = "`rate_limited` (with `contactId`: 300 contacts requests a minute; the whole account: 20 every 5 minutes)", body = ApiError),
    )
)]
pub async fn contact_duplicates(
    mail: MailAccess,
    Path(account): Path<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<DuplicatesView>> {
    // The whole account is compared at most every so often (review M6);
    // one contact's groups are a cheap read. The limit is taken before
    // anything is looked at; a malformed query still counts as a read.
    let parsed = query_of(query.as_deref());
    mail.count_contacts(match parsed {
        Ok((_, None)) => Counted::Duplicates,
        _ => Counted::Read,
    })?;
    let account = AccountId(id_of(&account)?);
    let (hidden, of) = parsed?;
    let found = mail
        .mail()
        .contact_duplicates(account, hidden, of)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(duplicates_view(found)))
}

/// Marks contacts Not The Same Person (every pair of them), or shows them
/// again. Remembered by WeMailIt for the account; nothing is written to a
/// card or a mail server.
#[utoipa::path(
    post,
    path = "/mail/contact-duplicates/hidden",
    operation_id = "hide_duplicates",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = HideDuplicatesRequest,
    responses(
        (status = 200, description = "Marked or shown again", body = HideDuplicatesView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such contact of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `contactIds` (`required`, `too_many`, `invalid`: 2 to 20 contacts of one account, each once)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute)", body = ApiError),
    )
)]
pub async fn hide_duplicates(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_contacts(Counted::Write)?;
    let request: HideDuplicatesRequest = match read_json(req, MAX_MERGE_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let ids = contacts_of(&request.contact_ids, "contactIds", 2, MAX_HIDE_CONTACTS)?;
    for id in &ids {
        mail.mail()
            .check_contact(*id)
            .await
            .map_err(|e| write_error(&e))?;
    }
    let changed = mail
        .mail()
        .hide_duplicates(ids, request.hide)
        .await
        .map_err(|e| merge_error(&e, "contactIds", MAX_HIDE_CONTACTS))?;
    Ok(Json(HideDuplicatesView { changed }).into_response())
}

/// What merging contacts starts from: each contact as stored now, the lists
/// that name it, the one kept unless the person picks another, and why they
/// cannot be merged (different accounts, or a read-only address book: Copy
/// Details Into instead). Nothing is asked of a mail server or changed.
#[utoipa::path(
    post,
    path = "/mail/contact-merges/preview",
    operation_id = "merge_preview",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = MergePreviewRequest,
    responses(
        (status = 200, description = "The contacts", body = MergePreviewView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such contact of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `contactIds` (`required`, `too_many`, `invalid`); or `mail_action_refused`: a list is never merged", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute)", body = ApiError),
    )
)]
pub async fn merge_preview(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_contacts(Counted::Write)?;
    let request: MergePreviewRequest = match read_json(req, MAX_MERGE_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let ids = contacts_of(&request.contact_ids, "contactIds", MIN_MERGE, MAX_MERGE)?;
    let preview = mail
        .mail()
        .merge_preview(ids)
        .await
        .map_err(|e| merge_error(&e, "contactIds", MAX_MERGE))?;
    Ok(Json(preview_view(preview)).into_response())
}

/// Merges contacts into the kept one (decisions 12 to 16). Copies of every
/// card it changes go under Recently Deleted first, then, each only over
/// the version shown: the kept contact is saved, the lists that named the
/// others are pointed to it, the others are deleted. Stops at the first step
/// that fails (`finished: false`). With `copyOnly`, only the kept contact
/// changes.
#[utoipa::path(
    post,
    path = "/mail/contact-merges",
    operation_id = "merge_contacts",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = MergeContactsRequest,
    responses(
        (status = 200, description = "Merged (`merged`: the steps), or a contact changed since it was shown (`changed`, nothing merged)", body = MergeResultView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such contact of yours", body = ApiError),
        (status = 413, description = "`payload_too_large`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`: the body is not `application/json`", body = ApiError),
        (status = 422, description = "`validation_failed`: `otherIds` (`required`, `too_many`, `invalid`), `revisions` (`required`, `invalid`), `choices` (`invalid`), `contacts` (`unchanged`: Copy Details Into had nothing to copy), the merged card's fields (`too_many`, …), `card_too_large`; or `mail_action_refused`: a list, a read-only address book, different accounts, or no room under Recently Deleted", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn merge_contacts(mail: MailAccess, req: Request) -> ApiResult<Response> {
    mail.count_contacts(Counted::Write)?;
    let request: MergeContactsRequest = match read_json(req, MAX_MERGE_BODY_BYTES).await? {
        Ok(r) => r,
        Err(res) => return Ok(res),
    };
    let copy_only = request.copy_only;
    let request = merge_request_of(request)?;
    for id in std::iter::once(&request.keep).chain(&request.others) {
        mail.mail()
            .check_contact(*id)
            .await
            .map_err(|e| write_error(&e))?;
    }
    let result = mail
        .mail()
        .merge_contacts(request)
        .await
        .map_err(|e| merge_error(&e, "otherIds", MAX_MERGE))?;
    Ok(
        result_view(&mail, result, serde_json::json!({ "copyOnly": copy_only }))
            .await?
            .into_response(),
    )
}

/// Tries the steps of a merge that did not finish again, in order (Try The
/// Last Step Again).
#[utoipa::path(
    post,
    path = "/mail/contact-merges/{mergeId}/finish",
    operation_id = "finish_merge",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("mergeId" = String, Path, description = "The `mergeId` of the merge")),
    responses(
        (status = 200, description = "The steps (`merged`)", body = MergeResultView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such merge of yours (or undone, or past 30 days)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn finish_merge(
    mail: MailAccess,
    Path(merge): Path<String>,
) -> ApiResult<Json<MergeResultView>> {
    mail.count_contacts(Counted::Write)?;
    let id = id_of(&merge)?;
    let result = mail
        .mail()
        .finish_merge(id)
        .await
        .map_err(|e| write_error(&e))?;
    result_view(&mail, result, serde_json::json!({ "retried": true })).await
}

/// Undoes a merge (decision 17): the merged-away contacts put back where
/// nothing is, the lists and the kept contact as they were, each only over
/// the version the merge wrote. A part changed since stays as it is, and
/// its copy stays under Recently Deleted.
#[utoipa::path(
    post,
    path = "/mail/contact-merges/{mergeId}/undo",
    operation_id = "undo_merge",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("mergeId" = String, Path, description = "The `mergeId` of the merge")),
    responses(
        (status = 200, description = "Each part and how it ended", body = MergeUndoView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such merge of yours (or undone already, or past 30 days)", body = ApiError),
        (status = 429, description = "`rate_limited` (60 contacts changes a minute) or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn undo_merge(
    mail: MailAccess,
    Path(merge): Path<String>,
) -> ApiResult<Json<MergeUndoView>> {
    mail.count_contacts(Counted::Write)?;
    let id = id_of(&merge)?;
    let undone = mail
        .mail()
        .undo_merge(id)
        .await
        .map_err(|e| write_error(&e))?;
    let restored = undone
        .parts
        .iter()
        .filter(|p| p.state == UndoState::Restored)
        .count();
    let left = undone
        .parts
        .iter()
        .filter(|p| !matches!(p.state, UndoState::Restored | UndoState::Untouched))
        .count();
    // As for a merge: what Undo did is answered even when its audit entry
    // cannot be written (recheck L-h), which is logged.
    if let Err(err) = mail
        .audit_contacts(
            "mail.merge_undone",
            undone.account,
            None,
            serde_json::json!({ "restored": restored, "left": left }),
        )
        .await
    {
        tracing::error!(
            code = "contacts_merge_audit_failed",
            account = %undone.account.0,
            error = ?err,
            "an undo wrote to the mail server but its audit entry could not be written"
        );
    }
    Ok(Json(undo_view(undone)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn hidden_is_true_or_false_and_a_contact_may_be_named() {
        assert!(!query_of(None).unwrap().0);
        assert!(query_of(Some("hidden=true")).unwrap().0);
        assert!(!query_of(Some("hidden=false&x=1")).unwrap().0);
        assert!(query_of(Some("hidden=1")).is_err());
        assert_eq!(query_of(None).unwrap().1, None);
        assert!(query_of(Some("contactId=x")).is_err());
    }

    #[test]
    fn contacts_are_counted_and_given_once() {
        assert_eq!(
            contacts_of(&ids(&["1", "2"]), "contactIds", 2, 5).unwrap(),
            [DavItemId(1), DavItemId(2)]
        );
        assert!(contacts_of(&ids(&["1"]), "contactIds", 2, 5).is_err());
        assert!(contacts_of(&ids(&["1", "1"]), "contactIds", 2, 5).is_err());
        assert!(contacts_of(&ids(&["1", "2", "3", "4", "5", "6"]), "contactIds", 2, 5).is_err());
        assert!(contacts_of(&ids(&["1", "x"]), "contactIds", 2, 5).is_err());
    }

    #[test]
    fn a_merge_request_names_each_contact_once() {
        let request = |keep: &str, others: &[&str]| MergeContactsRequest {
            keep_id: keep.to_owned(),
            other_ids: ids(others),
            revisions: vec![MergeRevisionRequest {
                contact_id: keep.to_owned(),
                revision: "\"1\"".into(),
            }],
            choices: MergeChoicesRequest {
                company_id: Some("2".into()),
                ..MergeChoicesRequest::default()
            },
            copy_only: false,
        };
        let ok = merge_request_of(request("1", &["2"])).unwrap();
        assert_eq!(ok.keep, DavItemId(1));
        assert_eq!(ok.choices.company, Some(DavItemId(2)));
        assert!(merge_request_of(request("1", &["1"])).is_err());
        assert!(merge_request_of(request("1", &[])).is_err());
        assert!(merge_request_of(request("1", &["2", "3", "4", "5", "6"])).is_err());
    }
}
