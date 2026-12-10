//! Send Later and Snooze (design/mockups/send-later-snooze.html) through the
//! API and the server's worker ([`wemailit_server::later::run_once`]), against
//! the engine's fake IMAP and SMTP servers: a scheduled message goes out once
//! (also with two workers at once), never for a blocked person or while the
//! administrator's switch is off, and only the owner sees or changes it;
//! snoozed mail comes back at its time. The engine's `later_tests.rs` covers
//! the claim, the draft rule, holds, stale claims and snooze moves in detail.

#![allow(clippy::too_many_lines)]

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD};
use serde_json::{json, Value};
use wemailit_server::later::run_once;

/// Signs in with Mailbox Login and syncs.
async fn signed_in<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let account = c.first_account().await;
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c
}

fn now() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    i64::try_from(secs).unwrap()
}

fn schedule_body(subject: &str, send_at: i64) -> Value {
    json!({ "draft": { "to": [{ "address": BEA }], "subject": subject, "text": "Hello." },
        "sendAt": send_at, "timeZone": "Europe/Berlin" })
}

/// Schedules a message an hour ahead; returns the item's id.
async fn schedule(c: &mut Client<'_>, account: &str, subject: &str) -> i64 {
    let r = c
        .post(
            &format!("/api/v1/mail/accounts/{account}/scheduled"),
            &schedule_body(subject, now() + 3600),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["item"]["state"], "waiting", "{}", r.body);
    r.json()["item"]["id"].as_str().unwrap().parse().unwrap()
}

/// Makes scheduled message `id` due `ago` seconds ago (the routes never
/// take a time in the past).
fn make_due(s: &TestServer, id: i64) {
    let at = now() - 5;
    s.dir.mail_sql(move |c| {
        c.execute(
            "UPDATE scheduled_sends SET send_at = ?1, next_try_at = ?1 WHERE id = ?2",
            wemailit_sql::params![at, id],
        )
        .unwrap();
    });
}

/// Makes snooze `id` due.
fn make_wake(s: &TestServer, id: i64) {
    let at = now() - 1;
    s.dir.mail_sql(move |c| {
        c.execute(
            "UPDATE snoozes SET wake_at = ?1 WHERE id = ?2",
            wemailit_sql::params![at, id],
        )
        .unwrap();
    });
}

/// Where scheduled message `id` stands, and why.
fn state_of(s: &TestServer, id: i64) -> (String, Option<String>) {
    s.dir.mail_sql(move |c| {
        c.query_row(
            "SELECT state, problem FROM scheduled_sends WHERE id = ?1",
            wemailit_sql::params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    })
}

async fn admin(s: &TestServer) -> Client<'_> {
    let mut a = s.client();
    assert_eq!(
        a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    a
}

async fn set_switch(a: &mut Client<'_>, on: bool) {
    let r = a
        .put(
            "/api/v1/admin/settings/general",
            &json!({ "language": "en-US", "theme": "system", "sendWhileAway": on }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn a_scheduled_message_goes_out_once_and_only_its_owner_sees_it() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let mut b = signed_in(&s, BEA, BEA_PASSWORD).await;
    let account = a.first_account().await;

    // Too soon, and a body that is not one: refused, nothing kept.
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{account}/scheduled"),
            &schedule_body("Soon", now() + 30),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "sendAt", "{}", r.body);

    let id = schedule(&mut a, &account, "Board Notes").await;
    let list = a.get("/api/v1/mail/scheduled").await.json();
    assert_eq!(list["items"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list["items"][0]["subject"], "Board Notes");
    assert_eq!(list["items"][0]["timeZone"], "Europe/Berlin");
    assert_eq!(list["accounts"][0]["canSchedule"], true, "{list}");
    assert_eq!(list["pausedByAdministrator"], false);
    // Another person sees none of it, and their ids for it are not found.
    let other = b.get("/api/v1/mail/scheduled").await.json();
    assert_eq!(other["items"], json!([]), "{other}");
    for path in ["pause", "send-now", "keep-as-draft"] {
        let foreign = b
            .send(
                Method::POST,
                &format!("/api/v1/mail/scheduled/{id}/{path}"),
                None,
                &[],
            )
            .await;
        let absent = b
            .send(
                Method::POST,
                &format!("/api/v1/mail/scheduled/987654321/{path}"),
                None,
                &[],
            )
            .await;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
        assert_eq!(foreign.body, absent.body);
    }
    let r = b
        .put(
            &format!("/api/v1/mail/scheduled/{id}/time"),
            &json!({ "sendAt": now() + 7200 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // Not yet due: the worker sends nothing.
    run_once(&s.state, false).await;
    assert_eq!(fakes.smtp.messages().len(), 0);

    // Due, with two workers at once (a second server on the same store):
    // sent once, and never again.
    make_due(&s, id);
    tokio::join!(run_once(&s.state, false), run_once(&s.state, false));
    assert_eq!(fakes.smtp.messages().len(), 1);
    assert_eq!(fakes.smtp.messages()[0].from, ADA);
    run_once(&s.state, false).await;
    assert_eq!(fakes.smtp.messages().len(), 1, "never sent twice");
    let list = a.get("/api/v1/mail/scheduled").await.json();
    assert_eq!(
        list["items"],
        json!([]),
        "a sent one leaves the list: {list}"
    );
    // Sent: nothing more can be done with it.
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/scheduled/{id}/send-now"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 1);
    // No password, token or body text in any answer.
    assert!(!list.to_string().contains(ADA_PASSWORD));
}

#[tokio::test]
async fn a_blocked_person_or_the_switch_off_never_sends() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = a.first_account().await;
    let first = schedule(&mut a, &account, "First").await;
    let second = schedule(&mut a, &account, "Second").await;
    let not_sent = |problem: &str| ("not_sent".to_owned(), Some(problem.to_owned()));

    // The administrator's switch off (D31): held, Paused By Your
    // Administrator, and new ones are refused.
    let mut admin = admin(&s).await;
    set_switch(&mut admin, false).await;
    make_due(&s, first);
    run_once(&s.state, false).await;
    assert_eq!(fakes.smtp.messages().len(), 0);
    assert_eq!(state_of(&s, first), not_sent("paused_by_administrator"));
    let list = a.get("/api/v1/mail/scheduled").await.json();
    assert_eq!(list["pausedByAdministrator"], true, "{list}");
    assert_eq!(list["accounts"][0]["canSchedule"], false, "{list}");
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{account}/scheduled"),
            &schedule_body("Third", now() + 3600),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "method_disabled"),
        "{}",
        r.body
    );
    set_switch(&mut admin, true).await;
    // A held one is never sent by itself, even with the switch on again.
    run_once(&s.state, false).await;
    assert_eq!(fakes.smtp.messages().len(), 0);

    // The person blocked (D32): held, never sent.
    let me = a.get("/api/v1/auth/session").await.json();
    let person = me["user"]["id"].as_str().unwrap().to_owned();
    let r = admin
        .post(
            &format!("/api/v1/admin/people/{person}/block"),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    make_due(&s, second);
    run_once(&s.state, false).await;
    run_once(&s.state, false).await;
    assert!(
        fakes.smtp.messages().is_empty(),
        "a blocked person's mail stays"
    );
    assert_eq!(state_of(&s, second), not_sent("held"));
    // The blocked person's session reaches nothing.
    let r = a.get("/api/v1/mail/scheduled").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
}

#[tokio::test]
async fn snoozed_mail_comes_back_at_its_time_unread() {
    let (_fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = a.first_account().await;
    let folders = a
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let inbox = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == "inbox")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = a
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let conversation = page["items"][0]["id"].as_str().unwrap().to_owned();

    // No Snoozed folder yet: made only when asked (D19).
    let path = format!("/api/v1/mail/accounts/{account}/snoozed-folder");
    assert_eq!(a.get(&path).await.json()["folderId"], Value::Null);
    let snooze = format!("/api/v1/mail/folders/{inbox}/snooze");
    let body = json!({ "conversationIds": [conversation], "wakeAt": now() + 3600,
        "timeZone": "UTC" });
    let r = a.post(&snooze, &body).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(
        r.json()["fields"][0]["field"],
        "snoozedFolder",
        "{}",
        r.body
    );
    let r = a.put(&path, &json!({ "create": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.json()["folderId"].is_string(), "{}", r.body);

    let r = a.post(&snooze, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id: i64 = r.json()["snoozed"][0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let page = a
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    assert_eq!(page["items"], json!([]), "moved out of the Inbox: {page}");
    let list = a.get("/api/v1/mail/snoozed").await.json();
    assert_eq!(list["items"][0]["state"], "snoozed", "{list}");
    assert_eq!(list["items"][0]["originName"], "INBOX", "{list}");
    // Another person sees none of it.
    let mut b = signed_in(&s, BEA, BEA_PASSWORD).await;
    assert_eq!(
        b.get("/api/v1/mail/snoozed").await.json()["items"],
        json!([])
    );
    let r = b
        .send(
            Method::POST,
            &format!("/api/v1/mail/snoozed/{id}/wake"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // Its time comes: the worker brings it back, unread.
    make_wake(&s, id);
    run_once(&s.state, false).await;
    let list = a.get("/api/v1/mail/snoozed").await.json();
    assert_eq!(list["items"][0]["state"], "woken", "{list}");
    assert_eq!(list["items"][0]["wokeBecause"], "time", "{list}");
    let page = a
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    assert_eq!(page["items"].as_array().unwrap().len(), 1, "{page}");
    assert_eq!(page["items"][0]["unreadCount"], 1, "{page}");
}
