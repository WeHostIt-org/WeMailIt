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
//! notice. The raw HTML is never sent.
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

use std::sync::LazyLock;

use axum::{
    body::Body,
    extract::Path,
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
};
use base64::Engine as _;
use wemailit_core::{ErrorCode as MailCode, HtmlOutcome, HtmlProblem, MessageId};

use super::error::{AppError, ErrorCode};
use super::mail::{mail_error, parse_id, MailAccess};

/// Marks a response as a mail frame document: the security headers layer
/// then sets [`frame_csp`] and `X-Frame-Options: SAMEORIGIN` instead of the
/// API's policy (which forbids framing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameDocument;

/// The frame document's only style sheet: a light page (most HTML mail is
/// designed for one), readable type, images and tables kept within the width,
/// blocked images shown as a dashed outline with their `alt` text, links whose
/// address was removed shown as plain text, and a
/// visible focus ring for keyboard use. Element and attribute selectors plus
/// two `wm-` classes of the document's own; mail cannot carry `class`
/// attributes, so it cannot use them.
pub const FRAME_STYLE: &str = "\
:root{color-scheme:light}\
html{background:#ffffff;color:#1d2125}\
body{margin:0;padding:16px;font:14px/1.5 system-ui,-apple-system,\"Segoe UI\",Roboto,\
\"Helvetica Neue\",Arial,sans-serif;overflow-wrap:break-word}\
img{max-width:100%;height:auto}\
img:not([src]){display:inline-block;min-width:24px;min-height:24px;\
outline:1px dashed #8a949e;outline-offset:-1px;color:#5b6570;font-size:12px}\
table{max-width:100%}\
pre{white-space:pre-wrap}\
a{color:#0a6c94}\
a:not([href]){color:inherit;text-decoration:none}\
a:focus-visible{outline:2px solid #0a6c94;outline-offset:2px}\
.wm-notice{margin:0 0 12px;color:#5b6570;font-size:13px}\
.wm-text{margin:0;font:inherit;white-space:pre-wrap}";

/// The content policy of the frame document (see the module docs).
pub fn frame_csp() -> &'static str {
    static CSP: LazyLock<String> = LazyLock::new(|| {
        let hash = ring::digest::digest(&ring::digest::SHA256, FRAME_STYLE.as_bytes());
        let hash = base64::engine::general_purpose::STANDARD.encode(hash.as_ref());
        format!(
            "default-src 'none'; img-src data:; style-src 'sha256-{hash}'; \
             style-src-attr 'unsafe-inline'; base-uri 'none'; form-action 'none'; \
             frame-ancestors 'self'; sandbox allow-popups allow-popups-to-escape-sandbox"
        )
    });
    &CSP
}

/// Text escaped for an HTML text node or a double-quoted attribute.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            // NUL is not allowed in HTML text.
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// A complete frame document around `body`, which must be sanitised HTML or
/// escaped text.
fn document(body: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
         <meta name=\"referrer\" content=\"no-referrer\">\
         <style>{FRAME_STYLE}</style></head><body>{body}</body></html>"
    )
}

/// The text shown instead of the HTML, with a notice saying why.
fn text_document(notice: Option<&str>, text: Option<&str>) -> String {
    let mut body = String::new();
    if let Some(n) = notice {
        body.push_str("<p class=\"wm-notice\">");
        body.push_str(&escape(n));
        body.push_str("</p>");
    }
    match text {
        Some(t) => {
            body.push_str("<pre class=\"wm-text\">");
            body.push_str(&escape(t));
            body.push_str("</pre>");
        }
        None => body.push_str("<p class=\"wm-notice\">This message has no text.</p>"),
    }
    document(&body)
}

/// Why the HTML is not shown, for people.
pub fn problem_notice(problem: HtmlProblem) -> &'static str {
    match problem {
        HtmlProblem::TooLarge => {
            "This message's formatting is too large to show safely. Showing its text."
        }
        HtmlProblem::TooComplex => {
            "This message's formatting is too complex to show safely. Showing its text."
        }
        HtmlProblem::TimedOut => {
            "This message's formatting took too long to prepare. Showing its text."
        }
        HtmlProblem::Unsafe => {
            "This message's formatting could not be shown safely. Showing its text."
        }
    }
}

/// Shown when every display slot is taken.
const BUSY_NOTICE: &str =
    "The server is busy preparing other messages, so this message's formatting is not shown. \
     Showing its text.";

/// A frame document response with `status`.
fn respond(status: StatusCode, html: String) -> Response {
    let mut res = Response::new(Body::from(html));
    *res.status_mut() = status;
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
    // Nothing in the document may make the browser resolve names ahead of use.
    h.insert("x-dns-prefetch-control", HeaderValue::from_static("off"));
    res.extensions_mut().insert(FrameDocument);
    res
}

/// An error shown inside the frame: its status, and its fixed message as text.
fn error_document(err: AppError) -> Response {
    match err {
        AppError::Api { status, body } => respond(
            status,
            document(&format!(
                "<p class=\"wm-notice\">{}</p>",
                escape(&body.message)
            )),
        ),
        AppError::Internal(err) => {
            tracing::error!(error = %format!("{err:#}"), "request failed");
            respond(
                StatusCode::INTERNAL_SERVER_ERROR,
                document("<p class=\"wm-notice\">Something went wrong on the server.</p>"),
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
    params(("messageId" = String, Path, description = "Message id")),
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
) -> Response {
    if method == Method::HEAD {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
        res.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET"));
        return res;
    }
    if !is_frame_load(&headers) {
        return AppError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "Messages are shown only inside WeMailIt.",
        )
        .into_response();
    }
    match build(&mail, &message).await {
        Ok(html) => respond(StatusCode::OK, html),
        Err(err) => error_document(err),
    }
}

async fn build(mail: &MailAccess, message: &str) -> Result<String, AppError> {
    let id = MessageId(parse_id(message).map_err(|_| super::mail::not_found())?);
    // The single owner-scoped lookup; also tells which account a rejected
    // password belongs to.
    let summary = mail.mail().message(id).await.map_err(|e| mail_error(&e))?;
    let rejected = |e: &wemailit_core::MailError| e.code == MailCode::AuthenticationFailed;
    let notice = match mail.mail().render_html(id).await {
        Ok(r) => match r.outcome {
            HtmlOutcome::Shown(safe) => return Ok(document(&safe.html)),
            HtmlOutcome::NoHtml => None,
            HtmlOutcome::NotShown(problem) => Some(problem_notice(problem)),
        },
        // All display slots are taken: the text needs no sanitising.
        Err(e) if e.code == MailCode::Busy => Some(BUSY_NOTICE),
        Err(e) if rejected(&e) => return Err(mail.password_rejected(summary.account_id).await),
        Err(e) => return Err(mail_error(&e)),
    };
    let body = match mail.mail().fetch_body(id).await {
        Ok(b) => b,
        Err(e) if rejected(&e) => return Err(mail.password_rejected(summary.account_id).await),
        Err(e) => return Err(mail_error(&e)),
    };
    Ok(text_document(notice, body.text.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_escaped_and_never_markup() {
        let doc = text_document(Some("<b>"), Some("<script>alert(1)</script> & \"x\" 'y'\0"));
        assert!(!doc.contains("<script"), "{doc}");
        assert!(doc.contains(
            "&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;x&quot; &#39;y&#39;\u{FFFD}"
        ));
        assert!(doc.contains("<p class=\"wm-notice\">&lt;b&gt;</p>"));
        assert!(text_document(None, None).contains("This message has no text."));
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
        let doc = document("");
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
