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
use wemailit_server::later::{run_once, start_round};

/// The longest a test waits for one worker round, or for anything the
/// worker should do: a hang fails the test instead of stopping the run.
const BOUND: std::time::Duration = std::time::Duration::from_secs(180);

/// One worker round, within [`BOUND`].
async fn round(s: &TestServer) {
    tokio::time::timeout(BOUND, run_once(&s.state, false))
        .await
        .expect("a worker round did not end");
}

/// `f`, within [`BOUND`].
async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(BOUND, f)
        .await
        .unwrap_or_else(|_| panic!("{what} did not happen in time"))
}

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
    round(&s).await;
    assert_eq!(fakes.smtp.messages().len(), 0);

    // Due, with two workers at once (a second server on the same store):
    // sent once, and never again.
    make_due(&s, id);
    tokio::join!(round(&s), round(&s));
    assert_eq!(fakes.smtp.messages().len(), 1);
    assert_eq!(fakes.smtp.messages()[0].from, ADA);
    round(&s).await;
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

    // The administrator's switch off (D31): nothing is sent or claimed, it
    // is listed Paused By Your Administrator, and new ones are refused.
    let mut admin = admin(&s).await;
    set_switch(&mut admin, false).await;
    make_due(&s, first);
    round(&s).await;
    assert_eq!(fakes.smtp.messages().len(), 0);
    assert_eq!(state_of(&s, first), ("waiting".to_owned(), None));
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
    // Leaving the switch out keeps it off (security review L4).
    let r = admin
        .put(
            "/api/v1/admin/settings/general",
            &json!({ "language": "en-US", "theme": "system" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["sendWhileAway"], false, "{}", r.body);
    round(&s).await;
    assert_eq!(fakes.smtp.messages().len(), 0);
    // On again: the switch-off was temporary, it goes by itself (L8).
    set_switch(&mut admin, true).await;
    round(&s).await;
    assert_eq!(fakes.smtp.messages().len(), 1);
    assert_eq!(state_of(&s, first).0, "sent");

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
    round(&s).await;
    round(&s).await;
    assert_eq!(
        fakes.smtp.messages().len(),
        1,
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
    round(&s).await;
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

/// Sets scheduled message `id`'s kept reach and mark.
fn set_scope(s: &TestServer, id: i64, scope: &str) {
    let scope = scope.to_owned();
    s.dir.mail_sql(move |c| {
        c.execute(
            "UPDATE scheduled_sends SET host_scope = ?1 WHERE id = ?2",
            wemailit_sql::params![scope, id],
        )
        .unwrap();
    });
}

fn scope_of(s: &TestServer, id: i64) -> String {
    s.dir.mail_sql(move |c| {
        c.query_row(
            "SELECT host_scope FROM scheduled_sends WHERE id = ?1",
            wemailit_sql::params![id],
            |r| r.get(0),
        )
        .unwrap()
    })
}

#[tokio::test]
async fn the_sending_limits_count_every_recipient_of_a_scheduled_copy() {
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_send_recipients.max = 3;
    let (fakes, s) = mailfake::start_with(
        wemailit_core::testing::FakeSmtpOptions::default(),
        |o| o,
        |b| b.throttle(&policies),
    )
    .await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = a.first_account().await;
    let many = |subject: &str| {
        json!({ "draft": { "to": [{ "address": BEA }, { "address": "c@example.net" },
            { "address": "d@example.net" }, { "address": "e@example.net" }],
            "subject": subject, "text": "Hello." },
            "sendAt": now() + 3600, "timeZone": "UTC" })
    };
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{account}/scheduled"),
            &many("Four"),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id: i64 = r.json()["item"]["id"].as_str().unwrap().parse().unwrap();
    // Unattended: four recipients over a budget of three are not sent, and
    // tried again later (security review M1).
    make_due(&s, id);
    round(&s).await;
    assert_eq!(fakes.smtp.messages().len(), 0);
    assert_eq!(
        state_of(&s, id),
        ("waiting".to_owned(), Some("limits".to_owned()))
    );
    // Send Now: Not Sent, Limits.
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/scheduled/{id}/send-now"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "not_sent", "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 0);
    // Two recipients fit, and are counted: a second copy of two does not.
    let two = |subject: &str| {
        json!({ "draft": { "to": [{ "address": BEA }, { "address": "c@example.net" }],
            "subject": subject, "text": "Hello." },
            "sendAt": now() + 3600, "timeZone": "UTC" })
    };
    let mut ids = Vec::new();
    for subject in ["Two A", "Two B"] {
        let r = a
            .post(
                &format!("/api/v1/mail/accounts/{account}/scheduled"),
                &two(subject),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        ids.push(
            r.json()["item"]["id"]
                .as_str()
                .unwrap()
                .parse::<i64>()
                .unwrap(),
        );
    }
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/scheduled/{}/send-now", ids[0]),
            None,
            &[],
        )
        .await;
    assert_eq!(r.json()["outcome"], "sent", "{}", r.body);
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/scheduled/{}/send-now", ids[1]),
            None,
            &[],
        )
        .await;
    assert_eq!(r.json()["outcome"], "not_sent", "{}", r.body);
    assert_eq!(r.json()["item"]["problem"], "limits", "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 1);
}

#[tokio::test]
async fn the_worker_holds_what_its_checks_refuse() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = a.first_account().await;
    let held = || ("not_sent".to_owned(), Some("held".to_owned()));

    // Made under a Mailbox Login of another IMAP server: held.
    let other = schedule(&mut a, &account, "Other Server").await;
    let kept = scope_of(&s, other);
    let mark = kept.split_once('#').unwrap().1.to_owned();
    set_scope(&s, other, &format!("checked:imap.example.net:993#{mark}"));
    make_due(&s, other);
    round(&s).await;
    assert_eq!(state_of(&s, other), held());

    // Single sign-on scope for a person with no single sign-on: held.
    let sso = schedule(&mut a, &account, "Sso").await;
    let kept = scope_of(&s, sso);
    let (scope, mark) = kept.split_once('#').unwrap();
    let fp = scope.strip_prefix("checked:").unwrap_or(scope).to_owned();
    set_scope(&s, sso, &format!("sso:{fp}#{mark}"));
    make_due(&s, sso);
    round(&s).await;
    assert_eq!(state_of(&s, sso), held());

    // The person is gone: held.
    let gone = schedule(&mut a, &account, "Gone").await;
    make_due(&s, gone);
    s.dir.mail_sql(move |c| {
        c.execute(
            "UPDATE scheduled_sends SET owner = 'user:nobody-here' WHERE id = ?1",
            wemailit_sql::params![gone],
        )
        .unwrap();
    });
    round(&s).await;
    assert_eq!(state_of(&s, gone), held());

    // No saved mailbox password: No Password.
    let nopass = schedule(&mut a, &account, "No Password").await;
    make_due(&s, nopass);
    s.dir.sql(|c| {
        c.execute(
            "UPDATE mail_secrets SET kind = 'kept-for-test' WHERE kind = 'imap-password'",
            wemailit_sql::params![],
        )
        .unwrap();
    });
    round(&s).await;
    assert_eq!(
        state_of(&s, nopass),
        ("not_sent".to_owned(), Some("no_password".to_owned()))
    );
    s.dir.sql(|c| {
        c.execute(
            "UPDATE mail_secrets SET kind = 'imap-password' WHERE kind = 'kept-for-test'",
            wemailit_sql::params![],
        )
        .unwrap();
    });

    // The mailbox unlinked: held.
    let unlinked = schedule(&mut a, &account, "Unlinked").await;
    make_due(&s, unlinked);
    a.confirm_password(ADA_PASSWORD).await;
    let r = a
        .post(
            &format!("/api/v1/account/mailbox/{account}/unlink"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    round(&s).await;
    assert_eq!(state_of(&s, unlinked), held());
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing was sent");
}

#[tokio::test]
async fn changed_credentials_hold_scheduled_mail_for_a_check() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = a.first_account().await;
    let first = schedule(&mut a, &account, "First").await;
    let second = schedule(&mut a, &account, "Second").await;
    let check = || ("held".to_owned(), Some("credentials_changed".to_owned()));

    // Signing in again with the same mailbox password changes nothing.
    let mut again = s.client();
    assert_eq!(
        again.login_mailbox(ADA, ADA_PASSWORD).await.status,
        StatusCode::OK
    );
    assert_eq!(state_of(&s, first).0, "waiting");

    // Sign Out Everywhere holds every waiting one at once (M5).
    a.confirm_password(ADA_PASSWORD).await;
    let r = a
        .send(Method::DELETE, "/api/v1/account/sessions", None, &[])
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(state_of(&s, first), check());
    assert_eq!(state_of(&s, second), check());
    make_due(&s, first);
    round(&s).await;
    assert_eq!(
        fakes.smtp.messages().len(),
        0,
        "a held one never goes by itself"
    );
    let list = a.get("/api/v1/mail/scheduled").await.json();
    assert_eq!(list["items"][0]["state"], "held", "{list}");
    assert_eq!(list["items"][0]["problem"], "credentials_changed", "{list}");

    // Resume All: back on the schedule; another person resumes nothing.
    let mut b = signed_in(&s, BEA, BEA_PASSWORD).await;
    let r = b
        .post("/api/v1/mail/scheduled/resume-held", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["items"], json!([]), "{}", r.body);
    assert_eq!(state_of(&s, first), check());
    let r = a
        .post("/api/v1/mail/scheduled/resume-held", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["items"].as_array().unwrap().len(), 2, "{}", r.body);
    round(&s).await;
    assert_eq!(fakes.smtp.messages().len(), 1);
    assert_eq!(state_of(&s, first).0, "sent");

    // A change the hooks missed (the mark kept with it no longer matches) is
    // still held at its time.
    let kept = scope_of(&s, second);
    let scope = kept.split_once('#').unwrap().0.to_owned();
    set_scope(&s, second, &format!("{scope}#p0.0.l0.t0.r0.0.m"));
    make_due(&s, second);
    round(&s).await;
    assert_eq!(state_of(&s, second), check());
    assert_eq!(fakes.smtp.messages().len(), 1);

    // The person decides: Send Now sends it.
    let r = a
        .send(
            Method::POST,
            &format!("/api/v1/mail/scheduled/{second}/send-now"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.json()["outcome"], "sent", "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 2);

    // An administrator's two-step reset holds them too.
    let third = schedule(&mut a, &account, "Third").await;
    let me = a.get("/api/v1/auth/session").await.json();
    let person = me["user"]["id"].as_str().unwrap().to_owned();
    let mut admin = admin(&s).await;
    admin.confirm_password(ADMIN_PASSWORD).await;
    let r = admin
        .post(
            &format!("/api/v1/admin/two-step/people/{person}/reset"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(state_of(&s, third), check());
}

#[tokio::test]
async fn may_have_been_sent_goes_again_only_when_confirmed() {
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = a.first_account().await;
    let id = schedule(&mut a, &account, "Maybe").await;
    s.dir.mail_sql(move |c| {
        c.execute(
            "UPDATE scheduled_sends SET state = 'maybe_sent', problem = NULL WHERE id = ?1",
            wemailit_sql::params![id],
        )
        .unwrap();
    });
    let now_path = format!("/api/v1/mail/scheduled/{id}/send-now");
    let r = a.send(Method::POST, &now_path, None, &[]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "maySendTwice", "{}", r.body);
    let r = a
        .put(
            &format!("/api/v1/mail/scheduled/{id}/time"),
            &json!({ "sendAt": now() + 7200 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "maySendTwice", "{}", r.body);
    assert_eq!(state_of(&s, id).0, "maybe_sent");
    let r = a
        .send(
            Method::POST,
            &format!("{now_path}?maySendTwice=nope"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 0);
    let r = a
        .send(
            Method::POST,
            &format!("{now_path}?maySendTwice=true"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "sent", "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 1);
}

#[tokio::test]
async fn a_recovery_session_keeps_the_switch_when_it_is_left_out() {
    let (_fakes, s) = mailfake::start_sending().await;
    let mut a = admin(&s).await;
    set_switch(&mut a, false).await;
    let mut rec = s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    let r = rec
        .put(
            "/api/v1/admin/settings/general",
            &json!({ "language": "en-US", "theme": "dark" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = a.get("/api/v1/admin/settings/general").await;
    assert_eq!(r.json()["sendWhileAway"], false, "{}", r.body);
    assert_eq!(r.json()["theme"], "dark", "{}", r.body);
}

/// Re-review R1: one person's slow send never holds up the next round of
/// anyone else; a person gets one item per round, never two at once.
#[tokio::test]
async fn one_slow_person_never_holds_up_anyone_else() {
    let (fakes, s) = mailfake::start_with_smtp(
        wemailit_core::testing::FakeSmtpOptions {
            hold_after_data: true,
            ..wemailit_core::testing::FakeSmtpOptions::default()
        },
        |o| o,
    )
    .await;
    let (reached, release) = fakes.smtp.held().unwrap();
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let mut b = signed_in(&s, BEA, BEA_PASSWORD).await;
    let ada = a.first_account().await;
    let bea = b.first_account().await;
    let first = schedule(&mut a, &ada, "Slow One").await;
    let second = schedule(&mut a, &ada, "Slow Two").await;
    make_due(&s, first);
    make_due(&s, second);
    // One of Ada's per round; its hand-off stalls.
    let round1 = bounded("round 1", start_round(&s.state, false)).await;
    assert_eq!(round1.len(), 1);
    bounded("Ada's hand-off", reached.notified()).await;
    // Bea's comes due meanwhile: the next round starts it at once, and not
    // Ada's second one (she is still in flight).
    let theirs = schedule(&mut b, &bea, "On Time").await;
    make_due(&s, theirs);
    let round2 = bounded("round 2", start_round(&s.state, false)).await;
    assert_eq!(round2.len(), 1, "only Bea's starts");
    bounded("Bea's hand-off", reached.notified()).await;
    assert_eq!(
        fakes.smtp.messages().len(),
        2,
        "Bea's reached the mail server while Ada's was still stalled"
    );
    release.notify_one();
    release.notify_one();
    for task in round1.into_iter().chain(round2) {
        bounded("a worker task", task).await.unwrap();
    }
    assert_eq!(state_of(&s, first).0, "sent");
    assert_eq!(state_of(&s, theirs).0, "sent");
    assert_eq!(state_of(&s, second).0, "waiting");
    // The next round takes Ada's second one.
    release.notify_one();
    round(&s).await;
    assert_eq!(state_of(&s, second).0, "sent");
    assert_eq!(fakes.smtp.messages().len(), 3, "each sent once");
}

/// Gives person `email` a WeMailIt password (a Mailbox Login person has none).
async fn give_password(s: &TestServer, public_id: &str, password: &str) {
    let phc = s
        .state
        .hasher()
        .hash(
            zeroize::Zeroizing::new(password.to_owned()),
            wemailit_server::password::Lane::Authenticated,
        )
        .await
        .unwrap();
    let public_id = public_id.to_owned();
    s.state
        .db()
        .call(move |c| {
            let user = wemailit_server::store::user_by_public_id(c, &public_id)?.unwrap();
            wemailit_server::store::set_password(c, user.id, &phc, 1)
        })
        .await
        .unwrap();
}

/// Re-review: every event that holds scheduled mail For Your Check, each
/// tested by itself, and a recovery session cannot release a held one.
#[tokio::test]
async fn each_credential_event_holds_scheduled_mail() {
    const PW: &str = "Ada-WeMailIt-Pa55phrase-Lake";
    const PW2: &str = "Ada-Second-Pa55phrase-Hill";
    const PW3: &str = "Ada-Third-Pa55phrase-Moor";
    let (fakes, s) = mailfake::start_sending().await;
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let account = a.first_account().await;
    let me = a.get("/api/v1/auth/session").await.json();
    let person = me["user"]["id"].as_str().unwrap().to_owned();
    give_password(&s, &person, PW).await;
    // The recovery sign-in is for administrators only: Ada is one for that
    // step, then an ordinary person again.
    let role = |role: &'static str| {
        s.dir.sql(move |c| {
            c.execute(
                "UPDATE users SET role = ?1 WHERE email = ?2",
                wemailit_sql::params![role, ADA],
            )
            .unwrap();
        });
    };
    role("administrator");
    let check = || ("held".to_owned(), Some("credentials_changed".to_owned()));

    // A recovery sign-in.
    let before = schedule(&mut a, &account, "Before Recovery").await;
    let mut rec = s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADA, "password": PW }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    assert_eq!(state_of(&s, before), check());
    // The recovery session cannot release it, send it or change its time.
    let r = rec
        .post("/api/v1/mail/scheduled/resume-held", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = rec
        .send(
            Method::POST,
            &format!("/api/v1/mail/scheduled/{before}/send-now"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = rec
        .put(
            &format!("/api/v1/mail/scheduled/{before}/time"),
            &json!({ "sendAt": now() + 7200 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(state_of(&s, before), check());
    role("user");

    // A password change.
    let changed = schedule(&mut a, &account, "Before Change").await;
    let mut p = s.client();
    assert_eq!(p.login(ADA, PW).await.status, StatusCode::OK);
    let r = p
        .post(
            "/api/v1/auth/password",
            &json!({ "currentPassword": PW, "newPassword": PW2 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(state_of(&s, changed), check());

    // An administrator's password link, made (the password not stopped)…
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let made = schedule(&mut a, &account, "Before Link").await;
    let mut admin = admin(&s).await;
    admin.confirm_password(ADMIN_PASSWORD).await;
    let r = admin
        .post(
            &format!("/api/v1/admin/people/{person}/password-link"),
            &json!({ "stopCurrentPassword": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let token = r.json()["linkToken"].as_str().unwrap().to_owned();
    assert_eq!(state_of(&s, made), check());
    // …and used.
    let used = schedule(&mut a, &account, "Before Use").await;
    let mut anon = s.client();
    let r = anon
        .post(
            "/api/v1/set-password/set",
            &json!({ "token": token, "password": PW3 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(state_of(&s, used), check());

    // Sign Out Everywhere leaves its mark too (re-review N2): one that was
    // being sent at that moment and came back to waiting is held at its time.
    let mut a = signed_in(&s, ADA, ADA_PASSWORD).await;
    let racing = schedule(&mut a, &account, "Racing").await;
    a.confirm_password(PW3).await;
    let r = a
        .send(Method::DELETE, "/api/v1/account/sessions", None, &[])
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    s.dir.mail_sql(move |c| {
        c.execute(
            "UPDATE scheduled_sends SET state = 'waiting', problem = NULL WHERE id = ?1",
            wemailit_sql::params![racing],
        )
        .unwrap();
    });
    make_due(&s, racing);
    round(&s).await;
    assert_eq!(state_of(&s, racing), check());

    // A replaced mailbox password: no hook, held by the mark at its time.
    let replaced = schedule(&mut a, &account, "Before New Mailbox Password").await;
    fakes.imap.add_user(ADA, "Ada-New-Mailbox-Pa55");
    let _again = signed_in(&s, ADA, "Ada-New-Mailbox-Pa55").await;
    assert_eq!(state_of(&s, replaced).0, "waiting");
    make_due(&s, replaced);
    round(&s).await;
    assert_eq!(state_of(&s, replaced), check());
    assert_eq!(fakes.smtp.messages().len(), 0, "nothing was sent");
}
