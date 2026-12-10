//! The signature and template commands on a real (empty) mail engine: kept
//! on this computer (D24, D25), cleaned whatever the window sent (D12),
//! the server's codes and texts, the limits, and ids that are not the
//! owner's.

use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine as _;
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
    let dir = base.join(format!("signatures-{name}-{}-{n}", std::process::id()));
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

async fn field(app: &App, name: &str, args: Value) -> (String, String) {
    let err = run(app, name, args).await.unwrap_err();
    assert_eq!(err.status, 422, "{err:?}");
    let f = &err.fields.unwrap()[0];
    (f.field.clone(), f.code.clone())
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

#[tokio::test]
async fn a_signature_is_cleaned_kept_removed_and_restored_on_this_computer() {
    let app = app("life");
    let list = ok(&app, "mail_signatures", json!({})).await;
    assert_eq!(list["signatures"], json!([]));
    assert_eq!(list["defaults"], json!([]));
    assert_eq!(list["dashLine"], true);
    assert_eq!(list["maxSignatures"], 50);
    assert_eq!(list["maxCharacters"], 10_000);

    let saved = ok(
        &app,
        "mail_signature_create",
        json!({ "request": { "name": "Work", "format": "rich",
            "body": "<p onclick=\"x()\"><b>Dana</b></p><script>alert(1)</script>\
                     <img src=\"https://tracker.example/p.gif\">" } }),
    )
    .await;
    assert_eq!(saved["signature"]["body"], "<p><b>Dana</b></p>");
    assert_eq!(
        saved["cleaned"],
        json!({ "remotePictures": 1, "other": true })
    );
    let id: i64 = saved["signature"]["id"].as_str().unwrap().parse().unwrap();

    let changed = ok(
        &app,
        "mail_signature_save",
        json!({ "signatureId": id, "request": { "name": "Work", "format": "plain",
            "body": "Dana" } }),
    )
    .await;
    assert_eq!(changed["signature"]["format"], "plain");

    let off = ok(
        &app,
        "mail_signature_settings",
        json!({ "request": { "dashLine": false } }),
    )
    .await;
    assert_eq!(off["dashLine"], false);

    let removed = ok(&app, "mail_signature_remove", json!({ "signatureId": id })).await;
    let s = &removed["signature"];
    assert_eq!(
        s["restoreUntil"].as_i64().unwrap() - s["removedAt"].as_i64().unwrap(),
        30 * 24 * 60 * 60
    );
    // A removed one is not saved.
    let err = run(
        &app,
        "mail_signature_save",
        json!({ "signatureId": id, "request": { "name": "X", "format": "plain", "body": "" } }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 404);
    let back = ok(&app, "mail_signature_restore", json!({ "signatureId": id })).await;
    assert_eq!(back["signature"]["removedAt"], Value::Null);
}

#[tokio::test]
async fn limits_names_and_pictures_are_refused_with_the_servers_codes() {
    let app = app("limits");
    let make = |name: &str| json!({ "request": { "name": name, "format": "plain", "body": "x" } });
    assert_eq!(
        field(&app, "mail_signature_create", make("")).await,
        ("name".into(), "required".into())
    );
    assert_eq!(
        field(&app, "mail_signature_create", make(&"x".repeat(61))).await,
        ("name".into(), "too_long".into())
    );
    ok(&app, "mail_signature_create", make("Work")).await;
    assert_eq!(
        field(&app, "mail_signature_create", make("work")).await,
        ("name".into(), "taken".into())
    );
    // SVG by its bytes.
    let cid = "0123456789abcdef0123456789abcdef@wemailit";
    assert_eq!(
        field(
            &app,
            "mail_signature_create",
            json!({ "request": { "name": "Svg", "format": "rich",
                "body": format!("<div><img src=\"cid:{cid}\"></div>"),
                "pictures": [{ "contentId": cid, "filename": "a.png",
                    "contentBase64": b64(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>") }] } }),
        )
        .await,
        ("pictures[0]".into(), "not_allowed".into())
    );
    // Six files in a template.
    let six: Vec<Value> = (0..6)
        .map(|i| json!({ "filename": format!("f{i}.txt"), "contentBase64": b64(b"x") }))
        .collect();
    assert_eq!(
        field(
            &app,
            "mail_template_create",
            json!({ "request": { "name": "Six", "html": "", "files": six } }),
        )
        .await,
        ("files".into(), "too_many".into())
    );
    // An account that is not the owner's.
    assert_eq!(
        field(
            &app,
            "mail_signature_defaults",
            json!({ "request": { "accountId": "987654321" } }),
        )
        .await,
        ("accountId".into(), "not_found".into())
    );
    // Unknown fields are refused.
    let err = run(
        &app,
        "mail_signature_create",
        json!({ "request": { "name": "A", "format": "plain", "body": "", "extra": 1 } }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 400);
}

#[tokio::test]
async fn a_template_keeps_its_files_which_come_back_as_base64() {
    let app = app("template");
    let made = ok(
        &app,
        "mail_template_create",
        json!({ "request": { "name": "Invoice Reminder", "subject": "Invoice",
            "html": "<p>Hi [First Name],</p>",
            "files": [{ "filename": "page.html", "contentType": "text/html",
                "contentBase64": b64(b"<script>x</script>") }] } }),
    )
    .await;
    let t = &made["template"];
    assert_eq!(t["html"], "<p>Hi [First Name],</p>");
    let id: i64 = t["id"].as_str().unwrap().parse().unwrap();
    let file: i64 = t["files"][0]["id"].as_str().unwrap().parse().unwrap();
    let got = ok(
        &app,
        "mail_template_file",
        json!({ "templateId": id, "fileId": file }),
    )
    .await;
    assert_eq!(got["contentBase64"], b64(b"<script>x</script>"));

    let list = ok(&app, "mail_templates", json!({})).await;
    assert_eq!(list["fileBytes"], 18);
    assert_eq!(list["maxStorageBytes"], 100 * 1024 * 1024);

    // Saved without the file: it is gone.
    ok(
        &app,
        "mail_template_save",
        json!({ "templateId": id, "request": { "name": "Invoice Reminder", "html": "" } }),
    )
    .await;
    let err = run(
        &app,
        "mail_template_file",
        json!({ "templateId": id, "fileId": file }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 404);

    ok(&app, "mail_template_remove", json!({ "templateId": id })).await;
    let back = ok(&app, "mail_template_restore", json!({ "templateId": id })).await;
    assert_eq!(back["template"]["removedAt"], Value::Null);
}

#[tokio::test]
async fn unknown_and_bad_ids_are_not_found() {
    let app = app("ids");
    for (name, args) in [
        ("mail_signature", json!({ "signatureId": 987_654_321 })),
        ("mail_signature", json!({ "signatureId": 0 })),
        (
            "mail_signature_remove",
            json!({ "signatureId": 987_654_321 }),
        ),
        ("mail_signature_restore", json!({ "signatureId": -1 })),
        (
            "mail_signature_save",
            json!({ "signatureId": 987_654_321,
                "request": { "name": "X", "format": "plain", "body": "" } }),
        ),
        ("mail_template", json!({ "templateId": 987_654_321 })),
        (
            "mail_template_file",
            json!({ "templateId": 987_654_321, "fileId": 1 }),
        ),
        ("mail_template_remove", json!({ "templateId": 987_654_321 })),
        (
            "mail_template_restore",
            json!({ "templateId": 987_654_321 }),
        ),
        (
            "mail_template_save",
            json!({ "templateId": 987_654_321, "request": { "name": "X", "html": "" } }),
        ),
    ] {
        let err = run(&app, name, args).await.unwrap_err();
        assert_eq!(err.status, 404, "{name}: {err:?}");
    }
}
