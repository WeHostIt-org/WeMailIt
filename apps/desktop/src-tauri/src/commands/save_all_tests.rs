//! Save All for attachments: the arguments (the message only), the order of
//! checks, the wire shapes, and how a run goes on past one file's failure,
//! stops on the folder's, and stops when asked.

use serde_json::json;

use super::*;

fn file(index: u32, name: &str) -> FileView {
    FileView {
        index,
        name: name.to_owned(),
        saved_as: None,
        same_name_as: None,
        size: 10,
        state: FileState::Waiting,
        note: None,
    }
}

#[test]
fn arguments_are_the_message_only() {
    for ok in [
        json!({ "messageId": 1 }),
        json!({ "messageId": 1, "again": "same_folder" }),
        json!({ "messageId": 1, "again": "other_folder" }),
        json!({ "messageId": 1, "again": null }),
    ] {
        assert!(
            serde_json::from_value::<SaveAllArgs>(ok.clone()).is_ok(),
            "{ok}"
        );
    }
    for bad in [
        json!({ "messageId": 1, "folder": "C:\\Users" }),
        json!({ "messageId": 1, "path": "C:\\Users\\a.pdf" }),
        json!({ "messageId": 1, "fileName": "a.exe" }),
        json!({ "messageId": 1, "names": ["a.pdf"] }),
        json!({ "messageId": 1, "index": 0 }),
        json!({ "messageId": 1, "indexes": [0, 1] }),
        json!({ "messageId": 1, "again": "C:\\Users" }),
        json!({ "messageId": "1" }),
        json!({}),
    ] {
        assert!(
            serde_json::from_value::<SaveAllArgs>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    // Progress and Stop take the message only too.
    assert!(serde_json::from_value::<MessageArgs>(json!({ "messageId": 1, "x": 1 })).is_err());
}

#[test]
fn write_failures_of_the_folder_stop_and_the_others_do_not() {
    assert_eq!(note_of(WriteError::BadTarget), FileNote::Folder);
    assert_eq!(note_of(WriteError::Io), FileNote::Folder);
    assert_eq!(note_of(WriteError::TooLarge), FileNote::TooLarge);
    assert_eq!(note_of(WriteError::TimedOut), FileNote::TimedOut);
    assert_eq!(note_of(WriteError::Source), FileNote::Unreadable);
    // The name could not be used: that file failed, the run goes on.
    assert_eq!(note_of(WriteError::Name), FileNote::Name);
}

/// Locking the app between two files stops the run before the next one, as
/// Stop does.
#[tokio::test]
async fn a_lock_stops_the_run_before_the_next_file() {
    let mut files = vec![file(0, "a.pdf"), file(1, "b.pdf"), file(2, "c.pdf")];
    let locked = AtomicBool::new(false);
    let (status, tried) = run_files(
        &mut files,
        &[0, 1, 2],
        || locked.load(Ordering::SeqCst),
        |_| {},
        |f| {
            if f.index == 0 {
                locked.store(true, Ordering::SeqCst);
            }
            async move { Ok(f.name) }
        },
    )
    .await;
    assert_eq!((status, tried), (SaveAllStatus::Stopped, 1));
    assert_eq!(files[1].state, FileState::Waiting);
}

fn finished_view(message: u32) -> SaveAllAttachmentsView {
    SaveAllAttachmentsView {
        status: SaveAllStatus::Done,
        folder: Some("Projects".into()),
        files: vec![FileView {
            state: FileState::Failed,
            note: Some(FileNote::Unreadable),
            ..file(message, "a.pdf")
        }],
        retried: 0,
        all_in_folder: true,
    }
}

/// The last result is kept per message, for the newest `MAX_REMEMBERED`
/// messages only; locking forgets every one and stops every run; removing an
/// account forgets them.
#[test]
fn results_are_kept_per_message_bounded_and_forgotten_on_lock() {
    let mut state = SaveAllState::default();
    let total = i64::try_from(MAX_REMEMBERED).unwrap() + 5;
    for m in 1..=total {
        let index = u32::try_from(m).unwrap();
        state.remember(m, std::env::temp_dir(), finished_view(index));
    }
    assert_eq!(state.finished.len(), MAX_REMEMBERED);
    // The oldest five are forgotten, the newest kept.
    for m in 1..=5 {
        assert!(!state.finished.contains_key(&m), "{m}");
    }
    assert!(state.finished.contains_key(&total));
    // A newer result for a kept message replaces its own only.
    state.remember(6, std::env::temp_dir(), finished_view(60));
    assert_eq!(state.finished.len(), MAX_REMEMBERED);
    assert_eq!(state.finished[&6].view.files[0].index, 60);
    let stop = Arc::new(AtomicBool::new(false));
    state.running.insert(
        99,
        Running {
            folder: Some("Projects".into()),
            files: Vec::new(),
            stop: stop.clone(),
        },
    );
    state.lock();
    assert!(state.finished.is_empty());
    assert!(
        stop.load(Ordering::SeqCst),
        "the run stops before its next file"
    );
    state.remember(1, std::env::temp_dir(), finished_view(1));
    state.forget_results();
    assert!(state.finished.is_empty());
}

#[tokio::test]
async fn a_run_goes_on_past_one_files_failure() {
    let mut files = vec![
        file(0, "Q4 Planning.pdf"),
        file(1, "Budget.xlsx"),
        file(2, "photo.jpg"),
        FileView {
            same_name_as: Some("photo.jpg".into()),
            ..file(3, "photo (2).jpg")
        },
        file(5, "notes.txt"),
    ];
    let stop = AtomicBool::new(false);
    let mut seen = Vec::new();
    let (status, tried) = run_files(
        &mut files,
        &[0, 1, 2, 3, 4],
        || stop.load(Ordering::SeqCst),
        |f| seen.push(f.iter().filter(|f| f.state == FileState::Saving).count()),
        |f| async move {
            match f.index {
                0 => Ok("Q4 Planning (2).pdf".to_owned()),
                1 => Err(FileNote::Unreadable),
                5 => Err(FileNote::TimedOut),
                _ => Ok(f.name),
            }
        },
    )
    .await;
    assert_eq!((status, tried), (SaveAllStatus::Done, 5));
    let outcome: Vec<_> = files.iter().map(|f| (f.state, f.note)).collect();
    assert_eq!(
        outcome,
        [
            (FileState::Saved, Some(FileNote::AlreadyThere)),
            (FileState::Failed, Some(FileNote::Unreadable)),
            (FileState::Saved, None),
            (FileState::Saved, Some(FileNote::SameName)),
            (FileState::Failed, Some(FileNote::TimedOut)),
        ]
    );
    assert_eq!(files[0].saved_as.as_deref(), Some("Q4 Planning (2).pdf"));
    // Each step was told: one file saving at a time, then none.
    assert_eq!(seen, [1, 0, 1, 0, 1, 0, 1, 0, 1, 0]);
}

#[tokio::test]
async fn a_folder_failure_stops_at_once() {
    let mut files = vec![file(0, "a.pdf"), file(1, "b.pdf"), file(2, "c.pdf")];
    let stop = AtomicBool::new(false);
    let (status, tried) = run_files(
        &mut files,
        &[0, 1, 2],
        || stop.load(Ordering::SeqCst),
        |_| {},
        |f| async move {
            if f.index == 1 {
                Err(FileNote::Folder)
            } else {
                Ok(f.name)
            }
        },
    )
    .await;
    assert_eq!((status, tried), (SaveAllStatus::FolderFailed, 2));
    assert_eq!(files[0].state, FileState::Saved);
    assert_eq!(
        (files[1].state, files[1].note),
        (FileState::Failed, Some(FileNote::Folder))
    );
    assert_eq!(files[2].state, FileState::Waiting, "never tried");
}

#[tokio::test]
async fn stop_finishes_the_file_being_written_and_tries_no_more() {
    let mut files = vec![file(0, "a.pdf"), file(1, "b.pdf"), file(2, "c.pdf")];
    let stop = AtomicBool::new(false);
    let (status, tried) = run_files(
        &mut files,
        &[0, 1, 2],
        || stop.load(Ordering::SeqCst),
        |_| {},
        |f| {
            // Stop is pressed while the second file is written.
            if f.index == 1 {
                stop.store(true, Ordering::SeqCst);
            }
            async move { Ok(f.name) }
        },
    )
    .await;
    assert_eq!((status, tried), (SaveAllStatus::Stopped, 2));
    assert_eq!(files[1].state, FileState::Saved, "finished, not cut off");
    assert_eq!(files[2].state, FileState::Waiting);
}

#[tokio::test]
async fn try_again_tries_only_what_is_given() {
    let mut files = vec![
        FileView {
            state: FileState::Saved,
            saved_as: Some("a.pdf".into()),
            ..file(0, "a.pdf")
        },
        file(1, "b.pdf"),
    ];
    let stop = AtomicBool::new(false);
    let mut asked = Vec::new();
    let (status, tried) = run_files(
        &mut files,
        &[1],
        || stop.load(Ordering::SeqCst),
        |_| {},
        |f| {
            asked.push(f.index);
            async move { Ok(f.name) }
        },
    )
    .await;
    assert_eq!((status, tried), (SaveAllStatus::Done, 1));
    assert_eq!(asked, [1]);
    assert!(files.iter().all(|f| f.state == FileState::Saved));
}

#[test]
fn the_views_have_their_wire_shape() {
    let view = SaveAllAttachmentsView {
        status: SaveAllStatus::FolderFailed,
        folder: Some("Projects".into()),
        files: vec![
            FileView {
                state: FileState::Saved,
                saved_as: Some("photo (2).jpg".into()),
                same_name_as: Some("photo.jpg".into()),
                note: Some(FileNote::SameName),
                ..file(3, "photo (2).jpg")
            },
            FileView {
                state: FileState::Failed,
                note: Some(FileNote::Folder),
                ..file(4, "notes.txt")
            },
        ],
        retried: 0,
        all_in_folder: false,
    };
    assert_eq!(
        serde_json::to_value(view.clone()).unwrap(),
        json!({
            "status": "folder_failed",
            "folder": "Projects",
            "files": [
                { "index": 3, "name": "photo (2).jpg", "savedAs": "photo (2).jpg",
                  "sameNameAs": "photo.jpg", "size": 10, "state": "saved", "note": "same_name" },
                { "index": 4, "name": "notes.txt", "size": 10, "state": "failed",
                  "note": "folder" }
            ],
            "retried": 0,
            "allInFolder": false
        })
    );
    assert_eq!(
        serde_json::to_value(ProgressView {
            running: false,
            folder: None,
            files: Vec::new(),
            result: None,
        })
        .unwrap(),
        json!({ "running": false, "files": [] })
    );
    // Not running, with the remembered result.
    let progress = serde_json::to_value(ProgressView {
        running: false,
        folder: None,
        files: Vec::new(),
        result: Some(view),
    })
    .unwrap();
    assert_eq!(progress["result"]["status"], "folder_failed");
    assert_eq!(progress["result"]["files"][1]["note"], "folder");
    assert_eq!(serde_json::to_value(FileNote::Name).unwrap(), json!("name"));
    assert_eq!(
        serde_json::to_value(StopView { stopping: true }).unwrap(),
        json!({ "stopping": true })
    );
}

#[test]
fn only_the_folders_own_name_reaches_the_window() {
    let folder = std::env::temp_dir().join("Projects");
    assert_eq!(shown_folder(&folder), "Projects");
}

#[test]
fn the_commands_are_attachment_commands() {
    for name in SAVE_ALL_COMMANDS {
        assert!(
            super::super::attachments::ATTACHMENT_COMMANDS.contains(name),
            "{name}"
        );
        assert!(!super::super::mail::MAIL_COMMANDS.contains(name), "{name}");
    }
}

/// Counted first, then the id, then the engine: without one, a good request
/// is `internal`; a bad id `not_found`; a path or a name `invalid_body`.
/// Progress and Stop of a message with nothing running answer plainly.
#[tokio::test]
async fn requests_are_checked_in_the_servers_order() {
    let host = MailHost::new(None);
    let run = |name: &'static str, args: Value| {
        let host = host.clone();
        async move { super::super::attachments::dispatch(&host, name, args).await }
    };
    let err = run("mail_save_attachments", json!({ "messageId": 11 }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 500, "{err:?}");
    let err = run("mail_save_attachments", json!({ "messageId": 0 }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 404, "{err:?}");
    let err = run(
        "mail_save_attachments",
        json!({ "messageId": 11, "folder": "C:\\Windows" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 400, "{err:?}");
    let progress = run("mail_save_attachments_progress", json!({ "messageId": 11 }))
        .await
        .unwrap();
    assert_eq!(progress, json!({ "running": false, "files": [] }));
    let stopped = run("mail_save_attachments_stop", json!({ "messageId": 11 }))
        .await
        .unwrap();
    assert_eq!(stopped, json!({ "stopping": false }));
    let err = run("mail_save_attachments_stop", json!({ "messageId": -1 }))
        .await
        .unwrap_err();
    assert_eq!(err.status, 404, "{err:?}");
}
