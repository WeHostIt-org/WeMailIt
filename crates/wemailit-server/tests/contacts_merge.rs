//! Contacts, round five: duplicate contacts and merging
//! (`GET /api/v1/mail/accounts/{accountId}/contact-duplicates`,
//! `POST /mail/contact-duplicates/hidden`, `POST /mail/contact-merges/preview`,
//! `POST /mail/contact-merges`, `POST /mail/contact-merges/{mergeId}/finish`,
//! `POST /mail/contact-merges/{mergeId}/undo`) against the engine's fake mail
//! servers and fake contacts (CardDAV) server, all on 127.0.0.1.

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::FakeContacts;

const QUERY: &str = "/api/v1/mail/contacts/query";
const DELETED: &str = "/api/v1/mail/contacts/deleted";
const PREVIEW: &str = "/api/v1/mail/contact-merges/preview";
const MERGE: &str = "/api/v1/mail/contact-merges";
const HIDDEN: &str = "/api/v1/mail/contact-duplicates/hidden";

fn card(lines: &[&str]) -> Vec<u8> {
    let mut out = String::from("BEGIN:VCARD\r\nVERSION:3.0\r\n");
    for l in lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("END:VCARD\r\n");
    out.into_bytes()
}

/// Ada's "Personal" (Ben, Benjamin with the same address, and the Apple
/// list "Family" naming Benjamin) and a read-only "Team" (Ana).
async fn ada_contacts() -> (FakeContacts, String) {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let personal = f.add_book("personal", "Personal");
    f.put_card(
        &personal,
        "ben.vcf",
        &card(&["UID:ben-1", "FN:Ben Castillo", "EMAIL:ben@castillo.example"]),
    );
    f.put_card(
        &personal,
        "benjamin.vcf",
        &card(&[
            "UID:ben-2",
            "FN:Benjamin Castillo",
            "ORG:Northwind Traders",
            "EMAIL:Ben@Castillo.example",
        ]),
    );
    f.put_card(
        &personal,
        "family.vcf",
        &card(&[
            "UID:family-1",
            "X-ADDRESSBOOKSERVER-KIND:group",
            "FN:Family",
            "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:ben-2",
        ]),
    );
    let team = f.add_book("team", "Team");
    f.set_read_only(&team);
    f.put_card(
        &team,
        "ana.vcf",
        &card(&["UID:ana-1", "FN:Ana Lima", "EMAIL:ana@lima.example"]),
    );
    (f, personal)
}

async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> (Client<'a>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c.get("/api/v1/mail/accounts").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = r.json();
    let id = accounts[0]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", r.body))
        .to_owned();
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

/// The contact whose first address is `email` exactly.
async fn contact(c: &mut Client<'_>, email: &str) -> String {
    let page = c.post(QUERY, &json!({ "limit": 50 })).await.json();
    let found: Vec<&Value> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["email"] == email || i["name"] == email)
        .collect();
    assert_eq!(found.len(), 1, "{email}: {page}");
    found[0]["id"].as_str().unwrap().to_owned()
}

/// The merge entries of the audit log, oldest first.
async fn audit(s: &TestServer) -> Vec<(String, Value)> {
    s.state
        .db()
        .call(|c| {
            let mut stmt = c.prepare(
                "SELECT action, details FROM audit_log \
                 WHERE action IN ('mail.contacts_merged', 'mail.merge_undone') ORDER BY id",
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

async fn post_empty(c: &mut Client<'_>, path: &str) -> common::Res {
    c.send(Method::POST, path, None, &[]).await
}

fn text(body: &[u8]) -> String {
    String::from_utf8(body.to_vec()).unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn duplicates_are_found_hidden_merged_and_the_merge_undone() {
    let (contacts, personal_path) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;
    let ben = contact(&mut c, "ben@castillo.example").await;
    let benjamin = contact(&mut c, "Ben@Castillo.example").await;
    let duplicates = format!("/api/v1/mail/accounts/{account}/contact-duplicates");
    let writes = contacts.writes().len();

    // Found from what is stored.
    let found = c.get(&duplicates).await.json();
    assert_eq!(found["groups"].as_array().unwrap().len(), 1, "{found}");
    let group = &found["groups"][0];
    assert_eq!(group["reason"], "email");
    assert_eq!(group["likely"], true);
    assert_eq!(group["contacts"].as_array().unwrap().len(), 2);
    assert_eq!(found["hidden"], 0);
    let r = c.get(&format!("{duplicates}?hidden=maybe")).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);

    // Not The Same Person, then shown again.
    let r = c
        .post(
            HIDDEN,
            &json!({ "contactIds": [ben, benjamin], "hide": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["changed"], 1);
    let found = c.get(&duplicates).await.json();
    assert_eq!(found["groups"], json!([]));
    assert_eq!(found["hidden"], 1);
    let shown = c.get(&format!("{duplicates}?hidden=true")).await.json();
    assert_eq!(shown["groups"][0]["hidden"], true);
    let r = c
        .post(
            HIDDEN,
            &json!({ "contactIds": [ben, benjamin], "hide": false }),
        )
        .await;
    assert_eq!(r.json()["changed"], 1, "{}", r.body);
    let r = c
        .post(HIDDEN, &json!({ "contactIds": [ben], "hide": true }))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(contacts.writes().len(), writes, "never written to a card");

    // The preview: Benjamin is in Family.
    let preview = c
        .post(PREVIEW, &json!({ "contactIds": [ben, benjamin] }))
        .await
        .json();
    assert_eq!(preview["blocked"], Value::Null, "{preview}");
    let sides = preview["sides"].as_array().unwrap();
    assert_eq!(sides[1]["lists"][0]["name"], "Family");
    let revisions: Vec<Value> = sides
        .iter()
        .map(|s| json!({ "contactId": s["contact"]["summary"]["id"], "revision": s["contact"]["revision"] }))
        .collect();

    // Merge into Ben, with Benjamin's company.
    let r = c
        .post(
            MERGE,
            &json!({
                "keepId": ben,
                "otherIds": [benjamin],
                "revisions": revisions,
                "choices": { "companyId": benjamin },
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let merged = r.json();
    assert_eq!(merged["outcome"], "merged", "{merged}");
    assert_eq!(merged["finished"], true);
    let kinds: Vec<&str> = merged["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["copies", "save", "list", "delete"]);
    assert_eq!(merged["contact"]["summary"]["id"], ben.as_str());
    let merge = merged["mergeId"].as_str().unwrap().to_owned();
    let items = contacts.items(&personal_path);
    assert!(!items.contains_key("benjamin.vcf"));
    assert!(text(&items["ben.vcf"]).contains("ORG:Northwind Traders"));
    assert!(text(&items["family.vcf"]).contains("urn:uuid:ben-1"));

    // Recently Deleted: Benjamin and Ben as he was, both of the merge.
    let deleted = c.get(DELETED).await.json();
    let marks: Vec<(Value, Value)> = deleted["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["mergeId"].clone(), d["mergeKept"].clone()))
        .collect();
    assert_eq!(marks.len(), 2, "{deleted}");
    assert!(marks.iter().all(|m| m.0 == merge.as_str()));
    assert!(marks.contains(&(json!(merge), json!(true))));

    // A contact of a read-only book: Copy Details Into only.
    let ana = contact(&mut c, "ana@lima.example").await;
    let r = c.post(PREVIEW, &json!({ "contactIds": [ben, ana] })).await;
    assert_eq!(r.json()["blocked"], "read_only", "{}", r.body);

    // Undo.
    let r = post_empty(&mut c, &format!("{MERGE}/{merge}/undo")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let parts = r.json()["parts"].clone();
    assert!(
        parts
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["state"] == "restored"),
        "{parts}"
    );
    let items = contacts.items(&personal_path);
    assert!(items.contains_key("benjamin.vcf"));
    assert!(!text(&items["ben.vcf"]).contains("Northwind"));
    assert_eq!(c.get(DELETED).await.json()["items"], json!([]));
    let r = post_empty(&mut c, &format!("{MERGE}/{merge}/undo")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "undone once: {}", r.body);

    // The audit log keeps counts only.
    let log = audit(&s).await;
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(log[0].0, "mail.contacts_merged");
    assert_eq!(log[0].1["count"], 1);
    assert_eq!(log[0].1["lists"], 1);
    assert_eq!(log[1].0, "mail.merge_undone");
    assert_eq!(log[1].1["restored"], 3);
    for (_, details) in &log {
        let d = details.to_string();
        assert!(!d.contains("Castillo") && !d.contains('@'), "{d}");
    }
}

#[tokio::test]
#[allow(clippy::many_single_char_names)]
async fn another_persons_contacts_and_merges_are_not_found() {
    let (contacts, personal_path) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut a, a_account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (mut b, _) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    sync(&mut a, &a_account).await;
    let ben = contact(&mut a, "ben@castillo.example").await;
    let benjamin = contact(&mut a, "Ben@Castillo.example").await;
    // Ada's merge, copy only, so she has one to undo.
    let preview = a
        .post(PREVIEW, &json!({ "contactIds": [ben, benjamin] }))
        .await
        .json();
    let revisions: Vec<Value> = preview["sides"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| json!({ "contactId": s["contact"]["summary"]["id"], "revision": s["contact"]["revision"] }))
        .collect();
    let r = a
        .post(
            MERGE,
            &json!({ "keepId": ben, "otherIds": [benjamin], "revisions": revisions,
                     "choices": { "companyId": benjamin }, "copyOnly": true }),
        )
        .await;
    assert_eq!(r.json()["outcome"], "merged", "{}", r.body);
    let merge = r.json()["mergeId"].as_str().unwrap().to_owned();
    let before = contacts.items(&personal_path);
    let writes = contacts.writes().len();

    // Ada's account, merge and contacts are "not found" for Bea, the same
    // as a missing or malformed id.
    for (foreign, missing, bad) in [(
        format!("/api/v1/mail/accounts/{a_account}/contact-duplicates"),
        "/api/v1/mail/accounts/987654321/contact-duplicates".to_owned(),
        "/api/v1/mail/accounts/abc/contact-duplicates".to_owned(),
    )] {
        let f = b.get(&foreign).await;
        let m = b.get(&missing).await;
        let x = b.get(&bad).await;
        assert_eq!(f.status, StatusCode::NOT_FOUND, "{foreign}: {}", f.body);
        assert_eq!(f.body, m.body);
        assert_eq!(f.body, x.body);
    }
    for path in [
        format!("{MERGE}/{merge}/finish"),
        format!("{MERGE}/{merge}/undo"),
        format!("{MERGE}/abc/undo"),
    ] {
        let r = post_empty(&mut b, &path).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}: {}", r.body);
    }
    let r = b
        .post(PREVIEW, &json!({ "contactIds": [ben, benjamin] }))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = b
        .post(
            MERGE,
            &json!({ "keepId": ben, "otherIds": [benjamin], "revisions": [] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = b
        .post(
            HIDDEN,
            &json!({ "contactIds": [ben, benjamin], "hide": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(contacts.writes().len(), writes);
    assert_eq!(contacts.items(&personal_path), before);

    // Ada can still undo hers.
    let r = post_empty(&mut a, &format!("{MERGE}/{merge}/undo")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn merges_need_the_csrf_token() {
    let (contacts, _) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;
    let token = c.csrf.take();
    for path in [
        HIDDEN,
        PREVIEW,
        MERGE,
        "/api/v1/mail/contact-merges/1/finish",
        "/api/v1/mail/contact-merges/1/undo",
    ] {
        let r = c.send(Method::POST, path, Some(&json!({})), &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}: {}", r.body);
        assert_eq!(r.code(), "csrf_rejected");
    }
    c.csrf = token;
    assert_eq!(contacts.writes(), Vec::<(String, String)>::new());
}
