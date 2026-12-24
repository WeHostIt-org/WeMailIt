//! Mail for people who sign in with single sign-on, against a fake Mailcow and a
//! fake IMAP server that accepts the app passwords made there: the setting,
//! which mailbox a person gets and which never, what an administrator does for
//! them, Disconnect, and connections that end with the sign-in. The sign-in
//! itself is in `tests/sso.rs`; here its result is put into the database.

#![allow(clippy::too_many_lines)]

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::mailcowfake::{FakeMailcow, RW_KEY};
use common::{Client, Res, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::{json, Value};
use wemailit_core::testing::FakeImap;

const OWN: &str = "/api/v1/account/single-sign-on-mailbox";
const PAGE: &str = "/api/v1/admin/single-sign-on";
const LEE: &str = "lee.chen@example.com";
const SAM: &str = "old.intern@example.com";

struct Rig {
    mailcow: FakeMailcow,
    s: TestServer,
    /// Accepts what Mailcow makes; kept alive.
    _imap: Arc<FakeImap>,
}

impl Rig {
    /// Mailcow with changes allowed, a provider set to `access`, and Lee, who
    /// signed in with it.
    async fn start(access: &str) -> Self {
        let mailcow = FakeMailcow::start().await;
        mailcow.set_active(SAM, 1);
        let imap = Arc::new(FakeImap::start().await);
        let s = mailcow.server_with_imap(&imap);
        let mut c = s.client();
        c.start_setup(&s.code()).await;
        let r = c
            .post("/api/v1/setup/complete", &common::default_setup())
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let rig = Self {
            mailcow,
            s,
            _imap: imap,
        };
        let mut a = rig.admin().await;
        a.confirm_password(ADMIN_PASSWORD).await;
        let r = a
            .put(
                "/api/v1/admin/settings/mail-server",
                &json!({ "kind": "mailcow", "host": "127.0.0.1", "apiKey": null,
                         "privateNetwork": true }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        rig.changes(&mut a, true).await;
        rig.sql(&format!(
            "DELETE FROM sso_providers;
             INSERT INTO sso_providers (public_id, slug, position, provider_type, button_name,
                                        issuer, client_id, scopes, email_claim, new_people,
                                        require_verified_email, mail_access, created_at, updated_at)
             VALUES ('p1', 'authentik', 0, 'authentik', 'Authentik', 'https://sso.example.com/',
                     'wemailit', 'openid', 'email', 'create_automatically', FALSE, '{access}', 1, 1);
             INSERT INTO sign_in_methods (method, settings, updated_at)
             VALUES ('single_sign_on', '{{\"enabled\":true}}', 1)
             ON CONFLICT (method) DO UPDATE SET settings = excluded.settings"
        ));
        rig.person(LEE, "sub-lee").await;
        rig
    }

    /// Allows changes in Mailcow, or not.
    async fn changes(&self, a: &mut Client<'_>, allowed: bool) {
        a.confirm_password(ADMIN_PASSWORD).await;
        let r = a
            .put(
                "/api/v1/admin/mailcow/connection",
                &json!({ "address": self.mailcow.address(), "keySource": "new",
                         "apiKey": RW_KEY, "changesAllowed": allowed }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    /// Somebody whose provider account `subject` is linked and sent their own
    /// address, not marked as verified (Authentik's default).
    async fn person(&self, email: &str, subject: &str) {
        self.s.add_user(email, USER_PASSWORD).await;
        self.sql(&format!(
            "INSERT INTO sso_identities (user_id, provider_id, issuer, client_id, subject,
                                         created_at)
             SELECT id, 'p1', 'https://sso.example.com/', 'wemailit', '{subject}', 1
               FROM users WHERE email = '{email}'"
        ));
        self.signs_in(email, subject, email);
    }

    /// What a sign-in leaves behind.
    fn signs_in(&self, email: &str, subject: &str, sent: &str) {
        let (email, subject, sent) = (email.to_owned(), subject.to_owned(), sent.to_owned());
        self.s.dir.sql(move |c| {
            let user: i64 = c
                .query_row(
                    "SELECT id FROM users WHERE email = ?1",
                    wemailit_sql::params![email],
                    |r| r.get(0),
                )
                .unwrap();
            let id = wemailit_server::store::SsoIdentity {
                provider_id: "p1",
                issuer: "https://sso.example.com/",
                client_id: "wemailit",
                subject: &subject,
            };
            wemailit_server::store::sso_mail::record_sign_in(c, user, &id, Some(&sent), false, 5)
                .unwrap();
        });
    }

    /// The session of a sign-in through the provider.
    async fn session(&self, email: &str) -> Client<'_> {
        let mut c = self.s.client();
        let r = c.login(email, USER_PASSWORD).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        self.sql(&format!(
            "UPDATE sessions SET method = 'sso:p1'
              WHERE user_id = (SELECT id FROM users WHERE email = '{email}')"
        ));
        c
    }

    async fn admin(&self) -> Client<'_> {
        let mut c = self.s.client();
        let r = c.login(ADMIN_EMAIL, ADMIN_PASSWORD).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        c
    }

    fn sql(&self, sql: &str) {
        let sql = sql.to_owned();
        self.s.dir.sql(move |c| c.batch(&sql).unwrap());
    }

    /// Forgets when Mailcow was asked last, so that the next look asks again.
    fn a_minute_later(&self) {
        self.sql("UPDATE sso_mail_sign_ins SET checked_at = 1 WHERE checked_at IS NOT NULL");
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

async fn own(c: &mut Client<'_>) -> Value {
    let r = c.get(OWN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

/// What the Mail page does while there is no mail. Waits for a slow machine.
async fn check(c: &mut Client<'_>) -> Value {
    press(c, "check").await
}

async fn press(c: &mut Client<'_>, what: &str) -> Value {
    let r = c.post(&format!("{OWN}/{what}"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut v = r.json();
    for _ in 0..240 {
        if v["state"] != "connecting" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        v = own(c).await;
    }
    v
}

async fn mail_of(c: &mut Client<'_>) -> Vec<String> {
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

/// The row of `email` on the Single Sign-On page.
fn row(page: &Value, email: &str) -> Value {
    page["providers"][0]["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["email"] == email)
        .cloned()
        .unwrap_or_else(|| panic!("no {email}: {page}"))
}

async fn page(a: &mut Client<'_>) -> Value {
    let r = a.get(PAGE).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json()
}

/// Connect or Disconnect of the administrator.
async fn for_person(a: &mut Client<'_>, email: &str, what: &str) -> Res {
    a.confirm_password(ADMIN_PASSWORD).await;
    let id = row(&page(a).await, email)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    a.post(
        &format!("{PAGE}/providers/p1/people/{id}/mailbox/{what}"),
        &json!({}),
    )
    .await
}

#[tokio::test]
async fn automatically_the_person_gets_the_mailbox_with_their_address() {
    let rig = Rig::start("automatic").await;
    let mut lee = rig.session(LEE).await;
    assert_eq!(own(&mut lee).await["state"], "not_checked");
    let v = check(&mut lee).await;
    assert_eq!(v["state"], "connected", "{v}");
    assert_eq!(v["address"], LEE);
    assert_eq!(v["providerName"], "Authentik");
    assert_eq!(mail_of(&mut lee).await, [LEE]);

    // The same access as Link To Me, named after the person.
    let app = rig.last_app_password();
    assert!(
        app["name"].as_str().unwrap().starts_with("WeMailIt: "),
        "{app}"
    );
    for (k, on) in [("imap_access", 1), ("pop3_access", 0), ("eas_access", 0)] {
        assert_eq!(app[k], on, "{k}: {app}");
    }
    // Recorded as WeMailIt's, with what the provider said about the address.
    let audit = rig.audit("mailcow.mailbox.connected");
    let last = audit.last().unwrap();
    assert_eq!(last["result"], "done", "{audit:?}");
    assert_eq!(last["by"], "automatic");
    assert_eq!(last["addressVerified"], false);

    // Once: another look makes no second app password.
    rig.a_minute_later();
    assert_eq!(check(&mut lee).await["state"], "connected");
    assert_eq!(rig.asked(), 1);

    // The administrator sees it, and that it is not somebody's "linked to me".
    let mut a = rig.admin().await;
    let p = page(&mut a).await;
    assert_eq!(p["mailcow"], "ready");
    assert_eq!(p["providers"][0]["mailAccess"], "automatic");
    let mail = row(&p, LEE)["mail"].clone();
    assert_eq!(mail["state"], "connected", "{mail}");
    assert_eq!(mail["by"], "automatic");
    assert_eq!(mail["addressVerified"], false);
    assert_eq!(mail_of(&mut a).await, Vec::<String>::new());
}

#[tokio::test]
async fn by_default_an_administrator_connects_it() {
    let rig = Rig::start("ask").await;
    let mut lee = rig.session(LEE).await;
    let v = check(&mut lee).await;
    assert_eq!(v["state"], "waiting", "{v}");
    assert_eq!(v["canConnect"], false);
    // Pressing Connect does not get around it.
    assert_eq!(press(&mut lee, "connect").await["state"], "waiting");
    assert_eq!(rig.asked(), 0);

    let mut a = rig.admin().await;
    let mail = row(&page(&mut a).await, LEE)["mail"].clone();
    assert_eq!(mail["state"], "waiting", "{mail}");
    assert_eq!(mail["reason"], "ask_an_administrator");
    assert_eq!(mail["canConnect"], true);

    // It needs Confirm It Is You, and an administrator.
    let id = row(&page(&mut a).await, LEE)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let url = format!("{PAGE}/providers/p1/people/{id}/mailbox/connect");
    rig.sql("UPDATE sessions SET confirmed_until = 0");
    let r = a.post(&url, &json!({})).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    let r = lee.post(&url, &json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(rig.asked(), 0);

    let r = for_person(&mut a, LEE, "connect").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = press(&mut lee, "check").await;
    assert_eq!(v["state"], "connected", "{v}");
    let mail = row(&page(&mut a).await, LEE)["mail"].clone();
    assert_eq!(mail["by"], "administrator", "{mail}");
    assert_eq!(mail["byName"], "Dana Reyes");
    assert_eq!(mail_of(&mut lee).await, [LEE]);
}

#[tokio::test]
async fn off_connects_nothing_by_itself() {
    let rig = Rig::start("off").await;
    let mut lee = rig.session(LEE).await;
    assert_eq!(check(&mut lee).await["state"], "off");
    assert_eq!(rig.asked(), 0);
}

#[tokio::test]
async fn only_the_address_the_provider_sent_counts() {
    let rig = Rig::start("automatic").await;
    // The account at the provider now has another address, one with a mailbox.
    rig.signs_in(LEE, "sub-lee", SAM);
    let mut lee = rig.session(LEE).await;
    let v = check(&mut lee).await;
    assert_eq!(v["state"], "no_mailbox", "{v}");
    // The person is told their own address only.
    assert_eq!(v["address"], LEE);
    assert!(!v.to_string().contains(SAM), "{v}");
    let mut a = rig.admin().await;
    let r = for_person(&mut a, LEE, "connect").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(rig.asked(), 0);

    // A sign-in of another provider account than the linked one is no sign-in.
    rig.signs_in(LEE, "sub-other", LEE);
    assert_eq!(check(&mut lee).await["state"], "not_checked");
    assert_eq!(rig.asked(), 0);
}

#[tokio::test]
async fn an_address_that_is_somebody_elses_is_never_connected() {
    let rig = Rig::start("automatic").await;
    rig.person("sam@example.com", "sub-sam").await;
    // Sam linked Lee's mailbox with its password.
    rig.sql(&format!(
        "INSERT INTO mail_account_links (owner, user_id, account_id, email, state, linked_by,
                                         linked_at, changed_at)
         SELECT 'user:' || public_id, id, 900, '{LEE}', 'linked', 'password', 1, 1 FROM users
          WHERE email = 'sam@example.com'"
    ));
    let mut lee = rig.session(LEE).await;
    let v = check(&mut lee).await;
    assert_eq!(v["state"], "not_connected", "{v}");
    assert!(!v.to_string().contains("Sam"), "{v}");
    let mut a = rig.admin().await;
    let mail = row(&page(&mut a).await, LEE)["mail"].clone();
    assert_eq!(mail["reason"], "belongs_to_other", "{mail}");
    assert!(mail["other"]["name"].is_string(), "{mail}");
    assert_eq!(mail["canConnect"], false);
    let r = for_person(&mut a, LEE, "connect").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(rig.asked(), 0);
}

#[tokio::test]
async fn it_never_moves_to_another_mailbox_or_account() {
    let rig = Rig::start("automatic").await;
    let mut lee = rig.session(LEE).await;
    assert_eq!(check(&mut lee).await["state"], "connected");

    // An administrator gives Lee another address, and the provider sends it too.
    rig.sql(&format!(
        "UPDATE users SET email = '{SAM}' WHERE email = '{LEE}'"
    ));
    rig.signs_in(SAM, "sub-lee", SAM);
    let v = check(&mut lee).await;
    assert_ne!(v["state"], "connected", "{v}");
    assert_eq!(rig.asked(), 1, "no other mailbox by itself");
}

#[tokio::test]
async fn disconnected_it_stays_disconnected_until_asked() {
    let rig = Rig::start("automatic").await;
    let mut lee = rig.session(LEE).await;
    assert_eq!(check(&mut lee).await["state"], "connected");
    let v = press(&mut lee, "disconnect").await;
    assert_eq!(v["state"], "disconnected", "{v}");
    assert_eq!(v["disconnectedByYou"], true);
    assert_eq!(v["canConnect"], true);
    assert_eq!(mail_of(&mut lee).await, Vec::<String>::new());
    assert_eq!(rig.last_app_password()["active"], "0");
    let r = lee.post(&format!("{OWN}/disconnect"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // Not by itself, also after another sign-in; but when Lee asks.
    rig.signs_in(LEE, "sub-lee", LEE);
    rig.a_minute_later();
    assert_eq!(check(&mut lee).await["state"], "disconnected");
    assert_eq!(rig.asked(), 1);
    assert_eq!(press(&mut lee, "connect").await["state"], "connected");
    assert_eq!(rig.asked(), 2);

    // One an administrator ended comes back only through an administrator.
    let mut a = rig.admin().await;
    let r = for_person(&mut a, LEE, "disconnect").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = press(&mut lee, "connect").await;
    assert_eq!(v["state"], "disconnected", "{v}");
    assert_eq!(v["disconnectedByYou"], false);
    assert_eq!(v["canConnect"], false);
    assert_eq!(rig.asked(), 2);
    let r = for_person(&mut a, LEE, "connect").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(press(&mut lee, "check").await["state"], "connected");
    rig.assert_nothing_deleted();
}

#[tokio::test]
async fn a_blocked_person_or_a_removed_account_ends_it() {
    let rig = Rig::start("automatic").await;
    rig.person(SAM, "sub-sam").await;
    let mut lee = rig.session(LEE).await;
    let mut sam = rig.session(SAM).await;
    assert_eq!(check(&mut lee).await["state"], "connected");
    assert_eq!(check(&mut sam).await["state"], "connected");

    // The link to the provider account is gone: hidden at once, ended and turned
    // off by the background.
    rig.sql("DELETE FROM sso_identities WHERE subject = 'sub-lee'");
    assert_eq!(mail_of(&mut lee).await, Vec::<String>::new());
    rig.sql(&format!(
        "UPDATE users SET disabled = TRUE WHERE email = '{SAM}'"
    ));
    rig.s.state.housekeeping_pass().await;
    let off = rig
        .mailcow
        .app_passwords()
        .iter()
        .filter(|p| p["active"] == "0")
        .count();
    assert_eq!(off, 2, "{:?}", rig.mailcow.app_passwords());
    rig.assert_nothing_deleted();

    // Unblocked, it comes back by itself: nobody disconnected it.
    rig.sql(&format!(
        "UPDATE users SET disabled = FALSE WHERE email = '{SAM}'"
    ));
    rig.a_minute_later();
    let mut sam = rig.session(SAM).await;
    let v = check(&mut sam).await;
    assert_eq!(v["state"], "connected", "{v}");
}

#[tokio::test]
async fn changes_off_and_blocked_mailboxes_say_so() {
    let rig = Rig::start("automatic").await;
    let mut a = rig.admin().await;
    rig.changes(&mut a, false).await;
    let mut lee = rig.session(LEE).await;
    assert_eq!(check(&mut lee).await["state"], "waiting");
    let p = page(&mut a).await;
    assert_eq!(p["mailcow"], "changes_off");
    assert_eq!(row(&p, LEE)["mail"]["reason"], "changes_off");
    assert_eq!(rig.asked(), 0);

    rig.changes(&mut a, true).await;
    rig.mailcow.set_active(LEE, 0);
    // Not looked at again within a minute.
    assert_eq!(check(&mut lee).await["state"], "waiting");
    rig.a_minute_later();
    assert_eq!(check(&mut lee).await["state"], "blocked");
    assert_eq!(rig.asked(), 0);
    rig.mailcow.set_active(LEE, 1);
    rig.a_minute_later();
    assert_eq!(check(&mut lee).await["state"], "connected");
}

#[tokio::test]
async fn the_recovery_sign_in_connects_nothing() {
    let rig = Rig::start("ask").await;
    let mut rec = rig.s.client();
    let r = rec
        .post(
            "/api/v1/auth/recovery",
            &json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    rec.csrf = r.json()["csrfToken"].as_str().map(str::to_owned);
    for url in [
        format!("{OWN}/check"),
        format!("{OWN}/connect"),
        format!("{OWN}/disconnect"),
        format!("{PAGE}/providers/p1/people/x/mailbox/connect"),
        format!("{PAGE}/providers/p1/people/x/mailbox/disconnect"),
    ] {
        let r = rec.post(&url, &json!({})).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{url}: {}", r.body);
    }
}

#[tokio::test]
async fn automatically_needs_confirm_it_is_you_and_is_listed_under_changes() {
    let rig = Rig::start("ask").await;
    let mut a = rig.admin().await;
    let p = page(&mut a).await["providers"][0].clone();
    let change = |access: Option<&str>| {
        json!({ "type": "authentik", "buttonName": "Authentik", "issuer": p["issuer"],
                "clientId": "wemailit", "scopes": ["openid"], "emailClaim": "email",
                "newPeople": "create_automatically", "requireVerifiedEmail": false,
                "privateNetwork": false, "allowAdministrators": false, "mailAccess": access })
    };
    let url = format!("{PAGE}/providers/p1");
    rig.sql("UPDATE sessions SET confirmed_until = 0");
    let r = a.put(&url, &change(Some("automatic"))).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required"),
        "{}",
        r.body
    );
    a.confirm_password(ADMIN_PASSWORD).await;
    let r = a.put(&url, &change(Some("automatic"))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["providers"][0]["mailAccess"], "automatic");
    let set = rig.audit("mailcow.mailbox_access.set");
    assert_eq!(set, [json!({ "target": "Authentik", "to": "automatic" })]);

    // Left out, it stays; turning it off needs no proof.
    rig.sql("UPDATE sessions SET confirmed_until = 0");
    let r = a.put(&url, &change(None)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["providers"][0]["mailAccess"], "automatic");
    let r = a.put(&url, &change(Some("off"))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["providers"][0]["mailAccess"], "off");
}
