//! Contacts, round five: `mail_contact_duplicates`, `mail_hide_duplicates`,
//! `mail_merge_preview`, `mail_merge_contacts`, `mail_merge_finish` and
//! `mail_merge_undo`, the server's
//! `GET /mail/accounts/{accountId}/contact-duplicates`,
//! `POST /mail/contact-duplicates/hidden`, `POST /mail/contact-merges/preview`,
//! `POST /mail/contact-merges`, `POST /mail/contact-merges/{mergeId}/finish`
//! and `POST /mail/contact-merges/{mergeId}/undo`
//! (`crates/wemailit-server/src/api/contacts_merge.rs`), with the same wire
//! shapes, order of checks and error mapping.
//!
//! Each command counts towards its window first (`contacts` for finding,
//! `contacts_write` for everything else), then needs the engine, then looks
//! up the ids in its arguments, and only then reads the `request` (the
//! server's body). Names, addresses and card text are never logged.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::contacts::merge::{
    DuplicateGroup, MatchReason, MergeBlock, MergeChoices, MergePreview, MergeRequest, MergeResult,
    MergeRun, MergeUndo, StepReason, MAX_HIDE_CONTACTS, MAX_MERGE, MIN_MERGE,
};
use wemailit_core::{AccountId, DavItemId, ErrorCode as MailCode, MailError};

use super::contacts::{contact_view, summary_view, ContactSummaryView, ContactView};
use super::contacts_write::{invalid, write_error};
use super::error::{mail_error, CommandError};
use super::mail::{id, parse, to_json, MailHost};

/// The merge command names, in [`dispatch`] order.
pub const MERGE_COMMANDS: &[&str] = &[
    "mail_contact_duplicates",
    "mail_hide_duplicates",
    "mail_merge_preview",
    "mail_merge_contacts",
    "mail_merge_finish",
    "mail_merge_undo",
];

/// Longest `revision` taken (the server's).
const MAX_REVISION_CHARS: usize = 1024;

// ---------------------------------------------------------------------------
// Arguments (the server's bodies, ids as numbers)
// ---------------------------------------------------------------------------

/// The server's `HideDuplicatesRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HideDuplicatesRequest {
    /// 2 to 20 contacts of one account.
    pub contact_ids: Vec<i64>,
    /// Hide (`true`) or show again.
    pub hide: bool,
}

/// The server's `MergePreviewRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergePreviewRequest {
    /// 2 to 5 contacts.
    pub contact_ids: Vec<i64>,
}

/// The server's `MergeRevisionRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergeRevisionRequest {
    /// Contact id.
    pub contact_id: i64,
    /// Its revision as read.
    pub revision: String,
}

/// The server's `MergeChoicesRequest`.
#[derive(Debug, Clone, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergeChoicesRequest {
    /// The name's contact.
    #[serde(default)]
    pub name_id: Option<i64>,
    /// The nickname's contact.
    #[serde(default)]
    pub nickname_id: Option<i64>,
    /// Company and job title's contact.
    #[serde(default)]
    pub company_id: Option<i64>,
    /// The birthday's contact.
    #[serde(default)]
    pub birthday_id: Option<i64>,
    /// The note's contact.
    #[serde(default)]
    pub note_id: Option<i64>,
    /// Both notes.
    #[serde(default)]
    pub both_notes: bool,
    /// The photo's contact.
    #[serde(default)]
    pub photo_id: Option<i64>,
}

/// The server's `MergeContactsRequest`.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MergeContactsRequest {
    /// The contact kept.
    pub keep_id: i64,
    /// The others.
    pub other_ids: Vec<i64>,
    /// Every contact's revision as shown.
    pub revisions: Vec<MergeRevisionRequest>,
    /// What the kept contact takes from whom.
    #[serde(default)]
    pub choices: MergeChoicesRequest,
    /// Copy Details Into.
    #[serde(default)]
    pub copy_only: bool,
}

/// `{ accountId, hidden?, contactId? }` of `mail_contact_duplicates`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DuplicatesArgs {
    account_id: i64,
    #[serde(default)]
    hidden: Option<bool>,
    /// Only this contact's groups (a cheap read); without it the whole
    /// account is compared (its own smaller limit).
    #[serde(default)]
    contact_id: Option<i64>,
}

/// `{ request }` of the commands with a body only.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RequestArgs {
    request: Value,
}

/// `{ mergeId }` of `mail_merge_finish` and `mail_merge_undo`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MergeArgs {
    merge_id: i64,
}

// ---------------------------------------------------------------------------
// Views (the server's)
// ---------------------------------------------------------------------------

/// The server's `DuplicateContactView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateContactView {
    /// As listed.
    pub contact: ContactSummaryView,
    /// Its address book's name.
    pub book_name: String,
    /// Its first phone number.
    pub phone: Option<String>,
    /// Its last change.
    pub changed: Option<String>,
}

/// The server's `DuplicateGroupView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroupView {
    /// `email`, `phone` or `name`.
    pub reason: &'static str,
    /// Likely (email, phone) or possible (name).
    pub likely: bool,
    /// The value shared.
    pub value: String,
    /// The contacts.
    pub contacts: Vec<DuplicateContactView>,
    /// Contacts past 20.
    pub more: u32,
    /// Not The Same Person.
    pub hidden: bool,
}

/// The server's `DuplicatesView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicatesView {
    /// The groups.
    pub groups: Vec<DuplicateGroupView>,
    /// Hidden groups.
    pub hidden: u32,
    /// People compared.
    pub compared: u32,
    /// People not compared.
    pub not_compared: u32,
    /// Address books compared.
    pub books: u32,
    /// Last sync.
    pub synced_at: Option<i64>,
}

/// The server's `HideDuplicatesView`.
#[derive(Debug, Clone, Serialize)]
pub struct HideDuplicatesView {
    /// Pairs changed.
    pub changed: u32,
}

/// The server's `MergeSideView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeSideView {
    /// The contact as stored now.
    pub contact: ContactView,
    /// The lists naming it.
    pub lists: Vec<ContactSummaryView>,
    /// In the account's own book.
    pub personal: bool,
    /// Its last change.
    pub changed: Option<String>,
}

/// The server's `MergePreviewView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergePreviewView {
    /// The contacts.
    pub sides: Vec<MergeSideView>,
    /// The one kept by default.
    pub keep_id: String,
    /// `accounts` or `read_only`.
    pub blocked: Option<&'static str>,
}

/// The server's `MergeStepView`.
#[derive(Debug, Clone, Serialize)]
pub struct MergeStepView {
    /// `copies`, `save`, `list` or `delete`.
    pub kind: &'static str,
    /// The contact or list.
    pub name: String,
    /// How it ended.
    pub state: &'static str,
    /// `skipped`: why the list was left as it is.
    pub reason: Option<&'static str>,
}

/// The server's `MergeResultView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeResultView {
    /// `merged` or `changed`.
    pub outcome: &'static str,
    /// The merge.
    pub merge_id: Option<String>,
    /// The kept contact.
    pub contact: Option<ContactView>,
    /// The steps.
    pub steps: Vec<MergeStepView>,
    /// Every step done.
    pub finished: bool,
    /// Unknown fields gained.
    pub unknown_added: u32,
    /// `changed`: the contacts now.
    pub changed: Vec<ContactView>,
}

/// The server's `UndoPartView`.
#[derive(Debug, Clone, Serialize)]
pub struct UndoPartView {
    /// `save`, `list` or `delete`.
    pub kind: &'static str,
    /// Its name.
    pub name: String,
    /// How it ended.
    pub state: &'static str,
}

/// The server's `MergeUndoView`.
#[derive(Debug, Clone, Serialize)]
pub struct MergeUndoView {
    /// Each part.
    pub parts: Vec<UndoPartView>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The server's `merge_error`; `most`: how many contacts the command takes
/// at most (review L8).
fn merge_error(err: &MailError, field: &str, most: usize) -> CommandError {
    match err.code {
        MailCode::InvalidInput => CommandError::problem(
            field,
            "invalid",
            &format!("Choose 2 to {most} contacts of one account, each once."),
        ),
        _ => write_error(err),
    }
}

/// The server's `contacts_of`.
fn contacts_of(
    raw: &[i64],
    field: &str,
    min: usize,
    max: usize,
) -> Result<Vec<DavItemId>, CommandError> {
    if raw.len() < min || raw.len() > max {
        return Err(CommandError::problem(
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
    for v in raw {
        let contact = DavItemId(id(*v)?);
        if out.contains(&contact) {
            return Err(CommandError::problem(
                field,
                "invalid",
                "Choose each contact once.",
            ));
        }
        out.push(contact);
    }
    Ok(out)
}

fn reason_name(r: MatchReason) -> &'static str {
    r.as_str()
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

fn preview_view(p: MergePreview) -> MergePreviewView {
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
        blocked: p.blocked.map(MergeBlock::as_str),
    }
}

fn run_view(run: MergeRun) -> MergeResultView {
    MergeResultView {
        outcome: "merged",
        merge_id: Some(run.merge.to_string()),
        contact: run.contact.map(contact_view),
        steps: run
            .steps
            .into_iter()
            .map(|s| MergeStepView {
                kind: s.kind.as_str(),
                name: s.name,
                state: s.state.as_str(),
                reason: s.reason.map(StepReason::as_str),
            })
            .collect(),
        finished: run.finished,
        unknown_added: run.unknown_added,
        changed: Vec::new(),
    }
}

fn result_view(result: MergeResult) -> Result<MergeResultView, CommandError> {
    Ok(match result {
        MergeResult::Run(run) => run_view(run),
        MergeResult::Changed(cards) => MergeResultView {
            outcome: "changed",
            merge_id: None,
            contact: None,
            steps: Vec::new(),
            finished: false,
            unknown_added: 0,
            changed: cards.into_iter().map(contact_view).collect(),
        },
        MergeResult::Invalid(problems) => return Err(invalid(problems)),
    })
}

fn undo_view(u: MergeUndo) -> MergeUndoView {
    MergeUndoView {
        parts: u
            .parts
            .into_iter()
            .map(|p| UndoPartView {
                kind: p.kind.as_str(),
                name: p.name,
                state: p.state.as_str(),
            })
            .collect(),
    }
}

/// The server's `merge_request_of`.
fn merge_request_of(r: MergeContactsRequest) -> Result<MergeRequest, CommandError> {
    let keep = DavItemId(id(r.keep_id)?);
    let others = contacts_of(&r.other_ids, "otherIds", MIN_MERGE - 1, MAX_MERGE - 1)?;
    if others.contains(&keep) {
        return Err(CommandError::problem(
            "otherIds",
            "invalid",
            "Choose each contact once.",
        ));
    }
    if r.revisions.len() > MAX_MERGE {
        return Err(CommandError::problem(
            "revisions",
            "too_many",
            "Give one revision per contact.",
        ));
    }
    let mut revisions = Vec::with_capacity(r.revisions.len());
    for v in r.revisions {
        if v.revision.is_empty() || v.revision.chars().count() > MAX_REVISION_CHARS {
            return Err(CommandError::problem(
                "revisions",
                "invalid",
                "Open the contacts again, then merge.",
            ));
        }
        revisions.push((DavItemId(id(v.contact_id)?), v.revision));
    }
    let choice = |v: Option<i64>| -> Result<Option<DavItemId>, CommandError> {
        v.map(|v| id(v).map(DavItemId)).transpose()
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
// Commands
// ---------------------------------------------------------------------------

/// Runs merge command `name` (one of [`MERGE_COMMANDS`]).
///
/// # Errors
///
/// The command's error; `not_found` for another name.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_contact_duplicates" => to_json(duplicates(host, args).await),
        "mail_hide_duplicates" => to_json(hide(host, args).await),
        "mail_merge_preview" => to_json(preview(host, args).await),
        "mail_merge_contacts" => to_json(merge(host, args).await),
        "mail_merge_finish" => to_json(finish(host, args).await),
        "mail_merge_undo" => to_json(undo(host, args).await),
        _ => Err(CommandError::not_found()),
    }
}

async fn duplicates(host: &MailHost, args: Value) -> Result<DuplicatesView, CommandError> {
    // The whole account is compared at most every so often (review M6);
    // one contact's groups are a cheap read. Counted before anything else.
    let one = args.get("contactId").is_some_and(|v| !v.is_null());
    if one {
        host.hit_contacts()?;
    } else {
        host.hit_contacts_duplicates()?;
    }
    let mail = host.mail()?;
    let args: DuplicatesArgs = parse(args)?;
    let account = AccountId(id(args.account_id)?);
    let of = args.contact_id.map(id).transpose()?.map(DavItemId);
    let d = mail
        .contact_duplicates(account, args.hidden.unwrap_or(false), of)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(DuplicatesView {
        groups: d.groups.into_iter().map(group_view).collect(),
        hidden: d.hidden,
        compared: d.compared,
        not_compared: d.not_compared,
        books: d.books,
        synced_at: d.synced_at,
    })
}

async fn hide(host: &MailHost, args: Value) -> Result<HideDuplicatesView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: RequestArgs = parse(args)?;
    let request: HideDuplicatesRequest = parse(args.request)?;
    let ids = contacts_of(&request.contact_ids, "contactIds", 2, MAX_HIDE_CONTACTS)?;
    for contact in &ids {
        mail.check_contact(*contact)
            .await
            .map_err(|e| write_error(&e))?;
    }
    let changed = mail
        .hide_duplicates(ids, request.hide)
        .await
        .map_err(|e| merge_error(&e, "contactIds", MAX_HIDE_CONTACTS))?;
    Ok(HideDuplicatesView { changed })
}

async fn preview(host: &MailHost, args: Value) -> Result<MergePreviewView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: RequestArgs = parse(args)?;
    let request: MergePreviewRequest = parse(args.request)?;
    let ids = contacts_of(&request.contact_ids, "contactIds", MIN_MERGE, MAX_MERGE)?;
    let preview = mail
        .merge_preview(ids)
        .await
        .map_err(|e| merge_error(&e, "contactIds", MAX_MERGE))?;
    Ok(preview_view(preview))
}

async fn merge(host: &MailHost, args: Value) -> Result<MergeResultView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: RequestArgs = parse(args)?;
    let request: MergeContactsRequest = parse(args.request)?;
    let request = merge_request_of(request)?;
    for contact in std::iter::once(&request.keep).chain(&request.others) {
        mail.check_contact(*contact)
            .await
            .map_err(|e| write_error(&e))?;
    }
    let result = mail
        .merge_contacts(request)
        .await
        .map_err(|e| merge_error(&e, "otherIds", MAX_MERGE))?;
    result_view(result)
}

async fn finish(host: &MailHost, args: Value) -> Result<MergeResultView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: MergeArgs = parse(args)?;
    let merge = id(args.merge_id)?;
    let result = mail
        .finish_merge(merge)
        .await
        .map_err(|e| write_error(&e))?;
    result_view(result)
}

async fn undo(host: &MailHost, args: Value) -> Result<MergeUndoView, CommandError> {
    host.hit_contacts_write()?;
    let mail = host.mail()?;
    let args: MergeArgs = parse(args)?;
    let merge = id(args.merge_id)?;
    let undone = mail.undo_merge(merge).await.map_err(|e| write_error(&e))?;
    Ok(undo_view(undone))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contacts_are_counted_and_given_once() {
        assert_eq!(
            contacts_of(&[1, 2], "contactIds", 2, 5).unwrap(),
            [DavItemId(1), DavItemId(2)]
        );
        assert_eq!(
            contacts_of(&[1], "contactIds", 2, 5).unwrap_err().status,
            422
        );
        assert_eq!(
            contacts_of(&[1, 1], "contactIds", 2, 5).unwrap_err().status,
            422
        );
        assert_eq!(
            contacts_of(&[1, 0], "contactIds", 2, 5).unwrap_err().status,
            404
        );
    }

    #[test]
    fn a_merge_request_names_each_contact_once() {
        let request = |keep: i64, others: Vec<i64>| MergeContactsRequest {
            keep_id: keep,
            other_ids: others,
            revisions: vec![MergeRevisionRequest {
                contact_id: keep,
                revision: "\"1\"".into(),
            }],
            choices: MergeChoicesRequest {
                company_id: Some(2),
                ..MergeChoicesRequest::default()
            },
            copy_only: false,
        };
        let ok = merge_request_of(request(1, vec![2])).unwrap();
        assert_eq!(ok.choices.company, Some(DavItemId(2)));
        assert!(merge_request_of(request(1, vec![1])).is_err());
        assert!(merge_request_of(request(1, vec![])).is_err());
        assert!(merge_request_of(request(1, vec![2, 3, 4, 5, 6])).is_err());
    }
}
