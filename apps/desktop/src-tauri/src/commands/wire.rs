//! What the mail commands take and return.
//!
//! The desktop cannot depend on the server crate, so the server's wire types are
//! defined again here, field for field: the same names (camelCase), the same
//! enums (`snake_case`) and the same `null` / absent rules as `api/openapi.json`.
//! The contract test (`contract_tests.rs`) checks serialised examples of every
//! result and every argument against that file, so the two cannot drift apart.
//!
//! **One deliberate difference:** ids in *arguments* are JSON integers (typed
//! ids, as the desktop's security rules ask), where the server takes them as
//! strings in paths and bodies. Ids in *results* are strings, exactly as the
//! server sends them, so the web client reads both the same way. The contract
//! test compares arguments with the server's request schemas after turning their
//! ids into strings, and checks that both have the same fields.
//!
//! Every argument struct refuses unknown fields. Nothing here takes a path, URL,
//! host name or SQL fragment.

use serde::{Deserialize, Serialize};
use wemailit_core::{EngineLimits, Paging};

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

/// `MailAccountView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailAccountView {
    /// Account id.
    pub id: String,
    /// Email address.
    pub email: String,
    /// Display name.
    pub display_name: String,
}

impl From<wemailit_core::Account> for MailAccountView {
    fn from(a: wemailit_core::Account) -> Self {
        Self {
            id: a.id.0.to_string(),
            email: a.config.email,
            display_name: a.config.display_name,
        }
    }
}

/// `MailFolderRole`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MailFolderRole {
    /// Inbox.
    Inbox,
    /// Sent.
    Sent,
    /// Drafts.
    Drafts,
    /// Trash.
    Trash,
    /// Junk.
    Junk,
    /// Archive.
    Archive,
    /// All messages (virtual).
    All,
    /// Flagged (virtual).
    Flagged,
}

impl From<wemailit_core::FolderRole> for MailFolderRole {
    fn from(r: wemailit_core::FolderRole) -> Self {
        use wemailit_core::FolderRole as F;
        match r {
            F::Inbox => Self::Inbox,
            F::Sent => Self::Sent,
            F::Drafts => Self::Drafts,
            F::Trash => Self::Trash,
            F::Junk => Self::Junk,
            F::Archive => Self::Archive,
            F::All => Self::All,
            F::Flagged => Self::Flagged,
        }
    }
}

/// `MailFolderView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailFolderView {
    /// Folder id.
    pub id: String,
    /// Account id.
    pub account_id: String,
    /// Full path for display.
    pub name: String,
    /// Hierarchy delimiter.
    pub delimiter: Option<String>,
    /// Special purpose.
    pub role: Option<MailFolderRole>,
    /// Can hold messages.
    pub selectable: bool,
    /// Messages stored.
    pub total_count: u32,
    /// Unread messages stored.
    pub unread_count: u32,
    /// Last successful sync (Unix seconds).
    pub last_synced_at: Option<i64>,
}

impl From<wemailit_core::Folder> for MailFolderView {
    fn from(f: wemailit_core::Folder) -> Self {
        Self {
            id: f.id.0.to_string(),
            account_id: f.account_id.0.to_string(),
            name: f.name,
            delimiter: f.delimiter,
            role: f.role.map(Into::into),
            selectable: f.selectable,
            total_count: f.total_count,
            unread_count: f.unread_count,
            last_synced_at: f.last_synced_at,
        }
    }
}

/// `MailAddressView`.
#[derive(Debug, Clone, Serialize)]
pub struct MailAddressView {
    /// Display name.
    pub name: Option<String>,
    /// Address.
    pub address: String,
}

pub(super) fn addresses(list: &[wemailit_core::EmailAddress]) -> Vec<MailAddressView> {
    list.iter()
        .map(|a| MailAddressView {
            name: a.name.clone(),
            address: a.address.clone(),
        })
        .collect()
}

/// `ConversationSummaryView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // one per marker the list shows
pub struct ConversationSummaryView {
    /// Conversation id.
    pub id: String,
    /// Subject.
    pub subject: Option<String>,
    /// People in it.
    pub participants: Vec<MailAddressView>,
    /// Messages.
    pub message_count: u32,
    /// Unread messages.
    pub unread_count: u32,
    /// Any message flagged.
    pub flagged: bool,
    /// Any message replied to (`\Answered`).
    pub answered: bool,
    /// Any message forwarded (`$Forwarded`).
    pub forwarded: bool,
    /// Any message with attachments.
    pub has_attachments: bool,
    /// Newest message's date (Unix seconds).
    pub latest_date: Option<i64>,
    /// Start of the newest message's text.
    pub snippet: Option<String>,
    /// The IMAP keywords of its messages in this folder (tags, and other mail
    /// programs' marks), as the engine stores them. The desktop app has no
    /// tag list yet; these are sent so the view matches the contract.
    pub keywords: Vec<String>,
    /// In the Drafts folder only, one row per draft message: the draft.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<DraftEntryView>,
}

/// `DraftEntryView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftEntryView {
    /// The draft message.
    pub message_id: String,
    /// Its subject.
    pub subject: Option<String>,
    /// Its first recipients (at most 5).
    pub to: Vec<MailAddressView>,
    /// Sent, yet still here: `kept_here`, `removing` or `in_sent`.
    pub sent: Option<DraftSentView>,
    /// With `kept_here`: the sent message is kept here for Save To Sent.
    pub sent_copy_missing: bool,
}

/// `DraftSentView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftSentView {
    /// The copy in Sent was not saved; the draft stays.
    KeptHere,
    /// Being removed; tried again at the next sync.
    Removing,
    /// In Sent now (Save To Sent); the draft stays as it changed elsewhere.
    InSent,
}

impl From<wemailit_core::ConversationSummary> for ConversationSummaryView {
    fn from(c: wemailit_core::ConversationSummary) -> Self {
        Self {
            id: c.id.0.to_string(),
            subject: c.subject,
            participants: addresses(&c.participants),
            message_count: c.message_count,
            unread_count: c.unread_count,
            flagged: c.flagged,
            answered: c.answered,
            forwarded: c.forwarded,
            has_attachments: c.has_attachments,
            latest_date: c.latest_date,
            snippet: c.snippet,
            keywords: c.keywords,
            draft: c.draft.map(|d| DraftEntryView {
                message_id: d.message.0.to_string(),
                subject: d.subject,
                to: addresses(&d.to),
                sent: d.sent.map(|s| match s {
                    wemailit_core::DraftSentState::KeptHere => DraftSentView::KeptHere,
                    wemailit_core::DraftSentState::InSent => DraftSentView::InSent,
                    _ => DraftSentView::Removing,
                }),
                sent_copy_missing: d.sent_copy_missing,
            }),
        }
    }
}

/// `ConversationPageView`.
#[derive(Debug, Clone, Serialize)]
pub struct ConversationPageView {
    /// The conversations.
    pub items: Vec<ConversationSummaryView>,
    /// Conversations in the folder.
    pub total: u32,
    /// Skipped.
    pub offset: u32,
    /// Page size.
    pub limit: u32,
}

impl From<wemailit_core::ConversationPage> for ConversationPageView {
    fn from(page: wemailit_core::ConversationPage) -> Self {
        Self {
            items: page.items.into_iter().map(Into::into).collect(),
            total: page.total,
            offset: page.paging.offset,
            limit: page.paging.limit,
        }
    }
}

/// `MailFlagsView`.
#[derive(Debug, Clone, Serialize)]
#[allow(clippy::struct_excessive_bools)] // mirrors the IMAP flags one to one
pub struct MailFlagsView {
    /// Read.
    pub seen: bool,
    /// Replied to.
    pub answered: bool,
    /// Flagged.
    pub flagged: bool,
    /// A draft.
    pub draft: bool,
    /// Forwarded (`$Forwarded`).
    pub forwarded: bool,
    /// Its IMAP keywords (tags, and other mail programs' marks), without
    /// system marks such as `$Forwarded` or `$Junk`. The desktop app has no
    /// tag list yet; these are sent so the view matches the contract.
    pub keywords: Vec<String>,
}

/// `MailMessageView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailMessageView {
    /// Message id.
    pub id: String,
    /// Folder id.
    pub folder_id: String,
    /// Date (Unix seconds).
    pub date: Option<i64>,
    /// Subject.
    pub subject: Option<String>,
    /// Sender(s).
    pub from: Vec<MailAddressView>,
    /// To.
    pub to: Vec<MailAddressView>,
    /// Cc.
    pub cc: Vec<MailAddressView>,
    /// Flags.
    pub flags: MailFlagsView,
    /// Has attachments.
    pub has_attachments: bool,
    /// Holds a calendar invitation (left out when not known yet).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_invitation: Option<bool>,
    /// Start of the text.
    pub snippet: Option<String>,
    /// Size in bytes.
    pub size: u32,
}

/// `ConversationView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationView {
    /// Conversation id.
    pub id: String,
    /// Account id.
    pub account_id: String,
    /// Messages, oldest first.
    pub messages: Vec<MailMessageView>,
}

impl From<wemailit_core::Conversation> for ConversationView {
    fn from(c: wemailit_core::Conversation) -> Self {
        Self {
            id: c.id.0.to_string(),
            account_id: c.account_id.0.to_string(),
            messages: c
                .messages
                .into_iter()
                .map(|m| MailMessageView {
                    id: m.id.0.to_string(),
                    folder_id: m.folder_id.0.to_string(),
                    date: m.date,
                    subject: m.subject,
                    from: addresses(&m.from),
                    to: addresses(&m.to),
                    cc: addresses(&m.cc),
                    flags: MailFlagsView {
                        seen: m.flags.seen,
                        answered: m.flags.answered,
                        flagged: m.flags.flagged,
                        draft: m.flags.draft,
                        forwarded: m.flags.forwarded(),
                        keywords: m
                            .flags
                            .keywords
                            .iter()
                            .filter(|k| !wemailit_core::tags::is_system_keyword(k))
                            .cloned()
                            .collect(),
                    },
                    has_attachments: m.has_attachments,
                    has_invitation: m.has_invitation,
                    snippet: m.snippet,
                    size: m.size,
                })
                .collect(),
        }
    }
}

/// `MailAttachmentView` (listed; not downloadable from the desktop yet).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailAttachmentView {
    /// Position among the message's attachments.
    pub index: u32,
    /// The sender's file name.
    pub filename: Option<String>,
    /// The sender's MIME type.
    pub content_type: String,
    /// Size in bytes.
    pub size: u64,
    /// Shown inline.
    pub inline: bool,
    /// Can be sent along with a forward (every part; a picture sent inside
    /// goes as an ordinary file).
    pub forwardable: bool,
    /// Its `Content-ID` when shown inline by `cid:`, else `null`.
    pub content_id: Option<String>,
}

impl From<wemailit_core::Attachment> for MailAttachmentView {
    fn from(a: wemailit_core::Attachment) -> Self {
        Self {
            forwardable: wemailit_core::forwardable(&a),
            index: a.index,
            filename: a.filename,
            content_type: a.content_type,
            size: a.size,
            inline: a.inline,
            content_id: a.content_id.filter(|_| a.inline),
        }
    }
}

/// `MessageHtmlStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageHtmlStatus {
    /// Can be shown sanitised.
    Ready,
    /// Over the size limit.
    TooLarge,
    /// Too many elements or too deep.
    TooComplex,
    /// Took too long to sanitise.
    TimedOut,
    /// Could not be made safe.
    Unsafe,
    /// The display slots were busy.
    Busy,
}

/// `MessageHtmlView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageHtmlView {
    /// Whether it can be shown.
    pub status: MessageHtmlStatus,
    /// Remote images not loaded.
    pub remote_images_blocked: u32,
    /// Other images left out.
    pub images_removed: u32,
}

impl MessageHtmlView {
    /// Not shown, for `status`.
    pub fn not_shown(status: MessageHtmlStatus) -> Self {
        Self {
            status,
            remote_images_blocked: 0,
            images_removed: 0,
        }
    }

    /// The view of an engine status; `None` without HTML.
    pub fn of(status: wemailit_core::HtmlStatus) -> Option<Self> {
        use wemailit_core::{HtmlProblem, HtmlStatus};
        Some(match status {
            HtmlStatus::NoHtml => return None,
            HtmlStatus::Shown {
                remote_images_blocked,
                images_removed,
            } => Self {
                status: MessageHtmlStatus::Ready,
                remote_images_blocked,
                images_removed,
            },
            HtmlStatus::NotShown(problem) => Self::not_shown(match problem {
                HtmlProblem::TooLarge => MessageHtmlStatus::TooLarge,
                HtmlProblem::TooComplex => MessageHtmlStatus::TooComplex,
                HtmlProblem::TimedOut => MessageHtmlStatus::TimedOut,
                HtmlProblem::Unsafe => MessageHtmlStatus::Unsafe,
            }),
        })
    }
}

/// `MessageBodyView`. Never carries HTML.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBodyView {
    /// Message id.
    pub message_id: String,
    /// The plain text.
    pub text: Option<String>,
    /// The message has an HTML part.
    pub has_html: bool,
    /// How the HTML part could be shown.
    pub html: Option<MessageHtmlView>,
    /// Attachments.
    pub attachments: Vec<MailAttachmentView>,
}

/// `SyncStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncStatus {
    /// Finished.
    Completed,
    /// Still running.
    Running,
}

/// `PictureFailureView`: why remote images could not be loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureFailureView {
    /// The site answered that there is no such picture.
    NotFound,
    /// Not a PNG, JPEG, GIF or WebP picture.
    NotPicture,
    /// Larger than the image limits.
    TooLarge,
    /// The site did not answer in time.
    TimedOut,
    /// The site could not be reached, or is not one WeMailIt fetches from.
    Unreachable,
    /// Held back by WeMailIt's own limits on fetching: nothing was asked of
    /// the site for it.
    Limited,
}

impl From<wemailit_core::PictureFailure> for PictureFailureView {
    fn from(f: wemailit_core::PictureFailure) -> Self {
        use wemailit_core::PictureFailure as F;
        match f {
            F::NotFound => Self::NotFound,
            F::NotPicture => Self::NotPicture,
            F::TooLarge => Self::TooLarge,
            F::TimedOut => Self::TimedOut,
            F::Unreachable => Self::Unreachable,
            F::Limited => Self::Limited,
        }
    }
}

/// `RemoteImagesView`: what Load Images did (`mail_load_images`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteImagesView {
    /// Remote images in the message.
    pub total: u32,
    /// Shown now (the frame's `-images` document).
    pub loaded: u32,
    /// Could not be loaded.
    pub failed: u32,
    /// Past the first 50 addresses: never fetched.
    pub left_out: u32,
    /// Why images failed, each reason once.
    pub reasons: Vec<PictureFailureView>,
    /// Whether any remote site was asked.
    pub asked: bool,
}

impl From<wemailit_core::RemoteImagesReport> for RemoteImagesView {
    fn from(r: wemailit_core::RemoteImagesReport) -> Self {
        Self {
            total: r.total,
            loaded: r.loaded,
            failed: r.failed,
            left_out: r.left_out,
            reasons: r.reasons.into_iter().map(Into::into).collect(),
            asked: r.asked,
        }
    }
}

/// `SyncResultView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResultView {
    /// Finished or still running.
    pub status: SyncStatus,
    /// New messages stored.
    pub new_messages: u32,
    /// Folders that failed.
    pub failed_folders: u32,
    /// Stopped early; the next sync continues.
    pub partial: bool,
}

impl SyncResultView {
    /// Still running.
    pub fn running() -> Self {
        Self {
            status: SyncStatus::Running,
            new_messages: 0,
            failed_folders: 0,
            partial: false,
        }
    }
}

impl From<wemailit_core::AccountSyncReport> for SyncResultView {
    fn from(r: wemailit_core::AccountSyncReport) -> Self {
        Self {
            status: SyncStatus::Completed,
            new_messages: r.folders.iter().map(|f| f.new_messages).sum(),
            failed_folders: u32::try_from(r.failed.len()).unwrap_or(u32::MAX),
            partial: !r.deferred.is_empty() || r.folders.iter().any(|f| f.partial),
        }
    }
}

/// `SyncChoiceName`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncChoiceName {
    /// Every 5 minutes (the default).
    Every5,
    /// Every 15 minutes.
    Every15,
    /// Every 30 minutes.
    Every30,
    /// Only when the person presses Sync.
    Manual,
}

impl From<wemailit_core::background::SyncChoice> for SyncChoiceName {
    fn from(c: wemailit_core::background::SyncChoice) -> Self {
        use wemailit_core::background::SyncChoice as C;
        match c {
            C::Every5 => Self::Every5,
            C::Every15 => Self::Every15,
            C::Every30 => Self::Every30,
            C::Manual => Self::Manual,
        }
    }
}

impl From<SyncChoiceName> for wemailit_core::background::SyncChoice {
    fn from(c: SyncChoiceName) -> Self {
        match c {
            SyncChoiceName::Every5 => Self::Every5,
            SyncChoiceName::Every15 => Self::Every15,
            SyncChoiceName::Every30 => Self::Every30,
            SyncChoiceName::Manual => Self::Manual,
        }
    }
}

/// `SyncChoiceView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncChoiceView {
    /// The choice.
    pub choice: SyncChoiceName,
    /// How often it syncs, in minutes; `null` for `manual`.
    pub minutes: Option<u32>,
}

/// `SyncSettingsView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSettingsView {
    /// The choice, as one of `choices`.
    pub choice: SyncChoiceName,
    /// What can be chosen.
    pub choices: Vec<SyncChoiceView>,
    /// The app's own interval in minutes (always set on the desktop).
    pub server_minutes: Option<u32>,
}

impl SyncSettingsView {
    /// The view of `choice` under the app's interval `floor`.
    pub fn of(choice: wemailit_core::background::SyncChoice, floor: std::time::Duration) -> Self {
        let minutes = |d: std::time::Duration| u32::try_from(d.as_secs().div_ceil(60)).ok();
        Self {
            choice: choice.shown(floor).into(),
            choices: wemailit_core::background::SyncChoice::offered(floor)
                .into_iter()
                .map(|(c, i)| SyncChoiceView {
                    choice: c.into(),
                    minutes: i.and_then(minutes),
                })
                .collect(),
            server_minutes: minutes(floor),
        }
    }
}

/// `SyncStatusView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusView {
    /// A background sync runs now.
    pub running: bool,
    /// When the next background sync is due (Unix seconds); only a time in
    /// the future, so `None` also while a due sync waits for another to end.
    pub next_sync_at: Option<i64>,
    /// When a folder last synced (Unix seconds).
    pub last_synced_at: Option<i64>,
    /// How often mail syncs by itself now, in minutes; `null` for only when
    /// Sync is pressed.
    pub interval_minutes: Option<u32>,
    /// Changes when a sync changed stored mail; compare for equality only.
    pub change_marker: String,
    /// Accounts background sync cannot sync now, with why.
    pub problems: Vec<SyncProblemView>,
}

/// `SyncProblemCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncProblemCode {
    /// The last background sync failed; tried again at `nextTryAt`.
    NotSynced,
    /// The mail server refused the password; not synced by itself until it
    /// changes.
    PasswordRefused,
}

/// `SyncProblemView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncProblemView {
    /// The account.
    pub account_id: String,
    /// What is wrong, as a code.
    pub problem: SyncProblemCode,
    /// When background sync tries it again (Unix seconds); only a time in the
    /// future.
    pub next_try_at: Option<i64>,
}

/// `SearchResultView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // one per marker the list shows
pub struct SearchResultView {
    /// Conversation id.
    pub id: String,
    /// Account id.
    pub account_id: String,
    /// Folder of the newest matching message.
    pub folder_id: String,
    /// Subject.
    pub subject: Option<String>,
    /// People in it.
    pub participants: Vec<MailAddressView>,
    /// Messages.
    pub message_count: u32,
    /// Unread messages.
    pub unread_count: u32,
    /// Any flagged.
    pub flagged: bool,
    /// Any replied to.
    pub answered: bool,
    /// Any forwarded.
    pub forwarded: bool,
    /// Any with attachments.
    pub has_attachments: bool,
    /// Newest message's date.
    pub latest_date: Option<i64>,
    /// Start of the newest message's text.
    pub snippet: Option<String>,
    /// The IMAP keywords of its messages in `folder_id`, as the engine stores
    /// them (the window shows the tags of the list kept on this computer,
    /// see `tags.rs`).
    pub keywords: Vec<String>,
    /// How many of its messages match.
    pub matched_messages: u32,
    /// How many folders it is in.
    pub folder_count: u32,
}

/// The server's `SearchedAccountView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchedAccountView {
    /// Account id.
    pub account_id: String,
    /// Folders searched.
    pub folders: u32,
    /// Of those, never synced.
    pub unsynced_folders: u32,
    /// Oldest last sync of the searched folders.
    pub synced_up_to: Option<i64>,
    /// Newest last sync.
    pub last_synced: Option<i64>,
    /// Messages stored in the searched folders.
    pub stored_messages: u64,
    /// About how many the mail server holds in them; `None` while unknown.
    pub server_messages: Option<u64>,
    /// `connected`, `password_needed` or `cannot_connect`.
    pub sync_state: Option<String>,
    /// When `sync_state` was recorded.
    pub sync_state_at: Option<i64>,
}

/// `SearchPageView`.
#[derive(Debug, Clone, Serialize)]
pub struct SearchPageView {
    /// The conversations.
    pub items: Vec<SearchResultView>,
    /// All that match.
    pub total: u32,
    /// Skipped.
    pub offset: u32,
    /// Page size.
    pub limit: u32,
    /// Each searched account's sync state (empty for a tag list).
    pub accounts: Vec<SearchedAccountView>,
}

impl From<wemailit_core::SearchPage> for SearchPageView {
    fn from(page: wemailit_core::SearchPage) -> Self {
        Self {
            items: page
                .items
                .into_iter()
                .map(|r| {
                    let c = r.conversation;
                    SearchResultView {
                        id: c.id.0.to_string(),
                        account_id: r.account_id.0.to_string(),
                        folder_id: r.folder_id.0.to_string(),
                        subject: c.subject,
                        participants: addresses(&c.participants),
                        message_count: c.message_count,
                        unread_count: c.unread_count,
                        flagged: c.flagged,
                        answered: c.answered,
                        forwarded: c.forwarded,
                        has_attachments: c.has_attachments,
                        latest_date: c.latest_date,
                        snippet: c.snippet,
                        keywords: c.keywords,
                        matched_messages: r.matched_messages,
                        folder_count: r.folder_count,
                    }
                })
                .collect(),
            total: page.total,
            offset: page.paging.offset,
            limit: page.paging.limit,
            accounts: page
                .accounts
                .into_iter()
                .map(|a| SearchedAccountView {
                    account_id: a.account_id.0.to_string(),
                    folders: a.folders,
                    unsynced_folders: a.unsynced_folders,
                    synced_up_to: a.synced_up_to,
                    last_synced: a.last_synced,
                    stored_messages: a.stored_messages,
                    server_messages: a.server_messages,
                    sync_state: a.outcome.map(|o| o.outcome.as_str().to_owned()),
                    sync_state_at: a.outcome.map(|o| o.at),
                })
                .collect(),
        }
    }
}

/// Room for JSON syntax and field names in a send, on top of twice the largest
/// draft (the server's `REQUEST_OVERHEAD_BYTES`).
pub const REQUEST_OVERHEAD_BYTES: usize = 1024 * 1024;

/// The largest send arguments accepted (the server's `max_request_bytes`).
pub fn max_request_bytes(limits: &EngineLimits) -> usize {
    limits
        .max_draft_size
        .saturating_mul(2)
        .saturating_add(REQUEST_OVERHEAD_BYTES)
}

/// `MailLimitsView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailLimitsView {
    /// Largest message.
    pub max_message_bytes: u64,
    /// Largest attachment.
    pub max_attachment_bytes: u64,
    /// Most attachments.
    pub max_attachments: u64,
    /// Most recipients.
    pub max_recipients: u64,
    /// Largest send arguments.
    pub max_request_bytes: u64,
    /// Most messages one action may name.
    pub max_action_messages: u64,
    /// Largest picture in the text.
    pub max_picture_bytes: u64,
    /// Most pictures in the text.
    pub max_pictures: u64,
}

impl MailLimitsView {
    /// The view of the engine's limits.
    pub fn of(limits: &EngineLimits) -> Self {
        let n = |v: usize| u64::try_from(v).unwrap_or(u64::MAX);
        Self {
            max_message_bytes: n(limits.max_draft_size),
            max_attachment_bytes: n(limits.max_attachment_size),
            max_attachments: n(limits.max_attachments),
            max_recipients: n(limits.max_recipients),
            max_request_bytes: n(max_request_bytes(limits)),
            max_action_messages: n(limits.max_action_messages),
            max_picture_bytes: n(wemailit_core::MAX_PICTURE_BYTES),
            max_pictures: n(wemailit_core::MAX_PICTURES_IN_TEXT),
        }
    }
}

/// `ActionOutcomeView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcomeView {
    /// Done.
    Done,
    /// No longer on the mail server.
    Gone,
    /// Not carried out.
    Failed,
    /// Copied, still in the source.
    CopiedNotRemoved,
    /// Copied, the source copy may still be marked deleted.
    CopiedMarkedDeleted,
    /// Not known.
    Unknown,
}

/// `ActionResultView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResultView {
    /// The message.
    pub message_id: String,
    /// What happened.
    pub outcome: ActionOutcomeView,
    /// Its id in the target folder, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_to_message_id: Option<String>,
    /// After a flag change: read before it (for Undo).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_seen: Option<bool>,
    /// After a flag change: flagged before it (for Undo).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_flagged: Option<bool>,
    /// After a tag change (`mail_tag_mail`): whether it had the tag before it
    /// (for Undo). Only a tag change sets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_tagged: Option<bool>,
}

/// `ActionReportView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionReportView {
    /// The folder the action worked in.
    pub folder_id: String,
    /// For a move: where to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_folder_id: Option<String>,
    /// Changed.
    pub done: u32,
    /// Not changed.
    pub failed: u32,
    /// Maybe changed.
    pub unknown: u32,
    /// One entry per message.
    pub results: Vec<ActionResultView>,
}

impl From<wemailit_core::ActionReport> for ActionReportView {
    fn from(report: wemailit_core::ActionReport) -> Self {
        use wemailit_core::ActionOutcome as O;
        let (mut done, mut failed, mut unknown) = (0u32, 0u32, 0u32);
        let results = report
            .results
            .into_iter()
            .map(|r| {
                let outcome = match r.outcome {
                    O::Done => {
                        done += 1;
                        ActionOutcomeView::Done
                    }
                    O::Gone => ActionOutcomeView::Gone,
                    O::Failed => {
                        failed += 1;
                        ActionOutcomeView::Failed
                    }
                    O::CopiedNotRemoved => {
                        failed += 1;
                        ActionOutcomeView::CopiedNotRemoved
                    }
                    O::CopiedMarkedDeleted => {
                        failed += 1;
                        ActionOutcomeView::CopiedMarkedDeleted
                    }
                    O::Unknown => {
                        unknown += 1;
                        ActionOutcomeView::Unknown
                    }
                };
                ActionResultView {
                    message_id: r.message.0.to_string(),
                    outcome,
                    moved_to_message_id: r.moved_to.map(|m| m.0.to_string()),
                    was_seen: r.before.map(|b| b.seen),
                    was_flagged: r.before.map(|b| b.flagged),
                    was_tagged: r.before.and_then(|b| b.keyword),
                }
            })
            .collect();
        Self {
            folder_id: report.folder.0.to_string(),
            target_folder_id: report.target.map(|t| t.0.to_string()),
            done,
            failed,
            unknown,
            results,
        }
    }
}

/// `SentCopyStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SentCopyStatus {
    /// Saved.
    Saved,
    /// No Sent folder.
    NoSentFolder,
    /// Saving failed (the message was sent).
    Failed,
    /// Still being saved.
    Pending,
    /// A repeat; not known.
    Unknown,
}

/// `SentCopyView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SentCopyView {
    /// What happened.
    pub status: SentCopyStatus,
    /// The Sent folder, when saved.
    pub folder_id: Option<String>,
    /// The stored copy, when saved and synced.
    pub message_id: Option<String>,
    /// With a send that continued a saved draft: what became of it.
    pub draft_removal: Option<DraftRemovalView>,
}

/// `DraftRemovalView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftRemovalView {
    /// It left the Drafts folder.
    Removed,
    /// The copy in Sent was not saved: the draft stays.
    KeptHere,
    /// Not removed yet; tried again at the next sync.
    Removing,
    /// It could not be removed: it stays.
    NotRemoved,
}

impl From<wemailit_core::DraftRemoval> for DraftRemovalView {
    fn from(r: wemailit_core::DraftRemoval) -> Self {
        use wemailit_core::DraftRemoval;
        match r {
            DraftRemoval::Removed => Self::Removed,
            DraftRemoval::KeptHere => Self::KeptHere,
            DraftRemoval::Removing => Self::Removing,
            _ => Self::NotRemoved,
        }
    }
}

impl SentCopyView {
    /// Only a status.
    pub fn status(status: SentCopyStatus) -> Self {
        Self {
            status,
            folder_id: None,
            message_id: None,
            draft_removal: None,
        }
    }

    /// The view of an engine outcome.
    pub fn of(copy: &wemailit_core::SentCopy) -> Self {
        use wemailit_core::SentCopy;
        match copy {
            SentCopy::Saved {
                folder_id,
                message_id,
            } => Self {
                status: SentCopyStatus::Saved,
                folder_id: Some(folder_id.0.to_string()),
                message_id: message_id.map(|m| m.0.to_string()),
                draft_removal: None,
            },
            SentCopy::NoSentFolder => Self::status(SentCopyStatus::NoSentFolder),
            SentCopy::Failed { .. } => Self::status(SentCopyStatus::Failed),
            SentCopy::Unknown => Self::status(SentCopyStatus::Unknown),
        }
    }
}

/// `RejectedRecipientView`.
#[derive(Debug, Clone, Serialize)]
pub struct RejectedRecipientView {
    /// The address.
    pub address: String,
    /// SMTP reply code.
    pub code: u16,
    /// The engine's sanitised short reason.
    pub reason: String,
}

/// `SendResultView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendResultView {
    /// `Message-ID`, without angle brackets.
    pub message_id: String,
    /// Accepted recipients.
    pub accepted: Vec<String>,
    /// Refused recipients.
    pub rejected: Vec<RejectedRecipientView>,
    /// The Sent copy.
    pub sent_copy: SentCopyView,
    /// A repeat; nothing was sent now.
    pub replayed: bool,
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

/// No arguments (an empty object).
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}

/// The body of the server's `PUT /mail/sync-settings`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncSettingsRequest {
    /// The new choice.
    pub choice: SyncChoiceName,
}

/// `{ request }`: the background sync choice (Settings → Mail).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncSettingsArgs {
    /// The new choice.
    pub request: SyncSettingsRequest,
}

/// `{ accountId }`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountArgs {
    /// Account id.
    pub account_id: i64,
}

/// `{ folderId, offset?, limit? }` (the server's path and query).
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationsArgs {
    /// Folder id.
    pub folder_id: i64,
    /// Conversations to skip (default 0).
    #[serde(default)]
    pub offset: Option<i64>,
    /// Page size, 1 to [`Paging::MAX_LIMIT`] (default [`DEFAULT_PAGE`]).
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Default page size of `mail_conversations` (the server's).
pub const DEFAULT_PAGE: u32 = 50;

/// Default page size of `mail_search` (the server's).
pub const DEFAULT_SEARCH_PAGE: u32 = 50;

/// The largest conversation page.
pub const MAX_PAGE: u32 = Paging::MAX_LIMIT;

/// `{ conversationId }`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationArgs {
    /// Conversation id.
    pub conversation_id: i64,
}

/// `{ messageId }`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageArgs {
    /// Message id.
    pub message_id: i64,
}

/// `{ request }`: a search.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchArgs {
    /// The server's `SearchRequest`.
    pub request: SearchRequest,
}

/// `SearchRequest`.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchRequest {
    /// The words (required; at most `max_search_chars` and `max_search_words`).
    #[serde(default)]
    pub q: Option<String>,
    /// Only this account.
    #[serde(default)]
    pub account_id: Option<i64>,
    /// Only this folder.
    #[serde(default)]
    pub folder_id: Option<i64>,
    /// Also Junk and Trash (with no `folderId`).
    #[serde(default)]
    pub include_junk_and_trash: Option<bool>,
    /// Filter: a sender's name or address holds this text.
    #[serde(default)]
    pub from: Option<String>,
    /// Filter: a `To` or `Cc` recipient's name or address holds this text.
    #[serde(default)]
    pub sent_to: Option<String>,
    /// Filter: the subject holds each of these words.
    #[serde(default)]
    pub subject: Option<String>,
    /// Filter: the message's date is at or after this time (Unix seconds).
    #[serde(default)]
    pub after: Option<i64>,
    /// Filter: the message's date is before this time.
    #[serde(default)]
    pub before: Option<i64>,
    /// Filter: has attachments.
    #[serde(default)]
    pub has_attachment: Option<bool>,
    /// Filter: unread.
    #[serde(default)]
    pub unread: Option<bool>,
    /// Filter: flagged.
    #[serde(default)]
    pub flagged: Option<bool>,
    /// Filter: carries one of these keywords (at most 100).
    #[serde(default)]
    pub keywords: Option<Vec<String>>,
    /// Filter: in one of these folders (at most 50).
    #[serde(default)]
    pub folder_ids: Option<Vec<i64>>,
    /// `newest` (default) or `oldest`.
    #[serde(default)]
    pub sort: Option<SearchSortWire>,
    /// Conversations to skip (below 1,000).
    #[serde(default)]
    pub offset: Option<i64>,
    /// Page size, 1 to `max_search_results`.
    #[serde(default)]
    pub limit: Option<i64>,
}

/// The server's `SearchSortView`.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "snake_case")]
pub enum SearchSortWire {
    /// Newest first.
    #[default]
    Newest,
    /// Oldest first.
    Oldest,
}

/// `{ request }`: `mail_search_server`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerSearchArgs {
    /// The server's `ServerSearchRequest`.
    pub request: ServerSearchRequest,
}

/// The server's `ServerSearchRequest`.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerSearchRequest {
    /// The account (required).
    #[serde(default)]
    pub account_id: Option<i64>,
    /// Only this folder of the account.
    #[serde(default)]
    pub folder_id: Option<i64>,
    /// Also Junk and Trash.
    #[serde(default)]
    pub include_junk_and_trash: Option<bool>,
    /// The words.
    #[serde(default)]
    pub q: Option<String>,
    /// The sender holds this text.
    #[serde(default)]
    pub from: Option<String>,
    /// A `To` or `Cc` recipient holds this text.
    #[serde(default)]
    pub sent_to: Option<String>,
    /// The subject holds these words.
    #[serde(default)]
    pub subject: Option<String>,
    /// Received on or after this day (`YYYY-MM-DD`).
    #[serde(default)]
    pub since: Option<String>,
    /// Received before this day (`YYYY-MM-DD`).
    #[serde(default)]
    pub before: Option<String>,
    /// Only unread.
    #[serde(default)]
    pub unread: Option<bool>,
    /// Only flagged.
    #[serde(default)]
    pub flagged: Option<bool>,
    /// Hits wanted, 1 to 100.
    #[serde(default)]
    pub limit: Option<i64>,
}

/// `{ folderId, request }`: a flag change.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlagsArgs {
    /// The folder the messages are in.
    pub folder_id: i64,
    /// The server's `FlagsRequest`.
    pub request: FlagsRequest,
}

/// `FlagsRequest`.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FlagsRequest {
    /// Messages in the folder.
    #[serde(default)]
    pub message_ids: Vec<i64>,
    /// Conversations with messages in the folder.
    #[serde(default)]
    pub conversation_ids: Vec<i64>,
    /// Read or unread.
    #[serde(default)]
    pub seen: Option<bool>,
    /// Flagged or not.
    #[serde(default)]
    pub flagged: Option<bool>,
}

/// `{ folderId, request }`: a move.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveArgs {
    /// The folder the messages are in.
    pub folder_id: i64,
    /// The server's `MoveRequest`.
    pub request: MoveRequest,
}

/// `MoveRole`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "snake_case")]
pub enum MoveRole {
    /// The Inbox.
    Inbox,
    /// Archive.
    Archive,
    /// Trash ("Delete").
    Trash,
    /// Junk.
    Junk,
}

/// `MoveRequest`.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoveRequest {
    /// Messages in the folder.
    #[serde(default)]
    pub message_ids: Vec<i64>,
    /// Conversations with messages in the folder.
    #[serde(default)]
    pub conversation_ids: Vec<i64>,
    /// Where to, by purpose.
    #[serde(default)]
    pub target: Option<MoveRole>,
    /// Where to, by id.
    #[serde(default)]
    pub target_folder_id: Option<i64>,
}

/// `{ accountId, request }`: a send.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendArgs {
    /// The account to send from.
    pub account_id: i64,
    /// The server's `SendMessageRequest`.
    pub request: SendMessageRequest,
}

/// `AddressInput`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddressInput {
    /// Display name.
    #[serde(default)]
    pub name: Option<String>,
    /// `local@domain`.
    pub address: String,
}

/// `AttachmentInput`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentInput {
    /// File name.
    pub filename: String,
    /// MIME type without parameters.
    pub content_type: String,
    /// Standard base64 with padding.
    pub content_base64: String,
}

/// `PictureInput`: a picture put in the text, new in this request.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PictureInput {
    /// 32 random lowercase hex characters, then `@wemailit`.
    pub content_id: String,
    /// File name.
    pub filename: String,
    /// Standard base64 with padding.
    pub content_base64: String,
    /// Keep its location and camera details.
    #[serde(default)]
    pub keep_details: bool,
}

impl From<PictureInput> for wemailit_core::PictureInput {
    fn from(p: PictureInput) -> Self {
        Self {
            content_id: p.content_id,
            filename: p.filename,
            content_base64: p.content_base64,
            keep_details: p.keep_details,
        }
    }
}

/// `KeptPictureInput`: a picture in the text of the saved copy to keep.
#[derive(Debug, Clone, Copy, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeptPictureInput {
    /// Its index in the saved copy.
    pub index: u32,
    /// Keep its location and camera details.
    #[serde(default)]
    pub keep_details: bool,
}

impl From<KeptPictureInput> for wemailit_core::KeptPicture {
    fn from(k: KeptPictureInput) -> Self {
        Self {
            index: k.index,
            keep_details: k.keep_details,
        }
    }
}

/// `DraftLinkKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "snake_case")]
pub enum DraftLinkKind {
    /// A reply.
    Reply,
    /// A forward.
    Forward,
}

/// `LinkInput`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkInput {
    /// Reply or forward.
    pub kind: DraftLinkKind,
    /// A message of the same account.
    pub message_id: i64,
}

/// `SendMessageRequest`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendMessageRequest {
    /// Made once per press of Send.
    pub idempotency_key: String,
    /// Only the account's own address.
    #[serde(default)]
    pub from: Option<AddressInput>,
    /// To.
    #[serde(default)]
    pub to: Vec<AddressInput>,
    /// Cc.
    #[serde(default)]
    pub cc: Vec<AddressInput>,
    /// Bcc.
    #[serde(default)]
    pub bcc: Vec<AddressInput>,
    /// Subject.
    #[serde(default)]
    pub subject: String,
    /// The plain text (required).
    pub text: String,
    /// An HTML alternative.
    #[serde(default)]
    pub html: Option<String>,
    /// Attachments.
    #[serde(default)]
    pub attachments: Vec<AttachmentInput>,
    /// New pictures in the text.
    #[serde(default)]
    pub pictures: Vec<PictureInput>,
    /// Reply or forward.
    #[serde(default)]
    pub link: Option<LinkInput>,
    /// Attachments of the forwarded message, by index.
    #[serde(default)]
    pub forward_attachments: Vec<u32>,
    /// The saved draft the message was written in.
    #[serde(default)]
    pub draft: Option<SentDraftInput>,
}

/// `SentDraftInput`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SentDraftInput {
    /// The saved copy.
    pub message_id: i64,
    /// Required, may be `null`: the draft's WeMailIt id (`null` only for a
    /// draft of another program). A copy WeMailIt wrote is used only when
    /// its draft id is this one; any other reads like a missing draft.
    #[serde(deserialize_with = "required_nullable")]
    pub draft_id: Option<String>,
    /// Files of the saved copy to send along, by index.
    #[serde(default)]
    pub kept_attachments: Vec<u32>,
    /// Pictures in the text of the saved copy to send along, by index.
    #[serde(default)]
    pub kept_pictures: Vec<KeptPictureInput>,
}

/// A field that must be present but may be `null` (serde treats a missing
/// `Option` as `None` unless it is read with a function of its own).
fn required_nullable<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

/// `{ accountId, idempotencyKey }`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SentCopyArgs {
    /// The account the message was sent from.
    pub account_id: i64,
    /// The send's idempotency key.
    pub idempotency_key: String,
}

// ---------------------------------------------------------------------------
// Drafts
// ---------------------------------------------------------------------------

/// `DraftsFolderView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftsFolderView {
    /// The account.
    pub account_id: String,
    /// The folder drafts are saved in; `null`: none.
    pub folder: Option<MailFolderView>,
    /// Whether the person chose it.
    pub chosen: bool,
}

impl From<wemailit_core::DraftsFolder> for DraftsFolderView {
    fn from(f: wemailit_core::DraftsFolder) -> Self {
        Self {
            account_id: f.account_id.0.to_string(),
            folder: f.folder.map(Into::into),
            chosen: f.chosen,
        }
    }
}

/// `DraftsFolderAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "snake_case")]
pub enum DraftsFolderAction {
    /// Make a folder "Drafts".
    Create,
    /// Use `folderId`.
    Choose,
}

/// `DraftsFolderRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftsFolderRequest {
    /// Create or choose.
    pub action: DraftsFolderAction,
    /// The folder, with `choose`.
    #[serde(default)]
    pub folder_id: Option<i64>,
}

/// `{ accountId, request }` of `mail_set_drafts_folder`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetDraftsFolderArgs {
    /// The account.
    pub account_id: i64,
    /// The server's `DraftsFolderRequest`.
    pub request: DraftsFolderRequest,
}

/// `SaveDraftRequest`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveDraftRequest {
    /// The id the last save returned.
    #[serde(default)]
    pub draft_id: Option<String>,
    /// The saved copy this save continues (its direct predecessor).
    #[serde(default)]
    pub saved_copy_id: Option<i64>,
    /// The person asked for this save: never refused for the large-draft
    /// pace.
    #[serde(default)]
    pub manual: bool,
    /// Files of the saved copy to keep, by index.
    #[serde(default)]
    pub kept_attachments: Vec<u32>,
    /// Pictures in the text of the saved copy to keep, by index.
    #[serde(default)]
    pub kept_pictures: Vec<KeptPictureInput>,
    /// New pictures in the text.
    #[serde(default)]
    pub pictures: Vec<PictureInput>,
    /// Only the account's own address.
    #[serde(default)]
    pub from: Option<AddressInput>,
    /// To.
    #[serde(default)]
    pub to: Vec<AddressInput>,
    /// Cc.
    #[serde(default)]
    pub cc: Vec<AddressInput>,
    /// Bcc.
    #[serde(default)]
    pub bcc: Vec<AddressInput>,
    /// Subject.
    #[serde(default)]
    pub subject: String,
    /// The plain text.
    #[serde(default)]
    pub text: String,
    /// An HTML alternative.
    #[serde(default)]
    pub html: Option<String>,
    /// New files.
    #[serde(default)]
    pub attachments: Vec<AttachmentInput>,
    /// Reply or forward.
    #[serde(default)]
    pub link: Option<LinkInput>,
    /// Files of the forwarded original (first save only).
    #[serde(default)]
    pub forward_attachments: Vec<u32>,
}

/// `{ accountId, request }` of `mail_save_draft`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveDraftArgs {
    /// The account.
    pub account_id: i64,
    /// The server's `SaveDraftRequest`.
    pub request: SaveDraftRequest,
}

/// `DraftNoteView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftNoteView {
    /// Changed elsewhere; both kept, this one a new draft.
    NewerCopyElsewhere,
    /// The saved copy is gone or not found; nothing removed, saved again.
    RemovedElsewhere,
}

/// `OldCopyView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OldCopyView {
    /// A first save.
    None,
    /// Replaced in one step.
    Replaced,
    /// Removed after the new copy was saved.
    Removed,
    /// Moved to Trash.
    MovedToTrash,
    /// Still there.
    Kept,
    /// Being removed.
    Pending,
}

/// `DraftSavedView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftSavedView {
    /// The draft's id.
    pub draft_id: String,
    /// The saved revision.
    pub revision: u32,
    /// The Drafts folder.
    pub folder_id: String,
    /// The saved copy (always given).
    pub message_id: String,
    /// When (Unix seconds).
    pub saved_at: i64,
    /// Something to tell the person.
    pub note: Option<DraftNoteView>,
    /// With `newer_copy_elsewhere`: the other copy, when stored here.
    pub other_copy_id: Option<String>,
    /// What became of the replaced copy.
    pub old_copy: OldCopyView,
    /// The saved copy's files.
    pub attachments: Vec<MailAttachmentView>,
}

impl From<wemailit_core::DraftSaved> for DraftSavedView {
    fn from(s: wemailit_core::DraftSaved) -> Self {
        use wemailit_core::{DraftNote, OldCopy};
        Self {
            draft_id: s.draft_id,
            revision: s.revision,
            folder_id: s.folder_id.0.to_string(),
            message_id: s.message_id.0.to_string(),
            other_copy_id: s.other_copy.map(|m| m.0.to_string()),
            saved_at: s.saved_at,
            note: s.note.map(|n| match n {
                DraftNote::RemovedElsewhere => DraftNoteView::RemovedElsewhere,
                _ => DraftNoteView::NewerCopyElsewhere,
            }),
            old_copy: match s.old_copy {
                OldCopy::None => OldCopyView::None,
                OldCopy::Replaced => OldCopyView::Replaced,
                OldCopy::Removed => OldCopyView::Removed,
                OldCopy::MovedToTrash => OldCopyView::MovedToTrash,
                OldCopy::Pending => OldCopyView::Pending,
                _ => OldCopyView::Kept,
            },
            attachments: s.attachments.into_iter().map(Into::into).collect(),
        }
    }
}

/// `OpenedLinkKindView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenedLinkKindView {
    /// A reply.
    Reply,
    /// A forward.
    Forward,
}

/// `OpenedLinkView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedLinkView {
    /// Reply or forward.
    pub kind: OpenedLinkKindView,
    /// The original, when stored in the draft's account.
    pub message_id: Option<String>,
}

/// `OpenedDraftView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedDraftView {
    /// The draft message.
    pub message_id: String,
    /// Its account.
    pub account_id: String,
    /// Its WeMailIt draft id.
    pub draft_id: Option<String>,
    /// Its revision.
    pub revision: Option<u32>,
    /// To.
    pub to: Vec<MailAddressView>,
    /// Cc.
    pub cc: Vec<MailAddressView>,
    /// Bcc.
    pub bcc: Vec<MailAddressView>,
    /// Subject.
    pub subject: String,
    /// The text.
    pub text: String,
    /// The HTML as stored (not sanitised; only through the paste filter).
    pub html: Option<String>,
    /// Its files.
    pub attachments: Vec<MailAttachmentView>,
    /// The original it replies to or forwards.
    pub link: Option<OpenedLinkView>,
    /// `false`: encrypted or signed, read only.
    pub editable: bool,
    /// When it was saved, as its date says (Unix seconds).
    pub saved_at: Option<i64>,
}

// ----------------------------------------------- drafts, round two

/// `DraftKeepView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "snake_case")]
pub enum DraftKeepView {
    /// Keep My Copy.
    Mine,
    /// Use The Other Copy.
    Other,
}

/// `ChooseDraftCopyRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChooseDraftCopyRequest {
    /// This copy's draft id.
    pub draft_id: String,
    /// The other copy, as compared.
    pub other_copy_id: i64,
    /// Which one to keep.
    pub keep: DraftKeepView,
}

/// `{ messageId, request }` of `mail_choose_draft_copy`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChooseDraftCopyArgs {
    /// This copy.
    pub message_id: i64,
    /// The server's `ChooseDraftCopyRequest`.
    pub request: ChooseDraftCopyRequest,
}

/// `SaveToSentRequest`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveToSentRequest {
    /// One key per Save To Sent, kept for its retries.
    pub idempotency_key: String,
}

/// `{ messageId, request }` of `mail_save_draft_to_sent`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveToSentArgs {
    /// The draft.
    pub message_id: i64,
    /// The server's `SaveToSentRequest`.
    pub request: SaveToSentRequest,
}

/// `ChoiceOutcomeView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceOutcomeView {
    /// The copy not kept is in Trash.
    Done,
    /// A copy changed again: nothing moved.
    ChangedAgain,
}

/// `TrashedCopyView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashedCopyView {
    /// The copy, as it was in Drafts.
    pub message_id: String,
    /// The copy in Trash, when named (for Undo).
    pub trash_message_id: Option<String>,
}

/// `DraftChosenView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftChosenView {
    /// Done, or changed again.
    pub outcome: ChoiceOutcomeView,
    /// With `done`: the copy kept.
    pub kept_id: Option<String>,
    /// The Drafts folder.
    pub drafts_folder_id: String,
    /// With `done`: the Trash folder.
    pub trash_folder_id: Option<String>,
    /// With `done`: what went to Trash, the copy not kept first.
    pub trashed: Vec<TrashedCopyView>,
    /// With `changed_again`: the other draft's newest copy.
    pub other_copy_id: Option<String>,
}

impl From<wemailit_core::DraftChosen> for DraftChosenView {
    fn from(c: wemailit_core::DraftChosen) -> Self {
        Self {
            outcome: match c.outcome {
                wemailit_core::ChoiceOutcome::Done => ChoiceOutcomeView::Done,
                _ => ChoiceOutcomeView::ChangedAgain,
            },
            kept_id: c.kept.map(|m| m.0.to_string()),
            drafts_folder_id: c.drafts_folder.0.to_string(),
            trash_folder_id: c.trash_folder.map(|f| f.0.to_string()),
            trashed: c
                .trashed
                .into_iter()
                .map(|t| TrashedCopyView {
                    message_id: t.message.0.to_string(),
                    trash_message_id: t.in_trash.map(|m| m.0.to_string()),
                })
                .collect(),
            other_copy_id: c.other_copy.map(|m| m.0.to_string()),
        }
    }
}

/// `SavedToSentView`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedToSentView {
    /// The Sent folder.
    pub sent_folder_id: String,
    /// The copy in Sent, when stored here.
    pub sent_message_id: Option<String>,
    /// Sent held it already: nothing added.
    pub already_saved: bool,
    /// What became of the draft.
    pub draft: DraftRemovalView,
    /// A repeat with the same key.
    pub replayed: bool,
}

impl From<wemailit_core::SavedToSent> for SavedToSentView {
    fn from(s: wemailit_core::SavedToSent) -> Self {
        Self {
            sent_folder_id: s.sent_folder.0.to_string(),
            sent_message_id: s.sent_message.map(|m| m.0.to_string()),
            already_saved: s.already_saved,
            draft: s.draft.into(),
            replayed: s.replayed,
        }
    }
}

impl From<wemailit_core::OpenedDraft> for OpenedDraftView {
    fn from(d: wemailit_core::OpenedDraft) -> Self {
        Self {
            message_id: d.message.0.to_string(),
            account_id: d.account_id.0.to_string(),
            draft_id: d.draft_id,
            revision: d.revision,
            to: addresses(&d.to),
            cc: addresses(&d.cc),
            bcc: addresses(&d.bcc),
            subject: d.subject,
            text: d.text,
            html: d.html,
            attachments: d.attachments.into_iter().map(Into::into).collect(),
            link: d.link.map(|l| OpenedLinkView {
                kind: match l.kind {
                    wemailit_core::OpenedLinkKind::Reply => OpenedLinkKindView::Reply,
                    wemailit_core::OpenedLinkKind::Forward => OpenedLinkKindView::Forward,
                },
                message_id: l.message.map(|m| m.0.to_string()),
            }),
            editable: d.editable,
            saved_at: d.saved_at,
        }
    }
}
