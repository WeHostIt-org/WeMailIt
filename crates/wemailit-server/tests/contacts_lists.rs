//! Contacts, round three: lists shown and used as recipients
//! (`show` on `/mail/contacts/query`, a list's members on
//! `/mail/contacts/{contactId}`, the lists group of completion, and
//! `POST /mail/contacts/recipients`), against the engine's fake mail servers
//! and fake contacts (CardDAV) server, all on 127.0.0.1.

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::FakeContacts;

const QUERY: &str = "/api/v1/mail/contacts/query";
const COMPLETE: &str = "/api/v1/mail/contacts/complete";
const RECIPIENTS: &str = "/api/v1/mail/contacts/recipients";

fn card(version: &str, lines: &[&str]) -> Vec<u8> {
    let mut out = format!("BEGIN:VCARD\r\nVERSION:{version}\r\n");
    for l in lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("END:VCARD\r\n");
    out.into_bytes()
}

/// Ada's "Personal" book: Mira, Jonas, Lee (no email address), the list
/// "Design Team" (vCard 4 `KIND:group`: Mira, Lee, a plain address, a deleted
/// card and Mira again), and the list "Book Club" (Apple's vCard 3 form:
/// Jonas and Mira). A read-only "Shared" book holds the list "Elsewhere",
/// whose member is Mira's UID: never looked up in another book.
async fn ada_contacts() -> (FakeContacts, String) {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let personal = f.add_book("personal", "Personal");
    f.put_card(
        &personal,
        "mira.vcf",
        &card(
            "3.0",
            &[
                "UID:mira-1",
                "FN:Mira Okafor",
                "N:Okafor;Mira;;;",
                "EMAIL:mira@okafor.example",
            ],
        ),
    );
    f.put_card(
        &personal,
        "jonas.vcf",
        &card(
            "3.0",
            &[
                "UID:jonas-1",
                "FN:Jonas Berg",
                "N:Berg;Jonas;;;",
                "EMAIL:jonas@berg.example",
            ],
        ),
    );
    f.put_card(
        &personal,
        "lee.vcf",
        &card("3.0", &["UID:lee-1", "FN:Lee Park", "N:Park;Lee;;;"]),
    );
    f.put_card(
        &personal,
        "design.vcf",
        &card(
            "4.0",
            &[
                "UID:design-1",
                "KIND:group",
                "FN:Design Team",
                "MEMBER:urn:uuid:MIRA-1",
                "MEMBER:urn:uuid:lee-1",
                "MEMBER:mailto:studio@example.org",
                "MEMBER:urn:uuid:gone-1",
                "MEMBER:urn:uuid:mira-1",
            ],
        ),
    );
    f.put_card(
        &personal,
        "club.vcf",
        &card(
            "3.0",
            &[
                "UID:club-1",
                "FN:Book Club",
                "X-ADDRESSBOOKSERVER-KIND:group",
                "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:jonas-1",
                "X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:mira-1",
            ],
        ),
    );
    let shared = f.add_book("shared", "Shared");
    f.set_read_only(&shared);
    f.put_card(
        &shared,
        "elsewhere.vcf",
        &card(
            "4.0",
            &[
                "UID:elsewhere-1",
                "KIND:group",
                "FN:Elsewhere",
                "MEMBER:urn:uuid:mira-1",
            ],
        ),
    );
    (f, personal)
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

fn names(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_owned())
        .collect()
}

/// The id of the one card named `name`.
async fn id_of(c: &mut Client<'_>, name: &str) -> String {
    let page = c.post(QUERY, &json!({ "q": name })).await.json();
    let item = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == name)
        .unwrap_or_else(|| panic!("{name}: {page}"));
    item["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn lists_are_shown_opened_completed_and_turned_into_recipients() {
    let (contacts, _) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;

    // Lists sit among the people; Show picks people or lists.
    let all = c.post(QUERY, &json!({})).await.json();
    assert_eq!(all["total"], 6, "{all}");
    assert_eq!(
        names(&all),
        [
            "Book Club",
            "Design Team",
            "Elsewhere",
            "Jonas Berg",
            "Lee Park",
            "Mira Okafor"
        ]
    );
    let lists = c.post(QUERY, &json!({ "show": "lists" })).await.json();
    assert_eq!(names(&lists), ["Book Club", "Design Team", "Elsewhere"]);
    let design = &lists["items"][1];
    assert_eq!(design["list"], true, "{design}");
    // Duplicates are counted once; the missing card still counts as a member.
    assert_eq!(design["members"], 4, "{design}");
    assert_eq!(lists["items"][0]["members"], 2);
    let people = c.post(QUERY, &json!({ "show": "people" })).await.json();
    assert_eq!(names(&people), ["Jonas Berg", "Lee Park", "Mira Okafor"]);
    assert_eq!(people["items"][0]["list"], false);
    assert_eq!(people["items"][0]["members"], 0);
    // Search finds lists by name; a book's count includes its lists.
    let found = c
        .post(QUERY, &json!({ "q": "design", "show": "lists" }))
        .await
        .json();
    assert_eq!(names(&found), ["Design Team"]);
    let books = c.get("/api/v1/mail/address-books").await.json();
    let personal = books["accounts"][0]["books"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "Personal")
        .unwrap()
        .clone();
    assert_eq!(personal["contacts"], 5, "{personal}");
    // An unknown Show is refused.
    let r = c.post(QUERY, &json!({ "show": "groups" })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // A list's card: its members, looked up in its own book only.
    let design = id_of(&mut c, "Design Team").await;
    let mira = id_of(&mut c, "Mira Okafor").await;
    let lee = id_of(&mut c, "Lee Park").await;
    let view = c
        .get(&format!("/api/v1/mail/contacts/{design}"))
        .await
        .json();
    assert_eq!(view["summary"]["list"], true);
    // Changed with Edit List (`PUT /mail/lists/{listId}`), never the fields.
    assert_eq!(view["editable"], true);
    assert_eq!(view["notEditable"], Value::Null);
    assert!(view["fields"].is_null());
    assert_eq!(
        view["list"]["members"],
        json!([
            { "contactId": mira, "name": "Mira Okafor", "address": "mira@okafor.example",
              "key": "c:mira-1" },
            { "contactId": lee, "name": "Lee Park", "address": null, "key": "c:lee-1" },
            { "contactId": null, "name": "", "address": "studio@example.org",
              "key": "a:studio@example.org" },
        ]),
        "{view}"
    );
    assert_eq!(view["list"]["notFound"], 1);
    assert_eq!(view["list"]["nested"], 0);
    assert_eq!(view["list"]["more"], 0);
    let elsewhere = id_of(&mut c, "Elsewhere").await;
    let view = c
        .get(&format!("/api/v1/mail/contacts/{elsewhere}"))
        .await
        .json();
    assert_eq!(view["list"]["members"], json!([]), "{view}");
    assert_eq!(view["list"]["notFound"], 1);
    // A person has no members.
    let view = c.get(&format!("/api/v1/mail/contacts/{mira}")).await.json();
    assert!(view["list"].is_null(), "{view}");

    // Completion: a group of lists, by the start of a word of the name.
    let found = c.post(COMPLETE, &json!({ "q": "tea" })).await.json();
    assert_eq!(
        found["lists"],
        json!([{ "contactId": design, "name": "Design Team", "members": 4,
                 "bookName": "Personal" }]),
        "{found}"
    );
    let found = c.post(COMPLETE, &json!({ "q": "eam" })).await.json();
    assert_eq!(found["lists"], json!([]), "only word starts match");

    // Recipients: each person's first address, every member of each list,
    // each address once, in the order asked.
    let club = id_of(&mut c, "Book Club").await;
    let r = c
        .post(RECIPIENTS, &json!({ "ids": [design, club, lee, mira] }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r
        .headers
        .get("cache-control")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("no-store"));
    assert_eq!(
        r.json(),
        json!({
            "recipients": [
                { "name": "Mira Okafor", "address": "mira@okafor.example" },
                { "name": "", "address": "studio@example.org" },
                { "name": "Jonas Berg", "address": "jonas@berg.example" },
            ],
            "withoutAddress": 2,
            "notFound": 1,
            "nested": 0,
            "more": 0,
            "truncated": false,
        }),
        "{}",
        r.body
    );

    // Bad requests: nothing, too many, unknown fields, not JSON.
    let r = c.post(RECIPIENTS, &json!({ "ids": [] })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["code"], "required", "{}", r.body);
    let many: Vec<String> = (0..501).map(|_| mira.clone()).collect();
    let r = c.post(RECIPIENTS, &json!({ "ids": many })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.json()["fields"][0]["code"], "too_many", "{}", r.body);
    let r = c
        .post(RECIPIENTS, &json!({ "ids": [mira], "extra": true }))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    // An id that does not exist: not found, nothing else.
    let r = c
        .post(RECIPIENTS, &json!({ "ids": [mira, "987654321"] }))
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::NOT_FOUND, "not_found"),
        "{}",
        r.body
    );
}

/// The contact routes never change a list (Edit List does, see
/// `contacts_lists_write.rs`).
#[tokio::test]
async fn the_contact_routes_never_write_a_list() {
    let (contacts, personal_path) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;
    let design = id_of(&mut c, "Design Team").await;
    let mira = id_of(&mut c, "Mira Okafor").await;
    let view = c.get(&format!("/api/v1/mail/contacts/{mira}")).await.json();
    let books = c.get("/api/v1/mail/address-books").await.json();
    let personal = books["accounts"][0]["books"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "Personal")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = contacts.items(&personal_path);
    let writes = contacts.writes().len();

    // A change over a person's own valid body, aimed at the list.
    let r = c
        .put(
            &format!("/api/v1/mail/contacts/{design}"),
            &json!({ "revision": view["revision"], "base": view["fields"],
                     "fields": view["fields"] }),
        )
        .await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "mail_action_refused"),
        "{}",
        r.body
    );
    // Copying a list as a contact: refused (Copy List does it).
    let r = c
        .post(
            &format!("/api/v1/mail/contacts/{design}/copy"),
            &json!({ "bookId": personal }),
        )
        .await;
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);

    assert_eq!(contacts.writes().len(), writes);
    assert_eq!(contacts.items(&personal_path), before);
    let deleted = c.get("/api/v1/mail/contacts/deleted").await.json();
    assert_eq!(deleted["items"], json!([]));
}

/// A list made in SOGo's web interface (`BEGIN:VLIST`, members by file
/// name) is a list like the others; turning lists into recipients has a
/// rate window of its own, apart from the contacts reads.
#[tokio::test]
async fn sogo_lists_are_lists_and_recipients_have_their_own_window() {
    let (contacts, personal_path) = ada_contacts().await;
    contacts.put_card(
        &personal_path,
        "board.vlf",
        b"BEGIN:VLIST\r\nUID:B1.vlf\r\nVERSION:1.0\r\nPRODID:-//Inverse inc.//SOGo 5.5.1//EN\r\nFN:Board\r\nCARD;EMAIL=mira@okafor.example;FN=Mira:mira.vcf\r\nCARD;EMAIL=old@example.org;FN=Gone Person:gone.vcf\r\nCARD;EMAIL=x@example.org;FN=Design Team:design.vcf\r\nEND:VLIST\r\n",
    );
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_contacts_recipients.max = 2;
    let (_fakes, s) = mailfake::start_full(
        wemailit_core::testing::FakeSmtpOptions::default(),
        Some(&contacts),
        |o| o,
        move |b| b.throttle(&policies),
    )
    .await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;
    let lists = c.post(QUERY, &json!({ "show": "lists" })).await.json();
    assert_eq!(
        names(&lists),
        ["Board", "Book Club", "Design Team", "Elsewhere"],
        "{lists}"
    );
    let board = id_of(&mut c, "Board").await;
    let mira = id_of(&mut c, "Mira Okafor").await;
    let view = c
        .get(&format!("/api/v1/mail/contacts/{board}"))
        .await
        .json();
    assert_eq!(view["editable"], true, "{view}");
    assert_eq!(view["unreadable"], Value::Null, "{view}");
    assert!(view["card"].is_object(), "{view}");
    assert_eq!(
        view["list"],
        json!({
            "members": [
                { "contactId": mira, "name": "Mira Okafor", "address": "mira@okafor.example",
                  "key": "f:mira.vcf" },
                { "contactId": null, "name": "Gone Person", "address": "old@example.org",
                  "key": "f:gone.vcf" },
            ],
            "notFound": 0,
            "nested": 1,
            "more": 0,
        }),
        "{view}"
    );
    let r = c.post(RECIPIENTS, &json!({ "ids": [board] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["nested"], 1, "{}", r.body);
    assert_eq!(r.json()["recipients"].as_array().unwrap().len(), 2);
    let r = c.post(RECIPIENTS, &json!({ "ids": [mira] })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c.post(RECIPIENTS, &json!({ "ids": [mira] })).await;
    assert_eq!(
        (r.status, r.code().as_str()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        "{}",
        r.body
    );
    // The contacts reads are not used up by it.
    let r = c.post(QUERY, &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn another_persons_lists_are_not_found() {
    let (contacts, _) = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut a, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut a, &account).await;
    let design = id_of(&mut a, "Design Team").await;
    let (mut b, _) = mailbox_user(&s, BEA, BEA_PASSWORD).await;

    let foreign = b.post(RECIPIENTS, &json!({ "ids": [design] })).await;
    let absent = b.post(RECIPIENTS, &json!({ "ids": ["987654321"] })).await;
    let bad = b.post(RECIPIENTS, &json!({ "ids": ["abc"] })).await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, absent.body);
    assert_eq!(foreign.body, bad.body);
    let lists = b.post(QUERY, &json!({ "show": "lists" })).await.json();
    assert_eq!(lists["total"], 0, "{lists}");
    let found = b.post(COMPLETE, &json!({ "q": "design" })).await.json();
    assert_eq!(found["lists"], json!([]));
}
