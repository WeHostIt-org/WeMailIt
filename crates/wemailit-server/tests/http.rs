//! HTTP-level tests against the router (no network socket needed).

use std::path::PathBuf;

use axum::{
    body::Body,
    http::{Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use tower::ServiceExt;
use wemailit_server::{app, AppState};

fn fixture_web_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/web")
}

fn test_app() -> Router {
    app(AppState::default(), &fixture_web_dir())
}

async fn get(uri: &str) -> (StatusCode, String) {
    let res = test_app()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn health_reports_ok_and_engine_version() {
    let (status, body) = get("/api/v1/health").await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["name"], "WeMailIt");
    assert_eq!(json["version"], wemailit_core::VERSION);
}

#[tokio::test]
async fn unknown_api_path_is_json_404_not_the_spa() {
    let (status, body) = get("/api/v1/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["code"], "not_found");
}

#[tokio::test]
async fn serves_web_client_with_spa_fallback() {
    let (status, body) = get("/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("wemailit-fixture"));

    let (status, body) = get("/some/client/route").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("wemailit-fixture"));
}

#[tokio::test]
async fn serves_openapi_document() {
    let (status, body) = get("/api/v1/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["info"]["title"], "WeMailIt API");
}
