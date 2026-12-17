//! Drafts saved on the server, round one: `mail_drafts_folder`,
//! `mail_set_drafts_folder`, `mail_save_draft` and `mail_open_draft`; round
//! two: `mail_choose_draft_copy` and `mail_save_draft_to_sent` (the server's
//! `POST /mail/messages/{messageId}/draft/choose` and `.../save-to-sent`). The
//! server's `GET`/`POST /mail/accounts/{accountId}/drafts-folder`, `POST
//! /mail/accounts/{accountId}/drafts` and `GET /mail/messages/{messageId}/draft`
//! (`crates/wemailit-server/src/api/drafts.rs`), with the same wire shapes,
//! order of checks and error mapping. Sending a saved draft is `mail_send`
//! with `request.draft`.
//!
//! Order: the rate window first (`drafts` for a save or a folder change,
//! `drafts_read` for a folder read or a draft opened), then the engine, then
//! the account
//! (a foreign, missing or malformed one: `not_found`), then the `request`
//! (the send's field checks, no recipient needed), then the link, then the
//! engine's save. A save holds one of the action slots and runs in a task of
//! its own with an [`super::limits::InFlightGuard`]: closing the window does not
//! leave it half done, and the app does not exit while it runs.
//!
//! The engine does the removal of old copies (see its `drafts` module): only
//! the save's direct predecessor (`savedCopyId`), when it is WeMailIt's own
//! verified copy of this draft, with `UID EXPUNGE` of that one UID. Nothing of
//! a draft's content is logged.

use serde_json::Value;
use wemailit_core::{
    AccountId, DraftLink, DraftsFolderChoice, EngineLimits, ErrorCode as MailCode, FolderId,
    MailError, MessageId, DRAFTS_FOLDER_FIELD, DRAFT_MANUAL_PACE_FIELD, DRAFT_PACE_FIELD,
    KEPT_FILES_FIELD, MAILBOX_FULL_FIELD, SAVED_COPY_FIELD,
};

use super::error::{mail_error, CommandError, ErrorCode};
use super::mail::{id, parse, to_json, MailHost};
use super::send::{
    kept_refused, link_not_found, picture_refused, prepare_fields, saved_copy_id, DraftFields,
    Errors,
};
use super::wire::{
    AccountArgs, ChooseDraftCopyArgs, DraftChosenView, DraftKeepView, DraftLinkKind,
    DraftSavedView, DraftsFolderAction, DraftsFolderView, MessageArgs, OpenedDraftView,
    SaveDraftArgs, SaveToSentArgs, SavedToSentView, SetDraftsFolderArgs,
};

/// The drafts command names, in [`dispatch`] order.
pub const DRAFTS_COMMANDS: &[&str] = &[
    "mail_drafts_folder",
    "mail_set_drafts_folder",
    "mail_save_draft",
    "mail_open_draft",
    "mail_choose_draft_copy",
    "mail_save_draft_to_sent",
];

/// Runs drafts command `name`.
///
/// # Errors
///
/// The command's error.
pub async fn dispatch(host: &MailHost, name: &str, args: Value) -> Result<Value, CommandError> {
    match name {
        "mail_drafts_folder" => to_json(drafts_folder(host, args).await),
        "mail_set_drafts_folder" => to_json(set_drafts_folder(host, args).await),
        "mail_save_draft" => to_json(save_draft(host, args).await),
        "mail_open_draft" => to_json(open_draft(host, args).await),
        "mail_choose_draft_copy" => to_json(choose_draft_copy(host, args).await),
        "mail_save_draft_to_sent" => to_json(save_draft_to_sent(host, args).await),
        _ => Err(CommandError::not_found()),
    }
}

// ---------------------------------------------------------------------------
// Errors (the server's)
// ---------------------------------------------------------------------------

/// `409 drafts_folder_missing`.
pub fn drafts_folder_missing() -> CommandError {
    CommandError::new(
        409,
        ErrorCode::DraftsFolderMissing,
        "This account has no Drafts folder. Create one, or choose a folder for drafts.",
    )
}

/// `507 mailbox_full`.
pub fn mailbox_full() -> CommandError {
    CommandError::new(
        507,
        ErrorCode::MailboxFull,
        "The mailbox is full, so the draft was not saved on the mail server.",
    )
}

/// The server's `save_error`. Nothing was saved, and nothing removed.
pub fn save_error(err: &MailError, has_link: bool, limits: &EngineLimits) -> CommandError {
    match err.code {
        MailCode::Refused if err.field == Some(DRAFTS_FOLDER_FIELD) => drafts_folder_missing(),
        MailCode::ServerRejected if err.field == Some(MAILBOX_FULL_FIELD) => mailbox_full(),
        // Engine texts only (never the server's): safe to show.
        MailCode::Refused => CommandError::new(422, ErrorCode::MailActionRefused, &err.message),
        // An automatic save of a large draft, too soon: the real wait.
        MailCode::Busy if err.field == Some(DRAFT_PACE_FIELD) => CommandError::mail_busy_for(
            "This draft is large, so it is saved automatically at most every two minutes. \
             Save it yourself to save it now.",
            err.retry_after,
        ),
        // A save the person asked for of a large draft, again within ten
        // seconds: the real wait.
        MailCode::Busy if err.field == Some(DRAFT_MANUAL_PACE_FIELD) => {
            CommandError::mail_busy_for(
                "This draft is large, so saving it yourself works at most every 10 seconds. \
                 Try again in a moment.",
                err.retry_after,
            )
        }
        MailCode::Busy => CommandError::mail_busy(
            "This draft is being saved, or was saved moments ago. It is saved again shortly.",
        ),
        // A picture in the text the engine refused, by its place.
        _ if err.picture.is_some() => picture_refused(err, "keptPictures")
            .unwrap_or_else(|| CommandError::validation(Vec::new())),
        _ if matches!(err.field, Some(KEPT_FILES_FIELD | SAVED_COPY_FIELD)) => {
            kept_refused(err, limits, "keptAttachments", "savedCopyId")
        }
        MailCode::NotFound if has_link => link_not_found(),
        MailCode::TooLarge if matches!(err.field, Some("draft" | "attachments.data")) => {
            CommandError::new(
                413,
                ErrorCode::MessageTooLarge,
                "The draft is larger than WeMailIt saves.",
            )
        }
        MailCode::InvalidInput => match err.field {
            Some("draft_id") => {
                CommandError::problem("draftId", "invalid", "This is not a WeMailIt draft id.")
            }

            Some("forward_attachments") => CommandError::problem(
                "forwardAttachments",
                "not_found",
                "The original has no such attachment to forward.",
            ),
            _ => {
                CommandError::problem("draft", "invalid", "The draft could not be saved as it is.")
            }
        },
        _ => mail_error(err),
    }
}

/// The server's `folder_error`.
fn folder_error(err: &MailError) -> CommandError {
    match err.code {
        MailCode::NotFound => {
            CommandError::problem("folderId", "not_found", "That folder was not found.")
        }
        MailCode::InvalidInput => CommandError::problem(
            "folderId",
            "not_allowed",
            "Drafts cannot be saved in that folder.",
        ),
        MailCode::Refused => CommandError::new(422, ErrorCode::MailActionRefused, &err.message),
        MailCode::Busy => {
            CommandError::mail_busy("Your mail is being synced. Wait a moment and try again.")
        }
        _ => mail_error(err),
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// The `accountId` of `args`, checked to be an account here before anything
/// else of them is read.
pub(super) async fn checked_account(
    host: &MailHost,
    args: &Value,
) -> Result<wemailit_core::Account, CommandError> {
    let raw = args
        .get("accountId")
        .and_then(Value::as_i64)
        .ok_or_else(CommandError::not_found)?;
    let account = AccountId(id(raw)?);
    host.mail()?
        .accounts()
        .await
        .map_err(|e| mail_error(&e))?
        .into_iter()
        .find(|a| a.id == account)
        .ok_or_else(CommandError::not_found)
}

async fn drafts_folder(host: &MailHost, args: Value) -> Result<DraftsFolderView, CommandError> {
    host.hit_draft_reads()?;
    let args: AccountArgs = parse(args)?;
    let account = AccountId(id(args.account_id)?);
    let folder = host
        .mail()?
        .drafts_folder(account)
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(folder.into())
}

async fn set_drafts_folder(host: &MailHost, args: Value) -> Result<DraftsFolderView, CommandError> {
    host.hit_drafts()?;
    host.mail()?;
    let account = checked_account(host, &args).await?;
    let args: SetDraftsFolderArgs = parse(args)?;
    let choice = match (args.request.action, args.request.folder_id) {
        (DraftsFolderAction::Create, _) => DraftsFolderChoice::Create,
        (DraftsFolderAction::Choose, Some(raw)) if raw > 0 => {
            DraftsFolderChoice::Choose(FolderId(raw))
        }
        (DraftsFolderAction::Choose, Some(_)) => {
            return Err(CommandError::problem(
                "folderId",
                "not_found",
                "That folder was not found.",
            ));
        }
        (DraftsFolderAction::Choose, None) => {
            return Err(CommandError::problem(
                "folderId",
                "required",
                "Choose a folder.",
            ));
        }
    };
    let _slot = host.action_slot()?;
    host.mail()?
        .set_drafts_folder(account.id, choice)
        .await
        .map(Into::into)
        .map_err(|e| folder_error(&e))
}

async fn save_draft(host: &MailHost, args: Value) -> Result<DraftSavedView, CommandError> {
    host.hit_drafts()?;
    let mail = host.mail()?;
    let account = checked_account(host, &args).await?;
    // The slot before the request is read, as the server takes it before
    // reading the body: a malformed request while busy is `429` on both.
    let slot = host.action_slot()?;
    let args: SaveDraftArgs = parse(args)?;
    let limits = host.engine()?.limits().clone();
    let PreparedSave {
        draft,
        has_link,
        draft_id,
        manual,
    } = prepare_save(&mail, &account, args.request, &limits).await?;
    let account_id = account.id;
    let guard = host.in_flight().start();
    let task = tokio::spawn(async move {
        let _slot = slot;
        let _guard = guard;
        mail.save_draft(account_id, draft_id, draft, manual).await
    });
    match task.await {
        Ok(Ok(saved)) => Ok(saved.into()),
        Ok(Err(e)) => Err(save_error(&e, has_link, &limits)),
        Err(_) => Err(CommandError::internal()),
    }
}

/// A save's request, checked and made a draft (the server's
/// `PreparedSave`).
pub(super) struct PreparedSave {
    pub draft: wemailit_core::Draft,
    pub has_link: bool,
    pub draft_id: Option<String>,
    pub manual: bool,
}

/// The field checks of a draft save, then its link (the server's
/// `prepare_save`): shared with Send Later.
pub(super) async fn prepare_save(
    mail: &wemailit_core::OwnerHandle,
    account: &wemailit_core::Account,
    request: super::wire::SaveDraftRequest,
    limits: &EngineLimits,
) -> Result<PreparedSave, CommandError> {
    let mut errors = Errors::default();
    let saved_copy = request
        .saved_copy_id
        .and_then(|raw| saved_copy_id(&mut errors, "savedCopyId", raw));
    if request.draft_id.as_deref().is_some_and(|id| {
        id.len() != 32 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }) {
        errors.add("draftId", "invalid", "This is not a WeMailIt draft id.");
    }
    let link = request.link.as_ref().map(|l| (l.kind, l.message_id));
    let fields = DraftFields {
        from: request.from,
        to: request.to,
        cc: request.cc,
        bcc: request.bcc,
        subject: request.subject,
        text: request.text,
        html: request.html,
        attachments: request.attachments,
        forwarding: link
            .as_ref()
            .is_some_and(|(k, _)| *k == DraftLinkKind::Forward),
        forward_attachments: request.forward_attachments,
        kept_attachments: request.kept_attachments,
        saved_copy,
        pictures: request.pictures,
        kept_pictures: request.kept_pictures,
    };
    let (mut draft, _) = prepare_fields(fields, account, limits, errors, false)?;
    if let Some((kind, raw)) = link {
        if raw <= 0 {
            return Err(link_not_found());
        }
        let message = MessageId(raw);
        match mail.message(message).await {
            Ok(m) if m.account_id == account.id => {}
            Ok(_) => return Err(link_not_found()),
            Err(e) if e.code == MailCode::NotFound => return Err(link_not_found()),
            Err(e) => return Err(mail_error(&e)),
        }
        draft.link = Some(match kind {
            DraftLinkKind::Reply => DraftLink::Reply(message),
            DraftLinkKind::Forward => DraftLink::Forward(message),
        });
    }
    Ok(PreparedSave {
        has_link: draft.link.is_some(),
        draft,
        draft_id: request.draft_id,
        manual: request.manual,
    })
}

async fn open_draft(host: &MailHost, args: Value) -> Result<OpenedDraftView, CommandError> {
    host.hit_draft_reads()?;
    let args: MessageArgs = parse(args)?;
    let message = MessageId(id(args.message_id)?);
    host.mail()?
        .open_draft(message)
        .await
        .map(Into::into)
        .map_err(|e| mail_error(&e))
}

/// The server's `round_two_error`: a failed choice or Save To Sent. Nothing
/// was moved or saved.
pub fn round_two_error(err: &MailError, busy: &str) -> CommandError {
    match err.code {
        MailCode::Refused if err.field == Some(DRAFTS_FOLDER_FIELD) => drafts_folder_missing(),
        MailCode::Refused => CommandError::new(422, ErrorCode::MailActionRefused, &err.message),
        MailCode::ServerRejected if err.field == Some(MAILBOX_FULL_FIELD) => CommandError::new(
            507,
            ErrorCode::MailboxFull,
            "The mailbox is full, so the copy was not saved in Sent. The draft stays.",
        ),
        MailCode::Busy => CommandError::mail_busy(busy),
        MailCode::InvalidInput => match err.field {
            Some("draft_id") => {
                CommandError::problem("draftId", "invalid", "This is not a WeMailIt draft id.")
            }
            Some("other_copy") => CommandError::problem(
                "otherCopyId",
                "invalid",
                "The other copy must be another message.",
            ),
            _ => CommandError::problem("keep", "invalid", "This choice cannot be made."),
        },
        _ => mail_error(err),
    }
}

/// `POST /mail/messages/{messageId}/draft/choose`.
async fn choose_draft_copy(host: &MailHost, args: Value) -> Result<DraftChosenView, CommandError> {
    host.hit_drafts()?;
    let mail = host.mail()?;
    let args: ChooseDraftCopyArgs = parse(args)?;
    let mine = MessageId(id(args.message_id)?);
    let other = MessageId(id(args.request.other_copy_id)?);
    // The owner-scoped lookup first, as on the server.
    mail.message(mine).await.map_err(|e| mail_error(&e))?;
    let slot = host.action_slot()?;
    let choice = wemailit_core::DraftChoice {
        mine,
        draft_id: args.request.draft_id,
        other,
        keep: match args.request.keep {
            DraftKeepView::Mine => wemailit_core::DraftKeep::Mine,
            DraftKeepView::Other => wemailit_core::DraftKeep::Other,
        },
    };
    let guard = host.in_flight().start();
    let task = tokio::spawn(async move {
        let _slot = slot;
        let _guard = guard;
        mail.choose_draft_copy(choice).await
    });
    match task.await {
        Ok(Ok(chosen)) => Ok(chosen.into()),
        Ok(Err(e)) => Err(round_two_error(
            &e,
            "This draft is being saved, or your mail is being synced. Try again in a moment.",
        )),
        Err(_) => Err(CommandError::internal()),
    }
}

/// `POST /mail/messages/{messageId}/draft/save-to-sent`.
async fn save_draft_to_sent(host: &MailHost, args: Value) -> Result<SavedToSentView, CommandError> {
    host.hit_drafts()?;
    let mail = host.mail()?;
    let args: SaveToSentArgs = parse(args)?;
    let message = MessageId(id(args.message_id)?);
    // The owner-scoped lookup first, as on the server. A draft that is gone
    // may have been saved to Sent with this key already (a retry after a lost
    // answer), which the engine answers from its record; with an unknown
    // draft a bad key is not found too, as on the server.
    let known = match mail.message(message).await {
        Ok(_) => true,
        Err(e) if e.code == MailCode::NotFound => false,
        Err(e) => return Err(mail_error(&e)),
    };
    let Ok(key) = wemailit_core::IdempotencyKey::new(args.request.idempotency_key) else {
        if !known {
            return Err(CommandError::not_found());
        }
        return Err(CommandError::problem(
            "idempotencyKey",
            "invalid",
            "Use 1 to 128 letters, digits, '.', '_', ':' or '-'.",
        ));
    };
    let slot = host.action_slot()?;
    let guard = host.in_flight().start();
    let task = tokio::spawn(async move {
        let _slot = slot;
        let _guard = guard;
        mail.save_draft_to_sent(message, key).await
    });
    match task.await {
        Ok(Ok(saved)) => Ok(saved.into()),
        Ok(Err(e)) => Err(round_two_error(
            &e,
            "This draft is being saved to Sent. Try again in a moment.",
        )),
        Err(_) => Err(CommandError::internal()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same answers as the server's `round_two_error` tests.
    #[test]
    fn round_two_errors_map_as_on_the_server() {
        let map = |e: &MailError| round_two_error(e, "busy");
        let e = map(&engine(MailCode::Refused, None));
        assert_eq!((e.status, e.code), (422, ErrorCode::MailActionRefused));
        let e = map(&engine(MailCode::Refused, Some(DRAFTS_FOLDER_FIELD)));
        assert_eq!((e.status, e.code), (409, ErrorCode::DraftsFolderMissing));
        let e = map(&engine(MailCode::ServerRejected, Some(MAILBOX_FULL_FIELD)));
        assert_eq!((e.status, e.code), (507, ErrorCode::MailboxFull));
        let e = map(&engine(MailCode::Busy, None));
        assert_eq!((e.status, e.code), (429, ErrorCode::MailBusy));
        let e = map(&engine(MailCode::NotFound, None));
        assert_eq!(e, CommandError::not_found());
        let e = map(&engine(MailCode::InvalidInput, Some("draft_id")));
        assert_eq!(e.fields.unwrap()[0].field, "draftId");
        let e = map(&engine(MailCode::InvalidInput, Some("other_copy")));
        assert_eq!(e.fields.unwrap()[0].field, "otherCopyId");
    }

    fn engine(code: MailCode, field: Option<&'static str>) -> MailError {
        MailError {
            retry_after: None,
            picture: None,
            code,
            message: "engine text".into(),
            field,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        }
    }

    /// The same answers as the server's `save_error` tests.
    #[test]
    fn save_errors_map_as_on_the_server() {
        let limits = EngineLimits::default();
        let save = |e: &MailError, link: bool| save_error(e, link, &limits);
        let e = save(&engine(MailCode::Refused, Some(DRAFTS_FOLDER_FIELD)), false);
        assert_eq!((e.status, e.code), (409, ErrorCode::DraftsFolderMissing));
        let e = save(
            &engine(MailCode::ServerRejected, Some(MAILBOX_FULL_FIELD)),
            false,
        );
        assert_eq!((e.status, e.code), (507, ErrorCode::MailboxFull));
        let e = save(&engine(MailCode::Busy, None), false);
        assert_eq!((e.status, e.code), (429, ErrorCode::MailBusy));
        let e = save(&engine(MailCode::NotFound, None), true);
        assert_eq!(e.fields.unwrap()[0].field, "link.messageId");
        let e = save(&engine(MailCode::NotFound, None), false);
        assert_eq!(e, CommandError::not_found());
        let e = save(&engine(MailCode::TooLarge, Some("draft")), false);
        assert_eq!((e.status, e.code), (413, ErrorCode::MessageTooLarge));
        let e = save(&engine(MailCode::Refused, None), false);
        assert_eq!((e.status, e.code), (422, ErrorCode::MailActionRefused));

        let mut gone = engine(MailCode::NotFound, Some(SAVED_COPY_FIELD));
        gone.forward = vec![
            (0, wemailit_core::ForwardProblem::NotFound),
            (1, wemailit_core::ForwardProblem::NotFound),
        ];
        let e = save(&gone, true);
        let fields: Vec<(String, String)> = e
            .fields
            .unwrap()
            .into_iter()
            .map(|f| (f.field, f.code))
            .collect();
        assert_eq!(
            fields,
            vec![
                ("savedCopyId".into(), "not_found".into()),
                ("keptAttachments[0]".into(), "kept_file_missing".into()),
                ("keptAttachments[1]".into(), "kept_file_missing".into()),
            ]
        );
        let mut paced = engine(MailCode::Busy, Some(DRAFT_PACE_FIELD));
        paced.retry_after = Some(97);
        let e = save(&paced, false);
        assert_eq!((e.status, e.code), (429, ErrorCode::MailBusy));
        assert_eq!(e.retry_after_seconds, Some(97));
        // Saves the person asked for have a short pace of their own.
        let mut manual = engine(MailCode::Busy, Some(DRAFT_MANUAL_PACE_FIELD));
        manual.retry_after = Some(7);
        let e = save(&manual, false);
        assert_eq!((e.status, e.code), (429, ErrorCode::MailBusy));
        assert_eq!(e.retry_after_seconds, Some(7));
        assert!(e.message.contains("10 seconds"), "{}", e.message);
    }
}
