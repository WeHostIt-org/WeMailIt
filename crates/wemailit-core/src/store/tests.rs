use super::test_support::{on_postgres, test_store, testing_postgres};
use super::*;

// Every test that does not open a file or migrate an old SQLite database
// runs again on PostgreSQL (see `test_support`).
on_postgres!(
    ids_are_never_reused,
    folder_list_is_capped,
    threads_by_references_across_folders,
    reply_arriving_first_and_siblings_with_missing_parent_merge,
    merges_two_conversations_joined_by_a_later_message,
    outsiders_cannot_merge_conversations,
    subject_fallback_only_for_prefixed_subjects_without_references,
    junk_and_trash_never_join_other_threads,
    listing_ignores_messages_of_other_scopes,
    hijacking_by_reference_or_subject_is_refused,
    duplicate_uid_updates_flags_only,
    flag_updates_count_only_real_changes,
    removing_messages_cleans_up_conversations,
    paging_and_ordering,
    replace_folders_removes_vanished_folders_and_their_messages,
    bodies_are_cached,
    store_body_is_guarded_by_the_message_location,
    nul_in_stored_text_becomes_a_replacement_character,
    nul_in_stored_json_never_reaches_a_jsonb_read,
    body_cache_is_bounded_per_account,
    accounts_per_owner_are_capped,
    send_keys_record_outcomes_and_expire,
    a_kept_sent_message_goes_when_its_draft_copy_leaves_its_folder,
    kept_sent_messages_are_bounded_by_age_count_and_bytes,
    a_sync_that_keeps_a_sent_draft_leaves_the_in_sent_mark,
    a_draft_copy_sent_twice_keeps_both_sent_messages,
    a_new_store_has_a_lasting_random_id,
    folders_sort_without_regard_to_ascii_case_only,
    postgres_schema_matches_the_sqlite_schema,
    list_members_go_with_their_list,
    list_undo_is_kept_briefly_for_its_owner_only,
    one_open_transfer_per_item,
    a_transfer_racing_another_writer_is_refused,
    only_the_one_open_index_is_the_refusal,
    the_target_of_an_open_move_from_another_account_is_busy,
);

/// Columns (name, NOT NULL), foreign keys (column, parent table and
/// column, ON DELETE) and index names of each table of `store`.
type Shape = std::collections::BTreeMap<
    String,
    (
        std::collections::BTreeSet<(String, bool)>,
        std::collections::BTreeSet<(String, String, String, String)>,
    ),
>;

fn sqlite_shape(store: &Store) -> (Shape, std::collections::BTreeSet<String>) {
    let conn = &store.conn;
    let tables: Vec<String> = conn
        .query_map(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name NOT LIKE 'sqlite_%' AND name NOT LIKE 'message_search%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut shape = Shape::new();
    for table in tables {
        let columns = conn
            .query_map(
                "SELECT name, \"notnull\" != 0 OR pk > 0 FROM pragma_table_info(?1)",
                [&table],
                |r| Ok((r.get::<String>(0)?, r.get::<bool>(1)?)),
            )
            .unwrap()
            .into_iter()
            .collect();
        let keys = conn
            .query_map(
                "SELECT f.\"from\", f.\"table\", COALESCE(f.\"to\", \
                   (SELECT p.name FROM pragma_table_info(f.\"table\") p WHERE p.pk = 1)), \
                   f.on_delete FROM pragma_foreign_key_list(?1) f",
                [&table],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
            .into_iter()
            .collect();
        shape.insert(table, (columns, keys));
    }
    let indexes = conn
        .query_map(
            "SELECT name FROM sqlite_master WHERE type = 'index' \
             AND name NOT LIKE 'sqlite_autoindex%'",
            [],
            |r| r.get(0),
        )
        .unwrap()
        .into_iter()
        .collect();
    (shape, indexes)
}

fn postgres_shape(store: &Store) -> (Shape, std::collections::BTreeSet<String>) {
    let conn = &store.conn;
    let tables: Vec<String> = conn
        .query_map(
            "SELECT table_name::text FROM information_schema.tables \
             WHERE table_schema = current_schema() AND table_type = 'BASE TABLE' \
             AND table_name::text NOT IN ('message_search', 'schema_version')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut shape = Shape::new();
    for table in tables {
        let columns = conn
            .query_map(
                "SELECT column_name::text, is_nullable::text = 'NO' \
                 FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name::text = ?1",
                [&table],
                |r| Ok((r.get::<String>(0)?, r.get::<bool>(1)?)),
            )
            .unwrap()
            .into_iter()
            // The `seq` identity stands in for SQLite's `rowid`.
            .filter(|(name, _)| name != "seq")
            .collect();
        let keys = conn
            .query_map(
                "SELECT a.attname::text, rf.relname::text, af.attname::text, \
                   CASE c.confdeltype WHEN 'c' THEN 'CASCADE' WHEN 'n' THEN 'SET NULL' \
                     WHEN 'r' THEN 'RESTRICT' WHEN 'd' THEN 'SET DEFAULT' \
                     ELSE 'NO ACTION' END \
                 FROM pg_constraint c \
                 JOIN pg_class cl ON cl.oid = c.conrelid \
                 JOIN pg_namespace n ON n.oid = cl.relnamespace \
                 JOIN pg_class rf ON rf.oid = c.confrelid \
                 CROSS JOIN LATERAL unnest(c.conkey, c.confkey) AS k(own, parent) \
                 JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.own \
                 JOIN pg_attribute af ON af.attrelid = c.confrelid AND af.attnum = k.parent \
                 WHERE c.contype = 'f' AND n.nspname = current_schema() \
                   AND cl.relname::text = ?1",
                [&table],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
            .into_iter()
            .collect();
        shape.insert(table, (columns, keys));
    }
    let indexes = conn
        .query_map(
            "SELECT indexname::text FROM pg_indexes WHERE schemaname = current_schema()",
            [],
            |r| r.get(0),
        )
        .unwrap()
        .into_iter()
        .collect();
    (shape, indexes)
}

/// The PostgreSQL schema has the end state of the SQLite migrations: the
/// same tables, columns, NOT NULL, foreign keys with their ON DELETE, and
/// every SQLite index (PostgreSQL adds its key indexes and the search
/// index's; `message_search` is a table of its own design, `pg_schema.rs`,
/// and `schema_version` stands in for SQLite's `PRAGMA user_version`).
fn postgres_schema_matches_the_sqlite_schema() {
    assert!(testing_postgres());
    let (lite, lite_indexes) = sqlite_shape(&Store::open_in_memory().unwrap());
    let (pg, pg_indexes) = postgres_shape(&test_store());
    assert_eq!(
        lite.keys().collect::<Vec<_>>(),
        pg.keys().collect::<Vec<_>>()
    );
    for (table, (columns, keys)) in &lite {
        assert_eq!(columns, &pg[table].0, "columns of {table}");
        assert_eq!(keys, &pg[table].1, "foreign keys of {table}");
    }
    let missing: Vec<_> = lite_indexes.difference(&pg_indexes).collect();
    assert!(missing.is_empty(), "indexes missing: {missing:?}");
}

/// A list's member rows go with the list, however it is removed: its own
/// row, its stored item, several lists at once, or its account (on
/// PostgreSQL the key is not enforced and a statement trigger does the
/// `ON DELETE CASCADE`, `pg_schema.rs`).
#[test]
fn list_members_go_with_their_list() {
    let store = test_store();
    let conn = &store.conn;
    conn.execute(
        "INSERT INTO accounts (id, config_json, created_at, owner) VALUES (1, '{}', 0, 'local')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO dav_collections (id, account_id, kind, host, href, href_key, home, \
             discovered_at) VALUES (1, 1, 'contacts', 'h', '/b/', '/b/', '/', 0)",
        [],
    )
    .unwrap();
    for id in 1..=4i64 {
        let href = format!("/b/{id}.vcf");
        conn.execute(
            "INSERT INTO dav_items (id, collection_id, account_id, href, href_key, size, \
                 last_seen, raw) VALUES (?1, 1, 1, ?2, ?2, 1, 0, ?3)",
            params![id, href, b"x".to_vec()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO contact_index (item_id, collection_id, account_id, is_group, name, \
                 name_last_first, company, sort_first, sort_last, letter_first, letter_last, \
                 name_key, name_text, search_text, member_count) \
             VALUES (?1, 1, 1, 1, 'L', 'L', '', 'l', 'l', 'L', 'L', 'l', ' l ', ' l ', 3)",
            [id],
        )
        .unwrap();
        for position in 0..3i64 {
            conn.execute(
                "INSERT INTO contact_members (item_id, position, uid_key) VALUES (?1, ?2, 'u')",
                params![id, position],
            )
            .unwrap();
        }
    }
    let members = |item: Option<i64>| -> i64 {
        match item {
            Some(item) => conn
                .query_row(
                    "SELECT COUNT(*) FROM contact_members WHERE item_id = ?1",
                    [item],
                    |r| r.get(0),
                )
                .unwrap(),
            None => conn
                .query_row("SELECT COUNT(*) FROM contact_members", [], |r| r.get(0))
                .unwrap(),
        }
    };
    assert_eq!(members(None), 12);
    // Its stored item removed (the list's row goes by the key).
    conn.execute("DELETE FROM dav_items WHERE id = 1", [])
        .unwrap();
    assert_eq!((members(Some(1)), members(None)), (0, 9));
    // Two lists' rows in one statement.
    conn.execute("DELETE FROM contact_index WHERE item_id IN (2, 3)", [])
        .unwrap();
    assert_eq!(
        (members(Some(2)), members(Some(3)), members(None)),
        (0, 0, 3)
    );
    // The account removed: everything under it goes.
    conn.execute("DELETE FROM accounts WHERE id = 1", [])
        .unwrap();
    assert_eq!(members(None), 0);
    let lists: i64 = conn
        .query_row("SELECT COUNT(*) FROM contact_index", [], |r| r.get(0))
        .unwrap();
    assert_eq!(lists, 0);
}

/// Every new store gets a random identifier of its own (SQLite in memory
/// and each PostgreSQL schema alike), which does not change.
#[test]
fn a_new_store_has_a_lasting_random_id() {
    let a = test_store();
    let id = a.store_id().unwrap();
    assert_eq!(id.len(), 32, "{id}");
    assert_eq!(a.store_id().unwrap(), id);
    assert_ne!(test_store().store_id().unwrap(), id);
}

/// Folder names sort folding ASCII letters only, on both back ends
/// (SQLite's `NOCASE`; `lower` of a `COLLATE "C"` text on PostgreSQL), so
/// `é` and `É` stay apart and sort after every ASCII letter.
#[test]
fn folders_sort_without_regard_to_ascii_case_only() {
    let (mut store, account, _, _) = store_with_folders();
    let folder = |name: &str| RemoteFolder {
        path: name.into(),
        name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        selectable: true,
    };
    let mut list = vec![RemoteFolder {
        path: "INBOX".into(),
        name: "INBOX".into(),
        delimiter: Some("/".into()),
        role: Some(FolderRole::Inbox),
        selectable: true,
    }];
    list.extend(["zeta", "Alpha", "éclair", "beta", "Éte"].map(folder));
    store.replace_folders(account, &list).unwrap();
    let names: Vec<String> = store
        .folders(&l(), account)
        .unwrap()
        .into_iter()
        .filter(|f| f.name != "INBOX")
        .map(|f| f.name)
        .collect();
    let mut expected = vec!["Alpha", "beta", "zeta", "éclair", "Éte"];
    // The two non-ASCII names compare by bytes ("É" is C3 89, "é" C3 A9).
    expected.sort_by(|a, b| {
        a.to_ascii_lowercase()
            .as_bytes()
            .cmp(b.to_ascii_lowercase().as_bytes())
    });
    assert_eq!(names, expected);
}

/// The owner the tests store everything under.
fn l() -> OwnerId {
    OwnerId::local()
}

/// Shorthands for the owner-scoped calls whose results are optional.
trait Local {
    fn add_account(&mut self, config: &AccountConfig) -> Result<AccountId>;
    fn page(&self, folder: FolderId, paging: Paging) -> Result<ConversationPage>;
}

impl Local for Store {
    fn add_account(&mut self, config: &AccountConfig) -> Result<AccountId> {
        Ok(self.insert_account(&l(), config, u32::MAX)?.unwrap())
    }

    fn page(&self, folder: FolderId, paging: Paging) -> Result<ConversationPage> {
        Ok(self.conversations_in_folder(&l(), folder, paging)?.unwrap())
    }
}

fn store_with_folders() -> (Store, AccountId, FolderId, FolderId) {
    let mut store = test_store();
    let account = store
        .add_account(&AccountConfig::mailcow(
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
    let folders = store.folders(&l(), account).unwrap();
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
    let summary = store.page(folder, Paging::first(100)).unwrap();
    for c in summary.items {
        let conv = store.conversation(&l(), c.id).unwrap().unwrap();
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
    assert_eq!(
        store.schema_version().unwrap(),
        i64::try_from(migrations::MIGRATIONS.len()).unwrap()
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Finding 1: a deleted account's id (and its folders' and messages' ids) is never
/// handed out again.
#[test]
fn ids_are_never_reused() {
    let (mut store, account, inbox, _) = store_with_folders();
    store
        .insert_messages(inbox, &[msg(1, "a@x", "One", &[], 100)])
        .unwrap();
    let message = store.uids(inbox).unwrap();
    assert_eq!(message, [1]);
    let max_message: i64 = store
        .conn
        .query_row("SELECT MAX(id) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert!(store.delete_account(&l(), account).unwrap());

    let (next, next_inbox) = {
        let config = AccountConfig::mailcow("Eve", "eve@example.org", "mail.example.org");
        let id = store.add_account(&config).unwrap();
        store
            .replace_folders(
                id,
                &[RemoteFolder {
                    path: "INBOX".into(),
                    name: "INBOX".into(),
                    delimiter: None,
                    role: Some(FolderRole::Inbox),
                    selectable: true,
                }],
            )
            .unwrap();
        (id, store.folders(&l(), id).unwrap()[0].id)
    };
    assert!(next.0 > account.0, "{next:?} reuses {account:?}");
    assert!(next_inbox.0 > inbox.0);
    store
        .insert_messages(next_inbox, &[msg(1, "b@x", "Two", &[], 100)])
        .unwrap();
    let new_message: i64 = store
        .conn
        .query_row("SELECT MAX(id) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert!(new_message > max_message);
}

/// Finding 1: migrating a version-1 database keeps all data, references and
/// cached bodies, and new ids are not reused afterwards.
#[test]
fn migration_from_v1_keeps_data_and_stops_id_reuse() {
    let dir = std::env::temp_dir().join(format!("wemailit-migrate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v1.sqlite3");
    let _ = std::fs::remove_file(&path);
    {
        let conn = Conn::open_sqlite(&path).unwrap();
        conn.batch("PRAGMA foreign_keys = ON").unwrap();
        migrations::migrate_to(&conn, 1).unwrap();
        let config = to_json(&AccountConfig::mailcow(
            "Ada",
            "ada@example.org",
            "mail.example.org",
        ))
        .unwrap();
        conn.batch(&format!(
            "INSERT INTO accounts (id, config_json, created_at) VALUES (1, '{config}', 0), \
               (2, '{config}', 0);
             INSERT INTO folders (id, account_id, path, name, role, selectable, uidvalidity) \
               VALUES (5, 1, 'INBOX', 'INBOX', 'inbox', 1, 9);
             INSERT INTO conversations (id, account_id, subject_key) VALUES (7, 1, 'plan');
             INSERT INTO messages (id, account_id, folder_id, conversation_id, uid, seen, \
               answered, flagged, deleted, draft, keywords_json, subject, from_json, to_json, \
               cc_json, message_id_header, in_reply_to_json, references_json, size, \
               has_attachments) VALUES (11, 1, 5, 7, 3, 0, 0, 0, 0, 0, '[]', 'Plan', '[]', \
               '[]', '[]', 'a@x', '[]', '[\"p@x\"]', 5, 0);
             INSERT INTO message_refs (message_id, account_id, ref) VALUES (11, 1, 'p@x');
             INSERT INTO message_bodies (message_id, raw, fetched_at) VALUES (11, x'0102030405', 42);
             DELETE FROM accounts WHERE id = 2;"
        ))
        .unwrap();
    }
    let mut store = Store::open(&path).unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        i64::try_from(migrations::MIGRATIONS.len()).unwrap()
    );
    let accounts = store.accounts(&l()).unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, AccountId(1));
    let folders = store.folders(&l(), AccountId(1)).unwrap();
    assert_eq!(folders[0].id, FolderId(5));
    assert_eq!(folders[0].total_count, 1);
    let m = store.message(&l(), MessageId(11)).unwrap().unwrap();
    assert_eq!(m.conversation_id, ConversationId(7));
    assert_eq!(m.references, ["p@x"]);
    assert_eq!(
        store.raw_body(&l(), MessageId(11)).unwrap().as_deref(),
        Some(&[1u8, 2, 3, 4, 5][..])
    );
    assert_eq!(store.cached_body_bytes(AccountId(1)).unwrap(), 5);
    let violations: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(violations, 0);
    let fk: i64 = store
        .conn
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fk, 1, "foreign keys are back on");
    // Cascades still work after the rebuild.
    let config = AccountConfig::mailcow("Bob", "bob@example.org", "mail.example.org");
    let a = store.add_account(&config).unwrap();
    assert!(a.0 > 1);
    assert!(store.delete_account(&l(), a).unwrap());
    let b = store.add_account(&config).unwrap();
    assert!(b.0 > a.0, "{b:?} reuses {a:?}");
    assert!(store.delete_account(&l(), AccountId(1)).unwrap());
    let left: i64 = store
        .conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM folders) + (SELECT COUNT(*) FROM messages) + \
             (SELECT COUNT(*) FROM message_refs) + (SELECT COUNT(*) FROM message_bodies)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Finding 3: more than `MAX_FOLDERS` folders are refused, without touching the
/// stored list; the cap itself is fine.
#[test]
fn folder_list_is_capped() {
    let (mut store, account, inbox, _) = store_with_folders();
    let many: Vec<RemoteFolder> = (0..=MAX_FOLDERS)
        .map(|i| RemoteFolder {
            path: if i == 0 {
                "INBOX".into()
            } else {
                format!("F{i}")
            },
            name: format!("F{i}"),
            delimiter: Some("/".into()),
            role: (i == 0).then_some(FolderRole::Inbox),
            selectable: true,
        })
        .collect();
    let err = store.replace_folders(account, &many).unwrap_err();
    assert!(err.to_string().contains("folders"), "{err}");
    assert_eq!(store.folders(&l(), account).unwrap().len(), 2);
    let started = std::time::Instant::now();
    store
        .replace_folders(account, &many[..MAX_FOLDERS])
        .unwrap();
    assert_eq!(store.folders(&l(), account).unwrap().len(), MAX_FOLDERS);
    assert_eq!(store.folders(&l(), account).unwrap()[0].id, inbox);
    // Generous bound: the quadratic version took minutes here.
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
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

    let page = store.page(inbox, Paging::first(10)).unwrap();
    assert_eq!(page.total, 1);
    let c = &page.items[0];
    assert_eq!(c.message_count, 3);
    assert_eq!(c.unread_count, 3);
    assert_eq!(c.subject.as_deref(), Some("Plan"));
    assert_eq!(c.latest_date, Some(300));
    assert_eq!(c.snippet.as_deref(), Some("snippet c@x"));
    assert_eq!(c.participants[0].address, "c@x-sender@example.org");
    assert_eq!(c.participants.len(), 3);

    let full = store.conversation(&l(), conv).unwrap().unwrap();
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
    assert_eq!(store.page(inbox, Paging::first(10)).unwrap().total, 2);
}

#[test]
fn merges_two_conversations_joined_by_a_later_message() {
    // Joining by reference requires the same normalised subject (a reference alone
    // can be forged), so both starts share the subject here; merging requires the
    // sender of the joining message to take part in both.
    let (mut store, _, inbox, _) = store_with_folders();
    let mut a = msg(1, "a@x", "Plan", &[], 100);
    a.to = vec![addr("c@x-sender@example.org")];
    let mut b = msg(2, "b@x", "Plan", &[], 110);
    b.to = vec![addr("c@x-sender@example.org")];
    store.insert_messages(inbox, &[a, b]).unwrap();
    assert_ne!(conv_of(&store, inbox, 1), conv_of(&store, inbox, 2));
    store
        .insert_messages(inbox, &[msg(3, "c@x", "Re: Plan", &["a@x", "b@x"], 120)])
        .unwrap();
    let c = conv_of(&store, inbox, 1);
    assert_eq!(c, conv_of(&store, inbox, 2));
    assert_eq!(c, conv_of(&store, inbox, 3));
}

/// Finding 10: a message from someone outside two conversations cannot merge them
/// (merges are permanent); it joins the conversation of its direct parent only.
#[test]
fn outsiders_cannot_merge_conversations() {
    let (mut store, _, inbox, _) = store_with_folders();
    let mut a = msg(1, "a@x", "Plan", &[], 100);
    a.to = vec![addr("mallory@example.org")];
    store
        .insert_messages(inbox, &[a, msg(2, "b@x", "Plan", &[], 110)])
        .unwrap();
    let (first, second) = (conv_of(&store, inbox, 1), conv_of(&store, inbox, 2));
    assert_ne!(first, second);
    // Mallory took part in the first conversation, not in the second, and replies
    // to the second while referencing both.
    let mut reply = msg(3, "m@x", "Re: Plan", &["a@x", "b@x"], 120);
    reply.from = vec![addr("mallory@example.org")];
    store.insert_messages(inbox, &[reply]).unwrap();
    assert_ne!(conv_of(&store, inbox, 1), conv_of(&store, inbox, 2));
    assert_eq!(conv_of(&store, inbox, 3), second, "joins its direct parent");
    // A stranger referencing both merges nothing either.
    store
        .insert_messages(inbox, &[msg(4, "s@x", "Re: Plan", &["b@x", "a@x"], 130)])
        .unwrap();
    assert_eq!(conv_of(&store, inbox, 4), first);
    assert_ne!(conv_of(&store, inbox, 1), conv_of(&store, inbox, 2));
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
            .folders(&l(), account)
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
    let page = store.page(inbox, Paging::first(10)).unwrap();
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
    let page = store.page(inbox, Paging::first(10)).unwrap();
    let c = &page.items[0];
    assert_eq!(c.message_count, 1);
    assert_eq!(c.unread_count, 1);
    assert_eq!(c.latest_date, Some(100));
    assert_eq!(c.snippet.as_deref(), Some("snippet a@x"));
    assert_eq!(c.participants.len(), 1);
    let junk_page = store.page(junk, Paging::first(10)).unwrap();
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
    let folder = store.folder(&l(), inbox).unwrap().unwrap();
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
    let page = store.page(inbox, Paging::first(10)).unwrap();
    let conv = store.conversation(&l(), page.items[1].id).unwrap().unwrap();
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
    assert_eq!(store.page(sent, Paging::first(10)).unwrap().total, 1);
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
        .page(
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
        .page(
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
    assert!(store.folder(&l(), sent).unwrap().is_none());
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
        .conversation(&l(), conv_of(&store, inbox, 1))
        .unwrap()
        .unwrap()
        .messages[0]
        .id;
    assert!(store.raw_body(&l(), id).unwrap().is_none());
    let loc = store.message_location(&l(), id).unwrap().unwrap();
    assert_eq!(
        (loc.folder_path.as_str(), loc.uid, loc.size),
        ("INBOX", 1, 100)
    );
    assert!(store
        .store_body(id, &loc, b"raw", true, Some("new snippet"), "", u64::MAX)
        .unwrap());
    assert_eq!(
        store.raw_body(&l(), id).unwrap().as_deref(),
        Some(&b"raw"[..])
    );
    let m = store.message(&l(), id).unwrap().unwrap();
    assert!(m.has_attachments);
    assert_eq!(m.snippet.as_deref(), Some("new snippet"));
}

fn message_id_of(store: &Store, folder: FolderId, uid: u32) -> MessageId {
    store
        .conversation(&l(), conv_of(store, folder, uid))
        .unwrap()
        .unwrap()
        .messages
        .iter()
        .find(|m| m.folder_id == folder && m.uid == uid)
        .unwrap()
        .id
}

/// Finding 1: a body downloaded for a message that was removed, replaced (same
/// UID, new message) or invalidated (new `UIDVALIDITY`) meanwhile is not stored.
#[test]
fn store_body_is_guarded_by_the_message_location() {
    let (mut store, _, inbox, _) = store_with_folders();
    store
        .set_sync_state(
            inbox,
            FolderSyncState {
                uidvalidity: Some(1),
                uidnext: None,
                highestmodseq: None,
            },
        )
        .unwrap();
    store
        .insert_messages(inbox, &[msg(1, "a@x", "One", &[], 100)])
        .unwrap();
    let id = message_id_of(&store, inbox, 1);
    let loc = store.message_location(&l(), id).unwrap().unwrap();

    // UIDVALIDITY changed.
    store.reset_folder(inbox, 2).unwrap();
    store
        .insert_messages(inbox, &[msg(1, "b@x", "Two", &[], 100)])
        .unwrap();
    assert!(!store
        .store_body(id, &loc, b"old", false, None, "", u64::MAX)
        .unwrap());
    let new_id = message_id_of(&store, inbox, 1);
    assert_ne!(new_id, id);
    // The new message at the same UID is not given the old one's body, even when
    // the caller mixes up ids.
    assert!(!store
        .store_body(new_id, &loc, b"old", false, None, "", u64::MAX)
        .unwrap());
    assert!(store.raw_body(&l(), new_id).unwrap().is_none());
    // Removed.
    let loc = store.message_location(&l(), new_id).unwrap().unwrap();
    store.remove_uids(inbox, &[1]).unwrap();
    assert!(!store
        .store_body(new_id, &loc, b"x", false, None, "", u64::MAX)
        .unwrap());
    assert_eq!(store.cached_body_bytes(loc.account_id).unwrap(), 0);
}

/// Security review (U+0000 in JSON): JSON serialises U+0000 as the escape
/// `\u0000`, which PostgreSQL keeps in text but refuses when the text is read
/// as `jsonb`, failing every such query for the row. Keywords (every write
/// of `keywords_json`) and calendar event data are stored with U+FFFD
/// instead, and the queries that read them as `jsonb` work.
#[test]
fn nul_in_stored_json_never_reaches_a_jsonb_read() {
    let (mut store, account, inbox, _) = store_with_folders();
    store
        .insert_messages(inbox, &[msg(1, "a@x", "One", &[], 100)])
        .unwrap();
    // A keyword with U+0000 from a flag update (the store's insert cleans
    // its messages already), which `to_json` writes as `\u0000`.
    let flags = MessageFlags {
        keywords: vec!["$Forwarded".into(), "$K\0".into()],
        ..MessageFlags::default()
    };
    store.update_flags(inbox, &[(1, flags, None)]).unwrap();
    let keywords: String = store
        .conn
        .query_row(
            "SELECT keywords_json FROM messages WHERE uid = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!keywords.contains("\\u0000"), "{keywords}");
    assert!(keywords.contains("$K\u{FFFD}"), "{keywords}");
    // The listing reads `keywords_json` as `jsonb` on PostgreSQL.
    let page = store.page(inbox, Paging::first(10)).unwrap();
    assert_eq!(page.items.len(), 1);

    // A calendar event's data with the escape.
    store
        .conn
        .batch(&format!(
            "INSERT INTO dav_collections (id, account_id, kind, host, href, href_key, home, \
                 discovered_at, sync_token, ctag, last_synced_at) \
               VALUES (2, {}, 'calendar', 'mail.example.org', '/c/', '/c/', '/', 0, 't', 'c', 5);",
            account.0
        ))
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO dav_items (id, collection_id, account_id, href, href_key, size, \
                 last_seen, raw) VALUES (7, 2, ?1, '/c/m.ics', '/c/m.ics', 1, 0, ?2)",
            params![account.0, b"x".as_slice()],
        )
        .unwrap();
    let row = crate::calendar::event::IndexRow {
        key: "k".into(),
        span_start: 0,
        span_end: 10,
        data: serde_json::json!({"al": [], "s": "x\0"}).to_string(),
        details: serde_json::json!({"d": "y\0"}).to_string(),
    };
    assert!(row.data.contains("\\u0000"));
    calendar::index_item(&store.conn, 7, 2, account.0, &[row]).unwrap();
    let with_alarms: i64 = store
        .conn
        .query_row(
            &format!(
                "SELECT COUNT(*) FROM calendar_events e WHERE {}",
                sql::json_has_key(&store.conn, "e.data", "al")
            ),
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(with_alarms, 1);
    let (data, details): (String, String) = store
        .conn
        .query_row("SELECT data, details FROM calendar_events", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert!(
        data.contains("x\u{FFFD}") && !data.contains("\\u0000"),
        "{data}"
    );
    assert!(details.contains("y\u{FFFD}"), "{details}");
}

/// The store's own guard (`crate::nul_text`): U+0000 in a new message's texts,
/// its body's snippet and search text, or a folder's name never fails the
/// write (the adapter refuses it in text); it is stored as U+FFFD. A folder
/// path holding it is left out.
#[test]
fn nul_in_stored_text_becomes_a_replacement_character() {
    let (mut store, account, inbox, _) = store_with_folders();
    let mut m = msg(1, "a\0@x", "A\0B", &["r\0@x"], 100);
    m.snippet = Some("s\0".into());
    m.from[0].name = Some("N\0".into());
    m.flags.keywords = vec!["$K\0".into()];
    let batch = [m, msg(2, "b@x", "Two", &[], 100)];
    assert_eq!(store.insert_messages(inbox, &batch).unwrap(), 2);
    let (subject, snippet, message_id, from, refs): (String, String, String, String, String) =
        store
            .conn
            .query_row(
                "SELECT subject, snippet, message_id_header, from_json, references_json \
                 FROM messages WHERE folder_id = ?1 AND uid = 1",
                [inbox.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
    assert_eq!(subject, "A\u{FFFD}B");
    assert_eq!(snippet, "s\u{FFFD}");
    assert_eq!(message_id, "a\u{FFFD}@x");
    assert!(
        from.contains("N\u{FFFD}") && !from.contains("\\u0000"),
        "{from}"
    );
    assert!(refs.contains("r\u{FFFD}@x"), "{refs}");

    let id = message_id_of(&store, inbox, 1);
    let loc = store.message_location(&l(), id).unwrap().unwrap();
    assert!(store
        .store_body(id, &loc, b"raw\0bytes", false, Some("p\0"), "t\0", u64::MAX)
        .unwrap());
    let (snippet, text, raw): (String, String, Vec<u8>) = store
        .conn
        .query_row(
            "SELECT m.snippet, b.search_text, b.raw FROM messages m \
             JOIN message_bodies b ON b.message_id = m.id WHERE m.id = ?1",
            [id.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (snippet.as_str(), text.as_str()),
        ("p\u{FFFD}", "t\u{FFFD}")
    );
    assert_eq!(raw, b"raw\0bytes", "the raw message is kept exactly");
    store
        .conn
        .execute(
            "UPDATE message_bodies SET search_text = NULL WHERE message_id = ?1",
            [id.0],
        )
        .unwrap();
    store.fill_search_text(id, "u\0").unwrap();
    let text: String = store
        .conn
        .query_row(
            "SELECT search_text FROM message_bodies WHERE message_id = ?1",
            [id.0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(text, "u\u{FFFD}");

    let folder = |path: &str, name: &str| RemoteFolder {
        path: path.into(),
        name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        selectable: true,
    };
    store
        .replace_folders(
            account,
            &[
                folder("INBOX", "INBOX"),
                folder("Shown", "S\0"),
                folder("Bad\0Path", "Bad"),
            ],
        )
        .unwrap();
    let names: Vec<String> = store
        .folders(&l(), account)
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(names, ["INBOX", "S\u{FFFD}"]);
}

/// Finding 6: the body cache keeps each account within its quota, evicting the
/// least recently used bodies; a body above the quota is not cached.
#[test]
fn body_cache_is_bounded_per_account() {
    let (mut store, account, inbox, _) = store_with_folders();
    let messages: Vec<_> = (1..=4)
        .map(|i| msg(i, &format!("m{i}@x"), &format!("S{i}"), &[], 100))
        .collect();
    store.insert_messages(inbox, &messages).unwrap();
    let ids: Vec<MessageId> = (1..=4)
        .map(|uid| message_id_of(&store, inbox, uid))
        .collect();
    let quota = 20;
    for (n, id) in ids.iter().take(3).enumerate() {
        let loc = store.message_location(&l(), *id).unwrap().unwrap();
        assert!(store
            .store_body(*id, &loc, &[0u8; 8], false, None, "", quota)
            .unwrap());
        // Distinct use times (the clock has second resolution).
        store
            .conn
            .execute(
                "UPDATE message_bodies SET used_at = ?2 WHERE message_id = ?1",
                params![id.0, i64::try_from(n).unwrap()],
            )
            .unwrap();
        assert!(store.cached_body_bytes(account).unwrap() <= quota);
    }
    // Bodies 1 and 2 fit; 3 evicted the least recently used (1).
    assert!(store.raw_body(&l(), ids[0]).unwrap().is_none());
    assert!(store.raw_body(&l(), ids[1]).unwrap().is_some());
    assert!(store.raw_body(&l(), ids[2]).unwrap().is_some());
    // Too large for the quota: the summary is updated, the body not cached.
    let loc = store.message_location(&l(), ids[3]).unwrap().unwrap();
    assert!(store
        .store_body(ids[3], &loc, &[0u8; 21], true, None, "", quota)
        .unwrap());
    assert!(store.raw_body(&l(), ids[3]).unwrap().is_none());
    assert!(
        store
            .message(&l(), ids[3])
            .unwrap()
            .unwrap()
            .has_attachments
    );
    assert_eq!(store.cached_body_bytes(account).unwrap(), 16);
}

/// Migration 3: accounts from before owners existed belong to the local owner;
/// owner-scoped lookups never return another owner's rows.
#[test]
fn migration_3_assigns_existing_accounts_to_the_local_owner() {
    let dir = std::env::temp_dir().join(format!("wemailit-owners-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v2.sqlite3");
    let _ = std::fs::remove_file(&path);
    {
        let conn = Conn::open_sqlite(&path).unwrap();
        migrations::migrate_to(&conn, 2).unwrap();
        let config = to_json(&AccountConfig::mailcow(
            "Ada",
            "ada@example.org",
            "mail.example.org",
        ))
        .unwrap();
        conn.batch(&format!(
            "INSERT INTO accounts (id, config_json, created_at) VALUES (1, '{config}', 0), \
               (2, '{config}', 0);
             INSERT INTO folders (id, account_id, path, name, role, selectable) \
               VALUES (5, 1, 'INBOX', 'INBOX', 'inbox', 1);"
        ))
        .unwrap();
    }
    let mut store = Store::open(&path).unwrap();
    assert_eq!(
        store.owners().unwrap(),
        [(AccountId(1), l()), (AccountId(2), l())]
    );
    let bob = OwnerId::new("user:bob").unwrap();
    let id = store
        .insert_account(
            &bob,
            &AccountConfig::mailcow("Bob", "bob@example.org", "mail.example.org"),
            5,
        )
        .unwrap()
        .unwrap();
    assert_eq!(store.accounts(&l()).unwrap().len(), 2);
    assert_eq!(store.accounts(&bob).unwrap()[0].id, id);
    // Bob sees nothing of the local owner's, by any id.
    assert!(store.account(&bob, AccountId(1)).unwrap().is_none());
    assert_eq!(store.folders(&bob, AccountId(1)).unwrap(), []);
    assert!(store.folder(&bob, FolderId(5)).unwrap().is_none());
    assert!(store.folder_path(&bob, FolderId(5)).unwrap().is_none());
    assert!(store
        .conversations_in_folder(&bob, FolderId(5), Paging::first(10))
        .unwrap()
        .is_none());
    assert!(!store.delete_account(&bob, AccountId(1)).unwrap());
    assert!(store.account(&l(), AccountId(1)).unwrap().is_some());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Migration 6: a database from before it gets a random identifier when it is
/// migrated; it never changes after that, and every new database (in memory
/// too) gets its own.
#[test]
fn migration_6_gives_every_database_a_lasting_random_id() {
    let dir = std::env::temp_dir().join(format!("wemailit-store-id-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v5.sqlite3");
    let _ = std::fs::remove_file(&path);
    {
        let conn = Conn::open_sqlite(&path).unwrap();
        migrations::migrate_to(&conn, 5).unwrap();
        conn.batch(
            "INSERT INTO accounts (id, config_json, created_at, owner) VALUES (1, '{}', 0, 'local');",
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    let id = store.store_id().unwrap();
    assert_eq!(id.len(), 32, "{id}");
    assert!(id
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    assert!(store.owners().unwrap().len() == 1, "data kept");
    drop(store);
    // Reopened: the same id.
    let again = Store::open(&path).unwrap();
    assert_eq!(again.store_id().unwrap(), id);
    drop(again);
    // Another database: another id; in memory, a fresh one per open.
    let other = dir.join("other.sqlite3");
    let _ = std::fs::remove_file(&other);
    let other_id = Store::open(&other).unwrap().store_id().unwrap();
    assert_ne!(other_id, id);
    let a = Store::open_in_memory().unwrap().store_id().unwrap();
    let b = Store::open_in_memory().unwrap().store_id().unwrap();
    assert_ne!(a, b);
    assert_ne!(a, id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Migration 7: an account from before it has no recorded sync outcome (the
/// desktop's `account_list` shows `state: null` for it) until one is recorded.
#[test]
fn migration_7_leaves_existing_accounts_without_a_sync_outcome() {
    let dir = std::env::temp_dir().join(format!("wemailit-outcome-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v6.sqlite3");
    let _ = std::fs::remove_file(&path);
    {
        let conn = Conn::open_sqlite(&path).unwrap();
        migrations::migrate_to(&conn, 6).unwrap();
        let config = to_json(&AccountConfig::mailcow(
            "Ada",
            "ada@example.org",
            "mail.example.org",
        ))
        .unwrap();
        conn.batch(&format!(
            "INSERT INTO accounts (id, config_json, created_at, owner) \
               VALUES (1, '{config}', 0, 'local');"
        ))
        .unwrap();
    }
    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.accounts(&l()).unwrap().len(), 1, "data kept");
    assert_eq!(store.sync_outcome(&l(), AccountId(1)).unwrap(), None);
    assert!(store
        .set_sync_outcome(&l(), AccountId(1), SyncOutcome::Connected)
        .unwrap());
    assert_eq!(
        store
            .sync_outcome(&l(), AccountId(1))
            .unwrap()
            .map(|r| r.outcome),
        Some(SyncOutcome::Connected)
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A store at schema 14 (before contact lists) with an address book of
/// four stored cards (a person, a vCard list, a SOGo list, a card that
/// cannot be read) indexed the old way, a calendar item, and a Recently
/// Deleted copy.
fn v14_store_with_cards(path: &std::path::Path) {
    const ADA: &str =
        "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:ada-1\r\nFN:Ada Byron\r\nEMAIL:ada@byron.example\r\nEND:VCARD\r\n";
    const TEAM: &str = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:team-1\r\nKIND:group\r\nFN:Team\r\nMEMBER:urn:uuid:ada-1\r\nMEMBER:mailto:guest@example.net\r\nEND:VCARD\r\n";
    const BOARD: &str = "BEGIN:VLIST\r\nUID:b.vlf\r\nVERSION:1.0\r\nFN:Board\r\nCARD;EMAIL=ada@byron.example;FN=Ada:ada.vcf\r\nEND:VLIST\r\n";
    let _ = std::fs::remove_file(path);
    let conn = Conn::open_sqlite(path).unwrap();
    migrations::migrate_to(&conn, 14).unwrap();
    let config = to_json(&AccountConfig::mailcow(
        "Ada",
        "ada@example.org",
        "mail.example.org",
    ))
    .unwrap();
    conn.batch(&format!(
        "INSERT INTO accounts (id, config_json, created_at, owner) \
           VALUES (1, '{config}', 0, 'local');
         INSERT INTO dav_collections (id, account_id, kind, host, href, href_key, home, \
             discovered_at, sync_token, ctag, last_synced_at) \
           VALUES (1, 1, 'contacts', 'mail.example.org', '/b/', '/b/', '/', 0, 't', 'c', 5), \
                  (2, 1, 'calendar', 'mail.example.org', '/c/', '/c/', '/', 0, 't', 'c', 5);
         INSERT INTO contact_deleted (account_id, host, collection_id, book_name, href, \
             name, raw, size, deleted_at) \
           VALUES (1, 'mail.example.org', 1, 'B', '/b/z.vcf', 'Z', x'00', 1, 0);"
    ))
    .unwrap();
    let items: [(i64, i64, &str, &[u8]); 5] = [
        (1, 1, "/b/ada.vcf", ADA.as_bytes()),
        (2, 1, "/b/team.vcf", TEAM.as_bytes()),
        (3, 1, "/b/board.vlf", BOARD.as_bytes()),
        (4, 1, "/b/broken.vcf", b"\xff not a card"),
        (5, 2, "/c/e.ics", b"abc"),
    ];
    for (id, collection, href, raw) in items {
        conn.execute(
            "INSERT INTO dav_items (id, collection_id, account_id, href, href_key, size, \
                 last_seen, raw) VALUES (?1, ?2, 1, ?3, ?3, ?4, 0, ?5)",
            params![id, collection, href, i64::try_from(raw.len()).unwrap(), raw],
        )
        .unwrap();
        if collection == 1 {
            // The old index: every card a person, no `UID`, no members.
            conn.execute(
                "INSERT INTO contact_index (item_id, collection_id, account_id, name, \
                     name_last_first, company, sort_first, sort_last, letter_first, \
                     letter_last, name_key, name_text, search_text) \
                 VALUES (?1, 1, 1, 'Old', 'Old', '', 'old', 'old', 'O', 'O', 'old', ' old ', \
                     ' old ')",
                [id],
            )
            .unwrap();
        }
    }
    conn.execute(
        "INSERT INTO contact_emails (item_id, account_id, address_key, address, position, \
             label_kind, search) VALUES (1, 1, 'ada@byron.example', 'ada@byron.example', 0, \
             'other', ' ada ')",
        [],
    )
    .unwrap();
}

/// Migrations 15 and 16 (contact lists, SOGo lists) on a store that has
/// cards: nothing is emptied or fetched again; the stored cards are
/// indexed again from their text when the store opens (lists found, their
/// members written, sizes counted again), once.
#[test]
fn migrations_15_and_16_index_the_stored_cards_again_in_place() {
    let dir = std::env::temp_dir().join(format!("wemailit-lists-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v14.sqlite3");
    v14_store_with_cards(&path);
    drop(Store::open(&path).unwrap());
    let conn = Conn::open_sqlite(&path).unwrap();
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    // Every card kept and indexed again; the sync state kept.
    assert_eq!(count("SELECT COUNT(*) FROM dav_items"), 5);
    assert_eq!(count("SELECT COUNT(*) FROM contact_index"), 4);
    assert_eq!(
        count("SELECT COUNT(*) FROM dav_collections WHERE sync_token = 't' AND ctag = 'c'"),
        2
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM contact_index WHERE item_id = 1 AND name = 'Ada Byron' \
             AND uid_key = 'ada-1' AND is_group = 0 AND file_key = 'ada.vcf' AND readable = 1"
        ),
        1
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM contact_index WHERE is_group = 1 AND member_count > 0 \
             AND name IN ('Team', 'Board')"
        ),
        2
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM contact_index WHERE item_id = 4 AND readable = 0"),
        1
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM contact_members WHERE item_id = 2"),
        2
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM contact_members WHERE item_id = 3 AND file_key = 'ada.vcf' \
             AND address = 'ada@byron.example' AND name = 'Ada'"
        ),
        1
    );
    assert_eq!(count("SELECT COUNT(*) FROM contact_emails"), 1);
    // Sizes counted again with the new index; the totals follow.
    assert_eq!(
        count("SELECT COUNT(*) FROM dav_items WHERE collection_id = 1 AND size > length(raw)"),
        4
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM dav_collections c WHERE item_bytes = \
             (SELECT SUM(size) FROM dav_items d WHERE d.collection_id = c.id) \
             AND item_count = (SELECT COUNT(*) FROM dav_items d WHERE d.collection_id = c.id)"
        ),
        2
    );
    assert_eq!(count("SELECT COUNT(*) FROM contact_deleted"), 1);
    assert_eq!(
        count("SELECT COUNT(*) FROM meta WHERE key = 'contacts_reindex'"),
        0
    );
    drop(conn);

    // The engine's queries see the lists (the owner's view).
    let store = Store::open(&path).unwrap();
    let visible = [contacts::Visible {
        account: AccountId(1),
        host: "mail.example.org".into(),
    }];
    let page = store
        .contacts(
            &l(),
            &visible,
            None,
            crate::contacts::ContactShow::Lists,
            "",
            crate::contacts::ContactSort::FirstName,
            0,
            10,
        )
        .unwrap();
    let names: Vec<&str> = page.items.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Board", "Team"]);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Indexing again past its time: the cards not reached are dropped and
/// their book's sync state reset, so the next sync fetches them.
#[test]
fn indexing_again_past_its_time_leaves_the_rest_to_the_next_sync() {
    let dir = std::env::temp_dir().join(format!("wemailit-relist-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v14.sqlite3");
    v14_store_with_cards(&path);
    let mut store = Store::open(&path).unwrap();
    // Up to date, but asked to index again (as a migration would).
    store
        .conn
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, '1')",
            [contacts::REINDEX_KEY],
        )
        .unwrap();
    store.reindex_contacts(Duration::ZERO).unwrap();
    let count = |sql: &str| -> i64 { store.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        count("SELECT COUNT(*) FROM dav_items WHERE collection_id = 1"),
        0
    );
    assert_eq!(count("SELECT COUNT(*) FROM contact_index"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM contact_members"), 0);
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM dav_collections WHERE id = 1 AND sync_token IS NULL \
             AND ctag IS NULL AND last_synced_at IS NULL AND item_count = 0 AND item_bytes = 0"
        ),
        1
    );
    // The calendar is untouched.
    assert_eq!(
        count("SELECT COUNT(*) FROM dav_items WHERE collection_id = 2"),
        1
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM meta WHERE key = 'contacts_reindex'"),
        0
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn accounts_per_owner_are_capped() {
    let mut store = test_store();
    let config = AccountConfig::mailcow("Ada", "ada@example.org", "mail.example.org");
    let alice = OwnerId::new("user:alice").unwrap();
    assert!(store.insert_account(&alice, &config, 2).unwrap().is_some());
    assert!(store.insert_account(&alice, &config, 2).unwrap().is_some());
    assert!(store.insert_account(&alice, &config, 2).unwrap().is_none());
    // Per owner.
    assert!(store.insert_account(&l(), &config, 2).unwrap().is_some());
}

#[test]
fn send_keys_record_outcomes_and_expire() {
    let (mut store, account, _, _) = store_with_folders();
    assert_eq!(
        store.send_key_begin(account, "k1", 3600, 10).unwrap(),
        SendKeyState::New
    );
    assert_eq!(
        store.send_key_begin(account, "k1", 3600, 10).unwrap(),
        SendKeyState::Pending
    );
    store.send_key_finish(account, "k1", Some("{}")).unwrap();
    store.send_key_sent_copy(account, "k1", "copy").unwrap();
    assert_eq!(
        store.send_key_begin(account, "k1", 3600, 10).unwrap(),
        SendKeyState::Sent {
            report_json: "{}".into(),
            sent_copy_json: Some("copy".into())
        }
    );
    store.send_key_begin(account, "k2", 3600, 10).unwrap();
    store.send_key_finish(account, "k2", None).unwrap();
    assert_eq!(
        store.send_key_begin(account, "k2", 3600, 10).unwrap(),
        SendKeyState::Unknown
    );
    store.send_key_begin(account, "k3", 3600, 10).unwrap();
    store.send_key_forget(account, "k3").unwrap();
    assert_eq!(
        store.send_key_begin(account, "k3", 3600, 10).unwrap(),
        SendKeyState::New
    );
    // Expired keys are forgotten.
    store
        .conn
        .execute("UPDATE send_keys SET created_at = created_at - 7200", [])
        .unwrap();
    assert_eq!(
        store.send_key_begin(account, "k1", 3600, 10).unwrap(),
        SendKeyState::New
    );
    // At most `max_keys` per account: completed ones are forgotten first.
    let count = |store: &Store| -> i64 {
        store
            .conn
            .query_row("SELECT COUNT(*) FROM send_keys", [], |r| r.get(0))
            .unwrap()
    };
    for i in 0..5 {
        let key = format!("n{i}");
        store.send_key_begin(account, &key, 3600, 3).unwrap();
        store.send_key_finish(account, &key, Some("{}")).unwrap();
    }
    // k1 (pending) and the three newest completed keys.
    assert_eq!(count(&store), 4);
    // Removing the account removes its keys.
    assert!(store.delete_account(&l(), account).unwrap());
    assert_eq!(count(&store), 0);
}

/// Migration 17: the stored events are indexed again when the store opens,
/// keeping their ids (so reminder states stay), with the meeting facts.
#[test]
fn events_are_indexed_again_keeping_their_ids() {
    let dir = std::env::temp_dir().join(format!("wemailit-reindex-cal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v16.sqlite3");
    let _ = std::fs::remove_file(&path);
    let conn = Conn::open_sqlite(&path).unwrap();
    migrations::migrate_to(&conn, 16).unwrap();
    let config = to_json(&AccountConfig::mailcow(
        "Ada",
        "ada@example.org",
        "mail.example.org",
    ))
    .unwrap();
    let meeting = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nBEGIN:VEVENT\r\nUID:m-1\r\n\
                   DTSTAMP:20261101T000000Z\r\nSUMMARY:Review\r\nDTSTART:20261125T140000Z\r\n\
                   DTEND:20261125T150000Z\r\nORGANIZER;SCHEDULE-AGENT=CLIENT:mailto:Boss@Example.org\r\n\
                   ATTENDEE;PARTSTAT=DECLINED:mailto:ada@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let key = crate::calendar::event::event_key(Some("m-1"), None);
    conn.batch(&format!(
        "INSERT INTO accounts (id, config_json, created_at, owner) VALUES (1, '{config}', 0, 'local');
         INSERT INTO dav_collections (id, account_id, kind, host, href, href_key, home, \
             discovered_at, sync_token, ctag, last_synced_at) \
           VALUES (2, 1, 'calendar', 'mail.example.org', '/c/', '/c/', '/', 0, 't', 'c', 5);"
    ))
    .unwrap();
    conn.execute(
        "INSERT INTO dav_items (id, collection_id, account_id, href, href_key, size, last_seen, raw) \
         VALUES (7, 2, 1, '/c/m.ics', '/c/m.ics', 1, 0, ?1)",
        [meeting.as_bytes()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO calendar_events (id, item_id, collection_id, account_id, span_start, span_end, \
             data, details, event_key) VALUES (42, 7, 2, 1, 0, 0, '{}', '{}', ?1)",
        [&key],
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    let (id, data): (i64, String) = store
        .conn
        .query_row("SELECT id, data FROM calendar_events", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(id, 42);
    let ev: crate::calendar::event::Indexed = serde_json::from_str(&data).unwrap();
    assert_eq!(ev.organizer.as_deref(), Some("boss@example.org"));
    assert!(ev.client_replies);
    assert!(ev.declined_by(&["ada@example.org".to_owned()]));
    let pending: i64 = store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM meta WHERE key = 'calendar_reindex'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 0);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------- sent messages kept for Save To Sent

/// A draft copy `draft-{n}@x` at UID `n` of the INBOX (standing in for a
/// Drafts folder), remembered as this engine's.
fn kept_draft(store: &mut Store, account: AccountId, inbox: FolderId, n: u32) -> String {
    let header = format!("draft-{n}@x");
    store
        .insert_messages(inbox, &[msg(n, &header, "Plans", &[], 100)])
        .unwrap();
    store
        .record_draft_copy(&NewDraftCopy {
            account_id: account,
            draft_id: &format!("{n:032x}"),
            message_id: &header,
            folder_path: "INBOX",
            uidvalidity: None,
            uid: Some(n),
            revision: 1,
            state: CopyState::Live,
            size: Some(100),
        })
        .unwrap();
    header
}

#[test]
fn a_kept_sent_message_goes_when_its_draft_copy_leaves_its_folder() {
    let (mut store, account, inbox, sent) = store_with_folders();
    let kept = |s: &Store| s.sent_copies_kept_for_tests(account).unwrap();
    // Removed (seen gone at a sync, or expunged by this engine).
    let one = kept_draft(&mut store, account, inbox, 1);
    store
        .keep_sent_copy(account, &one, "sent-1@x", b"one")
        .unwrap();
    assert_eq!(kept(&store), 1);
    store.remove_uids(inbox, &[1]).unwrap();
    assert_eq!(kept(&store), 0);
    // Fetched again at once (it did not match): kept.
    let two = kept_draft(&mut store, account, inbox, 2);
    store
        .keep_sent_copy(account, &two, "sent-2@x", b"two")
        .unwrap();
    store.remove_uids_to_fetch_again(inbox, &[2]).unwrap();
    assert_eq!(kept(&store), 1);
    store
        .conn
        .execute("DELETE FROM draft_sent_copies", [])
        .unwrap();
    // Moved away (to Trash, or anywhere else).
    let three = kept_draft(&mut store, account, inbox, 3);
    store
        .keep_sent_copy(account, &three, "sent-3@x", b"three")
        .unwrap();
    store
        .apply_move(
            inbox,
            sent,
            None,
            &[Moved {
                uid: 3,
                new_uid: None,
            }],
        )
        .unwrap();
    assert_eq!(kept(&store), 0);
    // Forgotten, directly or pushed out of the remembered copies.
    let four = kept_draft(&mut store, account, inbox, 4);
    store
        .keep_sent_copy(account, &four, "sent-4@x", b"four")
        .unwrap();
    let row = store
        .draft_copy_by_message_id(account, &four)
        .unwrap()
        .unwrap()
        .row;
    store.forget_draft_copy(row).unwrap();
    assert_eq!(kept(&store), 0);
    let five = kept_draft(&mut store, account, inbox, 5);
    store
        .keep_sent_copy(account, &five, "sent-5@x", b"five")
        .unwrap();
    store
        .conn
        .execute("DELETE FROM draft_copies WHERE message_id = ?1", [&five])
        .unwrap();
    assert_eq!(store.sweep_sent_copies_now(account).unwrap(), 1);
    assert_eq!(kept(&store), 0);
}

#[test]
fn kept_sent_messages_are_bounded_by_age_count_and_bytes() {
    use super::drafts::{MAX_SENT_COPIES, MAX_SENT_COPY_AGE, MAX_SENT_COPY_BYTES};
    let (mut store, account, inbox, _) = store_with_folders();
    let kept = |s: &Store| s.sent_copies_kept_for_tests(account).unwrap();
    let one = kept_draft(&mut store, account, inbox, 1);
    store
        .keep_sent_copy(account, &one, "sent-1@x", b"one")
        .unwrap();
    // Not yet too old; then too old (at a sync, or when the store opens).
    assert_eq!(store.sweep_sent_copies(account, now()).unwrap(), 0);
    assert_eq!(
        store
            .sweep_all_sent_copies(now() + MAX_SENT_COPY_AGE + 1)
            .unwrap(),
        1
    );
    assert_eq!(kept(&store), 0);
    // At most MAX_SENT_COPIES: the oldest go first.
    let total = u32::try_from(MAX_SENT_COPIES).unwrap() + 1;
    for n in 1..=total {
        let draft = kept_draft(&mut store, account, inbox, 100 + n);
        store
            .keep_sent_copy(account, &draft, &format!("sent-{n}@x"), b"m")
            .unwrap();
    }
    assert_eq!(kept(&store), MAX_SENT_COPIES);
    assert_eq!(
        store.sent_copies_waiting(account, "draft-101@x").unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        store.sent_copies_waiting(account, "draft-102@x").unwrap(),
        vec!["sent-2@x".to_owned()]
    );
    store
        .conn
        .execute("DELETE FROM draft_sent_copies", [])
        .unwrap();
    // At most MAX_SENT_COPY_BYTES: the newest stay.
    let half = usize::try_from(MAX_SENT_COPY_BYTES / 2).unwrap() + 1;
    let big = vec![b'x'; half];
    for n in 1..=2 {
        let draft = kept_draft(&mut store, account, inbox, 200 + n);
        store
            .keep_sent_copy(account, &draft, &format!("big-{n}@x"), &big)
            .unwrap();
    }
    assert_eq!(kept(&store), 1);
    assert_eq!(
        store.sent_copies_waiting(account, "draft-202@x").unwrap(),
        vec!["big-2@x".to_owned()]
    );
}

#[test]
fn a_sync_that_keeps_a_sent_draft_leaves_the_in_sent_mark() {
    use crate::model::DraftSentState;
    let (mut store, account, inbox, _) = store_with_folders();
    let sent_mark = |s: &Store, header: &str| -> Option<String> {
        s.conn
            .query_row(
                "SELECT sent FROM draft_copies WHERE message_id = ?1",
                [header],
                |r| r.get(0),
            )
            .unwrap()
    };
    let one = kept_draft(&mut store, account, inbox, 1);
    let row = store
        .draft_copy_by_message_id(account, &one)
        .unwrap()
        .unwrap()
        .row;
    // Removing, then kept by the sync: kept here.
    store
        .set_draft_copy_sent(row, Some(DraftSentState::Removing))
        .unwrap();
    store.mark_draft_copy_kept(row).unwrap();
    assert_eq!(sent_mark(&store, &one).as_deref(), Some("kept_here"));
    // Already in Sent (Save To Sent): it stays in Sent.
    store
        .set_draft_copy_sent(row, Some(DraftSentState::InSent))
        .unwrap();
    store.mark_draft_copy_kept(row).unwrap();
    assert_eq!(sent_mark(&store, &one).as_deref(), Some("in_sent"));
    assert_eq!(
        DraftSentState::parse("in_sent"),
        Some(DraftSentState::InSent)
    );
}

#[test]
fn a_draft_copy_sent_twice_keeps_both_sent_messages() {
    let (mut store, account, inbox, _) = store_with_folders();
    let one = kept_draft(&mut store, account, inbox, 1);
    store
        .keep_sent_copy(account, &one, "sent-a@x", b"first")
        .unwrap();
    store
        .keep_sent_copy(account, &one, "sent-b@x", b"second")
        .unwrap();
    assert_eq!(
        store.sent_copies_waiting(account, &one).unwrap(),
        vec!["sent-a@x".to_owned(), "sent-b@x".to_owned()]
    );
    assert_eq!(
        store.sent_copy_raw(account, &one, "sent-a@x").unwrap(),
        Some(b"first".to_vec())
    );
    store.drop_sent_copy(account, &one, "sent-a@x").unwrap();
    assert_eq!(
        store.sent_copies_waiting(account, &one).unwrap(),
        vec!["sent-b@x".to_owned()]
    );
}

/// A list kept for Undo: found by its owner in a visible account only,
/// until it is two minutes old; at most 50 an account; dropped when used
/// and with its account.
#[test]
#[allow(clippy::too_many_lines)] // one story: keep, find, expire, purge, forget
fn list_undo_is_kept_briefly_for_its_owner_only() {
    use crate::contacts::lists::{LIST_UNDO_SECS, MAX_LIST_UNDO_PER_ACCOUNT};
    use crate::model::{DavCollectionId, DavItemId};
    let mut store = test_store();
    let account = store
        .add_account(&AccountConfig::mailcow(
            "Ada",
            "ada@example.org",
            "mail.example.org",
        ))
        .unwrap();
    let host = super::dav::account_host(&store.conn, &l(), account)
        .unwrap()
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO dav_collections (id, account_id, kind, host, href, href_key, home, \
                 discovered_at) VALUES (7, ?1, 'contacts', ?2, '/b/', '/b/', '/', 0)",
            params![account.0, host],
        )
        .unwrap();
    let list = WritableContact {
        id: DavItemId(1),
        account,
        book: DavCollectionId(7),
        host: host.clone(),
        book_name: "Personal".into(),
        read_only: false,
        href: "/b/crew.vcf".into(),
        key: "/b/crew.vcf".into(),
        etag: Some("\"1\"".into()),
        raw: b"BEGIN:VCARD\r\nX-KEPT:\x01 as is\r\nEND:VCARD\r\n".to_vec(),
        name: "Crew".into(),
        email: None,
        list: true,
    };
    let visible = [Visible {
        account,
        host: host.clone(),
    }];
    let id = store
        .keep_list_undo(&l(), &list, "\"2\"", 1_000)
        .unwrap()
        .unwrap();
    let kept = store.list_undo(&l(), &visible, id, 1_000).unwrap().unwrap();
    assert_eq!(
        (kept.raw, kept.etag),
        (list.raw.clone(), "\"2\"".to_owned())
    );
    assert_eq!(
        (kept.book, kept.href),
        (DavCollectionId(7), list.href.clone())
    );
    // Another owner, an account not visible, too old: nothing.
    let other = OwnerId::new("user:bea").unwrap();
    assert!(store
        .list_undo(&other, &visible, id, 1_000)
        .unwrap()
        .is_none());
    assert!(store.list_undo(&l(), &[], id, 1_000).unwrap().is_none());
    assert!(store
        .list_undo(&l(), &visible, id, 1_001 + LIST_UNDO_SECS)
        .unwrap()
        .is_none());
    // Another owner cannot keep one for this account's book.
    assert!(store
        .keep_list_undo(&other, &list, "\"3\"", 1_000)
        .unwrap()
        .is_none());
    // Bounded per account; the oldest go first.
    let mut newest = id;
    for _ in 0..MAX_LIST_UNDO_PER_ACCOUNT {
        newest = store
            .keep_list_undo(&l(), &list, "\"2\"", 1_000)
            .unwrap()
            .unwrap();
    }
    let count = |store: &Store| -> i64 {
        store
            .conn
            .query_row("SELECT COUNT(*) FROM contact_list_undo", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count(&store), MAX_LIST_UNDO_PER_ACCOUNT);
    assert!(store
        .list_undo(&l(), &visible, id, 1_000)
        .unwrap()
        .is_none());
    // Used: gone.
    store.remove_list_undo(account, newest, 1_000).unwrap();
    assert!(store
        .list_undo(&l(), &visible, newest, 1_000)
        .unwrap()
        .is_none());
    assert_eq!(count(&store), MAX_LIST_UNDO_PER_ACCOUNT - 1);
    // Rows past two minutes go when the next is kept.
    store
        .keep_list_undo(&l(), &list, "\"4\"", 1_000 + LIST_UNDO_SECS + 1)
        .unwrap()
        .unwrap();
    assert_eq!(count(&store), 1);
    // ... and when any is used, or its list deleted.
    let later = 1_000 + 3 * LIST_UNDO_SECS;
    let fresh = store
        .keep_list_undo(&l(), &list, "\"5\"", later)
        .unwrap()
        .unwrap();
    store.remove_list_undo(account, fresh, later).unwrap();
    assert_eq!(count(&store), 0, "the old row went with the used one");
    store
        .keep_list_undo(&l(), &list, "\"6\"", later)
        .unwrap()
        .unwrap();
    store.forget_list_undo(account, &list.href, later).unwrap();
    assert_eq!(count(&store), 0, "the deleted list's rows went");
    store
        .keep_list_undo(&l(), &list, "\"7\"", later)
        .unwrap()
        .unwrap();
    assert_eq!(count(&store), 1);
    // The account removed: its rows go.
    assert!(store.delete_account(&l(), account).unwrap());
    assert_eq!(count(&store), 0);
}

/// A move or split of event `href` in calendar 4 of `account`, as
/// `start_transfer` takes it.
fn transfer_of(account: AccountId, href: &str) -> calendar_transfer::NewTransfer<'_> {
    use crate::model::DavCollectionId;
    calendar_transfer::NewTransfer {
        account,
        host: "mail.example.org",
        from_calendar: DavCollectionId(4),
        from_href: href,
        from_etag: "\"1\"",
        event_key: "k",
        summary: "Team",
        to_account: account,
        to_host: "mail.example.org",
        to_calendar: DavCollectionId(4),
        to_href: "/cal/new.ics",
        sent: b"BEGIN:VCALENDAR",
        way: "split",
        boot: "boot-1",
    }
}

/// The rows of `calendar_transfers` in `state`.
fn transfers_in(store: &Store, state: &str) -> i64 {
    store
        .conn
        .query_row(
            "SELECT COUNT(*) FROM calendar_transfers WHERE state = ?1",
            [state],
            |r| r.get(0),
        )
        .unwrap()
}

/// One open (running or half done) move or split per event: a second one
/// is refused with nothing written, by the store's check and by the unique
/// index (migration 27, PostgreSQL 6) for a row written any other way; a
/// finished one, or another event, does not count.
#[test]
fn one_open_transfer_per_item() {
    let (mut store, account, _, _) = store_with_folders();
    let first = store
        .start_transfer(&l(), &transfer_of(account, "/cal/a.ics"), 1_000)
        .unwrap()
        .unwrap();
    let refused = store
        .start_transfer(&l(), &transfer_of(account, "/cal/a.ics"), 1_001)
        .unwrap_err();
    assert!(
        matches!(&refused, Error::Refused(m) if m == calendar_transfer::TRANSFER_OPEN),
        "{refused:?}"
    );
    store.set_transfer_half(account, first, "unknown").unwrap();
    let refused = store
        .start_transfer(&l(), &transfer_of(account, "/cal/a.ics"), 1_002)
        .unwrap_err();
    assert!(
        matches!(&refused, Error::Refused(m) if m == calendar_transfer::TRANSFER_OPEN),
        "{refused:?}"
    );
    assert_eq!(
        (
            transfers_in(&store, "running"),
            transfers_in(&store, "half")
        ),
        (0, 1)
    );
    // Another event of the same calendar may start.
    assert!(store
        .start_transfer(&l(), &transfer_of(account, "/cal/b.ics"), 1_003)
        .unwrap()
        .is_some());
    // The database refuses a second open row written past the check.
    let insert = |state: &str| {
        store.conn.execute(
            "INSERT INTO calendar_transfers (account_id, host, from_calendar, from_href, \
                 from_etag, event_key, summary, to_account_id, to_host, to_calendar, to_href, \
                 sent, way, state, reason, boot, started_at) \
             VALUES (?1, 'h', 4, '/cal/a.ics', '', '', '', ?1, 'h', 4, '/cal/c.ics', ?2, \
                 'split', ?3, '', 'boot-2', 1004)",
            params![account.0, b"x".to_vec(), state],
        )
    };
    for state in ["running", "half"] {
        let e = insert(state).unwrap_err();
        assert!(calendar_transfer::is_one_open_violation(&e), "{e:?}");
    }
    // A finished (kept) row is no longer open.
    insert("kept").unwrap();
    store.set_transfer_kept(account, first).unwrap();
    assert!(store
        .start_transfer(&l(), &transfer_of(account, "/cal/a.ics"), 1_005)
        .unwrap()
        .is_some());
    assert_eq!(transfers_in(&store, "kept"), 2);
}

/// PostgreSQL: a split whose check ran before another writer's open row for
/// the same event committed is refused cleanly by the unique index, not
/// written twice and not a database error. (The store's write lock already
/// orders its own writers; this writer takes no lock.)
fn a_transfer_racing_another_writer_is_refused() {
    assert!(testing_postgres());
    #[cfg(feature = "postgres")]
    racing_writer_is_refused();
}

#[cfg(feature = "postgres")]
fn racing_writer_is_refused() {
    let (mut store, account, _, _) = store_with_folders();
    let other = store.test_other_connection();
    let (inserted_tx, inserted_rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let tx = other.write().unwrap();
        tx.execute(
            "INSERT INTO calendar_transfers (account_id, host, from_calendar, from_href, \
                 from_etag, event_key, summary, to_account_id, to_host, to_calendar, to_href, \
                 sent, way, state, reason, boot, started_at) \
             VALUES (?1, 'h', 4, '/cal/a.ics', '', '', '', ?1, 'h', 4, '/cal/c.ics', ?2, \
                 'split', 'running', '', 'boot-2', 1000)",
            params![account.0, b"x".to_vec()],
        )
        .unwrap();
        inserted_tx.send(()).unwrap();
        // Commits only once the store's insert waits on this row's index
        // entry: its check ran and saw nothing (the row is not committed).
        let mut waited = false;
        // Up to 60 s: on a starved machine the store may take long to reach
        // its insert. The loop ends as soon as the insert waits.
        for _ in 0..1_200 {
            let waiting: i64 = tx
                .query_row(
                    // Someone waits on this transaction (an insert waits
                    // on the transaction holding the same unique key).
                    "SELECT COUNT(*) FROM pg_locks w JOIN pg_locks h \
                         ON h.locktype = 'transactionid' \
                         AND h.transactionid = w.transactionid \
                         AND h.granted AND h.pid = pg_backend_pid() \
                     WHERE w.locktype = 'transactionid' AND NOT w.granted",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if waiting > 0 {
                waited = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        tx.commit().unwrap();
        waited
    });
    inserted_rx.recv().unwrap();
    let refused = store
        .start_transfer(&l(), &transfer_of(account, "/cal/a.ics"), 1_001)
        .unwrap_err();
    assert!(
        writer.join().unwrap(),
        "the store's insert never waited on the other writer's row"
    );
    assert!(
        matches!(&refused, Error::Refused(m) if m == calendar_transfer::TRANSFER_OPEN),
        "{refused:?}"
    );
    assert_eq!(transfers_in(&store, "running"), 1);
    // The store's connection is usable after the refusal.
    assert!(store
        .start_transfer(&l(), &transfer_of(account, "/cal/b.ics"), 1_002)
        .unwrap()
        .is_some());
}

/// SQLite migration 27 only adds the index: the rows of a store at 26,
/// open and finished, are all there after it.
/// A temporary directory of a test, removed when the test ends (also when it
/// fails).
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A SQLite store at version 26 in `dir` with an account and the
/// `calendar_transfers` rows `(from_href, to_href, state)`.
fn store_at_26(dir: &TempDir, rows: &[(&str, &str, &str)]) -> std::path::PathBuf {
    let path = dir.0.join("v26.sqlite3");
    let conn = Conn::open_sqlite(&path).unwrap();
    conn.batch("PRAGMA foreign_keys = ON").unwrap();
    migrations::migrate_to(&conn, 26).unwrap();
    conn.batch(
        "INSERT INTO accounts (id, config_json, created_at, owner) VALUES (1, '{}', 0, 'local')",
    )
    .unwrap();
    for (at, (from, to, state)) in (1i64..).zip(rows) {
        conn.execute(
            "INSERT INTO calendar_transfers (account_id, host, from_calendar, from_href, \
                 from_etag, event_key, summary, to_account_id, to_host, to_calendar, to_href, \
                 sent, way, state, reason, boot, started_at) \
             VALUES (1, 'h', 4, ?1, '', '', '', 1, 'h', 4, ?2, x'00', 'split', ?3, '', 'b', ?4)",
            params![from, to, state, at],
        )
        .unwrap();
    }
    path
}

#[test]
fn migration_27_keeps_every_transfer_row() {
    let dir = TempDir::new("wemailit-migrate27");
    let path = store_at_26(
        &dir,
        &[
            ("/cal/a.ics", "/c/1", "half"),
            ("/cal/a.ics", "/c/2", "kept"),
            ("/cal/b.ics", "/c/3", "running"),
        ],
    );
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        i64::try_from(migrations::MIGRATIONS.len()).unwrap()
    );
    assert_eq!(
        (
            transfers_in(&store, "half"),
            transfers_in(&store, "kept"),
            transfers_in(&store, "running")
        ),
        (1, 1, 1)
    );
    let unique: i64 = store
        .conn
        .query_row(
            "SELECT \"unique\" FROM pragma_index_list('calendar_transfers') \
             WHERE name = 'calendar_transfers_one_open'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unique, 1);
}

/// A store that already holds two open rows for one event (a development
/// build could have written them) is refused before migration 27, by name
/// and with what to do; it stays at 26 with every row kept.
#[test]
fn migration_27_refuses_two_open_rows_for_one_event() {
    let dir = TempDir::new("wemailit-migrate27-twice");
    let path = store_at_26(
        &dir,
        &[
            ("/cal/a.ics", "/c/1", "half"),
            ("/cal/b.ics", "/c/2", "running"),
            ("/cal/a.ics", "/c/3", "running"),
        ],
    );
    let e = Store::open(&path).map(|_| ()).unwrap_err().to_string();
    assert!(
        e.contains("unfinished moves or splits of the same calendar event")
            && e.contains("rows 1, 3)")
            && e.contains("Nothing was changed"),
        "{e}"
    );
    let conn = Conn::open_sqlite(&path).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM calendar_transfers", [], |r| r.get(0))
        .unwrap();
    assert_eq!((version, rows), (26, 3));
}

/// Only a row breaking `calendar_transfers_one_open` is the "not finished
/// yet" refusal: another constraint failure of the same table (its key, a
/// NOT NULL) is passed on as it is, on both back ends.
#[test]
fn only_the_one_open_index_is_the_refusal() {
    let (store, account, _, _) = store_with_folders();
    let insert = |id: i64, from: &str, state: Option<&str>| {
        store.conn.execute(
            "INSERT INTO calendar_transfers (id, account_id, host, from_calendar, from_href, \
                 from_etag, event_key, summary, to_account_id, to_host, to_calendar, to_href, \
                 sent, way, state, reason, boot, started_at) \
             VALUES (?1, ?2, 'h', 4, ?3, '', '', '', ?2, 'h', 4, '/c', ?4, 'split', ?5, '', \
                 'b', 1)",
            params![id, account.0, from, b"x".to_vec(), state],
        )
    };
    insert(1, "/cal/a.ics", Some("running")).unwrap();
    let open = insert(2, "/cal/a.ics", Some("half")).unwrap_err();
    assert!(calendar_transfer::is_one_open_violation(&open), "{open:?}");
    for other in [
        // The primary key taken.
        insert(1, "/cal/b.ics", Some("kept")).unwrap_err(),
        // A NOT NULL column left empty.
        insert(3, "/cal/b.ics", None).unwrap_err(),
    ] {
        assert!(other.is_constraint(), "{other:?}");
        assert!(
            !calendar_transfer::is_one_open_violation(&other),
            "{other:?}"
        );
    }
}

/// The target of an open move is busy too, also when the move came from
/// another account (the row is the source account's; the target is matched
/// by its own account): moving or splitting the arrived copy is refused
/// until the first move is settled.
#[test]
fn the_target_of_an_open_move_from_another_account_is_busy() {
    let (mut store, a, _, _) = store_with_folders();
    let b = store
        .add_account(&AccountConfig::mailcow(
            "Bea",
            "bea@example.org",
            "mail.example.org",
        ))
        .unwrap();
    let to_b = calendar_transfer::NewTransfer {
        to_account: b,
        to_calendar: crate::model::DavCollectionId(9),
        to_href: "/b/x.ics",
        way: "move",
        ..transfer_of(a, "/cal/a.ics")
    };
    let first = store.start_transfer(&l(), &to_b, 1_000).unwrap().unwrap();
    store
        .set_transfer_half(a, first, "removal_unanswered")
        .unwrap();
    let from_target = calendar_transfer::NewTransfer {
        from_calendar: crate::model::DavCollectionId(9),
        ..transfer_of(b, "/b/x.ics")
    };
    let refused = store.start_transfer(&l(), &from_target, 1_001).unwrap_err();
    assert!(
        matches!(&refused, Error::Refused(m) if m == calendar_transfer::TRANSFER_OPEN),
        "{refused:?}"
    );
    // The same href in another calendar of B is another item.
    let elsewhere = calendar_transfer::NewTransfer {
        from_calendar: crate::model::DavCollectionId(10),
        ..transfer_of(b, "/b/x.ics")
    };
    assert!(store
        .start_transfer(&l(), &elsewhere, 1_002)
        .unwrap()
        .is_some());
    // Settled: the copy may move.
    store.set_transfer_kept(a, first).unwrap();
    assert!(store
        .start_transfer(&l(), &from_target, 1_003)
        .unwrap()
        .is_some());
}
