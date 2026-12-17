//! Search On The Mail Server and saved searches (design/mockups/search.html
//! D22, D23, D24). The search of the stored mail is `POST /mail/search`
//! (`mail.rs`).
//!
//! Same access class and guard as the other mail routes
//! ([`Access::Mail`](super::Access::Mail)): the signed-in person's own
//! accounts, folders and saved searches only, CSRF on every `POST` and
//! `PUT`. An account, folder or saved search id that is not the person's,
//! unknown or malformed gives the same `404 not_found`.
//!
//! **Search On The Mail Server** (`POST /mail/search/server`) runs only when
//! the person presses the button, one account per request, never by itself.
//! The words and filters reach the mail server only as IMAP quoted strings
//! or literals (the engine's `imap/search.rs`), never as IMAP syntax. Limits:
//! the person's `mail_server_search` rate limit (checked first, before the
//! body is read), one at a time per person (the engine), at most 25 folders,
//! 20 s each and 60 s in all, at most 100 hits. Nothing is stored; the text is
//! never logged.
//!
//! **Saved searches** keep a name and the words, filters and scope (at most
//! 4 KiB), never results: nothing runs in the background. At most 20 are
//! listed. Removing one keeps it for Undo; its row is never deleted.
//! Changes count against the mail action rate limit (`mail_action`).

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{extract::Path, Json};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::{
    AccountId, ErrorCode as MailCode, FolderId, SavedSearch, SavedSearchQuery, SavedSearchRefusal,
    SavedSearchScope, ServerFolderOutcome, ServerSearch, ServerSearchField, MAX_SAVED_SEARCHES,
    MAX_SAVED_SEARCH_NAME_CHARS,
};

use super::error::{ApiError, ApiResult, AppError};
use super::mail::{addresses, mail_error, not_found, parse_id, MailAccess, MailAddressView};

fn problem(field: &str, code: &str, message: &str) -> AppError {
    let mut e = crate::settings::Errors::default();
    e.add(field, code, message);
    AppError::validation(e.into_vec())
}

// ---------------------------------------------------------------------------
// Search On The Mail Server
// ---------------------------------------------------------------------------

/// The body of `POST /mail/search/server`. The words travel in the body, so
/// a reverse proxy's access log never sees them.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerSearchRequest {
    /// The account of yours to search. Required.
    #[serde(default)]
    pub account_id: Option<String>,
    /// Only this folder of the account (it may be Junk or Trash). Default:
    /// every folder except Junk and Trash (at most 25).
    #[serde(default)]
    pub folder_id: Option<String>,
    /// Also Junk and Trash (with no `folderId`). Default false.
    #[serde(default)]
    pub include_junk_and_trash: Option<bool>,
    /// The words (at most 200 characters and 10 words), anywhere in the
    /// message. Plain text, never IMAP syntax.
    #[serde(default)]
    pub q: Option<String>,
    /// The sender holds this text.
    #[serde(default)]
    pub from: Option<String>,
    /// A `To` or `Cc` recipient holds this text.
    #[serde(default)]
    pub sent_to: Option<String>,
    /// The subject holds each of these words.
    #[serde(default)]
    pub subject: Option<String>,
    /// Received on or after this day (`YYYY-MM-DD`; the mail server's
    /// received day, not the message's date).
    #[serde(default)]
    pub since: Option<String>,
    /// Received before this day (`YYYY-MM-DD`).
    #[serde(default)]
    pub before: Option<String>,
    /// Only unread messages.
    #[serde(default)]
    pub unread: Option<bool>,
    /// Only flagged messages.
    #[serde(default)]
    pub flagged: Option<bool>,
    /// Hits wanted, 1–100. Default 50.
    #[serde(default)]
    pub limit: Option<u32>,
}

/// One message the mail server found.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // one per marker the list shows
pub struct ServerSearchHitView {
    /// Account id.
    pub account_id: String,
    /// Folder id.
    pub folder_id: String,
    /// The folder's `UIDVALIDITY` on the mail server when it was searched.
    pub uidvalidity: u32,
    /// The message's UID in the folder (with `uidvalidity`, what
    /// `POST /mail/search/server/open` opens).
    pub uid: u32,
    /// The stored message, when it is downloaded already (it then opens as
    /// usual); `null` for a message not downloaded yet (open it with
    /// `POST /mail/search/server/open`, or the folder's next sync stores it).
    pub message_id: Option<String>,
    /// Its stored conversation, when downloaded.
    pub conversation_id: Option<String>,
    /// When the mail server received it (Unix seconds).
    pub received: Option<i64>,
    /// The message's own date (Unix seconds).
    pub date: Option<i64>,
    /// Subject.
    pub subject: Option<String>,
    /// Sender.
    pub from: Vec<MailAddressView>,
    /// Recipients (`To`).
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

/// How one folder's search went.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServerSearchFolderView {
    /// Folder id.
    pub folder_id: String,
    /// `searched`, `timed_out`, `refused` (the server refused, or cannot
    /// search this text), `not_supported`, `failed` or `not_searched` (the
    /// time or the folder limit ran out first).
    pub outcome: String,
    /// For `searched`: how many messages matched there.
    pub matched: Option<u64>,
}

/// What Search On The Mail Server found in one account.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServerSearchView {
    /// The hits, newest received first.
    pub hits: Vec<ServerSearchHitView>,
    /// Messages that matched in all searched folders.
    pub matched: u64,
    /// More matched than are listed.
    pub more: bool,
    /// Every folder was searched and the list is exactly the newest.
    pub complete: bool,
    /// Each folder's outcome.
    pub folders: Vec<ServerSearchFolderView>,
}

/// Whether `value` is blank (no day given).
fn blank(value: Option<&String>) -> bool {
    value.is_none_or(|v| v.trim().is_empty())
}

fn bad_day(field: &str) -> AppError {
    problem(field, "invalid", "Use a day as YYYY-MM-DD.")
}

/// Searches one of your accounts **on the mail server** (IMAP `UID
/// SEARCH`), for mail that is not downloaded too. Only when you press
/// Search On The Mail Server: never by itself. Read-only on the mail server;
/// nothing is stored (the folder's next sync stores new mail as usual).
/// Takes up to a minute. A tag or attachment filter cannot be asked of the
/// mail server.
#[utoipa::path(
    post,
    path = "/mail/search/server",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = ServerSearchRequest,
    responses(
        (status = 200, description = "What the mail server found", body = ServerSearchView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such account or folder of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `accountId` `required`; nothing to search for (`required` on `q`); `q`, `from`, `sentTo` or `subject` too long, with too many words or with characters the mail server cannot take (`too_long`, `invalid`); `since` or `before` not a day (`invalid`); a bad `limit`", body = ApiError),
        (status = 429, description = "`rate_limited`, or `mail_busy` while another search on the mail server of yours runs", body = ApiError),
        (status = 502, description = "The mail server could not be reached, refused the sign-in or refused the search (as for a sync)", body = ApiError),
        (status = 504, description = "`timeout`: no folder could be searched in time", body = ApiError),
    )
)]
// The checks in the order the route documents them, then the answer's mapping.
#[allow(clippy::too_many_lines)]
pub async fn search_server(
    mail: MailAccess,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<ServerSearchView>> {
    mail.count_server_search()?;
    super::extract::require_json(&headers)?;
    let body: ServerSearchRequest = super::extract::parse_json(&body)?;
    let Some(account) = body.account_id.as_deref() else {
        return Err(problem("accountId", "required", "Choose an account."));
    };
    let mut query = ServerSearch::new(AccountId(parse_id(account)?), body.q.unwrap_or_default());
    if let Some(folder) = &body.folder_id {
        query.folder = Some(FolderId(parse_id(folder)?));
    }
    query.include_trash_and_junk = body.include_junk_and_trash.unwrap_or(false);
    query.field = ServerSearchField::All;
    query.from = body.from;
    query.sent_to = body.sent_to;
    query.subject = body.subject;
    if !blank(body.since.as_ref()) {
        let text = body.since.as_deref().unwrap_or_default();
        query.since = Some(wemailit_core::parse_search_day(text).ok_or_else(|| bad_day("since"))?);
    }
    if !blank(body.before.as_ref()) {
        let text = body.before.as_deref().unwrap_or_default();
        query.before =
            Some(wemailit_core::parse_search_day(text).ok_or_else(|| bad_day("before"))?);
    }
    query.unread = body.unread.unwrap_or(false);
    query.flagged = body.flagged.unwrap_or(false);
    match body.limit {
        None => {}
        Some(n) if (1..=wemailit_core::SERVER_SEARCH_MAX_RESULTS).contains(&n) => query.limit = n,
        Some(_) => {
            return Err(problem(
                "limit",
                "invalid",
                &format!(
                    "Use a whole number (limit: 1 to {}).",
                    wemailit_core::SERVER_SEARCH_MAX_RESULTS
                ),
            ))
        }
    }
    let limits = mail.limits();
    let found = match mail.mail().search_server(query).await {
        Ok(found) => found,
        Err(e) if e.code == MailCode::InvalidInput => {
            let (field, code, message) = match e.field {
                Some("search.since") => ("since", "invalid", "Use a day as YYYY-MM-DD.".to_owned()),
                Some("search.before") => {
                    ("before", "invalid", "Use a day as YYYY-MM-DD.".to_owned())
                }
                Some("search.from") => ("from", "too_long", too_long(&limits)),
                Some("search.sent_to") => ("sentTo", "too_long", too_long(&limits)),
                Some("search.subject") => ("subject", "too_long", too_long(&limits)),
                Some("folder") => return Err(not_found()),
                // `must not be empty without another condition`.
                _ if e.message.contains("empty") => {
                    ("q", "required", "Enter something to search for.".to_owned())
                }
                _ => ("q", "too_long", too_long(&limits)),
            };
            return Err(problem(field, code, &message));
        }
        Err(e) => return Err(mail_error(&e)),
    };
    Ok(Json(ServerSearchView {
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
                from: addresses(&h.from),
                to: addresses(&h.to),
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
    }))
}

/// The body of `POST /mail/search/server/open`: a hit of Search On The Mail
/// Server that is not downloaded yet.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenServerHitRequest {
    /// The hit's folder (one of yours).
    pub folder_id: String,
    /// The hit's `uidvalidity`.
    pub uidvalidity: u32,
    /// The hit's `uid`.
    pub uid: u32,
}

/// A hit, stored so it opens like any other message.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenedServerHitView {
    /// The stored message.
    pub message_id: String,
    /// Its conversation.
    pub conversation_id: String,
}

/// Opens a hit of Search On The Mail Server that is not downloaded yet
/// (design/mockups/search.html D22, "opens after a short fetch"): the one
/// message is read from the mail server as a sync reads a new one
/// (read-only: `EXAMINE`, `BODY.PEEK`) and stored, so it opens as usual. One
/// already stored is only looked up. Only your own folder; within the
/// account's message limit; counts against your mail action limit.
#[utoipa::path(
    post,
    path = "/mail/search/server/open",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = OpenServerHitRequest,
    responses(
        (status = 200, description = "The stored message", body = OpenedServerHitView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such folder of yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`mail_action_refused`: the folder changed or is not synced yet, the message is gone, or the account holds as many messages as WeMailIt keeps", body = ApiError),
        (status = 429, description = "`rate_limited`, or `mail_busy` at the connection limits", body = ApiError),
        (status = 502, description = "The mail server could not be reached or refused the sign-in (as for a sync)", body = ApiError),
        (status = 504, description = "`timeout`", body = ApiError),
    )
)]
pub async fn open_server_hit(
    mail: MailAccess,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<OpenedServerHitView>> {
    mail.count_action()?;
    super::extract::require_json(&headers)?;
    let body: OpenServerHitRequest = super::extract::parse_json(&body)?;
    let folder = FolderId(parse_id(&body.folder_id)?);
    let opened = mail
        .mail()
        .open_server_hit(folder, body.uidvalidity, body.uid)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(OpenedServerHitView {
        message_id: opened.message.0.to_string(),
        conversation_id: opened.conversation.0.to_string(),
    }))
}

fn too_long(limits: &wemailit_core::EngineLimits) -> String {
    format!(
        "Use at most {} characters and {} words.",
        limits.max_search_chars, limits.max_search_words
    )
}

// ---------------------------------------------------------------------------
// Saved searches
// ---------------------------------------------------------------------------

/// Where a saved search looks.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum SavedSearchScopeView {
    /// Every account.
    #[default]
    AllAccounts,
    /// One account (`accountId`).
    Account,
    /// One folder (`folderId`).
    Folder,
}

/// A saved search's words, filters and scope (no results, no counts).
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
#[allow(clippy::struct_excessive_bools)] // one per filter of the screen
pub struct SavedSearchQueryView {
    /// The words (at most 200 characters and 10 words).
    pub text: String,
    /// Where it looks.
    pub scope: SavedSearchScopeView,
    /// The account of an `account` or `folder` scope.
    pub account_id: Option<String>,
    /// The folder of a `folder` scope.
    pub folder_id: Option<String>,
    /// Junk and Trash too.
    pub include_junk_and_trash: bool,
    /// From holds this text.
    pub from: Option<String>,
    /// To or Cc holds this text.
    pub sent_to: Option<String>,
    /// The subject holds these words.
    pub subject: Option<String>,
    /// `last7Days`, `last30Days` or `last12Months` (relative to when it
    /// runs).
    pub date_preset: Option<String>,
    /// Between: the first day (`YYYY-MM-DD`).
    pub after: Option<String>,
    /// Between: the last day (`YYYY-MM-DD`).
    pub before: Option<String>,
    /// Has an attachment.
    pub has_attachment: bool,
    /// Unread.
    pub unread: bool,
    /// Flagged.
    pub flagged: bool,
    /// Tag keywords (any of them; at most 100).
    pub tags: Vec<String>,
    /// Folder ids (any of them; at most 50).
    pub folders: Vec<String>,
}

/// One saved search.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SavedSearchView {
    /// Its id.
    pub id: String,
    /// The name it is listed by.
    pub name: String,
    /// What it searches for.
    pub query: SavedSearchQueryView,
    /// When it was saved (Unix seconds).
    pub created_at: i64,
    /// When it was last changed.
    pub updated_at: i64,
    /// When it was removed (kept for Undo); `null` while listed.
    pub removed_at: Option<i64>,
}

/// The person's saved searches.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SavedSearchListView {
    /// Listed, by name.
    pub items: Vec<SavedSearchView>,
    /// Removed ones (each can be put back), the latest removal first.
    pub removed: Vec<SavedSearchView>,
    /// The most that can be listed (20).
    pub max: u32,
}

/// The body of `POST /mail/saved-searches`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewSavedSearchRequest {
    /// Its name: 1 to 60 characters.
    pub name: String,
    /// What it searches for.
    pub query: SavedSearchQueryView,
}

/// The body of `PUT /mail/saved-searches/{savedSearchId}`: what changes.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeSavedSearchRequest {
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// What it searches for now.
    #[serde(default)]
    pub query: Option<SavedSearchQueryView>,
}

fn id_text(id: i64) -> String {
    id.to_string()
}

fn view_of(s: SavedSearch) -> SavedSearchView {
    let q = s.query;
    SavedSearchView {
        id: id_text(s.id),
        name: s.name,
        query: SavedSearchQueryView {
            text: q.text,
            scope: match q.scope {
                SavedSearchScope::AllAccounts => SavedSearchScopeView::AllAccounts,
                SavedSearchScope::Account => SavedSearchScopeView::Account,
                SavedSearchScope::Folder => SavedSearchScopeView::Folder,
            },
            account_id: q.account_id.map(id_text),
            folder_id: q.folder_id.map(id_text),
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
            folders: q.folders.into_iter().map(id_text).collect(),
        },
        created_at: s.created_at,
        updated_at: s.updated_at,
        removed_at: s.removed_at,
    }
}

/// The request's query in the engine's form; a malformed id is "not found".
fn query_of(q: SavedSearchQueryView) -> ApiResult<SavedSearchQuery> {
    if q.folders.len() > wemailit_core::SEARCH_MAX_FILTER_FOLDERS {
        return Err(problem(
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
        account_id: q.account_id.as_deref().map(parse_id).transpose()?,
        folder_id: q.folder_id.as_deref().map(parse_id).transpose()?,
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
            .map(|f| parse_id(f))
            .collect::<ApiResult<_>>()?,
    })
}

/// An engine error of a saved-search change as an answer.
fn saved_error(e: &wemailit_core::MailError) -> AppError {
    match (e.code, e.field) {
        (MailCode::InvalidInput, Some("name")) => problem(
            "name",
            "invalid",
            &format!("Give the search a name of 1 to {MAX_SAVED_SEARCH_NAME_CHARS} characters."),
        ),
        (MailCode::InvalidInput, _) => problem(
            "query",
            "invalid",
            "This search cannot be saved: a word, filter or day is not valid.",
        ),
        _ => mail_error(e),
    }
}

fn refusal(r: SavedSearchRefusal) -> AppError {
    match r {
        SavedSearchRefusal::NotFound => not_found(),
        SavedSearchRefusal::Full => problem(
            "name",
            "too_many",
            &format!(
                "You have {MAX_SAVED_SEARCHES} saved searches, the most there can be. Remove one first."
            ),
        ),
        SavedSearchRefusal::TooManyRows => problem(
            "name",
            "too_many_kept",
            "You have saved 100 searches, counting the ones you removed (they are kept so you can put them back). Put a removed one back and change it instead.",
        ),
    }
}

/// A saved search id of the request; malformed is "not found".
fn saved_id(raw: &str) -> ApiResult<i64> {
    parse_id(raw)
}

async fn list(mail: &MailAccess) -> ApiResult<SavedSearchListView> {
    let all = mail
        .mail()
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

/// Your saved searches (listed by name) and those removed in the last 30
/// days.
#[utoipa::path(
    get,
    path = "/mail/saved-searches",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "Your saved searches", body = SavedSearchListView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin", body = ApiError),
    )
)]
pub async fn list_saved_searches(mail: MailAccess) -> ApiResult<Json<SavedSearchListView>> {
    Ok(Json(list(&mail).await?))
}

/// Saves a search: a name, the words, filters and scope. At most 20.
#[utoipa::path(
    post,
    path = "/mail/saved-searches",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = NewSavedSearchRequest,
    responses(
        (status = 200, description = "Saved", body = SavedSearchView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: the account or a folder it names is not yours", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` `invalid` (1 to 60 characters), `too_many` (20 saved already) or `too_many_kept`; `query` `invalid` or `too_many`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn create_saved_search(
    mail: MailAccess,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<SavedSearchView>> {
    mail.count_action()?;
    super::extract::require_json(&headers)?;
    let body: NewSavedSearchRequest = super::extract::parse_json(&body)?;
    let query = query_of(body.query)?;
    let saved = mail
        .mail()
        .create_saved_search(body.name, query)
        .await
        .map_err(|e| saved_error(&e))?
        .map_err(refusal)?;
    Ok(Json(view_of(saved)))
}

/// Renames a saved search, or changes what it searches for.
#[utoipa::path(
    put,
    path = "/mail/saved-searches/{savedSearchId}",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("savedSearchId" = String, Path, description = "Saved search id")),
    request_body = ChangeSavedSearchRequest,
    responses(
        (status = 200, description = "Changed", body = SavedSearchView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such listed saved search of yours (or the account or a folder it names is not yours)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` or `query` `invalid`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn change_saved_search(
    mail: MailAccess,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<SavedSearchView>> {
    mail.count_action()?;
    let id = saved_id(&id)?;
    super::extract::require_json(&headers)?;
    let body: ChangeSavedSearchRequest = super::extract::parse_json(&body)?;
    let query = body.query.map(query_of).transpose()?;
    let saved = mail
        .mail()
        .change_saved_search(id, body.name, query)
        .await
        .map_err(|e| saved_error(&e))?
        .map_err(refusal)?;
    Ok(Json(view_of(saved)))
}

/// Removes a saved search from the list. It is kept for Undo
/// (`.../restore`) and never deleted. No mail is touched.
#[utoipa::path(
    post,
    path = "/mail/saved-searches/{savedSearchId}/remove",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("savedSearchId" = String, Path, description = "Saved search id")),
    responses(
        (status = 200, description = "Removed (kept for Undo)", body = SavedSearchView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such listed saved search of yours", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn remove_saved_search(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<SavedSearchView>> {
    mail.count_action()?;
    let id = saved_id(&id)?;
    let saved = mail
        .mail()
        .remove_saved_search(id)
        .await
        .map_err(|e| saved_error(&e))?
        .map_err(refusal)?;
    Ok(Json(view_of(saved)))
}

/// Puts a removed saved search back on the list (Undo).
#[utoipa::path(
    post,
    path = "/mail/saved-searches/{savedSearchId}/restore",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("savedSearchId" = String, Path, description = "Saved search id")),
    responses(
        (status = 200, description = "Back on the list", body = SavedSearchView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such saved search of yours", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` `too_many` (20 saved already)", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn restore_saved_search(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<SavedSearchView>> {
    mail.count_action()?;
    let id = saved_id(&id)?;
    let saved = mail
        .mail()
        .restore_saved_search(id)
        .await
        .map_err(|e| saved_error(&e))?
        .map_err(refusal)?;
    Ok(Json(view_of(saved)))
}
