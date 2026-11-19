use super::*;

fn store_with_folders() -> (Store, AccountId, FolderId, FolderId) {
    let mut store = Store::open_in_memory().unwrap();
    let account = store
        .insert_account(&AccountConfig::mailcow(
            "Ada",
            "ada@example.org",
            "mail.example.org",
        ))
        .unwrap();
    store
        .replace_folders(
            account,
            &[
                RemoteFolder {
                    path: "INBOX".into(),
                    name: "INBOX".into(),
                    delimiter: Some("/".into()),
                    role: Some(FolderRole::Inbox),
                    selectable: true,
                },
                RemoteFolder {
                    path: "Sent".into(),
                    name: "Sent".into(),
                    delimiter: Some("/".into()),
                    role: Some(FolderRole::Sent),
                    selectable: true,
                },
            ],
        )
        .unwrap();
    let folders = store.folders(account).unwrap();
    (store, account, folders[0].id, folders[1].id)
}

fn msg(uid: u32, id: &str, subject: &str, refs: &[&str], date: i64) -> NewMessage {
    NewMessage {
        uid,
        subject: Some(subject.into()),
        message_id_header: Some(id.into()),
        in_reply_to: refs.last().map_or_default(|r| vec![(*r).to_owned()]),
        references: refs.iter().map(|r| (*r).to_owned()).collect(),
        date: Some(date),
        from: vec![EmailAddress {
            name: None,
            address: format!("{id}-sender@example.org"),
        }],
        snippet: Some(format!("snippet {id}")),
        size: 100,
        ..NewMessage::default()
    }
}

fn conv_of(store: &Store, folder: FolderId, uid: u32) -> ConversationId {
    let summary = store
        .conversations_in_folder(folder, Paging::first(100))
        .unwrap();
    for c in summary.items {
        let conv = store.conversation(c.id).unwrap().unwrap();
        if conv
            .messages
            .iter()
            .any(|m| m.folder_id == folder && m.uid == uid)
        {
            return c.id;
        }
    }
    panic!("uid {uid} not found");
}

#[test]
fn migrations_are_idempotent() {
    let dir = std::env::temp_dir().join(format!("wemailit-store-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("m.sqlite3");
    let _ = std::fs::remove_file(&path);
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        i64::try_from(migrations::MIGRATIONS.len()).unwrap()
    );
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 1);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn threads_by_references_across_folders() {
    let (mut store, _, inbox, sent) = store_with_folders();
    store
        .insert_messages(inbox, &[msg(1, "a@x", "Plan", &[], 100)])
        .unwrap();
    // Our reply sits in Sent.
    store
        .insert_messages(sent, &[msg(1, "b@x", "Re: Plan", &["a@x"], 200)])
        .unwrap();
    // Their answer references both.
    store
        .insert_messages(inbox, &[msg(2, "c@x", "Re: Plan", &["a@x", "b@x"], 300)])
        .unwrap();
    let conv = conv_of(&store, inbox, 1);
    assert_eq!(conv, conv_of(&store, inbox, 2));
    assert_eq!(conv, conv_of(&store, sent, 1));

    let page = store
        .conversations_in_folder(inbox, Paging::first(10))
        .unwrap();
    assert_eq!(page.total, 1);
    let c = &page.items[0];
    assert_eq!(c.message_count, 3);
    assert_eq!(c.unread_count, 3);
    assert_eq!(c.subject.as_deref(), Some("Plan"));
    assert_eq!(c.latest_date, Some(300));
    assert_eq!(c.snippet.as_deref(), Some("snippet c@x"));
    assert_eq!(c.participants[0].address, "c@x-sender@example.org");
    assert_eq!(c.participants.len(), 3);

    let full = store.conversation(conv).unwrap().unwrap();
    let ids: Vec<_> = full
        .messages
        .iter()
        .map(|m| m.message_id_header.clone().unwrap())
        .collect();
    assert_eq!(ids, ["a@x", "b@x", "c@x"]);
}

#[test]
fn reply_arriving_first_and_siblings_with_missing_parent_merge() {
    let (mut store, _, inbox, _) = store_with_folders();
    // Two replies to a parent we do not have yet.
    store
        .insert_messages(
            inbox,
            &[
                msg(1, "r1@x", "Re: Topic", &["p@x"], 200),
                msg(2, "r2@x", "Re: Topic", &["p@x"], 300),
                msg(3, "other@x", "Unrelated", &[], 50),
            ],
        )
        .unwrap();
    assert_eq!(conv_of(&store, inbox, 1), conv_of(&store, inbox, 2));
    // The parent arrives.
    store
        .insert_messages(inbox, &[msg(4, "p@x", "Topic", &[], 100)])
        .unwrap();
    assert_eq!(conv_of(&store, inbox, 4), conv_of(&store, inbox, 1));
    assert_ne!(conv_of(&store, inbox, 3), conv_of(&store, inbox, 1));
    assert_eq!(
        store
            .conversations_in_folder(inbox, Paging::first(10))
            .unwrap()
            .total,
        2
    );
}

#[test]
fn merges_two_conversations_joined_by_a_later_message() {
    // Joining by reference requires the same normalised subject (a reference alone
    // can be forged), so both starts share the subject here.
    let (mut store, _, inbox, _) = store_with_folders();
    store
        .insert_messages(
            inbox,
            &[
                msg(1, "a@x", "Plan", &[], 100),
                msg(2, "b@x", "Plan", &[], 110),
            ],
        )
        .unwrap();
    assert_ne!(conv_of(&store, inbox, 1), conv_of(&store, inbox, 2));
    store
        .insert_messages(inbox, &[msg(3, "c@x", "Re: Plan", &["a@x", "b@x"], 120)])
        .unwrap();
    let c = conv_of(&store, inbox, 1);
    assert_eq!(c, conv_of(&store, inbox, 2));
    assert_eq!(c, conv_of(&store, inbox, 3));
}

#[test]
fn subject_fallback_only_for_prefixed_subjects_without_references() {
    // The subject fallback also requires a shared participant: message 1 is
    // addressed to the sender of the reply.
    let (mut store, _, inbox, _) = store_with_folders();
    let mut first = msg(1, "a@x", "Lunch?", &[], 100);
    first.to = vec![addr("b@x-sender@example.org")];
    store
        .insert_messages(
            inbox,
            &[
                first,
                msg(2, "b@x", "RE: lunch?", &[], 200),
                msg(3, "c@x", "Lunch?", &[], 300),
            ],
        )
        .unwrap();
    assert_eq!(conv_of(&store, inbox, 1), conv_of(&store, inbox, 2));
    // Same subject without a prefix is a new conversation.
    assert_ne!(conv_of(&store, inbox, 3), conv_of(&store, inbox, 1));
}

fn addr(address: &str) -> EmailAddress {
    EmailAddress {
        name: None,
        address: address.into(),
    }
}

/// INBOX, Junk and Trash.
fn store_with_junk() -> (Store, FolderId, FolderId, FolderId) {
    let (mut store, account, _, _) = store_with_folders();
    let folder = |path: &str, role| RemoteFolder {
        path: path.into(),
        name: path.into(),
        delimiter: Some("/".into()),
        role: Some(role),
        selectable: true,
    };
    store
        .replace_folders(
            account,
            &[
                folder("INBOX", FolderRole::Inbox),
                folder("Junk", FolderRole::Junk),
                folder("Trash", FolderRole::Trash),
            ],
        )
        .unwrap();
    let id = |store: &Store, name: &str| {
        store
            .folders(account)
            .unwrap()
            .into_iter()
            .find(|f| f.name == name)
            .unwrap()
            .id
    };
    let (inbox, junk, trash) = (id(&store, "INBOX"), id(&store, "Junk"), id(&store, "Trash"));
    (store, inbox, junk, trash)
}

/// Finding 4: a phishing mail in Junk that references (or forges) a trusted
/// thread's Message-ID must not join it, merge it, or show up in its listing.
#[test]
fn junk_and_trash_never_join_other_threads() {
    let (mut store, inbox, junk, trash) = store_with_junk();
    store
        .insert_messages(inbox, &[msg(1, "a@x", "Invoice", &[], 100)])
        .unwrap();
    let mut phish = msg(1, "evil@x", "Re: Invoice", &["a@x"], 200);
    phish.snippet = Some("pay to this account".into());
    let mut forged = msg(2, "a@x", "Invoice", &[], 300);
    forged.snippet = Some("forged copy".into());
    store.insert_messages(junk, &[phish, forged]).unwrap();
    store
        .insert_messages(trash, &[msg(1, "t@x", "Re: Invoice", &["a@x"], 400)])
        .unwrap();
    let thread = conv_of(&store, inbox, 1);
    assert_ne!(conv_of(&store, junk, 1), thread);
    assert_ne!(conv_of(&store, junk, 2), thread);
    assert_ne!(conv_of(&store, trash, 1), thread);
    assert_ne!(conv_of(&store, trash, 1), conv_of(&store, junk, 1));
    // Junk messages still thread among themselves.
    assert_eq!(conv_of(&store, junk, 1), conv_of(&store, junk, 2));
    // A later Inbox reply referencing both does not pull the Junk thread in.
    store
        .insert_messages(
            inbox,
            &[msg(2, "b@x", "Re: Invoice", &["a@x", "evil@x"], 500)],
        )
        .unwrap();
    assert_eq!(conv_of(&store, inbox, 2), thread);
    assert_ne!(conv_of(&store, junk, 1), thread);
    let page = store
        .conversations_in_folder(inbox, Paging::first(10))
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].message_count, 2);
    assert_eq!(page.items[0].snippet.as_deref(), Some("snippet b@x"));
}

/// Finding 4: listings only use messages of the listed folder's scope, even for a
/// conversation that mixes scopes (data from before the rule, or a folder whose
/// role changed).
#[test]
fn listing_ignores_messages_of_other_scopes() {
    let (mut store, inbox, junk, _) = store_with_junk();
    store
        .insert_messages(inbox, &[msg(1, "a@x", "Invoice", &[], 100)])
        .unwrap();
    let mut phish = msg(1, "evil@x", "Urgent", &[], 900);
    phish.snippet = Some("pay to this account".into());
    store.insert_messages(junk, &[phish]).unwrap();
    let thread = conv_of(&store, inbox, 1);
    store
        .conn
        .execute(
            "UPDATE messages SET conversation_id = ?1 WHERE folder_id = ?2",
            params![thread.0, junk.0],
        )
        .unwrap();
    let page = store
        .conversations_in_folder(inbox, Paging::first(10))
        .unwrap();
    let c = &page.items[0];
    assert_eq!(c.message_count, 1);
    assert_eq!(c.unread_count, 1);
    assert_eq!(c.latest_date, Some(100));
    assert_eq!(c.snippet.as_deref(), Some("snippet a@x"));
    assert_eq!(c.participants.len(), 1);
    let junk_page = store
        .conversations_in_folder(junk, Paging::first(10))
        .unwrap();
    assert_eq!(junk_page.items[0].message_count, 1);
    assert_eq!(junk_page.items[0].subject.as_deref(), Some("Urgent"));
}

/// Finding 4: a reference alone does not join a thread with another subject, and
/// the subject fallback needs a shared participant.
#[test]
fn hijacking_by_reference_or_subject_is_refused() {
    let (mut store, _, inbox, _) = store_with_folders();
    let mut start = msg(1, "a@x", "Lunch?", &[], 100);
    start.to = vec![addr("ada@example.org"), addr("bob@example.org")];
    store.insert_messages(inbox, &[start]).unwrap();
    let thread = conv_of(&store, inbox, 1);
    store
        .insert_messages(
            inbox,
            &[
                // References the thread but is about something else.
                msg(2, "b@x", "Your account is locked", &["a@x"], 200),
                // Subject fallback from a stranger (the account owner is in both
                // recipient lists, which does not count).
                {
                    let mut m = msg(3, "c@x", "Re: Lunch?", &[], 300);
                    m.to = vec![addr("Ada@Example.org")];
                    m
                },
                // Subject fallback from someone in the conversation.
                {
                    let mut m = msg(4, "d@x", "Re: Lunch?", &[], 400);
                    m.from = vec![addr("BOB@example.org")];
                    m
                },
                // The account's own reply to someone in the conversation.
                {
                    let mut m = msg(5, "e@x", "AW: Lunch?", &[], 500);
                    m.from = vec![addr("ada@example.org")];
                    m.to = vec![addr("a@x-sender@example.org")];
                    m
                },
            ],
        )
        .unwrap();
    assert_ne!(conv_of(&store, inbox, 2), thread);
    assert_ne!(conv_of(&store, inbox, 3), thread);
    assert_eq!(conv_of(&store, inbox, 4), thread);
    assert_eq!(conv_of(&store, inbox, 5), thread);
}

#[test]
fn duplicate_uid_updates_flags_only() {
    let (mut store, _, inbox, _) = store_with_folders();
    assert_eq!(
        store
            .insert_messages(inbox, &[msg(1, "a@x", "One", &[], 100)])
            .unwrap(),
        1
    );
    let mut again = msg(1, "a@x", "One", &[], 100);
    again.flags.seen = true;
    assert_eq!(store.insert_messages(inbox, &[again]).unwrap(), 0);
    let folder = store.folder(inbox).unwrap().unwrap();
    assert_eq!((folder.total_count, folder.unread_count), (1, 0));
}

#[test]
fn flag_updates_count_only_real_changes() {
    let (mut store, _, inbox, _) = store_with_folders();
    store
        .insert_messages(
            inbox,
            &[
                msg(1, "a@x", "One", &[], 100),
                msg(2, "b@x", "Two", &[], 100),
            ],
        )
        .unwrap();
    let seen = MessageFlags {
        seen: true,
        keywords: vec!["$Forwarded".into()],
        ..MessageFlags::default()
    };
    let changed = store
        .update_flags(
            inbox,
            &[
                (1, seen.clone(), Some(5)),
                (2, MessageFlags::default(), Some(5)),
                (99, seen.clone(), None),
            ],
        )
        .unwrap();
    assert_eq!(changed, 1);
    let page = store
        .conversations_in_folder(inbox, Paging::first(10))
        .unwrap();
    let conv = store.conversation(page.items[1].id).unwrap().unwrap();
    assert_eq!(conv.messages[0].flags, seen);
}

#[test]
fn removing_messages_cleans_up_conversations() {
    let (mut store, account, inbox, sent) = store_with_folders();
    store
        .insert_messages(
            inbox,
            &[
                msg(1, "a@x", "One", &[], 100),
                msg(2, "b@x", "Two", &[], 200),
            ],
        )
        .unwrap();
    store
        .insert_messages(sent, &[msg(1, "c@x", "Re: One", &["a@x"], 150)])
        .unwrap();
    assert_eq!(store.remove_uids(inbox, &[1, 7]).unwrap(), 1);
    assert_eq!(store.uids(inbox).unwrap(), vec![2]);
    // The conversation survives through the copy in Sent.
    assert_eq!(
        store
            .conversations_in_folder(sent, Paging::first(10))
            .unwrap()
            .total,
        1
    );
    store.reset_folder(sent, 99).unwrap();
    let left: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM conversations WHERE account_id = ?1",
            [account.0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 1);
    let state = store.sync_state(sent).unwrap();
    assert_eq!(state.uidvalidity, Some(99));
    assert_eq!(state.uidnext, None);
}

#[test]
fn paging_and_ordering() {
    let (mut store, _, inbox, _) = store_with_folders();
    let messages: Vec<_> = (1..=7)
        .map(|i| {
            msg(
                i,
                &format!("m{i}@x"),
                &format!("Subject {i}"),
                &[],
                i64::from(i) * 10,
            )
        })
        .collect();
    store.insert_messages(inbox, &messages).unwrap();
    let page = store
        .conversations_in_folder(
            inbox,
            Paging {
                offset: 2,
                limit: 3,
            },
        )
        .unwrap();
    assert_eq!(page.total, 7);
    let subjects: Vec<_> = page
        .items
        .iter()
        .map(|c| c.subject.clone().unwrap())
        .collect();
    assert_eq!(subjects, ["Subject 5", "Subject 4", "Subject 3"]);
    let capped = store
        .conversations_in_folder(
            inbox,
            Paging {
                offset: 0,
                limit: 10_000,
            },
        )
        .unwrap();
    assert_eq!(capped.paging.limit, Paging::MAX_LIMIT);
}

#[test]
fn replace_folders_removes_vanished_folders_and_their_messages() {
    let (mut store, account, inbox, sent) = store_with_folders();
    store
        .insert_messages(sent, &[msg(1, "a@x", "One", &[], 100)])
        .unwrap();
    store
        .set_sync_state(
            inbox,
            FolderSyncState {
                uidvalidity: Some(1),
                uidnext: Some(5),
                highestmodseq: Some(77),
            },
        )
        .unwrap();
    let removed = store
        .replace_folders(
            account,
            &[RemoteFolder {
                path: "INBOX".into(),
                name: "INBOX".into(),
                delimiter: Some("/".into()),
                role: Some(FolderRole::Inbox),
                selectable: true,
            }],
        )
        .unwrap();
    assert_eq!(removed, 1);
    assert!(store.folder(sent).unwrap().is_none());
    // Sync state of surviving folders is kept.
    assert_eq!(store.sync_state(inbox).unwrap().highestmodseq, Some(77));
}

#[test]
fn bodies_are_cached() {
    let (mut store, _, inbox, _) = store_with_folders();
    store
        .insert_messages(inbox, &[msg(1, "a@x", "One", &[], 100)])
        .unwrap();
    let id = store
        .conversation(conv_of(&store, inbox, 1))
        .unwrap()
        .unwrap()
        .messages[0]
        .id;
    assert!(store.raw_body(id).unwrap().is_none());
    store
        .store_body(id, b"raw", true, Some("new snippet"))
        .unwrap();
    assert_eq!(store.raw_body(id).unwrap().as_deref(), Some(&b"raw"[..]));
    let m = store.message(id).unwrap().unwrap();
    assert!(m.has_attachments);
    assert_eq!(m.snippet.as_deref(), Some("new snippet"));
    let loc = store.message_location(id).unwrap().unwrap();
    assert_eq!((loc.folder_path.as_str(), loc.uid), ("INBOX", 1));
}
