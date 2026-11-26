//! Contacts, round one (`/api/v1/mail/address-books`, `/mail/contacts/...`
//! and the contacts sync of an account), against the engine's fake IMAP and
//! SMTP servers and its fake contacts (CardDAV) server, all on 127.0.0.1
//! (nothing reaches the internet). The engine is told the fake contacts
//! service's port through the test-only `TestHooks::with_dav_port`; the
//! connect policy is the production one (DAV only on the account's own mail
//! host).

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::background::{Attempt, BackgroundHost};
use wemailit_core::testing::{FakeContacts, FakeSmtpOptions};
use wemailit_server::background::{Key, ServerHost, ACTIVE_WINDOW_SECONDS};

const QUERY: &str = "/api/v1/mail/contacts/query";
const COMPLETE: &str = "/api/v1/mail/contacts/complete";
const SENDERS: &str = "/api/v1/mail/contacts/senders";
const FORGET: &str = "/api/v1/mail/contacts/recent/forget";
const BOOKS: &str = "/api/v1/mail/address-books";

/// A 1×1 PNG.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn card(lines: &[&str]) -> Vec<u8> {
    let mut out = String::from("BEGIN:VCARD\r\nVERSION:3.0\r\n");
    for l in lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("END:VCARD\r\n");
    out.into_bytes()
}

/// Ada's contacts service: "Personal" (Mira, with a photo; Jonas; Zoë) and a
/// read-only "Team" (Ana).
async fn ada_contacts() -> FakeContacts {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    let personal = f.add_book("personal", "Personal");
    f.put_card(
        &personal,
        "mira.vcf",
        &card(&[
            "FN:Mira Okafor",
            "N:Okafor;Mira;;;",
            "ORG:Okafor Design",
            "TITLE:Designer",
            "EMAIL;TYPE=WORK:mira@okafor.example",
            "EMAIL;TYPE=HOME:mira.home@example.net",
            "TEL;TYPE=CELL:+44 20 7946 0958",
            "URL:https://okafor.example/",
            "URL:javascript:alert(1)",
            &format!("PHOTO;ENCODING=b;TYPE=PNG:{PNG}"),
            "X-SOMETHING-ELSE:kept",
        ]),
    );
    f.put_card(
        &personal,
        "jonas.vcf",
        &card(&[
            "FN:Jonas Berg",
            "N:Berg;Jonas;;;",
            "EMAIL:jonas@berg.example",
        ]),
    );
    f.put_card(
        &personal,
        "zoe.vcf",
        &card(&["FN:Zoë Adler", "N:Adler;Zoë;;;", "EMAIL:zoe@adler.example"]),
    );
    let team = f.add_book("team", "Team");
    f.set_read_only(&team);
    f.put_card(
        &team,
        "ana.vcf",
        &card(&["FN:Ana Lima", "N:Lima;Ana;;;", "EMAIL:ana@lima.example"]),
    );
    f
}

async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> (Client<'a>, String) {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let id = accounts[0]["id"].as_str().unwrap().to_owned();
    (c, id)
}

fn sync_path(account: &str) -> String {
    format!("/api/v1/mail/accounts/{account}/contacts/sync")
}

/// Starts a contacts sync and waits for it to end; returns its last state.
async fn sync(c: &mut Client<'_>, account: &str) -> Value {
    let r = c.send(Method::POST, &sync_path(account), None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for _ in 0..200 {
        let state = c.get(&sync_path(account)).await.json();
        if state["state"] == "finished" {
            return state;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the contacts sync did not end");
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn contacts_are_synced_listed_searched_and_read() {
    let contacts = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;

    // Before the first sync: no books, idle.
    let books = c.get(BOOKS).await.json();
    assert_eq!(books["accounts"][0]["books"], json!([]));
    assert_eq!(books["accounts"][0]["sync"]["state"], "idle");
    assert!(books["accounts"][0]["sync"]["lastSyncedAt"].is_null());
    assert_eq!(books["accounts"][0]["sync"]["running"], false);

    let state = sync(&mut c, &account).await;
    assert_eq!(state["outcome"], "synced", "{state}");
    assert_eq!(state["complete"], true);
    assert_eq!(state["contacts"], 4);
    // When the contacts were last synced, without starting a sync.
    assert_eq!(
        (state["running"].clone(), state["background"].clone()),
        (json!(false), json!(false))
    );
    let synced_at = state["lastSyncedAt"].as_i64().expect("lastSyncedAt");
    let status = c.get(&sync_path(&account)).await.json();
    assert_eq!(status["lastSyncedAt"], synced_at);

    let books = c.get(BOOKS).await;
    assert_eq!(books.status, StatusCode::OK);
    assert!(books
        .headers
        .get("cache-control")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("no-store"));
    let books = books.json();
    let list = books["accounts"][0]["books"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{books}");
    let personal = list.iter().find(|b| b["name"] == "Personal").unwrap();
    let team = list.iter().find(|b| b["name"] == "Team").unwrap();
    assert_eq!(personal["contacts"], 3);
    assert_eq!(personal["readOnly"], false);
    assert_eq!(team["readOnly"], true);
    // The account's own book is told from its address (`.../personal/`).
    assert_eq!(personal["personal"], true);
    assert_eq!(team["personal"], false);

    // Everything, by first name; then by last name.
    let page = c.post(QUERY, &json!({})).await.json();
    assert_eq!(page["total"], 4, "{page}");
    let names: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["Ana Lima", "Jonas Berg", "Mira Okafor", "Zoë Adler"]
    );
    let page = c.post(QUERY, &json!({ "sort": "last_name" })).await.json();
    let listed: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["listedName"].as_str().unwrap())
        .collect();
    assert_eq!(
        listed,
        ["Adler, Zoë", "Berg, Jonas", "Lima, Ana", "Okafor, Mira"]
    );
    assert_eq!(page["items"][0]["letter"], "A");

    // Search: word starts of name, address and company; accents ignored.
    for (q, expect) in [
        ("mir", "Mira Okafor"),
        ("okafor des", "Mira Okafor"),
        ("zoe", "Zoë Adler"),
        ("berg.example", "Jonas Berg"),
    ] {
        let page = c.post(QUERY, &json!({ "q": q })).await.json();
        assert_eq!(page["total"], 1, "{q}: {page}");
        assert_eq!(page["items"][0]["name"], expect, "{q}");
    }
    assert_eq!(
        c.post(QUERY, &json!({ "q": "ira" })).await.json()["total"],
        0,
        "only word starts match"
    );
    // One book; paging.
    let page = c
        .post(QUERY, &json!({ "bookId": team["id"], "limit": 1 }))
        .await
        .json();
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["readOnly"], true);
    let page = c
        .post(QUERY, &json!({ "offset": 3, "limit": 2 }))
        .await
        .json();
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        (page["offset"].clone(), page["limit"].clone()),
        (json!(3), json!(2))
    );

    // One contact: the card as read, the photo embedded, unsafe links left out.
    let mira = c.post(QUERY, &json!({ "q": "mira" })).await.json()["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = c.get(&format!("/api/v1/mail/contacts/{mira}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.headers.get("x-content-type-options").unwrap(), "nosniff");
    let view = r.json();
    assert_eq!(view["bookName"], "Personal");
    let card = &view["card"];
    assert_eq!(card["company"], "Okafor Design");
    assert_eq!(card["title"], "Designer");
    assert_eq!(card["emails"][0]["address"], "mira@okafor.example");
    assert_eq!(card["emails"][0]["label"]["kind"], "work");
    assert_eq!(card["phones"][0]["dial"], "+442079460958");
    assert_eq!(card["websites"], json!(["https://okafor.example/"]));
    assert!(card["photo"]
        .as_str()
        .unwrap()
        .starts_with("data:image/png;base64,"));
    // The X- field and the javascript: URL (kept on the server, not shown).
    assert_eq!(card["unknownCount"], 2);
    // Listed by property name only, never with their values.
    assert_eq!(card["unknown"], json!(["URL", "X-SOMETHING-ELSE"]));
    assert!(view["unreadable"].is_null());
}

#[tokio::test]
async fn the_sync_states_are_reported() {
    // None found.
    let contacts = FakeContacts::start(ADA, ADA_PASSWORD).await;
    contacts.hide_service();
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let state = sync(&mut c, &account).await;
    assert_eq!(state["outcome"], "none_found", "{state}");
    let tried = state["tried"].as_array().unwrap();
    assert_ne!(tried.as_slice(), &[] as &[serde_json::Value]);
    for t in tried {
        let url = t["url"].as_str().unwrap();
        assert!(url.starts_with("https://127.0.0.1"), "{url}");
        assert!(!url.contains(ADA_PASSWORD));
    }

    // Sign-in refused (an app password without contacts access, say): the
    // stored mailbox password is kept and mail still opens.
    let contacts = FakeContacts::start(ADA, "another password").await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let state = sync(&mut c, &account).await;
    assert_eq!(state["outcome"], "sign_in_refused", "{state}");
    assert!(!state.to_string().contains(ADA_PASSWORD));
    let r = c
        .send(
            Method::POST,
            &format!("/api/v1/mail/accounts/{account}/sync"),
            None,
            &[],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Unreachable: nothing listens on the contacts port.
    let (_fakes, s) = mailfake::start_sending().await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let state = sync(&mut c, &account).await;
    assert_eq!(state["outcome"], "unavailable", "{state}");
    assert_eq!(state["reason"], "unreachable");
}

#[tokio::test]
async fn nothing_of_one_persons_contacts_reaches_another() {
    let contacts = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut a, a_account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (mut b, b_account) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    assert_eq!(sync(&mut a, &a_account).await["outcome"], "synced");
    // Ada writes to someone: a Recently Written To of hers.
    let r = a
        .post(
            &format!("/api/v1/mail/accounts/{a_account}/send"),
            &json!({ "idempotencyKey": "contacts-1", "to": [{ "address": "quinn@private.example" }],
                     "subject": "Hello", "text": "Hello." }),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.body);

    let books = a.get(BOOKS).await.json();
    let book = books["accounts"][0]["books"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let contact = a.post(QUERY, &json!({})).await.json()["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Bea sees none of it.
    let books = b.get(BOOKS).await.json();
    assert_eq!(books["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(books["accounts"][0]["accountId"], b_account.as_str());
    assert_eq!(books["accounts"][0]["books"], json!([]));
    let page = b.post(QUERY, &json!({})).await.json();
    assert_eq!(page["total"], 0, "{page}");
    for q in ["mira", "quinn", "ana"] {
        let found = b.post(COMPLETE, &json!({ "q": q })).await.json();
        assert_eq!(
            found,
            json!({ "contacts": [], "lists": [], "recent": [] }),
            "{q}"
        );
    }
    let checked = b
        .post(
            SENDERS,
            &json!({ "senders": [{ "address": "mira@okafor.example", "name": "Mira Okafor" }] }),
        )
        .await
        .json();
    assert!(checked["senders"][0]["saved"].is_null());
    assert!(checked["senders"][0]["nameClash"].is_null());
    // Forgetting all of Bea's leaves Ada's.
    assert_eq!(
        b.post(FORGET, &json!({ "all": true })).await.json()["forgotten"],
        0
    );

    // Ada's ids are "not found" for Bea, exactly like ids that do not exist.
    let foreign = b.get(&format!("/api/v1/mail/contacts/{contact}")).await;
    let absent = b.get("/api/v1/mail/contacts/987654321").await;
    let bad = b.get("/api/v1/mail/contacts/abc").await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    assert_eq!(foreign.body, absent.body);
    assert_eq!(foreign.body, bad.body);
    for body in [json!({ "bookId": book }), json!({ "accountId": a_account })] {
        let foreign = b.post(QUERY, &body).await;
        let key = body.as_object().unwrap().keys().next().unwrap().clone();
        let absent = b.post(QUERY, &json!({ key.clone(): "987654321" })).await;
        let bad = b.post(QUERY, &json!({ key: "abc" })).await;
        assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
        assert_eq!(foreign.body, absent.body);
        assert_eq!(foreign.body, bad.body);
    }
    for (method, path) in [
        (Method::POST, sync_path(&a_account)),
        (Method::GET, sync_path(&a_account)),
    ] {
        let r = b.send(method, &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    }

    // Ada still has all of it.
    let found = recorded(&mut a, "quinn").await;
    assert_eq!(
        found["recent"][0]["address"], "quinn@private.example",
        "{found}"
    );
}

#[tokio::test]
async fn completion_offers_contacts_and_recently_written_to() {
    let contacts = ada_contacts().await;
    let (fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;

    // Each address of a contact is its own suggestion.
    let found = c.post(COMPLETE, &json!({ "q": "mira" })).await.json();
    let addresses: Vec<&str> = found["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["address"].as_str().unwrap())
        .collect();
    assert_eq!(addresses.len(), 2, "{found}");
    assert!(addresses.contains(&"mira@okafor.example"));
    assert_eq!(found["recent"], json!([]));
    // Nothing typed: nothing suggested.
    assert_eq!(
        c.post(COMPLETE, &json!({ "q": "  " })).await.json(),
        json!({ "contacts": [], "lists": [], "recent": [] })
    );

    // Only addresses a message was accepted for are recorded.
    let r = c
        .post(
            &format!("/api/v1/mail/accounts/{account}/send"),
            &json!({ "idempotencyKey": "k1",
                "to": [{ "address": "quinn@private.example", "name": "Quinn" }],
                "cc": [{ "address": "jonas@berg.example" }],
                "subject": "Hello", "text": "Hello." }),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 1);
    let found = recorded(&mut c, "qu").await;
    assert_eq!(found["recent"][0]["address"], "quinn@private.example");
    assert_eq!(found["recent"][0]["name"], "Quinn");
    // A contact's address is offered as the contact, with when it was written to.
    let found = recorded(&mut c, "jonas").await;
    assert_eq!(found["recent"], json!([]));
    assert!(found["contacts"][0]["lastSentAt"].is_i64(), "{found}");

    // Forget one; then all.
    let r = c
        .post(FORGET, &json!({ "address": "QUINN@private.example" }))
        .await;
    assert_eq!(r.json()["forgotten"], 1, "{}", r.body);
    assert_eq!(
        c.post(COMPLETE, &json!({ "q": "qu" })).await.json()["recent"],
        json!([])
    );
    let r = c.post(FORGET, &json!({ "all": true })).await;
    assert_eq!(r.status, StatusCode::OK);
    // Contacts are not changed.
    assert_eq!(c.post(QUERY, &json!({})).await.json()["total"], 4);
}

#[tokio::test]
async fn the_sender_check_finds_saved_names_and_look_alikes() {
    let contacts = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    sync(&mut c, &account).await;

    let r = c
        .post(
            SENDERS,
            &json!({ "senders": [
                { "address": "MIRA@okafor.example", "name": "M." },
                { "address": "mira@okafor-billing.example", "name": " mira  OKÁFOR " },
                { "address": "someone@else.example", "name": "Someone" },
                { "address": "ana@lima.example" },
            ] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let list = r.json()["senders"].clone();
    assert_eq!(list[0]["saved"]["name"], "Mira Okafor");
    assert_eq!(list[0]["saved"]["bookName"], "Personal");
    assert_eq!(list[0]["saved"]["readOnly"], false);
    assert!(list[0]["nameClash"].is_null());
    assert!(list[1]["saved"].is_null());
    assert_eq!(list[1]["nameClash"]["name"], "Mira Okafor");
    let saved: Vec<&str> = list[1]["nameClash"]["addresses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(saved.contains(&"mira@okafor.example"), "{saved:?}");
    assert!(list[2]["saved"].is_null() && list[2]["nameClash"].is_null());
    assert_eq!(list[3]["saved"]["bookName"], "Team");
    assert_eq!(list[3]["saved"]["readOnly"], true, "a shared book: said so");

    // Passive when asked: the header is accepted on this POST.
    let r = c
        .send(
            Method::POST,
            SENDERS,
            Some(&json!({ "senders": [] })),
            &[("x-passive-request", "1")],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn requests_are_validated_and_need_the_csrf_token() {
    let contacts = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, _) = mailbox_user(&s, ADA, ADA_PASSWORD).await;

    let long = "a".repeat(201);
    let words = "a ".repeat(11);
    for (path, body, field) in [
        (QUERY, json!({ "q": long }), "q"),
        (QUERY, json!({ "q": words }), "q"),
        (QUERY, json!({ "limit": 0 }), "limit"),
        (QUERY, json!({ "limit": 501 }), "limit"),
        (COMPLETE, json!({ "q": long }), "q"),
        (COMPLETE, json!({ "q": "a", "limit": 11 }), "limit"),
        (FORGET, json!({}), "address"),
        (
            FORGET,
            json!({ "address": "a@b.example", "all": true }),
            "address",
        ),
        (FORGET, json!({ "address": " " }), "address"),
    ] {
        let r = c.post(path, &body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path} {body}: {}",
            r.body
        );
        assert!(
            r.field_errors().iter().any(|f| f == field),
            "{path} {body}: {}",
            r.body
        );
        // The values sent are never echoed.
        assert!(!r.body.contains("aaaaaaaaaa"), "{}", r.body);
    }
    let many: Vec<Value> = (0..201)
        .map(|i| json!({ "address": format!("p{i}@example.org") }))
        .collect();
    let r = c.post(SENDERS, &json!({ "senders": many })).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = c
        .post(
            SENDERS,
            &json!({ "senders": [{ "address": "x".repeat(321) }] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    // Unknown fields, arrays and other types are refused.
    for body in [
        json!({ "q": "a", "extra": 1 }),
        json!([]),
        json!({ "q": 5 }),
    ] {
        let r = c.post(COMPLETE, &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {}", r.body);
    }
    // Not JSON.
    let r = c
        .send(Method::POST, QUERY, None, &[("content-type", "text/plain")])
        .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", r.body);

    // Without the CSRF token, every contacts POST is refused.
    let token = c.csrf.take();
    for path in [QUERY, COMPLETE, SENDERS, FORGET] {
        let r = c.post(path, &json!({})).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}: {}", r.body);
        assert_eq!(r.code(), "csrf_rejected");
    }
    c.csrf = token;
}

#[tokio::test]
async fn contacts_requests_are_rate_limited_per_person() {
    let contacts = ada_contacts().await;
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_contacts.max = 3;
    policies.mail_contacts_complete.max = 2;
    policies.mail_contacts_sync.max = 1;
    let (_fakes, s) = mailfake::start_full(
        FakeSmtpOptions::default(),
        Some(&contacts),
        |o| o,
        move |b| b.throttle(&policies),
    )
    .await;
    let (mut a, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (mut b, _) = mailbox_user(&s, BEA, BEA_PASSWORD).await;

    for _ in 0..3 {
        assert_eq!(a.post(QUERY, &json!({})).await.status, StatusCode::OK);
    }
    // Every request counts, also one for an id that does not exist.
    let r = a.get("/api/v1/mail/contacts/987654321").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(r.code(), "rate_limited");
    assert_eq!(a.get(BOOKS).await.status, StatusCode::TOO_MANY_REQUESTS);

    for _ in 0..2 {
        assert_eq!(
            a.post(COMPLETE, &json!({ "q": "m" })).await.status,
            StatusCode::OK
        );
    }
    assert_eq!(
        a.post(COMPLETE, &json!({ "q": "m" })).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );

    let path = sync_path(&account);
    assert_eq!(
        a.send(Method::POST, &path, None, &[]).await.status,
        StatusCode::OK
    );
    assert_eq!(
        a.send(Method::POST, &path, None, &[]).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );

    // Bea has her own budget.
    assert_eq!(b.post(QUERY, &json!({})).await.status, StatusCode::OK);
    assert_eq!(
        b.post(COMPLETE, &json!({ "q": "m" })).await.status,
        StatusCode::OK
    );
}

/// Completion of `q`, asked again until a recorded send shows (Recently
/// Written To is recorded in a task of its own after the send answers, so
/// the send is never held up by it): a recent address, or a contact with
/// when it was written to. At most 5 seconds.
async fn recorded(c: &mut Client<'_>, q: &str) -> Value {
    for _ in 0..100 {
        let found = c.post(COMPLETE, &json!({ "q": q })).await.json();
        let recent = found["recent"].as_array().is_some_and(|r| !r.is_empty());
        if recent || found["contacts"][0]["lastSentAt"].is_i64() {
            return found;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("nothing recorded for {q}");
}

/// Recently Written To holds only recipients the SMTP server accepted: not
/// one it refused in a send that went out to others, and nothing of a send
/// that failed.
#[tokio::test]
async fn refused_recipients_and_failed_sends_are_not_recorded() {
    let contacts = ada_contacts().await;
    let smtp = FakeSmtpOptions {
        reject: vec![
            (
                "nobody@refused.example".to_owned(),
                "550 5.1.1 No such user".to_owned(),
            ),
            (
                "alsonobody@refused.example".to_owned(),
                "550 5.1.1 No such user".to_owned(),
            ),
        ],
        ..FakeSmtpOptions::default()
    };
    let (fakes, s) = mailfake::start_full(smtp, Some(&contacts), |o| o, |b| b).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let send = format!("/api/v1/mail/accounts/{account}/send");

    // Every recipient refused: the send fails, nothing is recorded.
    let r = c
        .post(
            &send,
            &json!({ "idempotencyKey": "refused-all",
                "to": [{ "address": "alsonobody@refused.example", "name": "Also Nobody" }],
                "subject": "Hello", "text": "Hello." }),
        )
        .await;
    assert!(!r.status.is_success(), "{}", r.body);

    // One refused, one accepted: only the accepted one is recorded.
    let r = c
        .post(
            &send,
            &json!({ "idempotencyKey": "refused-one",
                "to": [{ "address": "nobody@refused.example", "name": "Nobody" },
                       { "address": "quinn@private.example", "name": "Quinn" }],
                "subject": "Hello", "text": "Hello." }),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.body);
    assert_eq!(fakes.smtp.messages().len(), 1);
    let found = recorded(&mut c, "quinn").await;
    assert_eq!(found["recent"][0]["address"], "quinn@private.example");
    // Recorded together with Quinn: by now Nobody would be there too.
    for q in ["nobody", "alsonobody", "refused"] {
        let found = c.post(COMPLETE, &json!({ "q": q })).await.json();
        assert_eq!(found["recent"], json!([]), "{q}: {found}");
    }
}

/// Background sync runs each account's contacts sync after its mail sync
/// (when due), so the window learns when contacts were last synced without
/// starting a sync; a mail host without contacts is not asked again within
/// the hour.
#[tokio::test]
async fn background_sync_also_syncs_contacts_after_mail() {
    let contacts = ada_contacts().await;
    let (_fakes, s) = mailfake::start_with_contacts(&contacts).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (host, key) = background(&s).await;
    assert_eq!(host.sync(key).await, Attempt::Synced);
    let status = c.get(&sync_path(&account)).await.json();
    assert_eq!(status["state"], "finished", "{status}");
    assert_eq!(status["outcome"], "synced");
    assert!(status["lastSyncedAt"].is_i64(), "{status}");
    assert_eq!(status["running"], false);
    assert_eq!(c.post(QUERY, &json!({})).await.json()["total"], 4);
    // Not again within its interval: the contacts service is not asked.
    let asked = contacts.requests();
    assert_eq!(host.sync(key).await, Attempt::Synced);
    assert_eq!(contacts.requests(), asked);

    // A mail host without contacts: asked once, not again within the hour.
    let none = FakeContacts::start(ADA, ADA_PASSWORD).await;
    none.hide_service();
    let (_fakes, s) = mailfake::start_with_contacts(&none).await;
    let (mut c, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (host, key) = background(&s).await;
    assert_eq!(host.sync(key).await, Attempt::Synced);
    let status = c.get(&sync_path(&account)).await.json();
    assert_eq!(status["outcome"], "none_found", "{status}");
    let asked = none.requests();
    assert!(asked > 0);
    // Past the 15-minute interval, within the hour (and the 30-minute active
    // window).
    s.clock.advance(20 * 60);
    assert_eq!(host.sync(key).await, Attempt::Synced);
    assert_eq!(none.requests(), asked, "not asked again within the hour");
}

/// Background sync's host for `s` and the key of its only account.
async fn background(s: &TestServer) -> (ServerHost, Key) {
    let host = ServerHost::new(s.state.clone(), ACTIVE_WINDOW_SECONDS);
    let list = host.candidates().await.unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    let key = list[0].key;
    (host, key)
}
