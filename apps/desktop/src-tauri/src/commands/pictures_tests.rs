//! The pictures commands: writing into the chosen folder only, never
//! replacing a file, the bytes handed to the window, the wire shapes, the
//! arguments and the order of checks.

use std::time::Duration;

use serde_json::json;

use super::*;

/// A 1×1 PNG.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\xdac\xf8\x0f\x00\x00\x01\x01\x00\x05\x18\xd8N\0\0\0\0IEND\xaeB`\x82";

fn test_dir(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let base = std::env::var_os("WEMAILIT_DESKTOP_TEST_DIR").map_or_else(
        || std::env::temp_dir().join("wemailit-desktop-tests"),
        PathBuf::from,
    );
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = base.join(format!("pictures-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::path::absolute(dir).unwrap()
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn later() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

fn file(index: u32, name: &str, data: &[u8]) -> PictureContent {
    PictureContent {
        index,
        filename: name.to_owned(),
        content_type: Some("image/png"),
        data: data.to_vec(),
    }
}

#[test]
fn save_all_writes_into_the_chosen_folder_and_never_replaces_a_file() {
    let root = test_dir("all");
    let dir = root.join("chosen");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("logo.png"), b"keep").unwrap();
    let files = [
        file(0, "logo.png", PNG),
        file(1, "logo.png", b"second"),
        file(2, "../../escape.png", b"x"),
        file(3, "..\\..\\escape2.png", b"y"),
        file(4, "CON.png", b"z"),
        file(5, "C:\\Windows\\evil.png", b"w"),
    ];
    let saved = save_all(&dir, &files, later()).unwrap();
    assert_eq!(saved, 6);
    // The file that was there is untouched; the new ones took other names.
    assert_eq!(std::fs::read(dir.join("logo.png")).unwrap(), b"keep");
    assert_eq!(std::fs::read(dir.join("logo (2).png")).unwrap(), PNG);
    assert_eq!(std::fs::read(dir.join("logo (3).png")).unwrap(), b"second");
    let names = entries(&dir);
    assert_eq!(names.len(), 7, "{names:?}");
    for name in &names {
        assert!(is_windows_safe_name(name), "{name:?}");
        assert!(!name.to_ascii_lowercase().ends_with(".part"), "{name:?}");
    }
    // Nothing outside the chosen folder.
    assert_eq!(entries(&root), ["chosen"]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_name_taken_many_times_gives_up_without_replacing() {
    let dir = test_dir("taken");
    std::fs::write(dir.join("a.png"), b"0").unwrap();
    for n in 2..=MAX_NAME_TRIES {
        std::fs::write(dir.join(format!("a ({n}).png")), b"0").unwrap();
    }
    let before = entries(&dir);
    assert_eq!(
        write_new_file(&dir, "a.png", PNG, later()),
        Err(WriteError::Name)
    );
    // Nothing replaced and no temporary file left.
    assert_eq!(entries(&dir), before);
    for name in before {
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), b"0");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_an_existing_absolute_folder_is_written_to() {
    let dir = test_dir("folders");
    let files = [file(0, "a.png", PNG)];
    assert_eq!(
        save_all(Path::new("relative"), &files, later()),
        Err((WriteError::BadTarget, 0))
    );
    assert_eq!(
        save_all(&dir.join("missing"), &files, later()),
        Err((WriteError::BadTarget, 0))
    );
    std::fs::write(dir.join("plain"), b"x").unwrap();
    assert_eq!(
        save_all(&dir.join("plain"), &files, later()),
        Err((WriteError::BadTarget, 0))
    );
    assert_eq!(entries(&dir), ["plain"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_passed_deadline_writes_nothing() {
    let dir = test_dir("deadline");
    let past = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    assert_eq!(
        save_all(&dir, &[file(0, "a.png", PNG)], past),
        Err((WriteError::TimedOut, 0))
    );
    assert_eq!(entries(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(dir);
}

/// Stopping part-way says how many pictures are in the folder already (they
/// stay, each whole).
#[test]
fn stopping_part_way_says_how_many_were_saved() {
    let dir = test_dir("partly");
    std::fs::write(dir.join("b.png"), b"0").unwrap();
    for n in 2..=MAX_NAME_TRIES {
        std::fs::write(dir.join(format!("b ({n}).png")), b"0").unwrap();
    }
    let files = [
        file(0, "a.png", PNG),
        file(1, "b.png", PNG),
        file(2, "c.png", PNG),
    ];
    // Pictures still stop at the first file that fails, whatever the reason.
    assert_eq!(save_all(&dir, &files, later()), Err((WriteError::Name, 1)));
    assert_eq!(std::fs::read(dir.join("a.png")).unwrap(), PNG);
    assert!(!dir.join("c.png").exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// A taken name as long as a name may be is shortened before ` (n)` is
/// added: the new file gets a real numbered name that keeps its extension,
/// and the file that was there is untouched.
#[test]
fn a_long_taken_name_gets_a_shortened_numbered_name() {
    let dir = test_dir("long");
    let long = format!("{}.pdf", "n".repeat(MAX_FILENAME_CHARS - 4));
    assert_eq!(long.chars().count(), MAX_FILENAME_CHARS);
    std::fs::write(dir.join(&long), b"keep").unwrap();
    let first = write_new_file(&dir, &long, b"one", later()).unwrap();
    let second = write_new_file(&dir, &long, b"two", later()).unwrap();
    assert_eq!(
        first,
        format!("{} (2).pdf", "n".repeat(MAX_FILENAME_CHARS - 8))
    );
    assert_eq!(
        second,
        format!("{} (3).pdf", "n".repeat(MAX_FILENAME_CHARS - 8))
    );
    assert_eq!(std::fs::read(dir.join(&long)).unwrap(), b"keep");
    assert_eq!(std::fs::read(dir.join(&first)).unwrap(), b"one");
    assert_eq!(std::fs::read(dir.join(&second)).unwrap(), b"two");
    assert_eq!(entries(&dir).len(), 3);
    let _ = std::fs::remove_dir_all(dir);
}

/// A rename the folder refuses for one name (here, a folder of that name is in
/// the way of every numbered name too) is [`WriteError::Name`]: that file
/// failed, the folder works. A temporary file that cannot be made is
/// [`WriteError::BadTarget`] or [`WriteError::Io`]: the folder failed.
#[test]
fn a_name_that_cannot_be_used_is_told_apart_from_a_folder_that_fails() {
    let dir = test_dir("name");
    std::fs::create_dir(dir.join("a.png")).unwrap();
    for n in 2..=MAX_NAME_TRIES {
        std::fs::create_dir(dir.join(format!("a ({n}).png"))).unwrap();
    }
    assert_eq!(
        write_new_file(&dir, "a.png", PNG, later()),
        Err(WriteError::Name)
    );
    // The next file still goes in.
    assert_eq!(
        write_new_file(&dir, "b.png", PNG, later()).unwrap(),
        "b.png"
    );
    assert_eq!(
        write_new_file(&dir.join("gone"), "c.png", PNG, later()),
        Err(WriteError::BadTarget)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(windows)]
#[test]
fn saved_pictures_are_marked_as_coming_from_the_internet() {
    let dir = test_dir("zone");
    let name = write_new_file(&dir, "a.png", PNG, later()).unwrap();
    let mut stream = dir.join(&name).into_os_string();
    stream.push(":Zone.Identifier");
    if let Ok(mark) = std::fs::read(PathBuf::from(stream)) {
        assert_eq!(mark, super::super::attachments::ZONE_IDENTIFIER);
    } else {
        eprintln!("skipped: the test directory's volume has no alternate data streams");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_raster_pictures_reach_the_window() {
    let shown = picture_view(&file(0, "a.png", PNG)).unwrap();
    assert_eq!(shown.content_type, "image/png");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&shown.data)
            .unwrap(),
        PNG
    );
    // An SVG (or anything the engine did not type by its bytes) never does.
    let mut svg = file(1, "a.svg", b"<svg onload=\"alert(1)\"/>");
    svg.content_type = None;
    let err = picture_view(&svg).unwrap_err();
    assert_eq!((err.status, err.code), (422, ErrorCode::MailActionRefused));
    // Nor a picture larger than Show Large Pictures shows.
    let big = file(2, "big.png", &vec![0u8; LARGE_PICTURE_BYTES + 1]);
    assert_eq!(picture_view(&big).unwrap_err().status, 413);
    // Its debug form never holds the bytes.
    let debug = format!("{:?}", picture_view(&file(0, "a.png", PNG)).unwrap());
    assert!(!debug.contains(&shown.data), "{debug}");
}

#[test]
fn the_views_have_the_servers_shape() {
    use wemailit_core::pictures::{PictureKind, PictureState};
    let list = PictureListView::from(PictureList {
        message_id: MessageId(11),
        pictures: vec![Picture {
            index: 2,
            filename: "logo.png".into(),
            kind: PictureKind::Webp,
            size: 10,
            width: Some(4),
            height: None,
            description: Some("Club logo".into()),
            state: PictureState::TooBig,
        }],
        in_junk: true,
        sender: SenderTrust {
            address: Some("news@harbor.example".into()),
            verified: true,
            can_always_load: false,
            always_load: false,
            trusted_id: Some(7),
        },
    });
    assert_eq!(
        serde_json::to_value(list).unwrap(),
        json!({
            "messageId": "11",
            "pictures": [{
                "index": 2, "filename": "logo.png", "kind": "webp", "label": "WebP",
                "size": 10, "width": 4, "height": null, "description": "Club logo",
                "state": "too_big"
            }],
            "inJunk": true,
            "sender": {
                "address": "news@harbor.example", "verified": true,
                "canAlwaysLoad": false, "alwaysLoad": false, "trustedId": "7"
            }
        })
    );
    let saved = SaveAllView {
        status: SaveStatus::Saved,
        folder: Some("Pictures".into()),
        saved: 3,
    };
    assert_eq!(
        serde_json::to_value(saved).unwrap(),
        json!({ "status": "saved", "folder": "Pictures", "saved": 3 })
    );
    let cancelled = SaveAllView {
        status: SaveStatus::Cancelled,
        folder: None,
        saved: 0,
    };
    assert_eq!(
        serde_json::to_value(cancelled).unwrap(),
        json!({ "status": "cancelled", "saved": 0 })
    );
}

#[test]
fn arguments_are_ids_only() {
    assert!(serde_json::from_value::<SenderArgs>(json!({ "senderId": 7 })).is_ok());
    for bad in [
        json!({ "senderId": 7, "address": "a@b.example" }),
        json!({ "senderId": "7" }),
        json!({}),
    ] {
        assert!(serde_json::from_value::<SenderArgs>(bad).is_err());
    }
}

#[test]
fn the_commands_are_in_their_groups() {
    for name in PICTURES_COMMANDS {
        assert!(super::super::mail::MAIL_COMMANDS.contains(name), "{name}");
    }
    for name in PICTURE_FILE_COMMANDS {
        assert!(
            super::super::attachments::ATTACHMENT_COMMANDS.contains(name),
            "{name}"
        );
        assert!(!super::super::mail::MAIL_COMMANDS.contains(name), "{name}");
    }
}

/// Counted first, then the ids, then the engine: without one, a good request
/// is `internal`; a bad id is `not_found`; a wrong field `invalid_body`; and
/// the 301st request in a minute is `rate_limited` before anything else.
#[tokio::test]
async fn requests_are_counted_then_checked_in_the_servers_order() {
    let host = MailHost::new(None);
    let run = |name: &'static str, args: Value| {
        let host = host.clone();
        async move {
            if PICTURE_FILE_COMMANDS.contains(&name) {
                super::super::attachments::dispatch(&host, name, args).await
            } else {
                super::super::mail::dispatch(&host, name, args).await
            }
        }
    };
    let err = run("mail_pictures", json!({ "messageId": 11 }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 500, "{err:?}");
    let err = run("mail_pictures", json!({ "messageId": 0 }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 404, "{err:?}");
    let err = run("mail_picture_data", json!({ "messageId": 11, "index": -1 }))
        .await
        .unwrap_err();
    assert!(matches!(err.status, 404 | 500), "{err:?}");
    let err = run(
        "mail_trust_sender",
        json!({ "messageId": 11, "address": "a@b.example" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 400, "{err:?}");
    let err = run("mail_remove_trusted_sender", json!({ "senderId": -3 }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 404, "{err:?}");
    // 300 a minute in all (five above were counted, the invalid body not).
    let mut limited = None;
    for _ in 0..400 {
        let err = run("mail_trusted_senders", json!({})).await.unwrap_err();
        if err.status == 429 {
            limited = Some(err);
            break;
        }
        assert_eq!(err.status, 500, "{err:?}");
    }
    let limited = limited.expect("rate limited");
    assert_eq!(limited.code, ErrorCode::RateLimited);
}
