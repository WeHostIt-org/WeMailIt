//! Load Images: `POST /mail/messages/{messageId}/images`, which fetches the
//! remote pictures of one message for the reading pane, and the document with
//! them, `GET /mail/messages/{messageId}/html/with-images`
//! ([`super::mail_html::message_document_with_images`]).
//!
//! # Not an open proxy
//!
//! The request names a message, never an address: the server fetches only the
//! picture addresses the sanitiser listed from that stored message (at most
//! 50), only for the signed-in person's own message within the accounts the
//! session may open (a Mailbox Login session: only its account), and never for
//! a message in Junk. How each picture is fetched (public addresses on ports
//! 80 and 443 only, every redirect checked again, no cookie, `Referer` or
//! client address, size and time limits, picture types by their bytes) is
//! [`wemailit_core::remote_images`]'s.
//!
//! # Access and limits
//!
//! The mail access class, like reading a message; CSRF-protected like every
//! `POST`. Each request counts towards the person's `mail_images` limit (30 a
//! minute) before anything is looked at. One load per person runs at a time,
//! and at most 8 on the server: others answer `429 mail_busy` without asking
//! any site. On top of that, the engine lets one person's loads send at most
//! 300 picture requests a minute (pictures and redirects), one message at
//! most 70 (50 pictures and 20 redirects), and one site get at most 6
//! requests at once and 600 a minute from the whole server; pictures held
//! back by these limits are reported as `limited`. Addresses in
//! `WEMAILIT_IMAGES_DENY` are never fetched from.
//!
//! # Nothing is remembered
//!
//! The pictures and the document made with them are kept in the server's
//! memory for 10 minutes, for this person and message only, so that the frame
//! can show them and Try Again fetches only the pictures that failed. Opening
//! the message again shows it with images blocked.

// Handler errors are the `ApiError` responses listed in the `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{extract::Path, http::StatusCode, Json};
use serde::Serialize;
use utoipa::ToSchema;
use wemailit_core::{ErrorCode as MailCode, MessageId, PictureFailure, RemoteImagesReport};

use super::error::{ApiError, ApiResult, AppError, ErrorCode};
use super::mail::{mail_error, parse_id, MailAccess};
use super::send::mail_busy;

/// Why remote images could not be loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PictureFailureView {
    /// The site answered that there is no such picture.
    NotFound,
    /// Not a PNG, JPEG, GIF or WebP picture (for example SVG).
    NotPicture,
    /// Larger than the server's image limits.
    TooLarge,
    /// The site did not answer in time.
    TimedOut,
    /// The site could not be reached, or is not one WeMailIt fetches from.
    Unreachable,
    /// Held back by the server's own limits on fetching (requests per
    /// message, per person or per site): nothing was asked of the site for it.
    /// Try Again later may load it.
    Limited,
}

impl From<PictureFailure> for PictureFailureView {
    fn from(f: PictureFailure) -> Self {
        match f {
            PictureFailure::NotFound => Self::NotFound,
            PictureFailure::NotPicture => Self::NotPicture,
            PictureFailure::TooLarge => Self::TooLarge,
            PictureFailure::TimedOut => Self::TimedOut,
            PictureFailure::Unreachable => Self::Unreachable,
            PictureFailure::Limited => Self::Limited,
        }
    }
}

/// What Load Images did. Counts are of images in the message (one address
/// used twice counts twice).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemoteImagesView {
    /// Remote images in the message.
    pub total: u32,
    /// Shown now: load `GET /mail/messages/{messageId}/html/with-images` in
    /// the frame.
    pub loaded: u32,
    /// Could not be loaded; `reasons` says why.
    pub failed: u32,
    /// Past the first 50 picture addresses: never fetched, still blocked.
    pub left_out: u32,
    /// Why images failed, each reason once.
    pub reasons: Vec<PictureFailureView>,
    /// Whether any remote site was asked: the sender may then know the
    /// message was opened, even if no picture arrived.
    pub asked: bool,
}

impl From<RemoteImagesReport> for RemoteImagesView {
    fn from(r: RemoteImagesReport) -> Self {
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

/// Load the remote images of one message (Load Images), for this message only.
///
/// The server fetches the pictures the message names itself; the browser
/// never contacts the sender's sites. Try Again (the same request) fetches
/// only the pictures that failed. Then show
/// `GET /mail/messages/{messageId}/html/with-images` in the frame.
#[utoipa::path(
    post,
    path = "/mail/messages/{messageId}/images",
    tag = "mail",
    security(("session" = [], "csrf" = [])),
    params(("messageId" = String, Path, description = "Message id")),
    responses(
        (status = 200, description = "Done; see the counts", body = RemoteImagesView),
        (status = 401, description = "`unauthenticated`, also when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = ApiError),
        (status = 403, description = "`forbidden` (a recovery or single sign-on session) or `csrf_rejected`", body = ApiError),
        (status = 404, description = "`not_found`: no such message of yours", body = ApiError),
        (status = 409, description = "`conflict`: the message is in Junk, where images are never loaded. Nothing was fetched", body = ApiError),
        (status = 413, description = "`message_too_large`", body = ApiError),
        (status = 422, description = "`mail_authentication_failed`", body = ApiError),
        (status = 429, description = "`rate_limited` (too many loads in the last minute) or `mail_busy` (another load of yours, or as many as the server runs at once, is running). Nothing was fetched", body = ApiError),
        (status = 502, description = "`mail_server_unavailable`", body = ApiError),
        (status = 504, description = "`mail_server_timeout`", body = ApiError),
    )
)]
pub async fn load_images(
    mail: MailAccess,
    Path(message): Path<String>,
) -> ApiResult<Json<RemoteImagesView>> {
    mail.count_images()?;
    let id = MessageId(parse_id(&message)?);
    // The single owner-scoped lookup; also tells which account a rejected
    // password belongs to.
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    match mail.mail().load_remote_images(id).await {
        Ok(report) => Ok(Json(report.into())),
        Err(e) => Err(match e.code {
            MailCode::Refused => AppError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "Images are never loaded in Junk.",
            ),
            MailCode::Busy => mail_busy("Images were not loaded: the server is busy."),
            MailCode::AuthenticationFailed => mail.password_rejected(summary.account_id, &e).await,
            _ => mail_error(&e),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_names_the_reasons() {
        let view: RemoteImagesView = RemoteImagesReport {
            total: 4,
            loaded: 1,
            failed: 3,
            left_out: 0,
            reasons: vec![PictureFailure::NotFound, PictureFailure::TimedOut],
            asked: true,
        }
        .into();
        let json = serde_json::to_value(view).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "total": 4, "loaded": 1, "failed": 3, "leftOut": 0,
                "reasons": ["not_found", "timed_out"], "asked": true
            })
        );
        for f in [
            PictureFailure::NotFound,
            PictureFailure::NotPicture,
            PictureFailure::TooLarge,
            PictureFailure::TimedOut,
            PictureFailure::Unreachable,
            PictureFailure::Limited,
        ] {
            assert_eq!(
                serde_json::to_value(PictureFailureView::from(f)).unwrap(),
                f.as_str()
            );
        }
    }
}
