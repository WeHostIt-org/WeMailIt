//! The installable web app: the manifest, the service worker, its icons and the
//! offline page are served as static files with the right types and headers, to
//! anyone (no session), never as the SPA fallback; the API's headers are unchanged.

mod common;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, HeaderMap, Request, StatusCode},
    Router,
};
use common::{fixture_web_dir, TempDir, TestServer};
use http_body_util::BodyExt;
use tower::ServiceExt;
use wemailit_server::headers::{API_CSP, UI_CSP};

/// The files of `web/public` that the installable web app needs, with the type each
/// must be served as.
const FILES: &[(&str, &str)] = &[
    ("manifest.webmanifest", "application/manifest+json"),
    ("sw.js", "text/javascript"),
    ("offline.html", "text/html"),
    ("offline.css", "text/css"),
    ("icons/icon-192.png", "image/png"),
    ("icons/icon-512.png", "image/png"),
    ("icons/icon-maskable-512.png", "image/png"),
    ("icons/apple-touch-icon.png", "image/png"),
];

fn public_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/public")
}

/// A web directory like `web/dist`: the fixture `index.html` plus the real files
/// from `web/public` (which Vite copies to `web/dist` unchanged).
fn web_dir() -> TempDir {
    let dir = TempDir::new();
    std::fs::copy(
        fixture_web_dir().join("index.html"),
        dir.path().join("index.html"),
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("icons")).unwrap();
    for (file, _) in FILES {
        std::fs::copy(public_dir().join(file), dir.path().join(file))
            .unwrap_or_else(|e| panic!("web/public/{file}: {e}"));
    }
    dir
}

/// A GET without cookies; the raw body (icons are not UTF-8).
async fn get(app: &Router, path: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::get(path)
        .header(header::HOST, "webmail.example.com")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([203, 0, 113, 9], 50000))));
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, body)
}

fn content_type(h: &HeaderMap) -> &str {
    h.get(header::CONTENT_TYPE)
        .map_or("", |v| v.to_str().unwrap())
}

#[tokio::test]
async fn web_app_files_are_served_to_anyone_with_their_own_types() {
    let mut s = TestServer::new();
    let dir = web_dir();
    s.app = wemailit_server::app(&s.state, dir.path());
    let index = std::fs::read(dir.path().join("index.html")).unwrap();

    for (file, mime) in FILES {
        let path = format!("/{file}");
        let (status, h, body) = get(&s.app, &path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(content_type(&h).starts_with(mime), "{path}: {h:?}");
        // The file itself, not the SPA fallback.
        assert_eq!(
            body,
            std::fs::read(public_dir().join(file)).unwrap(),
            "{path}"
        );
        assert_ne!(body, index, "{path}");
        assert!(h.get(header::SET_COOKIE).is_none(), "{path}");
        // The web UI's headers, unchanged apart from the worker's Cache-Control.
        assert_eq!(h[header::CONTENT_SECURITY_POLICY], UI_CSP, "{path}");
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{path}");
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY", "{path}");
        assert_eq!(h["cross-origin-resource-policy"], "same-origin", "{path}");
        assert!(h.get("service-worker-allowed").is_none(), "{path}");
        if *file == "sw.js" {
            assert_eq!(h[header::CACHE_CONTROL], "no-cache", "{path}");
        } else {
            assert!(h.get(header::CACHE_CONTROL).is_none(), "{path}: {h:?}");
        }
    }

    // The manifest names the icons that are served.
    let manifest: serde_json::Value =
        serde_json::from_slice(&get(&s.app, "/manifest.webmanifest").await.2).unwrap();
    assert_eq!(manifest["start_url"], "/");
    assert_eq!(manifest["scope"], "/");
    assert_eq!(manifest["display"], "standalone");
    for icon in manifest["icons"].as_array().unwrap() {
        let src = icon["src"].as_str().unwrap();
        let (status, h, _) = get(&s.app, src).await;
        assert_eq!(status, StatusCode::OK, "{src}");
        assert_eq!(content_type(&h), "image/png", "{src}");
    }

    // Client-side routes still fall back to index.html.
    let (status, h, body) = get(&s.app, "/mail/inbox").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type(&h).starts_with("text/html"));
    assert_eq!(body, index);
    assert!(h.get(header::CACHE_CONTROL).is_none());
}

#[tokio::test]
async fn ui_policy_allows_the_manifest_and_worker_from_the_server_only() {
    assert!(UI_CSP.contains("manifest-src 'self';"), "{UI_CSP}");
    assert!(UI_CSP.contains("worker-src 'self';"), "{UI_CSP}");
    assert!(!UI_CSP.contains("unsafe"), "{UI_CSP}");
    assert!(!UI_CSP.contains('*'), "{UI_CSP}");
    for directive in [
        "default-src 'self'",
        "script-src 'self'",
        "style-src 'self'",
        "connect-src 'self'",
        "object-src 'none'",
        "base-uri 'none'",
        "frame-ancestors 'none'",
    ] {
        assert!(UI_CSP.contains(directive), "{directive}: {UI_CSP}");
    }
}

#[tokio::test]
async fn api_responses_are_unchanged_by_the_web_app_files() {
    let mut s = TestServer::new();
    let dir = web_dir();
    s.app = wemailit_server::app(&s.state, dir.path());
    for path in [
        "/api/v1/health",
        "/api/v1/sw.js",
        "/api/v1/manifest.webmanifest",
        "/api/v1/offline.html",
    ] {
        let (_, h, _) = get(&s.app, path).await;
        assert_eq!(h[header::CONTENT_SECURITY_POLICY], API_CSP, "{path}");
        assert_eq!(h[header::CACHE_CONTROL], "no-store", "{path}");
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY", "{path}");
        assert!(h.get("service-worker-allowed").is_none(), "{path}");
    }
    let (status, h, _) = get(&s.app, "/api/v1/sw.js").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(content_type(&h).starts_with("application/json"), "{h:?}");
}

/// Without a built `sw.js` (an old `web/dist`), `/sw.js` is the SPA fallback: an HTML
/// page, which browsers refuse to register as a worker.
#[tokio::test]
async fn a_missing_worker_is_html_and_cannot_be_registered() {
    let s = TestServer::new();
    let (status, h, _) = get(&s.app, "/sw.js").await;
    assert_eq!(status, StatusCode::OK);
    assert!(content_type(&h).starts_with("text/html"), "{h:?}");
    assert_eq!(h[header::CACHE_CONTROL], "no-cache");
}
