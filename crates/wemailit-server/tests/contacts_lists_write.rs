//! Contacts, round four: making and changing lists
//! (`POST /api/v1/mail/address-books/{bookId}/lists`,
//! `PUT /mail/lists/{listId}`, `POST /mail/lists/{listId}/copy`,
//! `POST /mail/list-changes/{changeId}/undo`,
//! `GET /mail/contacts/{contactId}/lists`) and deleting one to Recently
//! Deleted, against the engine's fake mail servers and fake contacts
//! (CardDAV) server, all on 127.0.0.1.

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

fn card(lines: &[&str]) -> Vec<u8> {
    let mut out = String::from("BEGIN:VCARD\r\nVERSION:3.0\r\n");
    for l in lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("END:VCARD\r\n");
    out.into_bytes()
}

/// Ada's "Personal" (Mira, Jonas and the Apple list "Family" with a line
/// WeMailIt does not show) and a read-only "Team" (Ana and the list
/// "Board"). Returns the fake and both paths.
async fn ada_contacts() -> (FakeContacts, String, String) {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let personal = f.add_book("personal", "Personal");
    f.put_card(
        &personal,
        "mira.vcf",
        &card(&["UID:mira-1", "FN:Mira Okafor", "EMAIL:mira@okafor.example"]),
    );
    f.put_card(
        &personal,
        "jonas.vcf",
        &card(&["UID:jonas-1", "FN:Jonas Berg", "EMAIL:jonas@berg.example"]),
    );
    f.put_card(
        &personal,
        "family.vcf",
        &card(&[
            "UID:family-1",
            "X-ADDRESSBOOKSERVER-KIND:group",
            "FN:Family",
            "X-ODD;X-P=1:kept as it is",
            "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:mira-1",
        ]),
    );
    let team = f.add_book("team", "Team");
    f.set_read_only(&team);
    f.put_card(
        &team,
        "ana.vcf",
        &card(&["UID:ana-1", "FN:Ana Lima", "EMAIL:ana@lima.example"]),
    );
    f.put_card(
        &team,
        "board.vcf",
        &card(&[
            "UID:board-1",
            "X-ADDRESSBOOKSERVER-KIND:group",
            "FN:Board",
            "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:ana-1",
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

async fn contact(c: &mut Client<'_>, q: &str) -> String {
    let page = c.post(QUERY, &json!({ "q": q })).await.json();
    assert_eq!(page["total"], 1, "{q}: {page}");
    page["items"][0]["id"].as_str().unwrap().to_owned()
}

/// The list entries of the audit log, oldest first.
async fn audit(s: &TestServer) -> Vec<(String, Value)> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT action, details FROM audit_log WHERE action LIKE 'mail.list_%' \
                 ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows
                .into_iter()
                .map(|(a, d)| (a, serde_json::from_str(&d).unwrap()))
                .collect())
        })
        .await
        .unwrap()
}

/// Undoes list change `undo` (a POST without a body).
async fn undo_change(c: &mut Client<'_>, undo: &str) -> common::Res {
    c.send(
        Method::POST,
        &format!("/api/v1/mail/list-changes/{undo}/undo"),
        None,
        &[],
    )
    .await
}

fn text(body: &[u8]) -> String {
    String::from_utf8(body.to_vec()).unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn lists_are_made_changed_undone_copied_deleted_and_restored() {
    let (contacts, personal_path, team_path) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;
    let personal = book(&mut c, "Personal").await;
    let team = book(&mut c, "Team").await;
    let mira = contact(&mut c, "mira").await;
    let jonas = contact(&mut c, "jonas").await;
    let ana = contact(&mut c, "ana").await;

    // A new list: a contact of the book and a plain address.
    let r = c
        .post(
            &format!("/api/v1/mail/address-books/{personal}/lists"),
            &json!({ "name": "Crew", "members": [
                { "contactId": mira },
                { "address": "guest@example.net", "name": "Guest" },
            ] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let saved = r.json();
    assert_eq!(saved["outcome"], "saved", "{saved}");
    assert_eq!(saved["undoId"], Value::Null);
    assert_eq!(saved["contact"]["summary"]["list"], true);
    assert_eq!(saved["contact"]["summary"]["members"], 2);
    let crew = saved["contact"]["summary"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(contacts.items(&personal_path).len(), 4);

    // A contact of another book, a list as a member, a bad address: field
    // problems, nothing written.
    let writes = contacts.writes().len();
    let family = contact(&mut c, "family").await;
    let r = c
        .post(
            &format!("/api/v1/mail/address-books/{personal}/lists"),
            &json!({ "name": "Bad", "members": [
                { "contactId": ana }, { "contactId": family }, { "address": "nope" },
            ] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let codes: Vec<Value> = r.json()["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["code"].clone())
        .collect();
    assert_eq!(codes, [json!("other_book"), json!("list"), json!("email")]);
    // Both a contact and an address, or neither: invalid.
    let r = c
        .post(
            &format!("/api/v1/mail/address-books/{personal}/lists"),
            &json!({ "name": "Bad", "members": [{ "contactId": mira, "address": "a@b.example" }] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    // A read-only book: refused.
    let r = c
        .post(
            &format!("/api/v1/mail/address-books/{team}/lists"),
            &json!({ "name": "Mine" }),
        )
        .await;
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);
    assert_eq!(contacts.writes().len(), writes);

    // Edit List on Apple's Family: renamed, Jonas added, Mira taken out by key.
    let view = c
        .get(&format!("/api/v1/mail/contacts/{family}"))
        .await
        .json();
    assert_eq!(view["editable"], true, "{view}");
    let key = view["list"]["members"][0]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let revision = view["revision"].as_str().unwrap().to_owned();
    let r = c
        .put(
            &format!("/api/v1/mail/lists/{family}"),
            &json!({ "revision": revision, "name": "Close Family",
                     "add": [{ "contactId": jonas }], "remove": [key] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let saved = r.json();
    assert_eq!(saved["outcome"], "saved", "{saved}");
    assert_eq!(saved["contact"]["summary"]["name"], "Close Family");
    let undo = saved["undoId"].as_str().unwrap().to_owned();
    let body = text(&contacts.items(&personal_path)["family.vcf"]);
    assert!(body.contains("X-ODD;X-P=1:kept as it is\r\n"), "{body}");
    assert!(
        body.contains("X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:jonas-1\r\n"),
        "{body}"
    );
    assert!(!body.contains("mira-1"), "{body}");

    // The old revision: changed, nothing written.
    let writes = contacts.writes().len();
    let r = c
        .put(
            &format!("/api/v1/mail/lists/{family}"),
            &json!({ "revision": revision, "name": "Kin" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "changed", "{}", r.body);
    // A new name without a revision: a field problem.
    let r = c
        .put(
            &format!("/api/v1/mail/lists/{family}"),
            &json!({ "name": "Kin" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["field"], "revision", "{}", r.body);
    // A person is not a list.
    let r = c
        .put(
            &format!("/api/v1/mail/lists/{mira}"),
            &json!({ "remove": [] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(contacts.writes().len(), writes);

    // Undo puts the list back byte for byte; once only.
    let r = undo_change(&mut c, &undo).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
    assert_eq!(
        contacts.items(&personal_path)["family.vcf"],
        card(&[
            "UID:family-1",
            "X-ADDRESSBOOKSERVER-KIND:group",
            "FN:Family",
            "X-ODD;X-P=1:kept as it is",
            "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:mira-1",
        ])
    );
    let r = undo_change(&mut c, &undo).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // The lists of a contact, with its key where it is a member.
    let r = c.get(&format!("/api/v1/mail/contacts/{mira}/lists")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let lists = r.json()["lists"].clone();
    let names: Vec<&str> = lists
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["list"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Crew", "Family"], "{lists}");
    assert!(lists[0]["memberKey"].is_string(), "{lists}");
    assert_eq!(lists[1]["memberKey"], "c:mira-1", "{lists}");

    // Copy List To My Contacts: Team's Board into Personal.
    let board = contact(&mut c, "board").await;
    let r = c
        .post(
            &format!("/api/v1/mail/lists/{board}/copy"),
            &json!({ "bookId": personal }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["contact"]["summary"]["bookId"], personal.as_str());
    assert_eq!(r.json()["contact"]["summary"]["name"], "Board");
    assert_eq!(contacts.items(&team_path).len(), 2);

    // Delete List: to Recently Deleted with its list mark; members stay.
    let r = c.post(DELETE, &json!({ "ids": [crew] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let copy = r.json()["results"][0]["deletedId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(contacts.items(&personal_path).contains_key("mira.vcf"));
    let deleted = c.get(DELETED).await.json();
    assert_eq!(deleted["items"][0]["list"], true, "{deleted}");
    assert_eq!(deleted["items"][0]["name"], "Crew");
    let r = c.post(RESTORE, &json!({ "ids": [copy] })).await;
    assert_eq!(r.json()["results"][0]["outcome"], "restored", "{}", r.body);

    // Audited with counts only.
    let entries = audit(&s).await;
    let actions: Vec<&str> = entries.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        [
            "mail.list_created",
            "mail.list_changed",
            "mail.list_changed",
            "mail.list_created",
            "mail.list_deleted",
        ]
    );
    assert_eq!(entries[0].1["members"], 2);
    assert_eq!(entries[1].1["renamed"], true);
    assert_eq!(entries[2].1["undone"], true);
    assert_eq!(entries[3].1["copied"], true);
    let all = format!("{entries:?}");
    for secret in ["Crew", "Family", "Mira", "Board", "example", "mira-1"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

#[tokio::test]
#[allow(clippy::many_single_char_names)]
async fn another_persons_lists_are_not_found_before_any_body_is_read() {
    let (contacts, personal_path, _) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut a, a_account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (mut b, _) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    sync(&mut a, &a_account).await;
    let personal = book(&mut a, "Personal").await;
    let family = contact(&mut a, "family").await;
    let mira = contact(&mut a, "mira").await;
    // A change of Ada's she could undo.
    let view = a
        .get(&format!("/api/v1/mail/contacts/{family}"))
        .await
        .json();
    let r = a
        .put(
            &format!("/api/v1/mail/lists/{family}"),
            &json!({ "revision": view["revision"], "add": [{ "address": "x@example.org" }] }),
        )
        .await;
    let undo = r.json()["undoId"].as_str().unwrap().to_owned();
    let before = contacts.items(&personal_path);
    let writes = contacts.writes().len();

    for (method, foreign, missing, bad, body) in [
        (
            Method::POST,
            format!("/api/v1/mail/address-books/{personal}/lists"),
            "/api/v1/mail/address-books/987654321/lists".to_owned(),
            "/api/v1/mail/address-books/abc/lists".to_owned(),
            json!({ "name": "Spy" }),
        ),
        (
            Method::PUT,
            format!("/api/v1/mail/lists/{family}"),
            "/api/v1/mail/lists/987654321".to_owned(),
            "/api/v1/mail/lists/abc".to_owned(),
            json!({ "add": [{ "address": "eve@example.net" }] }),
        ),
        (
            Method::POST,
            format!("/api/v1/mail/lists/{family}/copy"),
            "/api/v1/mail/lists/987654321/copy".to_owned(),
            "/api/v1/mail/lists/abc/copy".to_owned(),
            json!({ "bookId": personal }),
        ),
        (
            Method::POST,
            format!("/api/v1/mail/list-changes/{undo}/undo"),
            "/api/v1/mail/list-changes/987654321/undo".to_owned(),
            "/api/v1/mail/list-changes/abc/undo".to_owned(),
            json!({}),
        ),
        (
            Method::GET,
            format!("/api/v1/mail/contacts/{mira}/lists"),
            "/api/v1/mail/contacts/987654321/lists".to_owned(),
            "/api/v1/mail/contacts/abc/lists".to_owned(),
            Value::Null,
        ),
    ] {
        let body = (!body.is_null()).then_some(&body);
        let f = b.send(method.clone(), &foreign, body, &[]).await;
        let m = b.send(method.clone(), &missing, body, &[]).await;
        let x = b.send(method.clone(), &bad, body, &[]).await;
        assert_eq!(f.status, StatusCode::NOT_FOUND, "{foreign}: {}", f.body);
        assert_eq!(f.body, m.body, "{foreign}");
        assert_eq!(f.body, x.body, "{foreign}");
        if method != Method::GET {
            // The id first: a body that is not even JSON is never looked at.
            let r = b
                .send(
                    method.clone(),
                    &foreign,
                    None,
                    &[("content-type", "text/plain")],
                )
                .await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{foreign}: {}", r.body);
        }
    }
    // Ada's contact as Bea's member: not found.
    let r = b
        .post(
            &format!("/api/v1/mail/address-books/{personal}/lists"),
            &json!({ "name": "Spy", "members": [{ "contactId": mira }] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    assert_eq!(contacts.writes().len(), writes);
    assert_eq!(contacts.items(&personal_path), before);
    // Ada can still undo her change.
    let r = undo_change(&mut a, &undo).await;
    assert_eq!(r.json()["outcome"], "saved", "{}", r.body);
}

#[tokio::test]
async fn list_changes_need_the_csrf_token_and_count_towards_the_write_limit() {
    let (contacts, _, _) = ada_contacts().await;
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_contacts_write.max = 1;
    let (_fakes, s) = mailfake::start_full(
        FakeSmtpOptions::default(),
        Some(&contacts),
        |o| o,
        move |b| b.throttle(&policies),
    )
    .await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;
    let personal = book(&mut c, "Personal").await;
    let family = contact(&mut c, "family").await;

    let token = c.csrf.take();
    let create = format!("/api/v1/mail/address-books/{personal}/lists");
    let update = format!("/api/v1/mail/lists/{family}");
    let copy = format!("/api/v1/mail/lists/{family}/copy");
    for (method, path) in [
        (Method::POST, create.as_str()),
        (Method::PUT, update.as_str()),
        (Method::POST, copy.as_str()),
        (Method::POST, "/api/v1/mail/list-changes/1/undo"),
    ] {
        let r = c.send(method, path, Some(&json!({})), &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}: {}", r.body);
        assert_eq!(r.code(), "csrf_rejected");
    }
    c.csrf = token;
    assert_eq!(contacts.writes(), Vec::<(String, String)>::new());

    // One change a minute here; the next is limited before its id is looked up.
    let r = c.post(&create, &json!({ "name": "Crew" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c
        .send(
            Method::PUT,
            "/api/v1/mail/lists/987654321",
            None,
            &[("content-type", "text/plain")],
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    // Reading a contact's lists has its own budget.
    let r = c
        .get(&format!("/api/v1/mail/contacts/{family}/lists"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}
