//! Signatures and templates (design/mockups/signatures-templates.html)
//! through the API: the lists, the defaults, cleaning on the server, picture
//! checks by their bytes, the limits, Recently Removed and each person's own.
//! The 30-day rule (rows removed over 30 days ago are hidden, then deleted
//! with their pictures and files) is covered on both back ends by the
//! engine's `store/signatures_tests.rs`, which can set the time.

#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

mod common;

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use common::mailfake::{self, ADA, ADA_PASSWORD, BEA, BEA_PASSWORD};
use common::{Client, Res, TestServer};
use serde_json::{json, Value};

const SIGS: &str = "/api/v1/mail/signatures";
const TEMPLATES: &str = "/api/v1/mail/templates";
const CID: &str = "0123456789abcdef0123456789abcdef@wemailit";

async fn mailbox_user<'a>(s: &'a TestServer, email: &str, password: &str) -> Client<'a> {
    let mut c = s.client();
    let r = c.login_mailbox(email, password).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    c
}

fn field_error(r: &Res) -> (String, String) {
    let body: Value = r.json();
    (
        body["fields"][0]["field"].as_str().unwrap_or("").to_owned(),
        body["fields"][0]["code"].as_str().unwrap_or("").to_owned(),
    )
}

fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&[1, 2, 3, 4]);
    out
}

/// A PNG of `w` x `h` with a text chunk holding a location.
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend(chunk(b"IHDR", &ihdr));
    out.extend(chunk(b"tEXt", b"GPS\x0051.5N"));
    out.extend(chunk(b"IDAT", b"pixels"));
    out.extend(chunk(b"IEND", b""));
    out
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn unb64(text: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text.as_str().unwrap())
        .unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn a_signature_is_made_cleaned_used_as_a_default_removed_and_restored() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let account = c.mail_accounts().await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let empty = c.get(SIGS).await;
    assert_eq!(empty.status, StatusCode::OK, "{}", empty.body);
    let empty = empty.json();
    assert_eq!(empty["signatures"], json!([]));
    assert_eq!(empty["dashLine"], true);
    assert_eq!(empty["maxSignatures"], 50);
    assert_eq!(empty["maxPictureBytes"], 512 * 1024);
    assert_eq!(
        empty["defaults"],
        json!([{ "accountId": account, "newMessages": null, "replies": null }])
    );

    // Pasted from elsewhere: cleaned on the server whatever the browser did,
    // and what was removed is said.
    let r = c
        .post(
            SIGS,
            &json!({
                "name": "Work Full",
                "format": "rich",
                "body": format!(
                    "<table><tr><td style=\"color:red\"><b>Dana</b></td></tr></table>\
                     <script>alert(1)</script><img src=\"https://tracker.example/p.gif\">\
                     <p onclick=\"x()\"><a href=\"javascript:alert(1)\">x</a></p>\
                     <div><img src=\"cid:{CID}\" alt=\"Logo\"></div>"
                ),
                "pictures": [{ "contentId": CID, "filename": "logo.png",
                    "contentBase64": b64(&png(40, 20)) }],
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let saved = r.json();
    let body = saved["signature"]["body"].as_str().unwrap();
    for gone in [
        "table",
        "style",
        "script",
        "tracker",
        "onclick",
        "javascript",
    ] {
        assert!(!body.contains(gone), "{gone}: {body}");
    }
    assert!(body.contains("<b>Dana</b>"), "{body}");
    assert!(body.contains(&format!("src=\"cid:{CID}\"")), "{body}");
    assert_eq!(
        saved["cleaned"],
        json!({ "remotePictures": 1, "other": true })
    );
    let id = saved["signature"]["id"].as_str().unwrap().to_owned();
    let picture = &saved["signature"]["pictures"][0];
    assert_eq!(picture["contentType"], "image/png");
    // Location details removed before it was kept.
    let kept = unb64(&picture["contentBase64"]);
    assert!(!kept.windows(3).any(|w| w == b"GPS"));

    // One full read with the pictures; the list without their bytes.
    let one = c.get(&format!("{SIGS}/{id}")).await;
    assert_eq!(one.status, StatusCode::OK, "{}", one.body);
    assert_eq!(one.json()["pictures"][0]["size"], kept.len());
    let list = c.get(SIGS).await.json();
    assert_eq!(list["signatures"][0]["pictureCount"], 1);
    assert!(list["signatures"][0].get("pictures").is_none());

    // Defaults: a change saves at once.
    let r = c
        .put(
            "/api/v1/mail/signature-defaults",
            &json!({ "accountId": account, "newMessages": id, "replies": id }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["defaults"][0]["replies"], id);

    // The "-- " line.
    let r = c
        .put(
            "/api/v1/mail/signature-settings",
            &json!({ "dashLine": false }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(c.get(SIGS).await.json()["dashLine"], false);

    // Saved as Plain Text Only: no pictures.
    let r = c
        .put(
            &format!("{SIGS}/{id}"),
            &json!({ "name": "Work Full", "format": "plain", "body": "Dana\nOffice" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["signature"]["pictures"], json!([]));
    assert_eq!(r.json()["signature"]["body"], "Dana\nOffice");

    // Removed: under Recently Removed, the defaults read No Signature.
    let r = c.post(&format!("{SIGS}/{id}/remove"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let removed = r.json()["signature"].clone();
    let at = removed["removedAt"].as_i64().unwrap();
    assert_eq!(removed["restoreUntil"], at + 30 * 24 * 60 * 60);
    let list = c.get(SIGS).await.json();
    assert_eq!(list["defaults"][0]["newMessages"], Value::Null);
    assert_eq!(list["signatures"][0]["removedAt"], at);
    // Not saved while removed.
    let r = c
        .put(
            &format!("{SIGS}/{id}"),
            &json!({ "name": "X", "format": "plain", "body": "x" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    // Restored: the defaults come back.
    let r = c.post(&format!("{SIGS}/{id}/restore"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let list = c.get(SIGS).await.json();
    assert_eq!(list["defaults"][0]["newMessages"], id);
}

#[tokio::test]
async fn signature_limits_and_picture_checks_are_kept_on_the_server() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let make = |name: &str| json!({ "name": name, "format": "plain", "body": "x" });

    // Names: required, at most 60 characters, unique ignoring case.
    let r = c.post(SIGS, &make(" ")).await;
    assert_eq!(
        field_error(&r),
        ("name".into(), "required".into()),
        "{}",
        r.body
    );
    let r = c.post(SIGS, &make(&"x".repeat(61))).await;
    assert_eq!(
        field_error(&r),
        ("name".into(), "too_long".into()),
        "{}",
        r.body
    );
    assert_eq!(c.post(SIGS, &make("Work")).await.status, StatusCode::OK);
    let r = c.post(SIGS, &make("WORK")).await;
    assert_eq!(
        field_error(&r),
        ("name".into(), "taken".into()),
        "{}",
        r.body
    );

    // 10,000 characters of text.
    let r = c
        .post(
            SIGS,
            &json!({ "name": "Long", "format": "plain", "body": "y".repeat(10_001) }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("body".into(), "too_long".into()),
        "{}",
        r.body
    );

    // SVG by its bytes (whatever its name), and a picture not in the text.
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
    let r = c
        .post(
            SIGS,
            &json!({ "name": "Svg", "format": "rich",
                "body": format!("<div><img src=\"cid:{CID}\"></div>"),
                "pictures": [{ "contentId": CID, "filename": "logo.png",
                    "contentBase64": b64(svg) }] }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("pictures[0]".into(), "not_allowed".into()),
        "{}",
        r.body
    );
    let r = c
        .post(
            SIGS,
            &json!({ "name": "Loose", "format": "rich", "body": "<p>x</p>",
                "pictures": [{ "contentId": CID, "filename": "a.png",
                    "contentBase64": b64(&png(1, 1)) }] }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("pictures[0]".into(), "not_in_text".into()),
        "{}",
        r.body
    );

    // A fourth picture.
    let pictures: Vec<Value> = (0..4)
        .map(|i| {
            json!({ "contentId": format!("{i:032x}@wemailit"), "filename": "p.png",
            "contentBase64": b64(&png(1, 1)) })
        })
        .collect();
    let r = c
        .post(
            SIGS,
            &json!({ "name": "Four", "format": "rich", "body": "", "pictures": pictures }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("pictures".into(), "too_many".into()),
        "{}",
        r.body
    );

    // A default naming no signature of one's own.
    let account = c.mail_accounts().await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = c
        .put(
            "/api/v1/mail/signature-defaults",
            &json!({ "accountId": account, "newMessages": "987654321" }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("newMessages".into(), "not_found".into()),
        "{}",
        r.body
    );
    let r = c
        .put(
            "/api/v1/mail/signature-defaults",
            &json!({ "accountId": "987654321" }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("accountId".into(), "not_found".into()),
        "{}",
        r.body
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
async fn a_template_keeps_its_files_and_they_are_only_answered_as_json() {
    let (_fake, s) = mailfake::start().await;
    let mut c = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let account = c.mail_accounts().await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let html = "<!doctype html><html><body><p>Hi [First Name],</p>\
                <p>See <a href=\"https://example.com/\">this</a>.</p></body></html>";
    let r = c
        .post(
            TEMPLATES,
            &json!({
                "name": "Invoice Reminder",
                "accountId": account,
                "subject": "Invoice\r\n Bcc: x@example.net",
                "html": html,
                "files": [
                    { "filename": "page.html", "contentType": "text/html",
                      "contentBase64": b64(b"<script>alert(1)</script>") },
                    { "filename": "../../evil.bat", "contentType": "x\r\ny",
                      "contentBase64": b64(b"@echo off") },
                ],
            }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let t = r.json()["template"].clone();
    let id = t["id"].as_str().unwrap().to_owned();
    assert_eq!(t["accountId"], account);
    // One line, never a header of its own.
    assert_eq!(t["subject"], "Invoice  Bcc: x@example.net");
    assert_eq!(
        t["html"],
        "<p>Hi [First Name],</p><p>See <a href=\"https://example.com/\">this</a>.</p>"
    );
    // Active content is never kept with its own type.
    assert_eq!(t["files"][0]["contentType"], "application/octet-stream");
    assert_eq!(t["files"][1]["contentType"], "application/octet-stream");
    assert!(!t["files"][1]["filename"].as_str().unwrap().contains('/'));
    let html_file = t["files"][0]["id"].as_str().unwrap().to_owned();
    let bat = t["files"][1]["id"].as_str().unwrap().to_owned();

    // A file is answered as base64 inside JSON, never with its own type.
    let r = c.get(&format!("{TEMPLATES}/{id}/files/{html_file}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let header = |name: &str| {
        r.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned()
    };
    assert!(header("content-type").starts_with("application/json"));
    assert_eq!(header("x-content-type-options"), "nosniff");
    assert_eq!(
        unb64(&r.json()["contentBase64"]),
        b"<script>alert(1)</script>"
    );

    // Saved keeping one file and adding another: kept first, then the new.
    let r = c
        .put(
            &format!("{TEMPLATES}/{id}"),
            &json!({ "name": "Invoice Reminder", "html": "<p>x</p>",
                "keptFiles": [bat],
                "files": [{ "filename": "b.pdf", "contentBase64": b64(b"%PDF") }] }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let saved = r.json();
    let names: Vec<&str> = saved["template"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["filename"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 2);
    assert_eq!(names[1], "b.pdf");
    assert_eq!(saved["template"]["accountId"], Value::Null);
    // The file taken out is gone with the save.
    let r = c.get(&format!("{TEMPLATES}/{id}/files/{html_file}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // Six files are refused, and a kept id that is not the template's.
    let six: Vec<Value> = (0..6)
        .map(|i| json!({ "filename": format!("f{i}.txt"), "contentBase64": b64(b"x") }))
        .collect();
    let r = c
        .post(
            TEMPLATES,
            &json!({ "name": "Six", "html": "", "files": six }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("files".into(), "too_many".into()),
        "{}",
        r.body
    );
    let r = c
        .put(
            &format!("{TEMPLATES}/{id}"),
            &json!({ "name": "Invoice Reminder", "html": "", "keptFiles": [html_file] }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("keptFiles[0]".into(), "not_found".into()),
        "{}",
        r.body
    );

    // Recently Removed and back.
    let r = c
        .post(&format!("{TEMPLATES}/{id}/remove"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let list = c.get(TEMPLATES).await.json();
    assert!(list["templates"][0]["removedAt"].is_i64());
    assert_eq!(list["maxStorageBytes"], 100 * 1024 * 1024);
    let r = c
        .post(&format!("{TEMPLATES}/{id}/restore"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["template"]["removedAt"], Value::Null);
}

#[tokio::test]
async fn other_peoples_signatures_and_templates_are_not_found() {
    let (_fake, s) = mailfake::start().await;
    let mut a = mailbox_user(&s, ADA, ADA_PASSWORD).await;
    let mut b = mailbox_user(&s, BEA, BEA_PASSWORD).await;
    let r = b
        .post(
            SIGS,
            &json!({ "name": "Secret", "format": "plain", "body": "B" }),
        )
        .await;
    let sig = r.json()["signature"]["id"].as_str().unwrap().to_owned();
    let r = b
        .post(
            TEMPLATES,
            &json!({ "name": "Secret", "html": "<p>B</p>",
                "files": [{ "filename": "a.txt", "contentBase64": b64(b"secret") }] }),
        )
        .await;
    let t = r.json()["template"].clone();
    let tpl = t["id"].as_str().unwrap().to_owned();
    let file = t["files"][0]["id"].as_str().unwrap().to_owned();
    let b_account = b.mail_accounts().await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // A's lists show none of B's, and A can use the same names.
    assert_eq!(a.get(SIGS).await.json()["signatures"], json!([]));
    assert_eq!(a.get(TEMPLATES).await.json()["templates"], json!([]));
    let sig_body = json!({ "name": "X", "format": "plain", "body": "x" });
    let tpl_body = json!({ "name": "X", "html": "", "keptFiles": [file] });
    for (method, path, body) in [
        ("GET", format!("{SIGS}/{sig}"), None),
        ("PUT", format!("{SIGS}/{sig}"), Some(sig_body.clone())),
        ("POST", format!("{SIGS}/{sig}/remove"), None),
        ("POST", format!("{SIGS}/{sig}/restore"), None),
        ("GET", format!("{TEMPLATES}/{tpl}"), None),
        ("PUT", format!("{TEMPLATES}/{tpl}"), Some(tpl_body.clone())),
        ("GET", format!("{TEMPLATES}/{tpl}/files/{file}"), None),
        ("POST", format!("{TEMPLATES}/{tpl}/remove"), None),
        ("POST", format!("{TEMPLATES}/{tpl}/restore"), None),
    ] {
        let method: Method = method.parse().unwrap();
        let foreign = a.send(method.clone(), &path, body.as_ref(), &[]).await;
        // Only the id segment is swapped (an id such as "1" is also in "/api/v1").
        let absent_path = path
            .replace(&format!("{SIGS}/{sig}"), &format!("{SIGS}/987654321"))
            .replace(
                &format!("{TEMPLATES}/{tpl}"),
                &format!("{TEMPLATES}/987654321"),
            );
        let absent = a.send(method, &absent_path, body.as_ref(), &[]).await;
        assert_eq!(
            foreign.status,
            StatusCode::NOT_FOUND,
            "{path}: {}",
            foreign.body
        );
        assert_eq!(foreign.body, absent.body, "{path}");
    }
    // B's account or B's signature in A's defaults; B's account as A's For.
    let a_account = a.mail_accounts().await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = a
        .put(
            "/api/v1/mail/signature-defaults",
            &json!({ "accountId": b_account, "newMessages": null }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("accountId".into(), "not_found".into()),
        "{}",
        r.body
    );
    let r = a
        .put(
            "/api/v1/mail/signature-defaults",
            &json!({ "accountId": a_account, "newMessages": sig }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("newMessages".into(), "not_found".into()),
        "{}",
        r.body
    );
    let r = a
        .post(
            TEMPLATES,
            &json!({ "name": "Y", "html": "", "accountId": b_account }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("accountId".into(), "not_found".into()),
        "{}",
        r.body
    );
    // A new template of A's cannot keep B's file.
    let r = a
        .post(
            TEMPLATES,
            &json!({ "name": "Z", "html": "", "keptFiles": [file] }),
        )
        .await;
    assert_eq!(
        field_error(&r),
        ("keptFiles[0]".into(), "not_found".into()),
        "{}",
        r.body
    );

    // B's are untouched.
    assert_eq!(
        b.get(&format!("{SIGS}/{sig}")).await.json()["name"],
        "Secret"
    );
    let r = b.get(&format!("{TEMPLATES}/{tpl}/files/{file}")).await;
    assert_eq!(unb64(&r.json()["contentBase64"]), b"secret");
}
