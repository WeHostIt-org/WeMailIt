//! # wemailit-server
//!
//! Runs the WeMailIt engine behind an HTTP API and serves the built web client.
//! A browser cannot speak IMAP/SMTP, so the web client talks to this server, which
//! in turn uses `wemailit-core`.
//!
//! The binary lives in `main.rs`; everything testable lives here.

pub mod api;
pub mod config;

use std::path::Path;

use axum::Router;
use tower_http::{
    services::{ServeDir, ServeFile},
    trace::TraceLayer,
};
use wemailit_core::Engine;

/// Shared state handed to request handlers.
#[derive(Debug, Clone, Default)]
pub struct AppState {
    /// The mail engine.
    pub engine: Engine,
}

/// Builds the application router.
///
/// - `/api/v1/...` is the JSON API (see [`api::ApiDoc`]).
/// - Everything else is served from `web_dir`; unknown paths fall back to
///   `index.html` so client-side routing works.
pub fn app(state: AppState, web_dir: &Path) -> Router {
    let spa = ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")));

    Router::new()
        .nest("/api/v1", api::router(state))
        .fallback_service(spa)
        .layer(TraceLayer::new_for_http())
}
