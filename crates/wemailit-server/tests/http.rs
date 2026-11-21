//! HTTP-level tests against the router (no network socket needed).

mod common;

use axum::http::StatusCode;
use common::TestServer;

#[tokio::test]
async fn health_reports_ok_and_engine_version() {
    let s = TestServer::new();
    let r = s.client().get("/api/v1/health").await;
    assert_eq!(r.status, StatusCode::OK);
    let json = r.json();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["name"], "WeMailIt");
    assert_eq!(json["version"], wemailit_core::VERSION);
}

#[tokio::test]
async fn unknown_api_path_is_json_404_not_the_spa() {
    let s = TestServer::new();
    let r = s.client().get("/api/v1/nope").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.code(), "not_found");
}

#[tokio::test]
async fn serves_web_client_with_spa_fallback() {
    let s = TestServer::new();
    let mut c = s.client();
    let r = c.get("/").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("wemailit-fixture"));

    let r = c.get("/some/client/route").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("wemailit-fixture"));

    // The recovery page is a client route too.
    let r = c.get("/recovery").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("wemailit-fixture"));
}

#[tokio::test]
async fn serves_openapi_document() {
    let s = TestServer::new();
    let r = s.client().get("/api/v1/openapi.json").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["info"]["title"], "WeMailIt API");
}
