//! The mail frame: HTML mail in the reading pane's sandboxed frame, served by a
//! custom URI scheme of the app's own ([`SCHEME`]), the desktop's counterpart of
//! the server's `GET /mail/messages/{messageId}/html`.
//!
//! **Address.** One message per address, by its id only:
//! `http://wemailit-mail.localhost/{messageId}` on Windows (how Tauri presents a
//! custom scheme to `WebView2`), `wemailit-mail://localhost/{messageId}` elsewhere.
//! The window builds it from the id (`web/src/api/tauri.ts`). The same
//! address with `-images` after the id (`/{messageId}-images`) is the document
//! with the pictures Load Images fetched (`mail_load_images`), the server's
//! `GET /mail/messages/{messageId}/html/with-images`; nothing is fetched by
//! showing it. `-large` after that (Show Large Pictures) and `-inside` last
//! (Show Pictures Sent Inside, for Junk) are the server's `?large=true` and
//! `?inside=true`; each suffix at most once and in that order.
//!
//! **What it answers** ([`answer`]): for `GET` of a plain positive id (digits,
//! no sign, no leading zero, no query) of a message of the local owner, the same
//! document the server sends: the engine's sanitised HTML (sanitised in the
//! helper process `engine_host` sets up), or the text with a notice when the
//! message has no HTML or it cannot be shown safely, built by
//! [`wemailit_core::frame_document`] as on the server, with the server's headers
//! ([`FRAME_HEADERS`]: `text/html; charset=utf-8`, `nosniff`, `no-store`,
//! `no-referrer`, …) and its content policy ([`frame_csp_for`]: nothing loads but
//! embedded images and the fixed style sheet, no script, `sandbox` without
//! `allow-scripts` or `allow-same-origin`). An engine error is a short document
//! with the status and fixed text the commands use. Anything else (another
//! method, a query, another path, another host, another webview) gets an empty
//! `400` or `404`.
//!
//! **Differences from the server.** The policy's `frame-ancestors` names the app
//! window's origin (`http://tauri.localhost` in the app, the development server in
//! development) instead of `'self'`: the frame's origin is the scheme's, not the
//! window's, so `'self'` would forbid the window to show it. For the same reason
//! there is no `X-Frame-Options: SAMEORIGIN`. No `Sec-Fetch-*` check: the scheme
//! exists only inside the app, and only the main webview is answered.
//!
//! **No IPC from the frame.** The frame's address is a different origin from the
//! window's, and the frame is sandboxed without `allow-same-origin` (its origin is
//! opaque: requests from it carry `Origin: null`, which Tauri's IPC refuses) and
//! without `allow-scripts` (no script can run in it, by the frame attribute and by
//! the policy's `sandbox` and `default-src 'none'`). Tauri's own scripts are
//! injected into the main frame only. The capability (`capabilities/default.json`)
//! lists no remote URL and nothing for this scheme.
//!
//! Logs carry the protocol name and an error code only.

use std::time::Duration;

use tauri::http::{HeaderName, HeaderValue, Method, Response, StatusCode, Uri};
use wemailit_core::frame_document::{
    document, frame_csp_for, notice_document, problem_notice, text_document, Page, FRAME_HEADERS,
};
use wemailit_core::pictures::FrameOptions;
use wemailit_core::{ErrorCode as MailCode, HtmlOutcome, MessageId};

use crate::commands::error::{mail_error, CommandError, ErrorCode};
use crate::commands::MailHost;

/// The scheme's name.
pub const SCHEME: &str = "wemailit-mail";

/// The path suffix of the document with the images Load Images fetched
/// (`/{messageId}-images`; a suffix, not a second path segment, because the
/// window builds the address with `convertFileSrc`, which encodes `/`).
pub const IMAGES_SUFFIX: &str = "-images";

/// The scheme's host on Windows (and Android), where Tauri serves custom
/// schemes as `http://<scheme>.localhost`.
pub const WINDOWS_HOST: &str = "wemailit-mail.localhost";

/// How long building one document may take (the server's request limit).
pub const DEADLINE: Duration = Duration::from_secs(30);

/// Shown when every display slot is taken (the server says "The server is
/// busy…").
const BUSY_NOTICE: &str =
    "WeMailIt is busy preparing other messages, so this message's formatting is not shown. \
     Showing its text.";

/// The policy of an empty refusal.
const REFUSAL_CSP: &str = "default-src 'none'; sandbox";

/// The origin of the frame's documents.
pub fn frame_origin(windows: bool, https: bool) -> String {
    if windows {
        let scheme = if https { "https" } else { "http" };
        format!("{scheme}://{WINDOWS_HOST}")
    } else {
        format!("{SCHEME}://localhost")
    }
}

/// The path suffix of the document with the large pictures sent inside the
/// message shown too (Show Large Pictures; the server's `?large=true`).
pub const LARGE_SUFFIX: &str = "-large";

/// The path suffix of a Junk message's document with the pictures sent inside
/// it shown (Show Pictures Sent Inside; the server's `?inside=true`).
pub const INSIDE_SUFFIX: &str = "-inside";

/// The path suffix of the document for the dark theme (the server's
/// `?dark=true`).
pub const DARK_SUFFIX: &str = "-dark";

/// The message a request asks for and how its document is wanted, or the
/// status of its refusal: `400` for another method or a query, `404` for
/// anything else that is not `/{messageId}` followed by none, some or all of
/// [`IMAGES_SUFFIX`], [`LARGE_SUFFIX`], [`INSIDE_SUFFIX`] and [`DARK_SUFFIX`],
/// each at most once and in that order, on the scheme's host.
///
/// # Errors
///
/// The refusal's status.
pub fn parse_request(
    method: &Method,
    uri: &Uri,
) -> Result<(MessageId, FrameOptions, Page), StatusCode> {
    if method != Method::GET || uri.query().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let host_ok = match uri.scheme_str() {
        Some("http" | "https") => uri.host() == Some(WINDOWS_HOST),
        Some(SCHEME) => uri.host() == Some("localhost"),
        _ => false,
    };
    if !host_ok || uri.port().is_some() {
        return Err(StatusCode::NOT_FOUND);
    }
    let path = uri.path().strip_prefix('/').unwrap_or_default();
    // From the end, in reverse order: a suffix out of order or given twice
    // leaves something that is not digits.
    let mut options = FrameOptions::default();
    let mut dark = false;
    let mut digits = path;
    for (suffix, flag) in [
        (DARK_SUFFIX, &mut dark),
        (INSIDE_SUFFIX, &mut options.inside),
        (LARGE_SUFFIX, &mut options.large),
        (IMAGES_SUFFIX, &mut options.with_images),
    ] {
        if let Some(rest) = digits.strip_suffix(suffix) {
            digits = rest;
            *flag = true;
        }
    }
    let plain = !digits.is_empty()
        && digits.len() <= 18
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('0');
    match digits.parse::<i64>() {
        Ok(id) if plain && id > 0 => Ok((MessageId(id), options, Page::dark_if(dark))),
        _ => Err(StatusCode::NOT_FOUND),
    }
}

/// An empty refusal with `status`.
pub fn refusal(status: StatusCode) -> Response<Vec<u8>> {
    let mut res = Response::new(Vec::new());
    *res.status_mut() = status;
    let h = res.headers_mut();
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-store"),
    );
    h.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(REFUSAL_CSP),
    );
    res
}

/// A frame document with `status`, the server's headers and the policy that
/// lets `ancestor` (the app window's origin) frame it.
pub fn frame_response(status: StatusCode, html: String, ancestor: &str) -> Response<Vec<u8>> {
    let mut res = Response::new(html.into_bytes());
    *res.status_mut() = status;
    let h = res.headers_mut();
    for (name, value) in FRAME_HEADERS {
        h.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    let csp = HeaderValue::from_str(&frame_csp_for(ancestor))
        .unwrap_or_else(|_| HeaderValue::from_static(REFUSAL_CSP));
    h.insert(HeaderName::from_static("content-security-policy"), csp);
    res
}

/// The answer to one request (see the module docs). `host` is `None` before
/// the app manages one.
pub async fn answer(
    host: Option<&MailHost>,
    ancestor: &str,
    method: &Method,
    uri: &Uri,
) -> Response<Vec<u8>> {
    let (id, options, page) = match parse_request(method, uri) {
        Ok(request) => request,
        Err(status) => return refusal(status),
    };
    let Some(host) = host else {
        return refusal(StatusCode::NOT_FOUND);
    };
    let built = match tokio::time::timeout(DEADLINE, build(host, id, options, page)).await {
        Ok(built) => built,
        Err(_) => Err(CommandError::new(
            504,
            ErrorCode::MailServerTimeout,
            "The mail server did not answer in time.",
        )),
    };
    match built {
        Ok(html) => frame_response(StatusCode::OK, html, ancestor),
        Err(err) => {
            if err.status >= 500 {
                tracing::warn!(
                    protocol = SCHEME,
                    code = err.code.as_str(),
                    "mail frame failed"
                );
            } else {
                tracing::debug!(
                    protocol = SCHEME,
                    code = err.code.as_str(),
                    "mail frame refused"
                );
            }
            let status =
                StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            frame_response(status, notice_document(&err.message, page), ancestor)
        }
    }
}

/// The document of message `id` (the server's `build`): in Junk the pictures
/// sent inside are held back unless `options.inside`, and the large ones are
/// shown only with `options.large` (decided by the engine).
async fn build(
    host: &MailHost,
    id: MessageId,
    options: FrameOptions,
    page: Page,
) -> Result<String, CommandError> {
    let mail = host.mail()?;
    // The single owner-scoped lookup.
    mail.message(id).await.map_err(|e| mail_error(&e))?;
    let rendered = mail.render_frame_html(id, options).await;
    let notice = match rendered {
        Ok(r) => match r.outcome {
            HtmlOutcome::Shown(safe) => return Ok(document(&safe.html, page)),
            HtmlOutcome::NoHtml => None,
            HtmlOutcome::NotShown(problem) => Some(problem_notice(problem)),
        },
        // All display slots are taken: the text needs no sanitising.
        Err(e) if e.code == MailCode::Busy => Some(BUSY_NOTICE),
        Err(e) => return Err(mail_error(&e)),
    };
    let body = mail.fetch_body(id).await.map_err(|e| mail_error(&e))?;
    Ok(text_document(notice, body.text.as_deref(), page))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(raw: &str) -> Uri {
        raw.parse().unwrap()
    }

    #[test]
    fn only_a_get_of_a_plain_positive_id_is_a_request() {
        for raw in [
            "http://wemailit-mail.localhost/1",
            "https://wemailit-mail.localhost/42",
            "wemailit-mail://localhost/123456789012345678",
        ] {
            assert!(parse_request(&Method::GET, &uri(raw)).is_ok(), "{raw}");
        }
        every_other_request_is_refused();
    }

    #[test]
    fn only_the_suffixes_in_their_one_order_are_options() {
        let options = |with_images, large, inside| FrameOptions {
            with_images,
            large,
            inside,
        };
        for (path, wanted) in [
            ("42", options(false, false, false)),
            ("42-images", options(true, false, false)),
            ("42-large", options(false, true, false)),
            ("42-inside", options(false, false, true)),
            ("42-images-large", options(true, true, false)),
            ("42-images-inside", options(true, false, true)),
            ("42-large-inside", options(false, true, true)),
            ("42-images-large-inside", options(true, true, true)),
        ] {
            assert_eq!(
                parse_request(
                    &Method::GET,
                    &uri(&format!("http://wemailit-mail.localhost/{path}"))
                ),
                Ok((MessageId(42), wanted, Page::Light)),
                "{path}"
            );
        }
        // The dark theme's, last.
        for (path, wanted) in [
            ("42-dark", options(false, false, false)),
            ("42-images-large-inside-dark", options(true, true, true)),
        ] {
            assert_eq!(
                parse_request(
                    &Method::GET,
                    &uri(&format!("http://wemailit-mail.localhost/{path}"))
                ),
                Ok((MessageId(42), wanted, Page::Dark)),
                "{path}"
            );
        }
        // Out of order, twice, or with nothing before them: not an address.
        for path in [
            "42-large-images",
            "42-inside-large",
            "42-inside-images",
            "42-large-large",
            "42-inside-inside",
            "42-images-large-inside-inside",
            "-large",
            "-inside",
            "0-large",
            "42-LARGE",
            "42-dark-images",
            "42-dark-dark",
            "-dark",
            "42-big",
            "42-large/",
        ] {
            assert_eq!(
                parse_request(
                    &Method::GET,
                    &uri(&format!("http://wemailit-mail.localhost/{path}"))
                ),
                Err(StatusCode::NOT_FOUND),
                "{path}"
            );
        }
    }

    /// Another method, a query, another host or anything but a plain id.
    fn every_other_request_is_refused() {
        for (method, raw, status) in [
            (Method::POST, "http://wemailit-mail.localhost/1", 400),
            (Method::HEAD, "http://wemailit-mail.localhost/1", 400),
            (Method::PUT, "http://wemailit-mail.localhost/1", 400),
            (Method::OPTIONS, "http://wemailit-mail.localhost/1", 400),
            (Method::GET, "http://wemailit-mail.localhost/1?x=1", 400),
            (Method::GET, "http://wemailit-mail.localhost/1?", 400),
            (Method::GET, "http://wemailit-mail.localhost/", 404),
            (Method::GET, "http://wemailit-mail.localhost/0", 404),
            (Method::GET, "http://wemailit-mail.localhost/01", 404),
            (Method::GET, "http://wemailit-mail.localhost/-1", 404),
            (Method::GET, "http://wemailit-mail.localhost/+1", 404),
            (Method::GET, "http://wemailit-mail.localhost/1.0", 404),
            (Method::GET, "http://wemailit-mail.localhost/%31", 404),
            (Method::GET, "http://wemailit-mail.localhost/1/", 404),
            (Method::GET, "http://wemailit-mail.localhost/1/html", 404),
            (
                Method::GET,
                "http://wemailit-mail.localhost/1-images?x",
                400,
            ),
            (Method::GET, "http://wemailit-mail.localhost/-images", 404),
            (Method::GET, "http://wemailit-mail.localhost/0-images", 404),
            (
                Method::GET,
                "http://wemailit-mail.localhost/1-images-images",
                404,
            ),
            (Method::GET, "http://wemailit-mail.localhost/1-IMAGES", 404),
            (Method::GET, "http://wemailit-mail.localhost/1/images", 404),
            (
                Method::GET,
                "http://wemailit-mail.localhost/1%2Dimages",
                404,
            ),
            (
                Method::GET,
                "http://wemailit-mail.localhost/messages/1",
                404,
            ),
            (Method::GET, "http://wemailit-mail.localhost/../1", 404),
            (Method::GET, "http://wemailit-mail.localhost/a", 404),
            (
                Method::GET,
                "http://wemailit-mail.localhost/9223372036854775808",
                404,
            ),
            (
                Method::GET,
                "http://wemailit-mail.localhost/1234567890123456789",
                404,
            ),
            (Method::GET, "http://wemailit-mail.localhost:8080/1", 404),
            (Method::GET, "http://tauri.localhost/1", 404),
            (Method::GET, "http://evil.example/1", 404),
            (Method::GET, "wemailit-mail://evil/1", 404),
            (Method::GET, "tauri://localhost/1", 404),
            (Method::GET, "/1", 404),
        ] {
            assert_eq!(
                parse_request(&method, &uri(raw)),
                Err(StatusCode::from_u16(status).unwrap()),
                "{method} {raw}"
            );
        }
    }

    #[test]
    fn refusals_are_empty() {
        let res = refusal(StatusCode::NOT_FOUND);
        assert_eq!(res.status(), 404);
        assert_eq!(res.body(), &Vec::<u8>::new());
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
        assert_eq!(res.headers()["content-security-policy"], REFUSAL_CSP);
    }

    #[test]
    fn documents_have_the_servers_headers_and_name_the_window_as_ancestor() {
        let res = frame_response(
            StatusCode::OK,
            document("<p>Hi</p>", Page::Light),
            "http://tauri.localhost",
        );
        assert_eq!(res.status(), 200);
        for (name, value) in FRAME_HEADERS {
            assert_eq!(res.headers()[name], value, "{name}");
        }
        let csp = res.headers()["content-security-policy"].to_str().unwrap();
        assert_eq!(csp, frame_csp_for("http://tauri.localhost"));
        // Exactly the server's policy but for the ancestor.
        assert_eq!(
            csp.replace(
                "frame-ancestors http://tauri.localhost",
                "frame-ancestors 'self'"
            ),
            wemailit_core::frame_document::frame_csp()
        );
        assert!(!csp.contains("allow-scripts") && !csp.contains("allow-same-origin"));
        assert!(res.headers().get("x-frame-options").is_none());
        // An ancestor that is not one source is no ancestor at all.
        let res = frame_response(StatusCode::OK, document("", Page::Light), "a; script-src *");
        let csp = res.headers()["content-security-policy"].to_str().unwrap();
        assert!(csp.contains("frame-ancestors 'none';"), "{csp}");
    }

    #[test]
    fn the_frame_origin_is_never_the_windows() {
        assert_eq!(frame_origin(true, false), "http://wemailit-mail.localhost");
        assert_eq!(frame_origin(true, true), "https://wemailit-mail.localhost");
        assert_eq!(frame_origin(false, false), "wemailit-mail://localhost");
        for windows in [true, false] {
            for https in [true, false] {
                assert_ne!(
                    frame_origin(windows, https),
                    crate::links::app_origin(None, windows, https)
                );
            }
        }
    }

    /// The window's own policy lets it frame the scheme and nothing else, and
    /// the window is opened by `lib.rs` (with the link handlers), not by Tauri.
    #[test]
    fn the_window_may_frame_only_the_mail_scheme() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let windows = config["app"]["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["label"], crate::MAIN_WINDOW);
        assert_eq!(windows[0]["create"], false);
        assert!(windows[0].get("useHttpsScheme").is_none());
        let csp = config["app"]["security"]["csp"].as_str().unwrap();
        let frame_src = csp
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("frame-src "))
            .expect("a frame-src directive");
        assert_eq!(
            frame_src,
            format!(
                "frame-src {} {}",
                frame_origin(true, false),
                frame_origin(false, false)
            )
        );
        // The scheme is nowhere else in the policy (no fetch, no script).
        assert_eq!(csp.matches(SCHEME).count(), 2, "{csp}");
        assert!(!csp.contains("unsafe-eval") && !csp.contains("'unsafe-inline'"));
    }

    #[tokio::test]
    async fn bad_requests_are_refused_before_the_engine_is_asked() {
        let host = MailHost::new(None);
        let res = answer(
            Some(&host),
            "http://tauri.localhost",
            &Method::GET,
            &uri("http://wemailit-mail.localhost/x"),
        )
        .await;
        assert_eq!(res.status(), 404);
        assert_eq!(res.body(), &Vec::<u8>::new());
        // A good request without an engine is the commands' `internal`, as a
        // document with fixed text.
        let res = answer(
            Some(&host),
            "http://tauri.localhost",
            &Method::GET,
            &uri("http://wemailit-mail.localhost/7"),
        )
        .await;
        assert_eq!(res.status(), 500);
        let body = String::from_utf8(res.body().clone()).unwrap();
        assert!(body.contains("The mail engine is not running."), "{body}");
        assert!(body.starts_with("<!DOCTYPE html>"));
        let res = answer(
            None,
            "http://tauri.localhost",
            &Method::GET,
            &uri("http://wemailit-mail.localhost/7"),
        )
        .await;
        assert_eq!(res.status(), 404);
    }
}
