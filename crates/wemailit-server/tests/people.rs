//! Administration · People: the list, a person's panel, Block Person, Unblock,
//! the Mailcow block and Add Person, against real PostgreSQL and a fake
//! Mailcow. Who may call each route, the last-administrator race, the audit
//! rows, and that nothing secret is stored or answered.
#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::mailcow_fake::FakeMailcow;
use common::{Client, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::{json, Value};
use wemailit_server::mailcow_control::{MailcowFailure, MailcowState};

const SAM: &str = "sam@example.com";
const INES: &str = "ines@example.com";

fn server_with(mailcow: &Arc<FakeMailcow>) -> TestServer {
    TestServer::builder().mailcow(mailcow.clone()).build()
}

fn fake(state: MailcowState) -> Arc<FakeMailcow> {
    Arc::new(FakeMailcow::with(
        state,
        &[ADMIN_EMAIL, SAM, INES, "jonas@example.com"],
    ))
}

fn id_of(email: &str) -> String {
    format!("u-{}", email.replace(['@', '.'], "-"))
}

/// A second administrator with a WeMailIt password.
async fn add_admin(s: &TestServer, email: &str) {
    s.add_user(email, USER_PASSWORD).await;
    let email = email.to_owned();
    s.dir.sql(move |c| {
        c.execute(
            "UPDATE users SET role = 'administrator' WHERE email = ?1",
            wemailit_sql::params![email],
        )
        .unwrap();
    });
}

async fn signed_in<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c
}

fn audit_rows(s: &TestServer) -> Vec<(String, String, Value)> {
    s.dir.sql(|c| {
        c.query_map(
            "SELECT actor, action, details FROM audit_log ORDER BY id",
            [],
            |r| {
                let d: String = r.get(2)?;
                Ok((r.get(0)?, r.get(1)?, serde_json::from_str(&d).unwrap()))
            },
        )
        .unwrap()
    })
}

fn sessions_of(s: &TestServer, email: &str) -> i64 {
    let email = email.to_owned();
    s.dir.sql(move |c| {
        c.query_row(
            "SELECT COUNT(*) FROM sessions s JOIN users u ON u.id = s.user_id WHERE u.email = ?1",
            wemailit_sql::params![email],
            |r| r.get(0),
        )
        .unwrap()
    })
}

fn row<'a>(list: &'a Value, email: &str) -> &'a Value {
    list["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["email"] == email)
        .unwrap()
}

#[tokio::test]
async fn the_people_page_lists_everyone_with_mailcow_and_devices() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let r = a.get("/api/v1/admin/people").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["mailcow"]["state"], "changes_allowed");
    assert_eq!(v["mailcow"]["canBlock"], true);
    assert_eq!(v["people"].as_array().unwrap().len(), 2);
    // Administrators first.
    assert_eq!(v["people"][0]["email"], ADMIN_EMAIL);
    assert_eq!(v["people"][0]["role"], "administrator");
    assert_eq!(v["people"][0]["status"], "active");
    assert!(v["people"][0]["lastActiveAt"].is_i64(), "{v}");
    let sam = row(&v, SAM);
    assert_eq!(sam["signsInWith"], json!(["wemailit_password"]));
    assert_eq!(sam["mailbox"], "not_linked");
    assert_eq!(sam["devices"], 0);
    assert_eq!(
        v["you"],
        a.get("/api/v1/auth/session").await.json()["user"]["id"]
    );
    // Mailboxes without an account.
    let orphans: Vec<&str> = v["sync"]["withoutAccount"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["address"].as_str().unwrap())
        .collect();
    assert_eq!(orphans, ["ines@example.com", "jonas@example.com"]);
    assert_eq!(v["sync"]["mailboxes"], 4);

    // Not set up: no sync, the column cannot say "no such mailbox".
    mc.set_state(MailcowState::NotSetUp);
    let v = a.get("/api/v1/admin/people").await.json();
    assert_eq!(v["mailcow"]["state"], "not_set_up");
    assert_eq!(v["mailcow"]["canBlock"], false);
    assert!(v["sync"].is_null());

    // A person's panel.
    let r = a.get(&format!("/api/v1/admin/people/{}", id_of(SAM))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let d = &r.json()["detail"];
    assert_eq!(d["person"]["email"], SAM);
    assert_eq!(d["isYou"], false);
    assert!(d["blockRefusal"].is_null());
    let r = a.get("/api/v1/admin/people/nobody").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_default_server_says_mailcow_control_is_not_set_up() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    let v = a.get("/api/v1/admin/people").await.json();
    assert_eq!(v["mailcow"]["state"], "not_set_up");
    s.add_user(SAM, USER_PASSWORD).await;
    // Only the Mailcow block asked: Mailcow control's change gate answers, with
    // its own code, and nothing is done.
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": false, "blockMailcow": true }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "mailcow_not_set_up")
    );
    assert!(audit_rows(&s).iter().all(|r| !r.1.starts_with("person.")));
    // Both asked: Mailcow never stops the WeMailIt block. WeMailIt sign-in is
    // blocked; the Mailcow half is reported not done, with its reason.
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["outcome"]["signedInBlocked"], true);
    assert_eq!(v["outcome"]["mailcow"], "failed");
    assert_eq!(v["outcome"]["mailcowFailure"], "not_set_up");
    assert_eq!(v["detail"]["person"]["status"], "blocked");
    assert_eq!(v["detail"]["mailcowSignIn"], "block_failed");
    let rows = audit_rows(&s);
    let blocked = rows.iter().find(|r| r.1 == "person.blocked").unwrap();
    assert_eq!(blocked.2["mailcow"], "not_done");
    let failed = rows
        .iter()
        .find(|r| r.1 == "person.mailcow_block_failed")
        .unwrap();
    assert_eq!(failed.2["failure"], "not_set_up");
}

#[tokio::test]
async fn block_person_ends_sessions_refuses_sign_in_and_blocks_in_mailcow() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let mut sam2 = signed_in(&s, SAM, USER_PASSWORD).await;
    assert_eq!(sessions_of(&s, SAM), 2);

    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["outcome"]["signedInBlocked"], true);
    assert_eq!(v["outcome"]["sessionsEnded"], 2);
    assert_eq!(v["outcome"]["mailcow"], "done");
    assert_eq!(v["detail"]["person"]["status"], "blocked");
    assert_eq!(v["detail"]["person"]["mailbox"], "sign_in_blocked");
    assert_eq!(v["detail"]["blockedBy"], ADMIN_EMAIL);
    assert_eq!(mc.calls(), [(SAM.to_owned(), true)]);

    // Sessions ended at once; sign-in refused like a wrong password.
    assert_eq!(sessions_of(&s, SAM), 0);
    assert_eq!(
        sam.get("/api/v1/auth/session").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sam2.get("/api/v1/account/devices").await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = s.client().login(SAM, USER_PASSWORD).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNAUTHORIZED, "invalid_credentials")
    );

    // Audit: the block, then the Mailcow outcome (append-only).
    let rows = audit_rows(&s);
    let blocked = rows.iter().find(|r| r.1 == "person.blocked").unwrap();
    assert_eq!(blocked.0, ADMIN_EMAIL);
    assert_eq!(blocked.2["target"], SAM);
    assert_eq!(blocked.2["wemailit"], "blocked");
    assert_eq!(blocked.2["sessionsEnded"], 2);
    assert_eq!(blocked.2["mailcow"], "asked");
    assert!(rows
        .iter()
        .any(|r| r.1 == "person.mailcow_blocked" && r.2["target"] == SAM));

    // The person is kept: blocked, never deleted.
    let v = a.get("/api/v1/admin/people").await.json();
    assert_eq!(row(&v, SAM)["status"], "blocked");

    // Blocking again is refused and records nothing (two clicks, or two
    // administrators at once).
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(
        (r.status, r.json()["message"].as_str()),
        (
            StatusCode::CONFLICT,
            Some("This person is already blocked.")
        )
    );
    assert_eq!(
        audit_rows(&s)
            .iter()
            .filter(|r| r.1 == "person.blocked")
            .count(),
        1
    );

    // Unblock: sign-in works again; Mailcow stays blocked until asked.
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/unblock", id_of(SAM)),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["detail"]["person"]["status"], "active");
    assert_eq!(r.json()["detail"]["person"]["mailbox"], "sign_in_blocked");
    signed_in(&s, SAM, USER_PASSWORD).await;
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/unblock", id_of(SAM)),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/mailcow/allow", id_of(SAM)),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"]["mailcow"], "done");
    assert_eq!(r.json()["detail"]["person"]["mailbox"], "not_linked");
    assert_eq!(mc.calls().last().unwrap(), &(SAM.to_owned(), false));
    let actions: Vec<String> = audit_rows(&s).into_iter().map(|r| r.1).collect();
    assert!(actions.contains(&"person.unblocked".to_owned()));
    assert!(actions.contains(&"person.mailcow_allowed".to_owned()));
}

#[tokio::test]
async fn a_failed_mailcow_block_is_partly_done_and_can_be_tried_again() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    mc.fail(Some(MailcowFailure::Refused));
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["outcome"]["signedInBlocked"], true);
    assert_eq!(v["outcome"]["mailcow"], "failed");
    assert_eq!(v["outcome"]["mailcowFailure"], "refused");
    assert_eq!(v["detail"]["person"]["mailbox"], "block_failed");
    assert_eq!(v["detail"]["mailcowFailure"], "refused");
    let rows = audit_rows(&s);
    let failed = rows
        .iter()
        .find(|r| r.1 == "person.mailcow_block_failed")
        .unwrap();
    assert_eq!(failed.2["failure"], "refused");

    mc.fail(None);
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/mailcow/block", id_of(SAM)),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"]["mailcow"], "done");
    assert_eq!(r.json()["detail"]["person"]["mailbox"], "sign_in_blocked");
}

/// Mailcow too slow to answer: it may have blocked, so the outcome is "not
/// known, check and try again", never "failed".
#[tokio::test]
async fn a_mailcow_timeout_is_recorded_as_not_known() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    // Mailcow allows changes, but the change itself is not answered in time.
    mc.fail(Some(MailcowFailure::NotAnswering));
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["outcome"]["mailcow"], "unknown");
    assert_eq!(v["outcome"]["mailcowFailure"], "not_answering");
    assert_eq!(v["detail"]["mailcowSignIn"], "block_pending");
    let actions: Vec<String> = audit_rows(&s).into_iter().map(|r| r.1).collect();
    assert!(actions.contains(&"person.mailcow_block_unknown".to_owned()));
    assert!(!actions.contains(&"person.mailcow_block_failed".to_owned()));
    // While WeMailIt cannot tell whether Mailcow allows changes, nothing is
    // sent and Block In Mailcow is not offered.
    mc.set_state(MailcowState::NotAnswering);
    let calls = mc.calls().len();
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/mailcow/block", id_of(SAM)),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(mc.calls().len(), calls);
    let v = a.get("/api/v1/admin/people").await.json();
    assert_eq!(v["mailcow"]["canBlock"], false);
    // Try Again works once Mailcow answers.
    mc.fail(None);
    mc.set_state(MailcowState::ChangesAllowed);
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/mailcow/block", id_of(SAM)),
            &json!({}),
        )
        .await;
    assert_eq!(r.json()["outcome"]["mailcow"], "done");
    assert_eq!(r.json()["detail"]["mailcowSignIn"], "blocked");
}

/// Waits (at most 10 s) until the audit log has a row with this action.
async fn wait_for_row(s: &TestServer, action: &str) {
    for _ in 0..200 {
        if audit_rows(s).iter().any(|r| r.1 == action) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("no {action} row");
}

fn count_rows(s: &TestServer, action: &str) -> usize {
    audit_rows(s).iter().filter(|r| r.1 == action).count()
}

/// The administrator's connection drops while Mailcow is being asked: the
/// change runs as its own task, so it still finishes and records its outcome,
/// once, after the "asked" row (Block Person, and Allow Again).
#[tokio::test]
async fn a_request_cut_off_while_asking_mailcow_still_records_the_outcome() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    mc.delay(Some(std::time::Duration::from_millis(300)));
    let path = format!("/api/v1/admin/people/{}/block", id_of(SAM));
    let body = json!({ "blockSignIn": true, "blockMailcow": true });
    tokio::select! {
        r = a.post(&path, &body) => panic!("answered: {}", r.body),
        () = mc.asked.notified() => {}
    }
    // The request future is dropped here, as when the connection drops.
    wait_for_row(&s, "person.mailcow_blocked").await;
    let rows = audit_rows(&s);
    let blocked: Vec<_> = rows.iter().filter(|r| r.1 == "person.blocked").collect();
    assert_eq!(blocked.len(), 1);
    assert_eq!(blocked[0].2["mailcow"], "asked");
    assert_eq!(count_rows(&s, "person.mailcow_blocked"), 1);
    assert_eq!(count_rows(&s, "person.mailcow_block_unknown"), 0);
    let d = a
        .get(&format!("/api/v1/admin/people/{}", id_of(SAM)))
        .await
        .json();
    assert_eq!(d["detail"]["person"]["status"], "blocked");
    assert_eq!(d["detail"]["mailcowSignIn"], "blocked");

    // The same for Allow Again: its "asked" row is written before Mailcow is
    // asked, so a change Mailcow made always has a record.
    let path = format!("/api/v1/admin/people/{}/mailcow/allow", id_of(SAM));
    let empty = json!({});
    tokio::select! {
        r = a.post(&path, &empty) => panic!("answered: {}", r.body),
        () = mc.asked.notified() => {}
    }
    let asked = audit_rows(&s)
        .into_iter()
        .find(|r| r.1 == "person.mailcow_allow_asked")
        .unwrap();
    assert_eq!(asked.2["mailcow"], "asked");
    wait_for_row(&s, "person.mailcow_allowed").await;
    assert_eq!(count_rows(&s, "person.mailcow_allowed"), 1);
    let d = a
        .get(&format!("/api/v1/admin/people/{}", id_of(SAM)))
        .await
        .json();
    assert_eq!(d["detail"]["mailcowSignIn"], "unchanged");

    // Shutdown waits for a change still running (up to its worst case).
    let path = format!("/api/v1/admin/people/{}/mailcow/block", id_of(SAM));
    tokio::select! {
        r = a.post(&path, &empty) => panic!("answered: {}", r.body),
        () = mc.asked.notified() => {}
    }
    assert_eq!(count_rows(&s, "person.mailcow_block_asked"), 1);
    assert!(
        s.state
            .finish_mailcow_changes(std::time::Duration::from_secs(10))
            .await
    );
    assert_eq!(count_rows(&s, "person.mailcow_blocked"), 2);
}
/// Blocking a person drops the mailbox password waiting in memory for their
/// Mailbox Login sign-in at once (the sign-in itself is ended by the trigger).
#[tokio::test]
async fn blocking_drops_a_waiting_mailbox_password_at_once() {
    let (_fake, s) = common::mailfake::start().await;
    let mut a = s.client();
    a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .put(
            "/api/v1/admin/two-step",
            &json!({ "policy": "everyone", "askAfterMailboxLogin": true,
                     "askAfterSingleSignOn": false, "allowTrustedBrowsers": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut d = s.client();
    let r = d
        .login_mailbox(common::mailfake::ADA, common::mailfake::ADA_PASSWORD)
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    assert_eq!(s.state.deferred_mailboxes().len(), 1);
    let ada = common::mailfake::ADA.to_owned();
    let id: String = s.dir.sql(move |c| {
        c.query_row(
            "SELECT public_id FROM users WHERE email = ?1",
            wemailit_sql::params![ada],
            |r| r.get(0),
        )
        .unwrap()
    });
    let r = a
        .post(
            &format!("/api/v1/admin/people/{id}/block"),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(s.state.deferred_mailboxes().is_empty());
}

#[tokio::test]
async fn read_only_mailcow_cannot_block_but_wemailit_can() {
    let mc = fake(MailcowState::ReadOnly);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let v = a.get("/api/v1/admin/people").await.json();
    assert_eq!(v["mailcow"]["canBlock"], false);
    // Only Mailcow asked: refused, nothing sent.
    for path in ["block", "mailcow/block", "mailcow/allow"] {
        let body = if path == "block" {
            json!({ "blockSignIn": false, "blockMailcow": true })
        } else {
            json!({})
        };
        let r = a
            .post(
                &format!("/api/v1/admin/people/{}/{path}", id_of(SAM)),
                &body,
            )
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{path}: {}", r.body);
    }
    assert_eq!(mc.calls(), Vec::<(String, bool)>::new());
    // Both asked: Mailcow never stops the WeMailIt block; the Mailcow half is
    // not done, with its reason, and nothing is sent.
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = r.json();
    assert_eq!(v["outcome"]["signedInBlocked"], true);
    assert_eq!(v["outcome"]["mailcow"], "failed");
    assert_eq!(v["outcome"]["mailcowFailure"], "read_only");
    assert_eq!(v["detail"]["mailcowSignIn"], "block_failed");
    assert_eq!(mc.calls(), Vec::<(String, bool)>::new());
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/unblock", id_of(SAM)),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"]["mailcow"], "not_asked");
    // Neither asked.
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": false, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

/// Mailcow never stops the WeMailIt block: each refusal of the Mailcow half
/// (the key refused, WeMailIt cannot tell whether Mailcow allows changes,
/// another Mailcow change of the person still running) still blocks WeMailIt
/// sign-in and reports the Mailcow half failed, with its reason; nothing is
/// sent. Asked alone, the Mailcow block is refused.
#[tokio::test]
async fn each_mailcow_refusal_still_blocks_in_wemailit() {
    for (state, failure) in [
        (MailcowState::KeyRefused, "key_refused"),
        (MailcowState::NotAnswering, "unreachable"),
        (MailcowState::ChangesAllowed, "busy"),
    ] {
        let mc = fake(state);
        let s = server_with(&mc);
        let mut a = s.set_up().await;
        s.add_user(SAM, USER_PASSWORD).await;
        let held = (failure == "busy").then(|| {
            s.state
                .mailcow_person_locks()
                .try_lock(&id_of(SAM))
                .unwrap()
        });
        let r = a
            .post(
                &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
                &json!({ "blockSignIn": true, "blockMailcow": true }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{failure}: {}", r.body);
        let v = r.json();
        assert_eq!(v["outcome"]["signedInBlocked"], true, "{failure}");
        assert_eq!(v["outcome"]["mailcow"], "failed", "{failure}");
        assert_eq!(v["outcome"]["mailcowFailure"], failure);
        assert_eq!(v["detail"]["person"]["status"], "blocked");
        // Busy leaves the stored state to the change that runs.
        let stored = if failure == "busy" {
            "unchanged"
        } else {
            "block_failed"
        };
        assert_eq!(v["detail"]["mailcowSignIn"], stored, "{failure}");
        assert_eq!(mc.calls(), Vec::<(String, bool)>::new(), "{failure}");
        let failed = audit_rows(&s)
            .into_iter()
            .find(|r| r.1 == "person.mailcow_block_failed")
            .unwrap();
        assert_eq!(failed.2["failure"], failure);
        // The Mailcow block alone: refused, nothing done.
        let r = a
            .post(
                &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
                &json!({ "blockSignIn": false, "blockMailcow": true }),
            )
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{failure}: {}", r.body);
        assert_eq!(count_rows(&s, "person.mailcow_block_asked"), 0, "{failure}");
        drop(held);
    }
}
#[tokio::test]
async fn an_administrator_cannot_block_themselves() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    let me = a.get("/api/v1/admin/people").await.json()["you"]
        .as_str()
        .unwrap()
        .to_owned();
    let d = a.get(&format!("/api/v1/admin/people/{me}")).await.json();
    assert_eq!(d["detail"]["isYou"], true);
    assert_eq!(
        d["detail"]["blockRefusal"],
        "You cannot block yourself. Another administrator can."
    );
    for body in [
        json!({ "blockSignIn": true, "blockMailcow": false }),
        json!({ "blockSignIn": false, "blockMailcow": true }),
    ] {
        let r = a
            .post(&format!("/api/v1/admin/people/{me}/block"), &body)
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    }
    let r = a
        .post(
            &format!("/api/v1/admin/people/{me}/mailcow/block"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(mc.calls(), Vec::<(String, bool)>::new());
    // Still an administrator who can sign in.
    signed_in(&s, ADMIN_EMAIL, ADMIN_PASSWORD).await;
}

/// Two administrators block each other at the same moment: the write
/// transaction serialises them, so exactly one block happens and an
/// administrator who can sign in is left.
#[tokio::test]
async fn two_administrators_blocking_each_other_leave_one_administrator() {
    for _ in 0..3 {
        let s = TestServer::new();
        let _ = s.set_up().await;
        add_admin(&s, INES).await;
        let mut dana = signed_in(&s, ADMIN_EMAIL, ADMIN_PASSWORD).await;
        let mut ines = signed_in(&s, INES, USER_PASSWORD).await;
        let dana_id = dana.get("/api/v1/admin/people").await.json()["you"]
            .as_str()
            .unwrap()
            .to_owned();
        let body = json!({ "blockSignIn": true, "blockMailcow": false });
        let ines_path = format!("/api/v1/admin/people/{}/block", id_of(INES));
        let dana_path = format!("/api/v1/admin/people/{dana_id}/block");
        let (r1, r2) = tokio::join!(dana.post(&ines_path, &body), ines.post(&dana_path, &body),);
        let ok = [r1.status, r2.status]
            .iter()
            .filter(|s| **s == StatusCode::OK)
            .count();
        assert_eq!(ok, 1, "{} / {}", r1.body, r2.body);
        // The loser is refused as no longer an administrator who can sign in
        // (its session ended with the block, or the actor check inside the
        // transaction found it blocked), never by a "last administrator" rule.
        let loser = if r1.status == StatusCode::OK {
            &r2
        } else {
            &r1
        };
        assert!(
            [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN].contains(&loser.status),
            "{}",
            loser.body
        );
        // The one left able to sign in is the one who blocked.
        let winner = if r1.status == StatusCode::OK {
            ADMIN_EMAIL
        } else {
            INES
        };
        let active: Vec<String> = s.dir.sql(|c| {
            c.query_map(
                "SELECT email FROM users WHERE role = 'administrator' AND NOT disabled",
                [],
                |r| r.get(0),
            )
            .unwrap()
        });
        assert_eq!(active, [winner]);
    }
}

/// What keeps an administrator able to sign in: the one who blocks must be an
/// administrator who can sign in, and cannot block themselves. So blocking the
/// only other administrator works, and the actor remains.
#[tokio::test]
async fn whoever_blocks_remains_an_administrator() {
    let s = TestServer::new();
    let mut dana = s.set_up().await;
    add_admin(&s, INES).await;
    let r = dana
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(INES)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Dana is now the only administrator who can sign in; the panel offers no
    // Block for her own row, only because it is her own.
    let me = dana.get("/api/v1/admin/people").await.json()["you"]
        .as_str()
        .unwrap()
        .to_owned();
    let d = dana.get(&format!("/api/v1/admin/people/{me}")).await.json();
    assert_eq!(
        d["detail"]["blockRefusal"],
        "You cannot block yourself. Another administrator can."
    );
    signed_in(&s, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    // A blocked administrator cannot block anyone: refused before any change.
    let mut ines = s.client();
    assert_eq!(
        ines.login(INES, USER_PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn ordinary_and_blocked_people_cannot_use_the_people_routes() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    s.add_user(INES, USER_PASSWORD).await;
    let mut sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let routes: Vec<(axum::http::Method, String, Option<Value>)> = vec![
        (axum::http::Method::GET, "/api/v1/admin/people".into(), None),
        (
            axum::http::Method::GET,
            format!("/api/v1/admin/people/{}", id_of(INES)),
            None,
        ),
        (
            axum::http::Method::POST,
            "/api/v1/admin/people".into(),
            Some(json!({ "email": "jonas@example.com", "name": "Jonas" })),
        ),
        (
            axum::http::Method::POST,
            format!("/api/v1/admin/people/{}/block", id_of(INES)),
            Some(json!({ "blockSignIn": true, "blockMailcow": true })),
        ),
        (
            axum::http::Method::POST,
            format!("/api/v1/admin/people/{}/unblock", id_of(INES)),
            Some(json!({})),
        ),
        (
            axum::http::Method::POST,
            format!("/api/v1/admin/people/{}/mailcow/block", id_of(INES)),
            Some(json!({})),
        ),
        (
            axum::http::Method::POST,
            format!("/api/v1/admin/people/{}/mailcow/allow", id_of(INES)),
            Some(json!({})),
        ),
    ];
    // An ordinary person: 403, nothing changes (they cannot act on another person).
    for (m, path, body) in &routes {
        let r = sam.send(m.clone(), path, body.as_ref(), &[]).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{m} {path}"
        );
        // Anonymous: 401.
        let r = s.client().send(m.clone(), path, body.as_ref(), &[]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} {path}");
    }
    assert_eq!(mc.calls(), Vec::<(String, bool)>::new());
    let v = a.get("/api/v1/admin/people").await.json();
    assert_eq!(row(&v, INES)["status"], "active");
    assert_eq!(v["people"].as_array().unwrap().len(), 3);

    // A blocked administrator's session ends: 401 everywhere after.
    add_admin(&s, "ola@example.com").await;
    let mut ola = signed_in(&s, "ola@example.com", USER_PASSWORD).await;
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of("ola@example.com")),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for (m, path, body) in &routes {
        let r = ola.send(m.clone(), path, body.as_ref(), &[]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} {path}");
    }
}

#[tokio::test]
async fn the_recovery_sign_in_cannot_block_or_add_people() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let _ = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut r_client = s.client();
    let r = r_client
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r_client.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let r = r_client
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden")
    );
    let r = r_client
        .post(
            "/api/v1/admin/people",
            &json!({ "email": "jonas@example.com", "name": "Jonas" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Even with a fresh proof: Block, Add Person, the Mailcow block and allow.
    r_client.confirm_password(ADMIN_PASSWORD).await;
    let sam = id_of(SAM);
    for (path, body) in [
        (
            format!("/api/v1/admin/people/{sam}/block"),
            json!({ "blockSignIn": true, "blockMailcow": false }),
        ),
        (
            "/api/v1/admin/people".to_owned(),
            json!({ "email": "jonas@example.com", "name": "Jonas" }),
        ),
        (
            format!("/api/v1/admin/people/{sam}/mailcow/block"),
            json!({}),
        ),
        (
            format!("/api/v1/admin/people/{sam}/mailcow/allow"),
            json!({}),
        ),
    ] {
        let r = r_client.post(&path, &body).await;
        assert_eq!(
            (r.status, r.code().as_str()),
            (StatusCode::FORBIDDEN, "forbidden"),
            "{path}: {}",
            r.body
        );
    }
    // Nor read Devices.
    let r = r_client.get("/api/v1/admin/devices").await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden")
    );
    assert!(!r.body.contains(SAM));
    // People and a person's panel can be read ("admins can recover
    // everything", 2026-12-05): Unblock needs them.
    let r = r_client.get("/api/v1/admin/people").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains(SAM));
    let r = r_client.get(&format!("/api/v1/admin/people/{sam}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Nothing changed.
    assert!(!audit_rows(&s)
        .iter()
        .any(|(_, action, _)| action.starts_with("person.")));
}

/// "Admins can recover everything" (owner's decision, 2026-12-05): an
/// administrator on the recovery sign-in can Unblock another person. A fresh
/// "Confirm It Is You" is always needed there, never for yourself, and the
/// audit entry says the recovery sign-in was used. Not for someone who is not
/// an administrator.
#[tokio::test]
async fn an_administrator_can_unblock_from_the_recovery_sign_in() {
    let mc = fake(MailcowState::NotSetUp);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    s.add_user(INES, USER_PASSWORD).await;
    let sam = id_of(SAM);
    let r = a
        .post(
            &format!("/api/v1/admin/people/{sam}/block"),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Someone who is not an administrator: refused.
    let mut ines = signed_in(&s, INES, USER_PASSWORD).await;
    let r = ines
        .post(&format!("/api/v1/admin/people/{sam}/unblock"), &json!({}))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );

    let mut rec = s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["session"]["kind"], "recovery", "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    // The administrator has no two-step verification, yet from the recovery
    // sign-in a fresh proof is still needed.
    let unblock = format!("/api/v1/admin/people/{sam}/unblock");
    let r = rec.post(&unblock, &json!({})).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    rec.confirm_password(ADMIN_PASSWORD).await;
    // Never yourself.
    let me = rec.get("/api/v1/admin/people").await.json()["you"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = rec
        .post(&format!("/api/v1/admin/people/{me}/unblock"), &json!({}))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict"),
        "{}",
        r.body
    );
    assert!(r.body.contains("yourself"), "{}", r.body);
    // The unblock itself.
    let r = rec.post(&unblock, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["detail"]["person"]["status"], "active");
    signed_in(&s, SAM, USER_PASSWORD).await;
    // Audited with who did it and that the recovery sign-in was used.
    let rows: Vec<(String, Value)> = audit_rows(&s)
        .into_iter()
        .filter(|(_, action, _)| action == "person.unblocked")
        .map(|(actor, _, d)| (actor, d))
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, ADMIN_EMAIL);
    assert_eq!(rows[0].1["target"], SAM);
    assert_eq!(rows[0].1["targetId"], sam);
    assert_eq!(rows[0].1["fromRecoverySignIn"], true);

    // A normal session's Unblock records false.
    let r = a
        .post(
            &format!("/api/v1/admin/people/{sam}/block"),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = a.post(&unblock, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let last = audit_rows(&s)
        .into_iter()
        .rfind(|(_, action, _)| action == "person.unblocked")
        .unwrap();
    assert_eq!(last.2["fromRecoverySignIn"], false);

    // Block stays refused from the recovery sign-in.
    let r = rec
        .post(
            &format!("/api/v1/admin/people/{sam}/block"),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "forbidden"),
        "{}",
        r.body
    );
}

#[tokio::test]
async fn block_needs_confirm_it_is_you_when_two_step_is_on() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    // Turn two-step verification on for the administrator.
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.post("/api/v1/account/two-step/setup", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let key = r.json()["setupKey"].as_str().unwrap().to_owned();
    let now = s.clock.now();
    let r = a
        .post(
            "/api/v1/account/two-step/setup/confirm",
            &json!({ "code": common::totp(&key, now, 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Long after the last proof.
    s.clock.advance(3600);
    let path = format!("/api/v1/admin/people/{}/block", id_of(SAM));
    let body = json!({ "blockSignIn": true, "blockMailcow": true });
    let r = a.post(&path, &body).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required")
    );
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/unblock", id_of(SAM)),
            &json!({}),
        )
        .await;
    assert_eq!(r.code(), "confirm_required");
    assert_eq!(sessions_of(&s, SAM), 0);
    assert_eq!(mc.calls(), Vec::<(String, bool)>::new());
    // Confirm with a code, then it works.
    s.clock.advance(30);
    let now = s.clock.now();
    let r = a
        .post(
            "/api/v1/account/confirm",
            &json!({ "code": common::totp(&key, now, 0) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = a.post(&path, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn block_without_two_step_needs_no_proof() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    s.clock.advance(3600);
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn blocking_removes_the_stored_mail_password_and_mailbox_login() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    // A stored mail password (as Mailbox Login would leave).
    let sam_id = s.dir.sql(|c| {
        let id: i64 = c
            .query_row(
                "SELECT id FROM users WHERE email = ?1",
                wemailit_sql::params![SAM],
                |r| r.get(0),
            )
            .unwrap();
        c.execute(
            "INSERT INTO mail_secrets (owner, user_id, account, kind, key_id, algorithm, nonce,
                                       ciphertext, updated_at)
             VALUES ('o', ?1, 1, 'imap-password', 'k', 'AES-256-GCM', '\\x00'::bytea, '\\x00'::bytea, 1)",
            wemailit_sql::params![id],
        )
        .unwrap();
        id
    });
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"]["mailPasswordsDeleted"], 1);
    let left: i64 = s.dir.sql(move |c| {
        c.query_row(
            "SELECT COUNT(*) FROM mail_secrets WHERE user_id = ?1",
            wemailit_sql::params![sam_id],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(left, 0);
    // Mailbox Login is refused like a wrong password (before any mail server).
    let r = s.client().login_mailbox(SAM, "whatever").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
}

#[tokio::test]
async fn add_person_from_a_mailcow_mailbox() {
    let mc = fake(MailcowState::ReadOnly);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    let r = a
        .post(
            "/api/v1/admin/people",
            &json!({ "email": "Jonas@Example.com", "name": "Jonas Weber" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let d = &r.json()["detail"];
    assert_eq!(d["person"]["email"], "jonas@example.com");
    assert_eq!(d["person"]["role"], "user");
    assert_eq!(d["person"]["signsInWith"], json!(["mail_account"]));
    let has_password: bool = s.dir.sql(|c| {
        c.query_row(
            "SELECT EXISTS (SELECT 1 FROM password_credentials p JOIN users u ON u.id = p.user_id
                             WHERE u.email = 'jonas@example.com')",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert!(!has_password);
    assert!(audit_rows(&s)
        .iter()
        .any(|r| r.1 == "person.added" && r.2["target"] == "jonas@example.com"));
    // Again: someone has it now.
    let r = a
        .post(
            "/api/v1/admin/people",
            &json!({ "email": "jonas@example.com", "name": "Jonas" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // Not a Mailcow mailbox.
    let r = a
        .post(
            "/api/v1/admin/people",
            &json!({ "email": "nobody@example.com", "name": "Nobody" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // Bad input.
    let r = a
        .post("/api/v1/admin/people", &json!({ "email": "x", "name": "" }))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.field_errors(), ["name", "email"]);
    // Mailcow not set up.
    mc.set_state(MailcowState::NotSetUp);
    let r = a
        .post(
            "/api/v1/admin/people",
            &json!({ "email": INES, "name": "Ines" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn nothing_secret_is_answered_or_recorded() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let sam = signed_in(&s, SAM, USER_PASSWORD).await;
    let sam_cookie = sam.session_cookie().unwrap();
    a.get("/api/v1/admin/people").await;
    a.get(&format!("/api/v1/admin/people/{}", id_of(SAM))).await;
    a.post(
        &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
        &json!({ "blockSignIn": true, "blockMailcow": true }),
    )
    .await;
    let seen = a.log.join("\n");
    for secret in [
        USER_PASSWORD,
        ADMIN_PASSWORD,
        common::API_KEY,
        sam_cookie.as_str(),
    ] {
        assert!(!seen.contains(secret), "a response holds a secret");
    }
    let audit = format!("{:?}", audit_rows(&s));
    for secret in [USER_PASSWORD, common::API_KEY, sam_cookie.as_str()] {
        assert!(!audit.contains(secret), "the audit log holds a secret");
    }
}

/// A Block that asks only Mailcow (or asks Mailcow for someone already
/// blocked) is recorded as `person.mailcow_block_asked`, never as
/// `person.blocked`.
#[tokio::test]
async fn a_mailcow_only_block_has_its_own_record() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    s.add_user(INES, USER_PASSWORD).await;
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": false, "blockMailcow": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"]["signedInBlocked"], false);
    assert_eq!(r.json()["outcome"]["mailcow"], "done");
    assert_eq!(r.json()["detail"]["person"]["status"], "active");
    let rows = audit_rows(&s);
    assert!(!rows.iter().any(|r| r.1 == "person.blocked"));
    let asked = rows
        .iter()
        .find(|r| r.1 == "person.mailcow_block_asked")
        .unwrap();
    assert_eq!(asked.2["wemailit"], "not_asked");
    assert!(rows.iter().any(|r| r.1 == "person.mailcow_blocked"));
    // Sam's Recent Activity says what happened, not "blocked".
    let d = a
        .get(&format!("/api/v1/admin/people/{}", id_of(SAM)))
        .await
        .json();
    let actions: Vec<&str> = d["detail"]["activity"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        ["person.mailcow_blocked", "person.mailcow_block_asked"],
        "{d}"
    );

    // Ines is already blocked: asking Mailcow too still works, once.
    a.post(
        &format!("/api/v1/admin/people/{}/block", id_of(INES)),
        &json!({ "blockSignIn": true, "blockMailcow": false }),
    )
    .await;
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(INES)),
            &json!({ "blockSignIn": true, "blockMailcow": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"]["signedInBlocked"], false);
    assert_eq!(r.json()["outcome"]["mailcow"], "done");
    let rows = audit_rows(&s);
    let for_ines = |action: &str| {
        rows.iter()
            .filter(|r| r.1 == action && r.2["target"] == INES)
            .count()
    };
    assert_eq!(for_ines("person.blocked"), 1);
    assert_eq!(for_ines("person.mailcow_block_asked"), 1);
}

/// Allow Sign-In In Mailcow Again only after WeMailIt blocked (or tried to):
/// it never lifts a block made in Mailcow itself.
#[tokio::test]
async fn allow_in_mailcow_only_lifts_a_block_wemailit_made() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    let allow = format!("/api/v1/admin/people/{}/mailcow/allow", id_of(SAM));
    // Blocked by hand in Mailcow; WeMailIt did nothing.
    mc.mailboxes.lock().unwrap()[1].sign_in_blocked = true;
    let r = a.post(&allow, &json!({})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    // A failed WeMailIt block did not block either.
    mc.fail(Some(MailcowFailure::Refused));
    a.post(
        &format!("/api/v1/admin/people/{}/mailcow/block", id_of(SAM)),
        &json!({}),
    )
    .await;
    mc.fail(None);
    assert_eq!(
        a.post(&allow, &json!({})).await.status,
        StatusCode::CONFLICT
    );
    assert!(
        !mc.calls().iter().any(|c| !c.1),
        "Mailcow was asked to allow"
    );
    assert!(mc.mailboxes.lock().unwrap()[1].sign_in_blocked);
    // After a WeMailIt block, Allow works.
    a.post(
        &format!("/api/v1/admin/people/{}/mailcow/block", id_of(SAM)),
        &json!({}),
    )
    .await;
    let r = a.post(&allow, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"]["mailcow"], "done");
}

/// Two administrators change one person's Mailcow sign-in at the same moment:
/// the changes run one after the other, so what is stored is Mailcow's last
/// answer.
#[tokio::test]
async fn two_mailcow_changes_at_once_are_recorded_in_mailcows_order() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    add_admin(&s, INES).await;
    s.add_user(SAM, USER_PASSWORD).await;
    let mut ines = signed_in(&s, INES, USER_PASSWORD).await;
    let block = format!("/api/v1/admin/people/{}/mailcow/block", id_of(SAM));
    let allow = format!("/api/v1/admin/people/{}/mailcow/allow", id_of(SAM));
    let empty = json!({});
    a.post(&block, &empty).await;
    for _ in 0..5 {
        let (r1, r2) = tokio::join!(a.post(&block, &empty), ines.post(&allow, &empty));
        assert_eq!(r1.status, StatusCode::OK, "{}", r1.body);
        // Allow may find the block already undone by itself: then it is refused.
        assert!(
            [StatusCode::OK, StatusCode::CONFLICT].contains(&r2.status),
            "{}",
            r2.body
        );
        let in_mailcow = mc.mailboxes.lock().unwrap()[1].sign_in_blocked;
        let d = a
            .get(&format!("/api/v1/admin/people/{}", id_of(SAM)))
            .await
            .json();
        let stored = d["detail"]["mailcowSignIn"].as_str().unwrap().to_owned();
        assert_eq!(
            stored,
            if in_mailcow { "blocked" } else { "unchanged" },
            "stored {stored} while Mailcow says blocked = {in_mailcow}"
        );
        if !in_mailcow {
            a.post(&block, &json!({})).await;
        }
    }
}

/// Mailcow hangs: the Block answers within the request's time limit, with the
/// WeMailIt part done and the Mailcow part "not known yet" (the real timeout
/// path, with short limits).
#[tokio::test]
async fn a_hanging_mailcow_is_cut_off_and_recorded_as_not_known() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = TestServer::builder()
        .mailcow(mc.clone())
        .mailcow_limits(wemailit_server::mailcow_control::MailcowLimits {
            call: std::time::Duration::from_secs(1),
            request: std::time::Duration::from_secs(3),
        })
        .build();
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    mc.hang(true);
    let started = std::time::Instant::now();
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    let v = r.json();
    assert_eq!(v["outcome"]["signedInBlocked"], true);
    assert_eq!(v["outcome"]["mailcow"], "unknown");
    assert_eq!(v["outcome"]["mailcowFailure"], "not_answering");
    assert_eq!(v["detail"]["mailcowSignIn"], "block_pending");
    assert!(audit_rows(&s)
        .iter()
        .any(|r| r.1 == "person.mailcow_block_unknown"));
    // The person's lock was let go: Try Again runs once Mailcow answers.
    mc.hang(false);
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/mailcow/block", id_of(SAM)),
            &json!({}),
        )
        .await;
    assert_eq!(r.json()["outcome"]["mailcow"], "done", "{}", r.body);
}

/// The stored values a Mailcow client will need: a refused key is its own
/// state (nothing read, nothing tried), and "nothing was sent" and "the mailbox
/// is turned off" are definite failures, not "not known".
#[tokio::test]
async fn a_refused_key_and_definite_failures_are_their_own_values() {
    let mc = fake(MailcowState::KeyRefused);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    s.add_user(INES, USER_PASSWORD).await;
    let v = a.get("/api/v1/admin/people").await.json();
    assert_eq!(v["mailcow"]["state"], "key_refused");
    assert_eq!(v["mailcow"]["canBlock"], false);
    assert!(v["sync"].is_null());
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": false, "blockMailcow": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(mc.calls(), Vec::<(String, bool)>::new());

    mc.set_state(MailcowState::ChangesAllowed);
    for (who, failure) in [
        (SAM, MailcowFailure::Unreachable),
        (INES, MailcowFailure::TurnedOff),
    ] {
        mc.fail(Some(failure));
        let r = a
            .post(
                &format!("/api/v1/admin/people/{}/mailcow/block", id_of(who)),
                &json!({}),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let v = r.json();
        assert_eq!(v["outcome"]["mailcow"], "failed");
        assert_eq!(v["outcome"]["mailcowFailure"], failure.as_str());
        assert_eq!(v["detail"]["mailcowSignIn"], "block_failed");
        assert_eq!(v["detail"]["mailcowFailure"], failure.as_str());
    }
}

/// People are sorted by name without regard to case (as on the Single Sign-On
/// page); someone with no activity record yet (as after the upgrade) shows the
/// activity of their live session.
#[tokio::test]
async fn people_sort_without_case_and_show_activity_from_before_the_upgrade() {
    let s = TestServer::new();
    let mut a = s.set_up().await;
    for (email, name) in [
        ("zed@example.com", "Zed"),
        ("alice@example.com", "alice"),
        ("bo@example.com", "Bo"),
    ] {
        s.add_user(email, USER_PASSWORD).await;
        let (email, name) = (email.to_owned(), name.to_owned());
        s.dir.sql(move |c| {
            c.execute(
                "UPDATE users SET name = ?2 WHERE email = ?1",
                wemailit_sql::params![email, name],
            )
            .unwrap();
        });
    }
    drop(signed_in(&s, "bo@example.com", USER_PASSWORD).await);
    s.dir.sql(|c| {
        c.execute("DELETE FROM person_states", []).unwrap();
    });
    let v = a.get("/api/v1/admin/people").await.json();
    let names: Vec<&str> = v["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Dana Reyes", "alice", "Bo", "Zed"]);
    assert!(row(&v, "bo@example.com")["lastActiveAt"].is_i64(), "{v}");
    assert!(row(&v, "zed@example.com")["lastActiveAt"].is_null());
}

/// Recent Activity says who acted: the administrator's own panel shows that they
/// blocked Sam (with Sam as the target), Sam's panel shows that Sam was blocked. Only
/// the panel's actions are listed; a mail action is left out.
#[tokio::test]
async fn recent_activity_says_who_acted_and_lists_only_panel_actions() {
    let mc = fake(MailcowState::ChangesAllowed);
    let s = server_with(&mc);
    let mut a = s.set_up().await;
    s.add_user(SAM, USER_PASSWORD).await;
    drop(signed_in(&s, SAM, USER_PASSWORD).await);
    s.dir.sql(|c| {
        c.execute(
            "INSERT INTO audit_log (at, actor, action, details)
             VALUES (1, ?1, 'mail.contact_created', '{}')",
            wemailit_sql::params![SAM],
        )
        .unwrap();
    });
    let r = a
        .post(
            &format!("/api/v1/admin/people/{}/block", id_of(SAM)),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let sam = a
        .get(&format!("/api/v1/admin/people/{}", id_of(SAM)))
        .await
        .json();
    let acts = sam["detail"]["activity"].as_array().unwrap();
    let actions: Vec<&str> = acts.iter().map(|x| x["action"].as_str().unwrap()).collect();
    assert_eq!(actions, ["person.blocked", "auth.signed_in"], "{sam}");
    assert_eq!(acts[0]["role"], "to_them");
    assert_eq!(acts[0]["actor"], ADMIN_EMAIL);
    assert!(acts[0]["target"].is_null());
    assert_eq!(acts[1]["role"], "by_them");
    assert!(acts[1]["target"].is_null());

    let you = a.get("/api/v1/auth/session").await.json()["user"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mine = a.get(&format!("/api/v1/admin/people/{you}")).await.json();
    let blocked = mine["detail"]["activity"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["action"] == "person.blocked")
        .unwrap()
        .clone();
    assert_eq!(blocked["role"], "by_them");
    assert_eq!(blocked["target"], SAM);
}
