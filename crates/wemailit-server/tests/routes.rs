//! Route classification: every API route has an access class, the public set is
//! exactly the reviewed allow-list, every route is documented, and every
//! non-public route refuses anonymous requests.

mod common;

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use common::TestServer;
use serde_json::json;
use wemailit_server::api::{routes, Access, ApiDoc};

/// The reviewed list of routes anyone may call. Adding a public route means adding
/// it here, in review.
const PUBLIC: &[(&str, &str)] = &[
    ("GET", "/health"),
    ("GET", "/openapi.json"),
    ("GET", "/setup/status"),
    ("POST", "/setup/session"),
    ("GET", "/auth/methods"),
    ("POST", "/auth/login"),
    ("POST", "/auth/recovery"),
];

#[tokio::test]
async fn public_routes_are_exactly_the_allow_list() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let public: BTreeSet<(String, String)> = table
        .iter()
        .filter(|r| r.access == Access::Public)
        .map(|r| (r.method.to_string(), r.path.to_owned()))
        .collect();
    let expected: BTreeSet<(String, String)> = PUBLIC
        .iter()
        .map(|(m, p)| ((*m).to_owned(), (*p).to_owned()))
        .collect();
    assert_eq!(public, expected);

    // Admin and setup routes are classified by prefix as well.
    for r in &table {
        if r.path.starts_with("/admin/") {
            assert_eq!(r.access, Access::Administrator, "{} {}", r.method, r.path);
        }
        if r.path.starts_with("/setup/") && r.access != Access::Public {
            assert_eq!(r.access, Access::SetupSession, "{} {}", r.method, r.path);
        }
    }
}

#[tokio::test]
async fn every_route_is_in_the_openapi_document_and_vice_versa() {
    use utoipa::OpenApi;
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    let doc = serde_json::to_value(ApiDoc::openapi()).unwrap();
    let mut documented = BTreeSet::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            documented.insert((method.to_uppercase(), path.clone()));
        }
    }
    let registered: BTreeSet<(String, String)> = table
        .iter()
        .filter(|r| r.path != "/openapi.json")
        .map(|r| (r.method.to_string(), r.path.to_owned()))
        .collect();
    assert_eq!(registered, documented);
}

#[tokio::test]
async fn every_non_public_route_refuses_anonymous_requests() {
    let s = TestServer::new();
    let (_, table) = routes(&s.state);
    // Check before and after setup: setup routes answer 401 before, 409 after.
    for phase in ["before setup", "after setup"] {
        if phase == "after setup" {
            s.set_up().await;
        }
        for r in table.iter().filter(|r| r.access != Access::Public) {
            let mut c = s.client();
            let body = (r.method != Method::GET).then(|| json!({}));
            let res = c
                .send(
                    r.method.clone(),
                    &format!("/api/v1{}", r.path),
                    body.as_ref(),
                    &[],
                )
                .await;
            let ok = match r.access {
                Access::SetupSession => {
                    matches!(res.status, StatusCode::UNAUTHORIZED | StatusCode::CONFLICT)
                }
                _ => res.status == StatusCode::UNAUTHORIZED && res.code() == "unauthenticated",
            };
            assert!(
                ok,
                "{phase}: {} {} answered {} {}",
                r.method, r.path, res.status, res.body
            );
        }
    }
}

#[tokio::test]
async fn a_forged_session_cookie_is_rejected_everywhere() {
    let s = TestServer::new();
    s.set_up().await;
    let (_, table) = routes(&s.state);
    for r in table
        .iter()
        .filter(|r| matches!(r.access, Access::SignedIn | Access::Administrator))
    {
        let mut c = s.client();
        c.cookies
            .insert("__Host-wemailit_session".into(), "A".repeat(43));
        let res = c
            .send(r.method.clone(), &format!("/api/v1{}", r.path), None, &[])
            .await;
        assert_eq!(
            res.status,
            StatusCode::UNAUTHORIZED,
            "{} {}",
            r.method,
            r.path
        );
    }
}
