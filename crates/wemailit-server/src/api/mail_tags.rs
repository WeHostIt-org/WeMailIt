//! Tags on mail (design/mockups/tags.html, decisions D1 to D22).
//!
//! A tag lives on the mail as an IMAP keyword (D1). The server keeps each
//! person's list: name, colour and the keyword, made once from the name when
//! the tag is created and never changed (D2). The web app always names a tag
//! by its id; the keyword is looked up in the signed-in person's own list and
//! checked again by the engine before it reaches an IMAP command (D22), so
//! no request can put arbitrary text into a `STORE`.
//!
//! Same access class and guard as the other mail routes
//! ([`Access::Mail`](super::Access::Mail)): the signed-in person's own mail and
//! list only, CSRF on every change. A tag id that is not the person's, unknown
//! or malformed gives the same `404 not_found`; so does a folder, message or
//! conversation that is not theirs.
//!
//! Limits (D7): at most [`MAX_TAGS`] tags on the list and [`MAX_TAG_ROWS`]
//! rows kept with the removed ones (security review M1), names of 1 to
//! [`MAX_TAG_NAME_CHARS`] characters in any language, without line breaks or
//! control characters or direction marks, unique ignoring case. Changes count against the mail
//! action rate limit (`mail_action`). Tagging messages has the limits of
//! every mail action (`maxActionMessages`, the action slots).
//!
//! Removing a tag from the list keeps it under Recently Removed for 30 days
//! (D16); after that only its list entry is deleted
//! ([`crate::store::tags::delete_old_removed`], the owner's decision). Mail
//! is never deleted: taking a tag off mail only removes the keyword.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::http::StatusCode;
use axum::{
    extract::{Path, RawQuery},
    Json,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use wemailit_core::tags::{
    check_tag_name, name_for_keyword, Keyword, KeywordChange, KeywordCount, TagColor,
    TagNameProblem, MAX_TAGS, MAX_TAG_NAME_CHARS, MAX_TAG_ROWS, READ_ONLY_FOLDER,
    RECENTLY_REMOVED_SECONDS,
};
use wemailit_core::ErrorCode as MailCode;

use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::mail::{mail_error, not_found, MailAccess, SearchPageView};
use super::mail_actions::{action_error, own_folder, selection, ActionReportView};
use crate::store::tags::{OwnTags, Tag, TagRefusal};

/// Most keywords listed under Found In Your Mail.
pub const MAX_FOUND: usize = 50;

/// One of the six tag colours (D6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TagColorView {
    /// Cyan.
    Cyan,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Amber.
    Amber,
    /// Pink.
    Pink,
    /// Grey.
    Grey,
}

impl From<TagColor> for TagColorView {
    fn from(c: TagColor) -> Self {
        match c {
            TagColor::Cyan => Self::Cyan,
            TagColor::Green => Self::Green,
            TagColor::Blue => Self::Blue,
            TagColor::Amber => Self::Amber,
            TagColor::Pink => Self::Pink,
            TagColor::Grey => Self::Grey,
        }
    }
}

impl From<TagColorView> for TagColor {
    fn from(c: TagColorView) -> Self {
        match c {
            TagColorView::Cyan => Self::Cyan,
            TagColorView::Green => Self::Green,
            TagColorView::Blue => Self::Blue,
            TagColorView::Amber => Self::Amber,
            TagColorView::Pink => Self::Pink,
            TagColorView::Grey => Self::Grey,
        }
    }
}

/// One tag on the person's list.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TagView {
    /// The tag's id (what the app sends).
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its colour.
    pub color: TagColorView,
    /// Its IMAP keyword: messages whose `keywords` hold it (compare without
    /// case) carry this tag. Fixed when the tag was made.
    pub keyword: String,
    /// Conversations with a message that has it, in the mail this session
    /// opens, outside Junk and Trash.
    pub conversation_count: u32,
    /// Messages that have it, counted the same way.
    pub message_count: u32,
}

/// A tag removed from the list less than 30 days ago (D16).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemovedTagView {
    /// The tag's id (for Restore).
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its colour.
    pub color: TagColorView,
    /// Its IMAP keyword.
    pub keyword: String,
    /// When it was removed (Unix seconds).
    pub removed_at: i64,
    /// Until when it can be restored (Unix seconds).
    pub restore_until: i64,
}

/// A keyword another mail program put on the person's mail that is not on
/// the list (D4): it can be added with `POST /mail/tags/adopt`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FoundKeywordView {
    /// The keyword as one of the messages has it.
    pub keyword: String,
    /// The name it would get.
    pub name: String,
    /// Conversations with a message that has it (outside Junk and Trash).
    pub conversation_count: u32,
    /// Messages that have it.
    pub message_count: u32,
}

/// The person's tags.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TagListView {
    /// The tags on the list, by name (D21).
    pub tags: Vec<TagView>,
    /// Removed in the last 30 days, the latest first.
    pub recently_removed: Vec<RemovedTagView>,
    /// Keywords found in the mail that are not tags yet, the most used first
    /// (at most 50; marks such as `$Junk` or `$Forwarded` are never listed).
    pub found: Vec<FoundKeywordView>,
    /// The most tags the list can hold (20).
    pub max_tags: usize,
    /// The longest name, in characters (40).
    pub max_name_length: usize,
}

/// The answer to a change of the list: the tag it was about and the list now.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TagListChangeView {
    /// The tag created, changed, removed or restored (absent for
    /// `POST /mail/tags/common`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag_id: Option<String>,
    /// For `POST /mail/tags/common`: how many tags were added.
    pub added: u32,
    /// The list after the change.
    pub list: TagListView,
}

/// The body of `POST /mail/tags`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewTagRequest {
    /// The name (trimmed).
    pub name: String,
    /// The colour; absent gives the colour fewest tags use.
    #[serde(default)]
    pub color: Option<TagColorView>,
}

/// The body of `PUT /mail/tags/{tagId}`: give a name, a colour or both
/// (what is left out stays).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeTagRequest {
    /// A new name (the keyword stays, D17).
    #[serde(default)]
    pub name: Option<String>,
    /// A new colour.
    #[serde(default)]
    pub color: Option<TagColorView>,
}

/// The body of `POST /mail/tags/adopt`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdoptTagRequest {
    /// A keyword listed under `found` (it must be on the person's own mail).
    pub keyword: String,
    /// The colour; absent gives the colour fewest tags use.
    #[serde(default)]
    pub color: Option<TagColorView>,
}

/// The body of `POST /mail/folders/{folderId}/tags`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TagMailRequest {
    /// Messages in the folder.
    #[serde(default)]
    pub message_ids: Vec<String>,
    /// Conversations with messages in the folder: their messages **in this
    /// folder** change (D9).
    #[serde(default)]
    pub conversation_ids: Vec<String>,
    /// The tag, by id. Putting a tag on needs one on the list; taking one off
    /// also works for a removed one.
    pub tag_id: String,
    /// `true` puts the tag on, `false` takes it off.
    pub add: bool,
}

/// What WeMailIt knows of a folder's tags (D8, Read-Only Folder).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FolderTagRulesView {
    /// Whether WeMailIt knows what the folder allows: it opened the folder to
    /// change tags since it started, or found it read-only or keeping no new
    /// keywords (on a change or a sync); until then the rest says nothing.
    pub known: bool,
    /// The mail server opens the folder read-only: no tag can be put on or
    /// taken off there (the tag menu's Read-Only Folder state; changing tags
    /// is refused with `folder_read_only`). Then `notAcceptedTagIds` is empty.
    pub read_only: bool,
    /// The folder keeps new keywords.
    pub any_new: bool,
    /// Tags on the list that this folder does not keep (shown greyed, "Not
    /// Accepted Here").
    pub not_accepted_tag_ids: Vec<String>,
}

/// The messages of one folder that carry a tag.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TagFolderView {
    /// The folder.
    pub folder_id: String,
    /// Its account.
    pub account_id: String,
    /// The messages (send them in batches of at most `maxActionMessages` to
    /// `POST /mail/folders/{folderId}/tags`).
    pub message_ids: Vec<String>,
}

/// Where a tag is on the person's mail, in every folder except Trash (for
/// "Also Take It Off", D16).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TagPlacesView {
    /// Folder by folder.
    pub folders: Vec<TagFolderView>,
    /// Conversations in all.
    pub conversation_count: u32,
    /// Messages in all.
    pub message_count: u32,
    /// More messages carry it than are listed (at most 10,000 are).
    pub more: bool,
}

/// The whole list (a function, not a method path: the store call must work
/// for any lifetime of the list).
fn listed(t: &OwnTags<'_>) -> anyhow::Result<Vec<Tag>> {
    t.list()
}

/// The five common tags added.
fn common(t: &OwnTags<'_>) -> anyhow::Result<usize> {
    t.add_common()
}

fn problem(field: &str, code: &str, message: &str) -> AppError {
    let mut e = crate::settings::Errors::default();
    e.add(field, code, message);
    AppError::validation(e.into_vec())
}

/// The name checked (D7), as an answer.
fn checked_name(name: &str) -> ApiResult<String> {
    check_tag_name(name).map_err(|p| match p {
        TagNameProblem::Empty => problem("name", "required", "Type a name for the tag."),
        TagNameProblem::TooLong(n) => problem(
            "name",
            "too_long",
            &format!("Use at most {MAX_TAG_NAME_CHARS} characters. This name has {n}."),
        ),
        TagNameProblem::Control => problem(
            "name",
            "invalid",
            "A tag name cannot have line breaks or control characters.",
        ),
    })
}

fn refusal(r: TagRefusal) -> AppError {
    match r {
        TagRefusal::Full => problem(
            "name",
            "too_many",
            &format!(
                "You have {MAX_TAGS} tags, the most there can be. Remove one in Settings → Tags first."
            ),
        ),
        // The approved wording (design/mockups/tags.html, Name Problems).
        TagRefusal::NameTaken(existing) => problem(
            "name",
            "taken",
            &format!(
                "You already have a tag called {existing} (upper and lower case do not count)."
            ),
        ),
        TagRefusal::AlreadyListed => {
            problem("keyword", "already_listed", "This is one of your tags already.")
        }
        TagRefusal::TooManyRows => problem(
            "name",
            "too_many_kept",
            &format!(
                "You have made {MAX_TAG_ROWS} tags in the last 30 days, counting the ones you removed. Restore one under Recently Removed, or give the new tag the name of a removed one. Removed tags leave your list 30 days after you removed them."
            ),
        ),
        TagRefusal::NotFound => not_found(),
    }
}

fn tag_view(t: &Tag, counts: &[KeywordCount]) -> TagView {
    let count = counts
        .iter()
        .find(|c| c.keyword.eq_ignore_ascii_case(&t.keyword));
    TagView {
        id: t.public_id.clone(),
        name: t.name.clone(),
        color: t.color.into(),
        keyword: t.keyword.clone(),
        conversation_count: count.map_or(0, |c| c.conversations),
        message_count: count.map_or(0, |c| c.messages),
    }
}

/// The list as the app shows it, with counts over the mail this session opens.
async fn list_view(mail: &MailAccess, tags: Vec<Tag>) -> ApiResult<TagListView> {
    // The listed tags are counted by name in their own query (L5); the most
    // used keywords are read only for Found.
    let listed_keywords: Vec<Keyword> = tags
        .iter()
        .filter(|t| t.removed_at.is_none())
        .filter_map(|t| Keyword::new(&t.keyword).ok())
        .collect();
    let listed_counts = if listed_keywords.is_empty() {
        Vec::new()
    } else {
        mail.mail()
            .keyword_counts_of(listed_keywords)
            .await
            .map_err(|e| mail_error(&e))?
    };
    let counts = mail
        .mail()
        .keyword_counts()
        .await
        .map_err(|e| mail_error(&e))?;
    let mut listed = Vec::new();
    let mut removed = Vec::new();
    for t in &tags {
        match t.removed_at {
            None => listed.push(tag_view(t, &listed_counts)),
            Some(at) => removed.push(RemovedTagView {
                id: t.public_id.clone(),
                name: t.name.clone(),
                color: t.color.into(),
                keyword: t.keyword.clone(),
                removed_at: at,
                restore_until: at + RECENTLY_REMOVED_SECONDS,
            }),
        }
    }
    // Found: keywords on the mail that are no tag on the list or under
    // Recently Removed, and that could be a tag at all.
    let found = counts
        .iter()
        .filter(|c| {
            !tags
                .iter()
                .any(|t| t.keyword.eq_ignore_ascii_case(&c.keyword))
        })
        .filter_map(|c| {
            let keyword = Keyword::new(&c.keyword).ok()?;
            Some(FoundKeywordView {
                keyword: c.keyword.clone(),
                name: name_for_keyword(&keyword),
                conversation_count: c.conversations,
                message_count: c.messages,
            })
        })
        .take(MAX_FOUND)
        .collect();
    Ok(TagListView {
        tags: listed,
        recently_removed: removed,
        found,
        max_tags: MAX_TAGS,
        max_name_length: MAX_TAG_NAME_CHARS,
    })
}

async fn change_view(
    mail: &MailAccess,
    tag_id: Option<String>,
    added: u32,
) -> ApiResult<Json<TagListChangeView>> {
    let tags = mail.read_own_tags(listed).await?;
    Ok(Json(TagListChangeView {
        tag_id,
        added,
        list: list_view(mail, tags).await?,
    }))
}

/// One of the person's tags (listed or removed); any other id is "not found".
async fn own_tag(mail: &MailAccess, id: &str) -> ApiResult<Tag> {
    if id.is_empty() || id.len() > 64 {
        return Err(not_found());
    }
    let id = id.to_owned();
    mail.read_own_tags(move |t| t.get(&id))
        .await?
        .ok_or_else(not_found)
}

/// The person's tags with counts, Recently Removed and the keywords found in
/// their mail.
#[utoipa::path(
    get,
    path = "/mail/tags",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The tag list", body = TagListView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery session, or a browser request that is not from the app's own origin", body = ApiError),
    )
)]
pub async fn list_tags(mail: MailAccess) -> ApiResult<Json<TagListView>> {
    let tags = mail.read_own_tags(listed).await?;
    Ok(Json(list_view(&mail, tags).await?))
}

/// Creates a tag. Its keyword is made from the name and never changes (D2).
/// A removed tag of the same name comes back instead, with its old keyword.
#[utoipa::path(
    post,
    path = "/mail/tags",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = NewTagRequest,
    responses(
        (status = 200, description = "Created", body = TagListChangeView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` `required`, `too_long`, `invalid`, `taken`, `too_many` (20 tags already) or `too_many_kept` (200 tags made, removed ones included)", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn create_tag(
    mail: MailAccess,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<TagListChangeView>> {
    mail.count_action()?;
    super::extract::require_json(&headers)?;
    let body: NewTagRequest = super::extract::parse_json(&body)?;
    let name = checked_name(&body.name)?;
    let color = body.color.map(TagColor::from);
    let tag = mail
        .own_tags(move |t| t.create(&name, color))
        .await?
        .map_err(refusal)?;
    change_view(&mail, Some(tag.public_id), 1).await
}

/// Renames a tag or changes its colour (D17): only the list changes, at once;
/// the mail keeps the same keyword.
#[utoipa::path(
    put,
    path = "/mail/tags/{tagId}",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("tagId" = String, Path, description = "Tag id")),
    request_body = ChangeTagRequest,
    responses(
        (status = 200, description = "Changed", body = TagListChangeView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such tag on your list", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: nothing to change, or a name problem (`required`, `too_long`, `invalid`, `taken`)", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn change_tag(
    mail: MailAccess,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<TagListChangeView>> {
    mail.count_action()?;
    // The tag first, so every caller without it gets the same answer.
    let tag = own_tag(&mail, &id).await?;
    if tag.removed_at.is_some() {
        return Err(not_found());
    }
    super::extract::require_json(&headers)?;
    let body: ChangeTagRequest = super::extract::parse_json(&body)?;
    let name = body.name.as_deref().map(checked_name).transpose()?;
    let color = body.color.map(TagColor::from);
    if name.is_none() && color.is_none() {
        return Err(problem("name", "required", "Give a new name or colour."));
    }
    let public_id = tag.public_id.clone();
    // One statement for both: never a rename without the colour (N2).
    mail.own_tags(move |t| t.change(&public_id, name.as_deref(), color))
        .await?
        .map_err(refusal)?;
    change_view(&mail, Some(tag.public_id), 0).await
}

/// Removes a tag from the list (D16). The mail keeps the keyword unless the
/// app also takes it off (`GET /mail/tags/{tagId}/places`, then
/// `POST /mail/folders/{folderId}/tags` with `add: false`). It stays under
/// Recently Removed for 30 days, then its list entry is deleted; the mail is
/// never touched.
#[utoipa::path(
    post,
    path = "/mail/tags/{tagId}/remove",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("tagId" = String, Path, description = "Tag id")),
    responses(
        (status = 200, description = "Removed from the list", body = TagListChangeView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such tag on your list", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn remove_tag(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<TagListChangeView>> {
    mail.count_action()?;
    let tag = own_tag(&mail, &id).await?;
    let public_id = tag.public_id.clone();
    mail.own_tags(move |t| t.remove(&public_id))
        .await?
        .map_err(refusal)?;
    change_view(&mail, Some(tag.public_id), 0).await
}

/// Puts a tag removed in the last 30 days back on the list (D16).
#[utoipa::path(
    post,
    path = "/mail/tags/{tagId}/restore",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("tagId" = String, Path, description = "Tag id")),
    responses(
        (status = 200, description = "On the list again (also when it was on it)", body = TagListChangeView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such tag of yours, or removed more than 30 days ago", body = ApiError),
        (status = 422, description = "`validation_failed`: `name` `taken` (another tag has its name now) or `too_many`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn restore_tag(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<TagListChangeView>> {
    mail.count_action()?;
    let tag = own_tag(&mail, &id).await?;
    let public_id = tag.public_id.clone();
    mail.own_tags(move |t| t.restore(&public_id))
        .await?
        .map_err(refusal)?;
    change_view(&mail, Some(tag.public_id), 0).await
}

/// Adds a keyword found in the person's mail to the list (D4), with the
/// name `found` showed for it.
#[utoipa::path(
    post,
    path = "/mail/tags/adopt",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    request_body = AdoptTagRequest,
    responses(
        (status = 200, description = "Added", body = TagListChangeView),
        (status = 400, description = "`invalid_body`", body = ApiError),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed`: `keyword` `not_found` (not on your mail, or a mark that cannot be a tag) or `already_listed`; `name` `taken`, `too_many` or `too_many_kept`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn adopt_tag(
    mail: MailAccess,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<TagListChangeView>> {
    mail.count_action()?;
    super::extract::require_json(&headers)?;
    let body: AdoptTagRequest = super::extract::parse_json(&body)?;
    let not_on_mail = || {
        problem(
            "keyword",
            "not_found",
            "This keyword is not on your mail, or it cannot be a tag.",
        )
    };
    let keyword = Keyword::new(&body.keyword).map_err(|_| not_on_mail())?;
    // Only a keyword on the person's own mail (that this session opens),
    // counted by name (L5: not only among the most used keywords).
    let counts = mail
        .mail()
        .keyword_counts_of(vec![keyword.clone()])
        .await
        .map_err(|e| mail_error(&e))?;
    let Some(found) = counts
        .iter()
        .find(|c| c.keyword.eq_ignore_ascii_case(keyword.as_str()))
    else {
        return Err(not_on_mail());
    };
    // As the mail has it (the first spelling found).
    let keyword = Keyword::new(&found.keyword).map_err(|_| not_on_mail())?;
    let name = name_for_keyword(&keyword);
    let color = body.color.map(TagColor::from);
    let tag = mail
        .own_tags(move |t| t.adopt(&keyword, &name, color))
        .await?
        .map_err(refusal)?;
    change_view(&mail, Some(tag.public_id), 1).await
}

/// Adds the five common tags (D3): Important, Work, Personal, To Do and
/// Later, the `$label1` to `$label5` keywords Thunderbird and SOGo know.
/// Ones already listed (by keyword or name) are skipped.
#[utoipa::path(
    post,
    path = "/mail/tags/common",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    responses(
        (status = 200, description = "Added (`added` says how many)", body = TagListChangeView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn add_common_tags(mail: MailAccess) -> ApiResult<Json<TagListChangeView>> {
    mail.count_action()?;
    let added = mail.own_tags(common).await?;
    change_view(&mail, None, u32::try_from(added).unwrap_or(u32::MAX)).await
}

/// Puts a tag on messages or takes it off, on the mail server first and in
/// the stored copy after the server confirmed it. The answer gives each
/// message's earlier state (`wasTagged`) for Undo (D15). A folder that keeps
/// no new keywords is refused before anything changes (D8,
/// `mail_action_refused`); so is a folder the mail server opens read-only
/// (`folder_read_only`, the tag menu's Read-Only Folder state).
#[utoipa::path(
    post,
    path = "/mail/folders/{folderId}/tags",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("folderId" = String, Path, description = "The folder the messages are in")),
    request_body = TagMailRequest,
    responses(
        (status = 200, description = "Outcome per message", body = ActionReportView),
        (status = 400, description = "`invalid_body` (also for unknown fields)", body = ApiError),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such folder of yours, a message or conversation not in it, or no such tag of yours (to put on: on your list)", body = ApiError),
        (status = 415, description = "`unsupported_media_type`", body = ApiError),
        (status = 422, description = "`validation_failed` (no messages, too many), `folder_read_only` (the mail server opens the folder read-only), `mail_action_refused` (the folder takes no new tags, no permission) or `mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` or `mail_busy`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn tag_mail(
    mail: MailAccess,
    Path(folder): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult<Json<ActionReportView>> {
    mail.count_action()?;
    let (folder_id, account) = own_folder(&mail, &folder).await?;
    super::extract::require_json(&headers)?;
    let body: TagMailRequest = super::extract::parse_json(&body)?;
    let tag = own_tag(&mail, &body.tag_id).await?;
    if body.add && tag.removed_at.is_some() {
        return Err(not_found());
    }
    // The keyword comes from the person's list only, and is checked again
    // as an IMAP atom (the engine checks it once more before sending).
    let keyword = Keyword::new(&tag.keyword).map_err(|_| not_found())?;
    let limits = mail.limits();
    let selection = selection(
        folder_id,
        &body.message_ids,
        &body.conversation_ids,
        limits.max_action_messages,
    )?;
    let _slot = mail.begin_action()?;
    let change = KeywordChange {
        keyword,
        add: body.add,
    };
    match mail.mail().set_keyword(selection, change).await {
        Ok(report) => Ok(Json(ActionReportView::of(report))),
        // The engine refused because the server opened the folder read-only
        // (it remembered that before refusing): the Read-Only Folder answer.
        Err(e) if e.code == MailCode::Refused && read_only(&mail, folder_id).await => {
            Err(folder_read_only())
        }
        Err(e) => Err(action_error(&mail, account, &e).await),
    }
}

/// Whether the engine knows `folder` as read-only on the mail server.
async fn read_only(mail: &MailAccess, folder: wemailit_core::FolderId) -> bool {
    matches!(
        mail.mail().keyword_rules(folder).await,
        Ok(Some(rules)) if rules.read_only
    )
}

/// `422 folder_read_only`, with the approved wording.
fn folder_read_only() -> AppError {
    AppError::Api {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        body: ApiError {
            code: ErrorCode::FolderReadOnly,
            message: READ_ONLY_FOLDER.to_owned(),
            fields: None,
            retry_after_seconds: None,
        },
    }
}

/// What WeMailIt knows of whether a folder keeps new tags (D8), for greying
/// tags "Not Accepted Here" in the tag list, and whether it is read-only (the
/// Read-Only Folder state: Tag greyed with the reason). Known after a tag
/// change in the folder, after any change refused because it is read-only,
/// or after a sync that found it read-only or keeping no new keywords, since
/// the server started.
#[utoipa::path(
    get,
    path = "/mail/folders/{folderId}/tag-rules",
    tag = "mail",
    security(("session" = [])),
    params(("folderId" = String, Path, description = "Folder id")),
    responses(
        (status = 200, description = "What is known", body = FolderTagRulesView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 404, description = "`not_found`: no such folder of yours", body = ApiError),
    )
)]
pub async fn folder_tag_rules(
    mail: MailAccess,
    Path(folder): Path<String>,
) -> ApiResult<Json<FolderTagRulesView>> {
    let (folder_id, _) = own_folder(&mail, &folder).await?;
    let rules = mail
        .mail()
        .keyword_rules(folder_id)
        .await
        .map_err(|e| mail_error(&e))?;
    let Some(rules) = rules else {
        return Ok(Json(FolderTagRulesView {
            known: false,
            read_only: false,
            any_new: true,
            not_accepted_tag_ids: Vec::new(),
        }));
    };
    if rules.read_only {
        return Ok(Json(FolderTagRulesView {
            known: true,
            read_only: true,
            any_new: rules.any_new,
            not_accepted_tag_ids: Vec::new(),
        }));
    }
    let tags = mail.read_own_tags(listed).await?;
    Ok(Json(FolderTagRulesView {
        known: true,
        read_only: false,
        any_new: rules.any_new,
        not_accepted_tag_ids: tags
            .iter()
            .filter(|t| t.removed_at.is_none() && !rules.accepts(&t.keyword))
            .map(|t| t.public_id.clone())
            .collect(),
    }))
}

/// A tag's own list (D9): conversations with a message that has the tag, in
/// every folder of the mail this session opens except Junk and Trash, newest
/// first. Each result's `keywords` are those of its messages in its folder.
#[utoipa::path(
    get,
    path = "/mail/tags/{tagId}/conversations",
    tag = "mail",
    security(("session" = [])),
    params(("tagId" = String, Path, description = "Tag id"), super::mail::PageParams),
    responses(
        (status = 200, description = "Conversations", body = SearchPageView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 404, description = "`not_found`: no such tag of yours", body = ApiError),
        (status = 422, description = "`validation_failed`: bad `offset` or `limit`", body = ApiError),
    )
)]
pub async fn tag_conversations(
    mail: MailAccess,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<SearchPageView>> {
    let tag = own_tag(&mail, &id).await?;
    let paging = super::mail::paging(query.as_deref())?;
    let keyword = Keyword::new(&tag.keyword).map_err(|_| not_found())?;
    let page = mail
        .mail()
        .keyword_conversations(keyword, paging)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(super::mail::search_page_view(page)))
}

/// Where a tag is on the person's mail (every folder except Trash), for
/// "Also Take It Off N Conversations (M Messages)" when it is removed from
/// the list (D16).
#[utoipa::path(
    get,
    path = "/mail/tags/{tagId}/places",
    tag = "mail",
    security(("session" = [])),
    params(("tagId" = String, Path, description = "Tag id")),
    responses(
        (status = 200, description = "Where it is", body = TagPlacesView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 404, description = "`not_found`: no such tag of yours", body = ApiError),
    )
)]
pub async fn tag_places(
    mail: MailAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<TagPlacesView>> {
    let tag = own_tag(&mail, &id).await?;
    let keyword = Keyword::new(&tag.keyword).map_err(|_| not_found())?;
    let places = mail
        .mail()
        .keyword_places(keyword)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(TagPlacesView {
        folders: places
            .folders
            .into_iter()
            .map(|f| TagFolderView {
                folder_id: f.folder.0.to_string(),
                account_id: f.account.0.to_string(),
                message_ids: f.messages.iter().map(|m| m.0.to_string()).collect(),
            })
            .collect(),
        conversation_count: places.conversations,
        message_count: places.messages,
        more: places.more,
    }))
}
