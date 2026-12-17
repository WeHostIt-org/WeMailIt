//! Tags on mail in the desktop app (design/mockups/tags.html, decision D5):
//! the desktop's counterparts of the server's tag routes
//! (`crates/wemailit-server/src/api/mail_tags.rs`), with the same wire
//! shapes, limits and texts, so Settings → Tags, the tag list in the mail
//! window, the folder pane's Tags and a tag's own list work the same:
//!
//! - `mail_tags` `{}`: the list (`TagListView`), with counts, Recently
//!   Removed and Found In Your Mail;
//! - `mail_tag_create` `{ request: { name, color? } }`, `mail_tag_change`
//!   `{ tagId, request: { name?, color? } }`, `mail_tag_remove` `{ tagId }`,
//!   `mail_tag_restore` `{ tagId }`, `mail_tag_adopt` `{ request: { keyword,
//!   color? } }`, `mail_tags_common` `{}`: changes of the list
//!   (`TagListChangeView`);
//! - `mail_tag_mail` `{ folderId, request: { messageIds, conversationIds,
//!   tagId, add } }`: one tag on or off messages of one folder
//!   (`ActionReportView`, with `wasTagged` for Undo);
//! - `mail_folder_tag_rules` `{ folderId }`, `mail_tag_conversations`
//!   `{ tagId, offset?, limit? }`, `mail_tag_places` `{ tagId }`.
//!
//! **Where the list lives (D5).** In this computer's mail store (SQLite,
//! table `tag_list`), for the local owner; not synced with a WeMailIt
//! server, also when the app is linked to one: these commands never call the
//! server. Both read the keywords on the mail, so a tag made on one side
//! shows under Found In Your Mail on the other.
//!
//! **Security (D22).** The window always names a tag by its id; the keyword
//! comes from the local owner's own list only and is checked again as an
//! IMAP atom ([`Keyword::new`], and once more by the engine), so no text from
//! the window reaches a `STORE`. Adopt takes only a keyword on the owner's
//! own stored mail. An id that is not one of the owner's tags is `404`.
//!
//! **Nothing is deleted.** Removing a tag only marks it (Recently Removed,
//! 30 days); 30 days later its list entry (name, colour, keyword) is deleted
//! (the owner's one exception). Mail is never touched by a change to the
//! list and keeps its keyword; taking a tag off mail only clears the keyword.
//!
//! Every change counts towards the mail action window (the server's
//! `mail_action`); tagging mail also takes an action slot, as flags do.
//!
//! **Read-Only Folder.** As on the server: `mail_folder_tag_rules` says
//! `readOnly` for a folder the mail server opens read-only (known after a
//! sync or a refused change), and `mail_tag_mail` there is refused with
//! `422 folder_read_only` and the approved wording.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wemailit_core::tags::{
    check_tag_name, name_for_keyword, Keyword, KeywordChange, KeywordCount, TagChange, TagColor,
    TagEntry, TagNameProblem, TagRefusal, MAX_TAGS, MAX_TAG_NAME_CHARS, MAX_TAG_ROWS,
    READ_ONLY_FOLDER, RECENTLY_REMOVED_SECONDS,
};
use wemailit_core::{FolderId, Paging};

use super::error::{mail_error, CommandError, ErrorCode};
use super::mail::{
    bounded, id, own_folder, parse, run_keyword_action, selection, to_json, MailHost,
};
use super::wire::{ActionReportView, NoArgs, SearchPageView, DEFAULT_PAGE, MAX_PAGE};

/// The tag commands, each one server operation (mail commands, see
/// [`super::mail::MAIL_COMMANDS`]).
pub const TAG_COMMANDS: &[&str] = &[
    "mail_tags",
    "mail_tag_create",
    "mail_tag_change",
    "mail_tag_remove",
    "mail_tag_restore",
    "mail_tag_adopt",
    "mail_tags_common",
    "mail_tag_mail",
    "mail_folder_tag_rules",
    "mail_tag_conversations",
    "mail_tag_places",
];

/// Most keywords listed under Found In Your Mail (the server's `MAX_FOUND`).
pub const MAX_FOUND: usize = 50;

/// One of the six tag colours (D6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

/// The server's `TagView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagView {
    /// The tag's id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its colour.
    pub color: TagColorView,
    /// Its fixed IMAP keyword.
    pub keyword: String,
    /// Conversations with a message that has it, outside Junk and Trash.
    pub conversation_count: u32,
    /// Messages that have it, counted the same way.
    pub message_count: u32,
}

/// The server's `RemovedTagView`.
#[derive(Debug, Clone, Serialize)]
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

/// The server's `FoundKeywordView`.
#[derive(Debug, Clone, Serialize)]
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

/// The server's `TagListView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagListView {
    /// The tags on the list, by name.
    pub tags: Vec<TagView>,
    /// Removed in the last 30 days, the latest first.
    pub recently_removed: Vec<RemovedTagView>,
    /// Keywords found in the mail that are no tags yet, the most used first.
    pub found: Vec<FoundKeywordView>,
    /// The most tags the list can hold (20).
    pub max_tags: usize,
    /// The longest name, in characters (40).
    pub max_name_length: usize,
}

/// The server's `TagListChangeView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagListChangeView {
    /// The tag created, changed, removed or restored (absent for
    /// `mail_tags_common`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag_id: Option<String>,
    /// For `mail_tags_common`: how many tags were added.
    pub added: u32,
    /// The list after the change.
    pub list: TagListView,
}

/// The server's `FolderTagRulesView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderTagRulesView {
    /// Whether WeMailIt knows what the folder allows (a tag change there, a
    /// change refused because it is read-only, or a sync that found it
    /// limiting tags, since the app started); until then the rest says
    /// nothing.
    pub known: bool,
    /// The mail server opens the folder read-only (the tag menu's Read-Only
    /// Folder state); `not_accepted_tag_ids` is empty then.
    pub read_only: bool,
    /// The folder keeps new keywords.
    pub any_new: bool,
    /// Listed tags this folder does not keep ("Not Accepted Here").
    pub not_accepted_tag_ids: Vec<String>,
}

/// The server's `TagFolderView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagFolderView {
    /// The folder.
    pub folder_id: String,
    /// Its account.
    pub account_id: String,
    /// The messages.
    pub message_ids: Vec<String>,
}

/// The server's `TagPlacesView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagPlacesView {
    /// Folder by folder.
    pub folders: Vec<TagFolderView>,
    /// Conversations in all.
    pub conversation_count: u32,
    /// Messages in all.
    pub message_count: u32,
    /// More messages carry it than are listed.
    pub more: bool,
}

/// The server's `NewTagRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewTagRequest {
    /// The name (trimmed).
    pub name: String,
    /// The colour; absent gives the colour fewest tags use.
    #[serde(default)]
    #[cfg_attr(test, serde(skip_serializing_if = "Option::is_none"))]
    pub color: Option<TagColorView>,
}

/// `{ request }`: `mail_tag_create`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TagCreateArgs {
    /// The server's `NewTagRequest`.
    pub request: NewTagRequest,
}

/// The server's `ChangeTagRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeTagRequest {
    /// A new name (the keyword stays).
    #[serde(default)]
    #[cfg_attr(test, serde(skip_serializing_if = "Option::is_none"))]
    pub name: Option<String>,
    /// A new colour.
    #[serde(default)]
    #[cfg_attr(test, serde(skip_serializing_if = "Option::is_none"))]
    pub color: Option<TagColorView>,
}

/// `{ tagId, request }`: `mail_tag_change`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TagChangeArgs {
    /// The tag.
    pub tag_id: i64,
    /// The server's `ChangeTagRequest`.
    pub request: ChangeTagRequest,
}

/// `{ tagId }`: `mail_tag_remove`, `mail_tag_restore`, `mail_tag_places`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TagArgs {
    /// The tag.
    pub tag_id: i64,
}

/// The server's `AdoptTagRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdoptTagRequest {
    /// A keyword listed under `found`.
    pub keyword: String,
    /// The colour; absent gives the colour fewest tags use.
    #[serde(default)]
    #[cfg_attr(test, serde(skip_serializing_if = "Option::is_none"))]
    pub color: Option<TagColorView>,
}

/// `{ request }`: `mail_tag_adopt`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TagAdoptArgs {
    /// The server's `AdoptTagRequest`.
    pub request: AdoptTagRequest,
}

/// The server's `TagMailRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TagMailRequest {
    /// Messages in the folder.
    #[serde(default)]
    pub message_ids: Vec<i64>,
    /// Conversations with messages in the folder: their messages in this
    /// folder change (D9).
    #[serde(default)]
    pub conversation_ids: Vec<i64>,
    /// The tag. Putting it on needs one on the list; taking it off also
    /// works for a removed one.
    pub tag_id: i64,
    /// `true` puts the tag on, `false` takes it off.
    pub add: bool,
}

/// `{ folderId, request }`: `mail_tag_mail`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TagMailArgs {
    /// The folder the messages are in.
    pub folder_id: i64,
    /// The server's `TagMailRequest`.
    pub request: TagMailRequest,
}

/// `{ folderId }`: `mail_folder_tag_rules`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderRulesArgs {
    /// The folder.
    pub folder_id: i64,
}

/// `{ tagId, offset?, limit? }`: `mail_tag_conversations`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TagConversationsArgs {
    /// The tag.
    pub tag_id: i64,
    /// Conversations to skip (default 0).
    #[serde(default)]
    pub offset: Option<i64>,
    /// Page size, 1 to 500 (default 50).
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Runs tag command `name` (one of [`TAG_COMMANDS`]).
///
/// # Errors
///
/// The command's error; `not_found` for a name that is not a tag command.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_tags" => to_json(list_tags(host, parse(args)?).await),
        "mail_tag_create" => to_json(create_tag(host, parse(args)?).await),
        "mail_tag_change" => to_json(change_tag(host, parse(args)?).await),
        "mail_tag_remove" => to_json(remove_tag(host, parse(args)?).await),
        "mail_tag_restore" => to_json(restore_tag(host, parse(args)?).await),
        "mail_tag_adopt" => to_json(adopt_tag(host, parse(args)?).await),
        "mail_tags_common" => to_json(add_common_tags(host, parse(args)?).await),
        "mail_tag_mail" => to_json(tag_mail(host, parse(args)?).await),
        "mail_folder_tag_rules" => to_json(folder_tag_rules(host, parse(args)?).await),
        "mail_tag_conversations" => to_json(tag_conversations(host, parse(args)?).await),
        "mail_tag_places" => to_json(tag_places(host, parse(args)?).await),
        _ => Err(CommandError::not_found()),
    }
}

/// The name checked (D7), with the server's texts.
///
/// # Errors
///
/// `422` on `name`: empty, too long, or with control characters.
pub fn checked_name(name: &str) -> Result<String, CommandError> {
    check_tag_name(name).map_err(|p| match p {
        TagNameProblem::Empty => {
            CommandError::problem("name", "required", "Type a name for the tag.")
        }
        TagNameProblem::TooLong(n) => CommandError::problem(
            "name",
            "too_long",
            &format!("Use at most {MAX_TAG_NAME_CHARS} characters. This name has {n}."),
        ),
        TagNameProblem::Control => CommandError::problem(
            "name",
            "invalid",
            "A tag name cannot have line breaks or control characters.",
        ),
    })
}

/// A refusal of the list, with the server's texts.
pub fn refusal(r: TagRefusal) -> CommandError {
    match r {
        TagRefusal::Full => CommandError::problem(
            "name",
            "too_many",
            &format!(
                "You have {MAX_TAGS} tags, the most there can be. Remove one in Settings → Tags first."
            ),
        ),
        TagRefusal::NameTaken(existing) => CommandError::problem(
            "name",
            "taken",
            &format!(
                "You already have a tag called {existing} (upper and lower case do not count)."
            ),
        ),
        TagRefusal::AlreadyListed => CommandError::problem(
            "keyword",
            "already_listed",
            "This is one of your tags already.",
        ),
        TagRefusal::TooManyRows => CommandError::problem(
            "name",
            "too_many_kept",
            &format!(
                "You have made {MAX_TAG_ROWS} tags in the last 30 days, counting the ones you removed. Restore one under Recently Removed, or give the new tag the name of a removed one. Removed tags leave your list 30 days after you removed them."
            ),
        ),
        TagRefusal::NotOnMail => not_on_mail(),
        TagRefusal::NotFound => CommandError::not_found(),
    }
}

fn not_on_mail() -> CommandError {
    CommandError::problem(
        "keyword",
        "not_found",
        "This keyword is not on your mail, or it cannot be a tag.",
    )
}

fn tag_view(t: &TagEntry, counts: &[KeywordCount]) -> TagView {
    let count = counts
        .iter()
        .find(|c| c.keyword.eq_ignore_ascii_case(&t.keyword));
    TagView {
        id: t.id.to_string(),
        name: t.name.clone(),
        color: t.color.into(),
        keyword: t.keyword.clone(),
        conversation_count: count.map_or(0, |c| c.conversations),
        message_count: count.map_or(0, |c| c.messages),
    }
}

/// The list as the window shows it (the server's `list_view`): the listed
/// tags counted by name, Recently Removed, and Found In Your Mail (keywords
/// on the mail that are neither listed nor removed and could be tags).
pub fn list_view(
    tags: &[TagEntry],
    listed_counts: &[KeywordCount],
    counts: &[KeywordCount],
) -> TagListView {
    let mut listed = Vec::new();
    let mut removed = Vec::new();
    for t in tags {
        match t.removed_at {
            None => listed.push(tag_view(t, listed_counts)),
            Some(at) => removed.push(RemovedTagView {
                id: t.id.to_string(),
                name: t.name.clone(),
                color: t.color.into(),
                keyword: t.keyword.clone(),
                removed_at: at,
                restore_until: at + RECENTLY_REMOVED_SECONDS,
            }),
        }
    }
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
    TagListView {
        tags: listed,
        recently_removed: removed,
        found,
        max_tags: MAX_TAGS,
        max_name_length: MAX_TAG_NAME_CHARS,
    }
}

async fn current_list(host: &MailHost) -> Result<TagListView, CommandError> {
    let mail = host.mail()?;
    let tags = mail.tag_list().await.map_err(|e| mail_error(&e))?;
    let listed: Vec<Keyword> = tags
        .iter()
        .filter(|t| t.removed_at.is_none())
        .filter_map(|t| Keyword::new(&t.keyword).ok())
        .collect();
    let listed_counts = if listed.is_empty() {
        Vec::new()
    } else {
        mail.keyword_counts_of(listed)
            .await
            .map_err(|e| mail_error(&e))?
    };
    let counts = mail.keyword_counts().await.map_err(|e| mail_error(&e))?;
    Ok(list_view(&tags, &listed_counts, &counts))
}

async fn change_view(
    host: &MailHost,
    change: TagChange,
    added: u32,
) -> Result<TagListChangeView, CommandError> {
    let tag = change.map_err(refusal)?;
    Ok(TagListChangeView {
        tag_id: Some(tag.id.to_string()),
        added,
        list: current_list(host).await?,
    })
}

/// One of the owner's tags (listed or removed); any other id is `404`.
async fn own_tag(host: &MailHost, tag: i64) -> Result<TagEntry, CommandError> {
    let tag = id(tag)?;
    host.mail()?
        .tag(tag)
        .await
        .map_err(|e| mail_error(&e))?
        .ok_or_else(CommandError::not_found)
}

async fn list_tags(host: &MailHost, _: NoArgs) -> Result<TagListView, CommandError> {
    current_list(host).await
}

async fn create_tag(
    host: &MailHost,
    args: TagCreateArgs,
) -> Result<TagListChangeView, CommandError> {
    host.hit_action()?;
    let name = checked_name(&args.request.name)?;
    let color = args.request.color.map(TagColor::from);
    let change = host
        .mail()?
        .create_tag(name, color)
        .await
        .map_err(|e| mail_error(&e))?;
    change_view(host, change, 1).await
}

async fn change_tag(
    host: &MailHost,
    args: TagChangeArgs,
) -> Result<TagListChangeView, CommandError> {
    host.hit_action()?;
    // The tag first, so every caller without it gets the same answer.
    let tag = own_tag(host, args.tag_id).await?;
    if tag.removed_at.is_some() {
        return Err(CommandError::not_found());
    }
    let name = args.request.name.as_deref().map(checked_name).transpose()?;
    let color = args.request.color.map(TagColor::from);
    if name.is_none() && color.is_none() {
        return Err(CommandError::problem(
            "name",
            "required",
            "Give a new name or colour.",
        ));
    }
    let change = host
        .mail()?
        .change_tag(tag.id, name, color)
        .await
        .map_err(|e| mail_error(&e))?;
    change_view(host, change, 0).await
}

async fn remove_tag(host: &MailHost, args: TagArgs) -> Result<TagListChangeView, CommandError> {
    host.hit_action()?;
    let tag = own_tag(host, args.tag_id).await?;
    let change = host
        .mail()?
        .remove_tag(tag.id)
        .await
        .map_err(|e| mail_error(&e))?;
    change_view(host, change, 0).await
}

async fn restore_tag(host: &MailHost, args: TagArgs) -> Result<TagListChangeView, CommandError> {
    host.hit_action()?;
    let tag = own_tag(host, args.tag_id).await?;
    let change = host
        .mail()?
        .restore_tag(tag.id)
        .await
        .map_err(|e| mail_error(&e))?;
    change_view(host, change, 0).await
}

async fn adopt_tag(host: &MailHost, args: TagAdoptArgs) -> Result<TagListChangeView, CommandError> {
    host.hit_action()?;
    let keyword = Keyword::new(&args.request.keyword).map_err(|_| not_on_mail())?;
    let color = args.request.color.map(TagColor::from);
    let change = host
        .mail()?
        .adopt_tag(keyword, color)
        .await
        .map_err(|e| mail_error(&e))?;
    change_view(host, change, 1).await
}

async fn add_common_tags(host: &MailHost, _: NoArgs) -> Result<TagListChangeView, CommandError> {
    host.hit_action()?;
    let added = host
        .mail()?
        .add_common_tags()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(TagListChangeView {
        tag_id: None,
        added: u32::try_from(added).unwrap_or(u32::MAX),
        list: current_list(host).await?,
    })
}

async fn tag_mail(host: &MailHost, args: TagMailArgs) -> Result<ActionReportView, CommandError> {
    // Counted first, so probing ids costs from the same budget.
    host.hit_action()?;
    let mail = host.mail()?;
    let folder = own_folder(&mail, args.folder_id).await?;
    let request = args.request;
    let tag = own_tag(host, request.tag_id).await?;
    if request.add && tag.removed_at.is_some() {
        return Err(CommandError::not_found());
    }
    // The keyword comes from the owner's list only, checked again as an IMAP
    // atom (the engine checks it once more before sending).
    let keyword = Keyword::new(&tag.keyword).map_err(|_| CommandError::not_found())?;
    let max = host.engine()?.limits().max_action_messages;
    let selection = selection(folder, &request.message_ids, &request.conversation_ids, max)?;
    let change = KeywordChange {
        keyword,
        add: request.add,
    };
    match run_keyword_action(host, selection, change).await {
        // The engine refused because the server opened the folder read-only
        // (it remembered that before refusing): the server's
        // `folder_read_only` answer, with the approved wording.
        Err(e) if e.code == ErrorCode::MailActionRefused && read_only(&mail, folder).await => {
            Err(folder_read_only())
        }
        other => other,
    }
}

/// `422 folder_read_only`, with the approved wording (the server's).
pub(super) fn folder_read_only() -> CommandError {
    CommandError::new(422, ErrorCode::FolderReadOnly, READ_ONLY_FOLDER)
}

/// Whether the engine knows `folder` as read-only on the mail server.
async fn read_only(mail: &wemailit_core::OwnerHandle, folder: FolderId) -> bool {
    matches!(
        mail.keyword_rules(folder).await,
        Ok(Some(rules)) if rules.read_only
    )
}

async fn folder_tag_rules(
    host: &MailHost,
    args: FolderRulesArgs,
) -> Result<FolderTagRulesView, CommandError> {
    let mail = host.mail()?;
    let folder: FolderId = own_folder(&mail, args.folder_id).await?;
    let Some(rules) = mail
        .keyword_rules(folder)
        .await
        .map_err(|e| mail_error(&e))?
    else {
        return Ok(FolderTagRulesView {
            known: false,
            read_only: false,
            any_new: true,
            not_accepted_tag_ids: Vec::new(),
        });
    };
    if rules.read_only {
        return Ok(FolderTagRulesView {
            known: true,
            read_only: true,
            any_new: rules.any_new,
            not_accepted_tag_ids: Vec::new(),
        });
    }
    let tags = mail.tag_list().await.map_err(|e| mail_error(&e))?;
    Ok(FolderTagRulesView {
        known: true,
        read_only: false,
        any_new: rules.any_new,
        not_accepted_tag_ids: tags
            .iter()
            .filter(|t| t.removed_at.is_none() && !rules.accepts(&t.keyword))
            .map(|t| t.id.to_string())
            .collect(),
    })
}

async fn tag_conversations(
    host: &MailHost,
    args: TagConversationsArgs,
) -> Result<SearchPageView, CommandError> {
    let tag = own_tag(host, args.tag_id).await?;
    let message = "Use a whole number (limit: 1 to 500).";
    let paging = Paging {
        offset: bounded(args.offset, 0, 0..=u32::MAX, "offset", message)?,
        limit: bounded(args.limit, DEFAULT_PAGE, 1..=MAX_PAGE, "limit", message)?,
    };
    let keyword = Keyword::new(&tag.keyword).map_err(|_| CommandError::not_found())?;
    let page = host
        .mail()?
        .keyword_conversations(keyword, paging)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(page.into())
}

async fn tag_places(host: &MailHost, args: TagArgs) -> Result<TagPlacesView, CommandError> {
    let tag = own_tag(host, args.tag_id).await?;
    let keyword = Keyword::new(&tag.keyword).map_err(|_| CommandError::not_found())?;
    let places = host
        .mail()?
        .keyword_places(keyword)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(TagPlacesView {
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
    })
}

#[cfg(test)]
#[path = "tags_tests.rs"]
mod tests;
