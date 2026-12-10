//! Search On The Mail Server and saved searches in the desktop app
//! (design/mockups/search.html D22, D24, D27): the desktop's counterparts of
//! the server's routes (`crates/wemailit-server/src/api/mail_search.rs`),
//! with the same wire shapes, limits and texts:
//!
//! - `mail_search_server` `{ request }`: one account searched on its mail
//!   server (`ServerSearchView`), only when the person presses the button;
//! - `mail_search_server_open` `{ request: { folderId, uidvalidity, uid } }`:
//!   a hit that is not downloaded, read and stored so it opens
//!   (`OpenedServerHitView`, D22);
//! - `mail_saved_searches` `{}` (`SavedSearchListView`);
//! - `mail_saved_search_create` `{ request: { name, query } }`,
//!   `mail_saved_search_change` `{ savedSearchId, request: { name?, query? } }`,
//!   `mail_saved_search_remove` `{ savedSearchId }`,
//!   `mail_saved_search_restore` `{ savedSearchId }` (`SavedSearchView`).
//!
//! **Always this computer's copy (D27).** The search of stored mail is
//! `mail_search` over this computer's store; these commands never call a
//! WeMailIt server, linked or not. Search On The Mail Server asks the mail
//! server itself (IMAP), read-only, and stores nothing.
//!
//! **Security.** Words and filters reach the mail server only as IMAP quoted
//! strings or literals (the engine); the local owner's own accounts, folders
//! and saved searches only (`404` for any other id). Limits: the
//! `server_searches` window (20 per 10 minutes, counted first), one at a
//! time (the engine), and the engine's folder, time and hit bounds.
//!
//! **Nothing is deleted.** Removing a saved search keeps it for Undo; its
//! row is never deleted. No mail is touched.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::{
    AccountId, ErrorCode as MailCode, FolderId, SavedSearch, SavedSearchQuery, SavedSearchRefusal,
    SavedSearchScope, ServerFolderOutcome, ServerSearch, ServerSearchField, MAX_SAVED_SEARCHES,
    MAX_SAVED_SEARCH_NAME_CHARS,
};

use super::error::{mail_error, CommandError};
use super::mail::{id, parse, to_json, MailHost};
use super::wire::{MailAddressView, NoArgs, ServerSearchArgs};

/// The search commands (mail commands, see [`super::mail::MAIL_COMMANDS`]).
pub const SEARCH_COMMANDS: &[&str] = &[
    "mail_search_server",
    "mail_search_server_open",
    "mail_saved_searches",
    "mail_saved_search_create",
    "mail_saved_search_change",
    "mail_saved_search_remove",
    "mail_saved_search_restore",
];

/// Runs search command `name` (one of [`SEARCH_COMMANDS`]).
///
/// # Errors
///
/// The command's error; `not_found` for a name that is not one.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_search_server" => to_json(search_server(host, parse(args)?).await),
        "mail_search_server_open" => to_json(open_hit(host, parse(args)?).await),
        "mail_saved_searches" => to_json(list(host, parse(args)?).await),
        "mail_saved_search_create" => to_json(create(host, parse(args)?).await),
        "mail_saved_search_change" => to_json(change(host, parse(args)?).await),
        "mail_saved_search_remove" => to_json(remove(host, parse(args)?).await),
        "mail_saved_search_restore" => to_json(restore(host, parse(args)?).await),
        _ => Err(CommandError::not_found()),
    }
}

// ---------------------------------------------------------------------------
// Search On The Mail Server
// ---------------------------------------------------------------------------

/// The server's `ServerSearchHitView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // one per marker the list shows
pub struct ServerSearchHitView {
    /// Account id.
    pub account_id: String,
    /// Folder id.
    pub folder_id: String,
    /// The folder's `UIDVALIDITY` on the mail server when searched.
    pub uidvalidity: u32,
    /// The message's UID (with `uidvalidity`, what
    /// `mail_search_server_open` opens).
    pub uid: u32,
    /// The stored message, when downloaded.
    pub message_id: Option<String>,
    /// Its stored conversation, when downloaded.
    pub conversation_id: Option<String>,
    /// When the mail server received it.
    pub received: Option<i64>,
    /// The message's own date.
    pub date: Option<i64>,
    /// Subject.
    pub subject: Option<String>,
    /// Sender.
    pub from: Vec<MailAddressView>,
    /// Recipients.
    pub to: Vec<MailAddressView>,
    /// Not read yet.
    pub unread: bool,
    /// Flagged.
    pub flagged: bool,
    /// Has attachments.
    pub has_attachments: bool,
    /// Start of the text.
    pub snippet: Option<String>,
}

/// The server's `ServerSearchFolderView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSearchFolderView {
    /// Folder id.
    pub folder_id: String,
    /// How it went.
    pub outcome: String,
    /// For `searched`: how many matched.
    pub matched: Option<u64>,
}

/// The server's `ServerSearchView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSearchView {
    /// The hits, newest received first.
    pub hits: Vec<ServerSearchHitView>,
    /// Messages that matched.
    pub matched: u64,
    /// More matched than are listed.
    pub more: bool,
    /// Every folder was searched.
    pub complete: bool,
    /// Each folder's outcome.
    pub folders: Vec<ServerSearchFolderView>,
}

fn too_long(limits: &wemailit_core::EngineLimits) -> String {
    format!(
        "Use at most {} characters and {} words.",
        limits.max_search_chars, limits.max_search_words
    )
}

// The checks in the server route's order, then the answer's mapping.
#[allow(clippy::too_many_lines)]
async fn search_server(
    host: &MailHost,
    args: ServerSearchArgs,
) -> Result<ServerSearchView, CommandError> {
    host.hit_server_search()?;
    let mail = host.mail()?;
    let limits = host.engine()?.limits().clone();
    let request = args.request;
    let Some(account) = request.account_id else {
        return Err(CommandError::problem(
            "accountId",
            "required",
            "Choose an account.",
        ));
    };
    let mut query = ServerSearch::new(AccountId(id(account)?), request.q.unwrap_or_default());
    if let Some(folder) = request.folder_id {
        query.folder = Some(FolderId(id(folder)?));
    }
    query.include_trash_and_junk = request.include_junk_and_trash.unwrap_or(false);
    query.field = ServerSearchField::All;
    query.from = request.from;
    query.sent_to = request.sent_to;
    query.subject = request.subject;
    for (field, value) in [("since", &request.since), ("before", &request.before)] {
        let Some(text) = value.as_deref().filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        let day = wemailit_core::parse_search_day(text)
            .ok_or_else(|| CommandError::problem(field, "invalid", "Use a day as YYYY-MM-DD."))?;
        if field == "since" {
            query.since = Some(day);
        } else {
            query.before = Some(day);
        }
    }
    query.unread = request.unread.unwrap_or(false);
    query.flagged = request.flagged.unwrap_or(false);
    let max = wemailit_core::SERVER_SEARCH_MAX_RESULTS;
    if let Some(n) = request.limit {
        match u32::try_from(n) {
            Ok(n) if (1..=max).contains(&n) => query.limit = n,
            _ => {
                return Err(CommandError::problem(
                    "limit",
                    "invalid",
                    &format!("Use a whole number (limit: 1 to {max})."),
                ))
            }
        }
    }
    let found = match mail.search_server(query).await {
        Ok(found) => found,
        Err(e) if e.code == MailCode::InvalidInput => {
            let (field, code, message) = match e.field {
                Some("search.since") => ("since", "invalid", "Use a day as YYYY-MM-DD.".into()),
                Some("search.before") => ("before", "invalid", "Use a day as YYYY-MM-DD.".into()),
                Some("search.from") => ("from", "too_long", too_long(&limits)),
                Some("search.sent_to") => ("sentTo", "too_long", too_long(&limits)),
                Some("search.subject") => ("subject", "too_long", too_long(&limits)),
                Some("folder") => return Err(CommandError::not_found()),
                // `must not be empty without another condition`.
                _ if e.message.contains("empty") => {
                    ("q", "required", "Enter something to search for.".into())
                }
                _ => ("q", "too_long", too_long(&limits)),
            };
            return Err(CommandError::problem(field, code, &message));
        }
        Err(e) => return Err(mail_error(&e)),
    };
    Ok(ServerSearchView {
        hits: found
            .hits
            .into_iter()
            .map(|h| ServerSearchHitView {
                account_id: h.account_id.0.to_string(),
                folder_id: h.folder_id.0.to_string(),
                uidvalidity: h.uidvalidity,
                uid: h.uid,
                message_id: h.message.map(|m| m.0.to_string()),
                conversation_id: h.conversation.map(|c| c.0.to_string()),
                received: h.received,
                date: h.date,
                subject: h.subject,
                from: super::wire::addresses(&h.from),
                to: super::wire::addresses(&h.to),
                unread: !h.flags.seen,
                flagged: h.flags.flagged,
                has_attachments: h.has_attachments,
                snippet: h.snippet,
            })
            .collect(),
        matched: found.matched,
        more: found.more,
        complete: found.complete,
        folders: found
            .folders
            .into_iter()
            .map(|f| {
                let (outcome, matched) = match f.outcome {
                    ServerFolderOutcome::Searched { matched } => ("searched", Some(matched)),
                    ServerFolderOutcome::TimedOut => ("timed_out", None),
                    ServerFolderOutcome::Refused => ("refused", None),
                    ServerFolderOutcome::NotSupported => ("not_supported", None),
                    ServerFolderOutcome::Failed => ("failed", None),
                    ServerFolderOutcome::NotSearched => ("not_searched", None),
                };
                ServerSearchFolderView {
                    folder_id: f.folder.0.to_string(),
                    outcome: outcome.to_owned(),
                    matched,
                }
            })
            .collect(),
    })
}

/// `{ request: { folderId, uidvalidity, uid } }`: `mail_search_server_open`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenServerHitArgs {
    /// The hit.
    pub request: OpenServerHitRequest,
}

/// The server's `OpenServerHitRequest`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenServerHitRequest {
    /// The hit's folder.
    pub folder_id: i64,
    /// The hit's `uidvalidity`.
    pub uidvalidity: u32,
    /// The hit's `uid`.
    pub uid: u32,
}

/// The server's `OpenedServerHitView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedServerHitView {
    /// The stored message.
    pub message_id: String,
    /// Its conversation.
    pub conversation_id: String,
}

/// A hit that is not downloaded, read from the mail server and stored on
/// this computer so it opens (D22); counted like a mail action.
async fn open_hit(
    host: &MailHost,
    args: OpenServerHitArgs,
) -> Result<OpenedServerHitView, CommandError> {
    host.hit_action()?;
    let mail = host.mail()?;
    let request = args.request;
    let folder = FolderId(id(request.folder_id)?);
    let opened = mail
        .open_server_hit(folder, request.uidvalidity, request.uid)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(OpenedServerHitView {
        message_id: opened.message.0.to_string(),
        conversation_id: opened.conversation.0.to_string(),
    })
}

// ---------------------------------------------------------------------------
// Saved searches
// ---------------------------------------------------------------------------

/// The server's `SavedSearchScopeView`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SavedSearchScopeView {
    /// Every account.
    #[default]
    AllAccounts,
    /// One account.
    Account,
    /// One folder.
    Folder,
}

/// The server's `SavedSearchQueryView` (ids as strings, as the server
/// answers them; numbers are taken too).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
#[allow(clippy::struct_excessive_bools)] // one per filter of the screen
pub struct SavedSearchQueryView {
    /// The words.
    pub text: String,
    /// Where it looks.
    pub scope: SavedSearchScopeView,
    /// The account of an `account` or `folder` scope.
    pub account_id: Option<IdText>,
    /// The folder of a `folder` scope.
    pub folder_id: Option<IdText>,
    /// Junk and Trash too.
    pub include_junk_and_trash: bool,
    /// From.
    pub from: Option<String>,
    /// Sent To.
    pub sent_to: Option<String>,
    /// Subject words.
    pub subject: Option<String>,
    /// A date preset.
    pub date_preset: Option<String>,
    /// Between: first day.
    pub after: Option<String>,
    /// Between: last day.
    pub before: Option<String>,
    /// Has an attachment.
    pub has_attachment: bool,
    /// Unread.
    pub unread: bool,
    /// Flagged.
    pub flagged: bool,
    /// Tag keywords.
    pub tags: Vec<String>,
    /// Folder ids.
    pub folders: Vec<IdText>,
}

/// An id as the window sends it: a string (as the server answers) or a
/// number. Always answered as a string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum IdText {
    /// `"12"`.
    Text(String),
    /// `12`.
    Number(i64),
}

impl IdText {
    fn value(&self) -> Result<i64, CommandError> {
        match self {
            Self::Text(t) => t.parse::<i64>().map_err(|_| CommandError::not_found()),
            Self::Number(n) => id(*n),
        }
    }
}

/// The server's `SavedSearchView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSearchView {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it searches for.
    pub query: SavedSearchQueryView,
    /// When it was saved.
    pub created_at: i64,
    /// When it was last changed.
    pub updated_at: i64,
    /// When it was removed; `null` while listed.
    pub removed_at: Option<i64>,
}

/// The server's `SavedSearchListView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSearchListView {
    /// Listed, by name.
    pub items: Vec<SavedSearchView>,
    /// Removed (each can be put back), the latest removal first.
    pub removed: Vec<SavedSearchView>,
    /// The most that can be listed.
    pub max: u32,
}

/// The server's `NewSavedSearchRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewSavedSearchRequest {
    /// Its name.
    pub name: String,
    /// What it searches for.
    pub query: SavedSearchQueryView,
}

/// `{ request }`: `mail_saved_search_create`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateArgs {
    /// The server's `NewSavedSearchRequest`.
    pub request: NewSavedSearchRequest,
}

/// The server's `ChangeSavedSearchRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeSavedSearchRequest {
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// What it searches for now.
    #[serde(default)]
    pub query: Option<SavedSearchQueryView>,
}

/// `{ savedSearchId, request }`: `mail_saved_search_change`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeArgs {
    /// The saved search.
    pub saved_search_id: i64,
    /// The server's `ChangeSavedSearchRequest`.
    pub request: ChangeSavedSearchRequest,
}

/// `{ savedSearchId }`: remove and restore.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavedSearchArgs {
    /// The saved search.
    pub saved_search_id: i64,
}

fn view_of(s: SavedSearch) -> SavedSearchView {
    let q = s.query;
    let text = |n: i64| IdText::Text(n.to_string());
    SavedSearchView {
        id: s.id.to_string(),
        name: s.name,
        query: SavedSearchQueryView {
            text: q.text,
            scope: match q.scope {
                SavedSearchScope::AllAccounts => SavedSearchScopeView::AllAccounts,
                SavedSearchScope::Account => SavedSearchScopeView::Account,
                SavedSearchScope::Folder => SavedSearchScopeView::Folder,
            },
            account_id: q.account_id.map(text),
            folder_id: q.folder_id.map(text),
            include_junk_and_trash: q.include_junk_and_trash,
            from: q.from,
            sent_to: q.sent_to,
            subject: q.subject,
            date_preset: q.date_preset,
            after: q.after,
            before: q.before,
            has_attachment: q.has_attachment,
            unread: q.unread,
            flagged: q.flagged,
            tags: q.tags,
            folders: q.folders.into_iter().map(text).collect(),
        },
        created_at: s.created_at,
        updated_at: s.updated_at,
        removed_at: s.removed_at,
    }
}

fn query_of(q: SavedSearchQueryView) -> Result<SavedSearchQuery, CommandError> {
    if q.folders.len() > wemailit_core::SEARCH_MAX_FILTER_FOLDERS {
        return Err(CommandError::problem(
            "query",
            "too_many",
            "This search names too many folders.",
        ));
    }
    Ok(SavedSearchQuery {
        text: q.text,
        scope: match q.scope {
            SavedSearchScopeView::AllAccounts => SavedSearchScope::AllAccounts,
            SavedSearchScopeView::Account => SavedSearchScope::Account,
            SavedSearchScopeView::Folder => SavedSearchScope::Folder,
        },
        account_id: q.account_id.as_ref().map(IdText::value).transpose()?,
        folder_id: q.folder_id.as_ref().map(IdText::value).transpose()?,
        include_junk_and_trash: q.include_junk_and_trash,
        from: q.from,
        sent_to: q.sent_to,
        subject: q.subject,
        date_preset: q.date_preset,
        after: q.after,
        before: q.before,
        has_attachment: q.has_attachment,
        unread: q.unread,
        flagged: q.flagged,
        tags: q.tags,
        folders: q
            .folders
            .iter()
            .map(IdText::value)
            .collect::<Result<_, _>>()?,
    })
}

fn saved_error(e: &wemailit_core::MailError) -> CommandError {
    match (e.code, e.field) {
        (MailCode::InvalidInput, Some("name")) => CommandError::problem(
            "name",
            "invalid",
            &format!("Give the search a name of 1 to {MAX_SAVED_SEARCH_NAME_CHARS} characters."),
        ),
        (MailCode::InvalidInput, _) => CommandError::problem(
            "query",
            "invalid",
            "This search cannot be saved: a word, filter or day is not valid.",
        ),
        _ => mail_error(e),
    }
}

fn refusal(r: SavedSearchRefusal) -> CommandError {
    match r {
        SavedSearchRefusal::NotFound => CommandError::not_found(),
        SavedSearchRefusal::Full => CommandError::problem(
            "name",
            "too_many",
            &format!(
                "You have {MAX_SAVED_SEARCHES} saved searches, the most there can be. Remove one first."
            ),
        ),
        SavedSearchRefusal::TooManyRows => CommandError::problem(
            "name",
            "too_many_kept",
            "You have saved 100 searches, counting the ones you removed (they are kept so you can put them back). Put a removed one back and change it instead.",
        ),
    }
}

async fn list(host: &MailHost, _: NoArgs) -> Result<SavedSearchListView, CommandError> {
    let all = host
        .mail()?
        .saved_searches()
        .await
        .map_err(|e| mail_error(&e))?;
    let (removed, items): (Vec<_>, Vec<_>) = all.into_iter().partition(|s| s.removed_at.is_some());
    Ok(SavedSearchListView {
        items: items.into_iter().map(view_of).collect(),
        removed: removed.into_iter().map(view_of).collect(),
        max: u32::try_from(MAX_SAVED_SEARCHES).unwrap_or(u32::MAX),
    })
}

async fn create(host: &MailHost, args: CreateArgs) -> Result<SavedSearchView, CommandError> {
    host.hit_action()?;
    let query = query_of(args.request.query)?;
    let saved = host
        .mail()?
        .create_saved_search(args.request.name, query)
        .await
        .map_err(|e| saved_error(&e))?
        .map_err(refusal)?;
    Ok(view_of(saved))
}

async fn change(host: &MailHost, args: ChangeArgs) -> Result<SavedSearchView, CommandError> {
    host.hit_action()?;
    let saved_id = id(args.saved_search_id)?;
    let query = args.request.query.map(query_of).transpose()?;
    let saved = host
        .mail()?
        .change_saved_search(saved_id, args.request.name, query)
        .await
        .map_err(|e| saved_error(&e))?
        .map_err(refusal)?;
    Ok(view_of(saved))
}

async fn remove(host: &MailHost, args: SavedSearchArgs) -> Result<SavedSearchView, CommandError> {
    host.hit_action()?;
    let saved = host
        .mail()?
        .remove_saved_search(id(args.saved_search_id)?)
        .await
        .map_err(|e| saved_error(&e))?
        .map_err(refusal)?;
    Ok(view_of(saved))
}

async fn restore(host: &MailHost, args: SavedSearchArgs) -> Result<SavedSearchView, CommandError> {
    host.hit_action()?;
    let saved = host
        .mail()?
        .restore_saved_search(id(args.saved_search_id)?)
        .await
        .map_err(|e| saved_error(&e))?
        .map_err(refusal)?;
    Ok(view_of(saved))
}
