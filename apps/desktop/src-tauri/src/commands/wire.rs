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

fn addresses(list: &[wemailit_core::EmailAddress]) -> Vec<MailAddressView> {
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
    /// Can be sent along with a forward (not an inline `cid:` part).
    pub forwardable: bool,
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
                    }
                })
                .collect(),
            total: page.total,
            offset: page.paging.offset,
            limit: page.paging.limit,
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
}

impl SentCopyView {
    /// Only a status.
    pub fn status(status: SentCopyStatus) -> Self {
        Self {
            status,
            folder_id: None,
            message_id: None,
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
    /// Conversations to skip.
    #[serde(default)]
    pub offset: Option<i64>,
    /// Page size, 1 to `max_search_results`.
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
    /// Reply or forward.
    #[serde(default)]
    pub link: Option<LinkInput>,
    /// Attachments of the forwarded message, by index.
    #[serde(default)]
    pub forward_attachments: Vec<u32>,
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
