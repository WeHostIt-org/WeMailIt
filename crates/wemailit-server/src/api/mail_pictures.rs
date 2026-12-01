//! Pictures in mail, the reading half:
//!
//! - `GET /mail/messages/{messageId}/pictures`: the pictures sent inside a
//!   message, what is known of each from its own bytes, and what Always Load
//!   From This Sender can do for it;
//! - `GET /mail/messages/{messageId}/pictures/{index}`: one picture's bytes;
//! - `GET /mail/messages/{messageId}/picture-archive`: Save All, a ZIP;
//! - `POST /mail/messages/{messageId}/trusted-sender`: Always Load From This
//!   Sender; `GET /mail/trusted-senders` and
//!   `DELETE /mail/trusted-senders/{senderId}` for Settings → Mail.
//!
//! # Access
//!
//! The mail access class, like reading a message: only the signed-in
//! person's own messages, within the accounts the session may open; another
//! person's message (or sender), a missing one and a malformed id all answer
//! the same `404`. Every request counts towards the person's `mail_pictures`
//! limit (300 a minute) before anything is looked at. A picture and the ZIP
//! are downloads like an attachment: they also count towards the person's 60
//! downloads a minute and take one of the download slots (2 at once per
//! person, 4 on the server). A list is worked out at most twice at once per
//! person and four times on the server (`429 mail_busy` beyond).
//!
//! Like every mail read, a browser request that is not from the app's own
//! origin (`Sec-Fetch-Site` other than `same-origin`: a link in a message or
//! on another site, or an address typed or bookmarked) is refused with `403`
//! before anything is looked up ([`super::mail::is_own_read`]).
//!
//! # Picture bytes
//!
//! A picture is the sender's file. It is served only as a download
//! (`Content-Disposition: attachment` with a sanitised name), with a content
//! type from a fixed list chosen by its **bytes** (`image/png`, `image/jpeg`,
//! `image/gif`, `image/webp`), never the type the message declares;
//! anything else, SVG included, is `application/octet-stream`. With
//! `X-Content-Type-Options: nosniff`, `Cache-Control: no-store` and the
//! download policy `sandbox; default-src 'none'`. The web client shows a
//! picture only as a `data:` URL it builds from these bytes with the type
//! from the same list; it never loads anything else.
//!
//! # Save All
//!
//! A ZIP that only **stores** (no compression; nothing is ever compressed or
//! decompressed on the server), at most 256 entries and 40 MiB of pictures,
//! with entry names made safe (no path separators, `..`, control characters
//! or reserved Windows names) and unique (`name (2).png`).
//!
//! # Always load from a sender
//!
//! Offered only for a sender the person's own receiving server verified
//! (the topmost `Authentication-Results` header, added by the account's mail
//! host, says DMARC passed for the `From` domain or an aligned DKIM signature
//! passed; see [`wemailit_core::pictures`]), never in Junk. The request
//! names a message, never an address: the server takes the exact address
//! from that message. Remote images of a trusted sender's messages are then
//! loaded by the client calling Load Images as usual
//! (`POST /mail/messages/{messageId}/images`): the server fetches them with
//! all of its protections. Additions and removals are recorded in the audit
//! log without the address.

// Handler errors are the `ApiError` responses listed in each `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    extract::{Extension, Path},
    http::{Method, StatusCode},
    response::Response,
    Json,
};
use serde::Serialize;
use utoipa::ToSchema;
use wemailit_core::pictures::{
    Picture, PictureKind, PictureList, PictureState, SenderTrust, TrustedSender, REFUSED_IN_JUNK,
};
use wemailit_core::{ErrorCode as MailCode, MessageId};

use super::download::{head_refused, parse_index, send_file};
use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::mail::{mail_error, not_found, parse_id, MailAccess};
use crate::serve::ResponseDeadline;

/// What a picture is, by its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PictureKindView {
    /// `image/png`.
    Png,
    /// `image/jpeg`.
    Jpeg,
    /// `image/gif`.
    Gif,
    /// `image/webp`.
    Webp,
    /// Never shown or opened.
    Svg,
    /// Another declared image type; never shown.
    Other,
}

impl From<PictureKind> for PictureKindView {
    fn from(k: PictureKind) -> Self {
        match k {
            PictureKind::Png => Self::Png,
            PictureKind::Jpeg => Self::Jpeg,
            PictureKind::Gif => Self::Gif,
            PictureKind::Webp => Self::Webp,
            PictureKind::Svg => Self::Svg,
            PictureKind::Other => Self::Other,
        }
    }
}

/// Whether a picture is shown in the message, and if not why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PictureStateView {
    /// Shown in the message as it opens.
    Shown,
    /// Held back for its size: the frame with `?large=true` shows it.
    Large,
    /// Larger than Show Large Pictures shows; it can still be saved.
    TooLarge,
    /// Its header declares more pixels than WeMailIt shows (40 megapixels,
    /// 8192 on a side); it can still be saved.
    TooBig,
    /// A type WeMailIt never shows (SVG and others); it can still be saved.
    NotPicture,
    /// Its bytes could not be read as a picture; it can still be saved.
    Unreadable,
}

impl From<PictureState> for PictureStateView {
    fn from(s: PictureState) -> Self {
        match s {
            PictureState::Shown => Self::Shown,
            PictureState::Large => Self::Large,
            PictureState::TooLarge => Self::TooLarge,
            PictureState::TooBig => Self::TooBig,
            PictureState::NotPicture => Self::NotPicture,
            PictureState::Unreadable => Self::Unreadable,
        }
    }
}

/// One picture sent inside a message.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PictureView {
    /// Its attachment index: `GET /mail/messages/{messageId}/pictures/{index}`.
    pub index: u32,
    /// A safe file name (the sender's, sanitised, or `picture-N.ext`).
    pub filename: String,
    /// What it is, by its bytes.
    pub kind: PictureKindView,
    /// The type's short name, e.g. `PNG`.
    pub label: String,
    /// Size in bytes.
    pub size: u64,
    /// Width from the picture's header, when it could be read.
    pub width: Option<u32>,
    /// Height from the picture's header, when it could be read.
    pub height: Option<u32>,
    /// The sender's description (`alt` text), cleaned; show it as text.
    pub description: Option<String>,
    /// Whether it is shown, and if not why.
    pub state: PictureStateView,
}

impl From<Picture> for PictureView {
    fn from(p: Picture) -> Self {
        Self {
            index: p.index,
            filename: p.filename,
            kind: p.kind.into(),
            label: p.kind.label().to_owned(),
            size: p.size,
            width: p.width,
            height: p.height,
            description: p.description,
            state: p.state.into(),
        }
    }
}

/// What Always Load From This Sender can do for a message.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SenderTrustView {
    /// The exact address that would be (or is) trusted; only for a sender
    /// the person's own receiving server verified.
    pub address: Option<String>,
    /// The person's own receiving server verified the sender (DMARC, or an
    /// aligned DKIM signature).
    pub verified: bool,
    /// Always Load From This Sender may be offered (verified, not in Junk,
    /// not added yet).
    pub can_always_load: bool,
    /// The sender was added: load the remote images by themselves (Load
    /// Images) when the message opens. Never in Junk.
    pub always_load: bool,
    /// The sender's id, for `DELETE /mail/trusted-senders/{senderId}`.
    pub trusted_id: Option<String>,
}

impl From<SenderTrust> for SenderTrustView {
    fn from(s: SenderTrust) -> Self {
        Self {
            address: s.address,
            verified: s.verified,
            can_always_load: s.can_always_load,
            always_load: s.always_load,
            trusted_id: s.trusted_id.map(|id| id.to_string()),
        }
    }
}

/// The pictures sent inside a message.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PictureListView {
    /// Message id.
    pub message_id: String,
    /// In message order, at most 256.
    pub pictures: Vec<PictureView>,
    /// The message is in Junk: the pictures are held back in the frame unless
    /// it is loaded with `?inside=true`, and no sender is trusted.
    pub in_junk: bool,
    /// What Always Load From This Sender can do.
    pub sender: SenderTrustView,
}

impl From<PictureList> for PictureListView {
    fn from(l: PictureList) -> Self {
        Self {
            message_id: l.message_id.0.to_string(),
            pictures: l.pictures.into_iter().map(Into::into).collect(),
            in_junk: l.in_junk,
            sender: l.sender.into(),
        }
    }
}

/// A sender whose remote images are always loaded.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrustedSenderView {
    /// For `DELETE /mail/trusted-senders/{senderId}`.
    pub id: String,
    /// The account it was added for.
    pub account_id: String,
    /// The exact address.
    pub address: String,
    /// Unix time it was added.
    pub added_at: i64,
}

impl From<TrustedSender> for TrustedSenderView {
    fn from(t: TrustedSender) -> Self {
        Self {
            id: t.id.to_string(),
            account_id: t.account_id.0.to_string(),
            address: t.address,
            added_at: t.added_at,
        }
    }
}

/// The senders whose remote images are always loaded.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TrustedSendersView {
    /// Newest first.
    pub senders: Vec<TrustedSenderView>,
}

/// The `OpenAPI` schema of a picture or ZIP: binary data (documentation only).
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
#[schema(value_type = String, format = Binary)]
pub struct PictureFile(Vec<u8>);

/// The `413` texts: the message itself could not be downloaded (the list,
/// Always Load From), one picture, or all of them together (Save All).
const TOO_LARGE_MESSAGE: &str = "This message is larger than this server downloads.";
const TOO_LARGE_PICTURE: &str = "This picture is larger than this server hands out.";
const TOO_LARGE_PICTURES: &str = "These pictures are larger than this server hands out at once.";

/// A failure of the engine as the answer, with the stored password's
/// rejection handled; `too_large` is the route's own `413` text.
async fn answer(
    mail: &MailAccess,
    account: wemailit_core::AccountId,
    e: &wemailit_core::MailError,
    too_large: &'static str,
) -> AppError {
    match e.code {
        MailCode::AuthenticationFailed => mail.password_rejected(account, e).await,
        MailCode::TooLarge => AppError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::MessageTooLarge,
            too_large,
        ),
        _ => mail_error(e),
    }
}

/// The pictures sent inside a message.
///
/// Each with its type from its own bytes, size, dimensions, the sender's
/// description and whether it is shown; whether the message is in Junk; and
/// whether Always Load From This Sender is offered or already chosen. The
/// message is not marked as read.
#[utoipa::path(
    get,
    path = "/mail/messages/{messageId}/pictures",
    tag = "mail",
    security(("session" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    responses(
        (status = 200, description = "The pictures", body = PictureListView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`)", body = ApiError),
        (status = 404, description = "`not_found`: no such message of yours", body = ApiError),
        (status = 413, description = "`message_too_large`", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` (more than 300 picture requests of yours in a minute) or `mail_busy` (two picture lists of yours, or four on the server, are being worked out, or the mail connections are busy)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn pictures(
    mail: MailAccess,
    Path(message): Path<String>,
) -> ApiResult<Json<PictureListView>> {
    mail.count_pictures()?;
    let id = MessageId(parse_id(&message)?);
    // The single owner-scoped lookup; also tells which account a rejected
    // password belongs to.
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    // Each list holds the whole message and decodes its pictures: at most
    // two of the person's at once, four on the server.
    let _slot = mail.picture_list_slot()?;
    match mail.mail().message_pictures(id).await {
        Ok(list) => Ok(Json(list.into())),
        Err(e) => Err(answer(&mail, summary.account_id, &e, TOO_LARGE_MESSAGE).await),
    }
}

/// One picture sent inside a message, as it came.
///
/// Always a download (`Content-Disposition: attachment`, sanitised name).
/// The content type comes from the picture's own bytes: `image/png`,
/// `image/jpeg`, `image/gif` or `image/webp`; anything else (SVG included) is
/// `application/octet-stream`. `HEAD` answers `405`.
#[utoipa::path(
    get,
    path = "/mail/messages/{messageId}/pictures/{index}",
    tag = "mail",
    security(("session" = [])),
    params(
        ("messageId" = String, Path, description = "Message id"),
        ("index" = String, Path, description = "The picture's `index` from `GET /mail/messages/{messageId}/pictures`"),
    ),
    responses(
        (status = 200, description = "The picture", content_type = "application/octet-stream", body = PictureFile,
            headers(
                ("Content-Type" = String, description = "`image/png`, `image/jpeg`, `image/gif` or `image/webp` by the bytes; otherwise `application/octet-stream`"),
                ("Content-Disposition" = String, description = "`attachment` with the sanitised file name"),
                ("X-Content-Type-Options" = String, description = "`nosniff`"),
                ("Cache-Control" = String, description = "`no-store`"),
            )),
        (status = 405, description = "`HEAD` is not supported; empty body, `Allow: GET`"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`, such as a link in a message)", body = ApiError),
        (status = 404, description = "`not_found`: no such message of yours, or no such picture in it", body = ApiError),
        (status = 413, description = "`message_too_large`", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` (more than 300 picture requests, or 60 downloads, of yours in a minute) or `mail_busy` (too many downloads at once)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn picture(
    method: Method,
    mail: MailAccess,
    deadline: Option<Extension<ResponseDeadline>>,
    Path((message, index)): Path<(String, String)>,
) -> ApiResult<Response> {
    if method == Method::HEAD {
        return Ok(head_refused());
    }
    mail.count_pictures()?;
    let id = MessageId(parse_id(&message)?);
    let index = parse_index(&index)?;
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    // A download like an attachment: the person's 60 a minute and a slot.
    let slot = mail.begin_download()?;
    let content = match mail.mail().fetch_picture(id, index).await {
        Ok(c) => c,
        Err(e) => return Err(answer(&mail, summary.account_id, &e, TOO_LARGE_PICTURE).await),
    };
    let content_type = content.content_type.unwrap_or("application/octet-stream");
    send_file(
        &mail,
        deadline,
        slot,
        content.data,
        &content.filename,
        content_type,
    )
}

/// Save All on the web: every picture sent inside a message in one ZIP.
///
/// The ZIP only stores (no compression), at most 256 entries and 40 MiB of
/// pictures, with safe, unique names. Always a download. `HEAD` answers `405`.
#[utoipa::path(
    get,
    path = "/mail/messages/{messageId}/picture-archive",
    tag = "mail",
    security(("session" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    responses(
        (status = 200, description = "The ZIP", content_type = "application/zip", body = PictureFile,
            headers(
                ("Content-Disposition" = String, description = "`attachment; filename=\"pictures.zip\"`"),
                ("X-Content-Type-Options" = String, description = "`nosniff`"),
                ("Cache-Control" = String, description = "`no-store`"),
            )),
        (status = 405, description = "`HEAD` is not supported; empty body, `Allow: GET`"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`: a recovery or single sign-on session, or a browser request that is not from the app's own origin (`Sec-Fetch-Site` other than `same-origin`, such as a link in a message)", body = ApiError),
        (status = 404, description = "`not_found`: no such message of yours, or it has no pictures", body = ApiError),
        (status = 413, description = "`message_too_large`: the pictures together are larger than 40 MiB", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` (more than 300 picture requests, or 60 downloads, of yours in a minute) or `mail_busy` (too many downloads at once)", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn picture_archive(
    method: Method,
    mail: MailAccess,
    deadline: Option<Extension<ResponseDeadline>>,
    Path(message): Path<String>,
) -> ApiResult<Response> {
    if method == Method::HEAD {
        return Ok(head_refused());
    }
    mail.count_pictures()?;
    let id = MessageId(parse_id(&message)?);
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    let slot = mail.begin_download()?;
    let archive = match mail.mail().pictures_archive(id).await {
        Ok(a) => a,
        Err(e) => return Err(answer(&mail, summary.account_id, &e, TOO_LARGE_PICTURES).await),
    };
    send_file(
        &mail,
        deadline,
        slot,
        archive.data,
        &archive.filename,
        "application/zip",
    )
}

/// Always Load From This Sender.
///
/// Adds the sender of this message (the exact address, taken from the
/// message) to the senders whose remote images load by themselves, for the
/// message's account. Only for a sender the person's own receiving server
/// verified, and never in Junk (`409`). Loading itself stays Load Images
/// (`POST /mail/messages/{messageId}/images`).
#[utoipa::path(
    post,
    path = "/mail/messages/{messageId}/trusted-sender",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    responses(
        (status = 200, description = "Added (or already there)", body = TrustedSenderView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such message of yours", body = ApiError),
        (status = 409, description = "`conflict`: the message is in Junk, or its sender is not verified. Nothing was added", body = ApiError),
        (status = 413, description = "`message_too_large`", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn trust_sender(
    mail: MailAccess,
    Path(message): Path<String>,
) -> ApiResult<Json<TrustedSenderView>> {
    mail.count_pictures()?;
    let id = MessageId(parse_id(&message)?);
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    match mail.mail().allow_sender_images(id).await {
        Ok(sender) => {
            // Only an addition is recorded (pressing it twice adds nothing).
            if sender.added_now {
                if let Err(err) = mail
                    .audit_mail(
                        "mail.image_sender_added",
                        serde_json::json!({ "account": sender.account_id.0, "sender": sender.id }),
                    )
                    .await
                {
                    tracing::error!(error = ?err, "recording an always-load sender failed");
                }
            }
            Ok(Json(sender.into()))
        }
        Err(e) if e.code == MailCode::Refused => Err(AppError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            if e.message == REFUSED_IN_JUNK {
                REFUSED_IN_JUNK
            } else {
                "WeMailIt cannot confirm who sent this message, so images cannot always be \
                 loaded from this sender."
            },
        )),
        Err(e) => Err(answer(&mail, summary.account_id, &e, TOO_LARGE_MESSAGE).await),
    }
}

/// The senders whose remote images are always loaded (Settings → Mail).
#[utoipa::path(
    get,
    path = "/mail/trusted-senders",
    tag = "mail",
    security(("session" = [])),
    responses(
        (status = 200, description = "The senders, newest first", body = TrustedSendersView),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden`", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn trusted_senders(mail: MailAccess) -> ApiResult<Json<TrustedSendersView>> {
    mail.count_pictures()?;
    let senders = mail
        .mail()
        .trusted_senders()
        .await
        .map_err(|e| mail_error(&e))?;
    Ok(Json(TrustedSendersView {
        senders: senders.into_iter().map(Into::into).collect(),
    }))
}

/// Stops loading remote images by themselves from a sender. Nothing else
/// changes; the sender's messages open with images blocked again.
#[utoipa::path(
    delete,
    path = "/mail/trusted-senders/{senderId}",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("senderId" = String, Path, description = "The sender's `id`")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "`unauthenticated`", body = ApiError),
        (status = 403, description = "`forbidden` or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such sender of yours", body = ApiError),
        (status = 429, description = "`rate_limited`", body = ApiError),
    )
)]
pub async fn remove_trusted_sender(
    mail: MailAccess,
    Path(sender): Path<String>,
) -> ApiResult<StatusCode> {
    mail.count_pictures()?;
    let sender = parse_id(&sender)?;
    match mail.mail().remove_trusted_sender(sender).await {
        Ok(()) => {
            if let Err(err) = mail
                .audit_mail(
                    "mail.image_sender_removed",
                    serde_json::json!({ "sender": sender }),
                )
                .await
            {
                tracing::error!(error = ?err, "recording an always-load sender removal failed");
            }
            Ok(StatusCode::NO_CONTENT)
        }
        Err(e) if e.code == MailCode::NotFound => Err(not_found()),
        Err(e) => Err(mail_error(&e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_views_name_kinds_and_states_in_snake_case() {
        let view = PictureView::from(Picture {
            index: 3,
            filename: "a.png".into(),
            kind: PictureKind::Webp,
            size: 10,
            width: Some(1),
            height: None,
            description: None,
            state: PictureState::TooBig,
        });
        let json = serde_json::to_value(view).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "index": 3, "filename": "a.png", "kind": "webp", "label": "WebP",
                "size": 10, "width": 1, "height": null, "description": null,
                "state": "too_big"
            })
        );
        let sender = serde_json::to_value(SenderTrustView::from(SenderTrust {
            address: Some("a@b.example".into()),
            verified: true,
            can_always_load: false,
            always_load: true,
            trusted_id: Some(7),
        }))
        .unwrap();
        assert_eq!(sender["trustedId"], "7");
        assert_eq!(sender["alwaysLoad"], true);
    }
}
