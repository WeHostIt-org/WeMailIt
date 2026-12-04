//! The Scheduling Assistant's busy times (`POST
//! /api/v1/mail/calendars/{calendarId}/free-busy`), against the engine's fake
//! IMAP and SMTP servers and its fake DAV server (`SOGo`-shaped, with a
//! CalDAV schedule outbox), all on 127.0.0.1 (nothing reaches the internet).
//! Another person's calendar ids are covered by `tests/mail.rs` and
//! `tests/mail_security.rs` (the route sweeps).

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, TestServer};
use serde_json::{json, Value};
use wemailit_core::testing::{FakeContacts, FakeSmtpOptions};

const CALENDARS: &str = "/api/v1/mail/calendars";
/// 6 January 2025, 00:00 UTC, and a day later.
const FROM: i64 = 1_736_121_600;
const TO: i64 = 1_736_208_000;

/// Ada's calendar service, with busy times for Ada and for Lee (on Ada's mail
/// server), Lee's with a title, place and notes the service should never
/// have sent.
async fn ada_service() -> FakeContacts {
    let f = FakeContacts::start(ADA, ADA_PASSWORD).await;
    f.add_calendar("work", "Work", None);
    f.set_free_busy(ADA, "FREEBUSY:20250106T090000Z/20250106T100000Z\r\n");
    f.set_free_busy(
        "lee@example.com",
        "SUMMARY:Secret Board Meeting\r\nLOCATION:Room 42\r\n\
         DESCRIPTION:Private notes\r\n\
         FREEBUSY;FBTYPE=BUSY:20250106T130000Z/20250106T143000Z\r\n\
         FREEBUSY;FBTYPE=BUSY-TENTATIVE:20250106T150000Z/PT1H\r\n\
         FREEBUSY;FBTYPE=BUSY-UNAVAILABLE:20250106T170000Z/20250106T190000Z\r\n",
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

/// Syncs the account's calendars; returns its first calendar's id.
async fn calendar_of(c: &mut Client<'_>, account: &str) -> String {
    let path = format!("/api/v1/mail/accounts/{account}/calendars/sync");
    let r = c.send(Method::POST, &path, None, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for _ in 0..200 {
        if c.get(&path).await.json()["state"] == "finished" {
            let list = c.get(CALENDARS).await.json();
            return list["accounts"][0]["calendars"][0]["id"]
                .as_str()
                .unwrap_or_else(|| panic!("a calendar: {list}"))
                .to_owned();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the calendar sync did not end");
}

fn path(calendar: &str) -> String {
    format!("/api/v1/mail/calendars/{calendar}/free-busy")
}

fn question(people: &[&str]) -> Value {
    json!({ "people": people, "from": FROM, "to": TO })
}

#[tokio::test]
async fn busy_times_come_back_and_nothing_else() {
    let service = ada_service().await;
    let (_fakes, s) = mailfake::start_with_contacts(&service).await;
    let (mut a, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let calendar = calendar_of(&mut a, &account).await;

    let r = a
        .post(
            &path(&calendar),
            &question(&["Lee@Example.com", "out@elsewhere.net", "kim@example.com"]),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Never the title, place or notes of anyone's events.
    for secret in ["Secret", "Room 42", "Private", "SUMMARY", "LOCATION"] {
        assert!(!r.body.contains(secret), "{secret}: {}", r.body);
    }
    let found = r.json();
    assert_eq!(found["outcome"], "answered", "{found}");
    assert_eq!(
        (found["from"].as_i64(), found["to"].as_i64()),
        (Some(FROM), Some(TO))
    );
    let people = found["people"].as_array().unwrap();
    assert_eq!(people.len(), 4, "{found}");
    // Your own row first.
    assert_eq!(people[0]["address"], ADA);
    assert_eq!(people[0]["you"], true);
    assert_eq!(people[0]["state"], "known");
    assert_eq!(
        people[0]["busy"],
        json!([{ "start": FROM + 9 * 3600, "end": FROM + 10 * 3600, "kind": "busy" }])
    );
    assert_eq!(people[1]["address"], "Lee@Example.com");
    assert_eq!(people[1]["state"], "known");
    assert_eq!(
        people[1]["busy"],
        json!([
            { "start": FROM + 13 * 3600, "end": FROM + 14 * 3600 + 1800, "kind": "busy" },
            { "start": FROM + 15 * 3600, "end": FROM + 16 * 3600, "kind": "tentative" },
            { "start": FROM + 17 * 3600, "end": FROM + 19 * 3600, "kind": "away" },
        ])
    );
    // Not on Ada's mail server: never asked.
    assert_eq!(people[2]["state"], "outside");
    assert_eq!(people[2]["busy"], json!([]));
    // Asked, but the service knows no such person.
    assert_eq!(people[3]["state"], "not_known");
    // One question, through Ada's account, naming no one outside.
    let asked = service.free_busy_questions();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        asked[0].contains(&format!("ORGANIZER:mailto:{ADA}")),
        "{}",
        asked[0]
    );
    assert!(!asked[0].contains("elsewhere"), "{}", asked[0]);

    // Bea cannot ask through Ada's calendar (and has none of her own here).
    let (mut b, _) = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let r = b.post(&path(&calendar), &question(&[ADA])).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(service.free_busy_questions().len(), 1);
}

#[tokio::test]
async fn a_service_without_busy_times_says_so() {
    let service = ada_service().await;
    let (_fakes, s) = mailfake::start_with_contacts(&service).await;
    let (mut a, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let calendar = calendar_of(&mut a, &account).await;

    service.offer_free_busy(false);
    let r = a
        .post(&path(&calendar), &question(&["lee@example.com"]))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let found = r.json();
    assert_eq!(found["outcome"], "not_offered", "{found}");
    assert!(found["people"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["state"] == "not_known" && p["busy"] == json!([])));

    service.offer_free_busy(true);
    service.refuse_free_busy(Some(403));
    let r = a
        .post(&path(&calendar), &question(&["lee@example.com"]))
        .await;
    assert_eq!(r.json()["outcome"], "not_offered", "{}", r.body);
    service.refuse_free_busy(Some(500));
    let r = a
        .post(&path(&calendar), &question(&["lee@example.com"]))
        .await;
    assert_eq!(r.json()["outcome"], "unavailable", "{}", r.body);
}

#[tokio::test]
async fn a_bad_question_is_refused_with_its_field() {
    let service = ada_service().await;
    let (_fakes, s) = mailfake::start_with_contacts(&service).await;
    let (mut a, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let calendar = calendar_of(&mut a, &account).await;

    // At most 30 people a question (31 is refused).
    let many: Vec<String> = (0..31).map(|i| format!("p{i}@example.com")).collect();
    for (body, field, code) in [
        (json!({ "from": FROM, "to": TO }), "people", "required"),
        (
            json!({ "people": many, "from": FROM, "to": TO }),
            "people",
            "too_many",
        ),
        (
            json!({ "people": ["not an address"], "from": FROM, "to": TO }),
            "people",
            "invalid_address",
        ),
        (json!({ "people": [], "to": TO }), "from", "required"),
        (json!({ "people": [], "from": FROM }), "to", "required"),
        (
            json!({ "people": [], "from": TO, "to": FROM }),
            "to",
            "invalid",
        ),
        (
            json!({ "people": [], "from": FROM, "to": FROM + 15 * 86_400 }),
            "to",
            "too_long",
        ),
    ] {
        let r = a.post(&path(&calendar), &body).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body}: {}",
            r.body
        );
        assert_eq!(r.code(), "validation_failed");
        assert_eq!(r.json()["fields"][0]["field"], field, "{body}: {}", r.body);
        assert_eq!(r.json()["fields"][0]["code"], code, "{body}: {}", r.body);
    }
    let r = a
        .post(
            &path(&calendar),
            &json!({ "people": [], "from": FROM, "to": TO, "titles": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    // Nothing was asked of the service.
    assert_eq!(service.free_busy_questions().len(), 0);
    // Thirty is still a question, and an address beyond ASCII is asked
    // without failing.
    let mut thirty: Vec<String> = (0..29).map(|i| format!("p{i}@example.com")).collect();
    thirty.push("почта@example.com".to_owned());
    let r = a
        .post(
            &path(&calendar),
            &json!({ "people": thirty, "from": FROM, "to": TO }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["people"][30]["address"], "почта@example.com");
}

#[tokio::test]
async fn busy_time_questions_are_rate_limited() {
    let service = ada_service().await;
    let mut policies = wemailit_server::throttle::Policies::default();
    policies.mail_calendar_free_busy.max = 2;
    let (_fakes, s) = mailfake::start_full(
        FakeSmtpOptions::default(),
        Some(&service),
        |o| o,
        move |b| b.throttle(&policies),
    )
    .await;
    let (mut a, account) = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let calendar = calendar_of(&mut a, &account).await;
    for _ in 0..2 {
        let r = a.post(&path(&calendar), &question(&[])).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    // Counted first: also for a calendar that does not exist.
    for target in [calendar.as_str(), "987654321"] {
        let r = a.post(&path(target), &question(&[])).await;
        assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
        assert_eq!(r.code(), "rate_limited");
    }
    assert_eq!(service.free_busy_questions().len(), 2);
}
