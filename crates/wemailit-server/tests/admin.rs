//! Administration endpoints.

// Scenario tests read best as one sequence with short client names (a, b, c...).
#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use axum::http::StatusCode;
use common::{TestServer, ADMIN_PASSWORD, CLIENT_SECRET};
use serde_json::{json, Value};

fn actions(log: &Value) -> Vec<String> {
    log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn sign_in_settings_update_keeps_replaces_adds_and_removes_providers() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let si = a.get("/api/v1/admin/settings/sign-in").await.json();
    let first = si["singleSignOn"]["providers"][0].clone();
    let secret_name = format!(
        "sso_provider/{}/client_secret",
        first["id"].as_str().unwrap()
    );
    let ciphertext = |s: &TestServer, name: String| {
        let db = s.state.db().clone();
        async move {
            db.call(move |c| {
                Ok(c.query_row(
                    "SELECT ciphertext FROM encrypted_secrets WHERE name = ?1",
                    [name],
                    |r| r.get::<Vec<u8>>(0),
                )?)
            })
            .await
            .unwrap()
        }
    };
    let before = ciphertext(&s, secret_name.clone()).await;

    // Rename the existing provider without a secret (kept), add a second one.
    let body = json!({
        "localAccounts": { "enabled": true, "selfRegistration": true, "selfRegistrationDomains": ["example.com"], "twoStepPolicy": "everyone" },
        "mailboxLogin": { "enabled": false },
        "singleSignOn": { "enabled": true, "providers": [
            { "id": first["id"], "type": "authentik", "buttonName": "Renamed SSO",
              "issuer": "https://sso.example.com/application/o/wemailit/", "clientId": "wemailit" },
            { "type": "keycloak", "buttonName": "Renamed SSO 2", "issuer": "https://kc.example.com/realms/example",
              "clientId": "kc", "clientSecret": "kc-secret-value", "adminGroup": "wemailit-admins",
              "newPeople": "administrator_added_only", "requireVerifiedEmail": false }
        ] }
    });
    s.signed_in_long_ago();
    // The two-step policy changes: a fresh "Confirm It Is You" is needed.
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(r.code(), "confirm_required");
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    let ps = &v["singleSignOn"]["providers"];
    assert_eq!(ps[0]["id"], first["id"]);
    assert_eq!(ps[0]["buttonName"], "Renamed SSO");
    assert_eq!(
        ps[0]["slug"], "example-sso",
        "slug and redirect URL never change"
    );
    assert_eq!(ps[0]["clientSecretSet"], true);
    assert_eq!(ps[1]["slug"], "renamed-sso-2");
    assert_eq!(ps[1]["adminGroup"], "wemailit-admins");
    assert_eq!(ps[1]["newPeople"], "administrator_added_only");
    assert_eq!(v["localAccounts"]["twoStepPolicy"], "everyone");
    assert_eq!(
        before,
        ciphertext(&s, secret_name.clone()).await,
        "secret kept untouched"
    );

    // Replace the first secret, drop the second provider.
    let second_id = ps[1]["id"].as_str().unwrap().to_owned();
    let body = json!({
        "localAccounts": { "enabled": true, "twoStepPolicy": "optional" },
        "mailboxLogin": { "enabled": false },
        "singleSignOn": { "enabled": true, "providers": [
            { "id": first["id"], "type": "authentik", "buttonName": "Renamed SSO",
              "issuer": "https://sso.example.com/application/o/wemailit/", "clientId": "wemailit",
              "clientSecret": "a-brand-new-secret" }
        ] }
    });
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.json()["singleSignOn"]["providers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_ne!(before, ciphertext(&s, secret_name).await, "secret replaced");
    let gone = s
        .state
        .db()
        .call(move |c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM encrypted_secrets WHERE name LIKE ?1",
                [format!("%{second_id}%")],
                |r| r.get::<i64>(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(gone, 0, "removed provider's secret is deleted");

    // Unknown ids and new providers without a secret are refused.
    let body = json!({
        "localAccounts": { "enabled": true, "twoStepPolicy": "optional" },
        "mailboxLogin": { "enabled": false },
        "singleSignOn": { "enabled": true, "providers": [
            { "id": "nope", "type": "generic", "buttonName": "X", "issuer": "https://x.example.com", "clientId": "x" },
            { "type": "generic", "buttonName": "Y", "issuer": "https://y.example.com", "clientId": "y" }
        ] }
    });
    let r = a.put("/api/v1/admin/settings/sign-in", &body).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let f = r.field_errors();
    assert!(
        f.contains(&"singleSignOn.providers[0].id".to_owned()),
        "{f:?}"
    );
    assert!(
        f.contains(&"singleSignOn.providers[1].clientSecret".to_owned()),
        "{f:?}"
    );

    let log = a.get("/api/v1/admin/audit-log").await.json();
    let entry = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "settings.sign_in.updated")
        .unwrap()
        .clone();
    assert_eq!(entry["actor"], common::ADMIN_EMAIL);
    assert!(!entry.to_string().contains("a-brand-new-secret"));
    assert_eq!(
        entry["details"]["providers"]["secretsReplaced"],
        json!([first["id"]])
    );
    assert!(!log.to_string().contains(CLIENT_SECRET));
}

/// M3: a stored secret is never kept when the address it is sent to changes.
#[tokio::test]
async fn changing_where_a_secret_is_sent_requires_the_secret_again() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let si = a.get("/api/v1/admin/settings/sign-in").await.json();
    let id = si["singleSignOn"]["providers"][0]["id"].clone();
    let body = |issuer: &str, secret: Option<&str>| {
        let mut p = json!({ "id": id, "type": "authentik", "buttonName": "Example SSO",
            "issuer": issuer, "clientId": "wemailit" });
        if let Some(sec) = secret {
            p["clientSecret"] = json!(sec);
        }
        json!({
            "localAccounts": { "enabled": true, "twoStepPolicy": "optional" },
            "mailboxLogin": { "enabled": false },
            "singleSignOn": { "enabled": true, "providers": [p] }
        })
    };
    // Same issuer (after normalisation), no secret: kept.
    let r = a
        .put(
            "/api/v1/admin/settings/sign-in",
            &body(
                "https://sso.example.com/application/o/wemailit/.well-known/openid-configuration",
                None,
            ),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // New issuer without the secret: refused, naming the field.
    let r = a
        .put(
            "/api/v1/admin/settings/sign-in",
            &body("https://evil.example.net/", None),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        r.field_errors(),
        vec!["singleSignOn.providers[0].clientSecret".to_owned()]
    );
    assert_eq!(r.json()["fields"][0]["code"], "resend_required");
    s.signed_in_long_ago();
    // With the secret: a new issuer needs "Confirm It Is You", then it is saved and audited.
    let r = a
        .put(
            "/api/v1/admin/settings/sign-in",
            &body("https://sso2.example.com/", Some("new-secret-value")),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(
            "/api/v1/admin/settings/sign-in",
            &body("https://sso2.example.com/", Some("new-secret-value")),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let log = a.get("/api/v1/admin/audit-log").await.json();
    let entry = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "settings.sign_in.updated")
        .unwrap()
        .clone();
    assert_eq!(
        entry["details"]["providers"]["issuerChanged"],
        json!([id.clone()])
    );

    // Mailcow: a new host needs the API key again.
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "mailcow", "host": "evil.example.net" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), vec!["apiKey".to_owned()]);
    assert_eq!(r.json()["fields"][0]["code"], "resend_required");
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "mailcow", "host": "mx.example.com", "apiKey": "k2" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Without a stored key, a host change needs nothing.
    a.put(
        "/api/v1/admin/settings/mail-server",
        &json!({ "kind": "mailcow", "host": "mx.example.com", "apiKey": null }),
    )
    .await;
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "mailcow", "host": "mx2.example.com" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let log = a.get("/api/v1/admin/audit-log?limit=5").await.json();
    assert!(log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"] == "settings.mail_server.updated"
            && e["details"]["hostChanged"] == true));
}

#[tokio::test]
async fn disabling_every_method_is_refused() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let r = a
        .put(
            "/api/v1/admin/settings/sign-in",
            &json!({
                "localAccounts": { "enabled": false, "twoStepPolicy": "optional" },
                "mailboxLogin": { "enabled": false },
                "singleSignOn": { "enabled": false }
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.json()["fields"][0]["code"], "no_method_enabled");
    assert_eq!(r.field_errors(), vec!["signInMethods".to_owned()]);
}

#[tokio::test]
async fn mail_server_api_key_semantics_and_removal_guard() {
    let s = TestServer::new();
    let mut a = s.set_up().await;

    // Omitted key, same host (normalised): kept.
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "mailcow", "host": " MAIL.Example.com. " }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        r.json()["mailServer"],
        json!({ "kind": "mailcow", "host": "mail.example.com", "apiKeySet": true, "privateNetwork": false })
    );
    // Mailbox Login checks passwords against this server: moving it to another
    // host needs "Confirm It Is You".
    a.confirm_password(ADMIN_PASSWORD).await;
    // Host names that resolvers read as numeric addresses are refused.
    for host in ["1234", "127.1", "0x7f000001"] {
        let r = a
            .put(
                "/api/v1/admin/settings/mail-server",
                &json!({ "kind": "mailcow", "host": host, "apiKey": null }),
            )
            .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{host}");
        assert_eq!(r.field_errors(), vec!["host".to_owned()], "{host}");
    }
    // Null: removed.
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "mailcow", "host": "mx.example.com", "apiKey": null }),
        )
        .await;
    assert_eq!(r.json()["mailServer"]["apiKeySet"], false);
    // String: set.
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "mailcow", "host": "mx.example.com", "apiKey": "k2" }),
        )
        .await;
    assert_eq!(r.json()["mailServer"]["apiKeySet"], true);
    // Other servers.
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "other",
                "imap": { "host": "imap.example.org", "port": 993, "security": "tls" },
                "smtp": { "host": "smtp.example.org", "port": 587, "security": "starttls" },
                "sieveHost": "imap.example.org", "davUrl": "https://dav.example.org/" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["mailServer"]["smtp"]["security"], "starttls");
    let r = a
        .put(
            "/api/v1/admin/settings/mail-server",
            &json!({ "kind": "mailcow", "host": "not a host" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.field_errors(), vec!["host".to_owned()]);

    // Mailbox Login uses the mail server, so it cannot be removed.
    let r = a.delete("/api/v1/admin/settings/mail-server").await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.code(), "conflict");

    let body = json!({
        "localAccounts": { "enabled": true, "twoStepPolicy": "optional" },
        "mailboxLogin": { "enabled": false },
        "singleSignOn": { "enabled": false }
    });
    // This removes the stored provider, which needs "Confirm It Is You".
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(
        a.put("/api/v1/admin/settings/sign-in", &body).await.status,
        StatusCode::OK
    );
    let r = a.delete("/api/v1/admin/settings/mail-server").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json(), json!({ "mailServer": null }));
    assert_eq!(
        a.get("/api/v1/admin/settings/mail-server").await.json(),
        json!({ "mailServer": null })
    );

    let log = a.get("/api/v1/admin/audit-log?limit=10").await.json();
    let acts = actions(&log);
    assert!(acts.contains(&"settings.mail_server.removed".to_owned()));
    assert!(acts.contains(&"settings.mail_server.updated".to_owned()));
}

/// The sign-in settings as they are now, with `mailbox` as Mailbox Login.
fn with_mailbox(current: &Value, mailbox: &Value) -> Value {
    let providers: Vec<Value> = current["singleSignOn"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            json!({ "id": p["id"], "type": p["type"], "buttonName": p["buttonName"],
                    "issuer": p["issuer"], "clientId": p["clientId"] })
        })
        .collect();
    let local = &current["localAccounts"];
    json!({
        "localAccounts": { "enabled": local["enabled"], "twoStepPolicy": local["twoStepPolicy"],
                           "selfRegistration": local["selfRegistration"],
                           "selfRegistrationDomains": local["selfRegistrationDomains"] },
        "mailboxLogin": mailbox,
        "singleSignOn": { "enabled": current["singleSignOn"]["enabled"], "providers": providers }
    })
}

/// Mailbox Login decides whose mail a sign-in opens: turning it on, or changing
/// the server that checks its passwords (its own setting, or the mail server it
/// uses), needs a fresh "Confirm It Is You". Other changes do not.
#[tokio::test]
async fn mailbox_login_changes_that_decide_whose_mail_opens_need_proof() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let current = a.get("/api/v1/admin/settings/sign-in").await.json();
    let domains = json!(["example.com", "example.org"]);
    let off = json!({ "enabled": false, "allowedDomains": domains });
    let on = json!({ "enabled": true, "allowedDomains": domains });
    let custom = |host: &str| {
        json!({ "enabled": true, "server": "custom", "allowedDomains": domains,
                "customImap": { "host": host, "port": 993, "security": "tls" } })
    };
    let refused = |r: &common::Res| {
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "confirm_required"),
            "{}",
            r.body
        );
    };
    let put = "/api/v1/admin/settings/sign-in";
    // Turning it off, and changing only the allowed domains, need nothing.
    let r = a.put(put, &with_mailbox(&current, &off)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.signed_in_long_ago();
    // Turning it on does.
    refused(&a.put(put, &with_mailbox(&current, &on)).await);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put(put, &with_mailbox(&current, &on)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.signed_in_long_ago();
    let narrower = json!({ "enabled": true, "allowedDomains": ["example.com"] });
    let r = a.put(put, &with_mailbox(&current, &narrower)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Another verifying server (a custom IMAP server), or another custom host.
    refused(
        &a.put(put, &with_mailbox(&current, &custom("imap.example.net")))
            .await,
    );
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(put, &with_mailbox(&current, &custom("imap.example.net")))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.signed_in_long_ago();
    refused(
        &a.put(put, &with_mailbox(&current, &custom("imap2.example.net")))
            .await,
    );
    // Back to the mail server: a change of verifier too.
    refused(&a.put(put, &with_mailbox(&current, &on)).await);
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put(put, &with_mailbox(&current, &on)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.signed_in_long_ago();

    // The mail server route: while Mailbox Login checks passwords against the
    // mail server, a new host needs proof; the same host (normalised) does not.
    let ms = "/api/v1/admin/settings/mail-server";
    let r = a
        .put(
            ms,
            &json!({ "kind": "mailcow", "host": " MAIL.Example.com. " }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let elsewhere = json!({ "kind": "mailcow", "host": "mx.example.net", "apiKey": null });
    refused(&a.put(ms, &elsewhere).await);
    assert_eq!(
        a.get(ms).await.json()["mailServer"]["host"],
        "mail.example.com",
        "nothing saved"
    );
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put(ms, &elsewhere).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.signed_in_long_ago();
    // With Mailbox Login off, the mail server is not a verifier: no proof.
    let r = a.put(put, &with_mailbox(&current, &off)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = a
        .put(
            ms,
            &json!({ "kind": "mailcow", "host": "mail.example.com", "apiKey": null }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn general_settings_and_audit_paging() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    assert_eq!(
        a.get("/api/v1/admin/settings/general").await.json(),
        json!({ "language": "en-US", "theme": "system", "sendWhileAway": true })
    );
    let r = a
        .put(
            "/api/v1/admin/settings/general",
            &json!({ "language": "de", "theme": "dark", "sendWhileAway": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        a.get("/api/v1/admin/settings/general").await.json(),
        json!({ "language": "de", "theme": "dark", "sendWhileAway": false })
    );
    assert_eq!(
        a.put(
            "/api/v1/admin/settings/general",
            &json!({ "language": "xx" })
        )
        .await
        .code(),
        "invalid_body"
    );

    let page1 = a.get("/api/v1/admin/audit-log?limit=2").await.json();
    let entries = page1["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["action"], "settings.general.updated");
    let before = entries[1]["id"].as_i64().unwrap();
    let page2 = a
        .get(&format!("/api/v1/admin/audit-log?limit=50&before={before}"))
        .await
        .json();
    assert!(page2["entries"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["id"].as_i64().unwrap() < before));
    assert_eq!(
        a.get("/api/v1/admin/audit-log?limit=0").await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        a.get("/api/v1/admin/audit-log?bogus=1").await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}
