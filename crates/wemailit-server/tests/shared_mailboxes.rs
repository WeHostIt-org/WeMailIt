//! Shared mailboxes (design/mockups/add-another-mailbox.html) against a fake
//! Mailcow and a fake IMAP server that accepts the app passwords made there:
//! who may be picked and for which mailbox, adding one without its password,
//! what each person sees, Unlink for one person alone, and access that ends at
//! once when somebody is taken off, sharing stops or they are blocked.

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
/// Another one.
const PRIYA: &str = "priya.nair@example.com";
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
        Self::start_with(20).await
    }

    /// [`Self::start`], with this many mail accounts for each person.
    async fn start_with(accounts: u32) -> Self {
        let mailcow = FakeMailcow::start().await;
        mailcow.set_active(SHARED, 1);
        mailcow.set_active(PRIYA, 1);
        let imap = Arc::new(FakeImap::start().await);
        let s = mailcow.server_with_imap_and(&imap, |mut o| {
            o.limits.max_accounts_per_owner = accounts;
            o
        });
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

const ADMIN: &str = "/api/v1/admin/shared-mailboxes";
const MINE: &str = "/api/v1/account/shared-mailboxes";

impl Rig {
    /// The id of the person with this address.
    fn id(&self, email: &str) -> String {
        let email = email.to_owned();
        self.s.dir.sql(move |c| {
            c.query_row(
                "SELECT public_id FROM users WHERE email = ?1",
                wemailit_sql::params![email],
                |r| r.get(0),
            )
            .unwrap()
        })
    }

    async fn lee(&self) -> Client<'_> {
        let mut c = self.s.client();
        let r = c.login(LEE, USER_PASSWORD).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        c
    }

    /// App passwords WeMailIt made that are still on.
    fn on(&self) -> usize {
        self.mailcow
            .app_passwords()
            .iter()
            .filter(|p| p["name"].as_str().unwrap().starts_with("WeMailIt:"))
            .filter(|p| p["active"] == 1 || p["active"] == "1")
            .count()
    }

    /// Waits until `n` of them are on: they are turned off after the answer.
    async fn left_on(&self, n: usize) {
        for _ in 0..100 {
            if self.on() == n {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(self.on(), n);
    }
}

async fn share(c: &mut Client<'_>, mailbox: &str, people: &[String]) -> Res {
    c.confirm_password(ADMIN_PASSWORD).await;
    c.post(ADMIN, &json!({ "address": mailbox, "people": people }))
        .await
}

async fn shared(c: &mut Client<'_>, mailbox: &str, people: &[String]) {
    let r = share(c, mailbox, people).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

async fn people(c: &mut Client<'_>, mailbox: &str, add: &[String], remove: &[String]) -> Res {
    c.confirm_password(ADMIN_PASSWORD).await;
    c.post(
        &format!("{ADMIN}/{mailbox}/people"),
        &json!({ "add": add, "remove": remove }),
    )
    .await
}

async fn add(c: &mut Client<'_>, mailbox: &str) -> Res {
    c.post(&format!("{MINE}/{mailbox}/add"), &json!({})).await
}

async fn mine(c: &mut Client<'_>) -> Value {
    let r = c.get(MINE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

/// Adds `mailbox`; a slow machine may answer `running` first.
async fn added(c: &mut Client<'_>, mailbox: &str) {
    let r = add(c, mailbox).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    if r.json() == json!({ "result": "running" }) {
        for _ in 0..240 {
            if my_mail(c).await.iter().any(|m| m == mailbox) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        panic!("{mailbox} was never added");
    }
    assert_eq!(r.json(), json!({ "result": "linked" }));
}

async fn my_mail(c: &mut Client<'_>) -> Vec<String> {
    let r = c.get("/api/v1/mail/accounts").await;
    if r.status == StatusCode::FORBIDDEN {
        return Vec::new();
    }
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["email"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn people_picked_add_the_mailbox_without_its_password() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    shared(&mut a, SHARED, &[rig.id(LEE), rig.id(ADMIN_EMAIL)]).await;
    // Sharing makes no app password; the list says nobody has added it.
    assert_eq!(rig.asked(), 0);
    assert_eq!(
        mine(&mut lee).await["available"],
        json!([{ "address": SHARED, "others": [] }])
    );
    // No confirmation: one press.
    added(&mut lee, SHARED).await;
    assert_eq!(my_mail(&mut lee).await, [SHARED]);
    let name = rig.last_app_password()["name"].as_str().unwrap().to_owned();
    assert!(name.starts_with("WeMailIt: Test User 20"), "{name}");

    // In Lee's mail already: its password does not add it a second time.
    lee.confirm_password(USER_PASSWORD).await;
    let r = lee
        .post(
            "/api/v1/account/mailbox",
            &json!({ "email": SHARED, "password": "its own password" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(my_mail(&mut lee).await, [SHARED]);

    // The administrator sees Lee's name before adding it, then both see each other.
    assert_eq!(
        mine(&mut a).await["available"][0]["others"],
        json!(["Test User"])
    );
    added(&mut a, SHARED).await;
    assert_eq!(rig.asked(), 2);
    let v = mine(&mut lee).await;
    assert_eq!(v["available"], json!([]));
    assert_eq!(v["added"][0]["others"], json!(["Dana Reyes"]));
    assert_eq!(v["added"][0]["connected"], true);
    let v = a.get(ADMIN).await.json();
    assert_eq!(v["mailboxes"][0]["people"].as_array().unwrap().len(), 2);
    assert!(v["mailboxes"][0]["people"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["added"] == true));

    // It is nobody's own mailbox, and not one the administrator opened.
    let own = lee.get("/api/v1/account/mailbox").await.json();
    assert_eq!(own["mailboxes"], json!([]), "{own}");
    assert_eq!(own["administratorMailboxes"], json!([]));
    let own = a.get("/api/v1/account/mailbox").await.json();
    assert_eq!(own["administratorMailboxes"], json!([]), "{own}");

    // The app password is in no answer and not in the database in the clear.
    let password = rig.made_password();
    a.get("/api/v1/admin/audit-log?limit=200").await;
    assert!(!a.log.join("\n").contains(&password));
    assert!(!lee.log.join("\n").contains(&password));
    for db in [rig.s.dir.db_bytes(), rig.s.dir.mail_db_bytes()] {
        assert!(!db.windows(password.len()).any(|w| w == password.as_bytes()));
    }
    let audit = rig.audit("mailcow.shared_mailbox.shared");
    assert_eq!(audit.len(), 1);
    assert_eq!(
        audit[0]["addedIds"],
        json!([rig.id(LEE), rig.id(ADMIN_EMAIL)])
    );
    assert_eq!(rig.audit("mailcow.shared_mailbox.added").len(), 2);

    // Added already: refused, no second app password.
    let r = add(&mut lee, SHARED).await;
    assert_eq!(r.code(), "conflict", "{}", r.body);
    assert_eq!(rig.asked(), 2);
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn only_mailboxes_that_are_nobodys_own_are_shared() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    for (mailbox, code) in [
        (LEE, "conflict"),
        ("LEE.Chen@example.com", "conflict"),
        ("nobody@example.com", "validation_failed"),
        ("not an address", "validation_failed"),
    ] {
        let r = share(&mut a, mailbox, &[]).await;
        assert_eq!(r.code(), code, "{mailbox}: {}", r.body);
    }
    // Somebody who is not in WeMailIt.
    let r = share(&mut a, SHARED, &["nope".to_owned()]).await;
    assert_eq!(r.field_errors(), ["people"], "{}", r.body);
    assert_eq!(a.get(ADMIN).await.json()["mailboxes"], json!([]));
    shared(&mut a, SHARED, &[]).await;
    let r = share(&mut a, SHARED, &[]).await;
    assert_eq!(r.code(), "conflict", "{}", r.body);
    assert_eq!(rig.asked(), 0);
}

#[tokio::test]
async fn nobody_else_learns_of_it_or_adds_it() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    shared(&mut a, SHARED, &[]).await;
    let v = mine(&mut lee).await;
    assert_eq!(v["available"], json!([]));
    // The same answer as for a mailbox that is not shared; administrators too.
    let r = add(&mut lee, SHARED).await;
    let other = add(&mut lee, PRIYA).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!((other.status, &other.body), (r.status, &r.body));
    assert_eq!(add(&mut a, SHARED).await.status, StatusCode::NOT_FOUND);
    // Only administrators change the list, and only after a confirmation.
    lee.confirm_password(USER_PASSWORD).await;
    let r = lee
        .post(
            &format!("{ADMIN}/{SHARED}/people"),
            &json!({ "add": [rig.id(LEE)] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let mut fresh = rig.admin().await;
    rig.s.signed_in_long_ago();
    for (path, body) in [
        (ADMIN.to_owned(), json!({ "address": PRIYA })),
        (
            format!("{ADMIN}/{SHARED}/people"),
            json!({ "add": [rig.id(LEE)] }),
        ),
    ] {
        let r = fresh.post(&path, &body).await;
        assert_eq!(r.code(), "confirm_required", "{path}: {}", r.body);
    }
    // Taking somebody off, and Stop Sharing, only take access away.
    for (path, body) in [
        (
            format!("{ADMIN}/{SHARED}/people"),
            json!({ "remove": [rig.id(LEE)] }),
        ),
        (format!("{ADMIN}/{SHARED}/stop"), json!({})),
    ] {
        let r = fresh.post(&path, &body).await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {}", r.body);
    }
    assert_eq!(rig.asked(), 0);
}

#[tokio::test]
async fn unlink_is_for_one_person_alone() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    shared(&mut a, SHARED, &[rig.id(LEE), rig.id(ADMIN_EMAIL)]).await;
    added(&mut lee, SHARED).await;
    added(&mut a, SHARED).await;
    let r = lee
        .post(&format!("{MINE}/{SHARED}/unlink"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(my_mail(&mut lee).await, Vec::<String>::new());
    assert_eq!(my_mail(&mut a).await, [SHARED]);
    rig.left_on(1).await;
    let r = lee
        .post(&format!("{MINE}/{SHARED}/unlink"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // Still picked: added again, with a new app password.
    added(&mut lee, SHARED).await;
    assert_eq!(my_mail(&mut lee).await, [SHARED]);
    assert_eq!(rig.asked(), 3);
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn taking_somebody_off_ends_their_access_at_once() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    for m in [SHARED, PRIYA] {
        shared(&mut a, m, &[rig.id(LEE), rig.id(ADMIN_EMAIL)]).await;
        added(&mut lee, m).await;
        added(&mut a, m).await;
    }
    // Mailcow does not answer: the mailbox is gone from Lee's mail all the same.
    rig.mailcow.trouble(|t| t.lose_next_answer = true);
    let r = people(&mut a, SHARED, &[], &[rig.id(LEE)]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(my_mail(&mut lee).await, [PRIYA]);
    assert_eq!(add(&mut lee, SHARED).await.status, StatusCode::NOT_FOUND);
    assert_eq!(my_mail(&mut a).await.len(), 2);
    // Its app password is turned off, at the latest by the housekeeping.
    rig.s.clock.advance(3600);
    rig.s.state.housekeeping_pass().await;
    rig.left_on(3).await;

    // Stop Sharing: everyone, at once.
    let mut a = rig.admin().await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.post(&format!("{ADMIN}/{PRIYA}/stop"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(my_mail(&mut a).await, [SHARED]);
    let mut lee = rig.lee().await;
    assert_eq!(my_mail(&mut lee).await, Vec::<String>::new());
    rig.left_on(1).await;
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn a_lost_pick_hides_the_mailbox_without_anything_else() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    shared(&mut a, SHARED, &[rig.id(LEE)]).await;
    added(&mut lee, SHARED).await;
    rig.s.dir.sql(|c| {
        c.execute("DELETE FROM shared_mailbox_people", wemailit_sql::params![])
            .unwrap();
    });
    assert_eq!(my_mail(&mut lee).await, Vec::<String>::new());
    // The housekeeping ends the link and turns the app password off.
    rig.s.state.housekeeping_pass().await;
    rig.left_on(0).await;
}

#[tokio::test]
async fn a_mailbox_that_became_somebodys_own_is_kept_but_not_added_any_more() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    shared(&mut a, SHARED, &[rig.id(LEE), rig.id(ADMIN_EMAIL)]).await;
    added(&mut lee, SHARED).await;
    rig.s.add_user(SHARED, USER_PASSWORD).await;
    assert_eq!(my_mail(&mut lee).await, [SHARED]);
    // The new owner sees who can open it.
    let mut owner = rig.s.client();
    owner.login(SHARED, USER_PASSWORD).await;
    let v = mine(&mut owner).await;
    assert_eq!(v["ownSharedWith"][0]["name"], "Test User", "{v}");
    // Nobody new: neither by adding it nor by being picked.
    assert_eq!(mine(&mut a).await["available"], json!([]));
    let r = add(&mut a, SHARED).await;
    assert_eq!(r.code(), "conflict", "{}", r.body);
    assert_eq!(rig.asked(), 1);
    let r = people(&mut a, SHARED, &[rig.id(SHARED)], &[]).await;
    assert_eq!(r.code(), "conflict", "{}", r.body);
    // Taking somebody off still works.
    let r = people(&mut a, SHARED, &[], &[rig.id(LEE)]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(my_mail(&mut lee).await, Vec::<String>::new());
}

#[tokio::test]
async fn an_app_password_the_mail_server_refuses_leaves_nothing() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    shared(&mut a, SHARED, &[rig.id(LEE)]).await;
    rig.mailcow.state.lock().unwrap().on_app_password = None;
    let r = add(&mut lee, SHARED).await;
    assert_eq!(r.code(), "mail_authentication_failed", "{}", r.body);
    assert_eq!(my_mail(&mut lee).await, Vec::<String>::new());
    assert_eq!(mine(&mut lee).await["added"], json!([]));
    rig.left_on(0).await;
    let audit = rig.audit("mailcow.shared_mailbox.added");
    assert_eq!(audit[0]["result"], "failed", "{audit:?}");
}

#[tokio::test]
async fn unlink_from_me_leaves_a_shared_mailbox_alone() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    shared(&mut a, SHARED, &[rig.id(ADMIN_EMAIL)]).await;
    added(&mut a, SHARED).await;
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a
        .post(
            &format!("{BASE}/mailboxes/{SHARED}/unlink-from-me"),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    rig.s.clock.advance(3600);
    rig.s.state.housekeeping_pass().await;
    assert_eq!(rig.on(), 1, "its app password stays on");
    let mut a = rig.admin().await;
    assert_eq!(my_mail(&mut a).await, [SHARED]);
}

#[tokio::test]
async fn a_mailbox_shared_on_another_mailcow_is_not_added() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    shared(&mut a, SHARED, &[rig.id(LEE)]).await;
    rig.s.dir.sql(|c| {
        c.execute(
            "UPDATE shared_mailboxes SET mailcow = 'https://old.example.net'",
            wemailit_sql::params![],
        )
        .unwrap();
    });
    assert_eq!(mine(&mut lee).await["available"], json!([]));
    let r = add(&mut lee, SHARED).await;
    assert_eq!(r.code(), "conflict", "{}", r.body);
    let r = people(&mut a, SHARED, &[rig.id(ADMIN_EMAIL)], &[]).await;
    assert_eq!(r.code(), "conflict", "{}", r.body);
    let v = a.get(ADMIN).await.json();
    assert_eq!(v["mailboxes"][0]["otherMailcow"], true, "{v}");
    assert_eq!(rig.asked(), 0);
    // Shared again, on this one.
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.post(&format!("{ADMIN}/{SHARED}/stop"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    shared(&mut a, SHARED, &[rig.id(LEE)]).await;
    added(&mut lee, SHARED).await;
}

#[tokio::test]
async fn a_failed_add_makes_no_room_for_other_mailboxes() {
    const PASSWORD: &str = "Mailbox-Secret-Lee-7c1Kd4";
    const SECOND: &str = "lee.second@example.com";
    let rig = Rig::start_with(1).await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    rig.imap.add_password(LEE, PASSWORD);
    rig.imap.add_password(SECOND, PASSWORD);
    let own = |email: &str| json!({ "email": email, "password": PASSWORD });
    shared(&mut a, SHARED, &[rig.id(LEE)]).await;
    added(&mut lee, SHARED).await;
    // The shared one takes up no room.
    lee.confirm_password(USER_PASSWORD).await;
    let r = lee.post("/api/v1/account/mailbox", &own(LEE)).await;
    assert!(r.status.is_success(), "{}", r.body);
    // Unlinked, its mail is kept, so it still counts.
    let id = r.json()["mailbox"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = lee
        .post(&format!("/api/v1/account/mailbox/{id}/unlink"), &json!({}))
        .await;
    assert!(r.status.is_success(), "{}", r.body);
    // What Adds that were refused at the end leave behind.
    rig.s.dir.sql(|c| {
        c.execute(
            "INSERT INTO mail_account_links (owner, account_id, user_id, email, state,
                                             changed_at, linked_by)
             SELECT owner, account_id + 900, user_id, 'gone@example.com', 'unlinked', 1, 'shared'
               FROM mail_account_links WHERE linked_by = 'shared'",
            wemailit_sql::params![],
        )
        .unwrap();
    });
    lee.confirm_password(USER_PASSWORD).await;
    let r = lee.post("/api/v1/account/mailbox", &own(SECOND)).await;
    assert!(r.body.contains("connection is busy"), "{}", r.body);
    assert_eq!(my_mail(&mut lee).await.len(), 1);
}

#[tokio::test]
async fn a_refused_app_password_signs_nobody_out() {
    let rig = Rig::start().await;
    let mut a = rig.admin().await;
    let mut lee = rig.lee().await;
    shared(&mut a, SHARED, &[rig.id(LEE)]).await;
    added(&mut lee, SHARED).await;
    let id = lee.first_account().await;
    // As if Lee had signed in with their mailbox password.
    rig.s.dir.sql(|c| {
        let n = c
            .execute(
                "UPDATE sessions SET method = 'mailbox_login',
                        verified_endpoint = 'tls://127.0.0.1:993'
                  WHERE user_id = (SELECT id FROM users WHERE email = ?1)",
                wemailit_sql::params![LEE],
            )
            .unwrap();
        assert_eq!(n, 1);
    });
    rig.imap.remove_user(SHARED);
    let r = lee
        .post(&format!("/api/v1/mail/accounts/{id}/sync"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let v = mine(&mut lee).await;
    assert_eq!(v["added"][0]["connected"], false, "{v}");
    assert_eq!(rig.audit("mail.password_rejected")[0]["sessionsEnded"], 0);
    // Pressed once more, with no password left: still not "sign in again".
    let r = lee
        .post(&format!("/api/v1/mail/accounts/{id}/sync"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
}
