//! Link To Me against a fake Mailcow and a fake IMAP server that accepts the
//! app passwords made there: the link and what the app password allows, a
//! confirmation for every link, the tick for a person's mailbox, every refusal,
//! what is taken back after a failure, Unlink with Mailcow changes on and off,
//! linking again, and links that end with the administrator's role.

#![allow(clippy::too_many_lines)]

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::mailcowfake::{FakeMailcow, RW_KEY};
use common::{Client, Res, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::{json, Value};
use wemailit_core::testing::FakeImap;

const BASE: &str = "/api/v1/admin/mailcow";
/// A mailbox nobody in WeMailIt has.
const SHARED: &str = "old.intern@example.com";
/// A WeMailIt person's mailbox.
const LEE: &str = "lee.chen@example.com";

struct Rig {
    mailcow: FakeMailcow,
    imap: Arc<FakeImap>,
    s: TestServer,
}

impl Rig {
    /// Mailcow control set up with changes allowed, Lee a person of WeMailIt.
    async fn start() -> Self {
        let mailcow = FakeMailcow::start().await;
        mailcow.set_active(SHARED, 1);
        let imap = Arc::new(FakeImap::start().await);
        let s = mailcow.server_with_imap(&imap);
        let mut c = s.client();
        c.start_setup(&s.code()).await;
        let r = c
            .post("/api/v1/setup/complete", &common::default_setup())
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        s.add_user(LEE, USER_PASSWORD).await;
        let rig = Self { mailcow, imap, s };
        let mut a = rig.admin().await;
        a.confirm_password(ADMIN_PASSWORD).await;
        // Through the API: the mail engine learns the new server too.
        let r = a
            .put(
                "/api/v1/admin/settings/mail-server",
                &json!({ "kind": "mailcow", "host": "127.0.0.1", "apiKey": null,
                         "privateNetwork": true }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        a.confirm_password(ADMIN_PASSWORD).await;
        let r = a
            .put(
                &format!("{BASE}/connection"),
                &json!({ "address": rig.mailcow.address(), "keySource": "new",
                         "apiKey": RW_KEY, "changesAllowed": true }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        rig
    }

    async fn admin(&self) -> Client<'_> {
        let mut c = self.s.client();
        let r = c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        c
    }

    /// The password Mailcow was last asked to make.
    fn made_password(&self) -> String {
        self.mailcow
            .seen()
            .iter()
            .rev()
            .find_map(|r| r.body["app_passwd"].as_str().map(str::to_owned))
            .expect("an app password was asked for")
    }

    /// How many app passwords were asked for.
    fn asked(&self) -> usize {
        self.mailcow
            .seen()
            .iter()
            .filter(|r| r.path.ends_with("/add/app-passwd"))
            .count()
    }

    fn last_app_password(&self) -> Value {
        self.mailcow.app_passwords().last().unwrap().clone()
    }

    fn audit(&self, action: &str) -> Vec<Value> {
        let action = action.to_owned();
        self.s.dir.sql(move |c| {
            c.query_map(
                "SELECT details FROM audit_log WHERE action = ?1 ORDER BY id",
                wemailit_sql::params![action],
                |r| r.get::<String>(0),
            )
            .unwrap()
            .iter()
            .map(|t| serde_json::from_str(t).unwrap())
            .collect()
        })
    }

    fn assert_nothing_deleted(&self) {
        for r in self.mailcow.seen() {
            assert!(
                !r.path.contains("/delete/") && r.method != "DELETE",
                "a delete reached Mailcow: {}",
                r.path
            );
        }
    }
}

async fn link(c: &mut Client<'_>, mailbox: &str, allowed: bool) -> Res {
    c.confirm_password(ADMIN_PASSWORD).await;
    link_unconfirmed(c, mailbox, allowed).await
}

async fn link_unconfirmed(c: &mut Client<'_>, mailbox: &str, allowed: bool) -> Res {
    c.post(
        &format!("{BASE}/mailboxes/{mailbox}/link-to-me"),
        &json!({ "allowed": allowed }),
    )
    .await
}

async fn linked(c: &mut Client<'_>, mailbox: &str, allowed: bool) {
    let r = link(c, mailbox, allowed).await;
    done(c, mailbox, &r).await;
}

/// The link `r` answers for is made. A slow machine may answer `running` first.
async fn done(c: &mut Client<'_>, mailbox: &str, r: &Res) {
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    if r.json() == json!({ "result": "running" }) {
        for _ in 0..240 {
            if access(c, mailbox).await["state"] != "linking" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        assert_eq!(access(c, mailbox).await["state"], "linked");
    } else {
        assert_eq!(r.json(), json!({ "result": "linked" }));
    }
}

async fn unlink(c: &mut Client<'_>, mailbox: &str) -> Res {
    // It only takes access away: never asked.
    c.server.signed_in_long_ago();
    c.post(
        &format!("{BASE}/mailboxes/{mailbox}/unlink-from-me"),
        &json!({}),
    )
    .await
}

/// The `linkToMe` of `mailbox`, wherever it is in `v`.
fn find(v: &Value, mailbox: &str) -> Option<Value> {
    match v {
        Value::Array(a) => a.iter().find_map(|v| find(v, mailbox)),
        Value::Object(o) => {
            if o.values().any(|v| v.as_str() == Some(mailbox)) {
                if let Some(l) = o.get("linkToMe") {
                    return Some(l.clone());
                }
            }
            o.values().find_map(|v| find(v, mailbox))
        }
        _ => None,
    }
}

/// "Your Access" of a mailbox in the list.
async fn access(c: &mut Client<'_>, mailbox: &str) -> Value {
    let r = c.get(&format!("{BASE}/mailboxes")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    find(&r.json(), mailbox).unwrap_or_else(|| panic!("no linkToMe of {mailbox}: {}", r.body))
}

async fn my_mail(c: &mut Client<'_>) -> Vec<String> {
    let r = c.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["email"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn linking_makes_an_app_password_nobody_sees_and_opens_the_mailbox() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    assert_eq!(access(&mut a, SHARED).await["state"], "none");
    linked(&mut a, SHARED, false).await;

    // IMAP, SMTP, DAV and Sieve; not POP3 or ActiveSync; named after who and when.
    let app = rig.last_app_password();
    for (k, on) in [
        ("imap_access", 1),
        ("smtp_access", 1),
        ("dav_access", 1),
        ("sieve_access", 1),
        ("pop3_access", 0),
        ("eas_access", 0),
    ] {
        assert_eq!(app[k], on, "{k}: {app}");
    }
    let name = app["name"].as_str().unwrap();
    assert!(name.starts_with("WeMailIt: Dana Reyes 20"), "{name}");

    let v = access(&mut a, SHARED).await;
    assert_eq!(v["state"], "linked", "{v}");
    assert_eq!(v["personName"], Value::Null);
    assert_eq!(my_mail(&mut a).await, [SHARED]);
    // In Mail Accounts it is no mailbox of the administrator's own.
    let mine = a.get("/api/v1/account/mailbox").await.json();
    assert_eq!(mine["administratorMailboxes"][0]["email"], SHARED);
    assert_eq!(mine["administratorMailboxes"][0]["passwordSaved"], true);
    assert_eq!(mine["mailboxes"], json!([]));

    // The app password is in no answer, no audit entry and not in the database
    // in the clear.
    let password = rig.made_password();
    let audit = rig.audit("mailcow.mailbox.linked_to_me");
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["result"], "done");
    assert_eq!(audit[0]["target"], SHARED);
    a.get("/api/v1/admin/audit-log?limit=200").await;
    a.get(&format!("{BASE}/changes")).await;
    assert!(!a.log.join("\n").contains(&password));
    for db in [rig.s.dir.db_bytes(), rig.s.dir.mail_db_bytes()] {
        assert!(!db.windows(password.len()).any(|w| w == password.as_bytes()));
    }

    // Linked already: refused, and no second app password.
    let r = link(&mut a, SHARED, false).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::CONFLICT, "conflict")
    );
    assert_eq!(rig.asked(), 1);
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn links_need_a_confirmation_of_the_last_8_hours() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    rig.s.signed_in_long_ago();
    let r = link_unconfirmed(&mut a, SHARED, false).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
    assert_eq!(rig.asked(), 0);
    linked(&mut a, SHARED, false).await;
    // One confirmation is enough for several mailboxes: this one is refused for
    // want of the tick, not of a confirmation.
    let r = link_unconfirmed(&mut a, "priya.nair@example.com", false).await;
    assert_ne!(r.code(), "confirm_required", "{}", r.body);
    assert_eq!(rig.asked(), 1);
    rig.s.signed_in_long_ago();
    let r = link_unconfirmed(&mut a, "priya.nair@example.com", true).await;
    assert_eq!(r.code(), "confirm_required", "{}", r.body);
}

#[tokio::test]
async fn a_persons_mailbox_needs_the_tick_and_the_person_sees_who_opens_it() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    assert_eq!(access(&mut a, LEE).await["personName"], "Test User");
    let r = link(&mut a, LEE, false).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), ["allowed"]);
    assert_eq!(rig.asked(), 0);
    linked(&mut a, LEE, true).await;
    let audit = rig.audit("mailcow.mailbox.linked_to_me");
    assert_eq!(audit.last().unwrap()["allowed"], true, "{audit:?}");
    assert_eq!(audit.last().unwrap()["person"], "Test User");

    let mut lee = rig.s.client();
    lee.login(LEE, USER_PASSWORD).await;
    let v = lee.get("/api/v1/account/mailbox").await.json();
    assert_eq!(v["openedBy"][0]["administrator"], "Dana Reyes", "{v}");
    assert_eq!(v["openedBy"][0]["email"], LEE);
    assert_eq!(v["administratorMailboxes"], json!([]));
    // And not after Unlink.
    let r = unlink(&mut a, LEE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = lee.get("/api/v1/account/mailbox").await.json();
    assert_eq!(v["openedBy"], json!([]));
}

#[tokio::test]
async fn refusals_ask_mailcow_for_no_app_password() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    // Your own mailbox.
    rig.mailcow.add_mailbox(ADMIN_EMAIL, "Dana Reyes");
    assert_eq!(access(&mut a, ADMIN_EMAIL).await["state"], "own");
    let r = link(&mut a, ADMIN_EMAIL, true).await;
    assert_eq!(r.code(), "conflict", "{}", r.body);
    // Sign-in blocked.
    let r = link(&mut a, "priya.nair@example.com", false).await;
    assert_eq!(r.code(), "conflict", "{}", r.body);
    // Not a mailbox of this Mailcow.
    let r = link(&mut a, "nobody@example.com", false).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // Each is recorded.
    let audit = rig.audit("mailcow.mailbox.linked_to_me");
    let said: Vec<_> = audit
        .iter()
        .map(|e| (e["result"].as_str().unwrap(), e["reason"].as_str().unwrap()))
        .collect();
    assert_eq!(
        said,
        [
            ("refused", "own_mailbox"),
            ("refused", "sign_in_blocked"),
            ("refused", "not_found")
        ],
        "{audit:?}"
    );
    // The Mail Server is another server.
    rig.s.dir.sql(|c| {
        c.execute(
            "UPDATE mail_server SET mailcow_host = 'mail.elsewhere.example' WHERE id = 1",
            wemailit_sql::params![],
        )
        .unwrap();
    });
    let r = link(&mut a, SHARED, false).await;
    assert_eq!(r.code(), "conflict", "{}", r.body);
    assert_eq!(rig.asked(), 0);
    assert_eq!(my_mail(&mut a).await, Vec::<String>::new());
}

#[tokio::test]
async fn an_app_password_the_mail_server_refuses_is_turned_off_again() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    // The mail server does not learn the new password.
    rig.mailcow.state.lock().unwrap().on_app_password = None;
    let r = link(&mut a, SHARED, false).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "mail_authentication_failed"
        ),
        "{}",
        r.body
    );
    assert_eq!(rig.last_app_password()["active"], "0");
    assert_eq!(access(&mut a, SHARED).await["state"], "none");
    assert_eq!(my_mail(&mut a).await, Vec::<String>::new());
    let audit = rig.audit("mailcow.mailbox.linked_to_me");
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["result"], "failed");
    assert_eq!(audit[0]["appPassword"], "turned_off");

    // Mailcow refuses to make one: nothing to turn off.
    rig.mailcow.trouble(|t| {
        t.next_write = Some(json!([{ "type": "danger", "msg": ["access_denied"] }]));
    });
    let r = link(&mut a, SHARED, false).await;
    assert_eq!(r.code(), "mailcow_refused", "{}", r.body);
    assert_eq!(access(&mut a, SHARED).await["state"], "none");
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn an_app_password_whose_answer_was_lost_is_turned_off() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    rig.mailcow.trouble(|t| t.lose_next_answer = true);
    let r = link(&mut a, SHARED, false).await;
    assert_eq!(r.code(), "mailcow_outcome_unknown", "{}", r.body);
    // Not shown as still running; the app password is on in Mailcow.
    assert_eq!(access(&mut a, SHARED).await["state"], "none");
    assert_eq!(rig.last_app_password()["active"], 1);
    // The background finds it by its name.
    rig.s.clock.advance(181);
    rig.s.state.housekeeping_pass().await;
    assert_eq!(rig.last_app_password()["active"], "0");

    // The next try turns off what is left itself, then links.
    let mut a = rig.admin().await;
    rig.mailcow.trouble(|t| t.lose_next_answer = true);
    let r = link(&mut a, SHARED, false).await;
    assert_eq!(r.code(), "mailcow_outcome_unknown", "{}", r.body);
    linked(&mut a, SHARED, false).await;
    let on: Vec<Value> = rig
        .mailcow
        .app_passwords()
        .into_iter()
        .filter(|p| {
            p["name"].as_str().unwrap().starts_with("WeMailIt:")
                && (p["active"] == 1 || p["active"] == "1")
        })
        .collect();
    assert_eq!(on.len(), 1, "{on:?}");
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn unlink_hides_the_mailbox_and_turns_the_app_password_off() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    linked(&mut a, SHARED, false).await;
    let r = unlink(&mut a, SHARED).await;
    assert_eq!(
        r.json(),
        json!({ "appPassword": "turned_off" }),
        "{}",
        r.body
    );
    assert_eq!(rig.last_app_password()["active"], "0");
    assert_eq!(access(&mut a, SHARED).await["state"], "none");
    assert_eq!(my_mail(&mut a).await, Vec::<String>::new());
    let r = unlink(&mut a, SHARED).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // Linking again shows the same account with a new app password.
    linked(&mut a, SHARED, false).await;
    assert_eq!(my_mail(&mut a).await, [SHARED]);
    assert_eq!(rig.asked(), 2);
    assert_eq!(rig.audit("mailcow.mailbox.unlinked_from_me").len(), 1);
    assert_eq!(rig.audit("mailcow.app_password.turned_off").len(), 1);
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn unlink_works_with_changes_off_and_the_app_password_is_turned_off_later() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    linked(&mut a, SHARED, false).await;
    let allow = |on: bool| json!({ "allowed": on });
    let path = format!("{BASE}/changes-allowed");
    assert_eq!(a.put(&path, &allow(false)).await.status, StatusCode::OK);

    let r = unlink(&mut a, SHARED).await;
    assert_eq!(r.json(), json!({ "appPassword": "still_on" }), "{}", r.body);
    assert_eq!(my_mail(&mut a).await, Vec::<String>::new());
    // Nothing is changed in Mailcow while changes are off.
    rig.s.clock.advance(60);
    rig.mailcow.clear_seen();
    rig.s.state.housekeeping_pass().await;
    assert!(rig.mailcow.seen().is_empty(), "{:?}", rig.mailcow.seen());

    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(a.put(&path, &allow(true)).await.status, StatusCode::OK);
    rig.s.state.housekeeping_pass().await;
    assert_eq!(rig.last_app_password()["active"], "0");
    assert_eq!(rig.audit("mailcow.app_password.turned_off").len(), 1);
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn a_link_whose_password_is_gone_shows_stopped_and_can_be_linked_again() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    linked(&mut a, SHARED, false).await;
    let id = a.first_account().await;
    // Turned off in Mailcow itself; a pressed Sync notices.
    rig.imap.remove_user(SHARED);
    let r = a
        .post(&format!("/api/v1/mail/accounts/{id}/sync"), &json!({}))
        .await;
    assert_ne!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(access(&mut a, SHARED).await["state"], "stopped");
    linked(&mut a, SHARED, false).await;
    assert_eq!(access(&mut a, SHARED).await["state"], "linked");
    assert_eq!(a.first_account().await, id, "the same account");
}

#[tokio::test]
async fn two_administrators_use_the_same_mailbox_and_one_unlinking_leaves_the_other() {
    let rig = Rig::start().await;
    rig.s.dir.sql(|c| {
        c.execute(
            "UPDATE users SET role = 'administrator' WHERE email = ?1",
            wemailit_sql::params![LEE],
        )
        .unwrap();
    });
    let mut a = rig.admin().await;
    let mut lee = rig.s.client();
    lee.login(LEE, USER_PASSWORD).await;
    linked(&mut a, SHARED, false).await;
    lee.confirm_password(USER_PASSWORD).await;
    let r = link_unconfirmed(&mut lee, SHARED, false).await;
    done(&mut lee, SHARED, &r).await;

    // Each has their own app password, and sees the other.
    assert_eq!(rig.asked(), 2);
    let on = || -> Vec<bool> {
        let all = rig.mailcow.app_passwords();
        all[all.len() - 2..]
            .iter()
            .map(|p| p["active"] == 1 || p["active"] == "1")
            .collect()
    };
    assert_eq!(on(), [true, true]);
    for c in [&mut a, &mut lee] {
        assert_eq!(my_mail(c).await, [SHARED]);
        let v = access(c, SHARED).await;
        assert_eq!(v["state"], "linked", "{v}");
        assert_eq!(v["others"].as_array().unwrap().len(), 1, "{v}");
    }

    // The first one unlinks: only that app password is turned off.
    let r = unlink(&mut a, SHARED).await;
    assert_eq!(
        r.json(),
        json!({ "appPassword": "turned_off" }),
        "{}",
        r.body
    );
    assert_eq!(on(), [false, true]);
    assert_eq!(my_mail(&mut a).await, Vec::<String>::new());
    assert_eq!(my_mail(&mut lee).await, [SHARED]);
    let id = lee.first_account().await;
    let r = lee
        .post(&format!("/api/v1/mail/accounts/{id}/sync"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(access(&mut lee, SHARED).await["state"], "linked");
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn links_end_with_the_administrators_role() {
    let rig = Rig::start().await;
    // Lee, an administrator for now, links the shared mailbox.
    let role = |role: &'static str| {
        rig.s.dir.sql(move |c| {
            c.execute(
                "UPDATE users SET role = ?1 WHERE email = ?2",
                wemailit_sql::params![role, LEE],
            )
            .unwrap();
        });
    };
    role("administrator");
    let mut lee = rig.s.client();
    lee.login(LEE, USER_PASSWORD).await;
    lee.confirm_password(USER_PASSWORD).await;
    let r = link_unconfirmed(&mut lee, SHARED, false).await;
    done(&mut lee, SHARED, &r).await;
    let mut a = rig.admin().await;
    assert_eq!(
        access(&mut a, SHARED).await["others"][0]["name"],
        "Test User"
    );

    // No longer an administrator: hidden at once, before any housekeeping.
    role("user");
    let mut lee = rig.s.client();
    lee.login(LEE, USER_PASSWORD).await;
    assert_eq!(my_mail(&mut lee).await, Vec::<String>::new());
    rig.s.state.housekeeping_pass().await;
    assert_eq!(rig.last_app_password()["active"], "0");
    let audit = rig.audit("mailcow.mailbox.unlinked_from_me");
    assert_eq!(audit[0]["why"], "not_administrator", "{audit:?}");
    // Made an administrator again: the link does not come back.
    role("administrator");
    assert_eq!(access(&mut a, SHARED).await["others"], json!([]));

    // Blocked: the link ends with it.
    let mut lee = rig.s.client();
    lee.login(LEE, USER_PASSWORD).await;
    lee.confirm_password(USER_PASSWORD).await;
    let r = link_unconfirmed(&mut lee, SHARED, false).await;
    done(&mut lee, SHARED, &r).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .post(
            &format!(
                "/api/v1/admin/people/u-{}/block",
                LEE.replace(['@', '.'], "-")
            ),
            &json!({ "blockSignIn": true, "blockMailcow": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(access(&mut a, SHARED).await["others"], json!([]));
    let audit = rig.audit("mailcow.mailbox.unlinked_from_me");
    assert_eq!(audit.last().unwrap()["why"], "blocked", "{audit:?}");
    rig.s.state.housekeeping_pass().await;
    assert_eq!(rig.last_app_password()["active"], "0");
    rig.assert_nothing_deleted();
}

/// Runs `sql` in the server's database when an app password is about to be
/// asked for: something that happens while a link runs.
fn while_linking(rig: &Rig, sql: &str) {
    let sql = format!(
        "CREATE FUNCTION test_while_linking() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN {sql}; RETURN NEW; END $$;
         CREATE TRIGGER test_while_linking AFTER INSERT ON mailbox_app_passwords
             FOR EACH ROW EXECUTE FUNCTION test_while_linking()"
    );
    rig.s.dir.sql(move |c| c.batch(&sql).unwrap());
}

#[tokio::test]
async fn a_link_cut_off_before_it_is_recorded_stays_hidden_and_is_tidied_up() {
    let rig = Rig::start().await;
    // What the database holds just before the link is recorded.
    rig.s.dir.sql(|c| {
        c.batch(
            "CREATE TABLE test_seen (state TEXT, linked_by TEXT, passwords BIGINT);
             CREATE FUNCTION test_see() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
                 INSERT INTO test_seen
                     SELECT l.state, l.linked_by,
                            (SELECT count(*) FROM mail_secrets s
                              WHERE s.owner = l.owner AND s.account = l.account_id)
                       FROM mail_account_links l WHERE l.email = NEW.mailbox;
                 RETURN NEW;
             END $$;
             CREATE TRIGGER test_see BEFORE UPDATE ON mailbox_app_passwords
                 FOR EACH ROW WHEN (NEW.state = 'in_use') EXECUTE FUNCTION test_see()",
        )
        .unwrap();
    });
    let mut a = rig.admin().await;
    linked(&mut a, SHARED, false).await;
    let seen = rig.s.dir.sql(|c| {
        c.query_map(
            "SELECT state, linked_by, passwords FROM test_seen",
            [],
            |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?, r.get::<i64>(2)?)),
        )
        .unwrap()
    });
    assert_eq!(seen, [("unlinked".into(), "administrator".into(), 1)]);

    // The server stopped there: exactly that is left.
    rig.s.dir.sql(|c| {
        c.batch(
            "DROP TRIGGER test_see ON mailbox_app_passwords;
             UPDATE mail_account_links SET state = 'unlinked', linked_at = NULL;
             UPDATE mailbox_app_passwords SET state = 'asked', app_id = NULL",
        )
        .unwrap();
    });
    assert_eq!(my_mail(&mut a).await, Vec::<String>::new());
    let mine = a.get("/api/v1/account/mailbox").await.json();
    assert_eq!(mine["mailboxes"], json!([]), "{mine}");
    assert_eq!(rig.last_app_password()["active"], 1);
    rig.s.clock.advance(181);
    rig.s.state.housekeeping_pass().await;
    assert_eq!(rig.last_app_password()["active"], "0");
    let left: i64 = rig.s.dir.sql(|c| {
        c.query_row("SELECT count(*) FROM mail_secrets", [], |r| r.get(0))
            .unwrap()
    });
    assert_eq!(left, 0, "the app password is erased here too");
    assert_eq!(rig.audit("mailcow.app_password.turned_off").len(), 1);

    // Linking again works, with the same account.
    let mut a = rig.admin().await;
    assert_eq!(access(&mut a, SHARED).await["state"], "none");
    linked(&mut a, SHARED, false).await;
    assert_eq!(my_mail(&mut a).await, [SHARED]);
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn nothing_is_linked_for_someone_signed_out_or_demoted_meanwhile() {
    for (sql, reason) in [
        ("DELETE FROM sessions", "signed_out"),
        (
            "UPDATE users SET role = 'user' WHERE role = 'administrator'",
            "not_administrator",
        ),
    ] {
        let rig = Rig::start().await;
        let mut a = rig.admin().await;
        a.confirm_password(ADMIN_PASSWORD).await;
        while_linking(&rig, sql);
        let r = link_unconfirmed(&mut a, SHARED, false).await;
        assert_ne!(r.status, StatusCode::OK, "{reason}: {}", r.body);
        let audit = rig.audit("mailcow.mailbox.linked_to_me");
        assert_eq!(audit.len(), 1, "{audit:?}");
        assert_eq!(audit[0]["result"], "refused", "{audit:?}");
        assert_eq!(audit[0]["reason"], reason, "{audit:?}");
        assert_eq!(audit[0]["appPassword"], "turned_off", "{audit:?}");
        assert_eq!(rig.last_app_password()["active"], "0");
        let mut a = rig.admin().await;
        assert_eq!(my_mail(&mut a).await, Vec::<String>::new());
    }
}

#[tokio::test]
async fn an_app_password_is_never_turned_off_in_another_mailcow_or_under_another_name() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    linked(&mut a, SHARED, false).await;
    // Made in another Mailcow: this one's app password with that id is not it.
    let set = |sql: &'static str| {
        rig.s.dir.sql(move |c| {
            c.execute(sql, wemailit_sql::params![]).unwrap();
        });
    };
    set("UPDATE mailbox_app_passwords SET mailcow = 'https://other.example'");
    let r = unlink(&mut a, SHARED).await;
    assert_eq!(r.json(), json!({ "appPassword": "still_on" }), "{}", r.body);
    assert_eq!(my_mail(&mut a).await, Vec::<String>::new());
    rig.s.clock.advance(3600);
    rig.s.state.housekeeping_pass().await;
    assert_eq!(rig.last_app_password()["active"], 1);

    // Another name than the one WeMailIt gave it.
    let address = rig.mailcow.address();
    rig.s.dir.sql(move |c| {
        c.execute(
            "UPDATE mailbox_app_passwords SET mailcow = ?1, app_name = 'WeMailIt: Other'",
            wemailit_sql::params![address],
        )
        .unwrap();
    });
    rig.s.state.housekeeping_pass().await;
    assert_eq!(rig.last_app_password()["active"], 1);
    // Unlink said so, and recorded why.
    let audit = rig.audit("mailcow.app_password.turned_off");
    assert_eq!(audit[0]["result"], "refused", "{audit:?}");
}

#[tokio::test]
async fn an_app_password_that_never_appears_is_given_up_and_recorded() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    rig.mailcow.trouble(|t| t.lose_next_answer = true);
    let r = link(&mut a, SHARED, false).await;
    assert_eq!(r.code(), "mailcow_outcome_unknown", "{}", r.body);
    rig.s.dir.sql(|c| {
        c.execute(
            "UPDATE mailbox_app_passwords SET app_name = 'WeMailIt: Never Made'",
            wemailit_sql::params![],
        )
        .unwrap();
    });
    rig.s.clock.advance(181);
    rig.s.state.housekeeping_pass().await;
    let audit = rig.audit("mailcow.app_password.turned_off");
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert_eq!(audit[0]["result"], "failed");
    assert_eq!(audit[0]["reason"], "not_found");
}
