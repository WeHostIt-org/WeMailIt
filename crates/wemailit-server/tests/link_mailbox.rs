//! Link Mailbox (Settings → Mail Accounts; people-and-devices.html view 1,
//! decisions 3 and 4) against the engine's fake IMAP server: who may link, the
//! order of the checks, what is stored, Unlink keeping the mail hidden, and the
//! refusals that must not tell anything to someone without the mailbox's
//! password.

#![allow(clippy::too_many_lines)]

mod common;

use std::net::SocketAddr;

use axum::http::StatusCode;
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer, ADMIN_EMAIL, ADMIN_PASSWORD, USER_PASSWORD};
use serde_json::{json, Value};

const MAILBOX: &str = "/api/v1/account/mailbox";
const DANA_MAILBOX_PASSWORD: &str = "Mailbox-Secret-Dana-5t2Hx8";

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

fn actions(s: &TestServer, prefix: &str) -> Vec<String> {
    audit_rows(s)
        .into_iter()
        .map(|(_, a, _)| a)
        .filter(|a| a.starts_with(prefix))
        .collect()
}

fn count(s: &TestServer, sql: &'static str) -> i64 {
    s.dir
        .sql(move |c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

/// Ada as a WeMailIt person with a password, signed in with it and confirmed
/// (Confirm It Is You lasts 5 minutes of the test clock).
async fn ada(s: &TestServer) -> Client<'_> {
    let mut c = ada_unconfirmed(s).await;
    c.confirm_password(USER_PASSWORD).await;
    c
}

/// Ada signed in with her WeMailIt password, not confirmed.
async fn ada_unconfirmed(s: &TestServer) -> Client<'_> {
    s.add_user(ADA, USER_PASSWORD).await;
    let mut c = s.client();
    c.ip = SocketAddr::from(([203, 0, 113, 50], 40000));
    let r = c.login(ADA, USER_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c
}

async fn link(c: &mut Client<'_>, email: &str, password: &str) -> common::Res {
    c.post(MAILBOX, &json!({ "email": email, "password": password }))
        .await
}

async fn mail_accounts(c: &mut Client<'_>) -> Vec<Value> {
    let r = c.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.json().as_array().unwrap().clone()
}

#[tokio::test]
async fn a_person_links_their_mailbox_unlinks_it_and_links_it_again() {
    let (_fake, s) = mailfake::start().await;
    let mut c = ada(&s).await;

    let page = c.get(MAILBOX).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let page = page.json();
    assert_eq!(page["address"], ADA);
    assert_eq!(page["canLink"], true);
    assert_eq!(page["administrator"], false);
    assert_eq!(page["mailServer"]["host"], "127.0.0.1");
    assert_eq!(page["mailboxes"], json!([]));

    // A wrong password: precise, nothing stored.
    let r = link(&mut c, ADA, "not-the-password").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "mail_authentication_failed");
    assert!(r.body.contains("Nothing was saved."), "{}", r.body);
    assert_eq!(mail_accounts(&mut c).await, Vec::<Value>::new());
    assert_eq!(count(&s, "SELECT count(*) FROM mail_secrets"), 0);

    // The right one: linked, stored encrypted, shown in mail.
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let linked = r.json();
    assert_eq!(linked["shownAgain"], false);
    assert_eq!(linked["mailbox"]["email"], ADA);
    assert_eq!(linked["mailbox"]["main"], true);
    assert_eq!(linked["mailbox"]["passwordSaved"], true);
    let id = linked["mailbox"]["accountId"].as_str().unwrap().to_owned();
    let accounts = mail_accounts(&mut c).await;
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["id"], id);
    assert_eq!(count(&s, "SELECT count(*) FROM mail_secrets"), 1);
    let r = c
        .send(
            axum::http::Method::POST,
            &format!("/api/v1/mail/accounts/{id}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // One mailbox for now.
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // Unlink: the link and the password go, the mail is kept hidden.
    let r = c.post(&format!("{MAILBOX}/{id}/unlink"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(mail_accounts(&mut c).await, Vec::<Value>::new());
    assert_eq!(c.get(MAILBOX).await.json()["mailboxes"], json!([]));
    let r = c.get(&format!("/api/v1/mail/accounts/{id}/folders")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(count(&s, "SELECT count(*) FROM mail_secrets"), 0);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM mail_account_links WHERE state = 'unlinked'"
        ),
        1
    );
    // Unlinking it again: not found (it is not a shown mailbox).
    let r = c.post(&format!("{MAILBOX}/{id}/unlink"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // Still signed in.
    assert_eq!(c.get("/api/v1/auth/session").await.status, StatusCode::OK);

    // Linked again: the same account, shown again with what it kept.
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["shownAgain"], true);
    assert_eq!(r.json()["mailbox"]["accountId"], id);
    let r = c.get(&format!("/api/v1/mail/accounts/{id}/folders")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // The mail downloaded before Unlink was kept: there without a new sync.
    let inbox = r
        .json()
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == "inbox")
        .and_then(|f| f["id"].as_str())
        .unwrap()
        .to_owned();
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let subjects: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["subject"].as_str())
        .collect();
    assert_eq!(subjects, vec!["Quarterly Numbers"]);

    assert_eq!(
        actions(&s, "mail.mailbox_"),
        vec![
            "mail.mailbox_link_refused",
            "mail.mailbox_linked",
            "mail.mailbox_unlinked",
            "mail.mailbox_linked"
        ]
    );
    // No password in any answer, the audit log or the database in the clear.
    for entry in &c.log {
        assert!(!entry.contains(ADA_PASSWORD), "{entry}");
    }
    let db = s.dir.db_bytes();
    assert!(!db
        .windows(ADA_PASSWORD.len())
        .any(|w| w == ADA_PASSWORD.as_bytes()));
}

/// Security review L1 and L2: linking and unlinking need a fresh Confirm It
/// Is You; nothing is checked or changed without it.
#[tokio::test]
async fn linking_and_unlinking_need_a_fresh_confirmation() {
    let (_fake, s) = mailfake::start().await;
    let mut c = ada_unconfirmed(&s).await;
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required")
    );
    assert_eq!(count(&s, "SELECT count(*) FROM mail_secrets"), 0);
    c.confirm_password(USER_PASSWORD).await;
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["mailbox"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    // Five minutes later the confirmation is over.
    s.clock.advance(301);
    let r = c.post(&format!("{MAILBOX}/{id}/unlink"), &json!({})).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::FORBIDDEN, "confirm_required")
    );
    assert_eq!(mail_accounts(&mut c).await.len(), 1);
    assert_eq!(count(&s, "SELECT count(*) FROM mail_secrets"), 1);
    c.confirm_password(USER_PASSWORD).await;
    let r = c.post(&format!("{MAILBOX}/{id}/unlink"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
}

#[tokio::test]
async fn replace_password_checks_the_new_one_first() {
    let (_fake, s) = mailfake::start().await;
    let mut c = ada(&s).await;
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    let id = r.json()["mailbox"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("{MAILBOX}/{id}/password");
    let r = c.put(&path, &json!({ "password": "wrong" })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "mail_authentication_failed");
    let r = c.put(&path, &json!({ "password": ADA_PASSWORD })).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    assert_eq!(
        actions(&s, "mail.password_"),
        vec!["mail.password_replaced"]
    );
    // Another person's account id: not found, like an unknown one.
    s.add_user(BEA, USER_PASSWORD).await;
    let mut b = s.client();
    b.ip = SocketAddr::from(([203, 0, 113, 51], 40000));
    b.login(BEA, USER_PASSWORD).await;
    let r = b.put(&path, &json!({ "password": ADA_PASSWORD })).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = b.post(&format!("{MAILBOX}/{id}/unlink"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(mail_accounts(&mut c).await.len(), 1);
}

#[tokio::test]
async fn only_a_wemailit_password_session_links() {
    let (_fake, s) = mailfake::start().await;
    // A Mailbox Login session (Ada has no WeMailIt password).
    let mut m = s.client();
    let r = m.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(m.get(MAILBOX).await.json()["canLink"], false);
    let r = link(&mut m, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(r.code(), "forbidden");
    assert_eq!(actions(&s, "mail.mailbox_linked"), Vec::<String>::new());
}

#[tokio::test]
async fn address_rules_and_other_peoples_addresses() {
    let (_fake, s) = mailfake::start().await;
    let mut c = ada(&s).await;
    // Not an address; a domain outside Mailbox Login's allowed domains.
    let r = link(&mut c, "not an address", ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), vec!["email"]);
    let r = link(&mut c, "ada@example.net", ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["code"], "domain_not_allowed");
    assert!(r.body.contains("example.com"), "{}", r.body);
    // An empty password: asked for, the mail server is not.
    let r = link(&mut c, ADA, "").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.field_errors(), vec!["password"]);

    // Bea is a WeMailIt person. Without her mailbox password, Ada learns only
    // that the password is wrong (as for any mailbox).
    s.add_user(BEA, USER_PASSWORD).await;
    let r = link(&mut c, BEA, "a guess").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "mail_authentication_failed");
    // With it, the link is still refused: the mailbox is another person's.
    let r = link(&mut c, BEA, BEA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("another WeMailIt account"), "{}", r.body);
    assert_eq!(mail_accounts(&mut c).await, Vec::<Value>::new());
    assert_eq!(count(&s, "SELECT count(*) FROM mail_secrets"), 0);
    // The wrong guess and the refusal, each recorded.
    let reasons: Vec<Value> = audit_rows(&s)
        .into_iter()
        .filter(|(_, a, _)| a == "mail.mailbox_link_refused")
        .map(|(_, _, d)| d["reason"].clone())
        .collect();
    assert_eq!(
        reasons,
        vec![json!("wrong_password"), json!("another_person")]
    );
}

#[tokio::test]
async fn an_administrator_links_only_their_own_mailbox() {
    let (fake, s) = mailfake::start().await;
    fake.add_user(ADMIN_EMAIL, DANA_MAILBOX_PASSWORD);
    let mut a = s.client();
    a.ip = SocketAddr::from(([203, 0, 113, 60], 40000));
    assert_eq!(
        a.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.status,
        StatusCode::OK
    );
    a.confirm_password(ADMIN_PASSWORD).await;
    assert_eq!(a.get(MAILBOX).await.json()["administrator"], true);
    let r = link(&mut a, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["code"], "not_own_address");
    let r = link(&mut a, ADMIN_EMAIL, DANA_MAILBOX_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(mail_accounts(&mut a).await.len(), 1);
    let (_, _, details) = audit_rows(&s)
        .into_iter()
        .find(|(_, a, _)| a == "mail.mailbox_linked")
        .unwrap();
    assert_eq!(details["administrator"], true);
    // Mailbox Login is still refused for the administrator.
    let mut m = s.client();
    m.ip = SocketAddr::from(([203, 0, 113, 61], 40000));
    let r = m.login_mailbox(ADMIN_EMAIL, DANA_MAILBOX_PASSWORD).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
}

#[tokio::test]
async fn wrong_passwords_are_throttled_per_person() {
    let (_fake, s) = mailfake::start().await;
    let mut c = ada(&s).await;
    for _ in 0..5 {
        let r = link(&mut c, ADA, "wrong").await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    }
    // Locked: even the right password waits.
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert!(r.json()["retryAfterSeconds"].as_i64().unwrap() > 0);
    s.clock.advance(31);
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// Security review M1: unlinking one's own mailbox, guessing at another and
/// linking one's own again does not reset the guesses at the other address.
/// Refused passwords are recorded with the address, never the password.
#[tokio::test]
async fn relinking_ones_own_mailbox_does_not_reset_guesses_at_another() {
    let (_fake, s) = mailfake::start().await;
    let mut c = ada(&s).await;
    c.confirm_password(USER_PASSWORD).await;
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["mailbox"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    // Unlink, four guesses at Bea's mailbox, link Ada's own again.
    let r = c.post(&format!("{MAILBOX}/{id}/unlink"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    for n in 0..4 {
        let r = link(&mut c, BEA, &format!("guess-{n}")).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    }
    c.confirm_password(USER_PASSWORD).await;
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c.post(&format!("{MAILBOX}/{id}/unlink"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    // The fifth guess is still answered; then Bea's address is locked for Ada,
    // even with the right password, while Ada's own address is not.
    let r = link(&mut c, BEA, "guess-4").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let r = link(&mut c, BEA, BEA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    c.confirm_password(USER_PASSWORD).await;
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let refused: Vec<Value> = audit_rows(&s)
        .into_iter()
        .filter(|(_, a, _)| a == "mail.mailbox_link_refused")
        .map(|(actor, _, d)| {
            assert_eq!(actor, ADA);
            d
        })
        .collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0]["reason"], "wrong_password");
    assert_eq!(refused[0]["target"], BEA);
    assert_eq!(refused[0]["count"], 5);
    for (_, _, d) in audit_rows(&s) {
        assert!(!d.to_string().contains("guess-"), "{d}");
    }
}

/// Security review M1: the target address's own verification budget (the
/// one Mailbox Login takes from) runs out for Link Mailbox too, whoever asks.
#[tokio::test]
async fn link_mailbox_takes_from_the_addresss_budget() {
    let (_fake, s) = mailfake::start().await;
    let mut c = ada(&s).await;
    // Twenty wrong Mailbox Login sign-ins as Bea from new places use up her
    // address's budget (20 tokens).
    for n in 0..20u8 {
        let mut m = s.client();
        m.ip = SocketAddr::from(([198, 51, 100, n], 40000));
        let r = m.login_mailbox(BEA, "wrong").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    }
    // Bea's budget is used up: Ada's guess is refused before the server is asked.
    let r = link(&mut c, BEA, "a guess").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
}

/// A fake IMAP server and two fake SMTP servers (Ada on all three), and a
/// set-up server trusting all of them whose Mail Server is the IMAP server and
/// the first SMTP server.
async fn two_smtp_servers() -> (
    wemailit_core::testing::FakeImap,
    wemailit_core::testing::FakeSmtp,
    wemailit_core::testing::FakeSmtp,
    TestServer,
) {
    use wemailit_core::testing::{FakeImap, FakeSmtp, FakeSmtpOptions};
    let imap = FakeImap::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    let options = || {
        let mut o = FakeSmtpOptions::default();
        o.users.push((ADA.to_owned(), ADA_PASSWORD.to_owned()));
        o
    };
    let first = FakeSmtp::start(options()).await;
    let second = FakeSmtp::start(options()).await;
    let roots = [
        imap.certificate_der().to_vec(),
        first.certificate_der().to_vec(),
        second.certificate_der().to_vec(),
    ];
    let s = TestServer::builder()
        .mail(wemailit_server::mail::MailOptions {
            test_hooks: wemailit_core::TestHooks::trust_roots(&roots)
                .unwrap()
                .with_sieve_port(mailfake::closed_port())
                .with_dav_port(mailfake::closed_port()),
            ..wemailit_server::mail::MailOptions::default()
        })
        .build();
    s.set_up().await;
    mailfake::point_mail_servers(&s, imap.port(), first.port()).await;
    (imap, first, second, s)
}

/// Code review M2, scenario A: after Unlink, the administrator moves the Mail
/// Server's SMTP side; linking the same address again shows the kept account
/// again (same id, its mail kept), with the new SMTP server, instead of adding
/// a second one.
#[tokio::test]
async fn linking_again_after_the_mail_server_changed_shows_the_kept_account() {
    let (imap, _first, second, s) = two_smtp_servers().await;
    let mut c = ada(&s).await;
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["mailbox"]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = c.post(&format!("{MAILBOX}/{id}/unlink"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    mailfake::point_mail_servers(&s, imap.port(), second.port()).await;

    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["shownAgain"], true);
    assert_eq!(r.json()["mailbox"]["accountId"], id);
    let accounts = mail_accounts(&mut c).await;
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["id"], id);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM mail_account_links WHERE state = 'unlinked'"
        ),
        0
    );
}

/// Code review M2, scenario B: the same change, then a Mailbox Login sign-in.
/// The kept account is brought up to date and shown again; it is never
/// removed (its id and the link row stay).
#[tokio::test]
async fn a_mailbox_login_never_removes_a_kept_account() {
    let (imap, _first, second, s) = two_smtp_servers().await;
    let mut m = s.client();
    let r = m.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = mail_accounts(&mut m).await;
    assert_eq!(accounts.len(), 1, "{accounts:?}");
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    m.confirm_password(ADA_PASSWORD).await;
    let r = m.post(&format!("{MAILBOX}/{id}/unlink"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.body);
    mailfake::point_mail_servers(&s, imap.port(), second.port()).await;

    let mut n = s.client();
    let r = n.login_mailbox(ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = mail_accounts(&mut n).await;
    assert_eq!(accounts.len(), 1, "{accounts:?}");
    assert_eq!(accounts[0]["id"], id);
    assert_eq!(
        count(
            &s,
            "SELECT count(*) FROM mail_account_links WHERE state = 'linked'"
        ),
        1
    );
}

/// Code review M4: when the link record cannot be written after the engine
/// stored the account, the engine step is undone and the answer says nothing
/// was saved; a retry links (no `409`).
#[tokio::test]
async fn a_failed_record_undoes_the_link() {
    let (_fake, s) = mailfake::start().await;
    let mut c = ada(&s).await;
    s.dir.sql(|c| {
        c.batch(
            "CREATE FUNCTION test_refuse_link() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN RAISE EXCEPTION 'refused by the test'; END $$;
             CREATE TRIGGER test_refuse_link BEFORE INSERT OR UPDATE ON mail_account_links
               FOR EACH ROW EXECUTE FUNCTION test_refuse_link();",
        )
        .unwrap();
    });
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", r.body);
    assert!(r.body.contains("Nothing was saved."), "{}", r.body);
    assert_eq!(mail_accounts(&mut c).await, Vec::<Value>::new());
    assert_eq!(count(&s, "SELECT count(*) FROM mail_secrets"), 0);
    assert_eq!(actions(&s, "mail.mailbox_linked"), Vec::<String>::new());

    s.dir.sql(|c| {
        c.batch("DROP TRIGGER test_refuse_link ON mail_account_links")
            .unwrap();
    });
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(mail_accounts(&mut c).await.len(), 1);
}

#[tokio::test]
async fn an_unreachable_mail_server_stores_nothing() {
    let (_fake, s) = mailfake::start().await;
    mailfake::point_mail_server(&s, mailfake::closed_port()).await;
    let mut c = ada(&s).await;
    let r = link(&mut c, ADA, ADA_PASSWORD).await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY, "{}", r.body);
    assert_eq!(r.code(), "mail_server_unavailable");
    assert_eq!(count(&s, "SELECT count(*) FROM mail_secrets"), 0);
    // Not counted as a wrong password.
    for _ in 0..6 {
        let r = link(&mut c, ADA, ADA_PASSWORD).await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY, "{}", r.body);
    }
}
