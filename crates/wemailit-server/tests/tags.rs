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

    // Removed from the list: under Recently Removed for 30 days (D16).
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

/// Runs `sql` on the server's database (test set-up only).
fn sql(s: &TestServer, sql: &str) -> usize {
    s.dir.sql(|c| c.execute(sql, []).unwrap())
}

fn number(s: &TestServer, sql: &str) -> i64 {
    s.dir.sql(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

const DAY: i64 = 86_400;

/// The owner's decision: a removed tag's list entry is deleted more than 30
/// days after it was removed, never earlier and never a listed one; only the
/// person's own rows; a keyword freed so can be used again. Mail is not
/// touched (nothing here talks to the mail server).
#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn removed_tags_leave_the_list_after_thirty_days() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let finance = create(&mut c, "Finance").await.json()["tagId"]
        .as_str()
        .unwrap()
        .to_owned();
    let legal = create(&mut c, "Legal").await.json()["tagId"]
        .as_str()
        .unwrap()
        .to_owned();
    let work = create(&mut c, "Work").await.json()["tagId"]
        .as_str()
        .unwrap()
        .to_owned();
    for id in [&finance, &legal] {
        let r = c.post(&format!("{TAGS}/{id}/remove"), &json!({})).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    // Finance was removed 31 days ago, Legal 29 days ago; Work is listed
    // and was made long ago.
    sql(
        &s,
        &format!(
            "UPDATE mail_tags SET removed_at = removed_at - {} WHERE public_id = '{finance}'",
            31 * DAY
        ),
    );
    sql(
        &s,
        &format!(
            "UPDATE mail_tags SET removed_at = removed_at - {} WHERE public_id = '{legal}'",
            29 * DAY
        ),
    );
    sql(
        &s,
        &format!(
            "UPDATE mail_tags SET created_at = created_at - {} WHERE public_id = '{work}'",
            400 * DAY
        ),
    );
    let ada = number(
        &s,
        &format!("SELECT user_id FROM mail_tags WHERE public_id = '{work}'"),
    );
    // Another person: one entry removed 40 days ago, one listed.
    s.add_user("other@example.com", "other password 1").await;
    let other = number(&s, "SELECT id FROM users WHERE email = 'other@example.com'");
    let now = number(
        &s,
        &format!(
            "SELECT removed_at + {} FROM mail_tags WHERE public_id = '{legal}'",
            29 * DAY
        ),
    );
    sql(
        &s,
        &format!(
            "INSERT INTO mail_tags (public_id, user_id, name, color, keyword, created_at, updated_at, removed_at)
             VALUES ('other-old', {other}, 'Old', 'grey', 'old', {now}, {now}, {}),
                    ('other-listed', {other}, 'Kept', 'grey', 'kept', {now}, {now}, NULL)",
            now - 40 * DAY
        ),
    );

    // Not shown any more; Restore answers "not found".
    let list = c.get(TAGS).await.json();
    let removed: Vec<&str> = list["recentlyRemoved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(removed, [legal.as_str()], "{list}");
    let r = c
        .post(&format!("{TAGS}/{finance}/restore"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // A create deletes the person's old entry first: "finance" is free again
    // and a new tag gets it, not "finance_2".
    let r = create(&mut c, "Finance").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let new_id = r.json()["tagId"].as_str().unwrap().to_owned();
    assert_ne!(new_id, finance);
    assert_eq!(tag_of(&r.json()["list"], &new_id)["keyword"], "finance");
    assert_eq!(
        number(
            &s,
            &format!("SELECT COUNT(*) FROM mail_tags WHERE public_id = '{finance}'")
        ),
        0
    );
    // Only the person's own rows: the other person's old entry is still there.
    assert_eq!(
        number(
            &s,
            &format!("SELECT COUNT(*) FROM mail_tags WHERE user_id = {other}")
        ),
        2
    );

    // Removed 29 days ago: kept, and it restores.
    let r = c.post(&format!("{TAGS}/{legal}/restore"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    tag_of(&r.json()["list"], &legal);

    // The housekeeping sweep: everyone's entries removed over 30 days ago,
    // never a listed tag however old.
    s.state.housekeeping_pass().await;
    assert_eq!(
        number(
            &s,
            "SELECT COUNT(*) FROM mail_tags WHERE public_id = 'other-old'"
        ),
        0
    );
    assert_eq!(
        number(
            &s,
            "SELECT COUNT(*) FROM mail_tags WHERE public_id = 'other-listed'"
        ),
        1
    );
    assert_eq!(
        number(
            &s,
            &format!("SELECT COUNT(*) FROM mail_tags WHERE user_id = {ada} AND removed_at IS NULL")
        ),
        3
    );
}

/// Security review M1: at most 200 rows a person, removed ones included; a
/// create over it is refused with a clear message, while bringing back a
/// removed tag (no new row) still works. The duplicate-name wording and a
/// rename with a colour that cannot half-happen (N2) are checked too.
#[tokio::test]
async fn a_person_keeps_at_most_two_hundred_tags_counting_removed_ones() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let seed = create(&mut c, "Seed").await.json()["tagId"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = create(&mut c, "Finance").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c.post(&format!("{TAGS}/{seed}/remove"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // The approved duplicate wording names the tag as listed.
    let r = create(&mut c, "FINANCE").await;
    assert_eq!(field_error(&r), ("name".into(), "taken".into()));
    assert_eq!(
        r.json()["fields"][0]["message"],
        "You already have a tag called Finance (upper and lower case do not count).",
        "{}",
        r.body
    );
    // Renaming to a taken name with a new colour changes neither.
    let other = create(&mut c, "Legal").await.json()["tagId"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = c
        .put(
            &format!("{TAGS}/{other}"),
            &json!({ "name": "finance", "color": "pink" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let list = c.get(TAGS).await.json();
    assert_eq!(tag_of(&list, &other)["name"], "Legal");
    assert_ne!(tag_of(&list, &other)["color"], "pink");

    // 197 more removed rows, made recently: 200 in all with Seed, Finance
    // and Legal.
    sql(
        &s,
        &format!(
            "INSERT INTO mail_tags (public_id, user_id, name, color, keyword, created_at, updated_at, removed_at)
             SELECT 'old-' || g, user_id, 'Old ' || g, color, 'old_' || g, created_at, updated_at, removed_at
               FROM mail_tags, generate_series(1, 197) AS g WHERE public_id = '{seed}'"
        ),
    );
    let r = create(&mut c, "One More").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert_eq!(field_error(&r), ("name".into(), "too_many_kept".into()));
    // Bringing a removed tag back adds no row: allowed.
    let r = c.post(&format!("{TAGS}/{seed}/restore"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = create(&mut c, "Old 5").await;
    assert_eq!(r.status, StatusCode::OK, "brought back: {}", r.body);
}

#[tokio::test]
async fn the_list_holds_twenty_and_the_five_common_tags_are_offered() {
    let (fake, s) = mailfake::start().await;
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

    // The 20 hold through adopting, restoring and the common tags too.
    let uid = fake.uids("INBOX")[0];
    fake.set_flags("INBOX", uid, &["ProjectX"]);
    sync(&mut c).await;
    let r = c
        .post(&format!("{TAGS}/adopt"), &json!({ "keyword": "ProjectX" }))
        .await;
    assert_eq!(
        field_error(&r),
        ("name".into(), "too_many".into()),
        "{}",
        r.body
    );
    let work = tag_id(&c.get(TAGS).await.json(), "Work");
    let r = c.post(&format!("{TAGS}/{work}/remove"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = create(&mut c, "Tag 21").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = c.post(&format!("{TAGS}/{work}/restore"), &json!({})).await;
    assert_eq!(
        field_error(&r),
        ("name".into(), "too_many".into()),
        "{}",
        r.body
    );
    let r = c.post(&format!("{TAGS}/common"), &json!({})).await;
    assert_eq!(r.json()["added"], 0, "{}", r.body);
    assert_eq!(
        c.get(TAGS).await.json()["tags"].as_array().unwrap().len(),
        20
    );
}

fn tag_id(list: &Value, name: &str) -> String {
    list["tags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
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

/// The Read-Only Folder state: a folder the mail server opens read-only is
/// reported as such by `tag-rules` once a sync saw it, and putting a tag on
/// or taking one off there is refused with `folder_read_only` and the
/// approved wording, before anything changes. Writable again, the next sync
/// clears it.
#[tokio::test]
async fn a_read_only_folder_is_reported_and_refused_with_its_own_code() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (inbox, conversation, message) = inbox_message(&mut c).await;
    let uid = fake.uids("INBOX")[0];
    let r = create(&mut c, "Legal").await;
    let id = r.json()["tagId"].as_str().unwrap().to_owned();
    let rules_path = format!("/api/v1/mail/folders/{inbox}/tag-rules");
    let rules = c.get(&rules_path).await.json();
    assert_eq!(rules["readOnly"], false, "{rules}");

    fake.set_mailbox_read_only("INBOX", true);
    sync(&mut c).await;
    let rules = c.get(&rules_path).await.json();
    assert_eq!(
        rules,
        json!({ "known": true, "readOnly": true, "anyNew": true, "notAcceptedTagIds": [] }),
        "{rules}"
    );
    for (body, what) in [
        (
            json!({ "messageIds": [message], "tagId": id, "add": true }),
            "on",
        ),
        (
            json!({ "conversationIds": [conversation], "tagId": id, "add": false }),
            "off",
        ),
    ] {
        let r = c
            .post(&format!("/api/v1/mail/folders/{inbox}/tags"), &body)
            .await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{what}: {}",
            r.body
        );
        assert_eq!(r.code(), "folder_read_only", "{what}: {}", r.body);
        assert_eq!(
            r.json()["message"],
            "This folder is read-only, so tags cannot be changed here.",
            "{what}"
        );
    }
    assert!(!fake
        .flags("INBOX", uid)
        .unwrap()
        .iter()
        .any(|f| f == "legal"));

    // Writable again: the next sync clears the state, and tags work.
    fake.set_mailbox_read_only("INBOX", false);
    sync(&mut c).await;
    let rules = c.get(&rules_path).await.json();
    assert_eq!(rules["readOnly"], false, "{rules}");
    let r = c
        .post(
            &format!("/api/v1/mail/folders/{inbox}/tags"),
            &json!({ "messageIds": [message], "tagId": id, "add": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(fake
        .flags("INBOX", uid)
        .unwrap()
        .iter()
        .any(|f| f == "legal"));
}

/// Without a sync in between, the first refused change makes the folder
/// known read-only (the engine notes it before refusing).
#[tokio::test]
async fn a_refused_change_makes_a_read_only_folder_known() {
    let (fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let (inbox, _, message) = inbox_message(&mut c).await;
    let r = create(&mut c, "Legal").await;
    let id = r.json()["tagId"].as_str().unwrap().to_owned();
    fake.set_mailbox_read_only("INBOX", true);
    let rules_path = format!("/api/v1/mail/folders/{inbox}/tag-rules");
    assert_eq!(c.get(&rules_path).await.json()["readOnly"], false);
    let r = c
        .post(
            &format!("/api/v1/mail/folders/{inbox}/tags"),
            &json!({ "messageIds": [message], "tagId": id, "add": true }),
        )
        .await;
    assert_eq!(r.code(), "folder_read_only", "{}", r.body);
    assert_eq!(c.get(&rules_path).await.json()["readOnly"], true);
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

/// Security review gaps: a keyword too long to be a tag (51 to 256 bytes) is neither
/// found nor adopted, and one that decodes to direction marks is named without them.
#[tokio::test]
async fn long_keywords_and_direction_marks_are_not_adopted_as_they_are() {
    let (fake, s) = mailfake::start().await;
    let uid = fake.uids("INBOX")[0];
    let long = "k".repeat(60);
    let longest = "q".repeat(256);
    fake.set_flags("INBOX", uid, &[&long, &longest, "a&IC4-b"]);
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;

    let list = c.get(TAGS).await.json();
    let found: Vec<(String, String)> = list["found"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["keyword"].as_str().unwrap().to_owned(),
                f["name"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(found, [("a&IC4-b".to_owned(), "ab".to_owned())], "{list}");
    for keyword in [&long, &longest] {
        let r = c
            .post(&format!("{TAGS}/adopt"), &json!({ "keyword": keyword }))
            .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    }
    let r = c
        .post(&format!("{TAGS}/adopt"), &json!({ "keyword": "a&IC4-b" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["tagId"].as_str().unwrap().to_owned();
    assert_eq!(tag_of(&r.json()["list"], &id)["name"], "ab");

    // A name with a direction mark is refused when typed.
    let r = create(&mut c, "Pay\u{202E}fdp").await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
}
