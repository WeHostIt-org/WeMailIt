//! Security headers added to every response.
//!
//! | Header | Value | Why |
//! |---|---|---|
//! | `Content-Security-Policy` (web UI) | [`UI_CSP`] | The built UI (`web/dist`, Vite) loads only same-origin module scripts and stylesheets, has no inline scripts or `<style>`, and may inline small assets as `data:` URLs. Mirrors the desktop app's policy. |
//! | `Content-Security-Policy` (API) | [`API_CSP`] | JSON is never a document; forbid everything. |
//! | `X-Content-Type-Options` | `nosniff` | No MIME sniffing. |
//! | `X-Frame-Options` | `DENY` | Legacy twin of `frame-ancestors 'none'`. |
//! | `Referrer-Policy` | `no-referrer` | Links in mail must not leak the webmail URL. |
//! | `Cross-Origin-Opener-Policy` | `same-origin` | Isolate the browsing context. |
//! | `Cross-Origin-Resource-Policy` | `same-origin` | Other sites cannot embed our responses. |
//! | `Permissions-Policy` | camera, microphone, geolocation, payment, usb off | Not used. |
//! | `Strict-Transport-Security` | `max-age=31536000` | Only when secure cookies are on (i.e. not in local development). No `includeSubDomains`: other services may share the domain. |
//! | `Cache-Control` (API) | `no-store` | Session and settings data must not be cached. |

use axum::{
    extract::Request,
    http::{header, HeaderValue},
    middleware::Next,
    response::Response,
};

/// Policy for the web UI.
pub const UI_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; \
img-src 'self' data:; font-src 'self' data:; connect-src 'self'; object-src 'none'; \
base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Policy for API responses.
pub const API_CSP: &str = "default-src 'none'; frame-ancestors 'none'; sandbox";

/// Adds the security headers.
pub async fn security_headers(secure: bool, req: Request, next: Next) -> Response {
    let is_api = req.uri().path().starts_with("/api/");
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let csp = if is_api { API_CSP } else { UI_CSP };
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(csp),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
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
        HeaderValue::from_static("camera=(), microphone=(), geolocation=(), payment=(), usb=()"),
    );
    if secure {
        h.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    if is_api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}
