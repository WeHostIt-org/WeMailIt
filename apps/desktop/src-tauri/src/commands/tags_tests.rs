//! The tag commands on a real (empty) mail engine: the list kept on this
//! computer (D5), the server's texts and codes, ids that are not the owner's,
//! and the order of checks.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value};
use wemailit_core::{HtmlWorker, MemorySecretStore};

use super::*;
use crate::engine_host::{self, EngineHost, HostSecrets};

struct App {
    host: MailHost,
    _engine: EngineHost,
    dir: PathBuf,
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn app(name: &str) -> App {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let base = std::env::var_os("WEMAILIT_DESKTOP_TEST_DIR").map_or_else(
        || std::env::temp_dir().join("wemailit-desktop-tests"),
        PathBuf::from,
    );
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = base.join(format!("tags-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::path::absolute(dir).unwrap();
    let engine = engine_host::open(
        crate::paths::prepare(dir.clone()).unwrap(),
        HostSecrets::Other(Arc::new(MemorySecretStore::new())),
        HtmlWorker::InProcess,
    )
    .unwrap();
    App {
        host: MailHost::new(Some(engine.engine().clone())),
        _engine: engine,
        dir,
    }
}

async fn run(app: &App, name: &str, args: Value) -> Result<Value, CommandError> {
    super::super::mail::dispatch(&app.host, name, args).await
}

async fn ok(app: &App, name: &str, args: Value) -> Value {
    run(app, name, args).await.unwrap()
}

async fn refused(app: &App, name: &str, args: Value) -> (u16, Value) {
    let err = run(app, name, args).await.unwrap_err();
    let body = serde_json::to_value(&err).unwrap();
    (err.status, body)
}

fn names(list: &Value) -> Vec<String> {
    list["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_tag_is_made_renamed_removed_and_restored_on_this_computer() {
    let app = app("life");
    let list = ok(&app, "mail_tags", json!({})).await;
    assert_eq!(list["tags"], json!([]));
    assert_eq!(list["recentlyRemoved"], json!([]));
    assert_eq!(list["found"], json!([]));
    assert_eq!(list["maxTags"], 20);
    assert_eq!(list["maxNameLength"], 40);

    let made = ok(
        &app,
        "mail_tag_create",
        json!({ "request": { "name": "  Project Harbor ", "color": "blue" } }),
    )
    .await;
    let id = made["tagId"].as_str().unwrap().to_owned();
    let tag = &made["list"]["tags"][0];
    assert_eq!(tag["id"], id.as_str());
    assert_eq!(tag["name"], "Project Harbor");
    assert_eq!(tag["color"], "blue");
    assert_eq!(tag["keyword"], "project_harbor");
    assert_eq!(tag["conversationCount"], 0);
    assert_eq!(tag["messageCount"], 0);
    assert_eq!(made["added"], 1);
    let n: i64 = id.parse().unwrap();

    let changed = ok(
        &app,
        "mail_tag_change",
        json!({ "tagId": n, "request": { "name": "Harbor", "color": "pink" } }),
    )
    .await;
    let tag = &changed["list"]["tags"][0];
    assert_eq!(tag["name"], "Harbor");
    assert_eq!(tag["color"], "pink");
    // The keyword stays when the name changes.
    assert_eq!(tag["keyword"], "project_harbor");

    let removed = ok(&app, "mail_tag_remove", json!({ "tagId": n })).await;
    assert_eq!(removed["list"]["tags"], json!([]));
    let gone = &removed["list"]["recentlyRemoved"][0];
    assert_eq!(gone["id"], id.as_str());
    assert_eq!(
        gone["restoreUntil"].as_i64().unwrap() - gone["removedAt"].as_i64().unwrap(),
        30 * 24 * 60 * 60
    );
    // A removed tag cannot be changed or put on mail.
    let (status, _) = refused(
        &app,
        "mail_tag_change",
        json!({ "tagId": n, "request": { "name": "X" } }),
    )
    .await;
    assert_eq!(status, 404);

    let back = ok(&app, "mail_tag_restore", json!({ "tagId": n })).await;
    assert_eq!(names(&back["list"]), ["Harbor"]);
    assert_eq!(back["list"]["recentlyRemoved"], json!([]));
}

#[tokio::test]
async fn names_and_limits_are_refused_with_the_servers_texts() {
    let app = app("names");
    let (status, body) = refused(
        &app,
        "mail_tag_create",
        json!({ "request": { "name": " " } }),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["fields"][0]["field"], "name", "{body}");
    assert_eq!(body["fields"][0]["code"], "required", "{body}");
    assert_eq!(body["fields"][0]["message"], "Type a name for the tag.");

    let long = "x".repeat(41);
    let (_, body) = refused(
        &app,
        "mail_tag_create",
        json!({ "request": { "name": long } }),
    )
    .await;
    assert_eq!(body["fields"][0]["code"], "too_long", "{body}");
    assert_eq!(
        body["fields"][0]["message"],
        "Use at most 40 characters. This name has 41."
    );
    let (_, body) = refused(
        &app,
        "mail_tag_create",
        json!({ "request": { "name": "a\nb" } }),
    )
    .await;
    assert_eq!(body["fields"][0]["code"], "invalid", "{body}");

    ok(
        &app,
        "mail_tag_create",
        json!({ "request": { "name": "Ärger" } }),
    )
    .await;
    let (_, body) = refused(
        &app,
        "mail_tag_create",
        json!({ "request": { "name": "äRGER" } }),
    )
    .await;
    assert_eq!(body["fields"][0]["code"], "taken", "{body}");
    assert_eq!(
        body["fields"][0]["message"],
        "You already have a tag called Ärger (upper and lower case do not count)."
    );

    // The five common tags, then up to twenty.
    let common = ok(&app, "mail_tags_common", json!({})).await;
    assert_eq!(common["added"], 5);
    assert!(common.get("tagId").is_none(), "{common}");
    let again = ok(&app, "mail_tags_common", json!({})).await;
    assert_eq!(again["added"], 0);
    for i in 0..14 {
        ok(
            &app,
            "mail_tag_create",
            json!({ "request": { "name": format!("Tag {i}") } }),
        )
        .await;
    }
    let (_, body) = refused(
        &app,
        "mail_tag_create",
        json!({ "request": { "name": "One More" } }),
    )
    .await;
    assert_eq!(body["fields"][0]["code"], "too_many", "{body}");
    assert_eq!(
        body["fields"][0]["message"],
        "You have 20 tags, the most there can be. Remove one in Settings → Tags first."
    );

    // A change with nothing to change.
    let list = ok(&app, "mail_tags", json!({})).await;
    let first: i64 = list["tags"][0]["id"].as_str().unwrap().parse().unwrap();
    let (_, body) = refused(
        &app,
        "mail_tag_change",
        json!({ "tagId": first, "request": {} }),
    )
    .await;
    assert_eq!(body["fields"][0]["message"], "Give a new name or colour.");
}

#[tokio::test]
async fn only_keywords_on_the_owners_mail_can_be_adopted() {
    let app = app("adopt");
    for keyword in ["project_harbor", "bad keyword", "\\Seen", ""] {
        let (status, body) = refused(
            &app,
            "mail_tag_adopt",
            json!({ "request": { "keyword": keyword } }),
        )
        .await;
        assert_eq!(status, 422, "{body}");
        assert_eq!(body["fields"][0]["field"], "keyword", "{body}");
        assert_eq!(body["fields"][0]["code"], "not_found", "{body}");
        assert_eq!(
            body["fields"][0]["message"],
            "This keyword is not on your mail, or it cannot be a tag."
        );
    }
}

#[tokio::test]
async fn ids_that_are_not_the_owners_tags_or_folders_are_not_found() {
    let app = app("ids");
    for id in [0, -1, 9000] {
        for name in [
            "mail_tag_remove",
            "mail_tag_restore",
            "mail_tag_places",
            "mail_tag_conversations",
        ] {
            let (status, _) = refused(&app, name, json!({ "tagId": id })).await;
            assert_eq!(status, 404, "{name} {id}");
        }
        let (status, _) = refused(
            &app,
            "mail_tag_change",
            json!({ "tagId": id, "request": { "color": "grey" } }),
        )
        .await;
        assert_eq!(status, 404);
        let (status, _) = refused(&app, "mail_folder_tag_rules", json!({ "folderId": id })).await;
        assert_eq!(status, 404);
    }
    // The folder is checked before the request is looked at (as on the server).
    let (status, _) = refused(
        &app,
        "mail_tag_mail",
        json!({ "folderId": 5, "request": { "messageIds": [1], "conversationIds": [], "tagId": 1, "add": true } }),
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_tags_places_and_conversations_are_empty_without_mail() {
    let app = app("places");
    let made = ok(
        &app,
        "mail_tag_create",
        json!({ "request": { "name": "Travel" } }),
    )
    .await;
    let n: i64 = made["tagId"].as_str().unwrap().parse().unwrap();
    let places = ok(&app, "mail_tag_places", json!({ "tagId": n })).await;
    assert_eq!(
        places,
        json!({ "folders": [], "conversationCount": 0, "messageCount": 0, "more": false })
    );
    let page = ok(
        &app,
        "mail_tag_conversations",
        json!({ "tagId": n, "limit": 10 }),
    )
    .await;
    assert_eq!(page["items"], json!([]), "{page}");
    assert_eq!(page["limit"], 10, "{page}");
    let (status, body) = refused(
        &app,
        "mail_tag_conversations",
        json!({ "tagId": n, "limit": 0 }),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["fields"][0]["field"], "limit", "{body}");
}

#[tokio::test]
async fn unknown_fields_and_wrong_types_are_bad_bodies() {
    let app = app("bodies");
    for (name, args) in [
        ("mail_tags", json!({ "x": 1 })),
        (
            "mail_tag_create",
            json!({ "request": { "name": "A", "keyword": "a" } }),
        ),
        (
            "mail_tag_create",
            json!({ "request": { "name": "A", "color": "red" } }),
        ),
        ("mail_tag_change", json!({ "tagId": "1", "request": {} })),
        ("mail_tag_remove", json!({})),
        (
            "mail_tag_mail",
            json!({ "folderId": 1, "request": { "messageIds": [], "conversationIds": [], "tagId": 1 } }),
        ),
    ] {
        let (status, body) = refused(&app, name, args).await;
        assert_eq!(status, 400, "{name}: {body}");
    }
}

/// What `mail_tags` shows of a keyword whose tag was removed: not under Found
/// while the tag is under Recently Removed (the store's read still returns
/// it); under Found again once the entry is past its 30 days (the read leaves
/// it out, and the next create deletes it). The keyword stays on the mail.
#[test]
fn a_removed_tags_keyword_shows_under_found_once_its_entry_is_gone() {
    use wemailit_core::tags::{KeywordCount, TagColor, TagEntry};
    let removed = TagEntry {
        id: 4,
        name: "Project Harbor".into(),
        color: TagColor::Blue,
        keyword: "project_harbor".into(),
        removed_at: Some(1_800_000_000),
    };
    let counts = [KeywordCount {
        keyword: "Project_Harbor".into(),
        conversations: 2,
        messages: 3,
    }];
    let while_removed = list_view(std::slice::from_ref(&removed), &[], &counts);
    assert_eq!(while_removed.recently_removed.len(), 1);
    assert!(while_removed.found.is_empty());
    let after = list_view(&[], &[], &counts);
    assert!(after.recently_removed.is_empty());
    assert_eq!(after.found.len(), 1);
    assert_eq!(after.found[0].keyword, "Project_Harbor");
    assert_eq!(after.found[0].name, "Project Harbor");
    assert_eq!(after.found[0].conversation_count, 2);
}
