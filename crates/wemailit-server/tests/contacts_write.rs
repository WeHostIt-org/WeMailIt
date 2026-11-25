//! Contacts, round two: adding, changing, copying, deleting, restoring and
//! exporting contacts (`POST /api/v1/mail/address-books/{bookId}/contacts`,
//! `PUT /mail/contacts/{contactId}`, `/mail/contacts/{contactId}/copy`,
//! `/mail/contacts/delete`, `/mail/contacts/deleted`,
//! `/mail/contacts/deleted/restore`, `/mail/contacts/export`), against the
//! engine's fake mail servers and fake contacts (CardDAV) server, all on
//! 127.0.0.1.

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::{FakeContacts, FakeSmtpOptions};

const QUERY: &str = "/api/v1/mail/contacts/query";
const BOOKS: &str = "/api/v1/mail/address-books";
const DELETE: &str = "/api/v1/mail/contacts/delete";
const DELETED: &str = "/api/v1/mail/contacts/deleted";
const RESTORE: &str = "/api/v1/mail/contacts/deleted/restore";
const EXPORT: &str = "/api/v1/mail/contacts/export";

fn card(lines: &[&str]) -> Vec<u8> {
    let mut out = String::from("BEGIN:VCARD\r\nVERSION:3.0\r\n");
    for l in lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("END:VCARD\r\n");
    out.into_bytes()
}

/// Ada's address books: "Personal" (Mira, with a field WeMailIt does not
/// show) and a read-only "Team" (Ana). Returns the fake and both paths.
async fn ada_contacts() -> (FakeContacts, String, String) {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let personal = f.add_book("personal", "Personal");
    f.put_card(
        &personal,
        "mira.vcf",
        &card(&[
            "UID:mira-1",
            "FN:Mira Okafor",
            "N:Okafor;Mira;;;",
            "EMAIL;TYPE=WORK:mira@okafor.example",
            "X-SOMETHING-ELSE;X-PARAM=1:kept as it is",
        ]),
    );
    let team = f.add_book("team", "Team");
    f.set_read_only(&team);
    f.put_card(
        &team,
        "ana.vcf",
        &card(&[
            "UID:ana-1",
            "FN:Ana Lima",
            "N:Lima;Ana;;;",
            "EMAIL:ana@lima.example",
        ]),
    );
    (f, personal, team)
}

async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> (Client<'a>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    (c, id)
}

/// Syncs the account's contacts and waits for the end.
async fn sync(c: &mut Client<'_>, account: &str) {
    let path = format!("/api/v1/mail/accounts/{account}/contacts/sync");
    let r = c.send(Method::POST, &path, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for _ in 0..200 {
        let state = c.get(&path).await.json();
        if state["state"] == "finished" {
            assert_eq!(state["outcome"], "synced", "{state}");
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the contacts sync did not end");
}

/// The id of the address book named `name`.
async fn book(c: &mut Client<'_>, name: &str) -> String {
    let books = c.get(BOOKS).await.json();
    books["accounts"][0]["books"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// The id of the one contact matching `q`.
async fn contact(c: &mut Client<'_>, q: &str) -> String {
    let page = c.post(QUERY, &json!({ "q": q })).await.json();
    assert_eq!(page["total"], 1, "{q}: {page}");
    page["items"][0]["id"].as_str().unwrap().to_owned()
}

fn fields(given: &str, family: &str, email: &str) -> Value {
    json!({
        "given": given, "family": family, "additional": "", "nickname": "",
        "company": "", "title": "",
        "emails": [{ "label": { "kind": "work" }, "value": email }],
        "phones": [], "addresses": [], "birthday": null, "website": "", "note": "",
    })
}

/// The fields of a contact view, as the editor starts from them (sent back
/// unchanged as `base`).
fn fields_of(view: &Value) -> Value {
    assert!(view["fields"].is_object(), "{view}");
    assert!(view["lockedFields"].is_array(), "{view}");
    view["fields"].clone()
}

/// The contacts entries of the audit log, oldest first: action and details.
async fn audit(s: &TestServer) -> Vec<(String, Value)> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT action, details FROM audit_log WHERE action LIKE 'mail.contact_%' \
                 ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows
                .into_iter()
                .map(|(a, d)| (a, serde_json::from_str(&d).unwrap()))
                .collect())
        })
        .await
        .unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn contacts_are_added_changed_copied_deleted_restored_and_exported() {
    let (contacts, personal_path, team_path) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;
    let personal = book(&mut c, "Personal").await;
    let team = book(&mut c, "Team").await;

    // A new contact.
    let r = c
        .post(
            &format!("/api/v1/mail/address-books/{personal}/contacts"),
            &json!({ "fields": fields("Jonas", "Berg", "jonas@berg.example") }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let saved = r.json();
    assert_eq!(saved["outcome"], "saved");
    assert_eq!(saved["kept"], true);
    assert_eq!(saved["contact"]["summary"]["name"], "Jonas Berg");
    assert_eq!(saved["contact"]["editable"], true);
    assert!(saved["contact"]["revision"].is_string());
    let on_server = contacts.items(&personal_path);
    assert_eq!(on_server.len(), 2);
    let jonas_card = on_server
        .iter()
        .find(|(name, _)| name.as_str() != "mira.vcf")
        .map(|(_, body)| String::from_utf8(body.clone()).unwrap())
        .unwrap();
    assert!(jonas_card.contains("VERSION:3.0\r\n"), "{jonas_card}");
    assert!(jonas_card.contains("FN:Jonas Berg\r\n"), "{jonas_card}");

    // Field problems: nothing written, the field's path named.
    let writes = contacts.writes().len();
    let r = c
        .post(
            &format!("/api/v1/mail/address-books/{personal}/contacts"),
            &json!({ "fields": fields("Bad", "Address", "not an address") }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "validation_failed");
    assert_eq!(
        r.json()["fields"][0]["field"],
        "emails.0.value",
        "{}",
        r.body
    );
    assert_eq!(contacts.writes().len(), writes);

    // A change: only the edited line; the field WeMailIt does not show stays.
    let mira = contact(&mut c, "mira").await;
    let view = c.get(&format!("/api/v1/mail/contacts/{mira}")).await.json();
    assert_eq!(view["editable"], true, "{view}");
    let revision = view["revision"].as_str().unwrap().to_owned();
    let base = fields_of(&view);
    let mut edited = base.clone();
    edited["title"] = json!("Architect");
    let r = c
        .put(
            &format!("/api/v1/mail/contacts/{mira}"),
            &json!({ "revision": revision, "base": base, "fields": edited }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    let mira_card = String::from_utf8(contacts.items(&personal_path)["mira.vcf"].clone()).unwrap();
    assert!(mira_card.contains("TITLE:Architect\r\n"), "{mira_card}");
    assert!(
        mira_card.contains("X-SOMETHING-ELSE;X-PARAM=1:kept as it is\r\n"),
        "{mira_card}"
    );
    assert!(mira_card.contains("EMAIL;TYPE=WORK:mira@okafor.example\r\n"));

    // The old revision again: changed elsewhere, nothing written.
    let writes = contacts.writes().len();
    let r = c
        .put(
            &format!("/api/v1/mail/contacts/{mira}"),
            &json!({ "revision": revision, "base": base, "fields": edited }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "changed");
    assert_eq!(r.json()["contact"]["card"]["title"], "Architect");
    assert_eq!(r.json()["merged"]["title"], "Architect", "{}", r.body);
    assert_eq!(contacts.writes().len(), writes);

    // A base that is not the stored card (forged): changed, nothing written.
    let view = c.get(&format!("/api/v1/mail/contacts/{mira}")).await.json();
    let revision = view["revision"].as_str().unwrap().to_owned();
    let mut forged = fields_of(&view);
    forged["emails"] = json!([]);
    let mut asked = forged.clone();
    asked["emails"] = json!([{ "label": { "kind": "work" }, "value": "x@forged.example" }]);
    let r = c
        .put(
            &format!("/api/v1/mail/contacts/{mira}"),
            &json!({ "revision": revision, "base": forged, "fields": asked }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "changed", "{}", r.body);
    assert!(r.json()["merged"].is_object(), "{}", r.body);
    assert_eq!(contacts.writes().len(), writes);

    // A base over the limits is a field problem.
    let mut huge = fields_of(&view);
    huge["given"] = json!("x".repeat(1_001));
    let r = c
        .put(
            &format!("/api/v1/mail/contacts/{mira}"),
            &json!({ "revision": revision, "base": huge, "fields": fields_of(&view) }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "validation_failed");
    assert_eq!(r.json()["fields"][0]["field"], "base.given", "{}", r.body);
    assert_eq!(contacts.writes().len(), writes);

    // The read-only book: refused, nothing written; its contacts say why.
    let ana = contact(&mut c, "ana").await;
    let ana_view = c.get(&format!("/api/v1/mail/contacts/{ana}")).await.json();
    assert_eq!(ana_view["editable"], false);
    assert_eq!(ana_view["notEditable"], "read_only_book");
    let r = c
        .post(
            &format!("/api/v1/mail/address-books/{team}/contacts"),
            &json!({ "fields": fields("New", "Person", "new@example.org") }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "mail_action_refused");
    let r = c.post(DELETE, &json!({ "ids": [ana] })).await;
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);
    assert_eq!(contacts.writes().len(), writes);
    assert_eq!(contacts.items(&team_path).len(), 1);

    // Copy To My Contacts: Ana into Personal.
    let r = c
        .post(
            &format!("/api/v1/mail/contacts/{ana}/copy"),
            &json!({ "bookId": personal }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["contact"]["summary"]["bookId"], personal.as_str());
    assert_eq!(contacts.items(&personal_path).len(), 3);

    // Delete, Recently Deleted, Restore.
    let r = c.post(DELETE, &json!({ "ids": [mira] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let result = &r.json()["results"][0];
    assert_eq!(result["outcome"], "deleted", "{result}");
    let copy = result["deletedId"].as_str().unwrap().to_owned();
    assert!(!contacts.items(&personal_path).contains_key("mira.vcf"));
    let deleted = c.get(DELETED).await.json();
    assert_eq!(deleted["items"][0]["id"], copy.as_str(), "{deleted}");
    assert_eq!(deleted["items"][0]["name"], "Mira Okafor");
    assert_eq!(deleted["items"][0]["bookName"], "Personal");
    let r = c.post(RESTORE, &json!({ "ids": [copy] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["results"][0]["outcome"], "restored", "{}", r.body);
    assert!(contacts.items(&personal_path).contains_key("mira.vcf"));
    assert_eq!(c.get(DELETED).await.json()["items"], json!([]));

    // Export: one contact, then a whole book.
    let jonas = contact(&mut c, "jonas").await;
    let r = c.post(EXPORT, &json!({ "ids": [jonas] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let file = r.json();
    assert_eq!(file["fileName"], "Jonas Berg");
    assert_eq!(file["count"], 1);
    assert_eq!(file["skipped"], 0);
    assert!(file["vcard"].as_str().unwrap().contains("FN:Jonas Berg"));
    let file = c.post(EXPORT, &json!({ "bookId": team })).await.json();
    assert_eq!(
        (file["fileName"].clone(), file["count"].clone()),
        (json!("Team"), json!(1))
    );
    let r = c
        .post(EXPORT, &json!({ "ids": [jonas], "bookId": team }))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Audited without any of the cards' text.
    let entries = audit(&s).await;
    let actions: Vec<&str> = entries.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        [
            "mail.contact_created",
            "mail.contact_changed",
            "mail.contact_created",
            "mail.contact_deleted",
            "mail.contact_created",
        ]
    );
    assert_eq!(entries[0].1["method"], "mailbox_login");
    assert_eq!(entries[0].1["book"].to_string(), personal);
    assert_eq!(entries[2].1["copied"], true);
    assert_eq!(entries[3].1["count"], 1);
    assert_eq!(entries[4].1["restored"], true);
    let all = format!("{entries:?}");
    for secret in ["Jonas", "Mira", "Ana", "example", "Architect"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one scenario, read top to bottom
async fn another_persons_contacts_are_not_found_before_any_body_is_read() {
    let (contacts, personal_path, _) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut a, a_account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (mut b, _) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    sync(&mut a, &a_account).await;
    let personal = book(&mut a, "Personal").await;
    let mira = contact(&mut a, "mira").await;
    // A copy of Ada's under Recently Deleted (Mira, then put back by hand).
    let r = a.post(DELETE, &json!({ "ids": [mira] })).await;
    let copy = r.json()["results"][0]["deletedId"]
        .as_str()
        .unwrap()
        .to_owned();
    let mira_card = card(&["UID:mira-1", "FN:Mira Okafor", "EMAIL:mira@okafor.example"]);
    contacts.put_card(&personal_path, "mira.vcf", &mira_card);
    sync(&mut a, &a_account).await;
    let mira = contact(&mut a, "mira").await;
    let writes = contacts.writes().len();

    // Bea: Ada's ids give exactly what missing and malformed ids give.
    let good = json!({ "fields": fields("Eve", "Spy", "eve@example.net") });
    for (method, foreign, missing, bad, body) in [
        (
            Method::POST,
            format!("/api/v1/mail/address-books/{personal}/contacts"),
            "/api/v1/mail/address-books/987654321/contacts".to_owned(),
            "/api/v1/mail/address-books/abc/contacts".to_owned(),
            good.clone(),
        ),
        (
            Method::PUT,
            format!("/api/v1/mail/contacts/{mira}"),
            "/api/v1/mail/contacts/987654321".to_owned(),
            "/api/v1/mail/contacts/abc".to_owned(),
            json!({ "revision": "\"x\"", "base": fields("", "", ""), "fields": fields("Eve", "", "") }),
        ),
        (
            Method::POST,
            format!("/api/v1/mail/contacts/{mira}/copy"),
            "/api/v1/mail/contacts/987654321/copy".to_owned(),
            "/api/v1/mail/contacts/abc/copy".to_owned(),
            json!({ "bookId": personal }),
        ),
    ] {
        let f = b.send(method.clone(), &foreign, Some(&body), &[]).await;
        let m = b.send(method.clone(), &missing, Some(&body), &[]).await;
        let x = b.send(method.clone(), &bad, Some(&body), &[]).await;
        assert_eq!(f.status, StatusCode::NOT_FOUND, "{foreign}: {}", f.body);
        assert_eq!(f.body, m.body);
        assert_eq!(f.body, x.body);
        // The id first: a body that is not JSON, or not even allowed, is
        // never looked at for an id that is not hers.
        for headers in [
            &[("content-type", "text/plain")][..],
            &[("content-type", "application/json")][..],
        ] {
            let r = b.send(method.clone(), &foreign, None, headers).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{foreign}: {}", r.body);
        }
    }
    for (path, ids) in [
        (DELETE, json!([mira])),
        (RESTORE, json!([copy])),
        (EXPORT, json!([mira])),
    ] {
        let f = b.post(path, &json!({ "ids": ids })).await;
        let m = b.post(path, &json!({ "ids": ["987654321"] })).await;
        assert_eq!(f.status, StatusCode::NOT_FOUND, "{path}: {}", f.body);
        assert_eq!(f.body, m.body);
    }
    let f = b.post(EXPORT, &json!({ "bookId": personal })).await;
    assert_eq!(f.status, StatusCode::NOT_FOUND, "{}", f.body);
    assert_eq!(b.get(DELETED).await.json()["items"], json!([]));

    // Nothing of Ada's was touched.
    assert_eq!(contacts.writes().len(), writes);
    assert_eq!(contacts.items(&personal_path)["mira.vcf"], mira_card);
    assert_eq!(a.get(DELETED).await.json()["items"][0]["id"], copy.as_str());
}

#[tokio::test]
async fn changes_need_the_csrf_token_and_count_towards_their_own_limit() {
    let (contacts, _, _) = ada_contacts().await;
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_contacts_write.max = 2;
    let (_fakes, s) = mailfake::start_full(
        FakeSmtpOptions::default(),
        Some(&contacts),
        |o| o,
        move |b| b.throttle(&policies),
    )
    .await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (mut b, _) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    sync(&mut c, &account).await;
    let personal = book(&mut c, "Personal").await;
    let mira = contact(&mut c, "mira").await;

    // Without the CSRF token every change is refused, before anything else.
    let token = c.csrf.take();
    let create = format!("/api/v1/mail/address-books/{personal}/contacts");
    let update = format!("/api/v1/mail/contacts/{mira}");
    let copy = format!("/api/v1/mail/contacts/{mira}/copy");
    for (method, path) in [
        (Method::POST, create.as_str()),
        (Method::PUT, update.as_str()),
        (Method::POST, copy.as_str()),
        (Method::POST, DELETE),
        (Method::POST, RESTORE),
        (Method::POST, EXPORT),
    ] {
        let r = c.send(method, path, Some(&json!({})), &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}: {}", r.body);
        assert_eq!(r.code(), "csrf_rejected");
    }
    c.csrf = token;
    assert_eq!(contacts.writes(), Vec::<(String, String)>::new());

    // Two changes a minute here; every request counts, also one for an id
    // that does not exist, and before its body is read.
    for _ in 0..2 {
        let r = c.post(EXPORT, &json!({ "ids": [mira] })).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let r = c
        .send(
            Method::PUT,
            "/api/v1/mail/contacts/987654321",
            None,
            &[("content-type", "text/plain")],
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    // Reads have their own budget; Bea has her own.
    assert_eq!(c.get(DELETED).await.status, StatusCode::OK);
    let r = b.post(EXPORT, &json!({ "ids": ["987654321"] })).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
}
