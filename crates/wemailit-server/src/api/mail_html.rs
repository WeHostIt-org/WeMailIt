//! Showing HTML mail: `GET /mail/messages/{messageId}/html`, the document the
//! web client's reading pane loads into a sandboxed frame.
//!
//! # Access
//!
//! The mail access class ([`Access::Mail`](super::Access::Mail)) and the same
//! rules as reading a message's text (`GET /mail/messages/{messageId}/body`):
//! only the signed-in person's own messages, within the accounts the session may
//! open; another person's message, a missing one and a malformed id all answer
//! the same `404`; recovery and single sign-on sessions get `403`.
//!
//! **How the frame authenticates.** The reading pane puts this route's URL in
//! the `src` of an `<iframe sandbox>` on the app's own page. Loading a frame is
//! a same-origin, same-site navigation started by the app, so the browser sends
//! the `SameSite=Lax` session cookie with it, like any other request from the
//! app. Nothing inside the frame needs to authenticate: the document has no
//! subresources at all (images are embedded as `data:` URLs by the sanitiser,
//! and the policy below forbids loading anything else), so the cookies that a
//! frame with an opaque origin would not send are never needed. There is
//! therefore no token in the URL, and nothing to leak, replay or log. Requests
//! that a browser marks as anything but a same-origin frame load
//! (`Sec-Fetch-Dest` other than `iframe`, `Sec-Fetch-Site` other than
//! `same-origin`) are refused with `403`, so another site cannot open the
//! document as a top-level page with the person's cookie either (it could only
//! have shown the person their own message, without script).
//!
//! # The document
//!
//! A complete HTML document: a fixed head (character set, `no-referrer`, the
//! fixed style sheet [`FRAME_STYLE`]) and a body that is either the sanitised
//! HTML ([`wemailit_core::OwnerHandle::render_html`]) or, when the message has no
//! HTML or it cannot be shown safely, the plain text, escaped, with a short
//! notice. The raw HTML is never sent. The document, its style sheet, its
//! policy and its headers are [`wemailit_core::frame_document`]'s, which the
//! desktop app's mail frame uses too.
//!
//! # Response headers
//!
//! The security headers layer gives this response (marked with
//! [`FrameDocument`]) the policy [`frame_csp`] instead of the API's:
//!
//! - `default-src 'none'`: nothing is loaded, no script, no font, no frame, no
//!   connection;
//! - `img-src data:`: only the embedded images;
//! - `style-src 'sha256-…'` (only [`FRAME_STYLE`]) and `style-src-attr
//!   'unsafe-inline'` (the sanitised `style` attributes; a browser without
//!   `style-src-attr` blocks them instead);
//! - `base-uri 'none'`, `form-action 'none'`;
//! - `frame-ancestors 'self'`: only the app may frame it (and
//!   `X-Frame-Options: SAMEORIGIN` for old browsers);
//! - `sandbox allow-popups allow-popups-to-escape-sandbox`: the same sandbox as
//!   the frame's attribute, also when the document is opened on its own.
//!
//! Also `Content-Type: text/html; charset=utf-8`, `X-Content-Type-Options:
//! nosniff`, `Cache-Control: no-store`, `Referrer-Policy: no-referrer`,
//! `Cross-Origin-Resource-Policy: same-origin`, `Accept-Ranges: none`,
//! `X-DNS-Prefetch-Control: off`. `HEAD` answers `405` (it would sanitise
//! only to send headers).

// Handler errors are documents with the status listed in the `#[utoipa::path]`.
#![allow(clippy::missing_errors_doc)]

use axum::{
    body::Body,
    extract::{Path, Query},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use wemailit_core::frame_document::{
    document, notice_document, text_document, Page, FRAME_HEADERS,
};
use wemailit_core::pictures::FrameOptions;
use wemailit_core::{ErrorCode as MailCode, HtmlOutcome, MessageId};

// The document, its style sheet and its policy are shared with the desktop app.
pub use wemailit_core::frame_document::{frame_csp, problem_notice, FRAME_STYLE};

use super::error::{AppError, ErrorCode};
use super::mail::{mail_error, parse_id, MailAccess};

/// Marks a response as a mail frame document: the security headers layer
/// then sets [`frame_csp`] and `X-Frame-Options: SAMEORIGIN` instead of the
/// API's policy (which forbids framing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameDocument;

/// Shown when every display slot is taken.
const BUSY_NOTICE: &str =
    "The server is busy preparing other messages, so this message's formatting is not shown. \
     Showing its text.";

/// A frame document response with `status`: the shared
/// [`FRAME_HEADERS`](wemailit_core::frame_document::FRAME_HEADERS).
fn respond(status: StatusCode, html: String) -> Response {
    let mut res = Response::new(Body::from(html));
    *res.status_mut() = status;
    let h = res.headers_mut();
    for (name, value) in FRAME_HEADERS {
        h.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    res.extensions_mut().insert(FrameDocument);
    res
}

/// An error shown inside the frame: its status, and its fixed message as text.
fn error_document(err: AppError, page: Page) -> Response {
    match err.calm() {
        AppError::Api { status, body } => respond(status, notice_document(&body.message, page)),
        AppError::Internal(err) => {
            tracing::error!(error = %format!("{err:#}"), "request failed");
            respond(
                StatusCode::INTERNAL_SERVER_ERROR,
                notice_document("Something went wrong on the server.", page),
            )
        }
    }
}

/// The browser's own statement of what the request is (`Sec-Fetch-*`), when
/// it gives one: only a same-origin frame load is answered.
fn is_frame_load(headers: &HeaderMap) -> bool {
    let value = |name: &str| headers.get(name).map(|v| v.to_str().unwrap_or("?"));
    value("sec-fetch-dest").is_none_or(|d| d == "iframe")
        && value("sec-fetch-site").is_none_or(|s| s == "same-origin")
}

/// The `OpenAPI` schema of the document (documentation only).
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
#[schema(value_type = String)]
pub struct MessageDocument(String);

/// A message as a document for the reading pane's sandboxed frame: the
/// sanitised HTML, or the plain text with a notice when the message has no
/// HTML or it cannot be shown safely. Never the raw HTML. Load it only as the
/// `src` of `<iframe sandbox="allow-popups allow-popups-to-escape-sandbox">`;
/// browsers that say the request is anything else get `403`. Errors are
/// documents too. `HEAD` answers `405`.
#[utoipa::path(
    get,
    path = "/mail/messages/{messageId}/html",
    tag = "mail",
    security(("session" = [])),
    params(("messageId" = String, Path, description = "Message id"), FrameQuery),
    responses(
        (status = 200, description = "The document", content_type = "text/html", body = MessageDocument,
            headers(
                ("Content-Security-Policy" = String, description = "`default-src 'none'; img-src data:; style-src 'sha256-…'; style-src-attr 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'; sandbox allow-popups allow-popups-to-escape-sandbox`"),
                ("X-Frame-Options" = String, description = "`SAMEORIGIN`"),
                ("X-Content-Type-Options" = String, description = "`nosniff`"),
                ("Cache-Control" = String, description = "`no-store`"),
                ("Referrer-Policy" = String, description = "`no-referrer`"),
                ("Accept-Ranges" = String, description = "`none`"),
            )),
        (status = 401, description = "`unauthenticated` (JSON); a document when the mail server rejected the stored password of a Mailbox Login session (the session has ended)", body = super::error::ApiError),
        (status = 403, description = "`forbidden` (JSON): a recovery or single sign-on session, or not a same-origin frame load", body = super::error::ApiError),
        (status = 404, description = "A document: no such message of yours", content_type = "text/html", body = MessageDocument),
        (status = 405, description = "`HEAD` is not supported; empty body, `Allow: GET`"),
        (status = 413, description = "A document: the message is larger than this server downloads", content_type = "text/html", body = MessageDocument),
        (status = 422, description = "A document: the mail server rejected the stored password", content_type = "text/html", body = MessageDocument),
        (status = 429, description = "A document: the mail connections are busy (busy display slots give the text instead)", content_type = "text/html", body = MessageDocument),
        (status = 502, description = "A document: the mail server could not be reached", content_type = "text/html", body = MessageDocument),
        (status = 504, description = "A document: the mail server did not answer in time", content_type = "text/html", body = MessageDocument),
    )
)]
pub async fn message_document(
    method: Method,
    headers: HeaderMap,
    mail: MailAccess,
    Path(message): Path<String>,
    Query(query): Query<FrameQuery>,
) -> Response {
    serve(
        &method,
        &headers,
        &mail,
        &message,
        query.options(false),
        query.page(),
    )
    .await
}

/// How the document is asked for (pictures in mail).
#[derive(Debug, Clone, Copy, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FrameQuery {
    /// Show Large Pictures: the pictures sent inside the message up to
    /// 15 MiB each and 40 MiB together (instead of 2 MiB and 5 MiB).
    pub large: Option<bool>,
    /// Show Pictures Sent Inside: in Junk, the pictures sent inside the
    /// message are held back unless this is `true`. Remote images are never
    /// loaded in Junk, whatever this says.
    pub inside: Option<bool>,
    /// The reader's theme is dark: the document is dark too, with the
    /// message's own colours changed to stay readable on it. The policy and
    /// everything else about the document are the same.
    pub dark: Option<bool>,
}

impl FrameQuery {
    fn page(self) -> Page {
        Page::dark_if(self.dark.unwrap_or(false))
    }

    fn options(self, with_images: bool) -> FrameOptions {
        FrameOptions {
            with_images,
            large: self.large.unwrap_or(false),
            inside: self.inside.unwrap_or(false),
        }
    }
}

/// The same document with the remote images that Load Images
/// (`POST /mail/messages/{messageId}/images`) fetched in the last 10 minutes
/// embedded as `data:` URLs; without such a load (or for a message in Junk),
/// exactly `GET /mail/messages/{messageId}/html`. Nothing is fetched by this
/// request, and the document's policy is the same (`img-src data:`): it still
/// loads nothing.
#[utoipa::path(
    get,
    path = "/mail/messages/{messageId}/html/with-images",
    tag = "mail",
    security(("session" = [])),
    params(("messageId" = String, Path, description = "Message id"), FrameQuery),
    responses(
        (status = 200, description = "The document", content_type = "text/html", body = MessageDocument,
            headers(
                ("Content-Security-Policy" = String, description = "The same policy as `GET /mail/messages/{messageId}/html`"),
                ("X-Frame-Options" = String, description = "`SAMEORIGIN`"),
                ("X-Content-Type-Options" = String, description = "`nosniff`"),
                ("Cache-Control" = String, description = "`no-store`"),
                ("Referrer-Policy" = String, description = "`no-referrer`"),
                ("Accept-Ranges" = String, description = "`none`"),
            )),
        (status = 401, description = "As `GET /mail/messages/{messageId}/html`", body = super::error::ApiError),
        (status = 403, description = "`forbidden` (JSON): a recovery or single sign-on session, or not a same-origin frame load", body = super::error::ApiError),
        (status = 404, description = "A document: no such message of yours", content_type = "text/html", body = MessageDocument),
        (status = 405, description = "`HEAD` is not supported; empty body, `Allow: GET`"),
        (status = 413, description = "A document: the message is larger than this server downloads", content_type = "text/html", body = MessageDocument),
        (status = 422, description = "A document: the mail server rejected the stored password", content_type = "text/html", body = MessageDocument),
        (status = 429, description = "A document: the mail connections are busy", content_type = "text/html", body = MessageDocument),
        (status = 502, description = "A document: the mail server could not be reached", content_type = "text/html", body = MessageDocument),
        (status = 504, description = "A document: the mail server did not answer in time", content_type = "text/html", body = MessageDocument),
    )
)]
pub async fn message_document_with_images(
    method: Method,
    headers: HeaderMap,
    mail: MailAccess,
    Path(message): Path<String>,
    Query(query): Query<FrameQuery>,
) -> Response {
    serve(
        &method,
        &headers,
        &mail,
        &message,
        query.options(true),
        query.page(),
    )
    .await
}

async fn serve(
    method: &Method,
    headers: &HeaderMap,
    mail: &MailAccess,
    message: &str,
    options: FrameOptions,
    page: Page,
) -> Response {
    if *method == Method::HEAD {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
        res.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET"));
        return res;
    }
    if !is_frame_load(headers) {
        return AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "Messages are shown only inside WeMailIt.",
        )
        .into_response();
    }
    match build(mail, message, options, page).await {
        Ok(html) => respond(StatusCode::OK, html),
        Err(err) => error_document(err, page),
    }
}

async fn build(
    mail: &MailAccess,
    message: &str,
    options: FrameOptions,
    page: Page,
) -> Result<String, AppError> {
    let id = MessageId(parse_id(message).map_err(|_| super::mail::not_found())?);
    // The single owner-scoped lookup; also tells which account a rejected
    // password belongs to.
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    let rejected = |e: &wemailit_core::MailError| e.code == MailCode::AuthenticationFailed;
    let rendered = mail.mail().render_frame_html(id, options).await;
    let notice = match rendered {
        Ok(r) => match r.outcome {
            HtmlOutcome::Shown(safe) => return Ok(document(&safe.html, page)),
            HtmlOutcome::NoHtml => None,
            HtmlOutcome::NotShown(problem) => Some(problem_notice(problem)),
        },
        // All display slots are taken: the text needs no sanitising.
        Err(e) if e.code == MailCode::Busy => Some(BUSY_NOTICE),
        Err(e) if rejected(&e) => return Err(mail.password_rejected(summary.account_id, &e).await),
        Err(e) => return Err(mail_error(&e)),
    };
    let body = match mail.mail().fetch_body(id).await {
        Ok(b) => b,
        Err(e) if rejected(&e) => return Err(mail.password_rejected(summary.account_id, &e).await),
        Err(e) => return Err(mail_error(&e)),
    };
    Ok(text_document(notice, body.text.as_deref(), page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_escaped_and_never_markup() {
        let doc = text_document(
            Some("<b>"),
            Some("<script>alert(1)</script> & \"x\" 'y'\0"),
            Page::Light,
        );
        assert!(!doc.contains("<script"), "{doc}");
        assert!(doc.contains(
            "&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;x&quot; &#39;y&#39;\u{FFFD}"
        ));
        assert!(doc.contains("<p class=\"wm-notice\">&lt;b&gt;</p>"));
        assert!(text_document(None, None, Page::Light).contains("This message has no text."));
    }

    #[test]
    fn the_policy_allows_exactly_the_fixed_style_sheet() {
        let csp = frame_csp();
        assert!(csp.starts_with("default-src 'none'; img-src data:; style-src 'sha256-"));
        assert!(csp.contains("frame-ancestors 'self'"));
        assert!(csp.contains("sandbox allow-popups allow-popups-to-escape-sandbox"));
        assert!(!csp.contains("script-src"));
        assert!(!csp.contains("allow-scripts") && !csp.contains("allow-same-origin"));
        // The hash is of the exact text inside <style>.
        let doc = document("", Page::Light);
        let inner = doc
            .split("<style>")
            .nth(1)
            .and_then(|s| s.split("</style>").next())
            .unwrap();
        assert_eq!(inner, FRAME_STYLE);
        // Mail cannot use the document's classes: they are not allowed on mail.
        assert!(!FRAME_STYLE.contains("</"));
    }

    #[test]
    fn only_same_origin_frame_loads_are_answered() {
        let mut h = HeaderMap::new();
        assert!(
            is_frame_load(&h),
            "non-browser clients send no Sec-Fetch headers"
        );
        h.insert("sec-fetch-dest", HeaderValue::from_static("iframe"));
        h.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        assert!(is_frame_load(&h));
        for (name, value) in [
            ("sec-fetch-dest", "document"),
            ("sec-fetch-dest", "image"),
            ("sec-fetch-dest", "empty"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "same-site"),
            ("sec-fetch-site", "none"),
        ] {
            let mut bad = h.clone();
            bad.insert(name, HeaderValue::from_static(value));
            assert!(!is_frame_load(&bad), "{name}: {value}");
        }
    }
}
