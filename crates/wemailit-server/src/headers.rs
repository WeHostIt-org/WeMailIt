//! Security headers added to every response.
//!
//! | Header | Value | Why |
//! |---|---|---|
//! | `Content-Security-Policy` (web UI) | [`UI_CSP`] | The built UI (`web/dist`, Vite) loads only same-origin module scripts and stylesheets, has no inline scripts or `<style>`, and may inline small assets as `data:` URLs. Frames only from the server itself (the sandboxed HTML mail document). The web app manifest and the service worker (`/manifest.webmanifest`, `/sw.js`: the installable web app) only from the server itself. Mirrors the desktop app's policy, which has no manifest or service worker. |
//! | `Content-Security-Policy` (API) | [`API_CSP`] | JSON is never a document; forbid everything. |
//! | `Content-Security-Policy` (mail frame document) | [`frame_csp`](crate::api::mail_html::frame_csp) | Only on responses marked [`FrameDocument`]: the sanitised HTML mail shown in the reading pane's sandboxed frame. Nothing loads but embedded images and its own style sheet; only the app may frame it. |
//! | `X-Content-Type-Options` | `nosniff` | No MIME sniffing. |
//! | `X-Frame-Options` | `DENY` (`SAMEORIGIN` for the mail frame document) | Legacy twin of `frame-ancestors`. |
//! | `Referrer-Policy` | `no-referrer` | Links in mail must not leak the webmail URL. |
//! | `Cross-Origin-Opener-Policy` | `same-origin` | Isolate the browsing context. |
//! | `Cross-Origin-Resource-Policy` | `same-origin` | Other sites cannot embed our responses. |
//! | `Permissions-Policy` | [`PERMISSIONS_POLICY`]: camera, microphone, geolocation, payment, usb off; passkeys (`publickey-credentials-get`/`-create`) for the server itself only | Not used, except passkeys and security keys on the server's own pages. |
//! | `Strict-Transport-Security` | `max-age=31536000` | Only when secure cookies are on (i.e. not in local development). No `includeSubDomains`: other services may share the domain. |
//! | `Cache-Control` (API) | `no-store` | Session and settings data must not be cached. |
//! | `Cache-Control` (service worker) | `no-cache` on [`SERVICE_WORKER_PATH`] | The browser checks the worker with the server on every page load, so a new version (or one that removes it) is never held back by a cache. |
//! | `Service-Worker-Allowed` | removed from every response | The worker's scope stays its own directory, `/`; nothing may widen it. |

use axum::{
    extract::Request,
    http::{header, HeaderValue},
    middleware::Next,
    response::Response,
};

use crate::api::mail_html::{frame_csp, FrameDocument};

/// Policy for the web UI. `frame-src 'self'` is the HTML mail frame;
/// `manifest-src 'self'` and `worker-src 'self'` are the web app manifest and the
/// service worker (`web/public/sw.js`). All three were already allowed by
/// `default-src 'self'`, and are stated so that a later change to `default-src`
/// cannot widen or break them.
pub const UI_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; \
img-src 'self' data:; font-src 'self' data:; connect-src 'self'; frame-src 'self'; \
manifest-src 'self'; worker-src 'self'; \
object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// The service worker's script (`web/public/sw.js`, copied to `web/dist`).
pub const SERVICE_WORKER_PATH: &str = "/sw.js";

/// The `Permissions-Policy`: features the app does not use are off; passkeys
/// and security keys (WebAuthn) are allowed for the server's own pages only,
/// never for a frame of another origin (design/mockups/passkeys.html, D3).
pub const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), payment=(), \
usb=(), publickey-credentials-get=(self), publickey-credentials-create=(self)";

/// Policy for API responses.
pub const API_CSP: &str = "default-src 'none'; frame-ancestors 'none'; sandbox";

/// Adds the security headers.
pub async fn security_headers(secure: bool, req: Request, next: Next) -> Response {
    let is_api = req.uri().path().starts_with("/api/");
    let is_worker = req.uri().path() == SERVICE_WORKER_PATH;
    let mut res = next.run(req).await;
    // Only the mail frame handler marks its response, and only under /api/.
    let frame = is_api && res.extensions_mut().remove::<FrameDocument>().is_some();
    let h = res.headers_mut();
    let csp = if frame {
        HeaderValue::from_static(frame_csp())
    } else if is_api {
        HeaderValue::from_static(API_CSP)
    } else {
        HeaderValue::from_static(UI_CSP)
    };
    h.insert(header::CONTENT_SECURITY_POLICY, csp);
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static(if frame { "SAMEORIGIN" } else { "DENY" }),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "permissions-policy",
        HeaderValue::from_static(PERMISSIONS_POLICY),
    );
    if secure {
        h.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    h.remove("service-worker-allowed");
    if is_api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    } else if is_worker {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    res
}
