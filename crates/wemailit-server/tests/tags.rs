//! Tags on mail (design/mockups/tags.html) against the engine's fake IMAP
//! server over TLS (see `common/mailfake.rs`): the person's list, tagging
//! messages by tag id, Undo's earlier state, a folder that keeps no new
//! keywords, Found In Your Mail and the five common tags. The engine's own
//! tests (crates/wemailit-core/src/tag_tests.rs) cover the IMAP side.

mod common;

use axum::http::{Method, StatusCode};
use common::mailfake::{self, ADA, ADA_PASSWORD};
use common::{Client, Res, TestServer};
use serde_json::{json, Value};

const TAGS: &str = "/api/v1/mail/tags";

async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    sync(&mut c).await;
    c
}

async fn sync(c: &mut Client<'_>) {
    for a in c.mail_accounts().await {
        let id = a["id"].as_str().unwrap();
        let path = format!("/api/v1/mail/accounts/{id}/sync");
        let r = c.send(Method::POST, &path, None, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
}

/// The Inbox, its first conversation and that conversation's first message.
async fn inbox_message(c: &mut Client<'_>) -> (String, String, String) {
    let accounts = c.get("/api/v1/mail/accounts").await.json();
    let account = accounts[0]["id"].as_str().unwrap();
    let folders = c
        .get(&format!("/api/v1/mail/accounts/{account}/folders"))
        .await
        .json();
    let inbox = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["role"] == "inbox")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    let conversation = page["items"][0]["id"].as_str().unwrap().to_owned();
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json();
    let message = conv["messages"][0]["id"].as_str().unwrap().to_owned();
    (inbox, conversation, message)
}

fn field_error(r: &Res) -> (String, String) {
    let body: Value = r.json();
    (
        body["fields"][0]["field"].as_str().unwrap_or("").to_owned(),
        body["fields"][0]["code"].as_str().unwrap_or("").to_owned(),
    )
}

async fn create(c: &mut Client<'_>, name: &str) -> Res {
    c.post(TAGS, &json!({ "name": name })).await
}

fn tag_of<'v>(list: &'v Value, id: &str) -> &'v Value {
    list["tags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap_or_else(|| panic!("no tag {id}: {list}"))
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn a_tag_is_made_put_on_mail_taken_off_removed_and_restored() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (inbox, conversation, message) = inbox_message(&mut c).await;
    let uid = fake.uids("INBOX")[0];

    let empty = c.get(TAGS).await;
    assert_eq!(empty.status, StatusCode::OK, "{}", empty.body);
    assert_eq!(empty.json()["tags"], json!([]));
    assert_eq!(empty.json()["maxTags"], 20);
    assert_eq!(empty.json()["maxNameLength"], 40);

    // Made: the keyword comes from the name, the colour is the first one.
    let r = create(&mut c, "  Finance  ").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["tagId"].as_str().unwrap().to_owned();
    let tag = tag_of(&r.json()["list"], &id).clone();
    assert_eq!(tag["name"], "Finance");
    assert_eq!(tag["keyword"], "finance");
    assert_eq!(tag["color"], "cyan");
    assert_eq!(tag["conversationCount"], 0);

    // Names (D7).
    for (name, code) in [
        ("FINANCE", "taken"),
        ("   ", "required"),
        ("a\nb", "invalid"),
        (&"é".repeat(41)[..], "too_long"),
    ] {
        let r = create(&mut c, name).await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{name:?}: {}",
            r.body
        );
        assert_eq!(field_error(&r), ("name".into(), code.into()), "{name:?}");
    }
    let r = create(&mut c, &"é".repeat(40)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Renamed and recoloured: the keyword stays (D17).
    let path = format!("{TAGS}/{id}");
    let r = c
        .put(&path, &json!({ "name": "Money", "color": "amber" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let tag = tag_of(&r.json()["list"], &id).clone();
    assert_eq!(
        (&tag["name"], &tag["color"], &tag["keyword"]),
        (&json!("Money"), &json!("amber"), &json!("finance"))
    );
    let r = c.put(&path, &json!({})).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);

    // Put on a conversation: on the mail server, then in the stored copy;
    // the earlier state is there for Undo (D15).
    let tags_path = format!("/api/v1/mail/folders/{inbox}/tags");
    let r = c
        .post(
            &tags_path,
            &json!({ "conversationIds": [conversation], "tagId": id, "add": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["done"], 1, "{}", r.body);
    assert_eq!(r.json()["results"][0]["wasTagged"], false, "{}", r.body);
    let flags = fake.flags("INBOX", uid).unwrap();
    assert!(flags.iter().any(|f| f == "finance"), "{flags:?}");
    let page = c
        .get(&format!("/api/v1/mail/folders/{inbox}/conversations"))
        .await
        .json();
    assert_eq!(page["items"][0]["keywords"], json!(["finance"]), "{page}");
    let conv = c
        .get(&format!("/api/v1/mail/conversations/{conversation}"))
        .await
        .json();
    assert_eq!(conv["messages"][0]["flags"]["keywords"], json!(["finance"]));
    let list = c.get(TAGS).await.json();
    assert_eq!(tag_of(&list, &id)["conversationCount"], 1, "{list}");
    assert_eq!(tag_of(&list, &id)["messageCount"], 1, "{list}");

    // The tag's own list and where it is.
    let r = c.get(&format!("{TAGS}/{id}/conversations")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["total"], 1, "{}", r.body);
    assert_eq!(r.json()["items"][0]["folderId"], inbox.as_str());
    assert_eq!(r.json()["items"][0]["keywords"], json!(["finance"]));
    let r = c.get(&format!("{TAGS}/{id}/places")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["messageCount"], 1, "{}", r.body);
    assert_eq!(r.json()["folders"][0]["folderId"], inbox.as_str());
    assert_eq!(r.json()["folders"][0]["messageIds"], json!([message]));

    // The folder was opened to change tags: what it keeps is known now.
    let rules = c
        .get(&format!("/api/v1/mail/folders/{inbox}/tag-rules"))
        .await;
    assert_eq!(rules.status, StatusCode::OK, "{}", rules.body);
    assert_eq!(rules.json()["known"], true, "{}", rules.body);
    assert_eq!(rules.json()["anyNew"], true, "{}", rules.body);

    // Taken off again: it was on.
    let r = c
        .post(
            &tags_path,
            &json!({ "messageIds": [message], "tagId": id, "add": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["results"][0]["wasTagged"], true, "{}", r.body);
    assert!(!fake
        .flags("INBOX", uid)
        .unwrap()
        .iter()
        .any(|f| f == "finance"));

    // Removed from the list: under Recently Removed, never deleted (D16).
    let r = c.post(&format!("{TAGS}/{id}/remove"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let list = &r.json()["list"];
    assert!(list["tags"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["id"] != id));
    assert_eq!(list["recentlyRemoved"][0]["id"], id.as_str(), "{list}");
    let removed_at = list["recentlyRemoved"][0]["removedAt"].as_i64().unwrap();
    assert_eq!(
        list["recentlyRemoved"][0]["restoreUntil"].as_i64().unwrap(),
        removed_at + 30 * 86_400
    );
    // A removed tag cannot be put on mail, changed or removed again, but it
    // can still be taken off.
    let r = c
        .post(
            &tags_path,
            &json!({ "messageIds": [message], "tagId": id, "add": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = c.put(&path, &json!({ "color": "pink" })).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = c.post(&format!("{TAGS}/{id}/remove"), &json!({})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = c
        .post(
            &tags_path,
            &json!({ "messageIds": [message], "tagId": id, "add": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Restored, with its name and colour.
    let r = c.post(&format!("{TAGS}/{id}/restore"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let tag = tag_of(&r.json()["list"], &id).clone();
    assert_eq!(
        (&tag["name"], &tag["color"]),
        (&json!("Money"), &json!("amber"))
    );
    assert_eq!(r.json()["list"]["recentlyRemoved"], json!([]));
}

#[tokio::test]
async fn a_tag_name_never_reaches_imap_as_text() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (inbox, _, message) = inbox_message(&mut c).await;
    let uid = fake.uids("INBOX")[0];
    let tags_path = format!("/api/v1/mail/folders/{inbox}/tags");

    for name in ["x) (\\Deleted", "\\Seen", "$Junk", "a\"b{3}", "Entwürfe"] {
        let r = create(&mut c, name).await;
        assert_eq!(r.status, StatusCode::OK, "{name:?}: {}", r.body);
        let id = r.json()["tagId"].as_str().unwrap().to_owned();
        let keyword = tag_of(&r.json()["list"], &id)["keyword"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            keyword
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b"(){}%*\"\\[]".contains(&b)),
            "{name:?} gave {keyword:?}"
        );
        assert!(!keyword.starts_with('$'), "{keyword}");
        let r = c
            .post(
                &tags_path,
                &json!({ "messageIds": [message], "tagId": id, "add": true }),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{name:?}: {}", r.body);
    }
    let flags = fake.flags("INBOX", uid).unwrap();
    for system in ["\\Deleted", "\\Seen", "$Junk"] {
        assert!(!flags.iter().any(|f| f == system), "{flags:?}");
    }
    assert!(flags.iter().any(|f| f == "entw&APw-rfe"), "{flags:?}");

    // A keyword in the body is not taken: only a tag id.
    let r = c
        .post(
            &tags_path,
            &json!({ "messageIds": [message], "keyword": "\\Deleted", "add": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = c
        .post(
            &tags_path,
            &json!({ "messageIds": [message], "tagId": "\\Deleted", "add": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert!(!fake
        .flags("INBOX", uid)
        .unwrap()
        .iter()
        .any(|f| f == "\\Deleted"));
}

#[tokio::test]
async fn the_list_holds_twenty_and_the_five_common_tags_are_offered() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;

    let r = c.post(&format!("{TAGS}/common"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["added"], 5);
    let names: Vec<String> = r.json()["list"]["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| format!("{} {}", t["name"], t["keyword"]))
        .collect();
    // By name (D21).
    assert_eq!(
        names,
        [
            r#""Important" "$label1""#,
            r#""Later" "$label5""#,
            r#""Personal" "$label3""#,
            r#""To Do" "$label4""#,
            r#""Work" "$label2""#,
        ]
    );
    let r = c.post(&format!("{TAGS}/common"), &json!({})).await;
    assert_eq!(r.json()["added"], 0, "{}", r.body);

    for n in 6..=20 {
        let r = create(&mut c, &format!("Tag {n}")).await;
        assert_eq!(r.status, StatusCode::OK, "{n}: {}", r.body);
    }
    let r = create(&mut c, "One Too Many").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(field_error(&r), ("name".into(), "too_many".into()));
}

#[tokio::test]
async fn a_folder_that_keeps_no_new_keywords_is_refused_before_anything_changes() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (inbox, _, message) = inbox_message(&mut c).await;
    let uid = fake.uids("INBOX")[0];
    let r = create(&mut c, "Legal").await;
    let id = r.json()["tagId"].as_str().unwrap().to_owned();
    fake.refuse_new_keywords(true);

    let r = c
        .post(
            &format!("/api/v1/mail/folders/{inbox}/tags"),
            &json!({ "messageIds": [message], "tagId": id, "add": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(r.code(), "mail_action_refused", "{}", r.body);
    assert!(!fake
        .flags("INBOX", uid)
        .unwrap()
        .iter()
        .any(|f| f == "legal"));
    let rules = c
        .get(&format!("/api/v1/mail/folders/{inbox}/tag-rules"))
        .await
        .json();
    assert_eq!(rules["known"], true, "{rules}");
    assert_eq!(rules["anyNew"], false, "{rules}");
    assert_eq!(rules["notAcceptedTagIds"], json!([id]), "{rules}");
}

#[tokio::test]
async fn keywords_from_other_programs_can_be_added_to_the_list() {
    let (fake, s) = mailfake::start().await;
    let uid = fake.uids("INBOX")[0];
    fake.set_flags("INBOX", uid, &["ProjectX", "$Junk", "$Forwarded", "\\Seen"]);
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;

    let list = c.get(TAGS).await.json();
    assert_eq!(
        list["found"],
        json!([{ "keyword": "ProjectX", "name": "ProjectX",
                 "conversationCount": 1, "messageCount": 1 }]),
        "{list}"
    );
    for keyword in ["$Junk", "\\Seen", "Nowhere", "a b"] {
        let r = c
            .post(&format!("{TAGS}/adopt"), &json!({ "keyword": keyword }))
            .await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{keyword}: {}",
            r.body
        );
        assert_eq!(field_error(&r), ("keyword".into(), "not_found".into()));
    }
    let r = c
        .post(
            &format!("{TAGS}/adopt"),
            &json!({ "keyword": "projectx", "color": "green" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["tagId"].as_str().unwrap().to_owned();
    let tag = tag_of(&r.json()["list"], &id).clone();
    assert_eq!(tag["keyword"], "ProjectX", "{tag}");
    assert_eq!(tag["color"], "green");
    assert_eq!(tag["conversationCount"], 1);
    assert_eq!(r.json()["list"]["found"], json!([]));
    let r = c
        .post(&format!("{TAGS}/adopt"), &json!({ "keyword": "ProjectX" }))
        .await;
    assert_eq!(field_error(&r), ("keyword".into(), "already_listed".into()));
}
