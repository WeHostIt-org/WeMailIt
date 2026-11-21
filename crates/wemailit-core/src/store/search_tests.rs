//! The search index: what it matches, how the text is treated, scopes, paging,
//! and that every write keeps it in step.

use super::*;
use crate::search::fts_query;

fn l() -> OwnerId {
    OwnerId::local()
}

fn person(name: Option<&str>, address: &str) -> EmailAddress {
    EmailAddress {
        name: name.map(str::to_owned),
        address: address.into(),
    }
}

fn mail(uid: u32, subject: &str, date: i64) -> NewMessage {
    NewMessage {
        uid,
        subject: Some(subject.into()),
        message_id_header: Some(format!("<m{uid}-{date}@x>")),
        date: Some(date),
        from: vec![person(None, &format!("sender{uid}@example.org"))],
        size: 100,
        ..NewMessage::default()
    }
}

struct Fixture {
    store: Store,
    account: AccountId,
    inbox: FolderId,
    sent: FolderId,
    junk: FolderId,
    trash: FolderId,
}

fn remote(path: &str, role: FolderRole) -> RemoteFolder {
    RemoteFolder {
        path: path.into(),
        name: path.into(),
        delimiter: Some("/".into()),
        role: Some(role),
        selectable: true,
    }
}

fn add_account(store: &mut Store, owner: &OwnerId, email: &str) -> (AccountId, Vec<Folder>) {
    let account = store
        .insert_account(
            owner,
            &AccountConfig::mailcow("Ada", email, "mail.example.org"),
            u32::MAX,
        )
        .unwrap()
        .unwrap();
    store
        .replace_folders(
            account,
            &[
                remote("INBOX", FolderRole::Inbox),
                remote("Sent", FolderRole::Sent),
                remote("Junk", FolderRole::Junk),
                remote("Trash", FolderRole::Trash),
            ],
        )
        .unwrap();
    let folders = store.folders(owner, account).unwrap();
    (account, folders)
}

fn fixture() -> Fixture {
    let mut store = Store::open_in_memory().unwrap();
    let (account, folders) = add_account(&mut store, &l(), "ada@example.org");
    let id = |role| folders.iter().find(|f| f.role == Some(role)).unwrap().id;
    Fixture {
        account,
        inbox: id(FolderRole::Inbox),
        sent: id(FolderRole::Sent),
        junk: id(FolderRole::Junk),
        trash: id(FolderRole::Trash),
        store,
    }
}

/// A search over `accounts`, in `folder` or every folder of the regular scope.
fn search_in(
    store: &Store,
    owner: &OwnerId,
    accounts: &[AccountId],
    folder: Option<(FolderId, ThreadScope)>,
    text: &str,
    paging: Paging,
) -> Result<SearchPage> {
    let Some(fts) = fts_query(text, 200, 10)? else {
        return Ok(SearchPage {
            items: Vec::new(),
            total: 0,
            paging,
        });
    };
    store.search(
        owner,
        &StoreSearch {
            fts: &fts,
            accounts,
            folder: folder.map(|f| f.0),
            scope: folder.map_or(ThreadScope::Regular, |f| f.1),
            paging,
            timeout: Duration::from_secs(10),
        },
    )
}

impl Fixture {
    /// Subjects of the conversations found in all regular folders.
    fn find(&self, text: &str) -> Vec<String> {
        self.find_in(None, text)
    }

    fn find_in(&self, folder: Option<(FolderId, ThreadScope)>, text: &str) -> Vec<String> {
        search_in(
            &self.store,
            &l(),
            &[self.account],
            folder,
            text,
            Paging::first(100),
        )
        .unwrap()
        .items
        .into_iter()
        .map(|r| r.conversation.subject.unwrap_or_default())
        .collect()
    }

    fn id_of(&self, folder: FolderId, uid: u32) -> MessageId {
        self.store
            .conn
            .query_row(
                "SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2",
                params![folder.0, uid],
                |r| Ok(MessageId(r.get(0)?)),
            )
            .unwrap()
    }

    fn index_rows(&self) -> i64 {
        self.store
            .conn
            .query_row("SELECT COUNT(*) FROM message_search", [], |r| r.get(0))
            .unwrap()
    }
}

/// One message with every searchable field filled in.
fn full_message() -> NewMessage {
    NewMessage {
        from: vec![person(Some("Ada Lovelace"), "ada@analytical.example")],
        to: vec![person(Some("Bob Builder"), "bob@site.example")],
        cc: vec![person(None, "carol@copies.example")],
        snippet: Some("The difference engine is ready.".into()),
        ..mail(1, "Quarterly Numbers", 100)
    }
}

#[test]
fn every_field_is_searched() {
    let mut f = fixture();
    f.store.insert_messages(f.inbox, &[full_message()]).unwrap();
    for text in [
        "quarterly",
        "numbers",
        "Lovelace",
        "ada",
        "analytical",
        "ada@analytical.example",
        "Builder",
        "bob@site.example",
        "carol",
        "copies.example",
        "difference",
        "ENGINE",
    ] {
        assert_eq!(f.find(text), ["Quarterly Numbers"], "{text}");
    }
    assert_eq!(f.find("treasure"), Vec::<String>::new());
    assert!(
        f.find("bob@copies.example").is_empty(),
        "a phrase, in order"
    );
}

#[test]
fn cached_body_text_is_searched_while_the_body_is_cached() {
    let mut f = fixture();
    f.store
        .insert_messages(f.inbox, &[full_message(), mail(2, "Other", 50)])
        .unwrap();
    let id = f.id_of(f.inbox, 1);
    let loc = f.store.message_location(&l(), id).unwrap().unwrap();
    assert_eq!(f.find("treasure"), Vec::<String>::new());
    assert!(f
        .store
        .store_body(
            id,
            &loc,
            b"raw",
            false,
            Some("A new preview."),
            "the hidden treasure map",
            64
        )
        .unwrap());
    assert_eq!(f.find("treasure"), ["Quarterly Numbers"]);
    assert_eq!(f.find("preview"), ["Quarterly Numbers"]);
    assert!(f.find("difference").is_empty(), "the old preview is gone");
    // Evicted by a newer body: its text goes with it, the preview stays.
    let other = f.id_of(f.inbox, 2);
    f.store
        .conn
        .execute("UPDATE message_bodies SET used_at = 0", [])
        .unwrap();
    let other_loc = f.store.message_location(&l(), other).unwrap().unwrap();
    assert!(f
        .store
        .store_body(other, &other_loc, &[0; 64], false, None, "", 64)
        .unwrap());
    assert!(f.store.raw_body(&l(), id).unwrap().is_none());
    assert_eq!(f.find("treasure"), Vec::<String>::new());
    assert_eq!(f.find("preview"), ["Quarterly Numbers"]);
}

#[test]
fn a_body_cached_before_the_index_gets_its_text_once() {
    let mut f = fixture();
    f.store.insert_messages(f.inbox, &[full_message()]).unwrap();
    let id = f.id_of(f.inbox, 1);
    let loc = f.store.message_location(&l(), id).unwrap().unwrap();
    f.store
        .store_body(id, &loc, b"raw", false, None, "", u64::MAX)
        .unwrap();
    f.store
        .conn
        .execute("UPDATE message_bodies SET search_text = NULL", [])
        .unwrap();
    f.store.fill_search_text(id, "lighthouse keeper").unwrap();
    assert_eq!(f.find("lighthouse"), ["Quarterly Numbers"]);
    // Only once: text already there is kept.
    f.store.fill_search_text(id, "something else").unwrap();
    assert_eq!(f.find("lighthouse"), ["Quarterly Numbers"]);
    assert_eq!(f.find("something"), Vec::<String>::new());
}

#[test]
fn every_word_must_match_and_the_last_is_a_prefix() {
    let mut f = fixture();
    f.store
        .insert_messages(
            f.inbox,
            &[full_message(), mail(2, "Quarterly Planning", 200)],
        )
        .unwrap();
    assert_eq!(f.find("quarterly engine"), ["Quarterly Numbers"]);
    assert_eq!(
        f.find("quarterly"),
        ["Quarterly Planning", "Quarterly Numbers"]
    );
    assert_eq!(f.find("quarterly treasure"), Vec::<String>::new());
    assert_eq!(f.find("quart"), ["Quarterly Planning", "Quarterly Numbers"]);
    assert_eq!(f.find("quarterly num"), ["Quarterly Numbers"]);
    // Only the last word is a prefix.
    assert_eq!(f.find("quart numbers"), Vec::<String>::new());
    assert_eq!(f.find("q"), ["Quarterly Planning", "Quarterly Numbers"]);
}

#[test]
fn query_syntax_and_punctuation_are_plain_text() {
    let mut f = fixture();
    f.store.insert_messages(f.inbox, &[full_message()]).unwrap();
    for text in [
        "\"",
        "\"quarterly",
        "quarterly\"",
        "*",
        "quarterly*",
        ":",
        "subject:quarterly",
        "-",
        "-quarterly",
        "OR",
        "quarterly OR treasure",
        "NEAR",
        "NEAR(quarterly numbers)",
        "(",
        ")",
        "(quarterly)",
        "^quarterly",
        "quarterly AND NOT numbers",
        "{subject people}: quarterly",
        "'; DROP TABLE messages; --",
        "\u{0}",
    ] {
        let found = search_in(&f.store, &l(), &[f.account], None, text, Paging::first(10));
        assert!(found.is_ok(), "{text:?}: {found:?}");
    }
    // Operators are words that must appear, not operators.
    assert_eq!(f.find("quarterly OR treasure"), Vec::<String>::new());
    assert_eq!(f.find("quarterly AND NOT numbers"), Vec::<String>::new());
    assert_eq!(f.find("subject:quarterly"), Vec::<String>::new());
    // Punctuation separates words like the stored text does.
    assert_eq!(f.find("-quarterly"), ["Quarterly Numbers"]);
    assert_eq!(f.find("(quarterly)"), ["Quarterly Numbers"]);
    assert_eq!(f.find("\"quarterly\""), ["Quarterly Numbers"]);
    assert_eq!(f.find("NEAR(quarterly numbers)").len(), 0);
    assert_eq!(f.find("\""), Vec::<String>::new());
    assert_eq!(f.find(""), Vec::<String>::new());
    assert!(f
        .store
        .message(&l(), f.id_of(f.inbox, 1))
        .unwrap()
        .is_some());
}

#[test]
fn case_and_accents_are_ignored() {
    let mut f = fixture();
    f.store
        .insert_messages(
            f.inbox,
            &[
                mail(1, "Grüße aus München", 100),
                mail(2, "Café Crème", 200),
                mail(3, "東京 Meeting", 300),
                mail(4, "ΔΕΛΤΑ report", 400),
            ],
        )
        .unwrap();
    assert_eq!(f.find("münchen"), ["Grüße aus München"]);
    assert_eq!(f.find("MUNCHEN"), ["Grüße aus München"]);
    assert_eq!(f.find("grüße"), ["Grüße aus München"]);
    assert_eq!(f.find("cafe creme"), ["Café Crème"]);
    assert_eq!(f.find("CAFÉ"), ["Café Crème"]);
    assert_eq!(f.find("東京"), ["東京 Meeting"]);
    // Case folds in other scripts too; accents are removed from Latin letters.
    assert_eq!(f.find("δελτα"), ["ΔΕΛΤΑ report"]);
}

#[test]
fn search_is_limited_to_the_accounts_and_folder_given() {
    let mut f = fixture();
    let (second, folders) = add_account(&mut f.store, &l(), "ada@example.com");
    let second_inbox = folders
        .iter()
        .find(|x| x.role == Some(FolderRole::Inbox))
        .unwrap()
        .id;
    f.store
        .insert_messages(f.inbox, &[mail(1, "Invoice One", 100)])
        .unwrap();
    f.store
        .insert_messages(f.sent, &[mail(1, "Invoice Sent", 200)])
        .unwrap();
    f.store
        .insert_messages(second_inbox, &[mail(1, "Invoice Two", 300)])
        .unwrap();
    let subjects = |accounts: &[AccountId], folder| {
        search_in(
            &f.store,
            &l(),
            accounts,
            folder,
            "invoice",
            Paging::first(10),
        )
        .unwrap()
        .items
        .into_iter()
        .map(|r| (r.account_id, r.conversation.subject.unwrap()))
        .collect::<Vec<_>>()
    };
    assert_eq!(
        subjects(&[f.account, second], None),
        [
            (second, "Invoice Two".to_owned()),
            (f.account, "Invoice Sent".to_owned()),
            (f.account, "Invoice One".to_owned())
        ]
    );
    assert_eq!(
        subjects(&[second], None),
        [(second, "Invoice Two".to_owned())]
    );
    assert_eq!(
        subjects(&[f.account], Some((f.inbox, ThreadScope::Regular))),
        [(f.account, "Invoice One".to_owned())]
    );
    assert_eq!(subjects(&[], None).len(), 0);
    // The folder of the result is the matching message's.
    let page = search_in(
        &f.store,
        &l(),
        &[f.account],
        None,
        "sent",
        Paging::first(10),
    )
    .unwrap();
    assert_eq!(page.items[0].folder_id, f.sent);

    // Another owner never finds these, whatever account ids are passed.
    let bob = OwnerId::new("user:bob").unwrap();
    let (bobs, _) = add_account(&mut f.store, &bob, "bob@example.org");
    let page = search_in(
        &f.store,
        &bob,
        &[f.account, second, bobs],
        None,
        "invoice",
        Paging::first(10),
    )
    .unwrap();
    assert_eq!(page.total, 0);
    assert_eq!(page.items.len(), 0);
}

#[test]
fn junk_and_trash_are_searched_only_from_inside() {
    let mut f = fixture();
    f.store
        .insert_messages(f.inbox, &[mail(1, "Prize Notice", 100)])
        .unwrap();
    f.store
        .insert_messages(f.junk, &[mail(1, "Prize Winner", 200)])
        .unwrap();
    f.store
        .insert_messages(f.trash, &[mail(1, "Prize Deleted", 300)])
        .unwrap();
    assert_eq!(f.find("prize"), ["Prize Notice"]);
    assert_eq!(
        f.find_in(Some((f.junk, ThreadScope::Junk)), "prize"),
        ["Prize Winner"]
    );
    assert_eq!(
        f.find_in(Some((f.trash, ThreadScope::Trash)), "prize"),
        ["Prize Deleted"]
    );
    assert_eq!(
        f.find_in(Some((f.inbox, ThreadScope::Regular)), "prize"),
        ["Prize Notice"]
    );
}

#[test]
fn results_are_paged_newest_first() {
    let mut f = fixture();
    let messages: Vec<_> = (1..=7)
        .map(|i| mail(i, &format!("Report {i}"), i64::from(i) * 10))
        .collect();
    f.store.insert_messages(f.inbox, &messages).unwrap();
    let page = search_in(
        &f.store,
        &l(),
        &[f.account],
        None,
        "report",
        Paging {
            offset: 2,
            limit: 3,
        },
    )
    .unwrap();
    assert_eq!(page.total, 7);
    assert_eq!(
        page.paging,
        Paging {
            offset: 2,
            limit: 3
        }
    );
    let subjects: Vec<_> = page
        .items
        .iter()
        .map(|r| r.conversation.subject.clone().unwrap())
        .collect();
    assert_eq!(subjects, ["Report 5", "Report 4", "Report 3"]);
    let past_the_end = search_in(
        &f.store,
        &l(),
        &[f.account],
        None,
        "report",
        Paging {
            offset: 50,
            limit: 3,
        },
    )
    .unwrap();
    assert_eq!(past_the_end.total, 7);
    assert_eq!(past_the_end.items.len(), 0);
}

#[test]
fn results_are_conversations_like_the_listing() {
    let mut f = fixture();
    let reply = NewMessage {
        in_reply_to: vec!["<m1-100@x>".into()],
        references: vec!["<m1-100@x>".into()],
        flags: MessageFlags {
            flagged: true,
            ..MessageFlags::default()
        },
        snippet: Some("my answer".into()),
        ..mail(2, "Re: Budget", 200)
    };
    f.store
        .insert_messages(f.inbox, &[mail(1, "Budget", 100), reply])
        .unwrap();
    let page = search_in(
        &f.store,
        &l(),
        &[f.account],
        None,
        "answer",
        Paging::first(10),
    )
    .unwrap();
    assert_eq!(page.total, 1);
    let found = &page.items[0].conversation;
    let listed = f
        .store
        .conversations_in_folder(&l(), f.inbox, Paging::first(10))
        .unwrap()
        .unwrap()
        .items
        .remove(0);
    assert_eq!(found, &listed);
    assert_eq!(found.message_count, 2);
    assert!(found.flagged);
    assert_eq!(found.unread_count, 2);
}

#[test]
fn the_index_follows_new_mail_flags_deletes_and_removal() {
    let mut f = fixture();
    f.store
        .insert_messages(f.inbox, &[mail(1, "Harbour Report", 100)])
        .unwrap();
    assert_eq!(f.index_rows(), 1);
    assert_eq!(f.find("harbour"), ["Harbour Report"]);
    // New mail.
    f.store
        .insert_messages(f.inbox, &[mail(2, "Harbour Lights", 200)])
        .unwrap();
    assert_eq!(f.find("harbour"), ["Harbour Lights", "Harbour Report"]);
    // Flags change: still found, the summary follows.
    let read = MessageFlags {
        seen: true,
        ..MessageFlags::default()
    };
    f.store.update_flags(f.inbox, &[(2, read, None)]).unwrap();
    let page = search_in(
        &f.store,
        &l(),
        &[f.account],
        None,
        "lights",
        Paging::first(5),
    )
    .unwrap();
    assert_eq!(page.items[0].conversation.unread_count, 0);
    assert_eq!(f.index_rows(), 2);
    // Expunged on the server.
    f.store.remove_uids(f.inbox, &[2]).unwrap();
    assert_eq!(f.find("harbour"), ["Harbour Report"]);
    assert_eq!(f.index_rows(), 1);
    // UIDVALIDITY changed: the folder's messages go.
    f.store.reset_folder(f.inbox, 7).unwrap();
    assert_eq!(f.find("harbour"), Vec::<String>::new());
    assert_eq!(f.index_rows(), 0);
    // A folder that vanished on the server.
    f.store
        .insert_messages(f.sent, &[mail(1, "Harbour Sent", 300)])
        .unwrap();
    assert_eq!(f.find("harbour"), ["Harbour Sent"]);
    f.store
        .replace_folders(f.account, &[remote("INBOX", FolderRole::Inbox)])
        .unwrap();
    assert_eq!(f.find("harbour"), Vec::<String>::new());
    assert_eq!(f.index_rows(), 0);
    // The account is removed, cached bodies and all.
    f.store
        .insert_messages(f.inbox, &[mail(3, "Harbour Again", 400)])
        .unwrap();
    let id = f.id_of(f.inbox, 3);
    let loc = f.store.message_location(&l(), id).unwrap().unwrap();
    f.store
        .store_body(id, &loc, b"raw", false, None, "ferry timetable", u64::MAX)
        .unwrap();
    assert_eq!(f.find("ferry"), ["Harbour Again"]);
    assert!(f.store.delete_account(&l(), f.account).unwrap());
    assert_eq!(f.find("harbour"), Vec::<String>::new());
    assert_eq!(f.find("ferry"), Vec::<String>::new());
    assert_eq!(f.index_rows(), 0);
}

#[test]
fn merged_conversations_are_found_as_one() {
    let mut f = fixture();
    // The reply arrives first; the original joins it.
    let reply = NewMessage {
        in_reply_to: vec!["<m1-100@x>".into()],
        references: vec!["<m1-100@x>".into()],
        from: vec![person(None, "sender1@example.org")],
        ..mail(2, "Re: Lantern", 200)
    };
    f.store.insert_messages(f.inbox, &[reply]).unwrap();
    f.store
        .insert_messages(f.inbox, &[mail(1, "Lantern", 100)])
        .unwrap();
    let page = search_in(
        &f.store,
        &l(),
        &[f.account],
        None,
        "lantern",
        Paging::first(5),
    )
    .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].conversation.message_count, 2);
}

#[test]
fn a_slow_search_is_stopped() {
    let mut f = fixture();
    let messages: Vec<_> = (1..=400)
        .map(|i| mail(i, &format!("Common words {i}"), i64::from(i)))
        .collect();
    f.store.insert_messages(f.inbox, &messages).unwrap();
    let fts = fts_query("common", 200, 10).unwrap().unwrap();
    let err = f
        .store
        .search(
            &l(),
            &StoreSearch {
                fts: &fts,
                accounts: &[f.account],
                folder: None,
                scope: ThreadScope::Regular,
                paging: Paging::first(100),
                timeout: Duration::from_nanos(1),
            },
        )
        .unwrap_err();
    assert_eq!(err, Error::Timeout("searching the stored mail"));
    // The connection works normally afterwards, without a deadline.
    assert_eq!(f.find("common").len(), 100);
    assert!(f
        .store
        .message(&l(), f.id_of(f.inbox, 1))
        .unwrap()
        .is_some());
}

/// Migration 4: a database from before the index gets every stored message
/// indexed, and stays in step afterwards.
#[test]
fn migration_4_indexes_existing_messages() {
    let dir = std::env::temp_dir().join(format!("wemailit-search-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v3.sqlite3");
    let _ = std::fs::remove_file(&path);
    {
        let mut conn = Connection::open(&path).unwrap();
        migrations::migrate_to(&mut conn, 3).unwrap();
        let config = to_json(&AccountConfig::mailcow(
            "Ada",
            "ada@example.org",
            "mail.example.org",
        ))
        .unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO accounts (id, config_json, created_at) VALUES (1, '{config}', 0);
             INSERT INTO folders (id, account_id, path, name, role, selectable) \
               VALUES (5, 1, 'INBOX', 'INBOX', 'inbox', 1), \
                      (6, 1, 'Junk', 'Junk', 'junk', 1);
             INSERT INTO conversations (id, account_id, subject_key) \
               VALUES (7, 1, 'old harbour'), (8, 1, 'spam');
             INSERT INTO messages (id, account_id, folder_id, conversation_id, uid, seen, \
               answered, flagged, deleted, draft, keywords_json, date, subject, from_json, \
               to_json, cc_json, in_reply_to_json, references_json, size, has_attachments, \
               snippet) VALUES \
               (10, 1, 5, 7, 1, 0, 0, 0, 0, 0, '[]', 100, 'Old Harbour', \
                '[{{\"name\":\"Ma Ria\",\"address\":\"maria@example.org\"}}]', '[]', '[]', \
                '[]', '[]', 10, 0, 'tide tables'), \
               (11, 1, 6, 8, 1, 0, 0, 0, 0, 0, '[]', 200, 'Harbour Prize', '[]', '[]', \
                '[]', '[]', '[]', 10, 0, NULL);
             INSERT INTO message_bodies (message_id, account_id, raw, size, fetched_at, \
               used_at) VALUES (10, 1, X'00', 1, 0, 0);"
        ))
        .unwrap();
    }
    let mut store = Store::open(&path).unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        i64::try_from(migrations::MIGRATIONS.len()).unwrap()
    );
    let find = |store: &Store, text: &str, folder: Option<(FolderId, ThreadScope)>| {
        search_in(
            store,
            &l(),
            &[AccountId(1)],
            folder,
            text,
            Paging::first(10),
        )
        .unwrap()
        .items
        .into_iter()
        .map(|r| r.conversation.id.0)
        .collect::<Vec<_>>()
    };
    assert_eq!(find(&store, "harbour", None), [7]);
    assert_eq!(find(&store, "maria", None), [7]);
    assert_eq!(find(&store, "ria", None), [7]);
    assert_eq!(find(&store, "tide", None), [7]);
    assert_eq!(
        find(&store, "harbour", Some((FolderId(6), ThreadScope::Junk))),
        [8]
    );
    // The body cached before the index has no text yet; it gets it when opened.
    store
        .fill_search_text(MessageId(10), "lighthouse keeper")
        .unwrap();
    assert_eq!(find(&store, "lighthouse", None), [7]);
    // New writes are indexed.
    store.remove_uids(FolderId(5), &[1]).unwrap();
    assert_eq!(find(&store, "harbour", None), Vec::<i64>::new());
    drop(store);
    // A read-only connection searches the same index.
    let reader = Store::open_reader(&path).unwrap();
    assert_eq!(
        find(&reader, "harbour", Some((FolderId(6), ThreadScope::Junk))),
        [8]
    );
    drop(reader);
    let _ = std::fs::remove_dir_all(&dir);
}
