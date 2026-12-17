//! The mail commands end to end: a desktop engine on a temporary data
//! directory, an account on the fake IMAP and SMTP servers (TLS, real protocol
//! conversations), and every command called through `dispatch` exactly as the
//! Tauri wrappers call it.
//!
//! Passwords live in a memory store here, except in the Credential Manager test
//! at the end, which writes only under a `WeMailIt-Test-` prefix and removes
//! everything it wrote.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use wemailit_core::testing::{FakeImap, FakeSmtp, FakeSmtpOptions};
use wemailit_core::{
    AccountConfig, HtmlWorker, MemorySecretStore, OwnerId, Secret, TestHooks, TransportSecurity,
};
use wemailit_desktop_lib::commands::attachments::{self, SaveDialog};
use wemailit_desktop_lib::commands::error::CommandError;
use wemailit_desktop_lib::commands::limits::{Policy, WindowLimit};
use wemailit_desktop_lib::commands::mail::dispatch;
use wemailit_desktop_lib::commands::MailHost;
use wemailit_desktop_lib::engine_host::{self, EngineHost, HostSecrets};
use wemailit_desktop_lib::{mail_frame, paths};

#[cfg(windows)]
#[path = "support/credential_manager_lock.rs"]
mod credential_manager_lock;

const ADA: &str = "ada@example.com";
const ADA_PASSWORD: &str = "Ada-Mailbox-Secret-1";
const BEA: &str = "bea@example.net";

fn test_dir(name: &str) -> PathBuf {
    // Tests run in parallel: a counter keeps their directories apart.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let base = std::env::var_os("WEMAILIT_DESKTOP_TEST_DIR").map_or_else(
        || std::env::temp_dir().join("wemailit-desktop-tests"),
        PathBuf::from,
    );
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    base.join(format!("{name}-{}-{nanos}-{n}", std::process::id()))
}

struct Fixture {
    imap: FakeImap,
    smtp: FakeSmtp,
    mail: MailHost,
    host: Option<EngineHost>,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.host.take());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn fakes(smtp: FakeSmtpOptions) -> (FakeImap, FakeSmtp, TestHooks) {
    let imap = FakeImap::start().await;
    imap.add_user(ADA, ADA_PASSWORD);
    imap.add_message(
        "INBOX",
        "m1@example.net",
        "Quarterly invoice",
        "Please pay soon.",
    );
    imap.add_message_with_attachment("INBOX", "m2@example.net", "Holiday photos", "See attached.");
    let smtp = FakeSmtp::start(FakeSmtpOptions {
        users: vec![(ADA.to_owned(), ADA_PASSWORD.to_owned())],
        ..smtp
    })
    .await;
    let hooks = TestHooks::trust_roots(&[
        imap.certificate_der().to_vec(),
        smtp.certificate_der().to_vec(),
    ])
    .unwrap();
    (imap, smtp, hooks)
}

fn account_config(imap: &FakeImap, smtp: &FakeSmtp) -> AccountConfig {
    let mut config = AccountConfig::mailcow("Ada", ADA, "127.0.0.1");
    config.imap.port = imap.port();
    config.smtp.port = smtp.port();
    config.smtp.security = TransportSecurity::Tls;
    config
}

async fn fixture_with(policy: &Policy, smtp: FakeSmtpOptions) -> Fixture {
    let (imap, smtp, hooks) = fakes(smtp).await;
    let dir = test_dir("mail-commands");
    let data = paths::prepare(dir.clone()).unwrap();
    let host = engine_host::open_with_hooks(
        data,
        HostSecrets::Other(Arc::new(MemorySecretStore::new())),
        HtmlWorker::InProcess,
        hooks,
    )
    .unwrap();
    let engine = host.engine().clone();
    engine
        .for_owner(OwnerId::local())
        .add_account(
            account_config(&imap, &smtp),
            Secret::new(ADA_PASSWORD.into()),
        )
        .await
        .unwrap();
    Fixture {
        imap,
        smtp,
        mail: MailHost::with_policy(Some(engine), *policy),
        host: Some(host),
        dir,
    }
}

async fn fixture() -> Fixture {
    fixture_with(&Policy::desktop(), FakeSmtpOptions::default()).await
}

impl Fixture {
    async fn call(&self, name: &str, args: Value) -> Value {
        match dispatch(&self.mail, name, args).await {
            Ok(v) => v,
            Err(e) => panic!("{name}: {e:?}"),
        }
    }

    async fn fail(&self, name: &str, args: Value) -> CommandError {
        match dispatch(&self.mail, name, args).await {
            Ok(v) => panic!("{name} succeeded: {v}"),
            Err(e) => e,
        }
    }

    async fn account(&self) -> i64 {
        num(&self.call("mail_accounts", json!({})).await[0]["id"])
    }

    /// The folder with this role.
    async fn folder(&self, role: &str) -> i64 {
        let account = self.account().await;
        let folders = self
            .call("mail_folders", json!({ "accountId": account }))
            .await;
        let folder = folders
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["role"] == role)
            .unwrap_or_else(|| panic!("no {role} folder in {folders}"));
        num(&folder["id"])
    }

    /// The folder with this name.
    async fn folder_named(&self, name: &str) -> i64 {
        let account = self.account().await;
        let folders = self
            .call("mail_folders", json!({ "accountId": account }))
            .await;
        let folder = folders
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap_or_else(|| panic!("no {name} folder in {folders}"));
        num(&folder["id"])
    }

    async fn synced(&self) -> i64 {
        let account = self.account().await;
        let sync = self
            .call("mail_sync_account", json!({ "accountId": account }))
            .await;
        assert_eq!(sync["status"], "completed", "{sync}");
        account
    }
}

/// An id from a result (a string, as on the server) as a command argument.
fn num(v: &Value) -> i64 {
    v.as_str()
        .unwrap_or_else(|| panic!("not an id: {v}"))
        .parse()
        .unwrap()
}

fn code(e: &CommandError) -> &'static str {
    e.code.as_str()
}

fn send_args(account: i64, key: &str, to: &str) -> Value {
    json!({
        "accountId": account,
        "request": {
            "idempotencyKey": key,
            "to": [{ "address": to }],
            "subject": "Hello",
            "text": "Hi Bea",
            "attachments": [{
                "filename": "note.txt",
                "contentType": "text/plain",
                "contentBase64": "aGVsbG8="
            }]
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reading_and_searching_mail() {
    let f = fixture().await;
    let accounts = f.call("mail_accounts", json!({})).await;
    assert_eq!(accounts[0]["email"], ADA);
    assert_eq!(accounts[0]["displayName"], "Ada");
    let account = f.synced().await;
    let inbox = f.folder("inbox").await;

    let page = f
        .call(
            "mail_conversations",
            json!({ "folderId": inbox, "limit": 10 }),
        )
        .await;
    assert_eq!(page["total"], 2, "{page}");
    assert_eq!(page["limit"], 10);
    let holiday = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["subject"] == "Holiday photos")
        .unwrap();
    assert_eq!(holiday["hasAttachments"], true);

    let conversation = f
        .call(
            "mail_conversation",
            json!({ "conversationId": num(&holiday["id"]) }),
        )
        .await;
    assert_eq!(num(&conversation["accountId"]), account);
    let message = num(&conversation["messages"][0]["id"]);

    let body = f.call("mail_body", json!({ "messageId": message })).await;
    assert!(body["text"].as_str().unwrap().contains("See attached."));
    assert_eq!(body["attachments"][0]["filename"], "a.pdf");
    assert!(body.get("htmlUrl").is_none() && body.get("html").is_some());

    let found = f
        .call("mail_search", json!({ "request": { "q": "invoice" } }))
        .await;
    assert_eq!(found["total"], 1, "{found}");
    assert_eq!(found["items"][0]["subject"], "Quarterly invoice");
    assert_eq!(num(&found["items"][0]["folderId"]), inbox);
    let none = f
        .call(
            "mail_search",
            json!({ "request": { "q": "invoice", "folderId": f.folder("trash").await } }),
        )
        .await;
    assert_eq!(none["total"], 0);

    let limits = f.call("mail_limits", json!({})).await;
    assert_eq!(limits["maxRecipients"], 100);
    assert_eq!(limits["maxActionMessages"], 1000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flags_and_moves_reach_the_mail_server() {
    let f = fixture().await;
    f.synced().await;
    let inbox = f.folder("inbox").await;
    let page = f
        .call("mail_conversations", json!({ "folderId": inbox }))
        .await;
    let first = &page["items"][0];
    let conversation = f
        .call(
            "mail_conversation",
            json!({ "conversationId": num(&first["id"]) }),
        )
        .await;
    let message = num(&conversation["messages"][0]["id"]);
    let uids_before = f.imap.uids("INBOX");

    let report = f
        .call(
            "mail_set_flags",
            json!({ "folderId": inbox, "request": { "messageIds": [message], "seen": true, "flagged": true } }),
        )
        .await;
    assert_eq!(report["done"], 1, "{report}");
    assert_eq!(report["results"][0]["outcome"], "done");
    let flagged: Vec<_> = uids_before
        .iter()
        .filter_map(|uid| f.imap.flags("INBOX", *uid))
        .filter(|flags| flags.iter().any(|x| x == "\\Flagged"))
        .collect();
    assert_eq!(flagged.len(), 1);

    // By id (the fake's Archive has no special-use role).
    let archive = f.folder_named("Archive").await;
    let moved = f
        .call(
            "mail_move",
            json!({ "folderId": inbox, "request": { "messageIds": [message], "targetFolderId": archive } }),
        )
        .await;
    assert_eq!(moved["done"], 1, "{moved}");
    assert_eq!(num(&moved["targetFolderId"]), archive);
    assert_eq!(f.imap.uids("INBOX").len(), uids_before.len() - 1);
    assert_eq!(f.imap.uids("Archive").len(), 1);
    // By purpose: the other conversation to Trash ("Delete"), not expunged.
    let other = num(&page["items"][1]["id"]);
    let trashed = f
        .call(
            "mail_move",
            json!({ "folderId": inbox, "request": { "conversationIds": [other], "target": "trash" } }),
        )
        .await;
    assert_eq!(trashed["done"], 1, "{trashed}");
    assert_eq!(num(&trashed["targetFolderId"]), f.folder("trash").await);
    assert_eq!(f.imap.uids("Trash").len(), 1);
    assert_eq!(f.mail.in_flight().count(), 0);
}

/// The tag menu's Read-Only Folder state (design/mockups/tags.html): a sync
/// that finds the Inbox read-only makes `mail_folder_tag_rules` say so, and a
/// tag change there is refused with the server's `folder_read_only` and the
/// approved wording, with nothing sent; writable again, the next sync clears
/// it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_only_folder_is_shown_and_refused_like_on_the_server() {
    let f = fixture().await;
    f.synced().await;
    let inbox = f.folder("inbox").await;
    let page = f
        .call("mail_conversations", json!({ "folderId": inbox }))
        .await;
    let conversation = num(&page["items"][0]["id"]);
    let made = f
        .call("mail_tag_create", json!({ "request": { "name": "Legal" } }))
        .await;
    let tag = num(&made["tagId"]);
    let rules = || f.call("mail_folder_tag_rules", json!({ "folderId": inbox }));

    f.imap.set_mailbox_read_only("INBOX", true);
    f.synced().await;
    assert_eq!(
        rules().await,
        json!({ "known": true, "readOnly": true, "anyNew": true, "notAcceptedTagIds": [] })
    );
    let before: Vec<_> = f
        .imap
        .uids("INBOX")
        .iter()
        .map(|u| f.imap.flags("INBOX", *u))
        .collect();
    for add in [true, false] {
        let err = f
            .fail(
                "mail_tag_mail",
                json!({ "folderId": inbox, "request": {
                    "conversationIds": [conversation], "tagId": tag, "add": add } }),
            )
            .await;
        assert_eq!(err.status, 422, "{err:?}");
        assert_eq!(err.code.as_str(), "folder_read_only", "{err:?}");
        assert_eq!(
            err.message,
            "This folder is read-only, so tags cannot be changed here."
        );
    }
    let after: Vec<_> = f
        .imap
        .uids("INBOX")
        .iter()
        .map(|u| f.imap.flags("INBOX", *u))
        .collect();
    assert_eq!(before, after, "nothing changed");

    f.imap.set_mailbox_read_only("INBOX", false);
    f.synced().await;
    assert_eq!(rules().await["readOnly"], false);
}

/// Tags (design/mockups/tags.html D5): a tag from the list kept on this
/// computer goes on real mail and off again with the Undo answer; removing
/// the tag from the list never touches the mail; a removed tag can only be
/// taken off; another owner's tag is not found.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // One story, step by step.
async fn tags_go_on_mail_and_removing_one_from_the_list_leaves_the_mail() {
    let f = fixture().await;
    f.synced().await;
    let inbox = f.folder("inbox").await;
    let page = f
        .call("mail_conversations", json!({ "folderId": inbox }))
        .await;
    let conversation = num(&page["items"][0]["id"]);
    let uids = f.imap.uids("INBOX");
    let keywords_on_server = || -> usize {
        uids.iter()
            .filter_map(|uid| f.imap.flags("INBOX", *uid))
            .filter(|flags| {
                flags
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case("project_harbor"))
            })
            .count()
    };

    let made = f
        .call(
            "mail_tag_create",
            json!({ "request": { "name": "Project Harbor" } }),
        )
        .await;
    let tag = num(&made["tagId"]);
    // Not known before WeMailIt has changed tags in the folder.
    let rules = f
        .call("mail_folder_tag_rules", json!({ "folderId": inbox }))
        .await;
    assert_eq!(rules["known"], false, "{rules}");

    // On: the server keeps the keyword; the answer says it was not there.
    let on = f
        .call(
            "mail_tag_mail",
            json!({ "folderId": inbox, "request": {
                "conversationIds": [conversation], "tagId": tag, "add": true } }),
        )
        .await;
    assert_eq!(on["done"], 1, "{on}");
    assert_eq!(on["results"][0]["wasTagged"], false, "{on}");
    assert_eq!(keywords_on_server(), 1);
    let rules = f
        .call("mail_folder_tag_rules", json!({ "folderId": inbox }))
        .await;
    assert_eq!(rules["known"], true, "{rules}");
    assert_eq!(rules["notAcceptedTagIds"], json!([]), "{rules}");
    let list = f.call("mail_tags", json!({})).await;
    assert_eq!(list["tags"][0]["conversationCount"], 1, "{list}");
    let own = f
        .call("mail_tag_conversations", json!({ "tagId": tag }))
        .await;
    assert_eq!(num(&own["items"][0]["id"]), conversation, "{own}");
    let places = f.call("mail_tag_places", json!({ "tagId": tag })).await;
    assert_eq!(places["messageCount"], 1, "{places}");

    // Off (Undo): it was there.
    let off = f
        .call(
            "mail_tag_mail",
            json!({ "folderId": inbox, "request": {
                "conversationIds": [conversation], "tagId": tag, "add": false } }),
        )
        .await;
    assert_eq!(off["results"][0]["wasTagged"], true, "{off}");
    assert_eq!(keywords_on_server(), 0);
    // On again, then the tag is removed from the list: the mail keeps it.
    f.call(
        "mail_tag_mail",
        json!({ "folderId": inbox, "request": {
            "conversationIds": [conversation], "tagId": tag, "add": true } }),
    )
    .await;
    let removed = f.call("mail_tag_remove", json!({ "tagId": tag })).await;
    assert_eq!(keywords_on_server(), 1);
    assert_eq!(removed["list"]["tags"], json!([]), "{removed}");
    assert_eq!(
        num(&removed["list"]["recentlyRemoved"][0]["id"]),
        tag,
        "{removed}"
    );
    // While under Recently Removed it is not offered under Found.
    assert_eq!(removed["list"]["found"], json!([]), "{removed}");

    // A removed tag cannot be put on, but can still be taken off.
    let err = f
        .fail(
            "mail_tag_mail",
            json!({ "folderId": inbox, "request": {
                "conversationIds": [conversation], "tagId": tag, "add": true } }),
        )
        .await;
    assert_eq!(err.status, 404, "{err:?}");
    let off = f
        .call(
            "mail_tag_mail",
            json!({ "folderId": inbox, "request": {
                "conversationIds": [conversation], "tagId": tag, "add": false } }),
        )
        .await;
    assert_eq!(off["results"][0]["wasTagged"], true, "{off}");
    assert_eq!(keywords_on_server(), 0);

    // Another owner's tag is not found, like a missing one.
    let engine = f.host.as_ref().unwrap().engine().clone();
    let theirs = engine
        .for_owner(OwnerId::new("user:bob").unwrap())
        .create_tag("Secret".into(), None)
        .await
        .unwrap()
        .unwrap();
    for id in [theirs.id, 9_000] {
        for add in [true, false] {
            let err = f
                .fail(
                    "mail_tag_mail",
                    json!({ "folderId": inbox, "request": {
                        "conversationIds": [conversation], "tagId": id, "add": add } }),
                )
                .await;
            assert_eq!(err.status, 404, "{err:?}");
        }
        let err = f.fail("mail_tag_places", json!({ "tagId": id })).await;
        assert_eq!(err.status, 404, "{err:?}");
    }
    assert_eq!(f.mail.in_flight().count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sent_message_never_carries_the_signature_marker_or_its_name() {
    let f = fixture().await;
    let account = f.synced().await;
    let mut args = send_args(account, "sig-1", BEA);
    args["request"]["html"] = json!(
        "<p>Hi Bea</p><div data-wemailit-signature=\"Private Sig Name\">\
         <div><b>Ada</b></div></div>"
    );
    let sent = f.call("mail_send", args).await;
    assert_eq!(sent["accepted"], json!([BEA]), "{sent}");
    let messages = f.smtp.messages();
    assert_eq!(messages.len(), 1);
    let data = String::from_utf8_lossy(&messages[0].data);
    assert!(data.contains("<div><div><b>Ada</b></div></div>"), "{data}");
    assert!(!data.contains("wemailit-signature"), "{data}");
    assert!(!data.contains("Private Sig Name"), "{data}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sending_saves_a_sent_copy_and_a_repeat_sends_nothing() {
    let f = fixture().await;
    let account = f.synced().await;
    let sent = f
        .call("mail_send", send_args(account, "press-1", BEA))
        .await;
    assert_eq!(sent["accepted"], json!([BEA]), "{sent}");
    assert_eq!(sent["replayed"], false);
    assert_eq!(f.smtp.messages().len(), 1);
    assert_eq!(f.smtp.messages()[0].recipients, vec![BEA.to_owned()]);

    // The Sent copy: saved by now (or still pending), and then asked for.
    let mut copy = f
        .call(
            "mail_sent_copy",
            json!({ "accountId": account, "idempotencyKey": "press-1" }),
        )
        .await;
    for _ in 0..50 {
        if copy["status"] != "pending" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        copy = f
            .call(
                "mail_sent_copy",
                json!({ "accountId": account, "idempotencyKey": "press-1" }),
            )
            .await;
    }
    assert_eq!(copy["status"], "saved", "{copy}");
    assert_eq!(num(&copy["folderId"]), f.folder("sent").await);
    assert_eq!(f.imap.uids("Sent").len(), 1);

    // The same press again: answered from the record, nothing sent.
    let again = f
        .call("mail_send", send_args(account, "press-1", BEA))
        .await;
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!(f.smtp.messages().len(), 1);
    assert_eq!(f.imap.uids("Sent").len(), 1);

    // Unknown keys, and another account's, are not found.
    let e = f
        .fail(
            "mail_sent_copy",
            json!({ "accountId": account, "idempotencyKey": "press-2" }),
        )
        .await;
    assert_eq!(code(&e), "not_found");
    let e = f
        .fail(
            "mail_sent_copy",
            json!({ "accountId": account + 1, "idempotencyKey": "press-1" }),
        )
        .await;
    assert_eq!(code(&e), "not_found");
    assert!(f.mail.in_flight().wait_idle(Duration::from_secs(5)).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_goes_on_when_its_command_is_dropped_and_holds_the_exit() {
    let f = fixture_with(
        &Policy::desktop(),
        FakeSmtpOptions {
            hold_after_data: true,
            ..FakeSmtpOptions::default()
        },
    )
    .await;
    let account = f.account().await;
    let (reached, release) = f.smtp.held().unwrap();
    let mail = f.mail.clone();
    let command = tokio::spawn(async move {
        dispatch(&mail, "mail_send", send_args(account, "press-close", BEA)).await
    });
    reached.notified().await;
    // The window closes: the command's future is dropped mid-send.
    command.abort();
    let _ = command.await;
    assert!(
        f.mail.in_flight().count() > 0,
        "the send must hold the exit"
    );
    assert!(
        !f.mail
            .in_flight()
            .wait_idle(Duration::from_millis(200))
            .await
    );
    // A second send meanwhile is refused: one at a time.
    let e = f
        .fail("mail_send", send_args(account, "press-other", BEA))
        .await;
    assert_eq!(code(&e), "mail_busy");
    assert_eq!(e.retry_after_seconds, Some(5));
    release.notify_one();
    assert!(f.mail.in_flight().wait_idle(Duration::from_secs(20)).await);
    assert_eq!(f.smtp.messages().len(), 1);
    // The outcome was recorded although nobody waited for it.
    let copy = f
        .call(
            "mail_sent_copy",
            json!({ "accountId": account, "idempotencyKey": "press-close" }),
        )
        .await;
    assert_ne!(copy["status"], "unknown", "{copy}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // one table of refusals
async fn arguments_are_checked_before_anything_else() {
    let f = fixture().await;
    let account = f.synced().await;
    let inbox = f.folder("inbox").await;

    // Unknown fields, wrong types, missing fields, a raw value.
    for (name, args) in [
        ("mail_accounts", json!({ "path": "C:/" })),
        (
            "mail_folders",
            json!({ "accountId": account, "host": "evil" }),
        ),
        ("mail_folders", json!({ "accountId": account.to_string() })),
        ("mail_folders", json!({})),
        (
            "mail_conversations",
            json!({ "folderId": inbox, "sql": "1=1" }),
        ),
        (
            "mail_search",
            json!({ "request": { "q": "x", "url": "http://x" } }),
        ),
        (
            "mail_set_flags",
            json!({ "folderId": inbox, "request": { "messageIds": ["1"] } }),
        ),
        (
            "mail_send",
            json!({ "accountId": account, "request": { "idempotencyKey": "k" } }),
        ),
        ("mail_body", json!("not an object")),
    ] {
        let e = f.fail(name, args).await;
        assert_eq!(code(&e), "invalid_body", "{name}");
        assert_eq!(e.status, 400);
    }

    // Zero, negative and foreign ids are "not found".
    for (name, args) in [
        ("mail_folders", json!({ "accountId": 0 })),
        ("mail_folders", json!({ "accountId": -1 })),
        ("mail_folders", json!({ "accountId": account + 100 })),
        ("mail_conversations", json!({ "folderId": 999_999 })),
        ("mail_conversation", json!({ "conversationId": -7 })),
        ("mail_body", json!({ "messageId": 999_999 })),
        ("mail_sync_account", json!({ "accountId": 0 })),
        (
            "mail_set_flags",
            json!({ "folderId": 999_999, "request": { "messageIds": [1], "seen": true } }),
        ),
        (
            "mail_move",
            json!({ "folderId": -1, "request": { "messageIds": [1], "target": "trash" } }),
        ),
        (
            "mail_set_flags",
            json!({ "folderId": inbox, "request": { "messageIds": [0], "seen": true } }),
        ),
    ] {
        let e = f.fail(name, args).await;
        assert_eq!((code(&e), e.status), ("not_found", 404), "{name}");
    }

    // The server's field problems.
    let e = f
        .fail(
            "mail_conversations",
            json!({ "folderId": inbox, "limit": 501 }),
        )
        .await;
    assert_eq!((code(&e), e.status), ("validation_failed", 422));
    assert_eq!(e.fields.as_ref().unwrap()[0].field, "limit");
    let e = f.fail("mail_search", json!({ "request": {} })).await;
    assert_eq!(e.fields.as_ref().unwrap()[0].code, "required");
    let e = f
        .fail(
            "mail_search",
            json!({ "request": { "q": "word ".repeat(11) } }),
        )
        .await;
    assert_eq!(e.fields.as_ref().unwrap()[0].code, "too_long");
    let e = f
        .fail(
            "mail_search",
            json!({ "request": { "q": "x", "limit": 101 } }),
        )
        .await;
    assert_eq!(e.fields.as_ref().unwrap()[0].field, "limit");
    let e = f
        .fail(
            "mail_set_flags",
            json!({ "folderId": inbox, "request": { "messageIds": [1] } }),
        )
        .await;
    assert_eq!(e.fields.as_ref().unwrap()[0].field, "seen");
    let e = f
        .fail(
            "mail_set_flags",
            json!({ "folderId": inbox, "request": { "seen": true } }),
        )
        .await;
    assert_eq!(e.fields.as_ref().unwrap()[0].code, "required");
    let too_many: Vec<i64> = (1..=1001).collect();
    let e = f
        .fail(
            "mail_move",
            json!({ "folderId": inbox, "request": { "messageIds": too_many, "target": "trash" } }),
        )
        .await;
    assert_eq!(e.fields.as_ref().unwrap()[0].code, "too_many");
    let e = f
        .fail(
            "mail_move",
            json!({ "folderId": inbox, "request": { "messageIds": [1], "target": "trash", "targetFolderId": inbox } }),
        )
        .await;
    assert_eq!(e.fields.as_ref().unwrap()[0].field, "target");
    let e = f
        .fail("mail_send", send_args(account, "has space", BEA))
        .await;
    assert_eq!((code(&e), e.status), ("validation_failed", 422));
    let e = f
        .fail("mail_send", send_args(account, "k-bad", "not-an-address"))
        .await;
    assert_eq!(code(&e), "validation_failed");

    // Oversized arguments.
    let big = "x".repeat(70 * 1024);
    let e = f
        .fail("mail_search", json!({ "request": { "q": big } }))
        .await;
    assert_eq!((code(&e), e.status), ("payload_too_large", 413));

    // Not a mail command.
    assert_eq!(
        code(&f.fail("mail_add_account", json!({})).await),
        "not_found"
    );
    assert_eq!(f.smtp.messages().len(), 0, "nothing was sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_limits_refuse_a_runaway_loop() {
    let minute = Duration::from_secs(60);
    let mut policy = Policy::desktop();
    policy.syncs = WindowLimit {
        max: 2,
        window: minute,
    };
    policy.actions = WindowLimit {
        max: 2,
        window: minute,
    };
    policy.searches = WindowLimit {
        max: 2,
        window: minute,
    };
    policy.sends = WindowLimit {
        max: 1,
        window: minute,
    };
    let f = fixture_with(&policy, FakeSmtpOptions::default()).await;
    let account = f.synced().await;
    f.call("mail_sync_account", json!({ "accountId": account }))
        .await;
    let e = f
        .fail("mail_sync_account", json!({ "accountId": account }))
        .await;
    assert_eq!((code(&e), e.status), ("rate_limited", 429));
    assert!(e.retry_after_seconds.unwrap() > 0);

    for _ in 0..2 {
        f.call("mail_search", json!({ "request": { "q": "invoice" } }))
            .await;
    }
    let e = f
        .fail("mail_search", json!({ "request": { "q": "invoice" } }))
        .await;
    assert_eq!(code(&e), "rate_limited");

    // Actions count before anything is looked at, unknown folders too.
    for _ in 0..2 {
        let e = f
            .fail(
                "mail_set_flags",
                json!({ "folderId": 999_999, "request": { "messageIds": [1], "seen": true } }),
            )
            .await;
        assert_eq!(code(&e), "not_found");
    }
    let e = f
        .fail(
            "mail_set_flags",
            json!({ "folderId": 999_999, "request": { "messageIds": [1], "seen": true } }),
        )
        .await;
    assert_eq!(code(&e), "rate_limited");

    f.call("mail_send", send_args(account, "one", BEA)).await;
    let e = f.fail("mail_send", send_args(account, "two", BEA)).await;
    assert_eq!(code(&e), "rate_limited");
    // A repeat of the send that went out still learns its outcome.
    let again = f.call("mail_send", send_args(account, "one", BEA)).await;
    assert_eq!(again["replayed"], true);
    assert_eq!(f.smtp.messages().len(), 1);
    assert!(f.mail.in_flight().wait_idle(Duration::from_secs(5)).await);
}

/// A mail from Mira with a `text/calendar` invitation to "Launch".
fn invitation_mail() -> Vec<u8> {
    let calendar = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nMETHOD:REQUEST\r\n\
                    BEGIN:VEVENT\r\nUID:launch\r\nDTSTAMP:20261120T080000Z\r\nSEQUENCE:0\r\n\
                    SUMMARY:Launch\r\nDTSTART:20261125T150000Z\r\nDTEND:20261125T160000Z\r\n\
                    ORGANIZER;CN=Mira:mailto:mira@example.com\r\n\
                    ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:ada@example.com\r\n\
                    END:VEVENT\r\nEND:VCALENDAR";
    format!(
        "From: Mira <mira@example.com>\r\nTo: {ADA}\r\nSubject: Invitation: Launch\r\n\
         Message-ID: <inv1@example.com>\r\nDate: Mon, 23 Nov 2026 09:00:00 +0000\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nYou are invited.\r\n\
         --b\r\nContent-Type: text/calendar; charset=utf-8; method=REQUEST\r\n\r\n\
         {calendar}\r\n--b--\r\n"
    )
    .into_bytes()
}

/// Calendar round three through the desktop commands: the invitation card
/// of a mail, its answer (sent through the sending limits, to the organizer
/// only), and the order of the checks: the windows, then the id (a missing
/// one answers exactly like a foreign one), then the request, then a
/// calendar named in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn an_invitation_is_read_and_answered_through_the_commands() {
    let mut policy = Policy::desktop();
    policy.sends = WindowLimit {
        max: 1,
        window: Duration::from_secs(600),
    };
    let f = fixture_with(&policy, FakeSmtpOptions::default()).await;
    f.imap.add_raw_message("INBOX", &invitation_mail());
    f.synced().await;
    let inbox = f.folder("inbox").await;
    let page = f
        .call("mail_conversations", json!({ "folderId": inbox }))
        .await;
    let message_of = |subject: &str| {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["subject"] == subject)
            .unwrap_or_else(|| panic!("{subject} in {page}"))["id"]
            .clone()
    };
    let (launch, plain) = (
        message_of("Invitation: Launch"),
        message_of("Quarterly invoice"),
    );
    let mut ids = Vec::new();
    for conversation in [launch, plain] {
        let c = f
            .call(
                "mail_conversation",
                json!({ "conversationId": num(&conversation) }),
            )
            .await;
        ids.push(num(&c["messages"][0]["id"]));
    }
    let (message, plain) = (ids[0], ids[1]);

    // Reading changes and sends nothing.
    let card = f
        .call("mail_message_invitation", json!({ "messageId": message }))
        .await["invitation"]
        .clone();
    assert_eq!(card["kind"], "new", "{card}");
    assert_eq!(card["method"], "request");
    assert_eq!(card["summary"], "Launch");
    assert_eq!(card["messageId"], message.to_string());
    assert_eq!(card["organizer"]["address"], "mira@example.com");
    assert_eq!(card["senderMatches"], true);
    assert_eq!(card["replyBy"], "wemailit");
    assert_eq!(card["actions"]["answer"], true);
    assert_eq!(f.smtp.messages().len(), 0, "nothing was sent");
    // A plain mail has no card.
    let none = f
        .call("mail_message_invitation", json!({ "messageId": plain }))
        .await;
    assert_eq!(none["invitation"], Value::Null);

    // A missing message is not found before its request is read, for
    // every command; a malformed request of a real one is not a request.
    for name in [
        "mail_message_invitation_answer",
        "mail_message_invitation_update",
        "mail_message_invitation_remove",
        "mail_message_invitation_add",
    ] {
        for missing in [json!(987_654_321), json!(0), json!("1")] {
            let e = f
                .fail(name, json!({ "messageId": missing, "request": { "x": 1 } }))
                .await;
            assert_eq!(e, CommandError::not_found(), "{name} {missing}");
        }
        let e = f
            .fail(name, json!({ "messageId": message, "request": { "x": 1 } }))
            .await;
        assert_eq!(code(&e), "invalid_body", "{name}");
    }
    let e = f
        .fail(
            "mail_message_invitation",
            json!({ "messageId": 987_654_321 }),
        )
        .await;
    assert_eq!(e, CommandError::not_found());
    // An event that is not one of Ada's, for an answer and a delete that
    // would tell the organizer.
    let e = f
        .fail(
            "mail_calendar_event_answer",
            json!({ "eventId": 987_654_321, "request": { "x": 1 } }),
        )
        .await;
    assert_eq!(e, CommandError::not_found());
    let e = f
        .fail(
            "mail_calendar_event_delete",
            json!({ "eventId": 987_654_321, "request": { "revision": "\"1\"" } }),
        )
        .await;
    assert_eq!(e, CommandError::not_found());
    // A move of an event that is not Ada's, before its request is read.
    let e = f
        .fail(
            "mail_calendar_event_transfer",
            json!({ "eventId": 987_654_321, "request": { "x": 1 } }),
        )
        .await;
    assert_eq!(e, CommandError::not_found());
    // A split of a series that is not Ada's, before its request is read.
    let e = f
        .fail(
            "mail_calendar_event_split",
            json!({ "eventId": 987_654_321, "request": { "x": 1 } }),
        )
        .await;
    assert_eq!(e, CommandError::not_found());
    // An open move that is not Ada's.
    let e = f
        .fail(
            "mail_calendar_transfer_resolve",
            json!({ "transferId": 987_654_321, "request": { "choice": "keep_both" } }),
        )
        .await;
    assert_eq!(e, CommandError::not_found());
    // Busy times through a calendar that is not Ada's, before the request is
    // read (nothing is asked of any server).
    for calendar in [json!(987_654_321), json!(0), json!("7")] {
        let e = f
            .fail(
                "mail_calendar_free_busy",
                json!({ "calendarId": calendar, "request": { "x": 1 } }),
            )
            .await;
        assert_eq!(e, CommandError::not_found(), "{calendar}");
    }

    // A calendar that is not Ada's is not found, as a number or a string.
    for calendar in [json!(987_654_321), json!("987654321"), json!("x")] {
        let e = f
            .fail(
                "mail_message_invitation_answer",
                json!({
                    "messageId": message,
                    "request": { "answer": "accepted", "calendarId": calendar }
                }),
            )
            .await;
        assert_eq!(e, CommandError::not_found(), "{calendar}");
    }
    // Another answer than the three is refused on its field.
    let e = f
        .fail(
            "mail_message_invitation_answer",
            json!({ "messageId": message, "request": { "answer": "delegated" } }),
        )
        .await;
    assert_eq!(code(&e), "validation_failed");
    assert_eq!(f.smtp.messages().len(), 0, "nothing was sent");

    // Declined: nothing added, the answer sent to Mira only.
    let done = f
        .call(
            "mail_message_invitation_answer",
            json!({ "messageId": message, "request": { "answer": "declined" } }),
        )
        .await;
    assert_eq!(done["outcome"], "sent", "{done}");
    assert_eq!(done["sent"], true);
    assert_eq!(done["eventId"], Value::Null);
    let sent = f.smtp.messages();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].recipients, vec!["mira@example.com".to_owned()]);
    let data = String::from_utf8_lossy(&sent[0].data);
    assert!(data.contains("METHOD:REPLY"), "{data}");

    // That answer counted as a send: the next one waits, before anything.
    let e = f
        .fail(
            "mail_message_invitation_answer",
            json!({ "messageId": message, "request": { "answer": "declined" } }),
        )
        .await;
    assert_eq!((code(&e), e.status), ("rate_limited", 429));
    // The engine checks the limits only for an answer it would send: an
    // event that is not Ada's is still not found.
    let e = f
        .fail(
            "mail_calendar_event_answer",
            json!({ "eventId": 987_654_321, "request": { "answer": "accepted" } }),
        )
        .await;
    assert_eq!(e, CommandError::not_found());
    assert_eq!(f.smtp.messages().len(), 1);
    // A delete checks the sending limits only for a decline it would send:
    // an event that is not Ada's is still not found.
    let e = f
        .fail(
            "mail_calendar_event_delete",
            json!({ "eventId": 987_654_321, "request": { "revision": "\"1\"", "tell": true } }),
        )
        .await;
    assert_eq!(e, CommandError::not_found());
    // Reading the card is not a send.
    f.call("mail_message_invitation", json!({ "messageId": message }))
        .await;
    assert!(f.mail.in_flight().wait_idle(Duration::from_secs(5)).await);
}

/// Load Images has a rate window like the server's `mail_images`: every
/// request counts before anything is looked at, also one for no message.
#[tokio::test]
async fn load_images_requests_are_rate_limited() {
    let policy = Policy {
        image_loads: WindowLimit {
            max: 2,
            window: Duration::from_secs(60),
        },
        ..Policy::desktop()
    };
    let mail = MailHost::with_policy(None, policy);
    for _ in 0..2 {
        let e = dispatch(&mail, "mail_load_images", json!({ "messageId": 1 }))
            .await
            .unwrap_err();
        assert_eq!(code(&e), "internal");
    }
    let e = dispatch(&mail, "mail_load_images", json!({ "messageId": 1 }))
        .await
        .unwrap_err();
    assert_eq!((code(&e), e.status), ("rate_limited", 429));
    assert_eq!(Policy::desktop().image_loads.max, 30);
}

#[tokio::test]
async fn without_an_engine_the_commands_fail_with_internal() {
    let mail = MailHost::new(None);
    let e = dispatch(&mail, "mail_accounts", json!({}))
        .await
        .unwrap_err();
    assert_eq!((code(&e), e.status), ("internal", 500));
}

/// The Save dialog of the tests: answers with a fixed path (or cancels) and
/// remembers the names it was asked to suggest.
#[derive(Debug, Default)]
struct TestDialog {
    answer: std::sync::Mutex<Option<PathBuf>>,
    suggested: std::sync::Mutex<Vec<String>>,
}

impl TestDialog {
    fn answer(&self, path: Option<PathBuf>) {
        *self.answer.lock().unwrap() = path;
    }

    fn suggested(&self) -> Vec<String> {
        self.suggested.lock().unwrap().clone()
    }
}

impl SaveDialog for TestDialog {
    fn choose(&self, suggested_name: &str) -> Option<PathBuf> {
        self.suggested
            .lock()
            .unwrap()
            .push(suggested_name.to_owned());
        self.answer.lock().unwrap().clone()
    }
}

fn folder_entries(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

impl Fixture {
    /// The id of the first message of the conversation with this subject.
    async fn message(&self, subject: &str) -> i64 {
        let inbox = self.folder("inbox").await;
        let page = self
            .call("mail_conversations", json!({ "folderId": inbox }))
            .await;
        let conversation = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["subject"] == subject)
            .unwrap_or_else(|| panic!("no {subject} in {page}"));
        let conversation = self
            .call(
                "mail_conversation",
                json!({ "conversationId": num(&conversation["id"]) }),
            )
            .await;
        num(&conversation["messages"][0]["id"])
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saving_an_attachment_writes_only_where_the_person_chose() {
    let f = fixture().await;
    let dialog = Arc::new(TestDialog::default());
    f.mail.set_save_dialog(dialog.clone());
    f.synced().await;
    let message = f.message("Holiday photos").await;
    let out = f.dir.join("saved");
    std::fs::create_dir_all(&out).unwrap();
    let out = std::path::absolute(out).unwrap();
    let save = |args: Value| attachments::dispatch(&f.mail, "mail_save_attachment", args);

    // Saved: the attachment's bytes under the chosen name, nothing else.
    let target = out.join("chosen name.pdf");
    dialog.answer(Some(target.clone()));
    let saved = save(json!({ "messageId": message, "index": 0 }))
        .await
        .unwrap();
    assert_eq!(saved, json!({ "status": "saved" }));
    assert_eq!(std::fs::read(&target).unwrap(), b"%PDF-1.4\n");
    assert_eq!(folder_entries(&out), ["chosen name.pdf"]);
    // The engine's cleaned name was suggested.
    assert_eq!(dialog.suggested(), ["a.pdf"]);
    // Saving does not mark the message read on the mail server.
    let uid = *f.imap.uids("INBOX").last().unwrap();
    assert!(!f
        .imap
        .flags("INBOX", uid)
        .unwrap()
        .iter()
        .any(|flag| flag.eq_ignore_ascii_case("\\Seen")));

    // Cancelled: a normal answer, nothing written.
    dialog.answer(None);
    let cancelled = save(json!({ "messageId": message, "index": 0 }))
        .await
        .unwrap();
    assert_eq!(cancelled, json!({ "status": "cancelled" }));
    assert_eq!(folder_entries(&out), ["chosen name.pdf"]);

    // A folder that does not exist: an error, and nothing written anywhere.
    dialog.answer(Some(out.join("missing").join("a.pdf")));
    let e = save(json!({ "messageId": message, "index": 0 }))
        .await
        .unwrap_err();
    assert_eq!((code(&e), e.status), ("internal", 500));
    // A fixed text: no path, no name.
    assert_eq!(
        e.message,
        "The attachment could not be saved there. Choose another folder and try again."
    );
    assert_eq!(folder_entries(&out), ["chosen name.pdf"]);

    // Unknown attachments and messages, and malformed ids, are "not found"
    // before any dialog opens.
    let asked = dialog.suggested().len();
    for args in [
        json!({ "messageId": message, "index": 1 }),
        json!({ "messageId": message, "index": -1 }),
        json!({ "messageId": message, "index": 4_294_967_296_i64 }),
        json!({ "messageId": 999_999, "index": 0 }),
        json!({ "messageId": 0, "index": 0 }),
    ] {
        let e = save(args.clone()).await.unwrap_err();
        assert_eq!((code(&e), e.status), ("not_found", 404), "{args}");
    }
    // Paths and names from the window are refused outright.
    for args in [
        json!({ "messageId": message, "index": 0, "path": "C:\\Windows\\x.pdf" }),
        json!({ "messageId": message, "index": 0, "fileName": "x.exe" }),
        json!({ "messageId": message }),
    ] {
        let e = save(args.clone()).await.unwrap_err();
        assert_eq!((code(&e), e.status), ("invalid_body", 400), "{args}");
    }
    assert_eq!(dialog.suggested().len(), asked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attachment_saves_are_rate_limited_and_need_a_dialog() {
    let policy = Policy {
        downloads: WindowLimit {
            max: 1,
            window: Duration::from_secs(60),
        },
        ..Policy::desktop()
    };
    let f = fixture_with(&policy, FakeSmtpOptions::default()).await;
    f.synced().await;
    let message = f.message("Holiday photos").await;
    let args = json!({ "messageId": message, "index": 0 });
    // Without a dialog (never in the app): internal, and it counted.
    let e = attachments::dispatch(&f.mail, "mail_save_attachment", args.clone())
        .await
        .unwrap_err();
    assert_eq!(code(&e), "internal");
    let dialog = Arc::new(TestDialog::default());
    f.mail.set_save_dialog(dialog.clone());
    let e = attachments::dispatch(&f.mail, "mail_save_attachment", args)
        .await
        .unwrap_err();
    assert_eq!((code(&e), e.status), ("rate_limited", 429));
    assert_eq!(dialog.suggested(), Vec::<String>::new());
    let e = attachments::dispatch(&f.mail, "mail_drop_tables", json!({}))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "not_found");
}

/// A message with four listed attachments (two named `photo.jpg`) and one
/// picture shown in the text, which Save All leaves to Pictures.
const PACK_MAIL: &str = "From: Sam <sam@example.net>\r\n\
To: Ada <ada@example.com>\r\n\
Subject: Planning pack\r\n\
Message-ID: <pack-1@example.net>\r\n\
Date: Thu, 3 Dec 2026 16:40:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"p1\"\r\n\
\r\n\
--p1\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Everything for Monday.\r\n\
--p1\r\n\
Content-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=\"plan.pdf\"\r\n\
\r\n\
%PDF-plan\r\n\
--p1\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=\"notes.txt\"\r\n\
\r\n\
notes\r\n\
--p1\r\n\
Content-Type: image/jpeg\r\n\
Content-Disposition: attachment; filename=\"photo.jpg\"\r\n\
\r\n\
first\r\n\
--p1\r\n\
Content-Type: image/jpeg\r\n\
Content-Disposition: attachment; filename=\"PHOTO.jpg\"\r\n\
\r\n\
second\r\n\
--p1\r\n\
Content-Type: image/png\r\n\
Content-Disposition: inline; filename=\"logo.png\"\r\n\
Content-ID: <logo@example.net>\r\n\
\r\n\
logo\r\n\
--p1--\r\n";

/// The folder choice of the tests: answers with a fixed folder (or cancels)
/// and remembers how many attachments it was asked for.
/// It can also stay open until the test closes it ([`TestFolders::hold`]), so
/// a run can be met while its dialog is open.
#[derive(Debug, Default)]
struct TestFolders {
    answer: std::sync::Mutex<Option<PathBuf>>,
    asked: std::sync::Mutex<Vec<usize>>,
    hold: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl TestFolders {
    fn answer(&self, folder: Option<PathBuf>) {
        *self.answer.lock().unwrap() = folder;
    }

    fn asked(&self) -> Vec<usize> {
        self.asked.lock().unwrap().clone()
    }

    /// The next dialog stays open until the returned sender sends.
    fn hold(&self) -> std::sync::mpsc::Sender<()> {
        let (send, receive) = std::sync::mpsc::channel();
        *self.hold.lock().unwrap() = Some(receive);
        send
    }
}

impl wemailit_desktop_lib::commands::pictures::FolderDialog for TestFolders {
    fn choose(&self) -> Option<PathBuf> {
        panic!("Save All for attachments asks with its own title");
    }

    fn choose_for_attachments(&self, count: usize) -> Option<PathBuf> {
        self.asked.lock().unwrap().push(count);
        let held = self.hold.lock().unwrap().take();
        if let Some(wait) = held {
            let _ = wait.recv_timeout(Duration::from_secs(30));
        }
        self.answer.lock().unwrap().clone()
    }
}

async fn save_all_progress(f: &Fixture, message: i64) -> Value {
    attachments::dispatch(
        &f.mail,
        "mail_save_attachments_progress",
        json!({ "messageId": message }),
    )
    .await
    .unwrap()
}

fn saved_rows(view: &Value) -> Vec<(String, String, String)> {
    view["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["savedAs"].as_str().unwrap_or("-").to_owned(),
                f["state"].as_str().unwrap().to_owned(),
                f["note"].as_str().unwrap_or("-").to_owned(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn save_all_writes_each_attachment_into_the_folder_and_never_replaces() {
    let f = fixture().await;
    let folders = Arc::new(TestFolders::default());
    f.mail.set_folder_dialog(folders.clone());
    f.imap.add_raw_message("INBOX", PACK_MAIL.as_bytes());
    f.synced().await;
    let message = f.message("Planning pack").await;
    let out = std::path::absolute(f.dir.join("Projects")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    // A file of the same name is already there and must stay as it is.
    std::fs::write(out.join("plan.pdf"), b"mine").unwrap();
    let run = |args: Value| attachments::dispatch(&f.mail, "mail_save_attachments", args);

    // Try Again with nothing to try: refused, no dialog.
    let e = run(json!({ "messageId": message, "again": "same_folder" }))
        .await
        .unwrap_err();
    assert_eq!(e.status, 409, "{e:?}");

    // Cancelled: a normal answer, nothing written.
    folders.answer(None);
    let cancelled = run(json!({ "messageId": message })).await.unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(folder_entries(&out), ["plan.pdf"]);

    folders.answer(Some(out.clone()));
    let done = run(json!({ "messageId": message })).await.unwrap();
    assert_eq!(done["status"], "done", "{done}");
    // Only the folder's own name reaches the window, never its path.
    assert_eq!(done["folder"], "Projects");
    assert_eq!(
        saved_rows(&done),
        [
            (
                "plan (2).pdf".into(),
                "saved".into(),
                "already_there".into()
            ),
            ("notes.txt".into(), "saved".into(), "-".into()),
            ("photo.jpg".into(), "saved".into(), "-".into()),
            ("PHOTO (2).jpg".into(), "saved".into(), "same_name".into()),
        ]
    );
    assert_eq!(done["files"][3]["sameNameAs"], "PHOTO.jpg");
    // Four listed attachments: the picture shown in the text is not one.
    assert_eq!(folders.asked(), [4, 4]);
    assert_eq!(
        folder_entries(&out),
        [
            "PHOTO (2).jpg",
            "notes.txt",
            "photo.jpg",
            "plan (2).pdf",
            "plan.pdf"
        ]
    );
    assert_eq!(std::fs::read(out.join("plan.pdf")).unwrap(), b"mine");
    assert_eq!(
        std::fs::read(out.join("plan (2).pdf")).unwrap(),
        b"%PDF-plan"
    );
    assert_eq!(std::fs::read(out.join("PHOTO (2).jpg")).unwrap(), b"second");
    // Nothing is left to try once everything is saved.
    let e = run(json!({ "messageId": message, "again": "same_folder" }))
        .await
        .unwrap_err();
    assert_eq!(e.status, 409, "{e:?}");
    // Not running; the last result is remembered for the message shown again.
    let progress = save_all_progress(&f, message).await;
    assert_eq!(progress["running"], false);
    assert_eq!(progress["result"], done);

    // A folder that cannot be written to stops at once; nothing is written.
    let gone = out.join("gone");
    folders.answer(Some(gone.clone()));
    let failed = run(json!({ "messageId": message })).await.unwrap();
    assert_eq!(failed["status"], "folder_failed", "{failed}");
    assert_eq!(
        saved_rows(&failed),
        [
            ("-".into(), "failed".into(), "folder".into()),
            ("-".into(), "waiting".into(), "-".into()),
            ("-".into(), "waiting".into(), "-".into()),
            ("-".into(), "waiting".into(), "-".into()),
        ]
    );
    assert!(!gone.exists());

    // Choose Another Folder…: the four go into the new one, asked once more.
    let other = std::path::absolute(f.dir.join("Other")).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    folders.answer(Some(other.clone()));
    let again = run(json!({ "messageId": message, "again": "other_folder" }))
        .await
        .unwrap();
    assert_eq!(again["status"], "done", "{again}");
    assert_eq!(
        (again["folder"].as_str(), again["retried"].as_u64()),
        (Some("Other"), Some(4))
    );
    assert_eq!(
        folder_entries(&other),
        ["PHOTO (2).jpg", "notes.txt", "photo.jpg", "plan.pdf"]
    );
    assert_eq!(folders.asked(), [4, 4, 4, 4]);
    // Every saved file is in Other (the folder that failed held none).
    assert_eq!(again["allInFolder"], true);
}

/// Hostile names from the sender, written to disk through the real command:
/// every file lands in the chosen folder only, under a name Windows takes as a
/// plain file name, with nothing written beside the folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn save_all_writes_hostile_names_into_the_folder_only() {
    const HOSTILE_MAIL: &str = "From: Sam <sam@example.net>\r\n\
To: Ada <ada@example.com>\r\n\
Subject: Hostile names\r\n\
Message-ID: <hostile-1@example.net>\r\n\
Date: Thu, 3 Dec 2026 16:40:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"h1\"\r\n\
\r\n\
--h1\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Look.\r\n\
--h1\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=\"../../escape.txt\"\r\n\
\r\n\
one\r\n\
--h1\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename*=utf-8''..%5C..%5CWindows%5Cevil.dll\r\n\
\r\n\
two\r\n\
--h1\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=\"CON.txt\"\r\n\
\r\n\
three\r\n\
--h1\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=\"report.txt:hidden\"\r\n\
\r\n\
four\r\n\
--h1\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename*=utf-8''invoice%E2%80%AEfdp.exe\r\n\
\r\n\
five\r\n\
--h1\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=\"C:\\\\Windows\\\\win.ini\"\r\n\
\r\n\
six\r\n\
--h1--\r\n";
    let f = fixture().await;
    let folders = Arc::new(TestFolders::default());
    f.mail.set_folder_dialog(folders.clone());
    f.imap.add_raw_message("INBOX", HOSTILE_MAIL.as_bytes());
    f.synced().await;
    let message = f.message("Hostile names").await;
    let root = std::path::absolute(f.dir.join("root")).unwrap();
    let out = root.join("chosen");
    std::fs::create_dir_all(&out).unwrap();
    folders.answer(Some(out.clone()));
    let done = attachments::dispatch(
        &f.mail,
        "mail_save_attachments",
        json!({ "messageId": message }),
    )
    .await
    .unwrap();
    assert_eq!(done["status"], "done", "{done}");
    let rows = saved_rows(&done);
    assert_eq!(rows.len(), 6, "{done}");
    assert!(rows.iter().all(|(_, state, _)| state == "saved"), "{done}");
    let names = folder_entries(&out);
    assert_eq!(names.len(), 6, "{names:?}");
    for name in &names {
        assert!(
            attachments::is_windows_safe_name(name),
            "not a plain Windows name: {name:?}"
        );
        assert!(!name.contains(['/', '\\', ':', '\u{202E}']), "{name:?}");
        assert!(!name.to_ascii_lowercase().ends_with(".part"), "{name:?}");
        assert!(!name.eq_ignore_ascii_case("CON.txt"), "{name:?}");
    }
    // Each row names a file that is really in the folder.
    for (saved_as, _, _) in &rows {
        assert!(names.contains(saved_as), "{saved_as:?} not in {names:?}");
    }
    // Nothing beside the chosen folder, and nothing above it.
    assert_eq!(folder_entries(&root), ["chosen"]);
    assert!(!f.dir.join("escape.txt").exists());
}

/// A second call while a Save All of the same message runs (its folder dialog
/// open) is refused at once and opens no second dialog; Stop on that real run
/// stops it before its first file, so nothing is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn save_all_refuses_a_second_call_and_stops_a_real_run() {
    let f = fixture().await;
    let folders = Arc::new(TestFolders::default());
    f.mail.set_folder_dialog(folders.clone());
    f.imap.add_raw_message("INBOX", PACK_MAIL.as_bytes());
    f.synced().await;
    let message = f.message("Planning pack").await;
    let out = std::path::absolute(f.dir.join("Stopped")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    folders.answer(Some(out.clone()));
    let close = folders.hold();
    let host = f.mail.clone();
    let first = tokio::spawn(async move {
        attachments::dispatch(
            &host,
            "mail_save_attachments",
            json!({ "messageId": message }),
        )
        .await
    });
    // Wait until its dialog is open.
    for _ in 0..200 {
        if !folders.asked().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(folders.asked(), [4]);
    // Running, no folder yet.
    let progress = save_all_progress(&f, message).await;
    assert_eq!(progress["running"], true, "{progress}");
    assert!(progress.get("folder").is_none(), "{progress}");
    // A second call: refused, no second dialog.
    let e = attachments::dispatch(
        &f.mail,
        "mail_save_attachments",
        json!({ "messageId": message }),
    )
    .await
    .unwrap_err();
    assert_eq!((e.status, e.code.as_str()), (429, "mail_busy"), "{e:?}");
    // Try Again meanwhile: refused the same way, the run untouched.
    let e = attachments::dispatch(
        &f.mail,
        "mail_save_attachments",
        json!({ "messageId": message, "again": "same_folder" }),
    )
    .await
    .unwrap_err();
    assert_eq!(e.status, 429, "{e:?}");
    assert_eq!(folders.asked(), [4]);
    // Stop, then the dialog closes with a folder: nothing is written.
    let stopping = attachments::dispatch(
        &f.mail,
        "mail_save_attachments_stop",
        json!({ "messageId": message }),
    )
    .await
    .unwrap();
    assert_eq!(stopping, json!({ "stopping": true }));
    close.send(()).unwrap();
    let stopped = first.await.unwrap().unwrap();
    assert_eq!(stopped["status"], "stopped", "{stopped}");
    assert!(saved_rows(&stopped)
        .iter()
        .all(|(_, state, _)| state == "waiting"));
    assert_eq!(folder_entries(&out), Vec::<String>::new());
    // Save The Other 4 then writes them, into the same folder, with no dialog.
    let rest = attachments::dispatch(
        &f.mail,
        "mail_save_attachments",
        json!({ "messageId": message, "again": "same_folder" }),
    )
    .await
    .unwrap();
    assert_eq!(
        (rest["status"].as_str(), rest["retried"].as_u64()),
        (Some("done"), Some(4))
    );
    assert_eq!(folder_entries(&out).len(), 4);
    assert_eq!(folders.asked(), [4]);
}

/// Try Again is kept per message: a Save All of another message does not take
/// it away; Try Again for a message with nothing waiting is refused and writes
/// nothing; a name that cannot be used fails only that file; locking the app
/// forgets what waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn save_all_keeps_try_again_per_message() {
    let f = fixture().await;
    let folders = Arc::new(TestFolders::default());
    f.mail.set_folder_dialog(folders.clone());
    f.imap.add_raw_message("INBOX", PACK_MAIL.as_bytes());
    let second = PACK_MAIL
        .replace("Planning pack", "Second pack")
        .replace("pack-1@", "pack-2@");
    f.imap.add_raw_message("INBOX", second.as_bytes());
    f.synced().await;
    let a = f.message("Planning pack").await;
    let b = f.message("Second pack").await;
    let run = |args: Value| attachments::dispatch(&f.mail, "mail_save_attachments", args);

    // A: notes.txt cannot be given its name or any numbered name (folders of
    // those names are in the way); the run goes on past it.
    let first = std::path::absolute(f.dir.join("First")).unwrap();
    std::fs::create_dir_all(first.join("notes.txt")).unwrap();
    for n in 2..=101 {
        std::fs::create_dir_all(first.join(format!("notes ({n}).txt"))).unwrap();
    }
    folders.answer(Some(first.clone()));
    let partly = run(json!({ "messageId": a })).await.unwrap();
    assert_eq!(partly["status"], "done", "{partly}");
    assert_eq!(
        saved_rows(&partly)[1],
        ("-".into(), "failed".into(), "name".into())
    );
    assert_eq!(saved_rows(&partly)[3].1, "saved");

    // B: everything saved, elsewhere. A's Try Again stays.
    let elsewhere = std::path::absolute(f.dir.join("Elsewhere")).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    folders.answer(Some(elsewhere.clone()));
    let all_b = run(json!({ "messageId": b })).await.unwrap();
    assert_eq!(all_b["status"], "done", "{all_b}");
    // Try Again for B: nothing waits; refused, nothing written, no dialog.
    let asked = folders.asked().len();
    let e = run(json!({ "messageId": b, "again": "other_folder" }))
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.message.as_str()),
        (409, "Nothing is waiting to be saved again. Press Save All.")
    );
    assert_eq!(folders.asked().len(), asked);
    assert_eq!(folder_entries(&elsewhere).len(), 4);

    // A's Try Again into another folder: the dialog counts the one file left;
    // the earlier three stay where they were, which the answer says.
    let later = std::path::absolute(f.dir.join("Later")).unwrap();
    std::fs::create_dir_all(&later).unwrap();
    folders.answer(Some(later.clone()));
    let again = run(json!({ "messageId": a, "again": "other_folder" }))
        .await
        .unwrap();
    assert_eq!(again["status"], "done", "{again}");
    assert_eq!(again["retried"], 1);
    assert_eq!(again["allInFolder"], false);
    assert_eq!(folders.asked().last(), Some(&1));
    assert_eq!(folder_entries(&later), ["notes.txt"]);

    // A Try Again left waiting is forgotten when the app locks.
    std::fs::create_dir_all(later.join("plan.pdf")).unwrap();
    for n in 2..=101 {
        std::fs::create_dir_all(later.join(format!("plan ({n}).pdf"))).unwrap();
    }
    folders.answer(Some(later.clone()));
    let waits = run(json!({ "messageId": b })).await.unwrap();
    assert_eq!(saved_rows(&waits)[0].2, "name", "{waits}");
    assert!(save_all_progress(&f, b).await.get("result").is_some());
    assert!(f.mail.set_locked(true));
    assert!(f.mail.set_locked(false));
    assert!(save_all_progress(&f, b).await.get("result").is_none());
    let e = run(json!({ "messageId": b, "again": "same_folder" }))
        .await
        .unwrap_err();
    assert_eq!(e.status, 409, "{e:?}");
}

const HTML_MAIL: &str = "From: Bea <bea@example.net>\r\n\
To: Ada <ada@example.com>\r\n\
Subject: Newsletter\r\n\
Message-ID: <news-1@example.net>\r\n\
Date: Mon, 2 Mar 2026 10:00:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/alternative; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Hello in text.\r\n\
--b1\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<html><body><h1>Hello</h1><script>alert(1)</script>\
<img src=\"https://tracker.example/pixel.gif\" alt=\"pixel\">\
<a href=\"https://example.org/offer\" target=\"_top\">Offer</a>\
<a href=\"javascript:alert(1)\">Bad</a></body></html>\r\n\
--b1--\r\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mail_frame_serves_the_sanitised_document_with_the_servers_headers() {
    use tauri::http::{Method, Uri};
    use wemailit_core::frame_document::{frame_csp_for, FRAME_HEADERS};

    let f = fixture().await;
    f.imap.add_raw_message("INBOX", HTML_MAIL.as_bytes());
    f.synced().await;
    let html = f.message("Newsletter").await;
    let text = f.message("Quarterly invoice").await;
    let app = "http://tauri.localhost";
    let get = |id: String| {
        let uri: Uri = format!("http://wemailit-mail.localhost/{id}")
            .parse()
            .unwrap();
        let mail = f.mail.clone();
        async move { mail_frame::answer(Some(&mail), app, &Method::GET, &uri).await }
    };

    let res = get(html.to_string()).await;
    assert_eq!(res.status(), 200);
    for (name, value) in FRAME_HEADERS {
        assert_eq!(res.headers()[name], value, "{name}");
    }
    assert_eq!(
        res.headers()["content-security-policy"],
        frame_csp_for(app).as_str()
    );
    let body = String::from_utf8(res.body().clone()).unwrap();
    assert!(body.starts_with("<!DOCTYPE html>"), "{body}");
    assert!(body.contains("<h1>Hello</h1>"), "{body}");
    assert!(
        !body.contains("<script") && !body.contains("alert(1)"),
        "{body}"
    );
    assert!(
        !body.contains("tracker.example"),
        "remote images stay blocked: {body}"
    );
    assert!(!body.contains("javascript:"), "{body}");
    assert!(
        body.contains("href=\"https://example.org/offer\""),
        "{body}"
    );
    assert!(body.contains("target=\"_blank\""), "{body}");
    assert!(!body.contains("_top"), "{body}");
    // The body command reports the same document as shown, one image blocked.
    let status = f.call("mail_body", json!({ "messageId": html })).await;
    assert_eq!(status["html"]["status"], "ready", "{status}");

    // A text-only message: its text, escaped, in the same document.
    let res = get(text.to_string()).await;
    assert_eq!(res.status(), 200);
    let body = String::from_utf8(res.body().clone()).unwrap();
    assert!(
        body.contains("<pre class=\"wm-text\">Please pay soon."),
        "{body}"
    );

    // Another owner's or a missing message: the same 404 document.
    let res = get("999999".into()).await;
    assert_eq!(res.status(), 404);
    let body = String::from_utf8(res.body().clone()).unwrap();
    assert!(body.contains("Not found."), "{body}");
    // Not a plain id: empty.
    let bad_ids = [
        "0".to_owned(),
        "-1".to_owned(),
        "01".to_owned(),
        format!("{html}?x=1"),
        format!("{html}/x"),
    ];
    for bad in bad_ids {
        let res = get(bad.clone()).await;
        assert!(matches!(res.status().as_u16(), 400 | 404), "{bad}");
        assert_eq!(res.body(), &Vec::<u8>::new(), "{bad}");
    }
}

/// B1 end to end: two data directories with the same Credential Manager
/// prefix. Both have account 1; neither sees the other's password, and removing
/// the account in one leaves the other's.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_data_directories_keep_their_passwords_apart() {
    use wemailit_core::AccountId;
    use wemailit_desktop_lib::secrets::CredentialManagerStore;

    // Held to the end: no other test process on this machine uses Credential
    // Manager meanwhile (see the module).
    let _machine = credential_manager_lock::credential_manager_lock();
    let (imap, smtp, hooks) = fakes(FakeSmtpOptions::default()).await;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let prefix = format!("WeMailIt-Test-{}-{nanos}", std::process::id());
    let open = |name: &str| {
        let dir = test_dir(name);
        let store = Arc::new(CredentialManagerStore::with_prefix(prefix.clone()));
        let host = engine_host::open_with_hooks(
            paths::prepare(dir.clone()).unwrap(),
            HostSecrets::CredentialManager(store.clone()),
            HtmlWorker::InProcess,
            hooks.clone(),
        )
        .unwrap();
        (dir, store, host)
    };
    let (dir_a, store_a, host_a) = open("store-a");
    let (dir_b, store_b, host_b) = open("store-b");
    let a = host_a.engine().for_owner(OwnerId::local());
    let b = host_b.engine().for_owner(OwnerId::local());
    let id_a = a
        .add_account(
            account_config(&imap, &smtp),
            Secret::new(ADA_PASSWORD.into()),
        )
        .await
        .unwrap()
        .id;
    let id_b = b
        .add_account(
            account_config(&imap, &smtp),
            Secret::new(ADA_PASSWORD.into()),
        )
        .await
        .unwrap()
        .id;
    assert_eq!(
        (id_a, id_b),
        (AccountId(1), AccountId(1)),
        "the same account id"
    );
    let target_a = store_a.target(&OwnerId::local(), id_a).unwrap();
    let target_b = store_b.target(&OwnerId::local(), id_b).unwrap();
    assert_ne!(target_a, target_b);

    a.remove_account(id_a).await.unwrap();
    // B still has its password: it syncs.
    let report = b.sync_account(id_b).await;
    let cleanup = b.remove_account(id_b).await;
    report.unwrap();
    cleanup.unwrap();
    drop((a, b, host_a, host_b));
    let _ = std::fs::remove_dir_all(dir_a);
    let _ = std::fs::remove_dir_all(dir_b);
}

/// The id of the message with the attachment ("Holiday photos", `a.pdf`).
async fn holiday_message(f: &Fixture) -> i64 {
    let inbox = f.folder("inbox").await;
    let page = f
        .call("mail_conversations", json!({ "folderId": inbox }))
        .await;
    let holiday = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["subject"] == "Holiday photos")
        .unwrap();
    let conversation = f
        .call(
            "mail_conversation",
            json!({ "conversationId": num(&holiday["id"]) }),
        )
        .await;
    num(&conversation["messages"][0]["id"])
}

fn forward_args(account: i64, key: &str, original: i64, files: Value) -> Value {
    let mut args = send_args(account, key, BEA);
    args["request"]["link"] = json!({ "kind": "forward", "messageId": original });
    args["request"]["forwardAttachments"] = files;
    args["request"]["attachments"] = json!([]);
    args
}

fn fields(e: &CommandError) -> Vec<(String, String)> {
    e.fields
        .iter()
        .flatten()
        .map(|x| (x.field.clone(), x.code.clone()))
        .collect()
}

/// Finding M2: the desktop answers bad forwarded files as the server does
/// (`crates/wemailit-server/tests/send.rs` `forwarded_files_are_checked`),
/// with the same field names, codes and texts, and sends nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forwarded_files_are_checked_as_on_the_server() {
    let f = fixture().await;
    let account = f.synced().await;
    let original = holiday_message(&f).await;
    let body = f.call("mail_body", json!({ "messageId": original })).await;
    assert_eq!(body["attachments"][0]["filename"], "a.pdf");
    assert_eq!(body["attachments"][0]["forwardable"], true);

    let e = f
        .fail(
            "mail_send",
            forward_args(account, "f-1", 987_654, json!([0])),
        )
        .await;
    assert_eq!((e.status, code(&e)), (422, "validation_failed"));
    assert_eq!(fields(&e), [("link.messageId".into(), "not_found".into())]);

    let e = f
        .fail(
            "mail_send",
            forward_args(account, "f-2", original, json!([7])),
        )
        .await;
    assert_eq!(e.status, 422);
    assert_eq!(
        fields(&e),
        [("forwardAttachments[0]".into(), "not_found".into())]
    );
    assert_eq!(
        e.fields.as_ref().unwrap()[0].message,
        "The original has no such attachment to forward."
    );

    let e = f
        .fail(
            "mail_send",
            forward_args(account, "f-3", original, json!([0, 0])),
        )
        .await;
    assert_eq!(
        fields(&e),
        [("forwardAttachments[1]".into(), "duplicate".into())]
    );
    assert_eq!(
        e.fields.as_ref().unwrap()[0].message,
        "This attachment is named twice."
    );

    let mut reply = forward_args(account, "f-4", original, json!([0]));
    reply["request"]["link"]["kind"] = json!("reply");
    let e = f.fail("mail_send", reply).await;
    assert_eq!(
        fields(&e),
        [("forwardAttachments".into(), "not_allowed".into())]
    );
    let mut plain = send_args(account, "f-5", BEA);
    plain["request"]["forwardAttachments"] = json!([0]);
    let e = f.fail("mail_send", plain).await;
    assert_eq!(
        fields(&e),
        [("forwardAttachments".into(), "not_allowed".into())]
    );
    let many: Vec<u32> = (0..100_000).collect();
    let e = f
        .fail(
            "mail_send",
            forward_args(account, "f-6", original, json!(many)),
        )
        .await;
    assert_eq!(fields(&e), [("attachments".into(), "too_many".into())]);
    assert!(f.smtp.messages().is_empty(), "nothing was sent");

    // A good one goes out with the file.
    let sent = f
        .call(
            "mail_send",
            forward_args(account, "f-7", original, json!([0])),
        )
        .await;
    assert_eq!(sent["replayed"], false, "{sent}");
    let data = String::from_utf8_lossy(&f.smtp.messages()[0].data).to_string();
    assert!(data.contains("a.pdf"), "{data}");
    assert!(f.mail.in_flight().wait_idle(Duration::from_secs(10)).await);
}

/// Finding M1 on the desktop: a retry of a forward after the original went
/// away answers from the record; nothing is refetched or sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retried_forward_answers_after_the_original_is_gone() {
    let f = fixture().await;
    let account = f.synced().await;
    let original = holiday_message(&f).await;
    let args = forward_args(account, "fwd-retry", original, json!([0]));
    let first = f.call("mail_send", args.clone()).await;
    assert_eq!(first["replayed"], false, "{first}");
    assert!(f.mail.in_flight().wait_idle(Duration::from_secs(10)).await);

    for uid in f.imap.uids("INBOX") {
        f.imap.expunge("INBOX", uid);
    }
    // The mark on the original goes on after the Sent copy (finding L4) and
    // holds the account's sync lock meanwhile: a sync started then is
    // answered "busy" (429), so wait for the mark to finish.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match dispatch(
            &f.mail,
            "mail_sync_account",
            json!({ "accountId": account }),
        )
        .await
        {
            Ok(sync) => {
                assert_eq!(sync["status"], "completed", "{sync}");
                break;
            }
            Err(e) if e.status == 429 && std::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => panic!("mail_sync_account: {e:?}"),
        }
    }
    let e = f.fail("mail_body", json!({ "messageId": original })).await;
    assert_eq!(code(&e), "not_found");

    let fetches = f.imap.count("UID FETCH");
    let again = f.call("mail_send", args).await;
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!(again["messageId"], first["messageId"]);
    assert_eq!(f.smtp.messages().len(), 1, "sent once");
    assert_eq!(f.imap.count("UID FETCH"), fetches, "nothing refetched");
}

/// The fake server's Drafts folder (`\Drafts`).
const DRAFTS: &str = "Entw&APw-rfe";

fn save_args(account: i64, request: Value) -> Value {
    let mut args = json!({ "accountId": account });
    args["request"] = request;
    args
}

/// Drafts through the commands, as the server's routes: save, open, save on
/// from the saved copy, the Drafts list, ids that are not the person's
/// drafts answered like missing ones, the folder choices refused, and a send
/// that removes the draft only after the Sent copy is saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // one draft's life through the commands, step by step
async fn drafts_are_saved_opened_and_sent_through_the_commands() {
    let f = fixture().await;
    let account = f.synced().await;
    let place = f
        .call("mail_drafts_folder", json!({ "accountId": account }))
        .await;
    let drafts = num(&place["folder"]["id"]);
    assert_eq!(drafts, f.folder("drafts").await);

    let first = f
        .call(
            "mail_save_draft",
            save_args(
                account,
                json!({
                    "to": [{ "address": BEA }],
                    "subject": "Plans",
                    "text": "First words",
                    "attachments": [{
                        "filename": "note.txt",
                        "contentType": "text/plain",
                        "contentBase64": "aGVsbG8="
                    }]
                }),
            ),
        )
        .await;
    assert_eq!(first["revision"], 1, "{first}");
    assert_eq!(num(&first["folderId"]), drafts);
    let first_copy = num(&first["messageId"]);
    let draft_id = first["draftId"].as_str().unwrap().to_owned();
    assert_eq!(f.imap.uids(DRAFTS).len(), 1);

    let opened = f
        .call("mail_open_draft", json!({ "messageId": first_copy }))
        .await;
    assert_eq!(opened["subject"], "Plans", "{opened}");
    assert_eq!(opened["draftId"], draft_id.as_str());
    assert_eq!(opened["attachments"][0]["filename"], "note.txt");

    // Saved on from the first copy, its file kept: only that copy goes.
    let second = f
        .call(
            "mail_save_draft",
            save_args(
                account,
                json!({
                    "draftId": draft_id,
                    "savedCopyId": first_copy,
                    "keptAttachments": [0],
                    "manual": true,
                    "to": [{ "address": BEA }],
                    "subject": "Plans",
                    "text": "More words"
                }),
            ),
        )
        .await;
    assert_eq!(second["revision"], 2, "{second}");
    assert_eq!(second["oldCopy"], "removed");
    assert_eq!(second["note"], Value::Null);
    assert_eq!(second["otherCopyId"], Value::Null);
    assert_eq!(second["attachments"][0]["filename"], "note.txt");
    let second_copy = num(&second["messageId"]);
    assert_eq!(f.imap.uids(DRAFTS).len(), 1);
    assert_eq!(f.imap.count("EXPUNGE"), 0, "never a plain EXPUNGE");

    // One row per draft, naming its copy.
    let page = f
        .call("mail_conversations", json!({ "folderId": drafts }))
        .await;
    assert_eq!(page["total"], 1, "{page}");
    assert_eq!(num(&page["items"][0]["draft"]["messageId"]), second_copy);
    assert_eq!(page["items"][0]["draft"]["sent"], Value::Null);

    // Not the person's drafts: answered like missing ones.
    let inbox = f.folder("inbox").await;
    let inbox_page = f
        .call("mail_conversations", json!({ "folderId": inbox }))
        .await;
    let conversation = f
        .call(
            "mail_conversation",
            json!({ "conversationId": num(&inbox_page["items"][0]["id"]) }),
        )
        .await;
    let in_inbox = num(&conversation["messages"][0]["id"]);
    for id in [in_inbox, 999_999, first_copy] {
        let e = f.fail("mail_open_draft", json!({ "messageId": id })).await;
        assert_eq!(code(&e), "not_found", "{id}");
    }
    // A saved copy that is not a draft of the person, with its files kept:
    // refused by place, nothing saved or removed.
    for id in [in_inbox, 999_999] {
        let e = f
            .fail(
                "mail_save_draft",
                save_args(
                    account,
                    json!({
                        "draftId": draft_id,
                        "savedCopyId": id,
                        "keptAttachments": [0],
                        "text": "x"
                    }),
                ),
            )
            .await;
        assert_eq!(e.status, 422, "{id}: {e:?}");
        assert_eq!(
            fields(&e),
            vec![
                ("savedCopyId".to_owned(), "not_found".to_owned()),
                (
                    "keptAttachments[0]".to_owned(),
                    "kept_file_missing".to_owned()
                ),
            ],
            "{id}"
        );
    }
    assert_eq!(f.imap.uids(DRAFTS).len(), 1);
    assert_eq!(f.imap.uids("INBOX").len(), 2);

    // Folders that cannot hold drafts, and ones that are not there.
    for folder in [inbox, f.folder("sent").await, f.folder("trash").await] {
        let e = f
            .fail(
                "mail_set_drafts_folder",
                json!({ "accountId": account, "request": { "action": "choose", "folderId": folder } }),
            )
            .await;
        assert_eq!(
            fields(&e),
            vec![("folderId".to_owned(), "not_allowed".to_owned())]
        );
    }
    let e = f
        .fail(
            "mail_set_drafts_folder",
            json!({ "accountId": account, "request": { "action": "choose", "folderId": 999_999 } }),
        )
        .await;
    assert_eq!(
        fields(&e),
        vec![("folderId".to_owned(), "not_found".to_owned())]
    );
    let e = f
        .fail("mail_drafts_folder", json!({ "accountId": account + 1 }))
        .await;
    assert_eq!(code(&e), "not_found");

    // A send naming the copy with another draft id (or none) reads like a
    // missing draft: nothing is sent.
    for wrong in [json!("0123456789abcdef0123456789abcdef"), json!(null)] {
        let mut args = send_args(account, "draft-send-wrong", BEA);
        args["request"]["draft"] = json!({ "messageId": second_copy, "draftId": wrong });
        args["request"]["attachments"] = json!([]);
        let e = f.fail("mail_send", args).await;
        assert_eq!(e.status, 422, "{wrong}: {e:?}");
        assert_eq!(
            fields(&e),
            vec![("draft.messageId".to_owned(), "not_found".to_owned())]
        );
    }
    assert_eq!(f.imap.uids(DRAFTS).len(), 1, "nothing was removed");

    // Sent from the draft: the draft goes once the Sent copy is saved.
    let mut args = send_args(account, "draft-send-1", BEA);
    args["request"]["draft"] =
        json!({ "messageId": second_copy, "draftId": draft_id, "keptAttachments": [0] });
    args["request"]["attachments"] = json!([]);
    let sent = f.call("mail_send", args).await;
    assert_eq!(sent["accepted"], json!([BEA]), "{sent}");
    let mut copy = sent["sentCopy"].clone();
    for _ in 0..100 {
        if copy["status"] != "pending" && !copy["draftRemoval"].is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        copy = f
            .call(
                "mail_sent_copy",
                json!({ "accountId": account, "idempotencyKey": "draft-send-1" }),
            )
            .await;
    }
    assert_eq!(copy["status"], "saved", "{copy}");
    assert_eq!(copy["draftRemoval"], "removed", "{copy}");
    assert_eq!(f.imap.uids(DRAFTS).len(), 0);
    assert_eq!(f.imap.uids("Sent").len(), 1);
    assert_eq!(f.imap.count("EXPUNGE"), 0, "never a plain EXPUNGE");
    assert!(f.mail.in_flight().wait_idle(Duration::from_secs(5)).await);
}

/// The Drafts windows count first; reading drafts has a window of its own,
/// so opening drafts never uses up the saves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn draft_reads_and_saves_have_windows_of_their_own() {
    let policy = Policy {
        drafts: WindowLimit {
            max: 1,
            window: Duration::from_secs(60),
        },
        drafts_read: WindowLimit {
            max: 2,
            window: Duration::from_secs(60),
        },
        ..Policy::desktop()
    };
    let f = fixture_with(&policy, FakeSmtpOptions::default()).await;
    let account = f.synced().await;
    for _ in 0..2 {
        f.call("mail_drafts_folder", json!({ "accountId": account }))
            .await;
    }
    let e = f
        .fail("mail_drafts_folder", json!({ "accountId": account }))
        .await;
    assert_eq!(code(&e), "rate_limited");
    // The save is still allowed: its window is apart.
    f.call(
        "mail_save_draft",
        save_args(account, json!({ "text": "hello" })),
    )
    .await;
    let e = f
        .fail(
            "mail_save_draft",
            save_args(account, json!({ "text": "hello" })),
        )
        .await;
    assert_eq!(code(&e), "rate_limited");
}

/// The first field problem of an error: `(field, code)`.
fn problem(e: &CommandError) -> (String, String) {
    let field = &e.fields.as_ref().unwrap_or_else(|| panic!("{e:?}"))[0];
    (field.field.clone(), field.code.clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_filters_scope_and_paging() {
    let f = fixture().await;
    let account = f.synced().await;
    let inbox = f.folder("inbox").await;

    // A filter alone is a search (design/mockups/search.html D9).
    let found = f
        .call(
            "mail_search",
            json!({ "request": { "hasAttachment": true } }),
        )
        .await;
    assert_eq!(found["total"], 1, "{found}");
    assert_eq!(found["items"][0]["subject"], "Holiday photos");
    assert_eq!(found["items"][0]["matchedMessages"], 1);
    assert_eq!(found["items"][0]["folderCount"], 1);
    // How fresh the copy is, per account (D17, D18).
    let searched = &found["accounts"][0];
    assert_eq!(num(&searched["accountId"]), account, "{found}");
    assert!(searched["folders"].as_u64().unwrap() >= 1);
    assert!(searched["lastSynced"].is_i64());

    let both = f
        .call(
            "mail_search",
            json!({ "request": { "folderIds": [inbox], "sort": "oldest" } }),
        )
        .await;
    assert_eq!(both["total"], 2, "{both}");
    let unread = f
        .call(
            "mail_search",
            json!({ "request": { "q": "invoice", "unread": true, "from": "example" } }),
        )
        .await;
    assert_eq!(unread["total"], 1, "{unread}");
    let none = f
        .call(
            "mail_search",
            json!({ "request": { "q": "invoice", "flagged": true } }),
        )
        .await;
    assert_eq!(none["total"], 0);
    // Words in an attachment's name are found (D29); its contents never.
    let named = f
        .call("mail_search", json!({ "request": { "q": "a.pdf" } }))
        .await;
    assert!(named["total"].as_u64().unwrap() <= 1, "{named}");

    // The bounds (D19, D22).
    let e = f
        .fail(
            "mail_search",
            json!({ "request": { "q": "invoice", "offset": 1000 } }),
        )
        .await;
    assert_eq!(problem(&e), ("offset".into(), "too_far".into()));
    let many: Vec<i64> = (1..=51).collect();
    let e = f
        .fail("mail_search", json!({ "request": { "folderIds": many } }))
        .await;
    assert_eq!(problem(&e), ("folderIds".into(), "too_many".into()));
    let words: Vec<String> = (0..101).map(|n| format!("k{n}")).collect();
    let e = f
        .fail("mail_search", json!({ "request": { "keywords": words } }))
        .await;
    assert_eq!(problem(&e), ("keywords".into(), "too_many".into()));
    let e = f
        .fail(
            "mail_search",
            json!({ "request": { "from": "x".repeat(300) } }),
        )
        .await;
    assert_eq!(problem(&e), ("from".into(), "too_long".into()));
    let e = f
        .fail(
            "mail_search",
            json!({ "request": { "unread": true, "after": 20, "before": 10 } }),
        )
        .await;
    assert_eq!(problem(&e).0, "after");
    let e = f
        .fail(
            "mail_search",
            json!({ "request": { "q": "x", "sort": "random" } }),
        )
        .await;
    assert_eq!(code(&e), "invalid_body");
    // A folder that is not the person's is "not found", never another's mail.
    let e = f
        .fail(
            "mail_search",
            json!({ "request": { "folderIds": [999_999] } }),
        )
        .await;
    assert_eq!((code(&e), e.status), ("not_found", 404));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_on_the_mail_server() {
    let mut policy = Policy::desktop();
    policy.server_searches = WindowLimit {
        max: 3,
        window: Duration::from_secs(60),
    };
    let f = fixture_with(&policy, FakeSmtpOptions::default()).await;
    let account = f.synced().await;
    let found = f
        .call(
            "mail_search_server",
            json!({ "request": { "accountId": account, "q": "invoice" } }),
        )
        .await;
    assert_eq!(found["matched"], 1, "{found}");
    assert_eq!(found["hits"][0]["subject"], "Quarterly invoice");
    assert!(found["hits"][0]["messageId"].is_string(), "{found}");
    assert!(found["folders"].as_array().is_some_and(|f| !f.is_empty()));

    let e = f
        .fail("mail_search_server", json!({ "request": { "q": "x" } }))
        .await;
    assert_eq!(problem(&e), ("accountId".into(), "required".into()));
    let e = f
        .fail(
            "mail_search_server",
            json!({ "request": { "accountId": account + 100, "q": "x" } }),
        )
        .await;
    assert_eq!((code(&e), e.status), ("not_found", 404));
    // Counted first: the fourth is refused whatever it asks.
    let e = f
        .fail(
            "mail_search_server",
            json!({ "request": { "accountId": account, "since": "01/02/2026", "q": "x" } }),
        )
        .await;
    assert_eq!(code(&e), "rate_limited");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mail_server_search_refuses_bad_input() {
    let f = fixture().await;
    let account = f.synced().await;
    let e = f
        .fail(
            "mail_search_server",
            json!({ "request": { "accountId": account, "since": "01/02/2026", "q": "x" } }),
        )
        .await;
    assert_eq!(problem(&e), ("since".into(), "invalid".into()));
    let e = f
        .fail(
            "mail_search_server",
            json!({ "request": { "accountId": account } }),
        )
        .await;
    assert_eq!(problem(&e), ("q".into(), "required".into()));
    let e = f
        .fail(
            "mail_search_server",
            json!({ "request": { "accountId": account, "q": "x", "limit": 0 } }),
        )
        .await;
    assert_eq!(problem(&e).0, "limit");
    // Quotes and command words stay text inside one quoted string.
    let found = f
        .call(
            "mail_search_server",
            json!({ "request": { "accountId": account, "q": "x\" OR ALL" } }),
        )
        .await;
    assert_eq!(found["matched"], 0, "{found}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_searches_are_kept_and_removal_is_undone() {
    let f = fixture().await;
    let account = f.synced().await;
    let inbox = f.folder("inbox").await;
    let made = f
        .call(
            "mail_saved_search_create",
            json!({ "request": { "name": "Invoices", "query": {
                "text": "invoice", "scope": "folder",
                "accountId": account.to_string(), "folderId": inbox,
                "unread": true, "datePreset": "last30Days" } } }),
        )
        .await;
    assert_eq!(made["name"], "Invoices");
    assert_eq!(made["query"]["folderId"], inbox.to_string());
    let id = num(&made["id"]);

    let changed = f
        .call(
            "mail_saved_search_change",
            json!({ "savedSearchId": id, "request": { "name": "Bills" } }),
        )
        .await;
    assert_eq!(changed["name"], "Bills");
    assert_eq!(changed["query"]["text"], "invoice");

    let removed = f
        .call("mail_saved_search_remove", json!({ "savedSearchId": id }))
        .await;
    assert!(removed["removedAt"].is_i64());
    let list = f.call("mail_saved_searches", json!({})).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 0, "{list}");
    assert_eq!(list["removed"][0]["name"], "Bills");
    assert_eq!(list["max"], 20);
    let restored = f
        .call("mail_saved_search_restore", json!({ "savedSearchId": id }))
        .await;
    assert!(restored["removedAt"].is_null());

    // Only the person's own accounts, folders and saved searches.
    for query in [
        json!({ "scope": "account", "accountId": account + 100 }),
        json!({ "scope": "folder", "accountId": account, "folderId": 999_999 }),
        json!({ "folders": [999_999] }),
    ] {
        let e = f
            .fail(
                "mail_saved_search_create",
                json!({ "request": { "name": "X", "query": query } }),
            )
            .await;
        assert_eq!((code(&e), e.status), ("not_found", 404), "{query}");
    }
    for name in ["mail_saved_search_remove", "mail_saved_search_restore"] {
        let e = f.fail(name, json!({ "savedSearchId": id + 100 })).await;
        assert_eq!(code(&e), "not_found", "{name}");
    }
    let e = f
        .fail(
            "mail_saved_search_create",
            json!({ "request": { "name": "  ", "query": {} } }),
        )
        .await;
    assert_eq!(problem(&e).0, "name");
    let e = f
        .fail(
            "mail_saved_search_create",
            json!({ "request": { "name": "X", "query": { "datePreset": "forever" } } }),
        )
        .await;
    assert_eq!(problem(&e).0, "query");
    let e = f
        .fail(
            "mail_saved_search_create",
            json!({ "request": { "name": "X", "query": { "sql": "1=1" } } }),
        )
        .await;
    assert_eq!(code(&e), "invalid_body");

    // At most 20 listed.
    for n in 1..20 {
        f.call(
            "mail_saved_search_create",
            json!({ "request": { "name": format!("S{n}"), "query": { "text": "x" } } }),
        )
        .await;
    }
    let e = f
        .fail(
            "mail_saved_search_create",
            json!({ "request": { "name": "One Too Many", "query": { "text": "x" } } }),
        )
        .await;
    assert_eq!(problem(&e), ("name".into(), "too_many".into()));
}
