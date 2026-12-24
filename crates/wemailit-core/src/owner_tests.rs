//! Multi-user tests: owner isolation (every public operation, every id type),
//! the fairness limits, and the connect policy applied by the engine.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use crate::compose::{Draft, DraftLink};
use crate::config::{AccountConfig, ServerEndpoint, TransportSecurity};
use crate::engine::{Engine, EngineLimits, IdempotencyKey, Operation, OwnerHandle, Scope};
use crate::error::{Error, ErrorCode, MailError};
use crate::imap::fake::{FakeConfig, FakeServer, Hold, Spec};
use crate::imap::session::Connector;
use crate::model::{
    Account, AccountId, ActionSelection, ConversationId, DavCollectionId, EmailAddress, FlagChange,
    FolderId, FolderRole, MessageId, MoveTarget, Paging, SearchQuery, SentCopy,
};
use crate::net::{ConnectPolicy, Dialer, FixedDns, Resolver};
use crate::owner::OwnerId;
use crate::secret::{Secret, SecretKey, SecretKind};
use crate::smtp::client::SmtpConnector;
use crate::smtp::fake::{FakeSmtpConfig, FakeSmtpServer};
use crate::tls::TlsSource;

fn alice_id() -> OwnerId {
    OwnerId::new("user:alice").unwrap()
}

fn bob_id() -> OwnerId {
    OwnerId::new("user:bob").unwrap()
}

/// One user's mail servers and account.
struct User {
    imap: FakeServer,
    smtp: FakeSmtpServer,
    handle: OwnerHandle,
    account: Account,
    password: String,
}

fn config_for(email: &str, imap_port: u16, smtp_port: u16) -> AccountConfig {
    let mut config = AccountConfig::mailcow("User", email, "127.0.0.1");
    config.imap = ServerEndpoint::new("127.0.0.1", imap_port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("127.0.0.1", smtp_port, TransportSecurity::None);
    config
}

/// An engine for tests (desktop policy, plaintext allowed for the fakes).
fn engine(limits: EngineLimits) -> Scope {
    Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true),
        SmtpConnector::for_tests(TlsSource::Platform, true),
        limits,
    )
}

async fn user(engine: &Engine, owner: OwnerId, email: &str) -> User {
    let password = format!("{email}-Pa55");
    let imap = FakeServer::start(FakeConfig {
        user: email.into(),
        password: password.clone(),
        ..FakeConfig::default()
    })
    .await;
    let smtp = FakeSmtpServer::start(FakeSmtpConfig {
        user: email.into(),
        password: password.clone(),
        ..FakeSmtpConfig::default()
    })
    .await;
    let handle = engine.for_owner(owner);
    let account = handle
        .add_account(
            config_for(email, imap.port, smtp.port),
            Secret::from(password.as_str()),
        )
        .await
        .unwrap();
    User {
        imap,
        smtp,
        handle,
        account,
        password,
    }
}

fn draft(link: Option<DraftLink>) -> Draft {
    Draft {
        to: vec![EmailAddress {
            name: None,
            address: "carol@example.org".into(),
        }],
        subject: "Hi".into(),
        text: "Hello".into(),
        link,
        ..Draft::default()
    }
}

/// The ids an operation is given: either another owner's or ones that do not
/// exist.
#[derive(Debug, Clone, Copy)]
struct Ids {
    account: AccountId,
    folder: FolderId,
    conversation: ConversationId,
    /// A message whose body is cached.
    cached: MessageId,
    /// A message whose body is not cached.
    message: MessageId,
    /// A stored calendar.
    dav_collection: DavCollectionId,
    /// A stored address book.
    address_book: DavCollectionId,
    /// A stored contact (in `address_book`).
    contact: crate::model::DavItemId,
    /// A stored event (in `dav_collection`).
    event: crate::model::CalendarEventId,
    /// A subscribed calendar (shown).
    subscription: DavCollectionId,
    /// A subscribed calendar removed (under Recently Deleted).
    removed_subscription: DavCollectionId,
    /// A copy under Recently Deleted.
    deleted: i64,
    /// A copy under Recently Deleted events.
    deleted_event: i64,
    /// A list change kept for Undo.
    list_undo: i64,
}

/// An hour from now (Unix seconds).
fn in_an_hour() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    i64::try_from(now).unwrap_or(0) + 3600
}

/// Fields of a valid new contact.
fn contact_fields() -> crate::contacts::edit::ContactFields {
    crate::contacts::edit::ContactFields {
        given: "Mallory".into(),
        ..crate::contacts::edit::ContactFields::default()
    }
}

/// Runs `op` through `handle` with `ids`, returning every outcome that must be
/// "not found". `own` is the caller's own account (for a reply to `ids.message`).
///
/// The match is exhaustive on purpose: adding an operation to `OwnerHandle`
/// fails to compile here until it is covered.
#[allow(clippy::too_many_lines)] // one arm per operation, kept together
async fn attempt(
    handle: &OwnerHandle,
    own: AccountId,
    op: Operation,
    ids: Ids,
) -> Vec<Result<(), MailError>> {
    let key = || Some(IdempotencyKey::new("cross-owner-key").unwrap());
    match op {
        // No id: covered by checking the listings below.
        Operation::Accounts
        | Operation::AddAccount
        | Operation::LookupMailSettings
        | Operation::AddressBooks
        | Operation::Calendars
        | Operation::CalendarEvents
        | Operation::SearchCalendarEvents
        | Operation::CompleteAddresses
        | Operation::CheckSenders
        | Operation::DeletedContacts
        | Operation::DeletedCalendarEvents
        | Operation::OpenCalendarTransfers
        | Operation::RemovedCalendarSubscriptions
        | Operation::RefreshDueSubscriptions
        | Operation::ForgetCalendarImport
        | Operation::CalendarSettings
        | Operation::SetCalendarSettings
        | Operation::CalendarReminders
        | Operation::ForgetRecent
        | Operation::KeywordCounts
        | Operation::KeywordCountsOf
        | Operation::KeywordConversations
        | Operation::KeywordPlacesOf
        | Operation::TrustedSenders
        // The tag list is the owner's, not an account's (D19), so a handle
        // restricted to some accounts still has it; another owner's tags are
        // covered in `another_owners_tags_are_refused_like_missing_ones`.
        | Operation::TagList
        | Operation::TagOf
        | Operation::CreateTag
        | Operation::AdoptTag
        | Operation::AddCommonTags
        | Operation::ChangeTag
        | Operation::RemoveTag
        | Operation::RestoreTag
        // Saved searches are the owner's own rows (another owner's are
        // covered in `store::saved_search_tests`); the account and folders a
        // saved search names are checked under `CreateSavedSearch`.
        | Operation::SavedSearches
        | Operation::ChangeSavedSearch
        | Operation::RemoveSavedSearch
        | Operation::RestoreSavedSearch
        // Signatures and templates are the owner's too (D19); another
        // owner's are covered in `another_owners_signatures_and_templates_
        // are_refused_like_missing_ones`, accounts in the defaults by it too.
        | Operation::SignatureList
        | Operation::SignatureOf
        | Operation::CreateSignature
        | Operation::SaveSignature
        | Operation::RemoveSignature
        | Operation::RestoreSignature
        | Operation::SetSignatureDefaults
        | Operation::SetSignatureDashLine
        | Operation::TemplateList
        | Operation::TemplateOf
        | Operation::TemplateFileOf
        | Operation::CreateTemplate
        | Operation::SaveTemplate
        | Operation::RemoveTemplate
        | Operation::RestoreTemplate
        // The owner's own lists (filtered by the accounts the handle sees).
        | Operation::ScheduledSends
        | Operation::SnoozedItems
        | Operation::WakeForReplies
        // Only the owner's own rows are changed (every statement names the
        // owner); covered in `later_tests`.
        | Operation::HoldScheduledForCheck
        | Operation::ResumeHeldScheduled
        // The worker's: an id that is not this owner's is never claimed (the
        // claim names the owner) and reads as "not due"; covered in
        // `later_tests`.
        | Operation::RunScheduledSend
        | Operation::RunSnoozeWake => Vec::new(),
        Operation::ScheduleSend => {
            let draft = Draft {
                to: vec![EmailAddress {
                    name: None,
                    address: "x@example.com".into(),
                }],
                text: "hi".into(),
                ..Draft::default()
            };
            let at = in_an_hour();
            vec![
                handle
                    .schedule_send(
                        ids.account,
                        None,
                        draft,
                        at,
                        "UTC".into(),
                        String::new(),
                        false,
                    )
                    .await
                    .map(drop),
            ]
        }
        Operation::PauseScheduled => vec![handle.pause_scheduled(ids.deleted).await.map(drop)],
        Operation::RescheduleSend => {
            let at = in_an_hour();
            vec![
                handle
                    .reschedule_send(ids.deleted, at, "UTC".into(), String::new(), true)
                    .await
                    .map(drop),
            ]
        }
        Operation::KeepScheduledAsDraft => {
            vec![handle.keep_scheduled_as_draft(ids.deleted).await.map(drop)]
        }
        Operation::SendScheduledNow => {
            vec![
                handle
                    .send_scheduled_now(ids.deleted, true, None)
                    .await
                    .map(drop),
            ]
        }
        Operation::ReleaseStaleSend => {
            vec![handle.release_stale_send(ids.deleted).await.map(drop)]
        }
        Operation::SnoozedFolderOf => vec![handle.snoozed_folder(ids.account).await.map(drop)],
        Operation::SetSnoozedFolder => vec![
            handle
                .set_snoozed_folder(ids.account, crate::later::SnoozedFolderChoice::Create)
                .await
                .map(drop),
            handle
                .set_snoozed_folder(own, crate::later::SnoozedFolderChoice::Choose(ids.folder))
                .await
                .map(drop),
        ],
        Operation::SnoozeMessages => {
            let at = in_an_hour();
            vec![
                handle
                    .snooze_messages(
                        ActionSelection {
                            folder: ids.folder,
                            messages: vec![ids.message],
                            conversations: Vec::new(),
                        },
                        at,
                        "UTC".into(),
                        String::new(),
                    )
                    .await
                    .map(drop),
            ]
        }
        Operation::ChangeSnoozeTime => {
            let at = in_an_hour();
            vec![
                handle
                    .change_snooze_time(ids.deleted, at, "UTC".into())
                    .await
                    .map(drop),
            ]
        }
        Operation::WakeSnoozed => vec![handle.wake_snoozed(ids.deleted).await.map(drop)],
        Operation::CreateSavedSearch => {
            let account = crate::model::SavedSearchQuery {
                text: "plan".into(),
                scope: crate::model::SavedSearchScope::Account,
                account_id: Some(ids.account.0),
                ..crate::model::SavedSearchQuery::default()
            };
            let folder = crate::model::SavedSearchQuery {
                text: "plan".into(),
                scope: crate::model::SavedSearchScope::Folder,
                folder_id: Some(ids.folder.0),
                ..crate::model::SavedSearchQuery::default()
            };
            let filter = crate::model::SavedSearchQuery {
                text: "plan".into(),
                folders: vec![ids.folder.0],
                ..crate::model::SavedSearchQuery::default()
            };
            let mut out = Vec::new();
            for query in [account, folder, filter] {
                out.push(
                    handle
                        .create_saved_search("Plans".into(), query)
                        .await
                        .map(drop),
                );
            }
            out
        }
        // No owner's sender has this id; a foreign sender is covered in
        // `pictures_tests` (engine).
        Operation::RemoveTrustedSender => {
            vec![handle.remove_trusted_sender(ids.message.0).await]
        }
        Operation::RenderFrameHtml => {
            let all = crate::pictures::FrameOptions {
                with_images: true,
                large: true,
                inside: true,
            };
            vec![
                handle.render_frame_html(ids.cached, all).await.map(drop),
                handle.render_frame_html(ids.message, all).await.map(drop),
                handle
                    .render_frame_html(ids.cached, crate::pictures::FrameOptions::default())
                    .await
                    .map(drop),
            ]
        }
        Operation::MessagePictures => vec![
            handle.message_pictures(ids.cached).await.map(drop),
            handle.message_pictures(ids.message).await.map(drop),
        ],
        Operation::FetchPicture => vec![
            handle.fetch_picture(ids.cached, 0).await.map(drop),
            handle.fetch_picture(ids.message, 0).await.map(drop),
        ],
        Operation::PicturesArchive => vec![
            handle.pictures_archive(ids.cached).await.map(drop),
            handle.pictures_archive(ids.message).await.map(drop),
        ],
        Operation::PictureFiles => vec![
            handle.picture_files(ids.cached).await.map(drop),
            handle.picture_files(ids.message).await.map(drop),
        ],
        Operation::AllowSenderImages => vec![
            handle.allow_sender_images(ids.cached).await.map(drop),
            handle.allow_sender_images(ids.message).await.map(drop),
        ],
        Operation::RemoveAccount => vec![handle.remove_account(ids.account).await],
        Operation::SetPassword => vec![
            handle
                .set_password(ids.account, Secret::from("hijack"))
                .await,
        ],
        Operation::SetSmtpPassword => vec![
            handle
                .set_smtp_password(ids.account, Some(Secret::from("hijack")))
                .await,
            handle.set_smtp_password(ids.account, None).await,
        ],
        Operation::RemovePassword => vec![
            handle
                .remove_password(ids.account, SecretKind::ImapPassword)
                .await,
            handle
                .remove_password(ids.account, SecretKind::SmtpPassword)
                .await,
        ],
        Operation::UpdateServers => vec![handle
            .update_servers(
                ids.account,
                ServerEndpoint::new("imap.example.org", 993, TransportSecurity::Tls),
                ServerEndpoint::new("smtp.example.org", 465, TransportSecurity::Tls),
                Duration::from_secs(5),
            )
            .await
            .map(drop)],
        Operation::RecordSyncOutcome => vec![
            handle
                .record_sync_outcome(ids.account, crate::model::SyncOutcome::PasswordNeeded)
                .await,
        ],
        Operation::SyncOutcomeOf => vec![handle.sync_outcome(ids.account).await.map(drop)],
        Operation::ListFolders => vec![handle.list_folders(ids.account).await.map(drop)],
        Operation::SyncAccount => vec![handle.sync_account(ids.account).await.map(drop)],
        Operation::SyncAccountInBackground => vec![handle
            .sync_account_in_background(ids.account)
            .await
            .map(drop)],
        Operation::WatchInbox => vec![handle
            .watch_inbox(ids.account, crate::watch::WatchControl::new(|_| {}).0)
            .await
            .map(drop)],
        Operation::SyncFolder => vec![handle.sync_folder(ids.folder).await.map(drop)],
        Operation::ListConversations => vec![handle
            .list_conversations(ids.folder, Paging::first(10))
            .await
            .map(drop)],
        Operation::Search => vec![
            handle
                .search(SearchQuery {
                    account: Some(ids.account),
                    ..SearchQuery::new("Plan")
                })
                .await
                .map(drop),
            handle
                .search(SearchQuery {
                    folder: Some(ids.folder),
                    ..SearchQuery::new("Plan")
                })
                .await
                .map(drop),
            // A folder of another account than the one given.
            handle
                .search(SearchQuery {
                    account: Some(own),
                    folder: Some(ids.folder),
                    ..SearchQuery::new("Plan")
                })
                .await
                .map(drop),
            // Another owner's folder in the folder filter (with or without
            // words).
            handle
                .search(SearchQuery {
                    filters: crate::model::SearchFilters {
                        folders: vec![ids.folder],
                        ..crate::model::SearchFilters::default()
                    },
                    ..SearchQuery::new("Plan")
                })
                .await
                .map(drop),
            handle
                .search(SearchQuery {
                    filters: crate::model::SearchFilters {
                        folders: vec![ids.folder],
                        ..crate::model::SearchFilters::default()
                    },
                    ..SearchQuery::new("")
                })
                .await
                .map(drop),
        ],
        Operation::SearchServer => vec![
            handle
                .search_server(crate::model::ServerSearch::new(ids.account, "Plan"))
                .await
                .map(drop),
            // Another owner's folder (or none) on the caller's own account.
            handle
                .search_server(crate::model::ServerSearch {
                    folder: Some(ids.folder),
                    ..crate::model::ServerSearch::new(own, "Plan")
                })
                .await
                .map(drop),
        ],
        // Another owner's folder: not found before anything is contacted.
        Operation::OpenServerHit => vec![handle.open_server_hit(ids.folder, 1, 1).await.map(drop)],
        Operation::Conversation => vec![handle.conversation(ids.conversation).await.map(drop)],
        Operation::Message => vec![
            handle.message(ids.message).await.map(drop),
            handle.message(ids.cached).await.map(drop),
        ],
        Operation::FetchBody => vec![
            // The cached body (store only) and one that would be downloaded.
            handle.fetch_body(ids.cached).await.map(drop),
            handle.fetch_body(ids.message).await.map(drop),
        ],
        Operation::FetchAttachment => vec![
            // From the cached body (store only) and from one that would be downloaded.
            handle.fetch_attachment(ids.cached, 0).await.map(drop),
            handle.fetch_attachment(ids.message, 0).await.map(drop),
        ],
        Operation::AttachmentsArchive => vec![
            handle.attachments_archive(ids.cached).await.map(drop),
            handle.attachments_archive(ids.message).await.map(drop),
        ],
        Operation::HtmlStatus => vec![
            handle.html_status(ids.cached).await.map(drop),
            handle.html_status(ids.message).await.map(drop),
        ],
        Operation::RenderHtml => vec![
            // From the cached body (store only) and from one that would be downloaded.
            handle.render_html(ids.cached).await.map(drop),
            handle.render_html(ids.message).await.map(drop),
        ],
        // Another owner's message: not found before anything is fetched.
        Operation::LoadRemoteImages => vec![
            handle.load_remote_images(ids.cached).await.map(drop),
            handle.load_remote_images(ids.message).await.map(drop),
        ],
        Operation::RenderHtmlWithImages => vec![
            handle.render_html_with_images(ids.cached).await.map(drop),
            handle.render_html_with_images(ids.message).await.map(drop),
        ],
        // Another owner's account: not found before any connection.
        Operation::ReadFilters => vec![handle.filters(ids.account).await.map(drop)],
        Operation::SaveFilters => vec![handle
            .save_filters(
                ids.account,
                crate::filters::FiltersSave {
                    version: "none".into(),
                    rules: Vec::new(),
                },
            )
            .await
            .map(drop)],
        Operation::ReadVacation => vec![handle.vacation(ids.account).await.map(drop)],
        Operation::SaveVacation => vec![handle
            .save_vacation(
                ids.account,
                crate::vacation::VacationSave {
                    version: "none".into(),
                    time_zone: None,
                    vacation: crate::sieve::VacationInput {
                        enabled: true,
                        first_day: None,
                        last_day: None,
                        subject: "Away".into(),
                        message: "Away.".into(),
                        days: 7,
                        addresses: Vec::new(),
                    },
                },
            )
            .await
            .map(drop)],
        // Another owner's account: not found before any folder is looked at.
        Operation::ApplyFilterRule => {
            let rule = crate::sieve::Rule {
                id: "r1".into(),
                name: "Plan".into(),
                enabled: true,
                match_kind: crate::sieve::MatchKind::All,
                conditions: vec![crate::sieve::Condition::Subject {
                    op: crate::sieve::TextOp::Contains,
                    value: "Plan".into(),
                }],
                actions: vec![crate::sieve::Action::MarkRead],
                stop: false,
            };
            let mut out = Vec::new();
            for mode in [
                crate::filter_apply::ApplyMode::Count,
                crate::filter_apply::ApplyMode::Apply,
            ] {
                out.push(
                    handle
                        .apply_filter_rule(ids.account, rule.clone(), mode)
                        .await
                        .map(drop),
                );
            }
            out
        }
        Operation::SetFilterServer => vec![
            handle
                .set_filter_server(
                    ids.account,
                    Some(crate::config::FilterServer::new("sieve.example.org", 4190)),
                )
                .await
                .map(drop),
            handle.set_filter_server(ids.account, None).await.map(drop),
        ],
        Operation::DiscoverDav => vec![handle
            .discover_dav(ids.account, crate::dav::DavKind::Calendar)
            .await
            .map(drop)],
        Operation::DavCollections => vec![handle
            .dav_collections(ids.account, crate::dav::DavKind::Calendar)
            .await
            .map(drop)],
        Operation::SetDavCollectionShown => vec![handle
            .set_dav_collection_shown(ids.dav_collection, false)
            .await
            .map(drop)],
        Operation::SyncDavCollection => vec![handle
            .sync_dav_collection(ids.dav_collection)
            .await
            .map(drop)],
        Operation::DavItems => vec![handle
            .dav_items(ids.dav_collection, Paging::first(10))
            .await
            .map(drop)],
        Operation::SyncContacts => vec![handle
            .sync_contacts(ids.account, Duration::from_millis(10))
            .await
            .map(drop)],
        Operation::ContactsSyncOf => vec![handle.contacts_sync(ids.account).await.map(drop)],
        Operation::SyncContactsInBackground => vec![handle
            .sync_contacts_in_background(ids.account)
            .await
            .map(drop)],
        Operation::Contacts => vec![
            handle
                .contacts(crate::contacts::ContactQuery {
                    show: crate::contacts::ContactShow::All,
                    account: Some(ids.account),
                    book: None,
                    text: String::new(),
                    sort: crate::contacts::ContactSort::FirstName,
                    offset: 0,
                    limit: 10,
                })
                .await
                .map(drop),
            handle
                .contacts(crate::contacts::ContactQuery {
                    show: crate::contacts::ContactShow::All,
                    account: None,
                    book: Some(ids.address_book),
                    text: String::new(),
                    sort: crate::contacts::ContactSort::FirstName,
                    offset: 0,
                    limit: 10,
                })
                .await
                .map(drop),
        ],
        Operation::Contact => vec![handle.contact(ids.contact).await.map(drop)],
        Operation::ContactRecipients => {
            vec![handle.contact_recipients(vec![ids.contact]).await.map(drop)]
        }
        // Writes: the id is checked before the fields, the book or a server.
        Operation::CheckAddressBook => vec![handle.check_address_book(ids.address_book).await],
        Operation::CheckContact => vec![handle.check_contact(ids.contact).await],
        Operation::CreateContact => vec![
            handle
                .create_contact(ids.address_book, contact_fields())
                .await
                .map(drop),
            // A calendar is not an address book.
            handle
                .create_contact(ids.dav_collection, contact_fields())
                .await
                .map(drop),
        ],
        Operation::UpdateContact => vec![handle
            .update_contact(
                ids.contact,
                "\"any\"".to_owned(),
                contact_fields(),
                contact_fields(),
            )
            .await
            .map(drop)],
        Operation::DeleteContacts => {
            vec![handle.delete_contacts(vec![ids.contact]).await.map(drop)]
        }
        Operation::CopyContact => vec![handle
            .copy_contact(ids.contact, ids.address_book)
            .await
            .map(drop)],
        Operation::RestoreContacts => {
            vec![handle.restore_contacts(vec![ids.deleted]).await.map(drop)]
        }
        Operation::ExportContacts => vec![
            handle
                .export_contacts(crate::contacts::ExportTarget::Contacts(vec![ids.contact]))
                .await
                .map(drop),
            handle
                .export_contacts(crate::contacts::ExportTarget::Book(ids.address_book))
                .await
                .map(drop),
        ],
        Operation::CreateList => vec![
            handle
                .create_list(ids.address_book, "Team".to_owned(), Vec::new())
                .await
                .map(drop),
            // Another owner's contact as a member of one's own list.
            handle
                .create_list(
                    ids.dav_collection,
                    "Team".to_owned(),
                    vec![crate::contacts::lists::NewMember::Contact(ids.contact)],
                )
                .await
                .map(drop),
        ],
        Operation::UpdateList => vec![handle
            .update_list(
                ids.contact,
                Some("\"any\"".to_owned()),
                Some("Team".to_owned()),
                Vec::new(),
                Vec::new(),
            )
            .await
            .map(drop)],
        Operation::UndoListChange => {
            vec![handle.undo_list_change(ids.list_undo).await.map(drop)]
        }
        Operation::CopyList => vec![handle
            .copy_list(ids.contact, ids.address_book)
            .await
            .map(drop)],
        Operation::ContactLists => vec![handle.contact_lists(ids.contact).await.map(drop)],
        Operation::ContactDuplicates => vec![
            handle
                .contact_duplicates(ids.account, false, None)
                .await
                .map(drop),
            handle
                .contact_duplicates(ids.account, true, Some(ids.contact))
                .await
                .map(drop),
        ],
        Operation::HideDuplicates => {
            let other = crate::model::DavItemId(ids.contact.0 + 100_000);
            vec![
                handle
                    .hide_duplicates(vec![ids.contact, other], true)
                    .await
                    .map(drop),
                handle
                    .hide_duplicates(vec![ids.contact, other], false)
                    .await
                    .map(drop),
            ]
        }
        Operation::MergePreview => vec![handle
            .merge_preview(vec![
                ids.contact,
                crate::model::DavItemId(ids.contact.0 + 100_000),
            ])
            .await
            .map(drop)],
        Operation::MergeContacts => vec![handle
            .merge_contacts(crate::contacts::merge::MergeRequest {
                keep: ids.contact,
                others: vec![crate::model::DavItemId(ids.contact.0 + 100_000)],
                revisions: Vec::new(),
                choices: crate::contacts::merge::MergeChoices::default(),
                copy_only: false,
            })
            .await
            .map(drop)],
        Operation::FinishMerge => vec![handle.finish_merge(ids.deleted).await.map(drop)],
        Operation::UndoMerge => vec![handle.undo_merge(ids.deleted).await.map(drop)],
        Operation::SyncCalendars => vec![handle
            .sync_calendars(ids.account, Duration::from_millis(10))
            .await
            .map(drop)],
        Operation::CalendarSyncOf => vec![handle.calendar_sync(ids.account).await.map(drop)],
        Operation::SyncCalendarsInBackground => vec![handle
            .sync_calendars_in_background(ids.account)
            .await
            .map(drop)],
        Operation::SetCalendarShown => vec![handle
            .set_calendar_shown(ids.dav_collection, false)
            .await
            .map(drop)],
        Operation::CalendarEvent => vec![handle.calendar_event(ids.event).await.map(drop)],
        Operation::CheckCalendar => vec![handle.check_calendar(ids.dav_collection).await.map(drop)],
        Operation::CalendarFreeBusy => vec![handle
            .calendar_free_busy(crate::calendar::freebusy::FreeBusyQuery {
                calendar: ids.dav_collection,
                people: vec!["lee@example.com".into()],
                from: 0,
                to: 3_600,
            })
            .await
            .map(drop)],
        Operation::CheckCalendarEvent => {
            vec![handle.check_calendar_event(ids.event).await.map(drop)]
        }
        Operation::CalendarEventEditor => vec![
            handle
                .calendar_event_editor(ids.event, None)
                .await
                .map(drop),
            handle
                .calendar_event_editor(ids.event, Some(0))
                .await
                .map(drop),
        ],
        Operation::CreateCalendarEvent => vec![
            handle
                .create_calendar_event(
                    ids.dav_collection,
                    event_fields(),
                    crate::calendar::meeting::SendGate::unlimited(),
                )
                .await
                .map(drop),
            // An address book is not a calendar.
            handle
                .create_calendar_event(
                    ids.address_book,
                    event_fields(),
                    crate::calendar::meeting::SendGate::unlimited(),
                )
                .await
                .map(drop),
        ],
        Operation::UpdateCalendarEvent => vec![handle
            .update_calendar_event(
                ids.event,
                None,
                "\"any\"".to_owned(),
                event_fields(),
                event_fields(),
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .map(drop)],
        Operation::TransferCalendarEvent => vec![
            handle
                .transfer_calendar_event(
                    ids.event,
                    ids.dav_collection,
                    crate::calendar::transfer::TransferMode::Move,
                    Some("\"any\"".to_owned()),
                )
                .await
                .map(drop),
            handle
                .transfer_calendar_event(
                    ids.event,
                    ids.dav_collection,
                    crate::calendar::transfer::TransferMode::Copy,
                    None,
                )
                .await
                .map(drop),
        ],
        Operation::SplitCalendarSeries => vec![handle
            .split_calendar_series(
                ids.event,
                0,
                "\"any\"".to_owned(),
                event_fields(),
                event_fields(),
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .map(drop)],
        Operation::DeleteCalendarEvent => vec![
            handle
                .delete_calendar_event(
                    ids.event,
                    None,
                    true,
                    "\"any\"".to_owned(),
                    true,
                    crate::calendar::meeting::SendGate::unlimited(),
                )
                .await
                .map(drop),
            handle
                .delete_calendar_event(
                    ids.event,
                    Some(0),
                    false,
                    "\"any\"".to_owned(),
                    true,
                    crate::calendar::meeting::SendGate::unlimited(),
                )
                .await
                .map(drop),
        ],
        Operation::AnswerCalendarEvent => vec![handle
            .answer_calendar_event(
                ids.event,
                crate::calendar::PartStat::Accepted,
                "\"any\"".to_owned(),
                true,
                false,
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .map(drop)],
        Operation::MessageInvitation => {
            vec![handle.message_invitation(ids.message, None).await.map(drop)]
        }
        Operation::AnswerInvitation => vec![handle
            .answer_invitation(
                ids.message,
                crate::calendar::meeting::InvitationAnswer {
                    answer: crate::calendar::PartStat::Accepted,
                    send_reply: true,
                    comment: String::new(),
                    calendar: Some(ids.dav_collection),
                    revision: None,
                    answer_as_self: true,
                },
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .map(drop)],
        // The other owner's message, then the other owner's calendar with
        // this owner's message: neither is found.
        Operation::AddInvitationToCalendar => {
            let mut out = vec![handle
                .add_invitation_to_calendar(ids.message, ids.dav_collection)
                .await
                .map(drop)];
            // Where the caller has a message of its own (the cross-owner test).
            if let Some(mine) = own_message(handle, own).await {
                out.push(
                    handle
                        .add_invitation_to_calendar(mine, ids.dav_collection)
                        .await
                        .map(drop),
                );
            }
            out
        }
        Operation::UpdateFromInvitation => vec![handle
            .update_from_invitation(ids.message, "\"any\"".to_owned(), true)
            .await
            .map(drop)],
        Operation::RemoveFromInvitation => vec![handle
            .remove_from_invitation(ids.message, "\"any\"".to_owned(), true)
            .await
            .map(drop)],
        // Another owner's move id (any id not the owner's): not found.
        Operation::SubscribeCalendar => vec![handle
            .subscribe_calendar(
                ids.account,
                "https://calendar.example.org/a.ics".to_owned(),
                None,
                crate::calendar::subscribe::Refresh::Daily,
            )
            .await
            .map(drop)],
        // A real subscription of the other owner (and a calendar of theirs
        // that is not one), never a made-up id only.
        Operation::RefreshCalendarSubscription => vec![
            handle
                .refresh_calendar_subscription(ids.subscription)
                .await
                .map(drop),
            handle
                .refresh_calendar_subscription(ids.dav_collection)
                .await
                .map(drop),
        ],
        Operation::UpdateCalendarSubscription => vec![
            handle
                .update_calendar_subscription(ids.subscription, Some("Mine".to_owned()), None)
                .await
                .map(drop),
            handle
                .update_calendar_subscription(ids.removed_subscription, None, None)
                .await
                .map(drop),
        ],
        Operation::RemoveCalendarSubscription => vec![
            handle.remove_calendar_subscription(ids.subscription).await,
            handle
                .remove_calendar_subscription(ids.dav_collection)
                .await,
        ],
        Operation::RestoreCalendarSubscription => vec![
            handle
                .restore_calendar_subscription(ids.removed_subscription)
                .await
                .map(drop),
            handle
                .restore_calendar_subscription(ids.subscription)
                .await
                .map(drop),
        ],
        Operation::ReadCalendarFile => vec![handle
            .read_calendar_file(
                "a.ics".to_owned(),
                b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:x\r\nDTSTART:20260101T100000Z\r\n\
                  END:VEVENT\r\nEND:VCALENDAR\r\n"
                    .to_vec(),
                ids.dav_collection,
            )
            .await
            .map(drop)],
        Operation::ExportCalendar => vec![
            handle
                .export_calendar(ids.dav_collection, None)
                .await
                .map(drop),
            // Another person's subscription is not found, never "refused".
            handle
                .export_calendar(ids.subscription, None)
                .await
                .map(drop),
            handle
                .export_calendar(
                    ids.dav_collection,
                    Some(crate::calendar::export::ExportDates {
                        from: "2026-01-01".into(),
                        to: "2026-12-31".into(),
                        time_zone: "UTC".into(),
                    }),
                )
                .await
                .map(drop),
        ],
        Operation::PreviewCalendarImport => vec![handle
            .preview_calendar_import("token".to_owned(), ids.dav_collection)
            .await
            .map(drop)],
        Operation::ImportCalendarEvents => vec![handle
            .import_calendar_events("token".to_owned(), ids.dav_collection, vec!["x".to_owned()])
            .await
            .map(drop)],
        Operation::ResolveCalendarTransfer => vec![handle
            .resolve_calendar_transfer(
                ids.deleted_event,
                crate::calendar::transfer::TransferChoice::KeepBoth,
            )
            .await
            .map(drop)],
        Operation::RestoreCalendarEvents => vec![handle
            .restore_calendar_events(
                vec![ids.deleted_event],
                true,
                crate::calendar::meeting::SendGate::unlimited(),
            )
            .await
            .map(drop)],
        Operation::SetReminderState => vec![handle
            .set_reminder_state(
                ids.event,
                0,
                crate::calendar::write::ReminderAction::Dismiss,
            )
            .await
            .map(drop)],
        Operation::SendMessage => vec![
            handle
                .send_message(ids.account, draft(None), None)
                .await
                .map(drop),
            handle
                .send_message(ids.account, draft(None), key())
                .await
                .map(drop),
            // Threading: a reply from the caller's own account to the message.
            handle
                .send_message(own, draft(Some(DraftLink::Reply(ids.message))), None)
                .await
                .map(drop),
            handle
                .send_message(own, draft(Some(DraftLink::Forward(ids.cached))), key())
                .await
                .map(drop),
            // A send that continues another owner's message as its draft.
            handle
                .send_message(
                    own,
                    Draft {
                        saved_copy: Some(ids.message),
                        ..draft(None)
                    },
                    None,
                )
                .await
                .map(drop),
            handle
                .send_message(
                    own,
                    Draft {
                        saved_copy: Some(ids.cached),
                        kept_attachments: vec![0],
                        ..draft(None)
                    },
                    None,
                )
                .await
                .map(drop),
        ],
        Operation::DraftsFolderOf => vec![handle.drafts_folder(ids.account).await.map(drop)],
        Operation::SetDraftsFolder => vec![
            handle
                .set_drafts_folder(ids.account, crate::DraftsFolderChoice::Create)
                .await
                .map(drop),
            handle
                .set_drafts_folder(ids.account, crate::DraftsFolderChoice::Choose(ids.folder))
                .await
                .map(drop),
            // The caller's own account with another owner's folder.
            handle
                .set_drafts_folder(own, crate::DraftsFolderChoice::Choose(ids.folder))
                .await
                .map(drop),
        ],
        Operation::SaveDraft => vec![
            handle
                .save_draft(ids.account, None, draft(None), false)
                .await
                .map(drop),
            // From the caller's own account: another owner's message as the
            // saved copy (with its files kept), as the original of a reply or
            // of a forward's files.
            handle
                .save_draft(
                    own,
                    None,
                    Draft {
                        saved_copy: Some(ids.cached),
                        kept_attachments: vec![0],
                        ..draft(None)
                    },
                    true,
                )
                .await
                .map(drop),
            handle
                .save_draft(
                    own,
                    None,
                    Draft {
                        saved_copy: Some(ids.message),
                        kept_attachments: vec![0],
                        ..draft(None)
                    },
                    false,
                )
                .await
                .map(drop),
            // Another owner's message as the saved copy, no files kept: like
            // a copy that is gone, it is no predecessor. Nothing of it is
            // touched; the draft is saved in the caller's own Drafts folder
            // with the note a missing one gets (or refused like one).
            handle
                .save_draft(
                    own,
                    None,
                    Draft {
                        saved_copy: Some(ids.message),
                        ..draft(None)
                    },
                    false,
                )
                .await
                .and_then(|saved| {
                    if saved.note == Some(crate::DraftNote::RemovedElsewhere)
                        && saved.old_copy == crate::OldCopy::None
                    {
                        Err(MailError::new(
                            ErrorCode::NotFound,
                            "treated as a missing saved copy",
                        ))
                    } else {
                        Ok(())
                    }
                })
                .map_err(|e| {
                    if e.code == ErrorCode::NotFound {
                        e
                    } else {
                        // No Drafts folder, or no server: the same for a
                        // foreign and a missing id.
                        MailError::new(ErrorCode::NotFound, "treated as a missing saved copy")
                    }
                }),
            handle
                .save_draft(own, None, draft(Some(DraftLink::Reply(ids.message))), false)
                .await
                .map(drop),
            handle
                .save_draft(
                    own,
                    None,
                    Draft {
                        forward_attachments: vec![0],
                        ..draft(Some(DraftLink::Forward(ids.cached)))
                    },
                    false,
                )
                .await
                .map(drop),
        ],
        Operation::OpenDraft => vec![
            handle.open_draft(ids.message).await.map(drop),
            handle.open_draft(ids.cached).await.map(drop),
        ],
        Operation::ChooseDraftCopy => {
            let choice = |mine, other, keep| crate::DraftChoice {
                mine,
                draft_id: "0123456789abcdef0123456789abcdef".into(),
                other,
                keep,
            };
            vec![
                handle
                    .choose_draft_copy(choice(ids.message, ids.cached, crate::DraftKeep::Mine))
                    .await
                    .map(drop),
                handle
                    .choose_draft_copy(choice(ids.cached, ids.message, crate::DraftKeep::Other))
                    .await
                    .map(drop),
            ]
        }
        Operation::SaveDraftToSent => vec![
            handle
                .save_draft_to_sent(ids.message, IdempotencyKey::new("probe-2").unwrap())
                .await
                .map(drop),
            handle
                .save_draft_to_sent(ids.cached, IdempotencyKey::new("probe-3").unwrap())
                .await
                .map(drop),
        ],
        Operation::SendKeyRecorded => vec![handle
            .send_key_recorded(ids.account, IdempotencyKey::new("probe-1").unwrap())
            .await
            .map(drop)],
        Operation::SetFlags => {
            let mut out = Vec::new();
            for selection in selections(handle, own, ids).await {
                out.push(handle.set_flags(selection, read()).await.map(drop));
            }
            out
        }
        Operation::SetKeyword => {
            let mut out = Vec::new();
            for selection in selections(handle, own, ids).await {
                for add in [true, false] {
                    let change = crate::tags::KeywordChange {
                        keyword: crate::tags::Keyword::new("finance").unwrap(),
                        add,
                    };
                    out.push(
                        handle
                            .set_keyword(selection.clone(), change)
                            .await
                            .map(drop),
                    );
                }
            }
            out
        }
        Operation::KeywordRulesOf => vec![handle.keyword_rules(ids.folder).await.map(drop)],
        Operation::MarkReadOnOpen => vec![
            handle
                .mark_read_on_open(ids.folder, ids.conversation)
                .await
                .map(drop),
            handle
                .mark_read_on_open(own_inbox(handle, own).await, ids.conversation)
                .await
                .map(drop),
        ],
        Operation::MoveMessages => {
            let mut out = Vec::new();
            for selection in selections(handle, own, ids).await {
                for target in [MoveTarget::Folder(ids.folder), MoveTarget::Trash] {
                    out.push(
                        handle
                            .move_messages(selection.clone(), target)
                            .await
                            .map(drop),
                    );
                }
            }
            out
        }
        Operation::Archive => {
            let mut out = Vec::new();
            for selection in selections(handle, own, ids).await {
                out.push(handle.archive(selection).await.map(drop));
            }
            out
        }
        Operation::MoveToTrash => {
            let mut out = Vec::new();
            for selection in selections(handle, own, ids).await {
                out.push(handle.move_to_trash(selection).await.map(drop));
            }
            out
        }
        Operation::MarkJunk => {
            let mut out = Vec::new();
            for selection in selections(handle, own, ids).await {
                out.push(handle.mark_junk(selection).await.map(drop));
            }
            out
        }
        // The caller's own Inbox is refused as "not the Junk folder" before any
        // message is looked up: only the folder id itself is tried here.
        Operation::MarkNotJunk => vec![handle
            .mark_not_junk(ActionSelection {
                folder: ids.folder,
                messages: vec![ids.message],
                conversations: Vec::new(),
            })
            .await
            .map(drop)],
    }
}

/// Stores one calendar for `account` of `owner` (as a discovery on the
/// fakes' host would), returning its id.
/// An event of Alice's that nobody else may see (in [`seed_calendar`]).
const SECRET_EVENT: &[u8] = b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:secret\r\nDTSTART:20250106T100000Z\r\nDTEND:20250106T110000Z\r\nSUMMARY:Secret Board Meeting\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

/// Stores one calendar for `account` of `owner` with one event (the Secret
/// Board Meeting, 6 January 2025 10:00 UTC), returning their ids.
/// A subscribed calendar of `account` of `owner`, and one removed (made in
/// the store: nothing is fetched).
async fn seed_subscriptions(
    engine: &Engine,
    owner: &OwnerId,
    account: AccountId,
) -> (DavCollectionId, DavCollectionId) {
    let owner = owner.clone();
    engine
        .db_for_tests()
        .call(move |s| {
            let mut made = Vec::new();
            for token in ["seeded-shown", "seeded-removed"] {
                let id = s
                    .create_subscription(
                        &owner,
                        &crate::store::NewSubscription {
                            account,
                            host: "127.0.0.1",
                            name: "Feed",
                            address: "v1.sealed",
                            feed_host: "feed.example.org",
                            refresh: crate::calendar::subscribe::Refresh::Daily,
                            token,
                        },
                    )?
                    .unwrap();
                made.push(id);
            }
            assert!(s.remove_subscription(&owner, made[1])?);
            Ok((made[0], made[1]))
        })
        .await
        .unwrap()
}

async fn seed_calendar_event(
    engine: &Engine,
    owner: &OwnerId,
    account: AccountId,
) -> (DavCollectionId, crate::model::CalendarEventId) {
    let owner = owner.clone();
    engine
        .db_for_tests()
        .call(move |s| {
            let found = crate::dav::discover::FoundCollection::for_tests(
                "/dav/cal/home/",
                "/dav/cal/home/work/",
            );
            let calendar = s
                .replace_dav_collections(
                    &owner,
                    account,
                    crate::dav::DavKind::Calendar,
                    "127.0.0.1",
                    &[found],
                    crate::store::Cap {
                        items: u64::MAX,
                        bytes: u64::MAX,
                    },
                )?
                .unwrap()[0]
                .id;
            let limits = EngineLimits::default();
            let caps = crate::store::DavCaps::new(
                crate::store::Cap {
                    items: limits.max_dav_items_per_account,
                    bytes: limits.max_dav_bytes_per_account,
                },
                crate::store::Cap {
                    items: limits.max_dav_items_per_owner,
                    bytes: limits.max_dav_bytes_per_owner,
                },
            );
            s.store_dav_items(
                &owner,
                account,
                calendar,
                "127.0.0.1",
                &[crate::store::NewItem {
                    href: "/dav/cal/home/work/secret.ics",
                    key: "/dav/cal/home/work/secret.ics",
                    etag: None,
                    raw: SECRET_EVENT,
                    index: &crate::store::ItemIndex::of(
                        crate::dav::DavKind::Calendar,
                        SECRET_EVENT,
                    ),
                }],
                caps,
            )?;
            let visible = [crate::store::Visible {
                account,
                host: "127.0.0.1".to_owned(),
            }];
            let event = s
                .calendar_range(&owner, &visible, i64::MIN / 2, i64::MAX / 2, 10, 1 << 20)?
                .rows[0]
                .id;
            Ok((calendar, event))
        })
        .await
        .unwrap()
}

const CAROL_CARD: &[u8] =
    b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Carol Secret\r\nEMAIL:carol@example.net\r\nEND:VCARD\r\n";

/// Stores one address book for `account` of `owner` with one contact
/// (Carol, carol@example.net), returning their ids.
async fn seed_contact(
    engine: &Engine,
    owner: &OwnerId,
    account: AccountId,
) -> (DavCollectionId, crate::model::DavItemId) {
    let owner = owner.clone();
    engine
        .db_for_tests()
        .call(move |s| {
            let found = crate::dav::discover::FoundCollection::for_tests(
                "/dav/card/home/",
                "/dav/card/home/personal/",
            );
            let book = s
                .replace_dav_collections(
                    &owner,
                    account,
                    crate::dav::DavKind::Contacts,
                    "127.0.0.1",
                    &[found],
                    crate::store::Cap {
                        items: u64::MAX,
                        bytes: u64::MAX,
                    },
                )?
                .unwrap()[0]
                .id;
            let limits = EngineLimits::default();
            let caps = crate::store::DavCaps::new(
                crate::store::Cap {
                    items: limits.max_dav_items_per_account,
                    bytes: limits.max_dav_bytes_per_account,
                },
                crate::store::Cap {
                    items: limits.max_dav_items_per_owner,
                    bytes: limits.max_dav_bytes_per_owner,
                },
            );
            s.store_dav_items(
                &owner,
                account,
                book,
                "127.0.0.1",
                &[crate::store::NewItem {
                    href: "/dav/card/home/personal/carol.vcf",
                    key: "/dav/card/home/personal/carol.vcf",
                    etag: None,
                    raw: CAROL_CARD,
                    index: &crate::store::ItemIndex::of(crate::dav::DavKind::Contacts, CAROL_CARD),
                }],
                caps,
            )?;
            let item = s.dav_items(&owner, book, Paging::first(1))?[0].id;
            Ok((book, item))
        })
        .await
        .unwrap()
}

const DAN_CARD: &[u8] =
    b"BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Dan Deleted\r\nEMAIL:dan@example.net\r\nEND:VCARD\r\n";

/// Stores Dan in `book` of `account` of `owner` and moves him to Recently
/// Deleted (as a delete on the server would), returning the copy's id.
/// A copy of `event` under Recently Deleted events of `owner`.
async fn seed_deleted_event(
    engine: &Engine,
    owner: &OwnerId,
    account: AccountId,
    event: crate::model::CalendarEventId,
) -> i64 {
    let owner = owner.clone();
    engine
        .db_for_tests()
        .call(move |s| {
            let visible = [crate::store::Visible {
                account,
                host: "127.0.0.1".to_owned(),
            }];
            let e = s
                .writable_calendar_event(&owner, &visible, event)?
                .expect("the seeded event");
            let facts = crate::store::DeletedEventFacts {
                summary: "Secret".to_owned(),
                start: 0,
                all_day: false,
                start_date: None,
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
            match s.keep_deleted_event(&owner, &e, &facts, now)? {
                crate::store::KeptCopy::Kept(id) => Ok(id),
                other => panic!("not kept: {other:?}"),
            }
        })
        .await
        .unwrap()
}

/// Fields of a valid new event.
fn event_fields() -> crate::calendar::edit::EventFields {
    crate::calendar::edit::EventFields {
        summary: "Planning".to_owned(),
        start_date: "2026-11-25".to_owned(),
        start_time: "10:00".to_owned(),
        end_date: "2026-11-25".to_owned(),
        end_time: "11:00".to_owned(),
        start_zone: Some("Europe/Berlin".to_owned()),
        end_zone: Some("Europe/Berlin".to_owned()),
        ..crate::calendar::edit::EventFields::default()
    }
}

async fn seed_deleted(
    engine: &Engine,
    owner: &OwnerId,
    account: AccountId,
    book: DavCollectionId,
) -> i64 {
    let owner = owner.clone();
    engine
        .db_for_tests()
        .call(move |s| {
            let limits = EngineLimits::default();
            let caps = crate::store::DavCaps::new(
                crate::store::Cap {
                    items: limits.max_dav_items_per_account,
                    bytes: limits.max_dav_bytes_per_account,
                },
                crate::store::Cap {
                    items: limits.max_dav_items_per_owner,
                    bytes: limits.max_dav_bytes_per_owner,
                },
            );
            s.store_dav_items(
                &owner,
                account,
                book,
                "127.0.0.1",
                &[crate::store::NewItem {
                    href: "/dav/card/home/personal/dan.vcf",
                    key: "/dav/card/home/personal/dan.vcf",
                    etag: Some("\"dan-1\""),
                    raw: DAN_CARD,
                    index: &crate::store::ItemIndex::of(crate::dav::DavKind::Contacts, DAN_CARD),
                }],
                caps,
            )?;
            let visible = [crate::store::Visible {
                account,
                host: "127.0.0.1".to_owned(),
            }];
            let dan = s
                .dav_items(&owner, book, Paging::first(10))?
                .into_iter()
                .find(|i| i.href.ends_with("dan.vcf"))
                .unwrap()
                .id;
            let writable = s.writable_contact(&owner, &visible, dan)?.unwrap();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let now = i64::try_from(now).unwrap();
            Ok(s.move_to_deleted(&owner, &writable, now)?.unwrap())
        })
        .await
        .unwrap()
}

/// A list change of `owner` kept for Undo (a real row: another owner asking
/// for it must be refused for being someone else's, not for being missing).
async fn seed_list_undo(
    engine: &Engine,
    owner: &OwnerId,
    account: AccountId,
    contact: crate::model::DavItemId,
) -> i64 {
    let owner = owner.clone();
    engine
        .db_for_tests()
        .call(move |s| {
            let visible = [crate::store::Visible {
                account,
                host: "127.0.0.1".to_owned(),
            }];
            let writable = s.writable_contact(&owner, &visible, contact)?.unwrap();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let now = i64::try_from(now).unwrap();
            let id = s
                .keep_list_undo(&owner, &writable, "\"made-1\"", now)?
                .unwrap();
            // Its owner can read it back.
            assert!(s.list_undo(&owner, &visible, id, now)?.is_some());
            Ok(id)
        })
        .await
        .unwrap()
}

fn read() -> FlagChange {
    FlagChange {
        seen: Some(true),
        flagged: None,
    }
}

/// The caller's own Inbox.
async fn own_inbox(handle: &OwnerHandle, own: AccountId) -> FolderId {
    handle
        .list_folders(own)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.role == Some(FolderRole::Inbox))
        .unwrap()
        .id
}

/// A message of the caller's own Inbox, when it has one.
async fn own_message(handle: &OwnerHandle, own: AccountId) -> Option<MessageId> {
    let inbox = own_inbox(handle, own).await;
    let page = handle
        .list_conversations(inbox, Paging::first(10))
        .await
        .unwrap();
    let first = page.items.first()?.id;
    Some(
        handle
            .conversation(first)
            .await
            .unwrap()
            .messages
            .first()
            .unwrap()
            .id,
    )
}

/// Selections naming `ids`: in their own folder, and messages or conversations
/// of `ids` in the caller's own Inbox.
async fn selections(handle: &OwnerHandle, own: AccountId, ids: Ids) -> Vec<ActionSelection> {
    let inbox = own_inbox(handle, own).await;
    vec![
        ActionSelection {
            folder: ids.folder,
            messages: vec![ids.message],
            conversations: Vec::new(),
        },
        ActionSelection {
            folder: inbox,
            messages: vec![ids.cached],
            conversations: Vec::new(),
        },
        ActionSelection {
            folder: inbox,
            messages: Vec::new(),
            conversations: vec![ids.conversation],
        },
    ]
}

/// Every public operation, for every id type, refuses another owner's ids exactly
/// like ids that do not exist, and does nothing to the other owner's data,
/// secrets or servers.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn cross_owner_access_is_refused_for_every_operation() {
    let engine = engine(EngineLimits::default());
    let alice = user(&engine, alice_id(), "alice@example.org").await;
    let bob = user(&engine, bob_id(), "bob@example.org").await;

    alice
        .imap
        .add("INBOX", &Spec::new("a1@example.org", "Plan"));
    alice
        .imap
        .add("INBOX", &Spec::new("a2@example.org", "Other"));
    alice.handle.sync_account(alice.account.id).await.unwrap();
    // A message of Bob's own: used with Alice's ids (own message, another
    // owner's calendar).
    bob.imap.add("INBOX", &Spec::new("b1@example.org", "Bob's"));
    bob.handle.sync_account(bob.account.id).await.unwrap();
    let inbox = alice
        .handle
        .list_folders(alice.account.id)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.role == Some(FolderRole::Inbox))
        .unwrap();
    let page = alice
        .handle
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    let conversation = page.items[0].id;
    let messages: Vec<MessageId> = {
        let mut ids = Vec::new();
        for c in &page.items {
            ids.extend(
                alice
                    .handle
                    .conversation(c.id)
                    .await
                    .unwrap()
                    .messages
                    .iter()
                    .map(|m| m.id),
            );
        }
        ids
    };
    // One body is cached.
    alice.handle.fetch_body(messages[0]).await.unwrap();
    let (address_book, contact) = seed_contact(&engine, &alice_id(), alice.account.id).await;
    let (calendar, event) = seed_calendar_event(&engine, &alice_id(), alice.account.id).await;
    let deleted = seed_deleted(&engine, &alice_id(), alice.account.id, address_book).await;
    let deleted_event = seed_deleted_event(&engine, &alice_id(), alice.account.id, event).await;
    let list_undo = seed_list_undo(&engine, &alice_id(), alice.account.id, contact).await;
    let (subscription, removed_subscription) =
        seed_subscriptions(&engine, &alice_id(), alice.account.id).await;
    let foreign = Ids {
        subscription,
        removed_subscription,
        deleted,
        deleted_event,
        list_undo,
        account: alice.account.id,
        folder: inbox.id,
        conversation,
        cached: messages[0],
        message: messages[1],
        dav_collection: calendar,
        address_book,
        contact,
        event,
    };
    let missing = Ids {
        account: AccountId(9_000),
        folder: FolderId(9_000),
        conversation: ConversationId(9_000),
        cached: MessageId(9_000),
        message: MessageId(9_001),
        dav_collection: DavCollectionId(9_000),
        address_book: DavCollectionId(9_001),
        contact: crate::model::DavItemId(9_000),
        event: crate::model::CalendarEventId(9_000),
        subscription: DavCollectionId(9_002),
        removed_subscription: DavCollectionId(9_003),
        deleted: 9_000,
        deleted_event: 9_000,
        list_undo: 9_000,
    };

    let snapshot = |u: &User| {
        let handle = u.handle.clone();
        let account = u.account.id;
        async move {
            let folders = handle.list_folders(account).await.unwrap();
            let mut conversations = Vec::new();
            for f in &folders {
                conversations.push(
                    handle
                        .list_conversations(f.id, Paging::first(100))
                        .await
                        .unwrap(),
                );
            }
            (handle.accounts().await.unwrap(), folders, conversations)
        }
    };
    let before = snapshot(&alice).await;
    let alice_imap_commands = alice.imap.with(|s| s.commands.len());
    let alice_logins = alice.imap.with(|s| s.logins);
    let bob_smtp_commands = bob.smtp.commands().len();

    let mut covered = Vec::new();
    for &op in Operation::ALL {
        let from_foreign = attempt(&bob.handle, bob.account.id, op, foreign).await;
        let from_missing = attempt(&bob.handle, bob.account.id, op, missing).await;
        assert_eq!(from_foreign.len(), from_missing.len());
        for (i, (f, m)) in from_foreign.iter().zip(&from_missing).enumerate() {
            let f = f.as_ref().expect_err("another owner's id was accepted");
            let m = m.as_ref().expect_err("a missing id was accepted");
            assert_eq!(f.code, ErrorCode::NotFound, "{}[{i}]: {f:?}", op.name());
            assert_eq!(f, m, "{}[{i}]: foreign and missing differ", op.name());
        }
        covered.push(op.name());
    }
    assert_eq!(covered.len(), Operation::ALL.len());

    // Searching everything finds only one's own mail: Alice's "Plan" is hers.
    let found = |page: crate::SearchPage| page.items.len();
    assert_eq!(
        found(alice.handle.search(SearchQuery::new("Plan")).await.unwrap()),
        1
    );
    assert_eq!(
        found(bob.handle.search(SearchQuery::new("Plan")).await.unwrap()),
        0
    );
    assert_eq!(
        found(bob.handle.search(SearchQuery::new("a1")).await.unwrap()),
        0
    );

    // Nothing of Alice's contacts reaches Bob: no book, no completion, no
    // saved name, no search hit; and Alice sees her own.
    let bob_books = bob.handle.address_books().await.unwrap();
    assert!(
        bob_books.iter().all(|a| a.books.is_empty()),
        "{bob_books:?}"
    );
    let all = |text: &str| crate::contacts::ContactQuery {
        show: crate::contacts::ContactShow::All,
        account: None,
        book: None,
        text: text.to_owned(),
        sort: crate::contacts::ContactSort::FirstName,
        offset: 0,
        limit: 10,
    };
    assert_eq!(bob.handle.contacts(all("")).await.unwrap().total, 0);
    assert_eq!(alice.handle.contacts(all("carol")).await.unwrap().total, 1);
    let completion = bob
        .handle
        .complete_addresses("carol".to_owned(), 5)
        .await
        .unwrap();
    assert!(completion.contacts.is_empty() && completion.recent.is_empty());
    let senders = bob
        .handle
        .check_senders(vec![crate::contacts::SenderQuery {
            address: "carol@example.net".to_owned(),
            name: Some("Carol Secret".to_owned()),
        }])
        .await
        .unwrap();
    assert!(senders[0].saved.is_none() && senders[0].name_clash.is_none());
    assert_eq!(bob.handle.forget_recent(None).await.unwrap(), 0);
    // Recently Deleted: Dan is Alice's alone, and still hers after Bob's tries.
    assert_eq!(
        bob.handle.deleted_contacts().await.unwrap(),
        Vec::<crate::contacts::DeletedContact>::new()
    );
    let alice_deleted = alice.handle.deleted_contacts().await.unwrap();
    assert_eq!(alice_deleted.len(), 1);
    assert_eq!(alice_deleted[0].id, deleted);
    // Carol is still Alice's.
    alice.handle.contact(contact).await.unwrap();

    // Nothing of Alice's calendars reaches Bob: no calendar, no event in any
    // range; and Alice sees her own.
    let bob_calendars = bob.handle.calendars().await.unwrap();
    assert!(
        bob_calendars
            .accounts
            .iter()
            .all(|a| a.calendars.is_empty()),
        "{bob_calendars:?}"
    );
    let range = |time_zone: &str| crate::calendar::EventQuery {
        from: 1_735_689_600, // 2025-01-01
        to: 1_735_689_600 + 31 * 86_400,
        time_zone: time_zone.to_owned(),
        show_declined: false,
    };
    assert_eq!(
        bob.handle
            .calendar_events(range("UTC"))
            .await
            .unwrap()
            .occurrences
            .len(),
        0
    );
    // Searching finds none of Alice's events either.
    let search = crate::calendar::search::EventSearch {
        text: "secret board".to_owned(),
        time_zone: "UTC".to_owned(),
        show_declined: true,
    };
    let bob_found = bob.handle.search_calendar_events(search).await.unwrap();
    assert_eq!(bob_found.hits.len(), 0, "{:?}", bob_found.hits);
    let alice_range = alice.handle.calendar_events(range("UTC")).await.unwrap();
    assert_eq!(alice_range.occurrences.len(), 1);
    assert_eq!(alice_range.occurrences[0].summary, "Secret Board Meeting");
    let alice_senders = alice
        .handle
        .check_senders(vec![crate::contacts::SenderQuery {
            address: "CAROL@example.net".to_owned(),
            name: None,
        }])
        .await
        .unwrap();
    assert_eq!(
        alice_senders[0].saved.as_ref().map(|s| s.contact),
        Some(contact)
    );

    // Nothing of Alice's was touched: data, secrets, servers, locks.
    assert_eq!(snapshot(&alice).await, before);
    assert_eq!(alice.imap.with(|s| s.commands.len()), alice_imap_commands);
    assert_eq!(alice.imap.with(|s| s.logins), alice_logins);
    assert!(
        alice.smtp.commands().is_empty(),
        "Alice's SMTP server contacted"
    );
    assert_eq!(
        bob.smtp.commands().len(),
        bob_smtp_commands,
        "nothing was sent for Bob either"
    );
    let secrets = engine.secrets_for_tests();
    let key = |kind| SecretKey::new(alice_id(), alice.account.id, kind);
    assert_eq!(
        secrets
            .get(&key(SecretKind::ImapPassword))
            .unwrap()
            .unwrap()
            .expose(),
        alice.password
    );
    assert!(secrets
        .get(&key(SecretKind::SmtpPassword))
        .unwrap()
        .is_none());
    // Not stored under Bob's name either.
    assert!(secrets
        .get(&SecretKey::new(
            bob_id(),
            alice.account.id,
            SecretKind::SmtpPassword
        ))
        .unwrap()
        .is_none());
    assert_eq!(engine.gate_count_for_tests(), 0);

    // Listings are per owner.
    assert_eq!(
        bob.handle.accounts().await.unwrap(),
        std::slice::from_ref(&bob.account)
    );
    assert_eq!(
        alice.handle.accounts().await.unwrap(),
        std::slice::from_ref(&alice.account)
    );
    // Alice still works.
    alice.handle.sync_account(alice.account.id).await.unwrap();
    alice.handle.fetch_body(messages[1]).await.unwrap();
}

/// The desktop app's tag list (D5) is per owner: another owner's tag id is
/// refused exactly like a missing one, nothing of it is changed, and a
/// keyword only on another owner's mail cannot be adopted.
#[tokio::test]
async fn another_owners_tags_are_refused_like_missing_ones() {
    use crate::tags::{Keyword, TagColor, TagRefusal};
    let engine = engine(EngineLimits::default());
    let alice = user(&engine, alice_id(), "alice@example.org").await;
    let bob = user(&engine, bob_id(), "bob@example.org").await;
    alice
        .imap
        .add("INBOX", &Spec::new("a1@example.org", "Plan"));
    alice.handle.sync_account(alice.account.id).await.unwrap();
    let inbox = own_inbox(&alice.handle, alice.account.id).await;
    let plan = own_message(&alice.handle, alice.account.id).await.unwrap();
    alice
        .handle
        .set_keyword(
            ActionSelection {
                folder: inbox,
                messages: vec![plan],
                conversations: Vec::new(),
            },
            crate::tags::KeywordChange {
                keyword: Keyword::new("project_harbor").unwrap(),
                add: true,
            },
        )
        .await
        .unwrap();

    let hers = alice
        .handle
        .create_tag("Secret".into(), None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(hers.keyword, "secret");
    assert_eq!(alice.handle.tag_list().await.unwrap(), vec![hers.clone()]);

    let other = &bob.handle;
    assert_eq!(other.tag_list().await.unwrap(), Vec::new());
    for id in [hers.id, 9_000] {
        assert_eq!(other.tag(id).await.unwrap(), None);
        assert_eq!(
            other
                .change_tag(id, Some("Mine".into()), Some(TagColor::Pink))
                .await
                .unwrap(),
            Err(TagRefusal::NotFound)
        );
        assert_eq!(
            other.remove_tag(id).await.unwrap(),
            Err(TagRefusal::NotFound)
        );
        assert_eq!(
            other.restore_tag(id).await.unwrap(),
            Err(TagRefusal::NotFound)
        );
    }
    // Alice's mail carries `project_harbor`; Bob cannot adopt it, she can.
    let harbor = Keyword::new("project_harbor").unwrap();
    assert_eq!(
        other.adopt_tag(harbor.clone(), None).await.unwrap(),
        Err(TagRefusal::NotOnMail)
    );
    let adopted = alice.handle.adopt_tag(harbor, None).await.unwrap().unwrap();
    assert_eq!(adopted.name, "project harbor");
    // Hers is unchanged.
    assert_eq!(alice.handle.tag(hers.id).await.unwrap(), Some(hers));
    // A name that cannot be a tag name is refused before the store.
    let bad = other.create_tag("a\nb".into(), None).await.unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidInput);
}

/// Another owner's signatures, templates, their files and accounts are
/// answered as missing ones; nothing of them is changed or seen.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn another_owners_signatures_and_templates_are_refused_like_missing_ones() {
    use crate::signatures::{
        FileUpload, ItemRefusal, SaveProblem, SignatureFormat, SignatureInput, TemplateInput,
    };
    let engine = engine(EngineLimits::default());
    let alice = user(&engine, alice_id(), "alice@example.org").await;
    let bob = user(&engine, bob_id(), "bob@example.org").await;
    let input = |name: &str| SignatureInput {
        name: name.into(),
        format: SignatureFormat::Rich,
        body: "<p>Alice</p><script>x()</script>".into(),
        pictures: Vec::new(),
    };
    let saved = alice
        .handle
        .create_signature(input("Mine"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.item.body, "<p>Alice</p>");
    assert!(saved.cleaned.other);
    let sig = saved.item;
    alice
        .handle
        .set_signature_defaults(alice.account.id, Some(sig.id), None)
        .await
        .unwrap()
        .unwrap();
    let template = TemplateInput {
        name: "Mine".into(),
        account: Some(alice.account.id),
        subject: String::new(),
        html: "<p>Hi</p>".into(),
        kept_files: Vec::new(),
        files: vec![FileUpload {
            filename: "a.pdf".into(),
            content_type: "application/pdf".into(),
            content_id: None,
            data: vec![1, 2],
        }],
    };
    let tpl = alice
        .handle
        .create_template(template.clone())
        .await
        .unwrap()
        .unwrap()
        .item;
    let file = tpl.files[0].id;

    let other = &bob.handle;
    let list = other.signature_list().await.unwrap();
    assert_eq!(list.signatures.len(), 0);
    assert_eq!(list.defaults.len(), 1);
    assert_eq!(list.defaults[0].account, bob.account.id);
    assert_eq!(other.signature(sig.id).await.unwrap(), None);
    assert_eq!(
        other.save_signature(sig.id, input("X")).await.unwrap(),
        Err(SaveProblem::Refused(ItemRefusal::NotFound))
    );
    assert_eq!(
        other.remove_signature(sig.id).await.unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert_eq!(
        other.restore_signature(sig.id).await.unwrap(),
        Err(ItemRefusal::NotFound)
    );
    // Alice's account, or Bob's default naming Alice's signature.
    assert_eq!(
        other
            .set_signature_defaults(alice.account.id, None, None)
            .await
            .unwrap(),
        Err(ItemRefusal::AccountNotFound)
    );
    assert_eq!(
        other
            .set_signature_defaults(bob.account.id, Some(sig.id), None)
            .await
            .unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert_eq!(other.template_list().await.unwrap().templates.len(), 0);
    assert_eq!(other.template(tpl.id).await.unwrap(), None);
    assert!(other.template_file(tpl.id, file).await.unwrap().is_none());
    let mut keep = template.clone();
    keep.files.clear();
    keep.kept_files = vec![file];
    keep.account = None;
    assert_eq!(
        other.save_template(tpl.id, keep.clone()).await.unwrap(),
        Err(SaveProblem::Refused(ItemRefusal::NotFound))
    );
    // Bob cannot make a template for Alice's account.
    assert_eq!(
        other.create_template(template).await.unwrap(),
        Err(SaveProblem::Refused(ItemRefusal::AccountNotFound))
    );
    assert_eq!(
        other.remove_template(tpl.id).await.unwrap(),
        Err(ItemRefusal::NotFound)
    );
    assert_eq!(
        other.restore_template(tpl.id).await.unwrap(),
        Err(ItemRefusal::NotFound)
    );

    // Alice's are unchanged, and her own save keeps the file.
    assert_eq!(
        alice.handle.signature(sig.id).await.unwrap(),
        Some(sig.clone())
    );
    let again = alice
        .handle
        .save_template(tpl.id, keep)
        .await
        .unwrap()
        .unwrap()
        .item;
    assert_eq!(again.files, tpl.files);
    assert_eq!(
        alice
            .handle
            .template_file(tpl.id, file)
            .await
            .unwrap()
            .unwrap()
            .data,
        vec![1, 2]
    );
    let list = alice.handle.signature_list().await.unwrap();
    assert_eq!(list.defaults[0].new_messages, Some(sig.id));
}

/// A handle restricted to one IMAP server sees nothing of the owner's accounts at
/// other servers — not even cached bodies — exactly as if they did not exist, and
/// cannot add an account at another server.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn a_handle_restricted_to_one_imap_server_sees_no_other_account() {
    let engine = engine(EngineLimits::default());
    // Two accounts of the same owner, at different IMAP servers.
    let other = user(&engine, alice_id(), "alice@example.org").await;
    let checked = user(&engine, alice_id(), "alice@example.com").await;
    other
        .imap
        .add("INBOX", &Spec::new("a1@example.org", "Plan"));
    other
        .imap
        .add("INBOX", &Spec::new("a2@example.org", "Other"));
    other.handle.sync_account(other.account.id).await.unwrap();
    let inbox = other
        .handle
        .list_folders(other.account.id)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.role == Some(FolderRole::Inbox))
        .unwrap();
    let page = other
        .handle
        .list_conversations(inbox.id, Paging::first(10))
        .await
        .unwrap();
    let mut messages = Vec::new();
    for c in &page.items {
        let conversation = other.handle.conversation(c.id).await.unwrap();
        messages.extend(conversation.messages.iter().map(|m| m.id));
    }
    other.handle.fetch_body(messages[0]).await.unwrap();
    let (address_book, contact) = seed_contact(&engine, &alice_id(), other.account.id).await;
    let (calendar, event) = seed_calendar_event(&engine, &alice_id(), other.account.id).await;
    let deleted = seed_deleted(&engine, &alice_id(), other.account.id, address_book).await;
    let deleted_event = seed_deleted_event(&engine, &alice_id(), other.account.id, event).await;
    let list_undo = seed_list_undo(&engine, &alice_id(), other.account.id, contact).await;
    let (subscription, removed_subscription) =
        seed_subscriptions(&engine, &alice_id(), other.account.id).await;
    let hidden = Ids {
        subscription,
        removed_subscription,
        deleted,
        deleted_event,
        list_undo,
        account: other.account.id,
        folder: inbox.id,
        conversation: page.items[0].id,
        cached: messages[0],
        message: messages[1],
        dav_collection: calendar,
        address_book,
        contact,
        event,
    };
    let missing = Ids {
        account: AccountId(9_000),
        folder: FolderId(9_000),
        conversation: ConversationId(9_000),
        cached: MessageId(9_000),
        message: MessageId(9_001),
        dav_collection: DavCollectionId(9_000),
        address_book: DavCollectionId(9_001),
        contact: crate::model::DavItemId(9_000),
        event: crate::model::CalendarEventId(9_000),
        subscription: DavCollectionId(9_002),
        removed_subscription: DavCollectionId(9_003),
        deleted: 9_000,
        deleted_event: 9_000,
        list_undo: 9_000,
    };

    let restricted = engine
        .for_owner(alice_id())
        .restricted_to_imap(&checked.account.config.imap.fingerprint());
    let logins = other.imap.with(|s| s.logins);
    for &op in Operation::ALL {
        let from_hidden = attempt(&restricted, checked.account.id, op, hidden).await;
        let from_missing = attempt(&restricted, checked.account.id, op, missing).await;
        for (i, (h, m)) in from_hidden.iter().zip(&from_missing).enumerate() {
            let h = h.as_ref().expect_err("a hidden account's id was accepted");
            assert_eq!(h.code, ErrorCode::NotFound, "{}[{i}]: {h:?}", op.name());
            assert_eq!(Some(h), m.as_ref().err(), "{}[{i}]", op.name());
        }
    }
    assert_eq!(other.imap.with(|s| s.logins), logins, "hidden server used");
    // Recently Deleted skips the hidden account's copies.
    assert_eq!(
        restricted.deleted_contacts().await.unwrap(),
        Vec::<crate::contacts::DeletedContact>::new()
    );
    // Searching everything skips the hidden account's mail.
    assert_eq!(
        restricted
            .search(SearchQuery::new("Plan"))
            .await
            .unwrap()
            .items,
        []
    );
    assert_eq!(
        engine
            .for_owner(alice_id())
            .search(SearchQuery::new("Plan"))
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    assert_eq!(
        restricted.accounts().await.unwrap(),
        std::slice::from_ref(&checked.account)
    );
    let refused = restricted
        .add_account(
            other.account.config.clone(),
            Secret::from(other.password.as_str()),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
    // The unrestricted handle still sees both.
    assert_eq!(
        engine.for_owner(alice_id()).accounts().await.unwrap().len(),
        2
    );
    restricted.list_folders(checked.account.id).await.unwrap();

    // An account hidden by id (an unlinked mailbox) behaves the same way for
    // every operation, and nothing of it is removed.
    let without = engine
        .for_owner(alice_id())
        .without_accounts(&[other.account.id]);
    let logins = other.imap.with(|s| s.logins);
    for &op in Operation::ALL {
        let from_hidden = attempt(&without, checked.account.id, op, hidden).await;
        let from_missing = attempt(&without, checked.account.id, op, missing).await;
        for (i, (h, m)) in from_hidden.iter().zip(&from_missing).enumerate() {
            let h = h.as_ref().expect_err("a hidden account's id was accepted");
            assert_eq!(h.code, ErrorCode::NotFound, "{}[{i}]: {h:?}", op.name());
            assert_eq!(Some(h), m.as_ref().err(), "{}[{i}]", op.name());
        }
    }
    assert_eq!(other.imap.with(|s| s.logins), logins, "hidden account used");
    assert_eq!(
        without
            .search(SearchQuery::new("Plan"))
            .await
            .unwrap()
            .items,
        []
    );
    assert_eq!(
        without.accounts().await.unwrap(),
        std::slice::from_ref(&checked.account)
    );
    // An empty list hides nothing; the handle without it sees both.
    assert_eq!(
        engine
            .for_owner(alice_id())
            .without_accounts(&[])
            .accounts()
            .await
            .unwrap()
            .len(),
        2
    );
}

/// The same holds for ids passed to the internal scope directly, and the error
/// is exactly the one for a missing id (internal detail included).
#[tokio::test]
async fn internal_not_found_is_identical_for_foreign_and_missing_ids() {
    let engine = engine(EngineLimits::default());
    let alice = user(&engine, alice_id(), "alice@example.org").await;
    let bob = engine.scope(bob_id());
    let foreign = bob.list_folders(alice.account.id).await.unwrap_err();
    let missing = bob
        .list_folders(AccountId(alice.account.id.0 + 1))
        .await
        .unwrap_err();
    assert!(matches!(
        foreign,
        Error::NotFound {
            what: "account",
            ..
        }
    ));
    assert!(matches!(
        missing,
        Error::NotFound {
            what: "account",
            ..
        }
    ));
}

/// Bob's Sent copy goes to Bob's Sent folder on Bob's server; a removal attempt
/// by Bob does not cancel Alice's running sync.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sent_copies_and_removal_stay_with_their_owner() {
    let engine = engine(EngineLimits::default());
    let alice = user(&engine, alice_id(), "alice@example.org").await;
    let bob = user(&engine, bob_id(), "bob@example.org").await;

    let outcome = bob
        .handle
        .send_message(bob.account.id, draft(None), None)
        .await
        .unwrap();
    let SentCopy::Saved { folder_id, .. } = outcome.sent_copy.outcome().await else {
        panic!("not saved")
    };
    let bob_folders = bob.handle.list_folders(bob.account.id).await.unwrap();
    assert!(bob_folders
        .iter()
        .any(|f| f.id == folder_id && f.role == Some(FolderRole::Sent)));
    assert!(bob
        .imap
        .with(|s| s.commands.iter().any(|c| c == "APPEND Sent")));
    assert!(!alice
        .imap
        .with(|s| s.commands.iter().any(|c| c.starts_with("APPEND"))));
    assert_eq!(bob.smtp.messages().len(), 1);
    assert_eq!(alice.smtp.messages(), []);

    // Alice's sync is stalled; Bob tries to remove her account.
    alice
        .imap
        .add("INBOX", &Spec::new("a1@example.org", "Plan"));
    let hold = Hold::new("SELECT");
    alice.imap.with(|s| s.hold = Some(hold.clone()));
    let sync = tokio::spawn({
        let handle = alice.handle.clone();
        let id = alice.account.id;
        async move { handle.sync_account(id).await }
    });
    hold.reached.notified().await;
    let err = bob
        .handle
        .remove_account(alice.account.id)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    alice.imap.with(|s| s.hold = None);
    hold.release.notify_one();
    let report = tokio::time::timeout(Duration::from_secs(30), sync)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        report.folders.iter().map(|f| f.new_messages).sum::<u32>(),
        1,
        "Alice's sync was not cancelled"
    );
    assert_eq!(alice.handle.accounts().await.unwrap().len(), 1);
}

// --------------------------------------------------------------------- limits

#[tokio::test]
async fn accounts_per_owner_are_limited() {
    let engine = engine(EngineLimits {
        max_accounts_per_owner: 1,
        ..EngineLimits::default()
    });
    let alice = user(&engine, alice_id(), "alice@example.org").await;
    let logins = alice.imap.with(|s| s.logins);
    let err = alice
        .handle
        .add_account(
            config_for("alice@example.org", alice.imap.port, alice.smtp.port),
            Secret::from(alice.password.as_str()),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy, "{err:?}");
    assert_eq!(alice.imap.with(|s| s.logins), logins, "no login at the cap");
    // Unless somebody else decides how many they have.
    alice
        .handle
        .clone()
        .with_any_number_of_accounts()
        .add_account(
            config_for("alice@example.org", alice.imap.port, alice.smtp.port),
            Secret::from(alice.password.as_str()),
        )
        .await
        .unwrap();
    assert_eq!(alice.handle.accounts().await.unwrap().len(), 2);
    // Other owners are not affected.
    user(&engine, bob_id(), "bob@example.org").await;
}

#[tokio::test]
async fn credential_checks_are_rate_limited_per_owner() {
    let engine = engine(EngineLimits {
        account_checks_per_owner: 2,
        account_check_interval: Duration::from_hours(1),
        ..EngineLimits::default()
    });
    let server = FakeServer::start(FakeConfig::default()).await;
    let config = config_for("ada@example.org", server.port, 587);
    let handle = engine.for_owner(alice_id());
    for _ in 0..2 {
        let err = handle
            .add_account(config.clone(), Secret::from("wrong"))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthenticationFailed);
    }
    let commands = server.with(|s| s.commands.len());
    let err = handle
        .add_account(config.clone(), Secret::from("wrong"))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy, "{err:?}");
    assert_eq!(
        server.with(|s| s.commands.len()),
        commands,
        "the server is not contacted"
    );
    // Another owner still may.
    let err = engine
        .for_owner(bob_id())
        .add_account(config, Secret::from("wrong"))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::AuthenticationFailed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_sync_is_refused_while_one_runs() {
    let engine = engine(EngineLimits::default());
    let alice = user(&engine, alice_id(), "alice@example.org").await;
    let hold = Hold::new("SELECT");
    alice.imap.with(|s| s.hold = Some(hold.clone()));
    let first = tokio::spawn({
        let handle = alice.handle.clone();
        let id = alice.account.id;
        async move { handle.sync_account(id).await }
    });
    hold.reached.notified().await;
    let err = alice
        .handle
        .sync_account(alice.account.id)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy);
    assert!(err.message.contains("already running"), "{err:?}");
    let inbox = alice.handle.list_folders(alice.account.id).await.unwrap()[0].id;
    let err = alice.handle.sync_folder(inbox).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy);
    alice.imap.with(|s| s.hold = None);
    hold.release.notify_one();
    first.await.unwrap().unwrap();
    alice.handle.sync_account(alice.account.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connections_are_limited_per_owner_and_engine_wide() {
    let engine = engine(EngineLimits {
        max_connections: 2,
        max_connections_per_owner: 1,
        connection_wait: Duration::from_millis(200),
        ..EngineLimits::default()
    });
    let alice = user(&engine, alice_id(), "alice@example.org").await;
    let bob = user(&engine, bob_id(), "bob@example.org").await;
    let carol = user(
        &engine,
        OwnerId::new("user:carol").unwrap(),
        "carol@example.org",
    )
    .await;
    alice
        .imap
        .add("INBOX", &Spec::new("a1@example.org", "Plan"));
    alice.handle.sync_account(alice.account.id).await.unwrap();
    let inbox = alice.handle.list_folders(alice.account.id).await.unwrap()[0].id;
    let page = alice
        .handle
        .list_conversations(inbox, Paging::first(10))
        .await
        .unwrap();
    let message = alice
        .handle
        .conversation(page.items[0].id)
        .await
        .unwrap()
        .messages[0]
        .id;

    // Alice's stalled sync holds her only connection.
    let hold = Hold::new("SELECT");
    alice.imap.with(|s| s.hold = Some(hold.clone()));
    let sync = tokio::spawn({
        let handle = alice.handle.clone();
        let id = alice.account.id;
        async move { handle.sync_account(id).await }
    });
    hold.reached.notified().await;
    let err = alice.handle.fetch_body(message).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy, "{err:?}");
    let err = alice
        .handle
        .send_message(alice.account.id, draft(None), None)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy, "{err:?}");
    assert_eq!(alice.smtp.messages(), []);

    // Bob's stalled sync takes the engine's second connection; Carol waits and
    // gives up.
    let bob_hold = Hold::new("SELECT");
    bob.imap.with(|s| s.hold = Some(bob_hold.clone()));
    let bob_sync = tokio::spawn({
        let handle = bob.handle.clone();
        let id = bob.account.id;
        async move { handle.sync_account(id).await }
    });
    bob_hold.reached.notified().await;
    let err = carol
        .handle
        .sync_account(carol.account.id)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Busy, "{err:?}");

    for (server, hold) in [(&alice.imap, &hold), (&bob.imap, &bob_hold)] {
        server.with(|s| s.hold = None);
        hold.release.notify_one();
    }
    sync.await.unwrap().unwrap();
    bob_sync.await.unwrap().unwrap();
    carol.handle.sync_account(carol.account.id).await.unwrap();
    alice.handle.fetch_body(message).await.unwrap();
    assert_eq!(engine.tracked_owners_for_tests().0, 0);
}

#[tokio::test]
async fn stored_messages_per_account_are_capped() {
    let engine = engine(EngineLimits {
        max_messages_per_account: 3,
        ..EngineLimits::default()
    });
    let alice = user(&engine, alice_id(), "alice@example.org").await;
    for i in 1..=5 {
        alice.imap.add(
            "INBOX",
            &Spec::new(&format!("m{i}@example.org"), &format!("M{i}")),
        );
    }
    let uids = |engine: &Scope, folder: FolderId| {
        let engine = engine.clone();
        async move {
            engine
                .db_for_tests()
                .call(move |s| s.uids(folder))
                .await
                .unwrap()
        }
    };
    let report = alice.handle.sync_account(alice.account.id).await.unwrap();
    let inbox = report.folders.iter().find(|f| f.new_messages > 0).unwrap();
    assert!(inbox.quota_reached && inbox.partial, "{inbox:?}");
    assert_eq!(inbox.new_messages, 3);
    let folder = inbox.folder_id;
    assert_eq!(uids(&engine, folder).await, [1, 2, 3], "oldest first");

    // Still full: nothing more is stored.
    let report = alice.handle.sync_account(alice.account.id).await.unwrap();
    let again = report
        .folders
        .iter()
        .find(|f| f.folder_id == folder)
        .unwrap();
    assert!(again.quota_reached);
    assert_eq!(uids(&engine, folder).await, [1, 2, 3]);

    // Room again after messages are removed on the server. With QRESYNC the
    // removals arrive after the new-message step, so the room is used from the
    // following sync on.
    alice.imap.expunge("INBOX", 1);
    alice.imap.expunge("INBOX", 2);
    let report = alice.handle.sync_account(alice.account.id).await.unwrap();
    let removed = report
        .folders
        .iter()
        .find(|f| f.folder_id == folder)
        .unwrap();
    assert_eq!(removed.removed, 2, "{removed:?}");
    assert_eq!(uids(&engine, folder).await, [3]);
    let report = alice.handle.sync_account(alice.account.id).await.unwrap();
    let after = report
        .folders
        .iter()
        .find(|f| f.folder_id == folder)
        .unwrap();
    assert!(!after.quota_reached && !after.partial, "{after:?}");
    assert_eq!(uids(&engine, folder).await, [3, 4, 5]);
}

// ---------------------------------------------------------------- the policy

/// An engine under the `server` policy whose "public" names resolve through a
/// test resolver to the fake servers on 127.0.0.1, allowed by name.
fn policy_engine(dns: &Arc<FixedDns>, ports: &[u16]) -> Scope {
    let mut policy = ConnectPolicy::server()
        .allow_host("imap.alice.test")
        .unwrap()
        .allow_host("smtp.alice.test")
        .unwrap();
    for port in ports {
        policy = policy.allow_port(*port).unwrap();
    }
    let dialer = Dialer::with_resolver(policy, Resolver::Fixed(dns.clone()));
    Engine::with_limits(
        Connector::for_tests(TlsSource::Platform, true).with_dialer(dialer.clone()),
        SmtpConnector::for_tests(TlsSource::Platform, true).with_dialer(dialer),
        EngineLimits {
            account_checks_per_owner: 100,
            ..EngineLimits::default()
        },
    )
}

fn local() -> IpAddr {
    IpAddr::from([127, 0, 0, 1])
}

fn metadata() -> IpAddr {
    IpAddr::from([169, 254, 169, 254])
}

/// The policy is applied on every connect: after the IMAP name is rebound to a
/// metadata address, sync, body download and the Sent copy are refused; after
/// the SMTP name is, sending is. The client sees one generic message.
#[tokio::test]
async fn the_policy_is_applied_on_every_connect() {
    let password = "alice-Pa55";
    let imap = FakeServer::start(FakeConfig {
        user: "alice@example.org".into(),
        password: password.into(),
        ..FakeConfig::default()
    })
    .await;
    let smtp = FakeSmtpServer::start(FakeSmtpConfig {
        user: "alice@example.org".into(),
        password: password.into(),
        ..FakeSmtpConfig::default()
    })
    .await;
    let dns = FixedDns::new();
    dns.set("imap.alice.test", &[local()]);
    dns.set("smtp.alice.test", &[local()]);
    let engine = policy_engine(&dns, &[imap.port, smtp.port]);
    assert!(engine.policy().is_server());
    let handle = engine.for_owner(alice_id());
    let scope = engine.scope(alice_id());
    let mut config = AccountConfig::mailcow("Alice", "alice@example.org", "imap.alice.test");
    config.imap = ServerEndpoint::new("imap.alice.test", imap.port, TransportSecurity::None);
    config.smtp = ServerEndpoint::new("smtp.alice.test", smtp.port, TransportSecurity::None);
    let account = handle
        .add_account(config.clone(), Secret::from(password))
        .await
        .unwrap();
    imap.add("INBOX", &Spec::new("a1@example.org", "Plan"));
    handle.sync_account(account.id).await.unwrap();
    let inbox = handle.list_folders(account.id).await.unwrap()[0].id;
    let page = handle
        .list_conversations(inbox, Paging::first(10))
        .await
        .unwrap();
    let message = handle
        .conversation(page.items[0].id)
        .await
        .unwrap()
        .messages[0]
        .id;

    let denied = |err: &Error| matches!(err.cause(), Error::PolicyDenied(_));
    let generic = MailError::new(
        ErrorCode::ConnectionFailed,
        "Could not connect to the mail server.",
    );

    // IMAP rebound: sync, body download, Sent copy.
    dns.set("imap.alice.test", &[metadata()]);
    let logins = imap.with(|s| s.logins);
    let err = scope.sync_account(account.id).await.unwrap_err();
    assert!(denied(&err), "{err:?}");
    assert_eq!(handle.sync_account(account.id).await.unwrap_err(), generic);
    let err = scope.sync_folder(inbox).await.unwrap_err();
    assert!(denied(&err), "{err:?}");
    let err = scope.fetch_body(message).await.unwrap_err();
    assert!(denied(&err), "{err:?}");
    assert_eq!(handle.fetch_body(message).await.unwrap_err(), generic);
    let outcome = handle
        .send_message(account.id, draft(None), None)
        .await
        .unwrap();
    assert_eq!(
        outcome.sent_copy.outcome().await,
        SentCopy::Failed {
            error: generic.clone()
        }
    );
    assert_eq!(imap.with(|s| s.logins), logins, "IMAP never reached");
    assert_eq!(smtp.messages().len(), 1);

    // SMTP rebound (beside its allowed address): sending. A name on the
    // allow-list still never reaches a metadata address.
    dns.set("imap.alice.test", &[local()]);
    dns.set("smtp.alice.test", &[local(), metadata()]);
    let err = scope
        .send_message(account.id, draft(None), None)
        .await
        .unwrap_err();
    assert!(denied(&err), "{err:?}");
    assert_eq!(
        handle
            .send_message(account.id, draft(None), None)
            .await
            .unwrap_err(),
        generic
    );
    assert_eq!(smtp.messages().len(), 1, "nothing more was sent");

    // Adding an account vets the SMTP server too, without contacting it.
    let err = scope
        .add_account(config, Secret::from(password))
        .await
        .unwrap_err();
    assert!(denied(&err), "{err:?}");
}

/// Under the `server` policy a client cannot tell why a connection failed:
/// refused by policy, refused by the host, or a server that is not a mail server.
#[tokio::test]
async fn server_policy_connection_failures_look_alike() {
    // A closed port.
    let closed = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    // Something that is not an IMAP server.
    let garbage = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let garbage_port = garbage.local_addr().unwrap().port();
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        while let Ok((mut tcp, _)) = garbage.accept().await {
            let _ = tcp.write_all(b"SSH-2.0-OpenSSH_9.6\r\nxyz\r\n").await;
        }
    });
    let dns = FixedDns::new();
    dns.set("imap.alice.test", &[local()]);
    dns.set("smtp.alice.test", &[local()]);
    dns.set("internal.example", &[IpAddr::from([10, 1, 2, 3])]);
    let engine = policy_engine(&dns, &[closed, garbage_port]);
    let handle = engine.for_owner(alice_id());
    let attempt = |host: &str, port: u16| {
        let mut config = AccountConfig::mailcow("Alice", "alice@example.org", host);
        config.imap = ServerEndpoint::new(host, port, TransportSecurity::None);
        config.smtp = ServerEndpoint::new("smtp.alice.test", 587, TransportSecurity::None);
        let handle = handle.clone();
        async move {
            handle
                .add_account(config, Secret::from("pw"))
                .await
                .unwrap_err()
        }
    };
    let errors = [
        attempt("internal.example", 993).await,   // private address
        attempt("169.254.169.254", 993).await,    // metadata literal
        attempt("imap.alice.test", 6379).await,   // port not allowed
        attempt("imap.alice.test", closed).await, // refused
        attempt("imap.alice.test", garbage_port).await, // bad greeting
        attempt("nowhere.alice.test", 993).await, // does not resolve
    ];
    for err in &errors {
        assert_eq!(
            err,
            &MailError::new(
                ErrorCode::ConnectionFailed,
                "Could not connect to the mail server."
            )
        );
    }
}

/// Under the desktop policy the message hints at the cause.
#[tokio::test]
async fn desktop_policy_explains_connection_failures() {
    let closed = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let engine = engine(EngineLimits::default());
    let err = engine
        .for_owner(alice_id())
        .add_account(config_for("a@example.org", closed, 587), Secret::from("pw"))
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ConnectionFailed);
    assert!(err.message.contains("could not be reached"), "{err:?}");
    assert!(!err.message.contains("127.0.0.1"), "{err:?}");
}
